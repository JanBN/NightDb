//! Native MongoDB driver, Boa JS runtime fallback, and Collection Copy Engine.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;
use boa_engine::object::ObjectInitializer;
use boa_engine::property::Attribute;
use boa_engine::{Context, JsArgs, JsError, JsResult, JsValue, NativeFunction, Source, js_string};
use futures_util::stream::FuturesUnordered;
use futures_util::{StreamExt, TryStreamExt};
use mongodb::Client;
use mongodb::bson::{self, Bson, Document, doc, oid::ObjectId};
use mongodb::options::{
    ClientOptions, Compressor,
    FindOneOptions, FindOptions, IndexOptions, InsertManyOptions, ReplaceOptions, UpdateOptions,
};
use tokio::sync::{OnceCell, RwLock};

use nightdb_core::changes::RowChange;
use nightdb_core::driver::{DbDriver, DbError, DbResult, ScriptProgressSink};
use nightdb_core::filter::{FilterExpr, parse_filter};
use nightdb_core::model::{
    CellValue, ColumnInfo, ConnectionConfig, DatabaseSchema, DbKind, IndexInfo, QueryResult,
    SortDir, TableInfo, TableQuery,
};
use nightdb_core::mongo::{MongoCommand, MongoCopyOptions, MongoResult, MongoValue};

// ============================================================================
// 1. MongoDriver & URI Builder
// ============================================================================

pub struct MongoDriver {
    config: ConnectionConfig,
    uri: String,
    client: Arc<OnceCell<Client>>,
    active_db: RwLock<String>,
    cancelled: Arc<AtomicBool>,
}

impl MongoDriver {
    pub fn from_config(config: &ConnectionConfig) -> DbResult<Self> {
        let uri = build_mongo_uri(config)?;
        let default_db = if config.database.trim().is_empty() {
            "test".to_string()
        } else {
            config.database.trim().to_string()
        };
        Ok(Self {
            config: config.clone(),
            uri,
            client: Arc::new(OnceCell::new()),
            active_db: RwLock::new(default_db),
            cancelled: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Share the authenticated connection pool while targeting a different database.
    pub fn with_database(&self, db: &str) -> Self {
        let mut cfg = self.config.clone();
        cfg.database = db.to_string();
        Self {
            config: cfg,
            uri: self.uri.clone(),
            client: self.client.clone(),
            active_db: RwLock::new(db.to_string()),
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn uri(&self) -> &str {
        &self.uri
    }

    pub fn config(&self) -> &ConnectionConfig {
        &self.config
    }

    pub async fn active_database(&self) -> String {
        self.active_db.read().await.clone()
    }

    pub async fn set_active_database(&self, db: impl Into<String>) {
        let mut guard = self.active_db.write().await;
        *guard = db.into();
    }

    async fn get_client(&self) -> DbResult<&Client> {
        self.client
            .get_or_try_init(|| async {
                let mut options = ClientOptions::parse(&self.uri)
                    .await
                    .map_err(|e| DbError::Connection(format!("MongoDB connection failed: {e}")))?;
                // Smaller transfers, which matters most for copies over a slow link.
                // A `compressors=` setting in the URI wins.
                options
                    .compressors
                    .get_or_insert_with(|| vec![Compressor::Zstd { level: None }]);
                Client::with_options(options)
                    .map_err(|e| DbError::Connection(format!("MongoDB connection failed: {e}")))
            })
            .await
    }

    async fn current_db(&self) -> DbResult<mongodb::Database> {
        let client = self.get_client().await?;
        let name = self.active_database().await;
        Ok(client.database(&name))
    }
}

/// Build a `mongodb://` or `mongodb+srv://` URI from `ConnectionConfig`.
pub fn build_mongo_uri(config: &ConnectionConfig) -> DbResult<String> {
    let host = config.host.trim();
    if host.is_empty() {
        return Err(DbError::Connection("MongoDB host cannot be empty".into()));
    }

    let auth = if config.username.trim().is_empty() {
        String::new()
    } else {
        let user = percent_encode(config.username.trim());
        if config.password.is_empty() {
            format!("{user}@")
        } else {
            let pass = percent_encode(&config.password);
            format!("{user}:{pass}@")
        }
    };

    let db_path = if config.database.trim().is_empty() {
        "/".to_string()
    } else {
        format!("/{}", percent_encode(config.database.trim()))
    };

    let has_auth = !config.username.trim().is_empty();
    let mut params: Vec<&str> = Vec::new();
    if has_auth {
        params.push("authSource=admin");
    }

    if config.ssl && config.port == 0 {
        let query = if params.is_empty() {
            String::new()
        } else {
            format!("?{}", params.join("&"))
        };
        Ok(format!("mongodb+srv://{auth}{host}{db_path}{query}"))
    } else {
        let port = if config.port == 0 {
            DbKind::Mongo.default_port()
        } else {
            config.port
        };
        if config.ssl {
            params.push("tls=true");
        }
        let query = if params.is_empty() {
            String::new()
        } else {
            format!("?{}", params.join("&"))
        };
        Ok(format!("mongodb://{auth}{host}:{port}{db_path}{query}"))
    }
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char);
            }
            _ => {
                out.push('%');
                out.push_str(&format!("{byte:02X}"));
            }
        }
    }
    out
}

// ============================================================================
// 2. BSON <-> MongoValue Conversion Helpers
// ============================================================================

pub fn bson_to_mongo_value(b: &Bson) -> MongoValue {
    match b {
        Bson::Null => MongoValue::Null,
        Bson::Undefined => MongoValue::Undefined,
        Bson::Boolean(v) => MongoValue::Boolean(*v),
        Bson::Int32(v) => MongoValue::Int32(*v),
        Bson::Int64(v) => MongoValue::Int64(*v),
        Bson::Double(v) => MongoValue::Double(*v),
        Bson::Decimal128(v) => MongoValue::Decimal128(v.to_string()),
        Bson::String(v) => MongoValue::String(v.clone()),
        Bson::ObjectId(oid) => MongoValue::ObjectId(oid.to_hex()),
        Bson::DateTime(dt) => {
            let iso = dt
                .try_to_rfc3339_string()
                .unwrap_or_else(|_| dt.timestamp_millis().to_string());
            MongoValue::DateTime(iso)
        }
        Bson::Binary(bin) => MongoValue::Binary {
            subtype: u8::from(bin.subtype),
            base64: base64_encode(&bin.bytes),
        },
        Bson::RegularExpression(re) => MongoValue::Regex {
            pattern: re.pattern.clone(),
            options: re.options.clone(),
        },
        Bson::Array(arr) => MongoValue::Array(arr.iter().map(bson_to_mongo_value).collect()),
        Bson::Document(doc) => doc_to_mongo_value(doc),
        Bson::Timestamp(ts) => MongoValue::Document(vec![
            ("t".into(), MongoValue::Int64(ts.time as i64)),
            ("i".into(), MongoValue::Int64(ts.increment as i64)),
        ]),
        Bson::JavaScriptCode(code) => MongoValue::String(code.clone()),
        Bson::JavaScriptCodeWithScope(js) => MongoValue::String(js.code.clone()),
        Bson::Symbol(sym) => MongoValue::String(sym.clone()),
        Bson::MinKey => MongoValue::String("MinKey()".into()),
        Bson::MaxKey => MongoValue::String("MaxKey()".into()),
        Bson::DbPointer(ptr) => MongoValue::String(format!("DBPointer({ptr:?})")),
    }
}

pub fn doc_to_mongo_value(doc: &Document) -> MongoValue {
    let fields = doc
        .iter()
        .map(|(k, v)| (k.clone(), bson_to_mongo_value(v)))
        .collect();
    MongoValue::Document(fields)
}

pub fn mongo_value_to_bson(v: &MongoValue) -> Bson {
    match v {
        MongoValue::Null => Bson::Null,
        MongoValue::Undefined => Bson::Undefined,
        MongoValue::Boolean(b) => Bson::Boolean(*b),
        MongoValue::Int32(i) => Bson::Int32(*i),
        MongoValue::Int64(i) => Bson::Int64(*i),
        MongoValue::Double(f) => Bson::Double(*f),
        MongoValue::Decimal128(s) => s
            .parse::<bson::Decimal128>()
            .map(Bson::Decimal128)
            .unwrap_or_else(|_| Bson::String(s.clone())),
        MongoValue::String(s) => Bson::String(s.clone()),
        MongoValue::ObjectId(hex) => ObjectId::parse_str(hex)
            .map(Bson::ObjectId)
            .unwrap_or_else(|_| Bson::String(hex.clone())),
        MongoValue::DateTime(iso) => bson::DateTime::parse_rfc3339_str(iso)
            .map(Bson::DateTime)
            .unwrap_or_else(|_| Bson::String(iso.clone())),
        MongoValue::Binary { subtype, base64 } => {
            let bytes = base64_decode(base64).unwrap_or_default();
            Bson::Binary(bson::Binary {
                subtype: bson::spec::BinarySubtype::from(*subtype),
                bytes,
            })
        }
        MongoValue::Regex { pattern, options } => Bson::RegularExpression(bson::Regex {
            pattern: pattern.clone(),
            options: options.clone(),
        }),
        MongoValue::Array(items) => Bson::Array(items.iter().map(mongo_value_to_bson).collect()),
        MongoValue::Document(fields) => {
            let mut doc = Document::new();
            for (k, val) in fields {
                doc.insert(k.clone(), mongo_value_to_bson(val));
            }
            Bson::Document(doc)
        }
    }
}

pub fn mongo_value_to_doc(v: &MongoValue) -> DbResult<Document> {
    match mongo_value_to_bson(v) {
        Bson::Document(doc) => Ok(doc),
        other => Err(DbError::Query(format!(
            "Expected BSON document, got {:?}",
            other.element_type()
        ))),
    }
}

fn mongo_value_to_cell(v: &MongoValue) -> CellValue {
    match v {
        MongoValue::Null | MongoValue::Undefined => CellValue::Null,
        MongoValue::Boolean(b) => CellValue::Bool(*b),
        MongoValue::Int32(i) => CellValue::Int(*i as i64),
        MongoValue::Int64(i) => CellValue::Int(*i),
        MongoValue::Double(f) => CellValue::Float(*f),
        MongoValue::Decimal128(s) => CellValue::Text(s.clone()),
        MongoValue::String(s) => CellValue::Text(s.clone()),
        MongoValue::ObjectId(id) => CellValue::Text(id.clone()),
        MongoValue::DateTime(dt) => CellValue::Text(dt.clone()),
        MongoValue::Binary { base64, .. } => {
            CellValue::Bytes(base64_decode(base64).unwrap_or_default())
        }
        MongoValue::Regex { pattern, options } => CellValue::Text(format!("/{pattern}/{options}")),
        MongoValue::Array(_) | MongoValue::Document(_) => CellValue::Text(v.inline_summary(200)),
    }
}

fn flatten_docs_to_table(docs: &[MongoValue]) -> (Vec<ColumnInfo>, Vec<Vec<CellValue>>) {
    let mut col_names: BTreeSet<String> = BTreeSet::new();
    let mut type_hints: BTreeMap<String, &'static str> = BTreeMap::new();

    for doc in docs {
        if let MongoValue::Document(fields) = doc {
            for (k, v) in fields {
                col_names.insert(k.clone());
                if !matches!(v, MongoValue::Null | MongoValue::Undefined) {
                    type_hints.entry(k.clone()).or_insert_with(|| v.type_name());
                }
            }
        }
    }

    // Put `_id` first if present.
    let mut ordered: Vec<String> = Vec::with_capacity(col_names.len());
    if col_names.remove("_id") {
        ordered.push("_id".to_string());
    }
    ordered.extend(col_names);

    let columns: Vec<ColumnInfo> = if ordered.is_empty() && !docs.is_empty() {
        let data_type = docs
            .iter()
            .find(|d| !matches!(d, MongoValue::Null | MongoValue::Undefined))
            .map(|d| d.type_name())
            .unwrap_or("Mixed");
        vec![ColumnInfo {
            name: "value".to_string(),
            data_type: data_type.to_string(),
            nullable: true,
            is_primary_key: false,
            default_value: None,
        }]
    } else {
        ordered
            .iter()
            .map(|name| ColumnInfo {
                name: name.clone(),
                data_type: (*type_hints.get(name).unwrap_or(&"Mixed")).to_string(),
                nullable: name != "_id",
                is_primary_key: name == "_id",
                default_value: None,
            })
            .collect()
    };

    let rows = docs
        .iter()
        .map(|doc| match doc {
            MongoValue::Document(fields) => ordered
                .iter()
                .map(|col| {
                    fields
                        .iter()
                        .find(|(k, _)| k == col)
                        .map(|(_, v)| mongo_value_to_cell(v))
                        .unwrap_or(CellValue::Null)
                })
                .collect(),
            other => vec![mongo_value_to_cell(other)],
        })
        .collect();

    (columns, rows)
}

// ============================================================================
// 3. Filter & Query Helpers
// ============================================================================

fn build_mongo_filter(query: &TableQuery) -> DbResult<Document> {
    let mut and_clauses: Vec<Document> = Vec::new();

    for (col, raw_filter) in &query.filters {
        let trimmed = raw_filter.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(expr) = parse_filter(trimmed) {
            and_clauses.push(filter_expr_to_bson(col, &expr));
        } else {
            // Fallback to case-insensitive substring regex
            and_clauses.push(doc! {
                col: { "$regex": regex_escape(trimmed), "$options": "i" }
            });
        }
    }

    if let Some(search) = query.search_text.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let escaped = regex_escape(search);
        let mut or_clauses = Vec::new();
        for col in &query.columns {
            or_clauses.push(doc! {
                &col.name: { "$regex": &escaped, "$options": "i" }
            });
        }
        if !or_clauses.is_empty() {
            and_clauses.push(doc! { "$or": or_clauses });
        }
    }

    match and_clauses.len() {
        0 => Ok(Document::new()),
        1 => Ok(and_clauses.into_iter().next().unwrap_or_default()),
        _ => Ok(doc! { "$and": and_clauses }),
    }
}

