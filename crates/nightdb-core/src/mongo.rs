use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

// ============================================================================
// 1. Typed BSON Value Model
// ============================================================================

/// Typed representation of a BSON / MongoDB value, preserving document field order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum MongoValue {
    Null,
    Undefined,
    Boolean(bool),
    Int32(i32),
    Int64(i64),
    Double(f64),
    Decimal128(String),
    String(String),
    ObjectId(String),
    /// ISO-8601 formatted UTC timestamp.
    DateTime(String),
    Binary {
        subtype: u8,
        base64: String,
    },
    Regex {
        pattern: String,
        options: String,
    },
    Array(Vec<MongoValue>),
    /// Ordered key-value pairs preserving BSON field order.
    Document(Vec<(String, MongoValue)>),
}

impl MongoValue {
    /// Human-readable BSON type name.
    pub fn type_name(&self) -> &'static str {
        match self {
            MongoValue::Null => "Null",
            MongoValue::Undefined => "Undefined",
            MongoValue::Boolean(_) => "Boolean",
            MongoValue::Int32(_) => "Int32",
            MongoValue::Int64(_) => "Int64",
            MongoValue::Double(_) => "Double",
            MongoValue::Decimal128(_) => "Decimal128",
            MongoValue::String(_) => "String",
            MongoValue::ObjectId(_) => "ObjectId",
            MongoValue::DateTime(_) => "Date",
            MongoValue::Binary { .. } => "Binary",
            MongoValue::Regex { .. } => "Regex",
            MongoValue::Array(_) => "Array",
            MongoValue::Document(_) => "Document",
        }
    }

    /// Compact single-line summary for tree/table cells, truncated to `max_len` chars.
    pub fn inline_summary(&self, max_len: usize) -> String {
        let raw = match self {
            MongoValue::Null => "null".to_string(),
            MongoValue::Undefined => "undefined".to_string(),
            MongoValue::Boolean(b) => if *b { "true" } else { "false" }.to_string(),
            MongoValue::Int32(i) => i.to_string(),
            MongoValue::Int64(i) => i.to_string(),
            MongoValue::Double(f) => format_double(*f),
            MongoValue::Decimal128(s) => s.clone(),
            MongoValue::String(s) => {
                let escaped = s.replace('\n', "\\n").replace('\r', "\\r");
                return format!("\"{}\"", truncate_chars(&escaped, max_len.saturating_sub(2)));
            }
            MongoValue::ObjectId(id) => format!("ObjectId(\"{id}\")"),
            MongoValue::DateTime(dt) => dt.clone(),
            MongoValue::Binary { subtype, base64 } => {
                format!("Binary(sub={subtype}, len={})", base64.len())
            }
            MongoValue::Regex { pattern, options } => format!("/{pattern}/{options}"),
            MongoValue::Array(items) => {
                if items.is_empty() {
                    "[]".to_string()
                } else {
                    format!("[{} items]", items.len())
                }
            }
            MongoValue::Document(fields) => {
                if fields.is_empty() {
                    "{}".to_string()
                } else {
                    let mut out = String::from("{ ");
                    for (idx, (k, v)) in fields.iter().enumerate() {
                        if idx > 0 {
                            out.push_str(", ");
                        }
                        let val_str = match v {
                            MongoValue::Document(sub) => {
                                if sub.is_empty() {
                                    "{}".to_string()
                                } else {
                                    format!("{{...{}}}", sub.len())
                                }
                            }
                            MongoValue::Array(arr) => format!("[{} items]", arr.len()),
                            other => other.inline_summary(32),
                        };
                        out.push_str(k);
                        out.push_str(" : ");
                        out.push_str(&val_str);
                        if out.chars().count() > max_len && idx + 1 < fields.len() {
                            out.push_str(", ...");
                            break;
                        }
                    }
                    out.push_str(" }");
                    out
                }
            }
        };
        truncate_chars(&raw, max_len)
    }

    /// Pretty-printed Mongo shell / Extended JSON representation.
    pub fn to_shell_json(&self, indent: usize) -> String {
        let pad = " ".repeat(indent);
        let child_pad = " ".repeat(indent + 2);
        match self {
            MongoValue::Null => "null".to_string(),
            MongoValue::Undefined => "undefined".to_string(),
            MongoValue::Boolean(b) => if *b { "true" } else { "false" }.to_string(),
            MongoValue::Int32(i) => i.to_string(),
            MongoValue::Int64(i) => format!("NumberLong({i})"),
            MongoValue::Double(f) => format_double(*f),
            MongoValue::Decimal128(s) => format!("NumberDecimal(\"{s}\")"),
            MongoValue::String(s) => serde_json::to_string(s).unwrap_or_else(|_| format!("\"{s}\"")),
            MongoValue::ObjectId(id) => format!("ObjectId(\"{id}\")"),
            MongoValue::DateTime(dt) => format!("ISODate(\"{dt}\")"),
            MongoValue::Binary { subtype, base64 } => {
                format!("Binary.createFromBase64(\"{base64}\", {subtype})")
            }
            MongoValue::Regex { pattern, options } => format!("/{pattern}/{options}"),
            MongoValue::Array(items) => {
                if items.is_empty() {
                    "[]".to_string()
                } else {
                    let mut out = String::from("[\n");
                    for (idx, item) in items.iter().enumerate() {
                        out.push_str(&child_pad);
                        out.push_str(&item.to_shell_json(indent + 2));
                        if idx + 1 < items.len() {
                            out.push(',');
                        }
                        out.push('\n');
                    }
                    out.push_str(&pad);
                    out.push(']');
                    out
                }
            }
            MongoValue::Document(fields) => {
                if fields.is_empty() {
                    "{}".to_string()
                } else {
                    let mut out = String::from("{\n");
                    for (idx, (k, v)) in fields.iter().enumerate() {
                        out.push_str(&child_pad);
                        let key_json =
                            serde_json::to_string(k).unwrap_or_else(|_| format!("\"{k}\""));
                        out.push_str(&key_json);
                        out.push_str(": ");
                        out.push_str(&v.to_shell_json(indent + 2));
                        if idx + 1 < fields.len() {
                            out.push(',');
                        }
                        out.push('\n');
                    }
                    out.push_str(&pad);
                    out.push('}');
                    out
                }
            }
        }
    }

    /// Convert to `serde_json::Value` for table flattening and CSV/JSON export.
    pub fn to_json_value(&self) -> serde_json::Value {
        match self {
            MongoValue::Null | MongoValue::Undefined => serde_json::Value::Null,
            MongoValue::Boolean(b) => serde_json::Value::Bool(*b),
            MongoValue::Int32(i) => serde_json::Value::Number((*i).into()),
            MongoValue::Int64(i) => serde_json::Value::Number((*i).into()),
            MongoValue::Double(f) => serde_json::Number::from_f64(*f)
                .map(serde_json::Value::Number)
                .unwrap_or(serde_json::Value::Null),
            MongoValue::Decimal128(s) => serde_json::Value::String(s.clone()),
            MongoValue::String(s) => serde_json::Value::String(s.clone()),
            MongoValue::ObjectId(id) => serde_json::Value::String(id.clone()),
            MongoValue::DateTime(dt) => serde_json::Value::String(dt.clone()),
            MongoValue::Binary { subtype, base64 } => serde_json::json!({
                "$binary": {
                    "base64": base64,
                    "subType": format!("{subtype:02x}")
                }
            }),
            MongoValue::Regex { pattern, options } => {
                serde_json::Value::String(format!("/{pattern}/{options}"))
            }
            MongoValue::Array(items) => {
                serde_json::Value::Array(items.iter().map(MongoValue::to_json_value).collect())
            }
            MongoValue::Document(fields) => {
                let mut map = serde_json::Map::new();
                for (k, v) in fields {
                    map.insert(k.clone(), v.to_json_value());
                }
                serde_json::Value::Object(map)
            }
        }
    }

    /// Convert from `serde_json::Value` (including Extended JSON wrappers) into `MongoValue`.
    pub fn from_json_value(v: &serde_json::Value) -> MongoValue {
        match v {
            serde_json::Value::Null => MongoValue::Null,
            serde_json::Value::Bool(b) => MongoValue::Boolean(*b),
            serde_json::Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    if let Ok(i32_val) = i32::try_from(i) {
                        MongoValue::Int32(i32_val)
                    } else {
                        MongoValue::Int64(i)
                    }
                } else if let Some(f) = n.as_f64() {
                    MongoValue::Double(f)
                } else {
                    MongoValue::String(n.to_string())
                }
            }
            serde_json::Value::String(s) => MongoValue::String(s.clone()),
            serde_json::Value::Array(arr) => {
                MongoValue::Array(arr.iter().map(MongoValue::from_json_value).collect())
            }
            serde_json::Value::Object(map) => {
                if map.len() == 1 {
                    if let Some(serde_json::Value::String(oid)) = map.get("$oid") {
                        return MongoValue::ObjectId(oid.clone());
                    }
                    if let Some(dt) = map.get("$date") {
                        if let Some(s) = dt.as_str() {
                            return MongoValue::DateTime(s.to_string());
                        }
                    }
                    if let Some(serde_json::Value::String(l)) = map.get("$numberLong") {
                        if let Ok(parsed) = l.parse::<i64>() {
                            return MongoValue::Int64(parsed);
                        }
                    }
                    if let Some(serde_json::Value::String(d)) = map.get("$numberDecimal") {
                        return MongoValue::Decimal128(d.clone());
                    }
                    if let Some(serde_json::Value::Object(re)) = map.get("$regularExpression") {
                        let pattern = re
                            .get("pattern")
                            .and_then(|p| p.as_str())
                            .unwrap_or("")
                            .to_string();
                        let options = re
                            .get("options")
                            .and_then(|o| o.as_str())
                            .unwrap_or("")
                            .to_string();
                        return MongoValue::Regex { pattern, options };
                    }
                    if let Some(serde_json::Value::Object(bin)) = map.get("$binary") {
                        let base64 = bin
                            .get("base64")
                            .and_then(|b| b.as_str())
                            .unwrap_or("")
                            .to_string();
                        let sub_str = bin
                            .get("subType")
                            .and_then(|s| s.as_str())
                            .unwrap_or("0");
                        let subtype = u8::from_str_radix(sub_str, 16).unwrap_or(0);
                        return MongoValue::Binary { subtype, base64 };
                    }
                }
                let fields = map
                    .iter()
                    .map(|(k, val)| (k.clone(), MongoValue::from_json_value(val)))
                    .collect();
                MongoValue::Document(fields)
            }
        }
    }
}

fn format_double(f: f64) -> String {
    if f.is_nan() {
        "NaN".to_string()
    } else if f.is_infinite() {
        if f.is_sign_positive() {
            "Infinity".to_string()
        } else {
            "-Infinity".to_string()
        }
    } else {
        f.to_string()
    }
}

fn truncate_chars(s: &str, max_len: usize) -> String {
    if max_len == 0 {
        return String::new();
    }
    let count = s.chars().count();
    if count <= max_len {
        return s.to_string();
    }
    if max_len <= 3 {
        return s.chars().take(max_len).collect();
    }
    let mut out: String = s.chars().take(max_len - 3).collect();
    out.push_str("...");
    out
}

/// Mongo-specific result payload attached to `QueryResult`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MongoResult {
    pub collection: Option<String>,
    pub docs: Vec<MongoValue>,
    pub total_count: Option<u64>,
    pub explain_json: Option<String>,
    pub is_explain: bool,
}

// ============================================================================
// 2. Fast-Path Mongo Shell Parser
// ============================================================================

/// Parsed Mongo shell command from the fast-path parser.
#[derive(Debug, Clone, PartialEq)]
pub enum MongoCommand {
    UseDb(String),
    ShowDbs,
    ShowCollections,
    Find {
        collection: String,
        filter: MongoValue,
        projection: Option<MongoValue>,
        sort: Option<MongoValue>,
        skip: Option<u64>,
        limit: Option<u64>,
        explain: Option<String>,
    },
    FindOne {
        collection: String,
        filter: MongoValue,
        projection: Option<MongoValue>,
    },
    CountDocuments {
        collection: String,
        filter: MongoValue,
    },
    EstimatedDocumentCount {
        collection: String,
    },
    Aggregate {
        collection: String,
        pipeline: Vec<MongoValue>,
        explain: Option<String>,
    },
    InsertOne {
        collection: String,
        doc: MongoValue,
    },
    InsertMany {
        collection: String,
        docs: Vec<MongoValue>,
    },
    UpdateOne {
        collection: String,
        filter: MongoValue,
        update: MongoValue,
        options: Option<MongoValue>,
    },
    UpdateMany {
        collection: String,
        filter: MongoValue,
        update: MongoValue,
        options: Option<MongoValue>,
    },
    ReplaceOne {
        collection: String,
        filter: MongoValue,
        replacement: MongoValue,
        options: Option<MongoValue>,
    },
    DeleteOne {
        collection: String,
        filter: MongoValue,
    },
    DeleteMany {
        collection: String,
        filter: MongoValue,
    },
    CreateIndex {
        collection: String,
        keys: MongoValue,
        options: Option<MongoValue>,
    },
    DropIndex {
        collection: String,
        name: String,
    },
    GetIndexes {
        collection: String,
    },
    DropCollection {
        collection: String,
    },
}

/// Parse a single MongoDB shell value literal (document, array, scalar, or BSON constructor)
/// with no trailing tokens.
pub fn parse_mongo_value_literal(input: &str) -> Result<MongoValue, String> {
    let mut parser = MongoParser::new(input);
    let val = parser.parse_value()?;
    parser.skip_ws_and_comments(true);
    if !parser.is_eof() {
        return Err(format!(
            "Unexpected trailing input at position {}",
            parser.pos
        ));
    }
    Ok(val)
}

/// Parse a single MongoDB shell document literal (`{ ... }`) with no trailing tokens.
pub fn parse_mongo_doc_literal(input: &str) -> Result<MongoValue, String> {
    let val = parse_mongo_value_literal(input)?;
    if !matches!(val, MongoValue::Document(_)) {
        return Err(format!(
            "Expected a MongoDB document `{{ ... }}`, got {}",
            val.type_name()
        ));
    }
    Ok(val)
}

/// Warning emitted when editing a MongoDB document changes `_id` or a field's BSON type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MongoTypeWarning {
    pub path: String,
    pub old_type: &'static str,
    pub new_type: &'static str,
    pub is_id_change: bool,
}