fn filter_expr_to_bson(col: &str, expr: &FilterExpr) -> Document {
    match expr {
        FilterExpr::MatchAll => Document::new(),
        FilterExpr::And(items) => {
            let docs: Vec<Document> = items
                .iter()
                .map(|e| filter_expr_to_bson(col, e))
                .filter(|d| !d.is_empty())
                .collect();
            if docs.is_empty() {
                Document::new()
            } else {
                doc! { "$and": docs }
            }
        }
        FilterExpr::Or(items) => {
            let docs: Vec<Document> = items
                .iter()
                .map(|e| filter_expr_to_bson(col, e))
                .filter(|d| !d.is_empty())
                .collect();
            if docs.is_empty() {
                Document::new()
            } else {
                doc! { "$or": docs }
            }
        }
        FilterExpr::Not(inner) => {
            let inner_doc = filter_expr_to_bson(col, inner);
            if inner_doc.is_empty() {
                Document::new()
            } else if let Some(val) = inner_doc.get(col).cloned() {
                if let Bson::Document(sub) = val {
                    doc! { col: { "$not": sub } }
                } else {
                    doc! { col: { "$ne": val } }
                }
            } else {
                doc! { "$nor": [inner_doc] }
            }
        }
        FilterExpr::IsNull => doc! { col: Bson::Null },
        FilterExpr::IsNotNull => doc! { col: { "$ne": Bson::Null } },
        FilterExpr::IsEmpty => doc! { "$or": [ { col: "" }, { col: Bson::Null } ] },
        FilterExpr::IsNotEmpty => doc! { col: { "$nin": [ "", Bson::Null ] } },
        FilterExpr::BoolEq(b) => doc! { col: *b },
        FilterExpr::Eq(s) => doc! { col: parse_scalar_bson(col, s) },
        FilterExpr::Ne(s) => doc! { col: { "$ne": parse_scalar_bson(col, s) } },
        FilterExpr::Lt(s) => doc! { col: { "$lt": parse_scalar_bson(col, s) } },
        FilterExpr::Le(s) => doc! { col: { "$lte": parse_scalar_bson(col, s) } },
        FilterExpr::Gt(s) => doc! { col: { "$gt": parse_scalar_bson(col, s) } },
        FilterExpr::Ge(s) => doc! { col: { "$gte": parse_scalar_bson(col, s) } },
        FilterExpr::Contains(s) => doc! { col: { "$regex": regex_escape(s), "$options": "i" } },
        FilterExpr::StartsWith(s) => {
            doc! { col: { "$regex": format!("^{}", regex_escape(s)), "$options": "i" } }
        }
        FilterExpr::EndsWith(s) => {
            doc! { col: { "$regex": format!("{}$", regex_escape(s)), "$options": "i" } }
        }
        FilterExpr::Like(pat) => {
            let mut regex = String::from("^");
            let mut chars = pat.chars();
            while let Some(c) = chars.next() {
                match c {
                    '\\' => {
                        if let Some(esc) = chars.next() {
                            regex.push_str(&regex_escape(&esc.to_string()));
                        } else {
                            regex.push_str("\\\\");
                        }
                    }
                    '%' => regex.push_str(".*"),
                    '_' => regex.push('.'),
                    other => regex.push_str(&regex_escape(&other.to_string())),
                }
            }
            regex.push('$');
            doc! { col: { "$regex": regex, "$options": "is" } }
        }
        FilterExpr::DateRange { start, end } => {
            if let (Ok(s), Ok(e)) = (
                bson::DateTime::parse_rfc3339_str(start),
                bson::DateTime::parse_rfc3339_str(end),
            ) {
                doc! { col: { "$gte": s, "$lt": e } }
            } else {
                doc! { col: { "$gte": start, "$lt": end } }
            }
        }
    }
}

fn parse_scalar_bson(col: &str, raw: &str) -> Bson {
    let trimmed = raw.trim();
    if col == "_id" {
        if let Ok(oid) = ObjectId::parse_str(trimmed) {
            return Bson::ObjectId(oid);
        }
    }
    if trimmed.eq_ignore_ascii_case("true") {
        return Bson::Boolean(true);
    }
    if trimmed.eq_ignore_ascii_case("false") {
        return Bson::Boolean(false);
    }
    if let Ok(i) = trimmed.parse::<i64>() {
        if let Ok(i32_val) = i32::try_from(i) {
            return Bson::Int32(i32_val);
        }
        return Bson::Int64(i);
    }
    if let Ok(f) = trimmed.parse::<f64>() {
        return Bson::Double(f);
    }
    Bson::String(trimmed.to_string())
}

fn regex_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if matches!(
            ch,
            '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '|' | '[' | ']' | '{' | '}' | '^' | '$'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn cell_to_id_bson(cell: &CellValue) -> Bson {
    match cell {
        CellValue::Text(s) => {
            if let Ok(oid) = ObjectId::parse_str(s.trim()) {
                Bson::ObjectId(oid)
            } else {
                Bson::String(s.clone())
            }
        }
        CellValue::Int(i) => {
            if let Ok(i32_val) = i32::try_from(*i) {
                Bson::Int32(i32_val)
            } else {
                Bson::Int64(*i)
            }
        }
        CellValue::Float(f) => Bson::Double(*f),
        CellValue::Bool(b) => Bson::Boolean(*b),
        CellValue::Null => Bson::Null,
        CellValue::Bytes(b) => Bson::Binary(bson::Binary {
            subtype: bson::spec::BinarySubtype::Generic,
            bytes: b.clone(),
        }),
    }
}

fn cell_to_bson(cell: &CellValue) -> Bson {
    match cell {
        CellValue::Null => Bson::Null,
        CellValue::Bool(b) => Bson::Boolean(*b),
        CellValue::Int(i) => {
            if let Ok(i32_val) = i32::try_from(*i) {
                Bson::Int32(i32_val)
            } else {
                Bson::Int64(*i)
            }
        }
        CellValue::Float(f) => Bson::Double(*f),
        CellValue::Text(s) => Bson::String(s.clone()),
        CellValue::Bytes(b) => Bson::Binary(bson::Binary {
            subtype: bson::spec::BinarySubtype::Generic,
            bytes: b.clone(),
        }),
    }
}

// ============================================================================
// 4. DbDriver Implementation
// ============================================================================

#[async_trait]
impl DbDriver for MongoDriver {
    fn kind(&self) -> DbKind {
        DbKind::Mongo
    }

    fn as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }

    async fn list_databases(&self) -> DbResult<Vec<String>> {
        let client = self.get_client().await?;
        client
            .list_database_names(None, None)
            .await
            .map_err(|e| DbError::Query(format!("list_database_names failed: {e}")))
    }

    async fn list_database_sizes(&self) -> DbResult<std::collections::HashMap<String, u64>> {
        let client = self.get_client().await?;
        let specs = client
            .list_databases(None, None)
            .await
            .map_err(|e| DbError::Query(format!("list_databases failed: {e}")))?;
        Ok(specs
            .into_iter()
            .map(|s| (s.name, s.size_on_disk))
            .collect())
    }

    async fn list_schema(&self) -> DbResult<DatabaseSchema> {
        let db = self.current_db().await?;
        let _db_name = db.name().to_string();

        let mut cursor = db
            .list_collections(None, None)
            .await
            .map_err(|e| DbError::Query(format!("list_collections failed: {e}")))?;

        let mut tables = Vec::new();
        while let Some(spec) = cursor
            .try_next()
            .await
            .map_err(|e| DbError::Query(format!("list_collections cursor error: {e}")))?
        {
            let coll_name = spec.name;
            if coll_name.starts_with("system.") {
                continue;
            }
            let is_view = matches!(
                spec.collection_type,
                mongodb::results::CollectionType::View
            );

            let coll = db.collection::<Document>(&coll_name);

            // Sample up to 50 documents to infer field names & BSON types.
            let mut field_types: BTreeMap<String, &'static str> = BTreeMap::new();
            let sample_opts = FindOptions::builder().limit(50).build();
            if let Ok(mut sample_cursor) = coll.find(Document::new(), sample_opts).await {
                while let Ok(Some(doc)) = sample_cursor.try_next().await {
                    for (k, v) in &doc {
                        let mv = bson_to_mongo_value(v);
                        if !matches!(mv, MongoValue::Null | MongoValue::Undefined) {
                            field_types.entry(k.clone()).or_insert_with(|| mv.type_name());
                        } else {
                            field_types.entry(k.clone()).or_insert("Null");
                        }
                    }
                }
            }

            let mut columns = Vec::new();
            if let Some(id_ty) = field_types.remove("_id") {
                columns.push(ColumnInfo {
                    name: "_id".to_string(),
                    data_type: id_ty.to_string(),
                    nullable: false,
                    is_primary_key: true,
                    default_value: None,
                });
            } else {
                columns.push(ColumnInfo {
                    name: "_id".to_string(),
                    data_type: "ObjectId".to_string(),
                    nullable: false,
                    is_primary_key: true,
                    default_value: None,
                });
            }
            for (name, ty) in field_types {
                columns.push(ColumnInfo {
                    name,
                    data_type: ty.to_string(),
                    nullable: true,
                    is_primary_key: false,
                    default_value: None,
                });
            }

            let mut indexes = Vec::new();
            if !is_view {
                if let Ok(mut idx_cursor) = coll.list_indexes(None).await {
                    while let Ok(Some(idx)) = idx_cursor.try_next().await {
                        let idx_name = idx
                            .options
                            .as_ref()
                            .and_then(|o| o.name.clone())
                            .unwrap_or_default();
                        let unique = idx
                            .options
                            .as_ref()
                            .and_then(|o| o.unique)
                            .unwrap_or(false);
                        let primary = idx_name == "_id_";
                        let cols: Vec<String> = idx.keys.keys().cloned().collect();
                        indexes.push(IndexInfo {
                            name: idx_name,
                            columns: cols,
                            unique: unique || primary,
                            primary,
                        });
                    }
                }
            }

            tables.push(TableInfo {
                schema: None,
                name: coll_name,
                is_view,
                columns,
                foreign_keys: Vec::new(),
                indexes,
            });
        }

        tables.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(DatabaseSchema {
            tables,
            routines: Vec::new(),
        })
    }

    async fn fetch_table(&self, query: &TableQuery) -> DbResult<QueryResult> {
        let start = Instant::now();
        let db = self.current_db().await?;
        let coll = db.collection::<Document>(&query.table);
        let filter = build_mongo_filter(query)?;

        let mut find_opts = FindOptions::default();

        if !query.sorts.is_empty() {
            let mut sort_doc = Document::new();
            for s in &query.sorts {
                let dir = match s.dir {
                    SortDir::Asc => 1_i32,
                    SortDir::Desc => -1_i32,
                };
                sort_doc.insert(s.column.clone(), dir);
            }
            find_opts.sort = Some(sort_doc);
        }

        if query.offset > 0 {
            find_opts.skip = Some(query.offset);
        }

        let fetch_limit = query.limit.saturating_add(1).min(i64::MAX as u64) as i64;
        if query.limit > 0 {
            find_opts.limit = Some(fetch_limit);
        }

        let mut cursor = coll
            .find(filter, find_opts)
            .await
            .map_err(|e| DbError::Query(format!("MongoDB find failed: {e}")))?;

        let mut docs: Vec<MongoValue> = Vec::new();
        let mut truncated = false;
        while let Some(doc) = cursor
            .try_next()
            .await
            .map_err(|e| DbError::Query(format!("MongoDB cursor error: {e}")))?
        {
            if query.limit > 0 && docs.len() as u64 >= query.limit {
                truncated = true;
                break;
            }
            docs.push(doc_to_mongo_value(&doc));
        }

        let (columns, rows) = flatten_docs_to_table(&docs);
        Ok(QueryResult {
            columns,
            rows,
            elapsed_ms: start.elapsed().as_millis(),
            affected_rows: None,
            executed_sql: Some(format!("db.getCollection({:?}).find(...)", query.table)),
            truncated,
            console_logs: Vec::new(),
            mongo: Some(MongoResult {
                collection: Some(query.table.clone()),
                docs,
                total_count: None,
                explain_json: None,
                is_explain: false,
            }),
        })
    }

    async fn count_table(&self, query: &TableQuery) -> DbResult<u64> {
        let db = self.current_db().await?;
        let coll = db.collection::<Document>(&query.table);
        let filter = build_mongo_filter(query)?;
        if filter.is_empty() {
            coll.estimated_document_count(None)
                .await
                .map_err(|e| DbError::Query(format!("estimatedDocumentCount failed: {e}")))
        } else {
            coll.count_documents(filter, None)
                .await
                .map_err(|e| DbError::Query(format!("countDocuments failed: {e}")))
        }
    }

    async fn execute_read_only(&self, sql: &str, max_rows: usize) -> DbResult<Vec<QueryResult>> {
        if nightdb_core::write_guard::is_mongo_javascript(sql) {
            return Err(DbError::Query(
                "JavaScript cannot run in read-only mode.".into(),
            ));
        }
        self.execute_script(sql, max_rows).await
    }

    async fn execute_script(&self, sql: &str, max_rows: usize) -> DbResult<Vec<QueryResult>> {
        self.run_script(sql, max_rows, None).await
    }

    async fn execute_script_streaming(
        &self,
        sql: &str,
        max_rows: usize,
        progress: ScriptProgressSink,
    ) -> DbResult<Vec<QueryResult>> {
        self.run_script(sql, max_rows, Some(progress)).await
    }

    async fn apply_changes(
        &self,
        _schema: Option<&str>,
        table: &str,
        changes: &[RowChange],
    ) -> DbResult<u64> {
        let db = self.current_db().await?;
        let coll = db.collection::<Document>(table);
        let mut affected = 0_u64;

        for change in changes {
            match change {
                RowChange::Update { key, set } => {
                    let mut filter = Document::new();
                    for (k, v) in key {
                        let bson_v = if k == "_id" {
                            cell_to_id_bson(v)
                        } else {
                            cell_to_bson(v)
                        };
                        filter.insert(k.clone(), bson_v);
                    }
                    let mut set_doc = Document::new();
                    for (k, v) in set {
                        set_doc.insert(k.clone(), cell_to_bson(v));
                    }
                    let res = coll
                        .update_one(filter, doc! { "$set": set_doc }, None)
                        .await
                        .map_err(|e| DbError::Query(format!("update_one failed: {e}")))?;
                    affected += res.modified_count.max(res.matched_count);
                }
                RowChange::Delete { key } => {
                    let mut filter = Document::new();
                    for (k, v) in key {
                        let bson_v = if k == "_id" {
                            cell_to_id_bson(v)
                        } else {
                            cell_to_bson(v)
                        };
                        filter.insert(k.clone(), bson_v);
                    }
                    let res = coll
                        .delete_one(filter, None)
                        .await
                        .map_err(|e| DbError::Query(format!("delete_one failed: {e}")))?;
                    affected += res.deleted_count;
                }
                RowChange::Cascade { .. } => {
                    return Err(DbError::Unsupported(
                        "MongoDB has no foreign keys to cascade.".into(),
                    ));
                }
                RowChange::Insert { values } => {
                    let mut doc = Document::new();
                    for (k, v) in values {
                        doc.insert(k.clone(), cell_to_bson(v));
                    }
                    coll.insert_one(doc, None)
                        .await
                        .map_err(|e| DbError::Query(format!("insert_one failed: {e}")))?;
                    affected += 1;
                }
            }
        }

        Ok(affected)
    }

    async fn table_ddl(&self, table: &TableInfo) -> DbResult<String> {
        let db = self.current_db().await?;
        let coll = db.collection::<Document>(&table.name);
        let mut lines = vec![format!("// Collection: {}.{}", db.name(), table.name)];
        lines.push(format!("db.createCollection({:?});", table.name));

        if let Ok(mut cursor) = coll.list_indexes(None).await {
            while let Ok(Some(idx)) = cursor.try_next().await {
                let idx_name = idx
                    .options
                    .as_ref()
                    .and_then(|o| o.name.clone())
                    .unwrap_or_default();
                if idx_name == "_id_" {
                    continue;
                }
                let keys_json =
                    serde_json::to_string(&idx.keys).unwrap_or_else(|_| "{}".to_string());
                let unique = idx
                    .options
                    .as_ref()
                    .and_then(|o| o.unique)
                    .unwrap_or(false);
                if unique {
                    lines.push(format!(
                        "db.getCollection({:?}).createIndex({keys_json}, {{ name: {idx_name:?}, unique: true }});",
                        table.name
                    ));
                } else {
                    lines.push(format!(
                        "db.getCollection({:?}).createIndex({keys_json}, {{ name: {idx_name:?} }});",
                        table.name
                    ));
                }
            }
        }
        Ok(lines.join("\n"))
    }

    async fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

// ============================================================================
// 5. Fast-Path MongoCommand Execution
// ============================================================================

impl MongoDriver {
    async fn execute_command(&self, cmd: MongoCommand, max_rows: usize) -> DbResult<QueryResult> {
        let start = Instant::now();
        let client = self.get_client().await?;
        let db_name = self.active_database().await;
        let db = client.database(&db_name);

        match cmd {
            MongoCommand::UseDb(new_db) => {
                self.set_active_database(&new_db).await;
                let doc = MongoValue::Document(vec![("switchedToDb".into(), MongoValue::String(new_db))]);
                Ok(docs_result(None, vec![doc], start, false, None))
            }
            MongoCommand::ShowDbs => {
                let names = client
                    .list_database_names(None, None)
                    .await
                    .map_err(|e| DbError::Query(format!("list_database_names failed: {e}")))?;
                let docs = names
                    .into_iter()
                    .map(|n| MongoValue::Document(vec![("name".into(), MongoValue::String(n))]))
                    .collect();
                Ok(docs_result(None, docs, start, false, None))
            }
            MongoCommand::ShowCollections => {
                let names = db
                    .list_collection_names(None)
                    .await
                    .map_err(|e| DbError::Query(format!("list_collection_names failed: {e}")))?;
                let docs = names
                    .into_iter()
                    .map(|n| MongoValue::Document(vec![("name".into(), MongoValue::String(n))]))
                    .collect();
                Ok(docs_result(None, docs, start, false, None))
            }
            MongoCommand::Find {
                collection,
                filter,
                projection,
                sort,
                skip,
                limit,
                explain,
            } => {
                let filter_doc = mongo_value_to_doc(&filter)?;
                if let Some(verbosity) = explain {
                    let mut find_cmd = doc! { "find": &collection, "filter": filter_doc };
                    if let Some(proj) = projection {
                        find_cmd.insert("projection", mongo_value_to_doc(&proj)?);
                    }
                    if let Some(s) = sort {
                        find_cmd.insert("sort", mongo_value_to_doc(&s)?);
                    }
                    if let Some(sk) = skip {
                        find_cmd.insert("skip", sk as i64);
                    }
                    if let Some(lim) = limit {
                        find_cmd.insert("limit", lim as i64);
                    }
                    let exp = db
                        .run_command(doc! { "explain": find_cmd, "verbosity": verbosity }, None)
                        .await
                        .map_err(|e| DbError::Query(format!("explain failed: {e}")))?;
                    let mv = doc_to_mongo_value(&exp);
                    let explain_json = mv.to_shell_json(0);
                    return Ok(docs_result(
                        Some(collection),
                        vec![mv],
                        start,
                        false,
                        Some(explain_json),
                    ));
                }

                let coll = db.collection::<Document>(&collection);
                let mut find_opts = FindOptions::default();
                if let Some(proj) = projection {
                    find_opts.projection = Some(mongo_value_to_doc(&proj)?);
                }
                if let Some(s) = sort {
                    find_opts.sort = Some(mongo_value_to_doc(&s)?);
                }
                if let Some(sk) = skip {
                    find_opts.skip = Some(sk);
                }
                let effective_limit = match (limit, max_rows) {
                    (Some(l), 0) => Some(l as i64),
                    (Some(l), m) => Some((l as usize).min(m) as i64),
                    (None, 0) => None,
                    (None, m) => Some(m.saturating_add(1) as i64),
                };
                if let Some(lim) = effective_limit {
                    find_opts.limit = Some(lim);
                }

                let mut cursor = coll
                    .find(filter_doc, find_opts)
                    .await
                    .map_err(|e| DbError::Query(format!("find failed: {e}")))?;
                let mut docs = Vec::new();
                let mut truncated = false;
                while let Some(doc) = cursor
                    .try_next()
                    .await
                    .map_err(|e| DbError::Query(format!("find cursor error: {e}")))?
                {
                    if max_rows > 0 && docs.len() >= max_rows {
                        truncated = true;
                        break;
                    }
                    docs.push(doc_to_mongo_value(&doc));
                }
                Ok(docs_result(Some(collection), docs, start, truncated, None))
            }
            MongoCommand::FindOne {
                collection,
                filter,
                projection,
            } => {
                let coll = db.collection::<Document>(&collection);
                let filter_doc = mongo_value_to_doc(&filter)?;
                let mut find_opts = FindOneOptions::default();
                if let Some(proj) = projection {
                    find_opts.projection = Some(mongo_value_to_doc(&proj)?);
                }
                let doc = coll
                    .find_one(filter_doc, find_opts)
                    .await
                    .map_err(|e| DbError::Query(format!("findOne failed: {e}")))?;
                let docs = doc.into_iter().map(|d| doc_to_mongo_value(&d)).collect();
                Ok(docs_result(Some(collection), docs, start, false, None))
            }
            MongoCommand::CountDocuments { collection, filter } => {
                let coll = db.collection::<Document>(&collection);
                let count = coll
                    .count_documents(mongo_value_to_doc(&filter)?, None)
                    .await
                    .map_err(|e| DbError::Query(format!("countDocuments failed: {e}")))?;
                let doc = MongoValue::Document(vec![("count".into(), MongoValue::Int64(count as i64))]);
                Ok(docs_result(Some(collection), vec![doc], start, false, None))
            }
            MongoCommand::EstimatedDocumentCount { collection } => {
                let coll = db.collection::<Document>(&collection);
                let count = coll
                    .estimated_document_count(None)
                    .await
                    .map_err(|e| DbError::Query(format!("estimatedDocumentCount failed: {e}")))?;
                let doc = MongoValue::Document(vec![("count".into(), MongoValue::Int64(count as i64))]);
                Ok(docs_result(Some(collection), vec![doc], start, false, None))
            }
            MongoCommand::Aggregate {
                collection,
                pipeline,
                explain,
            } => {
                let pipe_docs: Vec<Document> = pipeline
                    .iter()
                    .map(mongo_value_to_doc)
                    .collect::<DbResult<Vec<_>>>()?;

                if let Some(verbosity) = explain {
                    let agg_cmd = doc! {
                        "aggregate": &collection,
                        "pipeline": pipe_docs,
                        "cursor": {}
                    };
                    let exp = db
                        .run_command(doc! { "explain": agg_cmd, "verbosity": verbosity }, None)
                        .await
                        .map_err(|e| DbError::Query(format!("aggregate explain failed: {e}")))?;
                    let mv = doc_to_mongo_value(&exp);
                    let explain_json = mv.to_shell_json(0);
                    return Ok(docs_result(
                        Some(collection),
                        vec![mv],
                        start,
                        false,
                        Some(explain_json),
                    ));
                }

                let coll = db.collection::<Document>(&collection);
                let mut cursor = coll
                    .aggregate(pipe_docs, None)
                    .await
                    .map_err(|e| DbError::Query(format!("aggregate failed: {e}")))?;
                let mut docs = Vec::new();
                let mut truncated = false;
                while let Some(doc) = cursor
                    .try_next()
                    .await
                    .map_err(|e| DbError::Query(format!("aggregate cursor error: {e}")))?
                {
                    if max_rows > 0 && docs.len() >= max_rows {
                        truncated = true;
                        break;
                    }
                    docs.push(doc_to_mongo_value(&doc));
                }
                Ok(docs_result(Some(collection), docs, start, truncated, None))
            }
            MongoCommand::InsertOne { collection, doc } => {
                let coll = db.collection::<Document>(&collection);
                let res = coll
                    .insert_one(mongo_value_to_doc(&doc)?, None)
                    .await
                    .map_err(|e| DbError::Query(format!("insertOne failed: {e}")))?;
                let out = MongoValue::Document(vec![
                    ("acknowledged".into(), MongoValue::Boolean(true)),
                    ("insertedId".into(), bson_to_mongo_value(&res.inserted_id)),
                ]);
                let mut qr = docs_result(Some(collection), vec![out], start, false, None);
                qr.affected_rows = Some(1);
                Ok(qr)
            }
            MongoCommand::InsertMany { collection, docs } => {
                let coll = db.collection::<Document>(&collection);
                let bson_docs: Vec<Document> = docs
                    .iter()
                    .map(mongo_value_to_doc)
                    .collect::<DbResult<Vec<_>>>()?;
                let res = coll
                    .insert_many(bson_docs, None)
                    .await
                    .map_err(|e| DbError::Query(format!("insertMany failed: {e}")))?;
                let count = res.inserted_ids.len() as u64;
                let out = MongoValue::Document(vec![
                    ("acknowledged".into(), MongoValue::Boolean(true)),
                    ("insertedCount".into(), MongoValue::Int64(count as i64)),
                ]);
                let mut qr = docs_result(Some(collection), vec![out], start, false, None);
                qr.affected_rows = Some(count);
                Ok(qr)
            }
            MongoCommand::UpdateOne {
                collection,
                filter,
                update,
                options,
            } => {
                let coll = db.collection::<Document>(&collection);
                let upsert = extract_upsert(options.as_ref());
                let opts = UpdateOptions::builder().upsert(upsert).build();
                let res = coll
                    .update_one(
                        mongo_value_to_doc(&filter)?,
                        mongo_value_to_doc(&update)?,
                        opts,
                    )
                    .await
                    .map_err(|e| DbError::Query(format!("updateOne failed: {e}")))?;
                let mut fields = vec![
                    ("acknowledged".into(), MongoValue::Boolean(true)),
                    ("matchedCount".into(), MongoValue::Int64(res.matched_count as i64)),
                    ("modifiedCount".into(), MongoValue::Int64(res.modified_count as i64)),
                ];
                if let Some(upserted_id) = res.upserted_id {
                    fields.push(("upsertedId".into(), bson_to_mongo_value(&upserted_id)));
                }
                let out = MongoValue::Document(fields);
                let mut qr = docs_result(Some(collection), vec![out], start, false, None);
                qr.affected_rows = Some(res.modified_count);
                Ok(qr)
            }
            MongoCommand::UpdateMany {
                collection,
                filter,
                update,
                options,
            } => {
                let coll = db.collection::<Document>(&collection);
                let upsert = extract_upsert(options.as_ref());
                let opts = UpdateOptions::builder().upsert(upsert).build();
                let res = coll
                    .update_many(
                        mongo_value_to_doc(&filter)?,
                        mongo_value_to_doc(&update)?,
                        opts,
                    )
                    .await
                    .map_err(|e| DbError::Query(format!("updateMany failed: {e}")))?;
                let mut fields = vec![
                    ("acknowledged".into(), MongoValue::Boolean(true)),
                    ("matchedCount".into(), MongoValue::Int64(res.matched_count as i64)),
                    ("modifiedCount".into(), MongoValue::Int64(res.modified_count as i64)),
                ];
                if let Some(upserted_id) = res.upserted_id {
                    fields.push(("upsertedId".into(), bson_to_mongo_value(&upserted_id)));
                }
                let out = MongoValue::Document(fields);
                let mut qr = docs_result(Some(collection), vec![out], start, false, None);
                qr.affected_rows = Some(res.modified_count);
                Ok(qr)
            }
            MongoCommand::ReplaceOne {
                collection,
                filter,
                replacement,
                options,
            } => {
                let coll = db.collection::<Document>(&collection);
                let upsert = extract_upsert(options.as_ref());
                let opts = ReplaceOptions::builder().upsert(upsert).build();
                let res = coll
                    .replace_one(
                        mongo_value_to_doc(&filter)?,
                        mongo_value_to_doc(&replacement)?,
                        opts,
                    )
                    .await
                    .map_err(|e| DbError::Query(format!("replaceOne failed: {e}")))?;
                let mut fields = vec![
                    ("acknowledged".into(), MongoValue::Boolean(true)),
                    ("matchedCount".into(), MongoValue::Int64(res.matched_count as i64)),
                    ("modifiedCount".into(), MongoValue::Int64(res.modified_count as i64)),
                ];
                if let Some(upserted_id) = res.upserted_id {
                    fields.push(("upsertedId".into(), bson_to_mongo_value(&upserted_id)));
                }
                let out = MongoValue::Document(fields);
                let mut qr = docs_result(Some(collection), vec![out], start, false, None);
                qr.affected_rows = Some(res.modified_count);
                Ok(qr)
            }
            MongoCommand::DeleteOne { collection, filter } => {
                let coll = db.collection::<Document>(&collection);
                let res = coll
                    .delete_one(mongo_value_to_doc(&filter)?, None)
                    .await
                    .map_err(|e| DbError::Query(format!("deleteOne failed: {e}")))?;
                let out = MongoValue::Document(vec![
                    ("acknowledged".into(), MongoValue::Boolean(true)),
                    (
                        "deletedCount".into(),
                        MongoValue::Int64(res.deleted_count as i64),
                    ),
                ]);
                let mut qr = docs_result(Some(collection), vec![out], start, false, None);
                qr.affected_rows = Some(res.deleted_count);
                Ok(qr)
            }
            MongoCommand::DeleteMany { collection, filter } => {
                let coll = db.collection::<Document>(&collection);
                let res = coll
                    .delete_many(mongo_value_to_doc(&filter)?, None)
                    .await
                    .map_err(|e| DbError::Query(format!("deleteMany failed: {e}")))?;
                let out = MongoValue::Document(vec![
                    ("acknowledged".into(), MongoValue::Boolean(true)),
                    (
                        "deletedCount".into(),
                        MongoValue::Int64(res.deleted_count as i64),
                    ),
                ]);
                let mut qr = docs_result(Some(collection), vec![out], start, false, None);
                qr.affected_rows = Some(res.deleted_count);
                Ok(qr)
            }
            MongoCommand::CreateIndex {
                collection,
                keys,
                options,
            } => {
                let coll = db.collection::<Document>(&collection);
                let mut index_opts = IndexOptions::default();
                if let Some(MongoValue::Document(opts_fields)) = options {
                    for (k, v) in opts_fields {
                        match (k.as_str(), v) {
                            ("name", MongoValue::String(s)) => index_opts.name = Some(s),
                            ("unique", MongoValue::Boolean(b)) => index_opts.unique = Some(b),
                            ("sparse", MongoValue::Boolean(b)) => index_opts.sparse = Some(b),
                            _ => {}
                        }
                    }
                }
                let model = mongodb::IndexModel::builder()
                    .keys(mongo_value_to_doc(&keys)?)
                    .options(index_opts)
                    .build();
                let res = coll
                    .create_index(model, None)
                    .await
                    .map_err(|e| DbError::Query(format!("createIndex failed: {e}")))?;
                let out = MongoValue::Document(vec![(
                    "indexName".into(),
                    MongoValue::String(res.index_name),
                )]);
                Ok(docs_result(Some(collection), vec![out], start, false, None))
            }
            MongoCommand::DropIndex { collection, name } => {
                let coll = db.collection::<Document>(&collection);
                coll.drop_index(&name, None)
                    .await
                    .map_err(|e| DbError::Query(format!("dropIndex failed: {e}")))?;
                let out = MongoValue::Document(vec![
                    ("ok".into(), MongoValue::Int32(1)),
                    ("droppedIndex".into(), MongoValue::String(name)),
                ]);
                Ok(docs_result(Some(collection), vec![out], start, false, None))
            }
            MongoCommand::GetIndexes { collection } => {
                let coll = db.collection::<Document>(&collection);
                let mut cursor = coll
                    .list_indexes(None)
                    .await
                    .map_err(|e| DbError::Query(format!("getIndexes failed: {e}")))?;
                let mut docs = Vec::new();
                while let Some(idx) = cursor
                    .try_next()
                    .await
                    .map_err(|e| DbError::Query(format!("getIndexes cursor error: {e}")))?
                {
                    let name = idx
                        .options
                        .as_ref()
                        .and_then(|o| o.name.clone())
                        .unwrap_or_default();
                    let unique = idx
                        .options
                        .as_ref()
                        .and_then(|o| o.unique)
                        .unwrap_or(false);
                    docs.push(MongoValue::Document(vec![
                        ("name".into(), MongoValue::String(name)),
                        ("key".into(), doc_to_mongo_value(&idx.keys)),
                        ("unique".into(), MongoValue::Boolean(unique)),
                    ]));
                }
                Ok(docs_result(Some(collection), docs, start, false, None))
            }
            MongoCommand::DropCollection { collection } => {
                let coll = db.collection::<Document>(&collection);
                coll.drop(None)
                    .await
                    .map_err(|e| DbError::Query(format!("drop failed: {e}")))?;
                let out = MongoValue::Document(vec![
                    ("dropped".into(), MongoValue::String(collection.clone())),
                    ("ok".into(), MongoValue::Int32(1)),
                ]);
                Ok(docs_result(Some(collection), vec![out], start, false, None))
            }
        }
    }
}