/// Compare an edited MongoDB document against the original to detect `_id` mutations
/// and BSON type changes (e.g. `Int32 -> String`, `Date -> String`).
pub fn check_mongo_doc_type_safety(
    orig: &MongoValue,
    edited: &MongoValue,
) -> Vec<MongoTypeWarning> {
    let mut warnings = Vec::new();
    match (orig, edited) {
        (MongoValue::Document(orig_fields), MongoValue::Document(edit_fields)) => {
            if let Some((_, orig_id)) = orig_fields.iter().find(|(k, _)| k == "_id") {
                match edit_fields.iter().find(|(k, _)| k == "_id") {
                    None => warnings.push(MongoTypeWarning {
                        path: "_id".to_string(),
                        old_type: orig_id.type_name(),
                        new_type: "missing",
                        is_id_change: true,
                    }),
                    Some((_, edit_id)) if edit_id != orig_id => warnings.push(MongoTypeWarning {
                        path: "_id".to_string(),
                        old_type: orig_id.type_name(),
                        new_type: edit_id.type_name(),
                        is_id_change: true,
                    }),
                    _ => {}
                }
            }
            check_doc_type_changes("", orig_fields, edit_fields, &mut warnings);
        }
        _ => {
            if orig.type_name() != edited.type_name() {
                warnings.push(MongoTypeWarning {
                    path: "$".to_string(),
                    old_type: orig.type_name(),
                    new_type: edited.type_name(),
                    is_id_change: false,
                });
            }
        }
    }
    warnings
}

fn check_doc_type_changes(
    prefix: &str,
    orig_fields: &[(String, MongoValue)],
    edit_fields: &[(String, MongoValue)],
    warnings: &mut Vec<MongoTypeWarning>,
) {
    for (k, orig_v) in orig_fields {
        if prefix.is_empty() && k == "_id" {
            continue;
        }
        let Some((_, edit_v)) = edit_fields.iter().find(|(ek, _)| ek == k) else {
            continue;
        };
        let path = if prefix.is_empty() {
            k.clone()
        } else {
            format!("{prefix}.{k}")
        };
        check_val_type_changes(&path, orig_v, edit_v, warnings);
    }
}

fn check_val_type_changes(
    path: &str,
    orig: &MongoValue,
    edited: &MongoValue,
    warnings: &mut Vec<MongoTypeWarning>,
) {
    if orig.type_name() != edited.type_name() {
        warnings.push(MongoTypeWarning {
            path: path.to_string(),
            old_type: orig.type_name(),
            new_type: edited.type_name(),
            is_id_change: false,
        });
        return;
    }
    match (orig, edited) {
        (MongoValue::Document(of), MongoValue::Document(ef)) => {
            check_doc_type_changes(path, of, ef, warnings);
        }
        (MongoValue::Array(oa), MongoValue::Array(ea)) => {
            for (idx, (ov, ev)) in oa.iter().zip(ea.iter()).enumerate() {
                let item_path = format!("{path}[{idx}]");
                check_val_type_changes(&item_path, ov, ev, warnings);
            }
        }
        _ => {}
    }
}

/// Parse a Mongo shell script into fast-path commands.
///
/// Returns `Err("REQUIRES_JS_RUNTIME")` when arbitrary JavaScript constructs
/// (`var`, `let`, `const`, `function`, `for`, `while`, `if`, `=>`) are used.
pub fn parse_mongo_script(script: &str) -> Result<Vec<MongoCommand>, String> {
    parse_mongo_script_with_sources(script)
        .map(|items| items.into_iter().map(|(cmd, _)| cmd).collect())
}

/// Parse a Mongo shell script into fast-path commands along with each
/// command's trimmed source slice.
pub fn parse_mongo_script_with_sources(script: &str) -> Result<Vec<(MongoCommand, String)>, String> {
    if contains_js_constructs(script) {
        return Err("REQUIRES_JS_RUNTIME".to_string());
    }

    let mut parser = MongoParser::new(script);
    let mut commands = Vec::new();
    loop {
        parser.skip_ws_and_comments(true);
        if parser.is_eof() {
            break;
        }
        let start = parser.pos;
        match parser.parse_statement() {
            Ok(cmd) => {
                let end = parser.pos.min(script.len());
                let src = script[start..end].trim().to_string();
                commands.push((cmd, src));
            }
            Err(e) => {
                if e.starts_with("Unsupported `show` target")
                    || e.starts_with("Expected database name after `use`")
                {
                    return Err(e);
                }
                return Err("REQUIRES_JS_RUNTIME".to_string());
            }
        }
        parser.skip_statement_separators();
    }
    Ok(commands)
}

fn contains_js_constructs(script: &str) -> bool {
    let bytes = script.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut depth: usize = 0;

    while i < len {
        let b = bytes[i];
        // Skip line comments
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Skip block comments
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            continue;
        }
        // Template literals require JS runtime
        if b == b'`' {
            return true;
        }
        // Skip strings
        if b == b'"' || b == b'\'' {
            let quote = b;
            i += 1;
            while i < len {
                if bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        // Arrow function `=>`
        if b == b'=' && bytes.get(i + 1) == Some(&b'>') {
            return true;
        }
        if matches!(b, b'{' | b'(' | b'[') {
            depth += 1;
            i += 1;
            continue;
        }
        if matches!(b, b'}' | b')' | b']') {
            depth = depth.saturating_sub(1);
            i += 1;
            continue;
        }
        // Check JS keywords/globals
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &script[start..i];
            let prev_is_dot = start > 0 && bytes[start - 1] == b'.';
            if !prev_is_dot {
                let next_ws_or_paren = bytes
                    .get(i)
                    .is_some_and(|c| c.is_ascii_whitespace() || *c == b'(');
                if word == "function" && next_ws_or_paren {
                    return true;
                }
                if depth == 0 {
                    if next_ws_or_paren
                        && matches!(
                            word,
                            "var"
                                | "let"
                                | "const"
                                | "function"
                                | "for"
                                | "while"
                                | "if"
                                | "do"
                                | "switch"
                                | "try"
                                | "class"
                                | "async"
                                | "await"
                                | "return"
                                | "throw"
                                | "new"
                                | "typeof"
                                | "delete"
                                | "void"
                        )
                    {
                        return true;
                    }
                    let next_dot_or_paren_or_ws = bytes
                        .get(i)
                        .is_some_and(|c| c.is_ascii_whitespace() || *c == b'(' || *c == b'.');
                    if next_dot_or_paren_or_ws
                        && matches!(
                            word,
                            "console"
                                | "print"
                                | "JSON"
                                | "Math"
                                | "Object"
                                | "Array"
                                | "Date"
                                | "RegExp"
                                | "Promise"
                        )
                    {
                        return true;
                    }
                }
            }
            continue;
        }
        i += 1;
    }
    false
}