fn extract_upsert(options: Option<&MongoValue>) -> bool {
    if let Some(MongoValue::Document(fields)) = options {
        for (k, v) in fields {
            if k == "upsert" {
                if let MongoValue::Boolean(b) = v {
                    return *b;
                }
            }
        }
    }
    false
}

pub(crate) fn docs_result(
    collection: Option<String>,
    docs: Vec<MongoValue>,
    start: Instant,
    truncated: bool,
    explain_json: Option<String>,
) -> QueryResult {
    let is_explain = explain_json.is_some();
    let (columns, rows) = flatten_docs_to_table(&docs);
    QueryResult {
        columns,
        rows,
        elapsed_ms: start.elapsed().as_millis(),
        affected_rows: None,
        executed_sql: None,
        truncated,
        console_logs: Vec::new(),
        mongo: Some(MongoResult {
            collection,
            docs,
            total_count: None,
            explain_json,
            is_explain,
        }),
    }
}

// ============================================================================
// 6. Boa JS Runtime Fallback (`execute_js_script`)
// ============================================================================

impl MongoDriver {
    /// Runs a script of Mongo shell commands, or hands it to the JS runtime. With `progress`
    /// set, JS console output and statement results are reported while the script runs.
    async fn run_script(
        &self,
        sql: &str,
        max_rows: usize,
        progress: Option<ScriptProgressSink>,
    ) -> DbResult<Vec<QueryResult>> {
        self.cancelled.store(false, Ordering::Relaxed);
        match nightdb_core::mongo::parse_mongo_script_with_sources(sql) {
            Ok(commands) => {
                let mut results = Vec::with_capacity(commands.len());
                for (cmd, src_stmt) in commands {
                    let outcome = if self.cancelled.load(Ordering::Relaxed) {
                        Err(DbError::Query("Query cancelled".into()))
                    } else {
                        self.execute_command(cmd, max_rows).await
                    };
                    let mut res = match outcome {
                        Ok(res) => res,
                        Err(e) if results.is_empty() => return Err(e),
                        Err(e) => {
                            return Err(DbError::Script {
                                message: e.to_string(),
                                results,
                            });
                        }
                    };
                    if res.executed_sql.as_deref().is_none_or(|s| s.trim().is_empty()) {
                        res.executed_sql = Some(src_stmt);
                    }
                    results.push(res);
                }
                Ok(results)
            }
            Err(e) if e == "REQUIRES_JS_RUNTIME" => {
                self.execute_js_script(sql, max_rows, progress).await
            }
            Err(e) => Err(DbError::Query(e)),
        }
    }

    async fn execute_js_script(
        &self,
        script: &str,
        max_rows: usize,
        progress: Option<ScriptProgressSink>,
    ) -> DbResult<Vec<QueryResult>> {
        let start = Instant::now();
        let client = self.get_client().await?.clone();
        let db_name = self.active_database().await;
        let handle = tokio::runtime::Handle::current();
        let script_owned = script.to_string();

        let output = tokio::task::spawn_blocking(move || {
            if crate::mongo_v8::is_v8_node_available() {
                crate::mongo_v8::run_v8_mongo_script_streaming(
                    Some(&client),
                    &db_name,
                    &handle,
                    &script_owned,
                    max_rows,
                    progress,
                )
            } else {
                run_boa_mongo_script(&client, &db_name, &handle, &script_owned, max_rows)
            }
        })
        .await
        .map_err(|e| DbError::Query(format!("JS runtime task panicked: {e}")))??;

        script_outcome(output, script, start, max_rows)
    }

    /// Executes a MongoDB JS script under the V8 Inspector (CDP) debugger.
    pub async fn debug_js_script(
        &self,
        script: &str,
        max_rows: usize,
        initial_breakpoints: Vec<u32>,
        initial_watches: Vec<String>,
        cmd_rx: std::sync::mpsc::Receiver<nightdb_core::mongo_debug::DebugCommand>,
        event_tx: std::sync::mpsc::Sender<nightdb_core::mongo_debug::DebugEvent>,
        aborted: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> DbResult<Vec<QueryResult>> {
        let start = Instant::now();
        let client = self.get_client().await?.clone();
        let db_name = self.active_database().await;
        let handle = tokio::runtime::Handle::current();
        let script_owned = script.to_string();

        let output = tokio::task::spawn_blocking(move || {
            crate::mongo_v8::debug_v8_mongo_script(
                Some(&client),
                &db_name,
                &handle,
                &script_owned,
                max_rows,
                initial_breakpoints,
                initial_watches,
                cmd_rx,
                event_tx,
                aborted,
            )
        })
        .await
        .map_err(|e| DbError::Query(format!("V8 debug task panicked: {e}")))??;

        script_outcome(output, script, start, max_rows)
    }
}

/// Turns a failed script into an error that keeps the results produced so far.
fn script_outcome(
    mut output: JsScriptOutput,
    script: &str,
    start: Instant,
    max_rows: usize,
) -> DbResult<Vec<QueryResult>> {
    let error = output.error.take();
    // A failed script has no final value, so only statements and logs can be left.
    let has_partial = !output.statements.is_empty() || !output.logs.is_empty();
    match error {
        None => Ok(script_results(output, script, start, max_rows)),
        Some(message) if has_partial => Err(DbError::Script {
            message,
            results: script_results(output, script, start, max_rows),
        }),
        Some(message) => Err(DbError::Query(message)),
    }
}

/// One result per top-level statement, or a single result for the script's final value.
fn script_results(
    output: JsScriptOutput,
    script: &str,
    start: Instant,
    max_rows: usize,
) -> Vec<QueryResult> {
    let executed_sql = Some(script.trim().to_string());
    if !output.statements.is_empty() {
        let mut results: Vec<QueryResult> = output
            .statements
            .into_iter()
            .map(|statement| statement_result(statement, executed_sql.clone(), max_rows, start))
            .collect();
        results[0].console_logs = output.logs;
        return results;
    }
    if output.docs.is_empty() && (!output.logs.is_empty() || output.affected_rows.is_some()) {
        return vec![QueryResult {
            elapsed_ms: start.elapsed().as_millis(),
            affected_rows: output.affected_rows,
            executed_sql,
            console_logs: output.logs,
            ..Default::default()
        }];
    }
    let mut res = docs_result(None, tabular_docs(output.docs), start, false, None);
    res.affected_rows = output.affected_rows;
    res.executed_sql = executed_sql;
    res.console_logs = output.logs;
    vec![res]
}

/// The result of one top-level statement of a JS script.
pub(crate) fn statement_result(
    statement: JsStatementOutput,
    executed_sql: Option<String>,
    max_rows: usize,
    start: Instant,
) -> QueryResult {
    let docs = tabular_docs(crate::mongo_v8::value_to_docs(statement.value, max_rows));
    let mut res = docs_result(None, docs, start, false, None);
    res.elapsed_ms = statement.elapsed_ms;
    res.affected_rows = statement.affected_rows;
    res.executed_sql = executed_sql;
    res
}

/// Puts scalars (e.g. a `countDocuments` result) into a `value` field so they show in a table.
fn tabular_docs(docs: Vec<MongoValue>) -> Vec<MongoValue> {
    docs.into_iter()
        .map(|doc| match doc {
            MongoValue::Document(_) => doc,
            other => MongoValue::Document(vec![("value".to_string(), other)]),
        })
        .collect()
}

#[derive(Debug, Clone)]
pub(crate) struct JsStatementOutput {
    pub(crate) value: serde_json::Value,
    pub(crate) affected_rows: Option<u64>,
    pub(crate) elapsed_ms: u128,
}

#[derive(Debug, Clone)]
pub(crate) struct JsWriteOp {
    pub(crate) db_name: String,
    pub(crate) coll_name: String,
    pub(crate) op: String,
    pub(crate) args_preview: String,
    pub(crate) result: serde_json::Value,
    pub(crate) affected: u64,
}

pub(crate) struct JsScriptOutput {
    pub(crate) docs: Vec<MongoValue>,
    pub(crate) logs: Vec<String>,
    pub(crate) affected_rows: Option<u64>,
    pub(crate) statements: Vec<JsStatementOutput>,
    pub(crate) error: Option<String>,
}

#[derive(Clone, boa_engine::Trace, boa_engine::Finalize)]
struct JsBridge {
    #[unsafe_ignore_trace]
    client: Client,
    #[unsafe_ignore_trace]
    db_name: Arc<Mutex<String>>,
    #[unsafe_ignore_trace]
    handle: tokio::runtime::Handle,
    #[unsafe_ignore_trace]
    logs: Arc<Mutex<Vec<String>>>,
    #[unsafe_ignore_trace]
    write_ops: Arc<Mutex<Vec<JsWriteOp>>>,
    max_rows: usize,
}

fn run_boa_mongo_script(
    client: &Client,
    db_name: &str,
    handle: &tokio::runtime::Handle,
    script: &str,
    max_rows: usize,
) -> DbResult<JsScriptOutput> {
    let mut ctx = Context::default();
    let logs = Arc::new(Mutex::new(Vec::new()));
    let write_ops = Arc::new(Mutex::new(Vec::new()));
    let bridge = JsBridge {
        client: client.clone(),
        db_name: Arc::new(Mutex::new(db_name.to_string())),
        handle: handle.clone(),
        logs: logs.clone(),
        write_ops: write_ops.clone(),
        max_rows,
    };

    register_mongo_globals(&mut ctx, &bridge)
        .map_err(|e| DbError::Query(format!("Failed to initialize JS runtime: {e}")))?;

    let mut val = ctx
        .eval(Source::from_bytes(script.as_bytes()))
        .map_err(|e| DbError::Query(format!("JS execution error: {e}")))?;

    // Auto-materialize unconsumed Mongo cursors (e.g. `db.coll.find(...).limit(20)` without `.toArray()`).
    if let Some(obj) = val.as_object() {
        let is_cursor = obj
            .get(js_string!("__nightdb_cursor"), &mut ctx)
            .map(|v| v.to_boolean())
            .unwrap_or(false);
        if is_cursor {
            if let Ok(to_array) = obj.get(js_string!("toArray"), &mut ctx) {
                if let Some(callable) = to_array.as_callable() {
                    val = callable
                        .call(&val, &[], &mut ctx)
                        .map_err(|e| DbError::Query(format!("Cursor evaluation error: {e}")))?;
                }
            }
        }
    }

    let mut out_docs = Vec::new();
    if !val.is_undefined() && !val.is_null() {
        let json_val = js_value_to_json(&val, &mut ctx)
            .map_err(|e| DbError::Query(format!("JS result conversion error: {e}")))?;
        match json_val {
            serde_json::Value::Array(arr) => {
                for item in arr.into_iter().take(if max_rows == 0 { usize::MAX } else { max_rows }) {
                    out_docs.push(MongoValue::from_json_value(&item));
                }
            }
            other => out_docs.push(MongoValue::from_json_value(&other)),
        }
    }

    let mut collected_logs = logs.lock().map(|g| g.clone()).unwrap_or_default();
    let collected_write_ops = write_ops.lock().map(|g| g.clone()).unwrap_or_default();
    let affected_rows = if collected_write_ops.is_empty() {
        None
    } else {
        let total = collected_write_ops.iter().map(|w| w.affected).sum();
        collected_logs.push(format_write_ops_log(&collected_write_ops));
        Some(total)
    };
    Ok(JsScriptOutput {
        docs: out_docs,
        logs: collected_logs,
        affected_rows,
        statements: Vec::new(),
        error: None,
    })
}

fn register_mongo_globals(ctx: &mut Context, bridge: &JsBridge) -> JsResult<()> {
    // ObjectId(hex?)
    let oid_fn = NativeFunction::from_copy_closure(|_this, args, ctx| {
        let hex = if let Some(arg) = args.first().filter(|v| !v.is_undefined()) {
            arg.to_string(ctx)?.to_std_string_escaped()
        } else {
            ObjectId::new().to_hex()
        };
        let obj = ObjectInitializer::new(ctx)
            .property(js_string!("$oid"), js_string!(hex), Attribute::all())
            .build();
        Ok(obj.into())
    });
    ctx.register_global_builtin_callable(js_string!("ObjectId"), 1, oid_fn)?;

    // ISODate(iso?)
    let iso_fn = NativeFunction::from_copy_closure(|_this, args, ctx| {
        let iso = if let Some(arg) = args.first().filter(|v| !v.is_undefined()) {
            arg.to_string(ctx)?.to_std_string_escaped()
        } else {
            chrono::Utc::now().to_rfc3339()
        };
        let obj = ObjectInitializer::new(ctx)
            .property(js_string!("$date"), js_string!(iso), Attribute::all())
            .build();
        Ok(obj.into())
    });
    ctx.register_global_builtin_callable(js_string!("ISODate"), 1, iso_fn)?;

    // NumberLong(v)
    let long_fn = NativeFunction::from_copy_closure(|_this, args, ctx| {
        let s = args.get_or_undefined(0).to_string(ctx)?.to_std_string_escaped();
        let obj = ObjectInitializer::new(ctx)
            .property(js_string!("$numberLong"), js_string!(s), Attribute::all())
            .build();
        Ok(obj.into())
    });
    ctx.register_global_builtin_callable(js_string!("NumberLong"), 1, long_fn)?;

    // NumberDecimal(v)
    let dec_fn = NativeFunction::from_copy_closure(|_this, args, ctx| {
        let s = args.get_or_undefined(0).to_string(ctx)?.to_std_string_escaped();
        let obj = ObjectInitializer::new(ctx)
            .property(js_string!("$numberDecimal"), js_string!(s), Attribute::all())
            .build();
        Ok(obj.into())
    });
    ctx.register_global_builtin_callable(js_string!("NumberDecimal"), 1, dec_fn)?;

    // print(...) and console.log(...)
    let print_fn = NativeFunction::from_copy_closure_with_captures(
        |_this, args, bridge, ctx| {
            let mut parts = Vec::with_capacity(args.len());
            for arg in args {
                if arg.is_object() {
                    if let Ok(json) = js_value_to_json(arg, ctx) {
                        parts.push(json.to_string());
                        continue;
                    }
                }
                parts.push(arg.to_string(ctx)?.to_std_string_escaped());
            }
            if let Ok(mut guard) = bridge.logs.lock() {
                guard.push(parts.join(" "));
            }
            Ok(JsValue::undefined())
        },
        bridge.clone(),
    );
    let print_obj = print_fn.clone().to_js_function(ctx.realm());
    ctx.register_global_builtin_callable(js_string!("print"), 1, print_fn)?;

    let console_obj = ObjectInitializer::new(ctx)
        .property(js_string!("log"), print_obj.clone(), Attribute::all())
        .property(js_string!("info"), print_obj.clone(), Attribute::all())
        .property(js_string!("warn"), print_obj.clone(), Attribute::all())
        .property(js_string!("error"), print_obj.clone(), Attribute::all())
        .property(js_string!("debug"), print_obj, Attribute::all())
        .build();
    ctx.register_global_property(js_string!("console"), console_obj, Attribute::all())?;

    // Internal __nightdb_exec(dbName, collName, op, argsJson)
    let exec_fn = NativeFunction::from_copy_closure_with_captures(
        |_this, args, bridge, ctx| {
            let db_override = args.get_or_undefined(0).to_string(ctx)?.to_std_string_escaped();
            let coll_name = args.get_or_undefined(1).to_string(ctx)?.to_std_string_escaped();
            let op = args.get_or_undefined(2).to_string(ctx)?.to_std_string_escaped();
            let args_json_str = args.get_or_undefined(3).to_string(ctx)?.to_std_string_escaped();

            let parsed_args: serde_json::Value = serde_json::from_str(&args_json_str)
                .map_err(|e| JsError::from_opaque(js_string!(e.to_string()).into()))?;

            let target_db = if db_override.is_empty() {
                bridge.db_name.lock().map(|g| g.clone()).unwrap_or_default()
            } else {
                db_override
            };

            let res = bridge
                .handle
                .block_on(exec_bridge_op(
                    &bridge.client,
                    &target_db,
                    &coll_name,
                    &op,
                    &parsed_args,
                    bridge.max_rows,
                ))
                .map_err(|e| JsError::from_opaque(js_string!(e.to_string()).into()))?;

            if is_write_or_ddl_op(&op) {
                if let Ok(mut guard) = bridge.write_ops.lock() {
                    guard.push(JsWriteOp {
                        db_name: target_db,
                        coll_name,
                        op: op.clone(),
                        args_preview: format_js_args_preview(&op, &parsed_args),
                        affected: write_op_affected(&op, &res),
                        result: res.clone(),
                    });
                }
            }

            let res_str = serde_json::to_string(&res)
                .map_err(|e| JsError::from_opaque(js_string!(e.to_string()).into()))?;
            let json_parse = ctx
                .global_object()
                .get(js_string!("JSON"), ctx)?
                .as_object()
                .ok_or_else(|| JsError::from_opaque(js_string!("Missing JSON").into()))?
                .get(js_string!("parse"), ctx)?;
            let parse_fn = json_parse
                .as_callable()
                .ok_or_else(|| JsError::from_opaque(js_string!("JSON.parse not callable").into()))?;
            parse_fn.call(&JsValue::undefined(), &[js_string!(res_str).into()], ctx)
        },
        bridge.clone(),
    );
    ctx.register_global_builtin_callable(js_string!("__nightdb_exec"), 4, exec_fn)?;

    // Bootstrap lightweight `db` + cursor wrapper using ES6 Proxy.
    let bootstrap = r#"
        (function() {
            // JSON.stringify s Date -> $date, aby sa dátumy v dotazoch posielali ako BSON Date (nie ako text)
            function __ejsonStr(v) {
                return JSON.stringify(v, function (k, val) {
                    const raw = this[k];
                    return (raw instanceof Date) ? { $date: raw.toISOString() } : val;
                });
            }
            function makeCursor(dbName, collName, filter, proj) {
                const state = {
                    filter: filter || {},
                    projection: proj || null,
                    sort: null,
                    skip: null,
                    limit: null
                };
                const cursor = {
                    sort(s) { state.sort = s; return cursor; },
                    skip(n) { state.skip = n; return cursor; },
                    limit(n) { state.limit = n; return cursor; },
                    projection(p) { state.projection = p; return cursor; },
                    toArray() {
                        return __nightdb_exec(dbName, collName, "find", __ejsonStr(Object.assign({}, state, { limit: state.limit === null ? 0 : state.limit })));
                    },
                    forEach(fn) {
                        const rows = cursor.toArray();
                        for (let i = 0; i < rows.length; i++) fn(rows[i], i);
                    },
                    map(fn) {
                        return cursor.toArray().map(fn);
                    },
                    count() {
                        return __nightdb_exec(dbName, collName, "countDocuments", __ejsonStr([state.filter]));
                    },
                    pretty() {
                        return cursor;
                    },
                    toJSON() {
                        return cursor.toArray();
                    }
                };
                Object.defineProperty(cursor, "__nightdb_cursor", { value: true, enumerable: false });
                return cursor;
            }

            function makeCollection(dbName, collName) {
                return {
                    find(filter, proj) { return makeCursor(dbName, collName, filter, proj); },
                    bulkWrite(ops) {
                        const self = this;
                        const res = { ok: 1, insertedCount: 0, matchedCount: 0, modifiedCount: 0, deletedCount: 0, upsertedCount: 0 };
                        (ops || []).forEach(function (op) {
                            const kind = Object.keys(op)[0];
                            const a = op[kind];
                            let r;
                            if (kind === "insertOne") { self.insertOne(a.document); res.insertedCount += 1; return; }
                            if (kind === "updateOne") r = self.updateOne(a.filter, a.update, { upsert: !!a.upsert });
                            else if (kind === "updateMany") r = self.updateMany(a.filter, a.update, { upsert: !!a.upsert });
                            else if (kind === "replaceOne") r = self.replaceOne(a.filter, a.replacement, { upsert: !!a.upsert });
                            else if (kind === "deleteOne") { r = self.deleteOne(a.filter); res.deletedCount += (r && r.deletedCount) || 0; return; }
                            else if (kind === "deleteMany") { r = self.deleteMany(a.filter); res.deletedCount += (r && r.deletedCount) || 0; return; }
                            else throw new Error("bulkWrite: nepodporovana operacia " + kind);
                            res.matchedCount += (r && r.matchedCount) || 0;
                            res.modifiedCount += (r && r.modifiedCount) || 0;
                            if (r && r.upsertedId) res.upsertedCount += 1;
                        });
                        return res;
                    },
                    findOne(filter, proj) {
                        return __nightdb_exec(dbName, collName, "findOne", __ejsonStr([filter || {}, proj || null]));
                    },
                    countDocuments(filter) {
                        return __nightdb_exec(dbName, collName, "countDocuments", __ejsonStr([filter || {}]));
                    },
                    estimatedDocumentCount() {
                        return __nightdb_exec(dbName, collName, "estimatedDocumentCount", "[]");
                    },
                    aggregate(pipeline) {
                        return __nightdb_exec(dbName, collName, "aggregate", __ejsonStr([pipeline || []]));
                    },
                    insertOne(doc) {
                        return __nightdb_exec(dbName, collName, "insertOne", __ejsonStr([doc]));
                    },
                    insertMany(docs) {
                        return __nightdb_exec(dbName, collName, "insertMany", __ejsonStr([docs]));
                    },
                    updateOne(filter, update, opts) {
                        return __nightdb_exec(dbName, collName, "updateOne", __ejsonStr([filter, update, opts || {}]));
                    },
                    updateMany(filter, update, opts) {
                        return __nightdb_exec(dbName, collName, "updateMany", __ejsonStr([filter, update, opts || {}]));
                    },
                    replaceOne(filter, replacement, opts) {
                        return __nightdb_exec(dbName, collName, "replaceOne", __ejsonStr([filter, replacement, opts || {}]));
                    },
                    deleteOne(filter) {
                        return __nightdb_exec(dbName, collName, "deleteOne", __ejsonStr([filter || {}]));
                    },
                    deleteMany(filter) {
                        return __nightdb_exec(dbName, collName, "deleteMany", __ejsonStr([filter || {}]));
                    },
                    createIndex(keys, opts) {
                        return __nightdb_exec(dbName, collName, "createIndex", __ejsonStr([keys, opts || {}]));
                    },
                    dropIndex(name) {
                        return __nightdb_exec(dbName, collName, "dropIndex", __ejsonStr([name]));
                    },
                    getIndexes() {
                        return __nightdb_exec(dbName, collName, "getIndexes", "[]");
                    },
                    drop() {
                        return __nightdb_exec(dbName, collName, "drop", "[]");
                    }
                };
            }

            function makeDb(dbName) {
                const base = {
                    getCollection(name) { return makeCollection(dbName, name); },
                    getSiblingDB(other) { return makeDb(other); },
                    getCollectionNames() {
                        return __nightdb_exec(dbName, "", "listCollectionNames", "[]");
                    }
                };
                return new Proxy(base, {
                    get(target, prop) {
                        if (prop in target) return target[prop];
                        if (typeof prop === "string") return makeCollection(dbName, prop);
                        return undefined;
                    }
                });
            }

            globalThis.db = makeDb("");
        })();
    "#;
    ctx.eval(Source::from_bytes(bootstrap.as_bytes()))?;
    Ok(())
}

fn js_value_to_json(val: &JsValue, ctx: &mut Context) -> JsResult<serde_json::Value> {
    let json_obj = ctx
        .global_object()
        .get(js_string!("JSON"), ctx)?
        .as_object()
        .ok_or_else(|| JsError::from_opaque(js_string!("Missing JSON").into()))?;
    let stringify = json_obj
        .get(js_string!("stringify"), ctx)?
        .as_callable()
        .ok_or_else(|| JsError::from_opaque(js_string!("JSON.stringify not callable").into()))?;
    let res = stringify.call(&JsValue::undefined(), &[val.clone()], ctx)?;
    if res.is_undefined() {
        return Ok(serde_json::Value::Null);
    }
    let s = res.to_string(ctx)?.to_std_string_escaped();
    serde_json::from_str(&s).map_err(|e| JsError::from_opaque(js_string!(e.to_string()).into()))
}

pub(crate) async fn exec_bridge_op(
    client: &Client,
    db_name: &str,
    coll_name: &str,
    op: &str,
    args: &serde_json::Value,
    max_rows: usize,
) -> DbResult<serde_json::Value> {
    let db = client.database(db_name);
    if op == "listCollectionNames" {
        let names = db
            .list_collection_names(None)
            .await
            .map_err(|e| DbError::Query(format!("list_collection_names failed: {e}")))?;
        return Ok(serde_json::Value::Array(
            names.into_iter().map(serde_json::Value::String).collect(),
        ));
    }

    let coll = db.collection::<Document>(coll_name);
    match op {
        "find" => {
            let filter = args
                .get("filter")
                .map(|v| mongo_value_to_doc(&MongoValue::from_json_value(v)))
                .transpose()?
                .unwrap_or_default();
            let mut find_opts = FindOptions::default();
            if let Some(proj) = args.get("projection").filter(|v| !v.is_null()) {
                find_opts.projection =
                    Some(mongo_value_to_doc(&MongoValue::from_json_value(proj))?);
            }
            if let Some(sort) = args.get("sort").filter(|v| !v.is_null()) {
                find_opts.sort = Some(mongo_value_to_doc(&MongoValue::from_json_value(sort))?);
            }
            if let Some(skip) = args.get("skip").and_then(|v| v.as_u64()) {
                find_opts.skip = Some(skip);
            }
            let limit = args
                .get("limit")
                .and_then(|v| v.as_i64())
                .or_else(|| if max_rows > 0 { Some(max_rows as i64) } else { None });
            if let Some(l) = limit {
                find_opts.limit = Some(l);
            }
            let mut cursor = coll
                .find(filter, find_opts)
                .await
                .map_err(|e| DbError::Query(format!("find failed: {e}")))?;
            let mut out = Vec::new();
            while let Some(doc) = cursor
                .try_next()
                .await
                .map_err(|e| DbError::Query(format!("cursor error: {e}")))?
            {
                out.push(doc_to_mongo_value(&doc).to_json_value());
            }
            Ok(serde_json::Value::Array(out))
        }
        "findOne" => {
            let filter = args
                .get(0)
                .map(|v| mongo_value_to_doc(&MongoValue::from_json_value(v)))
                .transpose()?
                .unwrap_or_default();
            let mut find_opts = FindOneOptions::default();
            if let Some(proj) = args.get(1).filter(|v| !v.is_null()) {
                find_opts.projection =
                    Some(mongo_value_to_doc(&MongoValue::from_json_value(proj))?);
            }
            let doc = coll
                .find_one(filter, find_opts)
                .await
                .map_err(|e| DbError::Query(format!("findOne failed: {e}")))?;
            Ok(doc
                .map(|d| doc_to_mongo_value(&d).to_json_value())
                .unwrap_or(serde_json::Value::Null))
        }
        "countDocuments" => {
            let filter = args
                .get(0)
                .map(|v| mongo_value_to_doc(&MongoValue::from_json_value(v)))
                .transpose()?
                .unwrap_or_default();
            let count = coll
                .count_documents(filter, None)
                .await
                .map_err(|e| DbError::Query(format!("countDocuments failed: {e}")))?;
            Ok(serde_json::json!(count))
        }
        "estimatedDocumentCount" => {
            let count = coll
                .estimated_document_count(None)
                .await
                .map_err(|e| DbError::Query(format!("estimatedDocumentCount failed: {e}")))?;
            Ok(serde_json::json!(count))
        }
        "aggregate" => {
            let pipe_arr = args
                .get(0)
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let pipe_docs: Vec<Document> = pipe_arr
                .iter()
                .map(|v| mongo_value_to_doc(&MongoValue::from_json_value(v)))
                .collect::<DbResult<Vec<_>>>()?;
            let mut cursor = coll
                .aggregate(pipe_docs, None)
                .await
                .map_err(|e| DbError::Query(format!("aggregate failed: {e}")))?;
            let mut out = Vec::new();
            while let Some(doc) = cursor
                .try_next()
                .await
                .map_err(|e| DbError::Query(format!("aggregate cursor error: {e}")))?
            {
                out.push(doc_to_mongo_value(&doc).to_json_value());
            }
            Ok(serde_json::Value::Array(out))
        }
        "insertOne" => {
            let doc = args
                .get(0)
                .ok_or_else(|| DbError::Query("insertOne requires a document".into()))?;
            let res = coll
                .insert_one(mongo_value_to_doc(&MongoValue::from_json_value(doc))?, None)
                .await
                .map_err(|e| DbError::Query(format!("insertOne failed: {e}")))?;
            Ok(serde_json::json!({
                "acknowledged": true,
                "insertedId": bson_to_mongo_value(&res.inserted_id).to_json_value()
            }))
        }
        "insertMany" => {
            let docs_arr = args
                .get(0)
                .and_then(|v| v.as_array())
                .ok_or_else(|| DbError::Query("insertMany requires an array".into()))?;
            let docs: Vec<Document> = docs_arr
                .iter()
                .map(|v| mongo_value_to_doc(&MongoValue::from_json_value(v)))
                .collect::<DbResult<Vec<_>>>()?;
            let res = coll
                .insert_many(docs, None)
                .await
                .map_err(|e| DbError::Query(format!("insertMany failed: {e}")))?;
            Ok(serde_json::json!({
                "acknowledged": true,
                "insertedCount": res.inserted_ids.len()
            }))
        }
        "updateOne" => {
            let filter = mongo_value_to_doc(&MongoValue::from_json_value(
                args.get(0).unwrap_or(&serde_json::Value::Null),
            ))?;
            let update = mongo_value_to_doc(&MongoValue::from_json_value(
                args.get(1).unwrap_or(&serde_json::Value::Null),
            ))?;
            let upsert = args
                .get(2)
                .and_then(|o| o.get("upsert"))
                .and_then(|u| u.as_bool())
                .unwrap_or(false);
            let opts = UpdateOptions::builder().upsert(upsert).build();
            let res = coll
                .update_one(filter, update, opts)
                .await
                .map_err(|e| DbError::Query(format!("updateOne failed: {e}")))?;
            let mut out = serde_json::json!({
                "acknowledged": true,
                "matchedCount": res.matched_count,
                "modifiedCount": res.modified_count
            });
            if let Some(upserted_id) = res.upserted_id {
                out["upsertedId"] = bson_to_mongo_value(&upserted_id).to_json_value();
            }
            Ok(out)
        }
        "updateMany" => {
            let filter = mongo_value_to_doc(&MongoValue::from_json_value(
                args.get(0).unwrap_or(&serde_json::Value::Null),
            ))?;
            let update = mongo_value_to_doc(&MongoValue::from_json_value(
                args.get(1).unwrap_or(&serde_json::Value::Null),
            ))?;
            let upsert = args
                .get(2)
                .and_then(|o| o.get("upsert"))
                .and_then(|u| u.as_bool())
                .unwrap_or(false);
            let opts = UpdateOptions::builder().upsert(upsert).build();
            let res = coll
                .update_many(filter, update, opts)
                .await
                .map_err(|e| DbError::Query(format!("updateMany failed: {e}")))?;
            let mut out = serde_json::json!({
                "acknowledged": true,
                "matchedCount": res.matched_count,
                "modifiedCount": res.modified_count
            });
            if let Some(upserted_id) = res.upserted_id {
                out["upsertedId"] = bson_to_mongo_value(&upserted_id).to_json_value();
            }
            Ok(out)
        }
        "replaceOne" => {
            let filter = mongo_value_to_doc(&MongoValue::from_json_value(
                args.get(0).unwrap_or(&serde_json::Value::Null),
            ))?;
            let replacement = mongo_value_to_doc(&MongoValue::from_json_value(
                args.get(1).unwrap_or(&serde_json::Value::Null),
            ))?;
            let upsert = args
                .get(2)
                .and_then(|o| o.get("upsert"))
                .and_then(|u| u.as_bool())
                .unwrap_or(false);
            let opts = ReplaceOptions::builder().upsert(upsert).build();
            let res = coll
                .replace_one(filter, replacement, opts)
                .await
                .map_err(|e| DbError::Query(format!("replaceOne failed: {e}")))?;
            let mut out = serde_json::json!({
                "acknowledged": true,
                "matchedCount": res.matched_count,
                "modifiedCount": res.modified_count
            });
            if let Some(upserted_id) = res.upserted_id {
                out["upsertedId"] = bson_to_mongo_value(&upserted_id).to_json_value();
            }
            Ok(out)
        }
        "deleteOne" => {
            let filter = mongo_value_to_doc(&MongoValue::from_json_value(
                args.get(0).unwrap_or(&serde_json::Value::Null),
            ))?;
            let res = coll
                .delete_one(filter, None)
                .await
                .map_err(|e| DbError::Query(format!("deleteOne failed: {e}")))?;
            Ok(serde_json::json!({
                "acknowledged": true,
                "deletedCount": res.deleted_count
            }))
        }
        "deleteMany" => {
            let filter = mongo_value_to_doc(&MongoValue::from_json_value(
                args.get(0).unwrap_or(&serde_json::Value::Null),
            ))?;
            let res = coll
                .delete_many(filter, None)
                .await
                .map_err(|e| DbError::Query(format!("deleteMany failed: {e}")))?;
            Ok(serde_json::json!({
                "acknowledged": true,
                "deletedCount": res.deleted_count
            }))
        }
        "createIndex" => {
            let keys = mongo_value_to_doc(&MongoValue::from_json_value(
                args.get(0).unwrap_or(&serde_json::Value::Null),
            ))?;
            let mut idx_opts = IndexOptions::default();
            if let Some(opts) = args.get(1).and_then(|v| v.as_object()) {
                if let Some(name) = opts.get("name").and_then(|v| v.as_str()) {
                    idx_opts.name = Some(name.to_string());
                }
                if let Some(unique) = opts.get("unique").and_then(|v| v.as_bool()) {
                    idx_opts.unique = Some(unique);
                }
            }
            let model = mongodb::IndexModel::builder()
                .keys(keys)
                .options(idx_opts)
                .build();
            let res = coll
                .create_index(model, None)
                .await
                .map_err(|e| DbError::Query(format!("createIndex failed: {e}")))?;
            Ok(serde_json::json!({ "indexName": res.index_name }))
        }
        "dropIndex" => {
            let name = args
                .get(0)
                .and_then(|v| v.as_str())
                .ok_or_else(|| DbError::Query("dropIndex requires index name".into()))?;
            coll.drop_index(name, None)
                .await
                .map_err(|e| DbError::Query(format!("dropIndex failed: {e}")))?;
            Ok(serde_json::json!({ "ok": 1 }))
        }
        "getIndexes" => {
            let mut cursor = coll
                .list_indexes(None)
                .await
                .map_err(|e| DbError::Query(format!("getIndexes failed: {e}")))?;
            let mut out = Vec::new();
            while let Some(idx) = cursor
                .try_next()
                .await
                .map_err(|e| DbError::Query(format!("getIndexes cursor error: {e}")))?
            {
                let name = idx
                    .options
                    .as_ref()
                    .and_then(|o| o.name.clone())
                    .unwrap_or_default();
                out.push(serde_json::json!({
                    "name": name,
                    "key": doc_to_mongo_value(&idx.keys).to_json_value()
                }));
            }
            Ok(serde_json::Value::Array(out))
        }
        "drop" => {
            coll.drop(None)
                .await
                .map_err(|e| DbError::Query(format!("drop failed: {e}")))?;
            Ok(serde_json::json!({ "ok": 1 }))
        }
        other => Err(DbError::Unsupported(format!(
            "Unsupported JS collection method: {other}"
        ))),
    }
}

pub(crate) fn is_write_or_ddl_op(op: &str) -> bool {
    matches!(
        op,
        "insertOne"
            | "insertMany"
            | "updateOne"
            | "updateMany"
            | "replaceOne"
            | "deleteOne"
            | "deleteMany"
            | "createIndex"
            | "dropIndex"
            | "drop"
    )
}

pub(crate) fn write_op_affected(op: &str, res: &serde_json::Value) -> u64 {
    match op {
        "insertOne" => 1,
        "insertMany" => res
            .get("insertedCount")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        "updateOne" | "updateMany" | "replaceOne" => res
            .get("modifiedCount")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        "deleteOne" | "deleteMany" => res
            .get("deletedCount")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        _ => 0,
    }
}

fn truncate_preview(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i >= max_chars {
            out.push_str("...");
            break;
        }
        out.push(ch);
    }
    out
}