struct MongoParser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> MongoParser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_next(&self) -> Option<u8> {
        self.bytes.get(self.pos + 1).copied()
    }

    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn skip_ws_and_comments(&mut self, skip_newlines: bool) {
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'\n' || b == b'\r' {
                if !skip_newlines {
                    break;
                }
                self.pos += 1;
            } else if b.is_ascii_whitespace() {
                self.pos += 1;
            } else if b == b'/' && self.peek_next() == Some(b'/') {
                self.pos += 2;
                while self.pos < self.bytes.len() && self.bytes[self.pos] != b'\n' {
                    self.pos += 1;
                }
            } else if b == b'/' && self.peek_next() == Some(b'*') {
                self.pos += 2;
                while self.pos + 1 < self.bytes.len()
                    && !(self.bytes[self.pos] == b'*' && self.bytes[self.pos + 1] == b'/')
                {
                    self.pos += 1;
                }
                self.pos = (self.pos + 2).min(self.bytes.len());
            } else {
                break;
            }
        }
    }

    fn skip_statement_separators(&mut self) {
        loop {
            self.skip_ws_and_comments(true);
            if self.peek() == Some(b';') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn expect_char(&mut self, ch: u8) -> Result<(), String> {
        self.skip_ws_and_comments(true);
        if self.peek() == Some(ch) {
            self.pos += 1;
            Ok(())
        } else {
            Err(format!(
                "Expected '{}' at position {}, found {:?}",
                ch as char,
                self.pos,
                self.peek().map(|b| b as char)
            ))
        }
    }

    fn parse_ident(&mut self) -> Result<String, String> {
        self.skip_ws_and_comments(false);
        let start = self.pos;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b.is_ascii_alphanumeric() || b == b'_' || b == b'$' {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            Err(format!("Expected identifier at position {}", self.pos))
        } else {
            Ok(self.src[start..self.pos].to_string())
        }
    }

    fn parse_statement(&mut self) -> Result<MongoCommand, String> {
        self.skip_ws_and_comments(true);
        let kw = self.parse_ident()?;
        match kw.as_str() {
            "use" => {
                self.skip_ws_and_comments(false);
                let start = self.pos;
                while self.pos < self.bytes.len() {
                    let b = self.bytes[self.pos];
                    if b.is_ascii_whitespace() || b == b';' {
                        break;
                    }
                    self.pos += 1;
                }
                let db_name = self.src[start..self.pos].trim().to_string();
                if db_name.is_empty() {
                    return Err("Expected database name after `use`".to_string());
                }
                Ok(MongoCommand::UseDb(db_name))
            }
            "show" => {
                let target = self.parse_ident()?;
                match target.as_str() {
                    "dbs" | "databases" => Ok(MongoCommand::ShowDbs),
                    "collections" | "tables" => Ok(MongoCommand::ShowCollections),
                    other => Err(format!("Unsupported `show` target: {other}")),
                }
            }
            "db" => self.parse_db_statement(),
            other => Err(format!("Unexpected statement starting with `{other}`")),
        }
    }

    fn parse_db_statement(&mut self) -> Result<MongoCommand, String> {
        self.expect_char(b'.')?;
        let first = self.parse_ident()?;
        let collection = if first == "getCollection" {
            self.expect_char(b'(')?;
            self.skip_ws_and_comments(true);
            let name = self.parse_string_literal()?;
            self.expect_char(b')')?;
            self.expect_char(b'.')?;
            name
        } else {
            self.expect_char(b'.')?;
            first
        };

        let method = self.parse_ident()?;
        let args = self.parse_arg_list()?;

        let mut cmd = match method.as_str() {
            "find" => {
                let filter = args
                    .first()
                    .cloned()
                    .unwrap_or_else(|| MongoValue::Document(Vec::new()));
                let projection = args.get(1).cloned();
                MongoCommand::Find {
                    collection,
                    filter,
                    projection,
                    sort: None,
                    skip: None,
                    limit: None,
                    explain: None,
                }
            }
            "findOne" => {
                let filter = args
                    .first()
                    .cloned()
                    .unwrap_or_else(|| MongoValue::Document(Vec::new()));
                let projection = args.get(1).cloned();
                MongoCommand::FindOne {
                    collection,
                    filter,
                    projection,
                }
            }
            "countDocuments" | "count" => {
                let filter = args
                    .first()
                    .cloned()
                    .unwrap_or_else(|| MongoValue::Document(Vec::new()));
                MongoCommand::CountDocuments { collection, filter }
            }
            "estimatedDocumentCount" => MongoCommand::EstimatedDocumentCount { collection },
            "aggregate" => {
                let pipeline = match args.into_iter().next() {
                    Some(MongoValue::Array(arr)) => arr,
                    Some(_) => return Err("aggregate() expects an array pipeline".to_string()),
                    None => Vec::new(),
                };
                MongoCommand::Aggregate {
                    collection,
                    pipeline,
                    explain: None,
                }
            }
            "insertOne" => {
                let doc = args
                    .into_iter()
                    .next()
                    .ok_or_else(|| "insertOne() requires a document".to_string())?;
                MongoCommand::InsertOne { collection, doc }
            }
            "insertMany" => {
                let docs = match args.into_iter().next() {
                    Some(MongoValue::Array(arr)) => arr,
                    _ => return Err("insertMany() requires an array of documents".to_string()),
                };
                MongoCommand::InsertMany { collection, docs }
            }
            "updateOne" => {
                let mut it = args.into_iter();
                let filter = it
                    .next()
                    .ok_or_else(|| "updateOne() requires filter and update".to_string())?;
                let update = it
                    .next()
                    .ok_or_else(|| "updateOne() requires update document".to_string())?;
                let options = it.next();
                MongoCommand::UpdateOne {
                    collection,
                    filter,
                    update,
                    options,
                }
            }
            "updateMany" => {
                let mut it = args.into_iter();
                let filter = it
                    .next()
                    .ok_or_else(|| "updateMany() requires filter and update".to_string())?;
                let update = it
                    .next()
                    .ok_or_else(|| "updateMany() requires update document".to_string())?;
                let options = it.next();
                MongoCommand::UpdateMany {
                    collection,
                    filter,
                    update,
                    options,
                }
            }
            "replaceOne" => {
                let mut it = args.into_iter();
                let filter = it
                    .next()
                    .ok_or_else(|| "replaceOne() requires filter and replacement".to_string())?;
                let replacement = it
                    .next()
                    .ok_or_else(|| "replaceOne() requires replacement document".to_string())?;
                let options = it.next();
                MongoCommand::ReplaceOne {
                    collection,
                    filter,
                    replacement,
                    options,
                }
            }
            "deleteOne" => {
                let filter = args
                    .into_iter()
                    .next()
                    .ok_or_else(|| "deleteOne() requires a filter".to_string())?;
                MongoCommand::DeleteOne { collection, filter }
            }
            "deleteMany" => {
                let filter = args
                    .into_iter()
                    .next()
                    .ok_or_else(|| "deleteMany() requires a filter".to_string())?;
                MongoCommand::DeleteMany { collection, filter }
            }
            "createIndex" => {
                let mut it = args.into_iter();
                let keys = it
                    .next()
                    .ok_or_else(|| "createIndex() requires keys document".to_string())?;
                let options = it.next();
                MongoCommand::CreateIndex {
                    collection,
                    keys,
                    options,
                }
            }
            "dropIndex" => {
                let name = match args.into_iter().next() {
                    Some(MongoValue::String(s)) => s,
                    _ => return Err("dropIndex() requires index name string".to_string()),
                };
                MongoCommand::DropIndex { collection, name }
            }
            "getIndexes" => MongoCommand::GetIndexes { collection },
            "drop" => MongoCommand::DropCollection { collection },
            other => return Err(format!("Unsupported collection method: `{other}`")),
        };

        // Parse chained cursor methods: .projection(...), .sort(...), .skip(...), .limit(...), .explain(...)
        loop {
            let saved = self.pos;
            self.skip_ws_and_comments(true);
            if self.peek() != Some(b'.') {
                self.pos = saved;
                break;
            }
            self.pos += 1;
            let chain_method = self.parse_ident()?;
            let chain_args = self.parse_arg_list()?;
            match chain_method.as_str() {
                "projection" => {
                    if let MongoCommand::Find { projection, .. } = &mut cmd {
                        *projection = chain_args.into_iter().next();
                    } else {
                        return Err(".projection() can only be chained on .find()".to_string());
                    }
                }
                "sort" => {
                    if let MongoCommand::Find { sort, .. } = &mut cmd {
                        *sort = chain_args.into_iter().next();
                    } else {
                        return Err(".sort() can only be chained on .find()".to_string());
                    }
                }
                "limit" => {
                    let n = extract_u64_arg(&chain_args, "limit")?;
                    if let MongoCommand::Find { limit, .. } = &mut cmd {
                        *limit = Some(n);
                    } else {
                        return Err(".limit() can only be chained on .find()".to_string());
                    }
                }
                "skip" => {
                    let n = extract_u64_arg(&chain_args, "skip")?;
                    if let MongoCommand::Find { skip, .. } = &mut cmd {
                        *skip = Some(n);
                    } else {
                        return Err(".skip() can only be chained on .find()".to_string());
                    }
                }
                "count" | "countDocuments" => {
                    if let MongoCommand::Find {
                        collection, filter, ..
                    } = cmd
                    {
                        cmd = MongoCommand::CountDocuments { collection, filter };
                    } else {
                        return Err(".count() can only be chained on .find()".to_string());
                    }
                }
                "explain" => {
                    let verb = match chain_args.first() {
                        Some(MongoValue::String(s)) => s.clone(),
                        _ => "queryPlanner".to_string(),
                    };
                    match &mut cmd {
                        MongoCommand::Find { explain, .. } => *explain = Some(verb),
                        MongoCommand::Aggregate { explain, .. } => *explain = Some(verb),
                        _ => {
                            return Err(
                                ".explain() can only be chained on .find() or .aggregate()"
                                    .to_string(),
                            )
                        }
                    }
                }
                "toArray" => {}
                other => return Err(format!("Unsupported chained method: `.{other}()`")),
            }
        }

        Ok(cmd)
    }

    fn parse_arg_list(&mut self) -> Result<Vec<MongoValue>, String> {
        self.expect_char(b'(')?;
        let mut args = Vec::new();
        loop {
            self.skip_ws_and_comments(true);
            if self.peek() == Some(b')') {
                self.pos += 1;
                break;
            }
            args.push(self.parse_value()?);
            self.skip_ws_and_comments(true);
            if self.peek() == Some(b',') {
                self.pos += 1;
            } else if self.peek() == Some(b')') {
                self.pos += 1;
                break;
            } else {
                return Err(format!("Expected ',' or ')' at position {}", self.pos));
            }
        }
        Ok(args)
    }

    fn parse_value(&mut self) -> Result<MongoValue, String> {
        self.skip_ws_and_comments(true);
        let b = self
            .peek()
            .ok_or_else(|| "Unexpected end of input while parsing value".to_string())?;
        match b {
            b'{' => self.parse_document(),
            b'[' => self.parse_array(),
            b'"' | b'\'' => Ok(MongoValue::String(self.parse_string_literal()?)),
            b'/' => self.parse_regex_literal(),
            b'-' | b'+' | b'0'..=b'9' => self.parse_number(),
            _ if b.is_ascii_alphabetic() || b == b'_' || b == b'$' => self.parse_keyword_or_ctor(),
            _ => Err(format!(
                "Unexpected character '{}' at position {}",
                b as char, self.pos
            )),
        }
    }

    fn parse_document(&mut self) -> Result<MongoValue, String> {
        self.expect_char(b'{')?;
        let mut fields = Vec::new();
        loop {
            self.skip_ws_and_comments(true);
            if self.peek() == Some(b'}') {
                self.pos += 1;
                break;
            }
            let key = match self.peek() {
                Some(b'"' | b'\'') => self.parse_string_literal()?,
                _ => self.parse_ident()?,
            };
            self.expect_char(b':')?;
            let val = self.parse_value()?;
            fields.push((key, val));
            self.skip_ws_and_comments(true);
            if self.peek() == Some(b',') {
                self.pos += 1;
            } else if self.peek() == Some(b'}') {
                self.pos += 1;
                break;
            } else {
                return Err(format!("Expected ',' or '}}' at position {}", self.pos));
            }
        }
        Ok(MongoValue::Document(fields))
    }

    fn parse_array(&mut self) -> Result<MongoValue, String> {
        self.expect_char(b'[')?;
        let mut items = Vec::new();
        loop {
            self.skip_ws_and_comments(true);
            if self.peek() == Some(b']') {
                self.pos += 1;
                break;
            }
            items.push(self.parse_value()?);
            self.skip_ws_and_comments(true);
            if self.peek() == Some(b',') {
                self.pos += 1;
            } else if self.peek() == Some(b']') {
                self.pos += 1;
                break;
            } else {
                return Err(format!("Expected ',' or ']' at position {}", self.pos));
            }
        }
        Ok(MongoValue::Array(items))
    }

    fn parse_string_literal(&mut self) -> Result<String, String> {
        self.skip_ws_and_comments(true);
        let quote = self
            .peek()
            .filter(|c| *c == b'"' || *c == b'\'')
            .ok_or_else(|| format!("Expected string literal at position {}", self.pos))?;
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == quote {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = self
                    .peek()
                    .ok_or_else(|| "Unterminated escape sequence".to_string())?;
                self.pos += 1;
                match esc {
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'\\' => out.push('\\'),
                    b'"' => out.push('"'),
                    b'\'' => out.push('\''),
                    b'u' => {
                        if self.pos + 4 <= self.bytes.len() {
                            let hex = &self.src[self.pos..self.pos + 4];
                            if let Ok(code) = u32::from_str_radix(hex, 16) {
                                if let Some(ch) = char::from_u32(code) {
                                    out.push(ch);
                                    self.pos += 4;
                                    continue;
                                }
                            }
                        }
                        out.push('u');
                    }
                    other => out.push(other as char),
                }
            } else {
                let ch = self.rest().chars().next().unwrap();
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err("Unterminated string literal".to_string())
    }

    fn parse_regex_literal(&mut self) -> Result<MongoValue, String> {
        self.expect_char(b'/')?;
        let mut pattern = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'/' {
                self.pos += 1;
                let mut options = String::new();
                while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_alphabetic() {
                    options.push(self.bytes[self.pos] as char);
                    self.pos += 1;
                }
                return Ok(MongoValue::Regex { pattern, options });
            }
            if b == b'\\' && self.pos + 1 < self.bytes.len() {
                pattern.push('\\');
                self.pos += 1;
                let ch = self.rest().chars().next().unwrap();
                pattern.push(ch);
                self.pos += ch.len_utf8();
            } else {
                let ch = self.rest().chars().next().unwrap();
                pattern.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err("Unterminated regex literal".to_string())
    }

    fn parse_number(&mut self) -> Result<MongoValue, String> {
        let start = self.pos;
        if matches!(self.peek(), Some(b'-' | b'+')) {
            self.pos += 1;
        }
        let mut is_float = false;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b.is_ascii_digit() {
                self.pos += 1;
            } else if b == b'.' || b == b'e' || b == b'E' {
                is_float = true;
                self.pos += 1;
                if matches!(b, b'e' | b'E') && matches!(self.peek(), Some(b'-' | b'+')) {
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
        let raw = &self.src[start..self.pos];
        if is_float {
            let f = raw
                .parse::<f64>()
                .map_err(|_| format!("Invalid float `{raw}`"))?;
            Ok(MongoValue::Double(f))
        } else {
            let i = raw
                .parse::<i64>()
                .map_err(|_| format!("Invalid integer `{raw}`"))?;
            if let Ok(i32_val) = i32::try_from(i) {
                Ok(MongoValue::Int32(i32_val))
            } else {
                Ok(MongoValue::Int64(i))
            }
        }
    }

    fn parse_keyword_or_ctor(&mut self) -> Result<MongoValue, String> {
        let ident = self.parse_ident()?;
        match ident.as_str() {
            "true" => Ok(MongoValue::Boolean(true)),
            "false" => Ok(MongoValue::Boolean(false)),
            "null" => Ok(MongoValue::Null),
            "undefined" => Ok(MongoValue::Undefined),
            "new" => {
                let ctor = self.parse_ident()?;
                self.parse_ctor(&ctor)
            }
            "mb" => {
                self.skip_ws_and_comments(false);
                if self.peek() == Some(b'.') {
                    self.parse_mb_helper()
                } else {
                    Err("Unexpected identifier `mb`".to_string())
                }
            }
            other => {
                self.skip_ws_and_comments(false);
                if self.peek() == Some(b'(') {
                    self.parse_ctor(other)
                } else {
                    Err(format!("Unexpected identifier `{other}`"))
                }
            }
        }
    }

    /// Parse `mb.regex.<fn>(text[, caseSensitive])` helper calls.
    fn parse_mb_helper(&mut self) -> Result<MongoValue, String> {
        self.expect_char(b'.')?;
        let ns = self.parse_ident()?;
        if ns != "regex" {
            return Err(format!("Unsupported `mb.{ns}` helper"));
        }
        self.expect_char(b'.')?;
        let method = self.parse_ident()?;
        let args = self.parse_arg_list()?;

        let text = match args.first() {
            Some(MongoValue::String(s)) => s.as_str(),
            _ => {
                return Err(format!(
                    "mb.regex.{method}() expects a string as its first argument"
                ))
            }
        };
        let options = match args.get(1) {
            Some(MongoValue::Boolean(true)) => String::new(),
            Some(MongoValue::String(opts)) => opts.clone(),
            _ => "i".to_string(),
        };
        let escaped = escape_regex_body(text);

        let (pattern, negated) = match method.as_str() {
            "contains" => (escaped, false),
            "startsWith" => (format!("^{escaped}"), false),
            "endsWith" => (format!("{escaped}$"), false),
            "exact" => (format!("^{escaped}$"), false),
            "notContains" => (escaped, true),
            "notStartsWith" => (format!("^{escaped}"), true),
            "notEndsWith" => (format!("{escaped}$"), true),
            other => return Err(format!("Unsupported `mb.regex.{other}` helper")),
        };

        let re = MongoValue::Regex { pattern, options };
        if negated {
            Ok(MongoValue::Document(vec![("$not".to_string(), re)]))
        } else {
            Ok(re)
        }
    }

    fn parse_ctor(&mut self, name: &str) -> Result<MongoValue, String> {
        let args = self.parse_arg_list()?;
        match name {
            "ObjectId" => {
                let oid = match args.into_iter().next() {
                    Some(MongoValue::String(s)) => s,
                    None => String::new(),
                    _ => return Err("ObjectId() expects a hex string".to_string()),
                };
                Ok(MongoValue::ObjectId(oid))
            }
            "ISODate" | "Date" => {
                let dt = match args.into_iter().next() {
                    Some(MongoValue::String(s)) => s,
                    None => chrono::Utc::now().to_rfc3339(),
                    _ => return Err(format!("{name}() expects an ISO date string")),
                };
                Ok(MongoValue::DateTime(dt))
            }
            "NumberLong" => {
                let val = match args.into_iter().next() {
                    Some(MongoValue::Int32(i)) => i as i64,
                    Some(MongoValue::Int64(i)) => i,
                    Some(MongoValue::String(s)) => s
                        .trim()
                        .parse::<i64>()
                        .map_err(|_| format!("Invalid NumberLong value `{s}`"))?,
                    _ => return Err("NumberLong() expects an integer or string".to_string()),
                };
                Ok(MongoValue::Int64(val))
            }
            "NumberInt" => {
                let val = match args.into_iter().next() {
                    Some(MongoValue::Int32(i)) => i,
                    Some(MongoValue::Int64(i)) => i32::try_from(i)
                        .map_err(|_| format!("NumberInt overflow for `{i}`"))?,
                    Some(MongoValue::String(s)) => s
                        .trim()
                        .parse::<i32>()
                        .map_err(|_| format!("Invalid NumberInt value `{s}`"))?,
                    _ => return Err("NumberInt() expects an integer or string".to_string()),
                };
                Ok(MongoValue::Int32(val))
            }
            "NumberDecimal" => {
                let val = match args.into_iter().next() {
                    Some(MongoValue::String(s)) => s,
                    Some(MongoValue::Int32(i)) => i.to_string(),
                    Some(MongoValue::Int64(i)) => i.to_string(),
                    Some(MongoValue::Double(f)) => f.to_string(),
                    _ => return Err("NumberDecimal() expects a string or number".to_string()),
                };
                Ok(MongoValue::Decimal128(val))
            }
            other => Err(format!("Unsupported constructor `{other}()`")),
        }
    }
}

fn extract_u64_arg(args: &[MongoValue], method: &str) -> Result<u64, String> {
    match args.first() {
        Some(MongoValue::Int32(i)) if *i >= 0 => Ok(*i as u64),
        Some(MongoValue::Int64(i)) if *i >= 0 => Ok(*i as u64),
        _ => Err(format!(".{method}() expects a non-negative integer")),
    }
}

// ============================================================================
// 3. Visual Query Builder AST
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum MongoVqbOp {
    #[default]
    Equal,
    NotEqual,
    GreaterThan,
    GreaterOrEqual,
    LessThan,
    LessOrEqual,
    Contains,
    NotContains,
    StartsWith,
    NotStartsWith,
    EndsWith,
    NotEndsWith,
    Regex,
    In,
    NotIn,
    IsEmpty,
    IsNotEmpty,
    Exists,
    NotExists,
    IsNull,
    NotNull,
    HasType,
    TextSearch,
    Custom,
}

impl MongoVqbOp {
    pub fn label(self) -> &'static str {
        match self {
            MongoVqbOp::Equal => "equal",
            MongoVqbOp::NotEqual => "not equal",
            MongoVqbOp::GreaterThan => "greater",
            MongoVqbOp::GreaterOrEqual => "greater or equal",
            MongoVqbOp::LessThan => "less",
            MongoVqbOp::LessOrEqual => "less or equal",
            MongoVqbOp::Contains => "contains",
            MongoVqbOp::NotContains => "not contains",
            MongoVqbOp::StartsWith => "starts with",
            MongoVqbOp::NotStartsWith => "not starts with",
            MongoVqbOp::EndsWith => "ends with",
            MongoVqbOp::NotEndsWith => "not ends with",
            MongoVqbOp::Regex => "regex",
            MongoVqbOp::In => "in",
            MongoVqbOp::NotIn => "not in",
            MongoVqbOp::IsEmpty => "is empty",
            MongoVqbOp::IsNotEmpty => "is not empty",
            MongoVqbOp::Exists => "exists",
            MongoVqbOp::NotExists => "not exists",
            MongoVqbOp::IsNull => "is null",
            MongoVqbOp::NotNull => "is not null",
            MongoVqbOp::HasType => "has type",
            MongoVqbOp::TextSearch => "text search",
            MongoVqbOp::Custom => "(custom)",
        }
    }

    pub fn needs_field(self) -> bool {
        !matches!(self, MongoVqbOp::TextSearch)
    }

    pub fn needs_value(self) -> bool {
        !matches!(
            self,
            MongoVqbOp::IsEmpty
                | MongoVqbOp::IsNotEmpty
                | MongoVqbOp::Exists
                | MongoVqbOp::NotExists
                | MongoVqbOp::IsNull
                | MongoVqbOp::NotNull
        )
    }

    pub fn is_string_only(self) -> bool {
        matches!(
            self,
            MongoVqbOp::Contains
                | MongoVqbOp::NotContains
                | MongoVqbOp::StartsWith
                | MongoVqbOp::NotStartsWith
                | MongoVqbOp::EndsWith
                | MongoVqbOp::NotEndsWith
                | MongoVqbOp::Regex
                | MongoVqbOp::IsEmpty
                | MongoVqbOp::IsNotEmpty
                | MongoVqbOp::TextSearch
        )
    }

    pub fn has_single_type(self) -> bool {
        self.is_string_only()
            || !self.needs_value()
            || matches!(self, MongoVqbOp::HasType | MongoVqbOp::Custom)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum MongoVqbType {
    #[default]
    String,
    Int32,
    Int64,
    Double,
    Decimal128,
    Boolean,
    ObjectId,
    Date,
    Null,
    Json,
    Any,
}

impl MongoVqbType {
    /// Map a schema type hint (e.g. from `ColumnInfo::data_type`) to a VQB type.
    pub fn from_type_hint(hint: &str) -> Self {
        match hint.trim().to_ascii_lowercase().as_str() {
            "int32" | "int" => MongoVqbType::Int32,
            "int64" | "long" => MongoVqbType::Int64,
            "decimal128" | "decimal" => MongoVqbType::Decimal128,
            "double" | "number" | "float" => MongoVqbType::Double,
            "boolean" | "bool" => MongoVqbType::Boolean,
            "objectid" => MongoVqbType::ObjectId,
            "datetime" | "date" => MongoVqbType::Date,
            "null" => MongoVqbType::Null,
            "document" | "object" | "array" | "json" => MongoVqbType::Json,
            _ => MongoVqbType::String,
        }
    }

    /// Lightweight client-side validation for typed rule values.
    pub fn is_valid_value(self, raw: &str) -> bool {
        let t = raw.trim();
        if t.is_empty() {
            return true;
        }
        match self {
            MongoVqbType::Int32 => t.parse::<i32>().is_ok(),
            MongoVqbType::Int64 => t.parse::<i64>().is_ok(),
            MongoVqbType::Double => t.parse::<f64>().is_ok(),
            MongoVqbType::Decimal128 => t.parse::<f64>().is_ok(),
            MongoVqbType::ObjectId => t.len() == 24 && t.bytes().all(|b| b.is_ascii_hexdigit()),
            MongoVqbType::Date => {
                // Accept YYYY-MM-DD or YYYY-MM-DDTHH:MM:SS...
                t.len() >= 10
                    && t.as_bytes()[4] == b'-'
                    && t.as_bytes()[7] == b'-'
                    && t[..4].bytes().all(|b| b.is_ascii_digit())
            }
            _ => true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct MongoVqbRule {
    pub field: String,
    pub op: MongoVqbOp,
    pub value_type: MongoVqbType,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MongoVqbNode {
    Rule(MongoVqbRule),
    Group(MongoVqbGroup),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct MongoVqbGroup {
    pub not: bool,
    pub is_or: bool,
    pub rules: Vec<MongoVqbNode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct MongoVqbState {
    pub collection: String,
    pub root: MongoVqbGroup,
    pub projection: String,
    pub sort: String,
    pub skip: Option<u64>,
    pub limit: Option<u64>,
    pub use_fluent_api: bool,
}

impl MongoVqbState {
    /// Render the visual query builder state into a formatted Mongo shell script.
    pub fn to_mongo_script(&self) -> String {
        let coll_expr = format_collection_accessor(&self.collection);
        if self.use_fluent_api {
            return self.to_fluent_script(&coll_expr);
        }

        let filter_str = self.root.to_filter_doc().unwrap_or_else(|| "{}".to_string());
        let mut out = format!("{coll_expr}.find({filter_str})");
        if let Some(proj) = format_field_spec_doc(&self.projection, false) {
            out.push_str(&format!("\n  .projection({proj})"));
        }
        if let Some(sort) = format_field_spec_doc(&self.sort, true) {
            out.push_str(&format!("\n  .sort({sort})"));
        }
        if let Some(skip) = self.skip {
            out.push_str(&format!("\n  .skip({skip})"));
        }
        if let Some(limit) = self.limit {
            out.push_str(&format!("\n  .limit({limit})"));
        }
        out
    }

    fn to_fluent_script(&self, coll_expr: &str) -> String {
        let is_simple_flat_and = !self.root.not
            && !self.root.is_or
            && self
                .root
                .rules
                .iter()
                .all(|n| matches!(n, MongoVqbNode::Rule(_)));

        let mut out = coll_expr.to_string();
        if !is_simple_flat_and {
            let filter_str = self.root.to_filter_doc().unwrap_or_else(|| "{}".to_string());
            out.push_str(&format!(".find({filter_str})"));
        } else {
            let mut has_where = false;
            for node in &self.root.rules {
                if let MongoVqbNode::Rule(rule) = node {
                    let field = rule.field.trim();
                    if field.is_empty() {
                        continue;
                    }
                    let val = format_vqb_literal(&rule.value, rule.value_type);
                    let field_q = quote_js_string(field);
                    let chain = match rule.op {
                        MongoVqbOp::Equal => format!(".where({field_q}).equals({val})"),
                        MongoVqbOp::NotEqual => format!(".where({field_q}).ne({val})"),
                        MongoVqbOp::GreaterThan => format!(".where({field_q}).gt({val})"),
                        MongoVqbOp::GreaterOrEqual => format!(".where({field_q}).gte({val})"),
                        MongoVqbOp::LessThan => format!(".where({field_q}).lt({val})"),
                        MongoVqbOp::LessOrEqual => format!(".where({field_q}).lte({val})"),
                        MongoVqbOp::In => format!(
                            ".where({field_q}).in([{}])",
                            format_in_list(&rule.value, rule.value_type)
                        ),
                        MongoVqbOp::NotIn => format!(
                            ".where({field_q}).nin([{}])",
                            format_in_list(&rule.value, rule.value_type)
                        ),
                        MongoVqbOp::IsEmpty => format!(".where({field_q}).equals(\"\")"),
                        MongoVqbOp::IsNotEmpty => format!(".where({field_q}).ne(\"\")"),
                        MongoVqbOp::Exists => format!(".where({field_q}).exists(true)"),
                        MongoVqbOp::NotExists => format!(".where({field_q}).exists(false)"),
                        MongoVqbOp::IsNull => format!(".where({field_q}).equals(null)"),
                        MongoVqbOp::NotNull => format!(".where({field_q}).ne(null)"),
                        MongoVqbOp::Contains => {
                            format!(".where({field_q}).regex(/{}/i)", escape_regex_body(&rule.value))
                        }
                        MongoVqbOp::NotContains => format!(
                            ".where({field_q}).regex(/^(?!.*{})/i)",
                            escape_regex_body(&rule.value)
                        ),
                        MongoVqbOp::StartsWith => {
                            format!(".where({field_q}).regex(/^{}/i)", escape_regex_body(&rule.value))
                        }
                        MongoVqbOp::NotStartsWith => format!(
                            ".where({field_q}).regex(/^(?!{})/i)",
                            escape_regex_body(&rule.value)
                        ),
                        MongoVqbOp::EndsWith => {
                            format!(".where({field_q}).regex(/{}$/i)", escape_regex_body(&rule.value))
                        }
                        MongoVqbOp::NotEndsWith => format!(
                            ".where({field_q}).regex(/^(?!.*{}$)/i)",
                            escape_regex_body(&rule.value)
                        ),
                        MongoVqbOp::Regex => format!(".where({field_q}).regex(/{}/)", rule.value),
                        MongoVqbOp::HasType => {
                            format!(".where({field_q}).where({field_q}).type({})", quote_js_string(rule.value.trim()))
                        }
                        MongoVqbOp::TextSearch => {
                            format!(".find({{ $text: {{ $search: {} }} }})", quote_js_string(&rule.value))
                        }
                        MongoVqbOp::Custom => {
                            let raw = rule.value.trim();
                            format!(".find({{ {field}: {} }})", if raw.is_empty() { "null" } else { raw })
                        }
                    };
                    out.push_str(&chain);
                    has_where = true;
                }
            }
            if !has_where {
                out.push_str(".find({})");
            }
        }
        if let Some(proj) = format_field_spec_doc(&self.projection, false) {
            out.push_str(&format!(".projection({proj})"));
        }
        if let Some(sort) = format_field_spec_doc(&self.sort, true) {
            out.push_str(&format!(".sort({sort})"));
        }
        if let Some(skip) = self.skip {
            out.push_str(&format!(".skip({skip})"));
        }
        if let Some(limit) = self.limit {
            out.push_str(&format!(".limit({limit})"));
        }
        out
    }

    /// Best-effort parse of a `db.<coll>.find(...)` or Fluent `.where(...)` script into VQB state.
    pub fn from_mongo_script(script: &str) -> Option<Self> {
        if let Ok(cmds) = parse_mongo_script(script) {
            for cmd in cmds {
                if let MongoCommand::Find {
                    collection,
                    filter,
                    projection,
                    sort,
                    skip,
                    limit,
                    ..
                } = cmd
                {
                    let root = mongo_value_to_vqb_group(&filter);
                    let proj_str = projection
                        .as_ref()
                        .map(|v| mongo_doc_to_field_spec(v, false))
                        .unwrap_or_default();
                    let sort_str = sort
                        .as_ref()
                        .map(|v| mongo_doc_to_field_spec(v, true))
                        .unwrap_or_default();
                    return Some(Self {
                        collection,
                        root,
                        projection: proj_str,
                        sort: sort_str,
                        skip,
                        limit,
                        use_fluent_api: false,
                    });
                }
            }
        }
        parse_fluent_find_script(script)
    }
}

/// Extract the `(start_byte, end_byte, statement)` for the Mongo statement at `cursor_byte`.
/// Splits on top-level `;` or blank lines (`\n\s*\n`), respecting braces and string literals.
pub fn extract_mongo_statement_at_cursor(script: &str, cursor_byte: usize) -> (usize, usize, &str) {
    let bytes = script.as_bytes();
    let len = bytes.len();
    let cursor = cursor_byte.min(len);
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut stmt_start = 0usize;
    let mut i = 0usize;
    let mut depth = 0i32;
    let mut in_str: Option<u8> = None;

    while i < len {
        let b = bytes[i];
        if let Some(q) = in_str {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                in_str = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'\'' | b'`' => in_str = Some(b),
            b'{' | b'(' | b'[' => depth += 1,
            b'}' | b')' | b']' => depth = (depth - 1).max(0),
            b';' if depth == 0 => {
                ranges.push((stmt_start, i));
                stmt_start = i + 1;
            }
            b'\n' if depth == 0 => {
                // Check for blank line
                let mut j = i + 1;
                while j < len && (bytes[j] == b' ' || bytes[j] == b'\t' || bytes[j] == b'\r') {
                    j += 1;
                }
                if j < len && bytes[j] == b'\n' {
                    ranges.push((stmt_start, i));
                    stmt_start = j + 1;
                    i = j;
                }
            }
            _ => {}
        }
        i += 1;
    }
    ranges.push((stmt_start, len));

    for (s, e) in &ranges {
        if cursor >= *s && cursor <= *e {
            let trimmed_start = s + script[*s..*e].find(|c: char| !c.is_whitespace()).unwrap_or(0);
            let trimmed_end = *s + script[*s..*e].trim_end().len();
            if trimmed_start < trimmed_end {
                return (trimmed_start, trimmed_end, &script[trimmed_start..trimmed_end]);
            }
        }
    }
    (cursor, cursor, "")
}

impl MongoVqbGroup {
    fn to_filter_doc(&self) -> Option<String> {
        let parts: Vec<String> = self
            .rules
            .iter()
            .filter_map(|node| match node {
                MongoVqbNode::Rule(r) => r.to_filter_doc(),
                MongoVqbNode::Group(g) => g.to_filter_doc(),
            })
            .collect();

        if parts.is_empty() {
            return None;
        }
        let combined = if parts.len() == 1 && !self.is_or {
            parts.into_iter().next().unwrap()
        } else {
            let op = if self.is_or { "$or" } else { "$and" };
            format!("{{ {op}: [{}] }}", parts.join(", "))
        };

        if self.not {
            Some(format!("{{ $nor: [{combined}] }}"))
        } else {
            Some(combined)
        }
    }
}

impl MongoVqbRule {
    fn to_filter_doc(&self) -> Option<String> {
        if self.op == MongoVqbOp::TextSearch {
            return Some(format!(
                "{{ $text: {{ $search: {} }} }}",
                quote_js_string(&self.value)
            ));
        }
        let field = self.field.trim();
        if field.is_empty() {
            return None;
        }
        let key = format_doc_key(field);
        let val = format_vqb_literal(&self.value, self.value_type);
        let expr = match self.op {
            MongoVqbOp::Equal => format!("{{ {key}: {val} }}"),
            MongoVqbOp::NotEqual => format!("{{ {key}: {{ $ne: {val} }} }}"),
            MongoVqbOp::GreaterThan => format!("{{ {key}: {{ $gt: {val} }} }}"),
            MongoVqbOp::GreaterOrEqual => format!("{{ {key}: {{ $gte: {val} }} }}"),
            MongoVqbOp::LessThan => format!("{{ {key}: {{ $lt: {val} }} }}"),
            MongoVqbOp::LessOrEqual => format!("{{ {key}: {{ $lte: {val} }} }}"),
            MongoVqbOp::Contains => {
                format!("{{ {key}: /{}/i }}", escape_regex_body(&self.value))
            }
            MongoVqbOp::NotContains => {
                format!("{{ {key}: {{ $not: /{}/i }} }}", escape_regex_body(&self.value))
            }
            MongoVqbOp::StartsWith => {
                format!("{{ {key}: /^{}/i }}", escape_regex_body(&self.value))
            }
            MongoVqbOp::NotStartsWith => {
                format!("{{ {key}: {{ $not: /^{}/i }} }}", escape_regex_body(&self.value))
            }
            MongoVqbOp::EndsWith => {
                format!("{{ {key}: /{}$/i }}", escape_regex_body(&self.value))
            }
            MongoVqbOp::NotEndsWith => {
                format!("{{ {key}: {{ $not: /{}$/i }} }}", escape_regex_body(&self.value))
            }
            MongoVqbOp::Regex => format!("{{ {key}: /{}/ }}", self.value),
            MongoVqbOp::In => {
                format!(
                    "{{ {key}: {{ $in: [{}] }} }}",
                    format_in_list(&self.value, self.value_type)
                )
            }
            MongoVqbOp::NotIn => {
                format!(
                    "{{ {key}: {{ $nin: [{}] }} }}",
                    format_in_list(&self.value, self.value_type)
                )
            }
            MongoVqbOp::IsEmpty => format!("{{ {key}: \"\" }}"),
            MongoVqbOp::IsNotEmpty => format!("{{ {key}: {{ $ne: \"\" }} }}"),
            MongoVqbOp::Exists => format!("{{ {key}: {{ $exists: true }} }}"),
            MongoVqbOp::NotExists => format!("{{ {key}: {{ $exists: false }} }}"),
            MongoVqbOp::IsNull => format!("{{ {key}: null }}"),
            MongoVqbOp::NotNull => format!("{{ {key}: {{ $ne: null }} }}"),
            MongoVqbOp::HasType => {
                let ty_val = self.value.trim();
                let ty_lit = if ty_val.parse::<i32>().is_ok() {
                    ty_val.to_string()
                } else {
                    quote_js_string(if ty_val.is_empty() { "string" } else { ty_val })
                };
                format!("{{ {key}: {{ $type: {ty_lit} }} }}")
            }
            MongoVqbOp::TextSearch => {
                format!("{{ $text: {{ $search: {} }} }}", quote_js_string(&self.value))
            }
            MongoVqbOp::Custom => {
                let raw = self.value.trim();
                format!("{{ {key}: {} }}", if raw.is_empty() { "null" } else { raw })
            }
        };
        Some(expr)
    }
}

/// Convert `field1, -field2` field spec (or raw `{ ... }` object) into a Mongo doc string.
fn format_field_spec_doc(raw: &str, is_sort: bool) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "{}" {
        return None;
    }
    if trimmed.starts_with('{') {
        return Some(trimmed.to_string());
    }
    let mut entries = Vec::new();
    for part in trimmed.split(',') {
        let token = part.trim();
        if token.is_empty() {
            continue;
        }
        if let Some(field) = token.strip_prefix('-') {
            let field = field.trim();
            if !field.is_empty() {
                let val = if is_sort { -1 } else { 0 };
                entries.push(format!("{}: {val}", format_doc_key(field)));
            }
        } else {
            entries.push(format!("{}: 1", format_doc_key(token)));
        }
    }
    if entries.is_empty() {
        None
    } else {
        Some(format!("{{ {} }}", entries.join(", ")))
    }
}

fn mongo_doc_to_field_spec(val: &MongoValue, is_sort: bool) -> String {
    let MongoValue::Document(fields) = val else {
        return String::new();
    };
    let mut parts = Vec::new();
    for (k, v) in fields {
        let is_neg = match v {
            MongoValue::Int32(n) => if is_sort { *n < 0 } else { *n == 0 },
            MongoValue::Int64(n) => if is_sort { *n < 0 } else { *n == 0 },
            MongoValue::Double(n) => if is_sort { *n < 0.0 } else { *n == 0.0 },
            MongoValue::Boolean(b) => !*b,
            _ => false,
        };
        if is_neg {
            parts.push(format!("-{k}"));
        } else {
            parts.push(k.clone());
        }
    }
    parts.join(", ")
}

fn mongo_value_to_vqb_group(val: &MongoValue) -> MongoVqbGroup {
    let MongoValue::Document(fields) = val else {
        return MongoVqbGroup::default();
    };
    if fields.is_empty() {
        return MongoVqbGroup::default();
    }
    if fields.len() == 1 {
        let (k, v) = &fields[0];
        match k.as_str() {
            "$and" | "$or" => {
                if let MongoValue::Array(items) = v {
                    return MongoVqbGroup {
                        not: false,
                        is_or: k == "$or",
                        rules: items.iter().map(mongo_value_to_vqb_node).collect(),
                    };
                }
            }
            "$nor" => {
                if let MongoValue::Array(items) = v {
                    if items.len() == 1 {
                        let mut inner = mongo_value_to_vqb_group(&items[0]);
                        inner.not = !inner.not;
                        return inner;
                    }
                    return MongoVqbGroup {
                        not: true,
                        is_or: true,
                        rules: items.iter().map(mongo_value_to_vqb_node).collect(),
                    };
                }
            }
            _ => {}
        }
    }
    let mut rules = Vec::new();
    for (field, cond) in fields {
        if field == "$and" || field == "$or" || field == "$nor" {
            let sub = mongo_value_to_vqb_group(&MongoValue::Document(vec![(
                field.clone(),
                cond.clone(),
            )]));
            rules.push(MongoVqbNode::Group(sub));
        } else if field == "$text" {
            if let MongoValue::Document(text_ops) = cond
                && let Some((_, MongoValue::String(search))) =
                    text_ops.iter().find(|(k, _)| k == "$search")
            {
                rules.push(MongoVqbNode::Rule(MongoVqbRule {
                    field: String::new(),
                    op: MongoVqbOp::TextSearch,
                    value_type: MongoVqbType::String,
                    value: search.clone(),
                }));
            }
        } else if let MongoValue::Document(ops) = cond
            && ops.len() > 1
            && ops.iter().all(|(k, _)| k.starts_with('$'))
        {
            for (op_k, op_v) in ops {
                let single = MongoValue::Document(vec![(op_k.clone(), op_v.clone())]);
                rules.push(MongoVqbNode::Rule(mongo_field_cond_to_rule(field, &single)));
            }
        } else {
            rules.push(MongoVqbNode::Rule(mongo_field_cond_to_rule(field, cond)));
        }
    }
    MongoVqbGroup {
        not: false,
        is_or: false,
        rules,
    }
}

fn mongo_value_to_vqb_node(val: &MongoValue) -> MongoVqbNode {
    if let MongoValue::Document(fields) = val
        && fields.len() == 1
    {
        let (k, v) = &fields[0];
        if k == "$and" || k == "$or" || k == "$nor" {
            return MongoVqbNode::Group(mongo_value_to_vqb_group(val));
        }
        return MongoVqbNode::Rule(mongo_field_cond_to_rule(k, v));
    }
    let grp = mongo_value_to_vqb_group(val);
    if grp.rules.len() == 1 && !grp.not && !grp.is_or {
        grp.rules.into_iter().next().unwrap()
    } else {
        MongoVqbNode::Group(grp)
    }
}

fn mongo_field_cond_to_rule(field: &str, cond: &MongoValue) -> MongoVqbRule {
    match cond {
        MongoValue::Null => MongoVqbRule {
            field: field.to_string(),
            op: MongoVqbOp::IsNull,
            value_type: MongoVqbType::Null,
            value: String::new(),
        },
        MongoValue::String(s) if s.is_empty() => MongoVqbRule {
            field: field.to_string(),
            op: MongoVqbOp::IsEmpty,
            value_type: MongoVqbType::String,
            value: String::new(),
        },
        MongoValue::Regex { pattern, options } => {
            let (op, val) = parse_regex_pattern(pattern, options, false);
            MongoVqbRule {
                field: field.to_string(),
                op,
                value_type: MongoVqbType::String,
                value: val,
            }
        }
        MongoValue::Document(ops) if ops.len() == 1 => {
            let (op_key, op_val) = &ops[0];
            match op_key.as_str() {
                "$ne" => match op_val {
                    MongoValue::Null => MongoVqbRule {
                        field: field.to_string(),
                        op: MongoVqbOp::NotNull,
                        value_type: MongoVqbType::Null,
                        value: String::new(),
                    },
                    MongoValue::String(s) if s.is_empty() => MongoVqbRule {
                        field: field.to_string(),
                        op: MongoVqbOp::IsNotEmpty,
                        value_type: MongoVqbType::String,
                        value: String::new(),
                    },
                    _ => {
                        let (ty, val) = mongo_scalar_to_vqb(op_val);
                        MongoVqbRule {
                            field: field.to_string(),
                            op: MongoVqbOp::NotEqual,
                            value_type: ty,
                            value: val,
                        }
                    }
                },
                "$gt" | "$gte" | "$lt" | "$lte" => {
                    let op = match op_key.as_str() {
                        "$gt" => MongoVqbOp::GreaterThan,
                        "$gte" => MongoVqbOp::GreaterOrEqual,
                        "$lt" => MongoVqbOp::LessThan,
                        _ => MongoVqbOp::LessOrEqual,
                    };
                    let (ty, val) = mongo_scalar_to_vqb(op_val);
                    MongoVqbRule {
                        field: field.to_string(),
                        op,
                        value_type: ty,
                        value: val,
                    }
                }
                "$in" | "$nin" => {
                    let op = if op_key == "$in" {
                        MongoVqbOp::In
                    } else {
                        MongoVqbOp::NotIn
                    };
                    let (ty, val) = if let MongoValue::Array(items) = op_val {
                        let first_ty = items
                            .first()
                            .map(|v| mongo_scalar_to_vqb(v).0)
                            .unwrap_or(MongoVqbType::String);
                        let joined = items
                            .iter()
                            .map(|v| mongo_scalar_to_vqb(v).1)
                            .collect::<Vec<_>>()
                            .join(", ");
                        (first_ty, joined)
                    } else {
                        (MongoVqbType::String, String::new())
                    };
                    MongoVqbRule {
                        field: field.to_string(),
                        op,
                        value_type: ty,
                        value: val,
                    }
                }
                "$exists" => {
                    let exists = matches!(op_val, MongoValue::Boolean(true));
                    MongoVqbRule {
                        field: field.to_string(),
                        op: if exists {
                            MongoVqbOp::Exists
                        } else {
                            MongoVqbOp::NotExists
                        },
                        value_type: MongoVqbType::Boolean,
                        value: String::new(),
                    }
                }
                "$type" => {
                    let (_, val) = mongo_scalar_to_vqb(op_val);
                    MongoVqbRule {
                        field: field.to_string(),
                        op: MongoVqbOp::HasType,
                        value_type: MongoVqbType::String,
                        value: val,
                    }
                }
                "$not" => {
                    if let MongoValue::Regex { pattern, options } = op_val {
                        let (op, val) = parse_regex_pattern(pattern, options, true);
                        return MongoVqbRule {
                            field: field.to_string(),
                            op,
                            value_type: MongoVqbType::String,
                            value: val,
                        };
                    }
                    let (ty, val) = mongo_scalar_to_vqb(cond);
                    MongoVqbRule {
                        field: field.to_string(),
                        op: MongoVqbOp::Equal,
                        value_type: ty,
                        value: val,
                    }
                }
                _ => {
                    let (ty, val) = mongo_scalar_to_vqb(cond);
                    MongoVqbRule {
                        field: field.to_string(),
                        op: MongoVqbOp::Equal,
                        value_type: ty,
                        value: val,
                    }
                }
            }
        }
        _ => {
            let (ty, val) = mongo_scalar_to_vqb(cond);
            MongoVqbRule {
                field: field.to_string(),
                op: MongoVqbOp::Equal,
                value_type: ty,
                value: val,
            }
        }
    }
}

fn parse_regex_pattern(pattern: &str, options: &str, negated: bool) -> (MongoVqbOp, String) {
    let ci = options.contains('i');
    if ci {
        if let Some(rest) = pattern.strip_prefix('^')
            && !rest.ends_with('$')
        {
            return (
                if negated {
                    MongoVqbOp::NotStartsWith
                } else {
                    MongoVqbOp::StartsWith
                },
                unescape_regex_body(rest),
            );
        }
        if let Some(rest) = pattern.strip_suffix('$')
            && !rest.starts_with('^')
        {
            return (
                if negated {
                    MongoVqbOp::NotEndsWith
                } else {
                    MongoVqbOp::EndsWith
                },
                unescape_regex_body(rest),
            );
        }
        if !pattern.starts_with('^') && !pattern.ends_with('$') {
            return (
                if negated {
                    MongoVqbOp::NotContains
                } else {
                    MongoVqbOp::Contains
                },
                unescape_regex_body(pattern),
            );
        }
    }
    (MongoVqbOp::Regex, pattern.to_string())
}

fn unescape_regex_body(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\'
            && let Some(next) = chars.next()
        {
            out.push(next);
            continue;
        }
        out.push(ch);
    }
    out
}

fn mongo_scalar_to_vqb(val: &MongoValue) -> (MongoVqbType, String) {
    match val {
        MongoValue::String(s) => (MongoVqbType::String, s.clone()),
        MongoValue::Int32(n) => (MongoVqbType::Int32, n.to_string()),
        MongoValue::Int64(n) => (MongoVqbType::Int64, n.to_string()),
        MongoValue::Double(n) => (MongoVqbType::Double, format_double(*n)),
        MongoValue::Boolean(b) => (MongoVqbType::Boolean, b.to_string()),
        MongoValue::ObjectId(id) => (MongoVqbType::ObjectId, id.clone()),
        MongoValue::DateTime(dt) => (MongoVqbType::Date, dt.clone()),
        MongoValue::Null | MongoValue::Undefined => (MongoVqbType::Null, String::new()),
        _ => (MongoVqbType::Json, val.to_shell_json(0)),
    }
}

fn format_collection_accessor(collection: &str) -> String {
    let valid_ident = !collection.is_empty()
        && collection
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_');
    if valid_ident {
        format!("db.{collection}")
    } else {
        format!("db.getCollection({})", quote_js_string(collection))
    }
}

fn format_doc_key(field: &str) -> String {
    let simple = !field.is_empty()
        && field
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
    if simple {
        field.to_string()
    } else {
        quote_js_string(field)
    }
}

fn quote_js_string(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| format!("\"{s}\""))
}

fn escape_regex_body(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if matches!(
            ch,
            '\\' | '^' | '$' | '.' | '|' | '?' | '*' | '+' | '(' | ')' | '[' | ']' | '{' | '}' | '/'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn format_vqb_literal(raw: &str, ty: MongoVqbType) -> String {
    let trimmed = raw.trim();
    match ty {
        MongoVqbType::String => quote_js_string(raw),
        MongoVqbType::Int32 => trimmed.parse::<i32>().map_or_else(|_| "0".to_string(), |n| n.to_string()),
        MongoVqbType::Int64 => {
            let n = trimmed.parse::<i64>().unwrap_or(0);
            format!("NumberLong({n})")
        }
        MongoVqbType::Double => trimmed.parse::<f64>().map_or_else(|_| "0.0".to_string(), |n| n.to_string()),
        MongoVqbType::Decimal128 => {
            let s = if trimmed.is_empty() { "0" } else { trimmed };
            format!("NumberDecimal({})", quote_js_string(s))
        }
        MongoVqbType::Boolean => {
            if trimmed.eq_ignore_ascii_case("true") || trimmed == "1" {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        MongoVqbType::ObjectId => format!("ObjectId({})", quote_js_string(trimmed)),
        MongoVqbType::Date => format!("ISODate({})", quote_js_string(trimmed)),
        MongoVqbType::Null => "null".to_string(),
        MongoVqbType::Json | MongoVqbType::Any => {
            if trimmed.is_empty() {
                "null".to_string()
            } else {
                trimmed.to_string()
            }
        }
    }
}

fn format_in_list(raw: &str, ty: MongoVqbType) -> String {
    // Split on top-level commas (respecting quotes and parens) so mixed-type or quoted values work.
    let mut items = Vec::new();
    let mut start = 0usize;
    let mut in_str: Option<char> = None;
    let mut paren_depth = 0i32;
    let chars: Vec<(usize, char)> = raw.char_indices().collect();
    let mut i = 0;
    while i < chars.len() {
        let (idx, ch) = chars[i];
        if let Some(q) = in_str {
            if ch == '\\' {
                i += 2;
                continue;
            }
            if ch == q {
                in_str = None;
            }
        } else {
            match ch {
                '"' | '\'' => in_str = Some(ch),
                '(' | '[' | '{' => paren_depth += 1,
                ')' | ']' | '}' => paren_depth = (paren_depth - 1).max(0),
                ',' if paren_depth == 0 => {
                    items.push(raw[start..idx].trim());
                    start = idx + 1;
                }
                _ => {}
            }
        }
        i += 1;
    }
    if start <= raw.len() {
        items.push(raw[start..].trim());
    }

    items
        .into_iter()
        .filter(|s| !s.is_empty())
        .map(|item| {
            if ty == MongoVqbType::Any {
                if (item.starts_with('"') && item.ends_with('"'))
                    || (item.starts_with('\'') && item.ends_with('\''))
                    || item.parse::<f64>().is_ok()
                    || item == "true"
                    || item == "false"
                    || item == "null"
                    || item.starts_with("ObjectId(")
                    || item.starts_with("ISODate(")
                    || item.starts_with("NumberLong(")
                    || item.starts_with("NumberDecimal(")
                {
                    item.to_string()
                } else {
                    quote_js_string(item)
                }
            } else {
                format_vqb_literal(item, ty)
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Best-effort parser for Fluent API chains (`db.coll.where("f").gte(18)...`).
fn parse_fluent_find_script(script: &str) -> Option<MongoVqbState> {
    let trimmed = script.trim().trim_end_matches(';').trim();
    let after_db = trimmed.strip_prefix("db.")?;
    let (collection, rest) = if let Some(after_gc) = after_db.strip_prefix("getCollection(") {
        let close = after_gc.find(')')?;
        let coll = after_gc[..close].trim().trim_matches(|c| c == '"' || c == '\'');
        (coll.to_string(), &after_gc[close + 1..])
    } else {
        let dot = after_db.find('.')?;
        (after_db[..dot].trim().to_string(), &after_db[dot..])
    };
    if !rest.contains(".where(") {
        return None;
    }

    let mut state = MongoVqbState {
        collection,
        root: MongoVqbGroup::default(),
        projection: String::new(),
        sort: String::new(),
        skip: None,
        limit: None,
        use_fluent_api: true,
    };

    // Parse `.where("field").op(val)` segments
    let mut rem = rest;
    while let Some(w_idx) = rem.find(".where(") {
        let after_w = &rem[w_idx + 7..];
        let Some(w_end) = after_w.find(')') else {
            break;
        };
        let field = after_w[..w_end]
            .trim()
            .trim_matches(|c| c == '"' || c == '\'')
            .to_string();
        let after_field = after_w[w_end + 1..].trim_start();
        if let Some(after_dot) = after_field.strip_prefix('.')
            && let Some(op_paren) = after_dot.find('(')
        {
            let op_name = after_dot[..op_paren].trim();
            let args_start = &after_dot[op_paren + 1..];
            if let Some(close_paren) = find_matching_paren(args_start) {
                let raw_arg = args_start[..close_paren].trim();
                let (op, ty, val) = match op_name {
                    "equals" | "eq" => {
                        if raw_arg == "null" {
                            (MongoVqbOp::IsNull, MongoVqbType::Null, String::new())
                        } else if raw_arg == "\"\"" || raw_arg == "''" {
                            (MongoVqbOp::IsEmpty, MongoVqbType::String, String::new())
                        } else if let Ok(mv) = parse_mongo_doc_literal(raw_arg) {
                            let (t, v) = mongo_scalar_to_vqb(&mv);
                            (MongoVqbOp::Equal, t, v)
                        } else {
                            (MongoVqbOp::Equal, MongoVqbType::Any, raw_arg.to_string())
                        }
                    }
                    "ne" => {
                        if raw_arg == "null" {
                            (MongoVqbOp::NotNull, MongoVqbType::Null, String::new())
                        } else if raw_arg == "\"\"" || raw_arg == "''" {
                            (MongoVqbOp::IsNotEmpty, MongoVqbType::String, String::new())
                        } else if let Ok(mv) = parse_mongo_doc_literal(raw_arg) {
                            let (t, v) = mongo_scalar_to_vqb(&mv);
                            (MongoVqbOp::NotEqual, t, v)
                        } else {
                            (MongoVqbOp::NotEqual, MongoVqbType::Any, raw_arg.to_string())
                        }
                    }
                    "gt" | "gte" | "lt" | "lte" => {
                        let op = match op_name {
                            "gt" => MongoVqbOp::GreaterThan,
                            "gte" => MongoVqbOp::GreaterOrEqual,
                            "lt" => MongoVqbOp::LessThan,
                            _ => MongoVqbOp::LessOrEqual,
                        };
                        if let Ok(mv) = parse_mongo_doc_literal(raw_arg) {
                            let (t, v) = mongo_scalar_to_vqb(&mv);
                            (op, t, v)
                        } else {
                            (op, MongoVqbType::Any, raw_arg.to_string())
                        }
                    }
                    "in" | "nin" => {
                        let op = if op_name == "in" {
                            MongoVqbOp::In
                        } else {
                            MongoVqbOp::NotIn
                        };
                        let inner = raw_arg.trim().trim_start_matches('[').trim_end_matches(']');
                        (op, MongoVqbType::Any, inner.to_string())
                    }
                    "exists" => {
                        let ex = raw_arg != "false";
                        (
                            if ex { MongoVqbOp::Exists } else { MongoVqbOp::NotExists },
                            MongoVqbType::Boolean,
                            String::new(),
                        )
                    }
                    "regex" => {
                        if let Ok(MongoValue::Regex { pattern, options }) =
                            parse_mongo_doc_literal(raw_arg)
                        {
                            let (op, val) = parse_regex_pattern(&pattern, &options, false);
                            (op, MongoVqbType::String, val)
                        } else {
                            (MongoVqbOp::Regex, MongoVqbType::String, raw_arg.to_string())
                        }
                    }
                    _ => {
                        rem = &args_start[close_paren + 1..];
                        continue;
                    }
                };
                state.root.rules.push(MongoVqbNode::Rule(MongoVqbRule {
                    field,
                    op,
                    value_type: ty,
                    value: val,
                }));
                rem = &args_start[close_paren + 1..];
                continue;
            }
        }
        rem = after_field;
    }

    // Extract optional .projection(...), .sort(...), .skip(...), .limit(...)
    for (method, kind) in [
        (".projection(", "proj"),
        (".sort(", "sort"),
        (".skip(", "skip"),
        (".limit(", "limit"),
    ] {
        if let Some(idx) = rest.find(method) {
            let after = &rest[idx + method.len()..];
            if let Some(close) = find_matching_paren(after) {
                let arg = after[..close].trim();
                match kind {
                    "proj" => {
                        if let Ok(mv) = parse_mongo_doc_literal(arg) {
                            state.projection = mongo_doc_to_field_spec(&mv, false);
                        }
                    }
                    "sort" => {
                        if let Ok(mv) = parse_mongo_doc_literal(arg) {
                            state.sort = mongo_doc_to_field_spec(&mv, true);
                        }
                    }
                    "skip" => state.skip = arg.parse::<u64>().ok(),
                    "limit" => state.limit = arg.parse::<u64>().ok(),
                    _ => {}
                }
            }
        }
    }

    Some(state)
}

fn find_matching_paren(s: &str) -> Option<usize> {
    let mut depth = 1i32;
    let mut in_str: Option<char> = None;
    let mut chars = s.char_indices();
    while let Some((idx, ch)) = chars.next() {
        if let Some(q) = in_str {
            if ch == '\\' {
                chars.next();
                continue;
            }
            if ch == q {
                in_str = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => in_str = Some(ch),
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

// ============================================================================
// 4. Context-Aware Mongo IntelliSense
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MongoSuggestionKind {
    Collection,
    Method,
    Field,
    Operator,
    Keyword,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MongoSuggestion {
    pub label: String,
    pub insert_text: String,
    pub detail: String,
    pub kind: MongoSuggestionKind,
}

const DB_METHODS: &[(&str, &str, &str)] = &[
    ("getCollection", "getCollection(\"\")", "Get collection by name"),
    ("getSiblingDB", "getSiblingDB(\"\")", "Switch to another database"),
    ("getCollectionNames", "getCollectionNames()", "List collection names"),
    ("runCommand", "runCommand({})", "Run database command"),
    ("stats", "stats()", "Database statistics"),
    ("dropDatabase", "dropDatabase()", "Drop current database"),
];

const COLLECTION_METHODS: &[(&str, &str, &str)] = &[
    ("find", "find({})", "Query documents"),
    ("findOne", "findOne({})", "Find a single document"),
    ("aggregate", "aggregate([])", "Run aggregation pipeline"),
    ("countDocuments", "countDocuments({})", "Count matching documents"),
    ("estimatedDocumentCount", "estimatedDocumentCount()", "Fast estimated doc count"),
    ("insertOne", "insertOne({})", "Insert one document"),
    ("insertMany", "insertMany([])", "Insert multiple documents"),
    ("updateOne", "updateOne({}, { $set: {} })", "Update first matching document"),
    ("updateMany", "updateMany({}, { $set: {} })", "Update all matching documents"),
    ("replaceOne", "replaceOne({}, {})", "Replace matching document"),
    ("deleteOne", "deleteOne({})", "Delete first matching document"),
    ("deleteMany", "deleteMany({})", "Delete all matching documents"),
    ("createIndex", "createIndex({})", "Create index on collection"),
    ("dropIndex", "dropIndex(\"\")", "Drop index by name"),
    ("getIndexes", "getIndexes()", "List collection indexes"),
    ("drop", "drop()", "Drop collection"),
];

const CURSOR_METHODS: &[(&str, &str, &str)] = &[
    ("projection", "projection({})", "Select returned fields"),
    ("sort", "sort({})", "Sort results"),
    ("limit", "limit(50)", "Limit result count"),
    ("skip", "skip(0)", "Skip N documents"),
    ("toArray", "toArray()", "Materialize cursor into array"),
    ("forEach", "forEach(doc => {})", "Iterate over each document"),
    ("map", "map(doc => doc)", "Transform each document"),
    ("count", "count()", "Count cursor results"),
    ("explain", "explain()", "Return query execution plan"),
];

const CONSOLE_METHODS: &[(&str, &str, &str)] = &[
    ("log", "log()", "Print to Console tab"),
    ("info", "info()", "Print info to Console tab"),
    ("warn", "warn()", "Print warning to Console tab"),
    ("error", "error()", "Print error to Console tab"),
    ("debug", "debug()", "Print debug to Console tab"),
];

const JSON_METHODS: &[(&str, &str, &str)] = &[
    ("stringify", "stringify()", "Serialize value to JSON"),
    ("parse", "parse(\"\")", "Parse JSON string"),
];

const MATH_METHODS: &[(&str, &str, &str)] = &[
    ("floor", "floor()", "Round down"),
    ("ceil", "ceil()", "Round up"),
    ("round", "round()", "Round to nearest integer"),
    ("max", "max()", "Maximum value"),
    ("min", "min()", "Minimum value"),
    ("abs", "abs()", "Absolute value"),
    ("random", "random()", "Random float in [0, 1)"),
];

const OBJECT_METHODS: &[(&str, &str, &str)] = &[
    ("keys", "keys()", "Object own enumerable keys"),
    ("values", "values()", "Object own enumerable values"),
    ("entries", "entries()", "Object [key, value] pairs"),
    ("assign", "assign({}, )", "Copy properties to target"),
];

const ARRAY_STATIC_METHODS: &[(&str, &str, &str)] = &[
    ("isArray", "isArray()", "Check if value is an array"),
    ("from", "from()", "Create array from iterable"),
];

const VAR_MEMBER_METHODS: &[(&str, &str, &str)] = &[
    ("length", "length", "Array length"),
    ("forEach", "forEach(item => {})", "Iterate over elements"),
    ("map", "map(item => item)", "Transform elements"),
    ("filter", "filter(item => true)", "Filter elements"),
    ("find", "find(item => true)", "Find matching element"),
    ("slice", "slice(0, 10)", "Slice array"),
    ("push", "push()", "Append element"),
    ("join", "join(\", \")", "Join elements into string"),
    ("toArray", "toArray()", "Materialize cursor into array"),
    ("sort", "sort({})", "Sort cursor or array"),
    ("limit", "limit(50)", "Limit cursor results"),
    ("skip", "skip(0)", "Skip cursor results"),
    ("projection", "projection({})", "Select returned fields"),
    ("count", "count()", "Count cursor results"),
];

const TOP_LEVEL_ITEMS: &[(&str, &str, &str, MongoSuggestionKind)] = &[
    ("db", "db.", "Current MongoDB database", MongoSuggestionKind::Keyword),
    ("console.log", "console.log()", "Print value to Console", MongoSuggestionKind::Method),
    ("console.info", "console.info()", "Print info to Console", MongoSuggestionKind::Method),
    ("console.warn", "console.warn()", "Print warning to Console", MongoSuggestionKind::Method),
    ("console.error", "console.error()", "Print error to Console", MongoSuggestionKind::Method),
    ("print", "print()", "Print value to Console", MongoSuggestionKind::Method),
    ("ObjectId", "ObjectId(\"\")", "Construct BSON ObjectId", MongoSuggestionKind::Method),
    ("ISODate", "ISODate(\"\")", "Construct ISO-8601 Date", MongoSuggestionKind::Method),
    ("NumberLong", "NumberLong(\"\")", "Construct 64-bit integer", MongoSuggestionKind::Method),
    ("NumberDecimal", "NumberDecimal(\"\")", "Construct Decimal128", MongoSuggestionKind::Method),
    ("JSON.stringify", "JSON.stringify()", "Serialize value to JSON", MongoSuggestionKind::Method),
    ("JSON.parse", "JSON.parse(\"\")", "Parse JSON string", MongoSuggestionKind::Method),
    ("use", "use ", "Switch database", MongoSuggestionKind::Keyword),
    ("show collections", "show collections", "List collections", MongoSuggestionKind::Keyword),
    ("show dbs", "show dbs", "List databases", MongoSuggestionKind::Keyword),
    ("var", "var ", "Declare variable", MongoSuggestionKind::Keyword),
    ("let", "let ", "Declare block variable", MongoSuggestionKind::Keyword),
    ("const", "const ", "Declare constant", MongoSuggestionKind::Keyword),
    ("function", "function name() {}", "Define function", MongoSuggestionKind::Keyword),
    ("for", "for (let i = 0; i < ; i++) {}", "For loop", MongoSuggestionKind::Keyword),
    ("while", "while () {}", "While loop", MongoSuggestionKind::Keyword),
    ("if", "if () {}", "Conditional branch", MongoSuggestionKind::Keyword),
    ("try", "try {} catch (e) {}", "Try/catch block", MongoSuggestionKind::Keyword),
    ("return", "return ", "Return value", MongoSuggestionKind::Keyword),
];

const MONGO_OPERATORS: &[(&str, &str)] = &[
    ("$eq", "Equal"),
    ("$ne", "Not equal"),
    ("$gt", "Greater than"),
    ("$gte", "Greater than or equal"),
    ("$lt", "Less than"),
    ("$lte", "Less than or equal"),
    ("$in", "Matches any value in array"),
    ("$nin", "Matches none of the values in array"),
    ("$and", "Logical AND"),
    ("$or", "Logical OR"),
    ("$not", "Logical NOT"),
    ("$regex", "Regular expression match"),
    ("$exists", "Field existence check"),
    ("$type", "BSON type check"),
    ("$elemMatch", "Match array element"),
    ("$size", "Match array length"),
    ("$all", "Match all array elements"),
    ("$expr", "Aggregation expression in query"),
    ("$mod", "Modulo operation"),
    ("$text", "Text search"),
    ("$match", "Aggregation filter stage"),
    ("$group", "Aggregation group stage"),
    ("$project", "Aggregation projection stage"),
    ("$addFields", "Aggregation add fields stage"),
    ("$sort", "Aggregation sort stage"),
    ("$limit", "Aggregation limit stage"),
    ("$skip", "Aggregation skip stage"),
    ("$unwind", "Deconstruct array field"),
    ("$lookup", "Left outer join stage"),
    ("$count", "Aggregation count stage"),
    ("$facet", "Multi-pipeline facet stage"),
    ("$replaceRoot", "Replace root document stage"),
    ("$sample", "Random sample stage"),
    ("$sortByCount", "Group and sort by count"),
    ("$out", "Write results to collection"),
    ("$merge", "Merge results into collection"),
    ("$set", "Set field value(s)"),
    ("$unset", "Remove field(s)"),
    ("$inc", "Increment numeric field"),
    ("$mul", "Multiply numeric field"),
    ("$rename", "Rename field"),
    ("$push", "Append value to array"),
    ("$addToSet", "Add unique value to array"),
    ("$pull", "Remove matching values from array"),
    ("$pop", "Remove first/last array element"),
    ("$sum", "Sum accumulator"),
    ("$avg", "Average accumulator"),
    ("$min", "Minimum accumulator"),
    ("$max", "Maximum accumulator"),
    ("$first", "First value accumulator"),
    ("$last", "Last value accumulator"),
];

fn push_method_suggestions(
    out: &mut Vec<MongoSuggestion>,
    methods: &[(&str, &str, &str)],
    partial_lower: &str,
) {
    for (name, insert, desc) in methods {
        if name.to_ascii_lowercase().starts_with(partial_lower) {
            out.push(MongoSuggestion {
                label: (*name).to_string(),
                insert_text: (*insert).to_string(),
                detail: (*desc).to_string(),
                kind: MongoSuggestionKind::Method,
            });
        }
    }
}

fn extract_declared_vars(prefix: &str) -> Vec<String> {
    let mut vars = BTreeSet::new();
    let bytes = prefix.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start = i;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let kw = &prefix[start..i];
            if matches!(kw, "var" | "let" | "const") {
                while i < len && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                let v_start = i;
                while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'$') {
                    i += 1;
                }
                if i > v_start {
                    vars.insert(prefix[v_start..i].to_string());
                }
            }
            continue;
        }
        i += 1;
    }
    vars.into_iter().collect()
}

/// Compute context-aware MongoDB completions at `cursor_char_idx`.
///
/// Returns `(replace_start_char, replace_end_char, suggestions)` or `None`.
pub fn mongo_complete(
    text: &str,
    cursor_char_idx: usize,
    collections: &[String],
    fields: &[(String, String)],
    indexes: &[String],
) -> Option<(usize, usize, Vec<MongoSuggestion>)> {
    let byte_idx = char_to_byte_idx(text, cursor_char_idx);
    let prefix = &text[..byte_idx];

    let (brace_depth, in_string) = scan_context(prefix);
    if in_string {
        return None;
    }

    // Extract partial token immediately preceding the cursor.
    let token_start_byte = prefix
        .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '$'))
        .map_or(0, |idx| idx + 1);
    let partial = &prefix[token_start_byte..];
    let partial_lower = partial.to_ascii_lowercase();
    let replace_start_char = text[..token_start_byte].chars().count();

    let mut suggestions = Vec::new();

    if brace_depth > 0 {
        let indexed_set: BTreeSet<&str> = indexes.iter().map(String::as_str).collect();
        for (name, ty) in fields {
            if name.to_ascii_lowercase().starts_with(&partial_lower) {
                let detail = if indexed_set.contains(name.as_str()) {
                    format!("{ty} (indexed)")
                } else {
                    ty.clone()
                };
                suggestions.push(MongoSuggestion {
                    label: name.clone(),
                    insert_text: name.clone(),
                    detail,
                    kind: MongoSuggestionKind::Field,
                });
            }
        }
        for (op, desc) in MONGO_OPERATORS {
            if op.to_ascii_lowercase().starts_with(&partial_lower) {
                suggestions.push(MongoSuggestion {
                    label: (*op).to_string(),
                    insert_text: (*op).to_string(),
                    detail: (*desc).to_string(),
                    kind: MongoSuggestionKind::Operator,
                });
            }
        }
    } else {
        let before_token = prefix[..token_start_byte].trim_end();
        if before_token.ends_with("db.") {
            for coll in collections {
                if coll.to_ascii_lowercase().starts_with(&partial_lower) {
                    suggestions.push(MongoSuggestion {
                        label: coll.clone(),
                        insert_text: coll.clone(),
                        detail: "Collection".to_string(),
                        kind: MongoSuggestionKind::Collection,
                    });
                }
            }
            push_method_suggestions(&mut suggestions, DB_METHODS, &partial_lower);
        } else if before_token.ends_with("console.") {
            push_method_suggestions(&mut suggestions, CONSOLE_METHODS, &partial_lower);
        } else if before_token.ends_with("JSON.") {
            push_method_suggestions(&mut suggestions, JSON_METHODS, &partial_lower);
        } else if before_token.ends_with("Math.") {
            push_method_suggestions(&mut suggestions, MATH_METHODS, &partial_lower);
        } else if before_token.ends_with("Object.") {
            push_method_suggestions(&mut suggestions, OBJECT_METHODS, &partial_lower);
        } else if before_token.ends_with("Array.") {
            push_method_suggestions(&mut suggestions, ARRAY_STATIC_METHODS, &partial_lower);
        } else if is_collection_method_context(before_token) {
            push_method_suggestions(&mut suggestions, COLLECTION_METHODS, &partial_lower);
        } else if before_token.ends_with(").") {
            push_method_suggestions(&mut suggestions, CURSOR_METHODS, &partial_lower);
        } else if let Some(receiver) = before_token
            .strip_suffix('.')
            .and_then(|s| s.rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '$')).next())
            .filter(|s| !s.is_empty())
        {
            let _ = receiver;
            push_method_suggestions(&mut suggestions, VAR_MEMBER_METHODS, &partial_lower);
        } else {
            for var_name in extract_declared_vars(prefix) {
                if var_name != partial && var_name.to_ascii_lowercase().starts_with(&partial_lower) {
                    suggestions.push(MongoSuggestion {
                        label: var_name.clone(),
                        insert_text: var_name,
                        detail: "Variable".to_string(),
                        kind: MongoSuggestionKind::Keyword,
                    });
                }
            }
            for (label, insert, desc, kind) in TOP_LEVEL_ITEMS {
                if label.to_ascii_lowercase().starts_with(&partial_lower) {
                    suggestions.push(MongoSuggestion {
                        label: (*label).to_string(),
                        insert_text: (*insert).to_string(),
                        detail: (*desc).to_string(),
                        kind: *kind,
                    });
                }
            }
        }
    }

    if suggestions.is_empty() {
        None
    } else {
        Some((replace_start_char, cursor_char_idx, suggestions))
    }
}

fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map_or(s.len(), |(idx, _)| idx)
}

fn scan_context(prefix: &str) -> (usize, bool) {
    let bytes = prefix.as_bytes();
    let mut i = 0;
    let mut depth: usize = 0;
    let mut in_string = false;
    let mut quote = 0u8;

    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == quote {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if b == b'"' || b == b'\'' {
            in_string = true;
            quote = b;
        } else if b == b'{' || b == b'[' {
            depth += 1;
        } else if b == b'}' || b == b']' {
            depth = depth.saturating_sub(1);
        }
        i += 1;
    }
    (depth, in_string)
}

fn is_collection_method_context(before_token: &str) -> bool {
    let Some(stripped) = before_token.strip_suffix('.') else {
        return false;
    };
    if let Some((_, after_db)) = stripped.rsplit_once("db.") {
        if after_db.starts_with("getCollection(") && after_db.ends_with(')') {
            return true;
        }
        if !after_db.is_empty()
            && !after_db.contains('.')
            && !after_db.contains('(')
            && !after_db.chars().any(char::is_whitespace)
        {
            return true;
        }
    }
    false
}

// ============================================================================
// 5. Copy Collection Preview
// ============================================================================

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MongoCopyOptions {
    pub source_collection: String,
    pub target_collection: String,
    pub target_db: Option<String>,
    pub filter: Option<String>,
    pub projection: Option<String>,
    pub drop_target: bool,
    pub copy_indexes: bool,
    pub batch_size: Option<usize>,
}

/// Generate a Mongo shell preview script for copying a collection.
pub fn generate_copy_script(opts: &MongoCopyOptions) -> String {
    let src = format_collection_accessor(&opts.source_collection);
    let mut lines = Vec::new();

    if opts.drop_target {
        if let Some(db) = opts.target_db.as_deref().filter(|s| !s.trim().is_empty()) {
            lines.push(format!(
                "db.getSiblingDB({}).getCollection({}).drop();",
                quote_js_string(db),
                quote_js_string(&opts.target_collection)
            ));
        } else {
            lines.push(format!(
                "{}.drop();",
                format_collection_accessor(&opts.target_collection)
            ));
        }
    }

    let mut stages = Vec::new();
    if let Some(filter) = opts.filter.as_deref().map(str::trim).filter(|s| !s.is_empty() && *s != "{}") {
        stages.push(format!("  {{ $match: {filter} }}"));
    }
    if let Some(proj) = opts
        .projection
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "{}")
    {
        stages.push(format!("  {{ $project: {proj} }}"));
    }
    let out_stage = match opts.target_db.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(db) => format!(
            "  {{ $out: {{ db: {}, coll: {} }} }}",
            quote_js_string(db),
            quote_js_string(&opts.target_collection)
        ),
        None => format!("  {{ $out: {} }}", quote_js_string(&opts.target_collection)),
    };
    stages.push(out_stage);

    lines.push(format!("{src}.aggregate([\n{}\n]);", stages.join(",\n")));

    if opts.copy_indexes {
        let target_expr = match opts.target_db.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(db) => format!(
                "db.getSiblingDB({}).getCollection({})",
                quote_js_string(db),
                quote_js_string(&opts.target_collection)
            ),
            None => format_collection_accessor(&opts.target_collection),
        };
        lines.push(format!(
            "{src}.getIndexes().forEach(function(idx) {{ if (idx.name !== '_id_') {{ {target_expr}.createIndex(idx.key); }} }});"
        ));
    }

    lines.join("\n")
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mongo_value_type_names_and_summaries() {
        let doc = MongoValue::Document(vec![
            ("_id".into(), MongoValue::ObjectId("507f1f77bcf86cd799439011".into())),
            ("name".into(), MongoValue::String("Obecný kontakt".into())),
            ("purpose".into(), MongoValue::Int32(2)),
            ("tags".into(), MongoValue::Array(vec![MongoValue::String("a".into())])),
        ]);
        assert_eq!(doc.type_name(), "Document");
        let summary = doc.inline_summary(120);
        assert!(summary.contains("name : \"Obecný kontakt\""));
        assert!(summary.contains("purpose : 2"));
        assert!(summary.contains("[1 items]"));

        let shell = doc.to_shell_json(0);
        assert!(shell.contains("ObjectId(\"507f1f77bcf86cd799439011\")"));
        assert!(shell.contains("\"purpose\": 2"));
    }

    #[test]
    fn mongo_value_json_roundtrip() {
        let json = serde_json::json!({
            "_id": { "$oid": "507f1f77bcf86cd799439011" },
            "created": { "$date": "2025-01-01T00:00:00Z" },
            "count": 42,
            "active": true
        });
        let val = MongoValue::from_json_value(&json);
        let back = val.to_json_value();
        assert_eq!(back["_id"], "507f1f77bcf86cd799439011");
        assert_eq!(back["created"], "2025-01-01T00:00:00Z");
        assert_eq!(back["count"], 42);
        assert_eq!(back["active"], true);
    }

    #[test]
    fn parses_multi_statement_mongo_script() {
        let script = r#"
            // Switch database
            use analytics;
            show collections;
            /* Query users */
            db.users.find({ _id: ObjectId("507f1f77bcf86cd799439011"), age: { $gte: 18, }, name: /^Al/i })
              .projection({ name: 1, _id: 0 })
              .sort({ age: -1 })
              .skip(10)
              .limit(20)
              .explain("executionStats");
            db.getCollection("audit.logs").countDocuments({ level: 'error' });
        "#;

        let cmds = parse_mongo_script(script).unwrap();
        assert_eq!(cmds.len(), 4);
        assert_eq!(cmds[0], MongoCommand::UseDb("analytics".into()));
        assert_eq!(cmds[1], MongoCommand::ShowCollections);
        match &cmds[2] {
            MongoCommand::Find {
                collection,
                projection,
                sort,
                skip,
                limit,
                explain,
                ..
            } => {
                assert_eq!(collection, "users");
                assert!(projection.is_some());
                assert!(sort.is_some());
                assert_eq!(*skip, Some(10));
                assert_eq!(*limit, Some(20));
                assert_eq!(explain.as_deref(), Some("executionStats"));
            }
            other => panic!("Expected Find, got {other:?}"),
        }
        assert!(matches!(
            &cmds[3],
            MongoCommand::CountDocuments { collection, .. } if collection == "audit.logs"
        ));
    }

    #[test]
    fn detects_arbitrary_js_and_returns_requires_js_runtime() {
        let js = "var x = db.users.countDocuments(); for (let i = 0; i < 5; i++) {}";
        assert_eq!(
            parse_mongo_script(js).unwrap_err(),
            "REQUIRES_JS_RUNTIME"
        );

        let arrow = "db.users.find().toArray().map(u => u.name)";
        assert_eq!(
            parse_mongo_script(arrow).unwrap_err(),
            "REQUIRES_JS_RUNTIME"
        );

        for script in [
            "console.log('a');",
            "console.warn('w', 123);",
            "print('hello');",
            "db.getSiblingDB('other').users.find();",
            "db.users.find().forEach(function(d) { print(d); });",
            "JSON.stringify({ a: 1 });",
        ] {
            assert_eq!(
                parse_mongo_script(script).unwrap_err(),
                "REQUIRES_JS_RUNTIME",
                "expected REQUIRES_JS_RUNTIME for `{script}`"
            );
        }
    }

    #[test]
    fn parses_write_and_aggregate_commands() {
        let script = r#"
            db.orders.insertOne({ total: NumberLong("1000"), created: new Date("2025-05-01") });
            db.orders.updateMany({ status: "pending" }, { $set: { status: "done" } }, { upsert: false });
            db.orders.aggregate([{ $match: { status: "done" } }, { $limit: 5 }]).explain();
        "#;
        let cmds = parse_mongo_script(script).unwrap();
        assert_eq!(cmds.len(), 3);
        assert!(matches!(cmds[0], MongoCommand::InsertOne { .. }));
        assert!(matches!(cmds[1], MongoCommand::UpdateMany { .. }));
        assert!(matches!(
            cmds[2],
            MongoCommand::Aggregate {
                explain: Some(_),
                ..
            }
        ));
    }

    #[test]
    fn vqb_generates_standard_and_fluent_scripts() {
        let mut vqb = MongoVqbState {
            collection: "users".into(),
            root: MongoVqbGroup {
                not: false,
                is_or: false,
                rules: vec![
                    MongoVqbNode::Rule(MongoVqbRule {
                        field: "age".into(),
                        op: MongoVqbOp::GreaterOrEqual,
                        value_type: MongoVqbType::Int32,
                        value: "21".into(),
                    }),
                    MongoVqbNode::Rule(MongoVqbRule {
                        field: "name".into(),
                        op: MongoVqbOp::StartsWith,
                        value_type: MongoVqbType::String,
                        value: "Al".into(),
                    }),
                ],
            },
            projection: "{ name: 1, age: 1 }".into(),
            sort: "{ age: -1 }".into(),
            skip: Some(5),
            limit: Some(25),
            use_fluent_api: false,
        };

        let std_script = vqb.to_mongo_script();
        assert!(std_script.contains("db.users.find({ $and: [{ age: { $gte: 21 } }, { name: /^Al/i }] })"));
        assert!(std_script.contains(".projection({ name: 1, age: 1 })"));
        assert!(std_script.contains(".limit(25)"));

        vqb.use_fluent_api = true;
        let fluent = vqb.to_mongo_script();
        assert!(fluent.contains("db.users.where(\"age\").gte(21).where(\"name\").regex(/^Al/i)"));
    }

    #[test]
    fn vqb_parses_terse_projection_sort_and_roundtrips_script() {
        let vqb = MongoVqbState {
            collection: "orders".into(),
            root: MongoVqbGroup {
                not: false,
                is_or: true,
                rules: vec![
                    MongoVqbNode::Rule(MongoVqbRule {
                        field: "status".into(),
                        op: MongoVqbOp::NotContains,
                        value_type: MongoVqbType::String,
                        value: "cancel".into(),
                    }),
                    MongoVqbNode::Rule(MongoVqbRule {
                        field: "notes".into(),
                        op: MongoVqbOp::IsNotEmpty,
                        value_type: MongoVqbType::String,
                        value: String::new(),
                    }),
                ],
            },
            projection: "status, -_id".into(),
            sort: "createdAt, -total".into(),
            skip: Some(10),
            limit: Some(50),
            use_fluent_api: false,
        };

        let script = vqb.to_mongo_script();
        assert!(script.contains(".projection({ status: 1, _id: 0 })"));
        assert!(script.contains(".sort({ createdAt: 1, total: -1 })"));
        assert!(script.contains("{ status: { $not: /cancel/i } }"));
        assert!(script.contains("{ notes: { $ne: \"\" } }"));

        let parsed = MongoVqbState::from_mongo_script(&script).expect("round-trip parse");
        assert_eq!(parsed.collection, "orders");
        assert!(parsed.root.is_or);
        assert_eq!(parsed.projection, "status, -_id");
        assert_eq!(parsed.sort, "createdAt, -total");
        assert_eq!(parsed.skip, Some(10));
        assert_eq!(parsed.limit, Some(50));
        assert_eq!(parsed.root.rules.len(), 2);
    }

    #[test]
    fn vqb_handles_multi_op_ranges_fluent_reload_and_statement_at_cursor() {
        let range_script = "db.users.find({ age: { $gte: 18, $lte: 65 }, $text: { $search: \"dev\" } })";
        let parsed = MongoVqbState::from_mongo_script(range_script).expect("range parse");
        assert_eq!(parsed.root.rules.len(), 3);

        let fluent_script = "db.users.where(\"age\").gte(21).where(\"active\").equals(true).limit(15)";
        let fluent_parsed = MongoVqbState::from_mongo_script(fluent_script).expect("fluent parse");
        assert!(fluent_parsed.use_fluent_api);
        assert_eq!(fluent_parsed.root.rules.len(), 2);
        assert_eq!(fluent_parsed.limit, Some(15));

        let multi = "db.a.find({});\ndb.b.find({ x: 1 });\ndb.c.find({});";
        let (s, e, stmt) = extract_mongo_statement_at_cursor(multi, 20);
        assert_eq!(stmt, "db.b.find({ x: 1 })");
        assert_eq!(&multi[s..e], "db.b.find({ x: 1 })");
    }

    #[test]
    fn intellisense_completes_collections_methods_cursor_and_fields() {
        let colls = vec!["users".to_string(), "orders".to_string()];
        let fields = vec![
            ("_id".to_string(), "ObjectId".to_string()),
            ("email".to_string(), "String".to_string()),
        ];
        let indexes = vec!["email".to_string()];

        // db. -> collections + db methods
        let (_, _, s1) = mongo_complete("db.us", 5, &colls, &fields, &indexes).unwrap();
        assert!(s1.iter().any(|s| s.label == "users" && s.kind == MongoSuggestionKind::Collection));

        // db.users. -> collection methods
        let (_, _, s2) = mongo_complete("db.users.fi", 11, &colls, &fields, &indexes).unwrap();
        assert!(s2.iter().any(|s| s.label == "find" && s.kind == MongoSuggestionKind::Method));

        // db.users.find({}). -> cursor methods
        let (_, _, s3) = mongo_complete("db.users.find({}).so", 20, &colls, &fields, &indexes).unwrap();
        assert!(s3.iter().any(|s| s.label == "sort"));

        // inside { ... } -> fields + operators
        let (_, _, s4) = mongo_complete("db.users.find({ em", 18, &colls, &fields, &indexes).unwrap();
        assert!(s4.iter().any(|s| s.label == "email" && s.detail.contains("indexed")));

        let (_, _, s5) = mongo_complete("db.users.find({ age: { $g", 25, &colls, &fields, &indexes).unwrap();
        assert!(s5.iter().any(|s| s.label == "$gte" && s.kind == MongoSuggestionKind::Operator));

        // top-level -> console, db, print, keywords
        let (_, _, s6) = mongo_complete("con", 3, &colls, &fields, &indexes).unwrap();
        assert!(s6.iter().any(|s| s.label == "console.log"));

        // console. -> log, info, warn, error, debug
        let (_, _, s7) = mongo_complete("console.", 8, &colls, &fields, &indexes).unwrap();
        assert!(s7.iter().any(|s| s.label == "log"));
        assert!(s7.iter().any(|s| s.label == "warn"));

        // db.getCollection("users"). -> collection methods
        let q8 = "db.getCollection(\"users\").";
        let (_, _, s8) = mongo_complete(q8, q8.len(), &colls, &fields, &indexes).unwrap();
        assert!(s8.iter().any(|s| s.label == "find"));
        assert!(s8.iter().any(|s| s.label == "aggregate"));

        // declared variable -> array/cursor methods
        let q9 = "var c = db.users.find({}).toArray();\nc.";
        let (_, _, s9) = mongo_complete(q9, q9.len(), &colls, &fields, &indexes).unwrap();
        assert!(s9.iter().any(|s| s.label == "forEach"));
        assert!(s9.iter().any(|s| s.label == "length"));
    }

    #[test]
    fn copy_script_preview_includes_drop_pipeline_and_indexes() {
        let opts = MongoCopyOptions {
            source_collection: "users".into(),
            target_collection: "users_archive".into(),
            target_db: None,
            filter: Some("{ active: false }".into()),
            projection: Some("{ _id: 1, email: 1 }".into()),
            drop_target: true,
            copy_indexes: true,
            batch_size: None,
        };
        let script = generate_copy_script(&opts);
        assert!(script.contains("db.users_archive.drop();"));
        assert!(script.contains("$match: { active: false }"));
        assert!(script.contains("$out: \"users_archive\""));
        assert!(script.contains("createIndex(idx.key)"));
    }

    #[test]
    fn parse_mongo_doc_literal_parses_valid_and_rejects_invalid() {
        let doc = parse_mongo_doc_literal(
            r#"{ _id: ObjectId("507f1f77bcf86cd799439011"), age: 42, created: ISODate("2025-01-01T00:00:00Z") }"#,
        )
        .expect("valid mongo shell doc");
        match doc {
            MongoValue::Document(fields) => {
                assert_eq!(fields.len(), 3);
                assert_eq!(
                    fields[0],
                    ("_id".into(), MongoValue::ObjectId("507f1f77bcf86cd799439011".into()))
                );
                assert_eq!(fields[1], ("age".into(), MongoValue::Int32(42)));
                assert_eq!(
                    fields[2],
                    ("created".into(), MongoValue::DateTime("2025-01-01T00:00:00Z".into()))
                );
            }
            _ => panic!("expected document"),
        }

        // Trailing tokens must be rejected.
        assert!(parse_mongo_doc_literal("{ a: 1 } extra").is_err());
        // Non-document literals must be rejected.
        assert!(parse_mongo_doc_literal("[1, 2, 3]").is_err());
        assert!(parse_mongo_doc_literal("\"hello\"").is_err());
    }

    #[test]
    fn check_mongo_doc_type_safety_detects_id_and_type_changes() {
        let orig = parse_mongo_doc_literal(
            r#"{
                _id: ObjectId("507f1f77bcf86cd799439011"),
                age: 30,
                created: ISODate("2025-01-01T00:00:00Z"),
                profile: { score: 100 },
                tags: [1, 2]
            }"#,
        )
        .unwrap();

        // Identical doc -> no warnings.
        assert!(check_mongo_doc_type_safety(&orig, &orig).is_empty());

        // Type changes in nested fields & arrays.
        let edited_types = parse_mongo_doc_literal(
            r#"{
                _id: ObjectId("507f1f77bcf86cd799439011"),
                age: "30",
                created: "2025-01-01",
                profile: { score: 100.5 },
                tags: ["1", 2]
            }"#,
        )
        .unwrap();
        let w = check_mongo_doc_type_safety(&orig, &edited_types);
        assert_eq!(
            w,
            vec![
                MongoTypeWarning {
                    path: "age".into(),
                    old_type: "Int32",
                    new_type: "String",
                    is_id_change: false,
                },
                MongoTypeWarning {
                    path: "created".into(),
                    old_type: "Date",
                    new_type: "String",
                    is_id_change: false,
                },
                MongoTypeWarning {
                    path: "profile.score".into(),
                    old_type: "Int32",
                    new_type: "Double",
                    is_id_change: false,
                },
                MongoTypeWarning {
                    path: "tags[0]".into(),
                    old_type: "Int32",
                    new_type: "String",
                    is_id_change: false,
                },
            ]
        );

        // _id value change -> is_id_change: true.
        let edited_id = parse_mongo_doc_literal(
            r#"{ _id: ObjectId("000000000000000000000000"), age: 30 }"#,
        )
        .unwrap();
        let w_id = check_mongo_doc_type_safety(&orig, &edited_id);
        assert_eq!(w_id.len(), 1);
        assert!(w_id[0].is_id_change);
        assert_eq!(w_id[0].path, "_id");

        // _id removed -> is_id_change: true.
        let removed_id = parse_mongo_doc_literal(r#"{ age: 30 }"#).unwrap();
        let w_rem = check_mongo_doc_type_safety(&orig, &removed_id);
        assert_eq!(w_rem.len(), 1);
        assert!(w_rem[0].is_id_change);
        assert_eq!(w_rem[0].new_type, "missing");
    }

    #[test]
    fn parses_mb_regex_and_vqb_regex_equivalently() {
        let nb_script = r#"
            db.dustbinCollectionPlanStates_20260630.find({
                "collectionPlace.address": mb.regex.contains("a")
            }).sort({ _id: -1 })
        "#;
        let vqb_script = r#"
            db.dustbinCollectionPlanStates_20260630.find({ "collectionPlace.address": /a/i })
              .sort({ _id: -1 })
              .limit(50)
        "#;

        let nb_cmds = parse_mongo_script(nb_script).expect("mb.regex.contains should parse");
        let vqb_cmds = parse_mongo_script(vqb_script).expect("/a/i should parse");
        assert_eq!(nb_cmds.len(), 1);
        assert_eq!(vqb_cmds.len(), 1);

        match (&nb_cmds[0], &vqb_cmds[0]) {
            (
                MongoCommand::Find {
                    collection: c1,
                    filter: f1,
                    sort: s1,
                    ..
                },
                MongoCommand::Find {
                    collection: c2,
                    filter: f2,
                    sort: s2,
                    limit: l2,
                    ..
                },
            ) => {
                assert_eq!(c1, "dustbinCollectionPlanStates_20260630");
                assert_eq!(c2, "dustbinCollectionPlanStates_20260630");
                assert_eq!(f1, f2);
                assert_eq!(s1, s2);
                assert_eq!(*l2, Some(50));
            }
            other => panic!("unexpected commands: {other:?}"),
        }

        let state = MongoVqbState::from_mongo_script(nb_script)
            .expect("from_mongo_script should parse mb.regex.contains");
        assert_eq!(state.collection, "dustbinCollectionPlanStates_20260630");
        assert_eq!(state.sort, "-_id");
        assert_eq!(state.root.rules.len(), 1);
        match &state.root.rules[0] {
            MongoVqbNode::Rule(r) => {
                assert_eq!(r.field, "collectionPlace.address");
                assert_eq!(r.op, MongoVqbOp::Contains);
                assert_eq!(r.value, "a");
            }
            _ => panic!("expected rule"),
        }
    }
}