pub(crate) fn format_js_args_preview(op: &str, args: &serde_json::Value) -> String {
    const MAX_PREVIEW: usize = 100;
    match op {
        "drop" => String::new(),
        "insertMany" => {
            let count = args.get(0).and_then(|v| v.as_array()).map_or(0, |a| a.len());
            format!("{count} docs")
        }
        "updateOne" | "updateMany" | "replaceOne" => {
            let filter = args
                .get(0)
                .map(|v| serde_json::to_string(v).unwrap_or_default())
                .unwrap_or_default();
            format!("{}, ...", truncate_preview(&filter, MAX_PREVIEW))
        }
        _ => {
            let first = args
                .get(0)
                .map(|v| serde_json::to_string(v).unwrap_or_default())
                .unwrap_or_default();
            truncate_preview(&first, MAX_PREVIEW)
        }
    }
}

pub(crate) fn format_write_ops_log(ops: &[JsWriteOp]) -> String {
    const MAX_LOGGED_WRITE_OPS: usize = 200;
    let mut blocks = Vec::with_capacity(ops.len().min(MAX_LOGGED_WRITE_OPS) + 2);

    for op in ops.iter().take(MAX_LOGGED_WRITE_OPS) {
        let target = if op.db_name.is_empty() {
            op.coll_name.clone()
        } else {
            format!("{}.{}", op.db_name, op.coll_name)
        };
        let pretty_res =
            serde_json::to_string_pretty(&op.result).unwrap_or_else(|_| op.result.to_string());
        blocks.push(format!(
            "{target}.{}({}) ->\n{pretty_res}",
            op.op, op.args_preview
        ));
    }

    if ops.len() > MAX_LOGGED_WRITE_OPS {
        blocks.push(format!(
            "... ({} more operations omitted)",
            ops.len() - MAX_LOGGED_WRITE_OPS
        ));
    }

    if ops.len() > 1 {
        let mut inserted = 0_u64;
        let mut matched = 0_u64;
        let mut modified = 0_u64;
        let mut deleted = 0_u64;
        let mut has_insert = false;
        let mut has_update = false;
        let mut has_delete = false;

        for op in ops {
            match op.op.as_str() {
                "insertOne" => {
                    has_insert = true;
                    inserted += 1;
                }
                "insertMany" => {
                    has_insert = true;
                    inserted += op
                        .result
                        .get("insertedCount")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                }
                "updateOne" | "updateMany" | "replaceOne" => {
                    has_update = true;
                    matched += op
                        .result
                        .get("matchedCount")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                    modified += op
                        .result
                        .get("modifiedCount")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                }
                "deleteOne" | "deleteMany" => {
                    has_delete = true;
                    deleted += op
                        .result
                        .get("deletedCount")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                }
                _ => {}
            }
        }

        let mut parts = Vec::new();
        if has_insert {
            parts.push(format!("inserted: {inserted}"));
        }
        if has_update {
            parts.push(format!("matched: {matched}, modified: {modified}"));
        }
        if has_delete {
            parts.push(format!("deleted: {deleted}"));
        }
        if parts.is_empty() {
            blocks.push(format!("Summary: {} operations", ops.len()));
        } else {
            blocks.push(format!(
                "Summary: {} operations ({})",
                ops.len(),
                parts.join(", ")
            ));
        }
    }

    blocks.join("\n\n")
}

// ============================================================================
// 7. Collection Copy Engine
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MongoCopyConflictMode {
    /// Fail immediately if a duplicate `_id` is encountered.
    ErrorOnDuplicate,
    /// Insert with `ordered(false)` and ignore duplicate-key (E11000) errors.
    #[default]
    SkipExisting,
    /// Upsert each document by `_id` using `replace_one(..., upsert = true)`.
    OverwriteSameId,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MongoCopyReport {
    pub copied_docs: u64,
    pub copied_indexes: u64,
    pub collections_processed: usize,
}

pub async fn copy_collections(
    src: &MongoDriver,
    src_db: &str,
    dst: &MongoDriver,
    dst_db: &str,
    opts: &[MongoCopyOptions],
) -> DbResult<MongoCopyReport> {
    copy_collections_with_mode(
        src,
        src_db,
        dst,
        dst_db,
        opts,
        MongoCopyConflictMode::SkipExisting,
    )
    .await
}

#[derive(Debug, Clone, Default)]
pub struct MongoCopyProgress {
    pub phase: String,
    pub collection: String,
    pub collection_index: usize,
    pub collection_total: usize,
    pub docs_copied: u64,
    pub docs_total: Option<u64>,
    pub total_docs_copied: u64,
    pub total_indexes_copied: u64,
    /// The server copies the documents itself, so there are no batches to tune.
    pub server_side: bool,
}

/// Settings of a running copy. The batch size and the number of parallel writes
/// may be changed while it runs.
#[derive(Debug)]
pub struct MongoCopyTuning {
    pub batch_size: AtomicUsize,
    pub parallel: AtomicUsize,
    /// Source and target are the same server, so it can copy on its own.
    pub same_server: bool,
}

impl MongoCopyTuning {
    pub fn new(same_server: bool) -> Self {
        Self {
            batch_size: AtomicUsize::new(1000),
            parallel: AtomicUsize::new(8),
            same_server,
        }
    }
}

pub async fn copy_collections_with_mode(
    src: &MongoDriver,
    src_db: &str,
    dst: &MongoDriver,
    dst_db: &str,
    opts: &[MongoCopyOptions],
    conflict_mode: MongoCopyConflictMode,
) -> DbResult<MongoCopyReport> {
    let tuning = MongoCopyTuning::new(false);
    copy_collections_with_progress(
        src,
        src_db,
        dst,
        dst_db,
        opts,
        conflict_mode,
        &tuning,
        None,
        |_| {},
    )
    .await
}

pub async fn copy_collections_with_progress<F>(
    src: &MongoDriver,
    src_db: &str,
    dst: &MongoDriver,
    dst_db: &str,
    opts: &[MongoCopyOptions],
    conflict_mode: MongoCopyConflictMode,
    tuning: &MongoCopyTuning,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    mut on_progress: F,
) -> DbResult<MongoCopyReport>
where
    F: FnMut(MongoCopyProgress),
{
    let is_cancelled = || {
        cancel.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed))
    };

    let src_client = src.get_client().await?;
    let dst_client = dst.get_client().await?;
    let src_database = src_client.database(src_db);

    let mut report = MongoCopyReport::default();
    let total_colls = opts.len();

    for (idx, opt) in opts.iter().enumerate() {
        if is_cancelled() {
            return Err(DbError::Query("Copy cancelled by user".into()));
        }

        let target_db_name = opt
            .target_db
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(dst_db);
        let dst_database = dst_client.database(target_db_name);

        let src_coll = src_database.collection::<Document>(&opt.source_collection);
        let dst_coll = dst_database.collection::<Document>(&opt.target_collection);

        let filter_doc = match opt.filter.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => {
                let json: serde_json::Value = serde_json::from_str(raw)
                    .map_err(|e| DbError::Query(format!("Invalid copy filter JSON: {e}")))?;
                mongo_value_to_doc(&MongoValue::from_json_value(&json))?
            }
            None => Document::new(),
        };

        let docs_total = if filter_doc.is_empty() {
            src_coll.estimated_document_count(None).await.ok()
        } else {
            src_coll.count_documents(filter_doc.clone(), None).await.ok()
        };

        on_progress(MongoCopyProgress {
            phase: "Copying collection".to_string(),
            collection: opt.source_collection.clone(),
            collection_index: idx + 1,
            collection_total: total_colls,
            docs_copied: 0,
            docs_total,
            total_docs_copied: report.copied_docs,
            total_indexes_copied: report.copied_indexes,
            server_side: false,
        });

        if opt.drop_target {
            dst_coll
                .drop(None)
                .await
                .map_err(|e| DbError::Query(format!("Failed to drop target collection: {e}")))?;
        }

        let target_is_empty = opt.drop_target
            || dst_coll.estimated_document_count(None).await.ok() == Some(0);
        let effective_mode = if target_is_empty
            && matches!(conflict_mode, MongoCopyConflictMode::OverwriteSameId)
        {
            MongoCopyConflictMode::ErrorOnDuplicate
        } else {
            conflict_mode
        };

        let mut find_opts = FindOptions::default();
        if let Some(proj_raw) = opt
            .projection
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let json: serde_json::Value = serde_json::from_str(proj_raw)
                .map_err(|e| DbError::Query(format!("Invalid copy projection JSON: {e}")))?;
            find_opts.projection =
                Some(mongo_value_to_doc(&MongoValue::from_json_value(&json))?);
        }

        let mut coll_docs_copied = 0_u64;
        let mut server_side_done = false;
        let same_namespace =
            target_db_name == src_db && opt.target_collection == opt.source_collection;
        if tuning.same_server && !same_namespace && find_opts.projection.is_none() {
            let done_before = report.copied_docs;
            let copied = copy_on_server(
                &src_client,
                &src_coll,
                &dst_coll,
                filter_doc.clone(),
                effective_mode,
                cancel,
                |copied| {
                    on_progress(MongoCopyProgress {
                        phase: "Copying on server".to_string(),
                        collection: opt.source_collection.clone(),
                        collection_index: idx + 1,
                        collection_total: total_colls,
                        docs_copied: copied,
                        docs_total,
                        total_docs_copied: done_before + copied,
                        total_indexes_copied: report.copied_indexes,
                        server_side: true,
                    })
                },
            )
            .await?;
            if let Some(copied) = copied {
                coll_docs_copied = copied;
                report.copied_docs += copied;
                server_side_done = true;
            }
        }

        if !server_side_done {
            let cursor = src_coll
                .find(filter_doc, find_opts)
                .await
                .map_err(|e| DbError::Query(format!("Copy source find failed: {e}")))?;

            // Read and write at the same time, with several batches in flight, so the
            // copy is not limited by one server round trip after another.
            let mut cursor = cursor.fuse();
            let mut writes = FuturesUnordered::new();
            let mut batch: Vec<Document> = Vec::new();
            let mut cursor_done = false;
            loop {
                // Read on every turn, the user may change them while the copy runs.
                let parallel = tuning.parallel.load(Ordering::Relaxed).max(1);
                let mut batch_size = opt
                    .batch_size
                    .unwrap_or_else(|| tuning.batch_size.load(Ordering::Relaxed))
                    .max(1);
                // An update batch is sent as a single command, so it stays smaller.
                if matches!(effective_mode, MongoCopyConflictMode::OverwriteSameId) {
                    batch_size = batch_size.min(UPDATE_BATCH_SIZE);
                }
                let batch_ready = batch.len() >= batch_size || (cursor_done && !batch.is_empty());
                if batch_ready && writes.len() < parallel {
                    let rest = batch.split_off(batch.len().min(batch_size));
                    let docs = std::mem::replace(&mut batch, rest);
                    writes.push(write_copy_batch(&dst_database, &dst_coll, docs, effective_mode));
                    continue;
                }
                if cursor_done && batch.is_empty() && writes.is_empty() {
                    break;
                }
                let written = tokio::select! {
                    doc = cursor.next(), if !cursor_done && !batch_ready => {
                        match doc {
                            Some(doc) => batch.push(
                                doc.map_err(|e| DbError::Query(format!("Copy cursor error: {e}")))?,
                            ),
                            None => cursor_done = true,
                        }
                        if is_cancelled() {
                            return Err(DbError::Query("Copy cancelled by user".into()));
                        }
                        continue;
                    }
                    Some(written) = writes.next(), if !writes.is_empty() => written?,
                };
                if is_cancelled() {
                    return Err(DbError::Query("Copy cancelled by user".into()));
                }
                coll_docs_copied += written;
                report.copied_docs += written;
                on_progress(MongoCopyProgress {
                    phase: "Copying collection".to_string(),
                    collection: opt.source_collection.clone(),
                    collection_index: idx + 1,
                    collection_total: total_colls,
                    docs_copied: coll_docs_copied,
                    docs_total,
                    total_docs_copied: report.copied_docs,
                    total_indexes_copied: report.copied_indexes,
                    server_side: false,
                });
            }
        }

        if opt.copy_indexes {
            on_progress(MongoCopyProgress {
                phase: "Restoring indexes".to_string(),
                collection: opt.source_collection.clone(),
                collection_index: idx + 1,
                collection_total: total_colls,
                docs_copied: coll_docs_copied,
                docs_total,
                total_docs_copied: report.copied_docs,
                total_indexes_copied: report.copied_indexes,
                server_side: server_side_done,
            });
            report.copied_indexes += restore_indexes(&src_coll, &dst_coll).await?;
        }

        report.collections_processed += 1;
    }

    Ok(report)
}

/// Copies `name` into the new collection `backup` of the same database.
/// Refuses to write into a collection that already exists.
pub async fn backup_collection<F>(
    driver: &MongoDriver,
    db_name: &str,
    name: &str,
    backup: &str,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    on_progress: F,
) -> DbResult<MongoCopyReport>
where
    F: FnMut(MongoCopyProgress),
{
    let client = driver.get_client().await?;
    let existing = client
        .database(db_name)
        .list_collection_names(None)
        .await
        .map_err(|e| DbError::Query(format!("list_collection_names failed: {e}")))?;
    if existing.iter().any(|c| c == backup) {
        return Err(DbError::Query(format!(
            "Collection `{backup}` already exists"
        )));
    }
    // Created up front so that an empty source still gets its backup.
    create_collection(driver, db_name, backup).await?;
    let options = MongoCopyOptions {
        source_collection: name.to_string(),
        target_collection: backup.to_string(),
        target_db: None,
        filter: None,
        projection: None,
        drop_target: false,
        copy_indexes: true,
        batch_size: None,
    };
    copy_collections_with_progress(
        driver,
        db_name,
        driver,
        db_name,
        &[options],
        MongoCopyConflictMode::ErrorOnDuplicate,
        &MongoCopyTuning::new(true),
        cancel,
        on_progress,
    )
    .await
}

/// Lets the server copy the documents with `$merge`, so they never travel to the
/// client. Returns `None` if the server refused before writing anything, and the
/// caller has to copy them itself.
async fn copy_on_server(
    client: &Client,
    src_coll: &mongodb::Collection<Document>,
    dst_coll: &mongodb::Collection<Document>,
    filter: Document,
    mode: MongoCopyConflictMode,
    cancel: Option<&AtomicBool>,
    mut on_count: impl FnMut(u64),
) -> DbResult<Option<u64>> {
    let when_matched = match mode {
        MongoCopyConflictMode::ErrorOnDuplicate => "fail",
        MongoCopyConflictMode::SkipExisting => "keepExisting",
        MongoCopyConflictMode::OverwriteSameId => "replace",
    };
    let target = dst_coll.namespace();
    let tag = format!("nightdb-copy-{}", ObjectId::new().to_hex());
    let pipeline = vec![
        doc! { "$match": filter },
        doc! { "$merge": {
            "into": { "db": target.db, "coll": target.coll },
            "whenMatched": when_matched,
            "whenNotMatched": "insert",
        } },
    ];
    let options = mongodb::options::AggregateOptions::builder()
        .comment(tag.clone())
        .allow_disk_use(true)
        .build();

    let before = dst_coll.estimated_document_count(None).await.unwrap_or(0);
    let added = || async {
        let now = dst_coll.estimated_document_count(None).await;
        now.unwrap_or(before).saturating_sub(before)
    };

    let merge = src_coll.aggregate(pipeline, options);
    let mut merge = std::pin::pin!(merge);
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
    let result = loop {
        tokio::select! {
            result = &mut merge => break result,
            _ = tick.tick() => {
                if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                    // Dropping the request would leave it running on the server.
                    kill_tagged_op(client, &tag).await;
                }
                on_count(added().await);
            }
        }
    };

    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err(DbError::Query("Copy cancelled by user".into()));
    }
    let copied = added().await;
    match result {
        Ok(_) => Ok(Some(copied)),
        Err(_) if copied == 0 => Ok(None),
        Err(e) => Err(DbError::Query(format!("Copy on server failed: {e}"))),
    }
}

/// Stops our own server operation carrying this comment, if it still runs.
async fn kill_tagged_op(client: &Client, tag: &str) {
    let admin = client.database("admin");
    let command = doc! { "currentOp": 1, "$ownOps": true, "command.comment": tag };
    let Ok(reply) = admin.run_command(command, None).await else {
        return;
    };
    let ops = reply.get_array("inprog").map(Vec::as_slice).unwrap_or_default();
    for opid in ops.iter().filter_map(|op| op.as_document()?.get("opid")) {
        let _ = admin
            .run_command(doc! { "killOp": 1, "op": opid.clone() }, None)
            .await;
    }
}

/// Documents per `update` command, keeping it under the server's command limit.
const UPDATE_BATCH_SIZE: usize = 200;

async fn write_copy_batch(
    dst_database: &mongodb::Database,
    dst_coll: &mongodb::Collection<Document>,
    docs: Vec<Document>,
    mode: MongoCopyConflictMode,
) -> DbResult<u64> {
    if docs.is_empty() {
        return Ok(0);
    }

    match mode {
        MongoCopyConflictMode::ErrorOnDuplicate => {
            let res = dst_coll
                .insert_many(docs, None)
                .await
                .map_err(|e| DbError::Query(format!("Copy insert_many failed: {e}")))?;
            Ok(res.inserted_ids.len() as u64)
        }
        MongoCopyConflictMode::SkipExisting => {
            let batch_len = docs.len();
            let opts = InsertManyOptions::builder().ordered(false).build();
            match dst_coll.insert_many(docs, opts).await {
                Ok(res) => Ok(res.inserted_ids.len() as u64),
                Err(err) => {
                    if let mongodb::error::ErrorKind::BulkWrite(bw) = err.kind.as_ref() {
                        let non_dup = bw
                            .write_errors
                            .as_ref()
                            .is_some_and(|errs| errs.iter().any(|we| we.code != 11000));
                        if !non_dup {
                            let err_count = bw.write_errors.as_ref().map_or(0, |e| e.len());
                            return Ok(batch_len.saturating_sub(err_count) as u64);
                        }
                    }
                    Err(DbError::Query(format!("Copy insert_many failed: {err}")))
                }
            }
        }
        MongoCopyConflictMode::OverwriteSameId => {
            let mut count = 0_u64;
            let mut with_id = Vec::new();
            let mut without_id = Vec::new();
            for doc in docs {
                if let Some(id) = doc.get("_id").cloned() {
                    with_id.push(doc! { "q": { "_id": id }, "u": doc, "upsert": true });
                } else {
                    without_id.push(doc);
                }
            }
            if !without_id.is_empty() {
                let res = dst_coll
                    .insert_many(without_id, None)
                    .await
                    .map_err(|e| DbError::Query(format!("Copy insert_many failed: {e}")))?;
                count += res.inserted_ids.len() as u64;
            }
            for chunk in with_id.chunks(UPDATE_BATCH_SIZE) {
                let cmd = doc! {
                    "update": dst_coll.name(),
                    "updates": chunk.to_vec(),
                    "ordered": false,
                };
                let res = dst_database
                    .run_command(cmd, None)
                    .await
                    .map_err(|e| DbError::Query(format!("Copy bulk update failed: {e}")))?;
                if let Ok(errs) = res.get_array("writeErrors")
                    && let Some(first) = errs.first()
                {
                    let msg = first
                        .as_document()
                        .and_then(|d| d.get_str("errmsg").ok())
                        .unwrap_or("unknown write error");
                    return Err(DbError::Query(format!("Copy bulk update failed: {msg}")));
                }
                count += chunk.len() as u64;
            }
            Ok(count)
        }
    }
}

async fn restore_indexes(
    src_coll: &mongodb::Collection<Document>,
    dst_coll: &mongodb::Collection<Document>,
) -> DbResult<u64> {
    let mut cursor = src_coll
        .list_indexes(None)
        .await
        .map_err(|e| DbError::Query(format!("list_indexes failed during copy: {e}")))?;

    let mut indexes = Vec::new();
    while let Some(idx) = cursor
        .try_next()
        .await
        .map_err(|e| DbError::Query(format!("list_indexes cursor error: {e}")))?
    {
        let is_id = idx
            .options
            .as_ref()
            .and_then(|o| o.name.as_deref())
            == Some("_id_");
        if !is_id {
            indexes.push(idx);
        }
    }
    let copied = indexes.len() as u64;
    if copied > 0 {
        dst_coll
            .create_indexes(indexes, None)
            .await
            .map_err(|e| DbError::Query(format!("create_index failed during copy: {e}")))?;
    }
    Ok(copied)
}

pub async fn create_collection(
    driver: &MongoDriver,
    db_name: &str,
    coll_name: &str,
) -> DbResult<()> {
    let client = driver.get_client().await?;
    client
        .database(db_name)
        .create_collection(coll_name, None)
        .await
        .map_err(|e| DbError::Query(format!("create_collection failed: {e}")))
}

pub async fn drop_collection(
    driver: &MongoDriver,
    db_name: &str,
    coll_name: &str,
) -> DbResult<()> {
    let client = driver.get_client().await?;
    client
        .database(db_name)
        .collection::<Document>(coll_name)
        .drop(None)
        .await
        .map_err(|e| DbError::Query(format!("drop_collection failed: {e}")))
}

pub async fn clear_collection(
    driver: &MongoDriver,
    db_name: &str,
    coll_name: &str,
) -> DbResult<u64> {
    let client = driver.get_client().await?;
    let res = client
        .database(db_name)
        .collection::<Document>(coll_name)
        .delete_many(Document::new(), None)
        .await
        .map_err(|e| DbError::Query(format!("clear_collection failed: {e}")))?;
    Ok(res.deleted_count)
}

pub async fn rename_collection(
    driver: &MongoDriver,
    db_name: &str,
    old_name: &str,
    new_name: &str,
) -> DbResult<()> {
    let client = driver.get_client().await?;
    client
        .database("admin")
        .run_command(
            doc! {
                "renameCollection": format!("{db_name}.{old_name}"),
                "to": format!("{db_name}.{new_name}"),
            },
            None,
        )
        .await
        .map_err(|e| DbError::Query(format!("renameCollection failed: {e}")))?;
    Ok(())
}

pub async fn drop_database(driver: &MongoDriver, db_name: &str) -> DbResult<()> {
    let client = driver.get_client().await?;
    client
        .database(db_name)
        .drop(None)
        .await
        .map_err(|e| DbError::Query(format!("drop_database failed: {e}")))
}

pub async fn copy_views(
    src: &MongoDriver,
    src_db: &str,
    dst: &MongoDriver,
    dst_db: &str,
    view_names: &[String],
    drop_target: bool,
) -> DbResult<u64> {
    if view_names.is_empty() {
        return Ok(0);
    }
    let src_client = src.get_client().await?;
    let dst_client = dst.get_client().await?;
    let src_database = src_client.database(src_db);
    let dst_database = dst_client.database(dst_db);

    let mut cursor = src_database
        .list_collections(Some(doc! { "type": "view" }), None)
        .await
        .map_err(|e| DbError::Query(format!("list_collections (views) failed: {e}")))?;

    let mut copied = 0_u64;
    while let Some(spec) = cursor
        .try_next()
        .await
        .map_err(|e| DbError::Query(format!("list_collections cursor error: {e}")))?
    {
        if !view_names.iter().any(|n| n == &spec.name) {
            continue;
        }
        let Some(view_on) = spec.options.view_on.clone() else {
            continue;
        };
        let pipeline: Vec<Bson> = spec
            .options
            .pipeline
            .clone()
            .unwrap_or_default()
            .into_iter()
            .map(Bson::Document)
            .collect();

        if drop_target {
            let _ = dst_database
                .collection::<Document>(&spec.name)
                .drop(None)
                .await;
        }
        dst_database
            .run_command(
                doc! {
                    "create": &spec.name,
                    "viewOn": view_on,
                    "pipeline": pipeline,
                },
                None,
            )
            .await
            .map_err(|e| DbError::Query(format!("create view '{}' failed: {e}", spec.name)))?;
        copied += 1;
    }
    Ok(copied)
}

pub async fn rename_database(
    driver: &MongoDriver,
    old_db: &str,
    new_db: &str,
) -> DbResult<()> {
    if old_db == new_db {
        return Ok(());
    }
    let client = driver.get_client().await?;
    let src_database = client.database(old_db);
    let mut cursor = src_database
        .list_collections(None, None)
        .await
        .map_err(|e| DbError::Query(format!("list_collections failed: {e}")))?;

    let mut colls = Vec::new();
    let mut views = Vec::new();
    while let Some(spec) = cursor
        .try_next()
        .await
        .map_err(|e| DbError::Query(format!("list_collections cursor error: {e}")))?
    {
        if spec.name.starts_with("system.") {
            continue;
        }
        if matches!(spec.collection_type, mongodb::results::CollectionType::View) {
            views.push(spec.name);
        } else {
            colls.push(MongoCopyOptions {
                source_collection: spec.name.clone(),
                target_collection: spec.name,
                target_db: Some(new_db.to_string()),
                drop_target: true,
                copy_indexes: true,
                ..Default::default()
            });
        }
    }

    if !colls.is_empty() {
        copy_collections_with_mode(
            driver,
            old_db,
            driver,
            new_db,
            &colls,
            MongoCopyConflictMode::ErrorOnDuplicate,
        )
        .await?;
    }
    if !views.is_empty() {
        copy_views(driver, old_db, driver, new_db, &views, true).await?;
    }
    drop_database(driver, old_db).await
}

// ============================================================================
// 8. Minimal Base64 Helpers
// ============================================================================

const B64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(B64_TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            B64_TABLE[((n >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64_TABLE[(n & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let clean: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if clean.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    for chunk in clean.chunks(4) {
        let mut vals = [0_u8; 4];
        let mut pad = 0;
        for (i, &b) in chunk.iter().enumerate() {
            if b == b'=' {
                pad += 1;
                vals[i] = 0;
            } else {
                let pos = B64_TABLE.iter().position(|&c| c == b)? as u8;
                vals[i] = pos;
            }
        }
        let n = ((vals[0] as u32) << 18)
            | ((vals[1] as u32) << 12)
            | ((vals[2] as u32) << 6)
            | (vals[3] as u32);
        out.push(((n >> 16) & 0xFF) as u8);
        if pad < 2 {
            out.push(((n >> 8) & 0xFF) as u8);
        }
        if pad < 1 {
            out.push((n & 0xFF) as u8);
        }
    }
    Some(out)
}

// ============================================================================
// 9. Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_standard_and_srv_mongo_uris() {
        let mut cfg = ConnectionConfig {
            kind: DbKind::Mongo,
            host: "localhost".into(),
            port: 27017,
            database: "app".into(),
            username: "alice".into(),
            password: "p@ss:word/1".into(),
            ..Default::default()
        };
        assert_eq!(
            build_mongo_uri(&cfg).unwrap(),
            "mongodb://alice:p%40ss%3Aword%2F1@localhost:27017/app?authSource=admin"
        );

        cfg.ssl = true;
        assert_eq!(
            build_mongo_uri(&cfg).unwrap(),
            "mongodb://alice:p%40ss%3Aword%2F1@localhost:27017/app?authSource=admin&tls=true"
        );

        cfg.port = 0;
        cfg.host = "cluster0.example.net".into();
        assert_eq!(
            build_mongo_uri(&cfg).unwrap(),
            "mongodb+srv://alice:p%40ss%3Aword%2F1@cluster0.example.net/app?authSource=admin"
        );

        let mut empty_db = cfg.clone();
        empty_db.database.clear();
        empty_db.port = 27017;
        empty_db.ssl = false;
        empty_db.host = "localhost".into();
        assert_eq!(
            build_mongo_uri(&empty_db).unwrap(),
            "mongodb://alice:p%40ss%3Aword%2F1@localhost:27017/?authSource=admin"
        );

        let empty_host = ConnectionConfig {
            kind: DbKind::Mongo,
            ..Default::default()
        };
        assert!(build_mongo_uri(&empty_host).is_err());
    }

    #[test]
    fn roundtrips_bson_and_mongo_value() {
        let oid = ObjectId::new();
        let now = bson::DateTime::now();
        let doc = doc! {
            "_id": oid,
            "name": "Alice",
            "age": 30_i32,
            "big": 9_000_000_000_i64,
            "score": 99.5_f64,
            "active": true,
            "created": now,
            "tags": ["rust", "db"],
            "nested": { "k": "v" },
            "empty": Bson::Null,
            "bin": bson::Binary {
                subtype: bson::spec::BinarySubtype::Generic,
                bytes: vec![1, 2, 3, 4],
            }
        };

        let mv = doc_to_mongo_value(&doc);
        let back = mongo_value_to_doc(&mv).expect("should convert back to Document");
        assert_eq!(back.get_object_id("_id").unwrap(), oid);
        assert_eq!(back.get_str("name").unwrap(), "Alice");
        assert_eq!(back.get_i32("age").unwrap(), 30);
        assert_eq!(back.get_i64("big").unwrap(), 9_000_000_000);
        assert_eq!(back.get_bool("active").unwrap(), true);
        assert!(back.get("empty").unwrap().as_null().is_some());
        let bin = back.get_binary_generic("bin").unwrap();
        assert_eq!(bin, &[1, 2, 3, 4]);
    }

    #[test]
    fn boa_runtime_executes_console_log_and_print() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _guard = rt.enter();
        let client = Client::with_options(
            rt.block_on(mongodb::options::ClientOptions::parse(
                "mongodb://localhost:27017",
            ))
            .unwrap(),
        )
        .unwrap();
        let output = run_boa_mongo_script(
            &client,
            "testdb",
            rt.handle(),
            "console.log('a'); console.info('b'); console.warn('c'); print('d', 42);",
            100,
        )
        .unwrap();
        assert!(output.docs.is_empty());
        assert_eq!(output.logs, vec!["a", "b", "c", "d 42"]);
        assert_eq!(output.affected_rows, None);
    }

    #[test]
    fn format_write_ops_log_includes_json_and_summary() {
        let ops = vec![
            JsWriteOp {
                db_name: "tst-waste-dustbins-planning".into(),
                coll_name: "wasteTypes".into(),
                op: "updateOne".into(),
                args_preview: r#"{"_id":"6256dc12221d2a70a44014e6"}, ..."#.into(),
                result: serde_json::json!({
                    "acknowledged": true,
                    "matchedCount": 0,
                    "modifiedCount": 0
                }),
                affected: 0,
            },
            JsWriteOp {
                db_name: "tst-waste-dustbins-planning".into(),
                coll_name: "dustbinCollectionPlanStates".into(),
                op: "updateMany".into(),
                args_preview: r#"{"wasteType.wasteTypeId":"6256dc12221d2a70a44014e6"}, ..."#.into(),
                result: serde_json::json!({
                    "acknowledged": true,
                    "matchedCount": 2,
                    "modifiedCount": 1
                }),
                affected: 1,
            },
        ];

        let formatted = format_write_ops_log(&ops);
        assert!(formatted.contains("tst-waste-dustbins-planning.wasteTypes.updateOne("));
        assert!(formatted.contains("\"acknowledged\": true"));
        assert!(formatted.contains("\"matchedCount\": 0"));
        assert!(formatted.contains("Summary: 2 operations (matched: 2, modified: 1)"));
    }

    #[test]
    fn flatten_docs_to_table_adds_value_column_for_scalar_results() {
        let docs = vec![
            MongoValue::String("coll_a".into()),
            MongoValue::String("coll_b".into()),
        ];
        let (cols, rows) = flatten_docs_to_table(&docs);
        assert_eq!(cols.len(), 1);
        assert_eq!(cols[0].name, "value");
        assert_eq!(cols[0].data_type, "String");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0], vec![CellValue::Text("coll_a".into())]);
        assert_eq!(rows[1], vec![CellValue::Text("coll_b".into())]);
    }
}
