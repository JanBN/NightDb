use std::collections::{BTreeSet, HashSet};
use std::fmt::Write as _;

use crate::changes::sql_literal;
use crate::driver::{quote_ident, quote_table};
use crate::model::{CellValue, ColumnInfo, DbKind};
use crate::mongo::MongoValue;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Csv,
    Tsv,
    Json,
    JsonLines,
    Yaml,
    SqlInsert,
    SqlUpdate,
    Markdown,
}

impl ExportFormat {
    pub const ALL: [ExportFormat; 8] = [
        ExportFormat::Csv,
        ExportFormat::Tsv,
        ExportFormat::Json,
        ExportFormat::JsonLines,
        ExportFormat::Yaml,
        ExportFormat::SqlInsert,
        ExportFormat::SqlUpdate,
        ExportFormat::Markdown,
    ];

    pub const ALL_MONGO: [ExportFormat; 6] = [
        ExportFormat::Csv,
        ExportFormat::Tsv,
        ExportFormat::Json,
        ExportFormat::JsonLines,
        ExportFormat::Yaml,
        ExportFormat::Markdown,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ExportFormat::Csv => "CSV",
            ExportFormat::Tsv => "Tab separated (Excel)",
            ExportFormat::Json => "JSON",
            ExportFormat::JsonLines => "JSON Lines",
            ExportFormat::Yaml => "YAML",
            ExportFormat::SqlInsert => "SQL INSERT",
            ExportFormat::SqlUpdate => "SQL UPDATE",
            ExportFormat::Markdown => "Markdown table",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            ExportFormat::Csv => "csv",
            ExportFormat::Tsv => "tsv",
            ExportFormat::Json => "json",
            ExportFormat::JsonLines => "jsonl",
            ExportFormat::Yaml => "yaml",
            ExportFormat::SqlInsert => "sql",
            ExportFormat::SqlUpdate => "sql",
            ExportFormat::Markdown => "md",
        }
    }
}

/// Render the given rows, restricted to `col_indices` (in that order).
pub fn export<'a>(
    format: ExportFormat,
    kind: DbKind,
    table: &str,
    columns: &[ColumnInfo],
    col_indices: &[usize],
    rows: impl IntoIterator<Item = &'a [CellValue]>,
) -> String {
    let null = CellValue::Null;
    let names: Vec<&str> = col_indices
        .iter()
        .filter_map(|&i| columns.get(i).map(|c| c.name.as_str()))
        .collect();
    let mut out = String::new();
    let cells = |row: &'a [CellValue]| {
        col_indices
            .iter()
            .map(|&i| row.get(i).unwrap_or(&null))
            .collect::<Vec<_>>()
    };
    match format {
        ExportFormat::Csv => {
            let header: Vec<String> = names.iter().map(|n| escape_csv(n)).collect();
            out.push_str(&header.join(","));
            out.push('\n');
            for row in rows {
                let line: Vec<String> = cells(row)
                    .into_iter()
                    .map(|c| match c {
                        CellValue::Null => String::new(),
                        other => escape_csv(&other.as_display_string()),
                    })
                    .collect();
                out.push_str(&line.join(","));
                out.push('\n');
            }
        }
        ExportFormat::Tsv => {
            out.push_str(&names.join("\t"));
            out.push('\n');
            for row in rows {
                let line: Vec<String> = cells(row)
                    .into_iter()
                    .map(|c| match c {
                        CellValue::Null => String::new(),
                        other => other.as_display_string().replace(['\t', '\n', '\r'], " "),
                    })
                    .collect();
                out.push_str(&line.join("\t"));
                out.push('\n');
            }
        }
        ExportFormat::Json => {
            let objects: Vec<serde_json::Value> = rows
                .into_iter()
                .map(|row| row_json_object(&names, &cells(row)))
                .collect();
            out = serde_json::to_string_pretty(&objects).unwrap_or_else(|_| "[]".to_string());
        }
        ExportFormat::JsonLines => {
            for row in rows {
                let obj = row_json_object(&names, &cells(row));
                let line = serde_json::to_string(&obj).unwrap_or_else(|_| "{}".to_string());
                out.push_str(&line);
                out.push('\n');
            }
        }
        ExportFormat::Yaml => {
            for row in rows {
                let row_cells = cells(row);
                if names.is_empty() {
                    out.push_str("- {}\n");
                    continue;
                }
                for (idx, (name, cell)) in names.iter().zip(row_cells).enumerate() {
                    let prefix = if idx == 0 { "- " } else { "  " };
                    let _ = writeln!(out, "{prefix}{}: {}", yaml_key(name), yaml_scalar(cell));
                }
            }
        }
        ExportFormat::SqlInsert => {
            let cols = names
                .iter()
                .map(|n| quote_ident(kind, n))
                .collect::<Vec<_>>()
                .join(", ");
            let table = quote_table(kind, None, table);
            for row in rows {
                let vals = cells(row)
                    .into_iter()
                    .map(|c| sql_literal(kind, c))
                    .collect::<Vec<_>>()
                    .join(", ");
                let _ = writeln!(out, "INSERT INTO {table} ({cols}) VALUES ({vals});");
            }
        }
        ExportFormat::SqlUpdate => {
            let pk_cols: Vec<usize> = col_indices
                .iter()
                .copied()
                .filter(|&i| columns.get(i).is_some_and(|c| c.is_primary_key))
                .collect();
            return export_updates(kind, table, columns, col_indices, &pk_cols, rows);
        }
        ExportFormat::Markdown => {
            let md = |s: &str| s.replace('|', "\\|").replace(['\n', '\r'], " ");
            let _ = writeln!(
                out,
                "| {} |",
                names.iter().map(|n| md(n)).collect::<Vec<_>>().join(" | ")
            );
            let _ = writeln!(out, "|{}", " --- |".repeat(names.len()));
            for row in rows {
                let line = cells(row)
                    .into_iter()
                    .map(|c| md(&c.as_display_string()))
                    .collect::<Vec<_>>()
                    .join(" | ");
                let _ = writeln!(out, "| {line} |");
            }
        }
    }
    out
}

/// Render `UPDATE <table> SET ... WHERE ...;` statements for the given rows.
///
/// `key_cols` specifies the column indices (into `columns`) to use in the `WHERE` clause.
/// When `key_cols` is empty, falls back to column 0 (if present in `col_indices`) or the first
/// exported column, and if that cell is `NULL`, falls back to all non-null columns in the row.
pub fn export_updates<'a>(
    kind: DbKind,
    table: &str,
    columns: &[ColumnInfo],
    col_indices: &[usize],
    key_cols: &[usize],
    rows: impl IntoIterator<Item = &'a [CellValue]>,
) -> String {
    let valid_cols: Vec<usize> = col_indices
        .iter()
        .copied()
        .filter(|&i| columns.get(i).is_some())
        .collect();
    if valid_cols.is_empty() {
        return String::new();
    }

    let null = CellValue::Null;
    let target = quote_table(kind, None, table);
    let mut out = String::new();

    for row in rows {
        let row_keys: Vec<usize> = if !key_cols.is_empty() {
            key_cols
                .iter()
                .copied()
                .filter(|&i| columns.get(i).is_some())
                .collect()
        } else {
            let preferred = if valid_cols.contains(&0) {
                Some(0)
            } else {
                valid_cols.first().copied()
            };
            match preferred {
                Some(k) if !row.get(k).unwrap_or(&null).is_null() => vec![k],
                _ => {
                    let non_null: Vec<usize> = valid_cols
                        .iter()
                        .copied()
                        .filter(|&i| !row.get(i).unwrap_or(&null).is_null())
                        .collect();
                    if !non_null.is_empty() {
                        non_null
                    } else {
                        preferred.into_iter().collect()
                    }
                }
            }
        };

        if row_keys.is_empty() {
            continue;
        }

        let set_cols: Vec<usize> = {
            let non_key: Vec<usize> = valid_cols
                .iter()
                .copied()
                .filter(|i| !row_keys.contains(i))
                .collect();
            if non_key.is_empty() {
                valid_cols.clone()
            } else {
                non_key
            }
        };

        let assignments = set_cols
            .iter()
            .map(|&i| {
                let name = quote_ident(kind, &columns[i].name);
                let val = sql_literal(kind, row.get(i).unwrap_or(&null));
                format!("{name} = {val}")
            })
            .collect::<Vec<_>>()
            .join(", ");

        let condition = row_keys
            .iter()
            .map(|&i| {
                let name = quote_ident(kind, &columns[i].name);
                let val = row.get(i).unwrap_or(&null);
                if val.is_null() {
                    format!("{name} IS NULL")
                } else {
                    format!("{name} = {}", sql_literal(kind, val))
                }
            })
            .collect::<Vec<_>>()
            .join(" AND ");

        let _ = writeln!(out, "UPDATE {target} SET {assignments} WHERE {condition};");
    }

    out
}

/// Export MongoDB documents directly from [`MongoValue`] so nested objects/arrays
/// keep their full structure in JSON/JSONL/YAML and aren't truncated in CSV/TSV/Markdown.
///
/// When `visible_columns` is `Some`, only those top-level keys are exported.
pub fn export_mongo<'a>(
    format: ExportFormat,
    collection: &str,
    docs: impl IntoIterator<Item = &'a MongoValue>,
    visible_columns: Option<&[String]>,
) -> String {
    let docs: Vec<&'a MongoValue> = docs.into_iter().collect();
    let visible_set: Option<HashSet<&str>> =
        visible_columns.map(|cols| cols.iter().map(String::as_str).collect());

    let doc_to_json = |doc: &MongoValue| -> serde_json::Value {
        match (doc, visible_set.as_ref()) {
            (MongoValue::Document(fields), Some(keep)) => {
                let mut map = serde_json::Map::new();
                for (k, v) in fields {
                    if keep.contains(k.as_str()) {
                        map.insert(k.clone(), v.to_json_value());
                    }
                }
                serde_json::Value::Object(map)
            }
            _ => doc.to_json_value(),
        }
    };

    match format {
        ExportFormat::Json => {
            let values: Vec<serde_json::Value> = docs.iter().map(|d| doc_to_json(d)).collect();
            serde_json::to_string_pretty(&values).unwrap_or_else(|_| "[]".to_string())
        }
        ExportFormat::JsonLines => {
            let mut out = String::new();
            for doc in &docs {
                let val = doc_to_json(doc);
                let line = serde_json::to_string(&val).unwrap_or_else(|_| "{}".to_string());
                out.push_str(&line);
                out.push('\n');
            }
            out
        }
        ExportFormat::Yaml => {
            let mut out = String::new();
            for doc in &docs {
                let val = doc_to_json(doc);
                write_yaml_top_item(&mut out, &val);
            }
            out
        }
        ExportFormat::Csv
        | ExportFormat::Tsv
        | ExportFormat::Markdown
        | ExportFormat::SqlInsert
        | ExportFormat::SqlUpdate => {
            let col_names: Vec<String> = if let Some(cols) = visible_columns {
                cols.to_vec()
            } else {
                let mut set = BTreeSet::new();
                for doc in &docs {
                    if let MongoValue::Document(fields) = doc {
                        for (k, _) in fields {
                            set.insert(k.clone());
                        }
                    }
                }
                let mut ordered = Vec::with_capacity(set.len());
                if set.remove("_id") {
                    ordered.push("_id".to_string());
                }
                ordered.extend(set);
                ordered
            };

            let columns: Vec<ColumnInfo> = col_names
                .iter()
                .map(|name| {
                    let mut col = ColumnInfo::named(name, "Mixed");
                    col.is_primary_key = name == "_id";
                    col
                })
                .collect();
            let col_indices: Vec<usize> = (0..columns.len()).collect();
            let rows: Vec<Vec<CellValue>> = docs
                .iter()
                .map(|doc| match doc {
                    MongoValue::Document(fields) => col_names
                        .iter()
                        .map(|name| {
                            fields
                                .iter()
                                .find(|(k, _)| k == name)
                                .map(|(_, v)| mongo_value_to_export_cell(v))
                                .unwrap_or(CellValue::Null)
                        })
                        .collect(),
                    other => vec![mongo_value_to_export_cell(other)],
                })
                .collect();

            let table = if collection.is_empty() {
                "collection"
            } else {
                collection
            };
            export(
                format,
                DbKind::Mongo,
                table,
                &columns,
                &col_indices,
                rows.iter().map(Vec::as_slice),
            )
        }
    }
}

fn mongo_value_to_export_cell(v: &MongoValue) -> CellValue {
    match v {
        MongoValue::Null | MongoValue::Undefined => CellValue::Null,
        MongoValue::Boolean(b) => CellValue::Bool(*b),
        MongoValue::Int32(i) => CellValue::Int(*i as i64),
        MongoValue::Int64(i) => CellValue::Int(*i),
        MongoValue::Double(f) => CellValue::Float(*f),
        MongoValue::Decimal128(s)
        | MongoValue::String(s)
        | MongoValue::ObjectId(s)
        | MongoValue::DateTime(s) => CellValue::Text(s.clone()),
        MongoValue::Binary { subtype, base64 } => {
            CellValue::Text(format!("Binary(0x{subtype:02x}, {base64})"))
        }
        MongoValue::Regex { pattern, options } => CellValue::Text(format!("/{pattern}/{options}")),
        MongoValue::Array(_) | MongoValue::Document(_) => CellValue::Text(
            serde_json::to_string(&v.to_json_value()).unwrap_or_else(|_| v.inline_summary(200)),
        ),
    }
}

fn write_yaml_top_item(out: &mut String, val: &serde_json::Value) {
    match val {
        serde_json::Value::Object(map) => {
            if map.is_empty() {
                out.push_str("- {}\n");
                return;
            }
            for (idx, (k, v)) in map.iter().enumerate() {
                let prefix = if idx == 0 { "- " } else { "  " };
                let _ = write!(out, "{prefix}{}:", yaml_key(k));
                write_yaml_field_value(out, v, 4);
            }
        }
        _ => {
            out.push_str("- ");
            write_yaml_inline_or_block(out, val, 2);
        }
    }
}

fn write_yaml_field_value(out: &mut String, val: &serde_json::Value, indent: usize) {
    match val {
        serde_json::Value::Object(map) if !map.is_empty() => {
            out.push('\n');
            let pad = " ".repeat(indent);
            for (k, v) in map {
                let _ = write!(out, "{pad}{}:", yaml_key(k));
                write_yaml_field_value(out, v, indent + 2);
            }
        }
        serde_json::Value::Array(items) if !items.is_empty() => {
            out.push('\n');
            let pad = " ".repeat(indent);
            for item in items {
                let _ = write!(out, "{pad}- ");
                write_yaml_inline_or_block(out, item, indent + 2);
            }
        }
        _ => {
            out.push(' ');
            write_yaml_inline_or_block(out, val, indent);
        }
    }
}

fn write_yaml_inline_or_block(out: &mut String, val: &serde_json::Value, indent: usize) {
    match val {
        serde_json::Value::Null => out.push_str("null\n"),
        serde_json::Value::Bool(b) => out.push_str(if *b { "true\n" } else { "false\n" }),
        serde_json::Value::Number(n) => {
            let _ = writeln!(out, "{n}");
        }
        serde_json::Value::String(s) => {
            if is_plain_yaml_safe(s) {
                let _ = writeln!(out, "{s}");
            } else {
                let quoted = serde_json::to_string(s).unwrap_or_else(|_| format!("\"{s}\""));
                let _ = writeln!(out, "{quoted}");
            }
        }
        serde_json::Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]\n");
            } else {
                out.push('\n');
                let pad = " ".repeat(indent);
                for item in items {
                    let _ = write!(out, "{pad}- ");
                    write_yaml_inline_or_block(out, item, indent + 2);
                }
            }
        }
        serde_json::Value::Object(map) => {
            if map.is_empty() {
                out.push_str("{}\n");
            } else {
                let pad = " ".repeat(indent);
                for (idx, (k, v)) in map.iter().enumerate() {
                    if idx > 0 {
                        out.push_str(&pad);
                    }
                    let _ = write!(out, "{}:", yaml_key(k));
                    write_yaml_field_value(out, v, indent + 2);
                }
            }
        }
    }
}

fn row_json_object(names: &[&str], cells: &[&CellValue]) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    for (name, cell) in names.iter().zip(cells.iter()) {
        map.insert((*name).to_string(), json_value(cell));
    }
    serde_json::Value::Object(map)
}

fn yaml_key(name: &str) -> String {
    if is_plain_yaml_safe(name) {
        name.to_string()
    } else {
        serde_json::to_string(name).unwrap_or_else(|_| format!("\"{name}\""))
    }
}

fn yaml_scalar(cell: &CellValue) -> String {
    match cell {
        CellValue::Null => "null".to_string(),
        CellValue::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        CellValue::Int(i) => i.to_string(),
        CellValue::Float(f) => {
            if f.is_nan() {
                ".nan".to_string()
            } else if f.is_infinite() {
                if *f > 0.0 { ".inf" } else { "-.inf" }.to_string()
            } else {
                f.to_string()
            }
        }
        CellValue::Text(s) => {
            if is_plain_yaml_safe(s) {
                s.clone()
            } else {
                serde_json::to_string(s).unwrap_or_else(|_| format!("\"{s}\""))
            }
        }
        CellValue::Bytes(b) => format!("\"<{} bytes>\"", b.len()),
    }
}

fn is_plain_yaml_safe(s: &str) -> bool {
    if s.is_empty() || s.trim() != s {
        return false;
    }
    let first = s.chars().next().unwrap_or_default();
    if matches!(
        first,
        '-' | '?'
            | ':'
            | ','
            | '['
            | ']'
            | '{'
            | '}'
            | '#'
            | '&'
            | '*'
            | '!'
            | '|'
            | '>'
            | '\''
            | '"'
            | '%'
            | '@'
            | '`'
    ) {
        return false;
    }
    if s.contains(": ") || s.contains(" #") || s.chars().any(|c| c.is_control()) {
        return false;
    }
    let lower = s.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "null" | "~" | "true" | "false" | "yes" | "no" | "on" | "off" | ".nan" | ".inf" | "-.inf"
    ) {
        return false;
    }
    if s.parse::<i64>().is_ok() || s.parse::<f64>().is_ok() {
        return false;
    }
    true
}

fn json_value(cell: &CellValue) -> serde_json::Value {
    match cell {
        CellValue::Null => serde_json::Value::Null,
        CellValue::Bool(b) => serde_json::Value::Bool(*b),
        CellValue::Int(i) => serde_json::Value::Number((*i).into()),
        CellValue::Float(f) => serde_json::Number::from_f64(*f)
            .map(serde_json::Value::Number)
            .unwrap_or(serde_json::Value::Null),
        CellValue::Text(s) => serde_json::Value::String(s.clone()),
        CellValue::Bytes(b) => serde_json::Value::String(format!("<{} bytes>", b.len())),
    }
}

fn escape_csv(val: &str) -> String {
    if val.contains(',') || val.contains('"') || val.contains('\n') || val.contains('\r') {
        format!("\"{}\"", val.replace('"', "\"\""))
    } else {
        val.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_server_inserts_use_its_dialect() {
        let columns = [ColumnInfo::named("a b", "nvarchar(10)"), ColumnInfo::named("f", "bit")];
        let row = vec![CellValue::Text("x".into()), CellValue::Bool(false)];
        let sql = export(
            ExportFormat::SqlInsert,
            DbKind::Mssql,
            "t",
            &columns,
            &[0, 1],
            [row.as_slice()],
        );
        assert_eq!(sql, "INSERT INTO [t] ([a b], [f]) VALUES (N'x', 0);\n");
    }

    #[test]
    fn export_format_metadata_includes_new_formats() {
        assert_eq!(ExportFormat::ALL.len(), 8);
        assert_eq!(ExportFormat::SqlUpdate.label(), "SQL UPDATE");
        assert_eq!(ExportFormat::SqlUpdate.extension(), "sql");
        assert_eq!(ExportFormat::JsonLines.label(), "JSON Lines");
        assert_eq!(ExportFormat::JsonLines.extension(), "jsonl");
        assert_eq!(ExportFormat::Yaml.label(), "YAML");
        assert_eq!(ExportFormat::Yaml.extension(), "yaml");
    }

    #[test]
    fn sql_update_uses_primary_key_and_dialects() {
        let mut id_col = ColumnInfo::named("id", "INTEGER");
        id_col.is_primary_key = true;
        let columns = [
            id_col,
            ColumnInfo::named("name", "TEXT"),
            ColumnInfo::named("active", "BOOLEAN"),
        ];
        let row1 = vec![
            CellValue::Int(1),
            CellValue::Text("O'Brien".into()),
            CellValue::Bool(true),
        ];
        let row2 = vec![
            CellValue::Int(2),
            CellValue::Null,
            CellValue::Bool(false),
        ];

        let sql = export(
            ExportFormat::SqlUpdate,
            DbKind::Sqlite,
            "users",
            &columns,
            &[0, 1, 2],
            [row1.as_slice(), row2.as_slice()],
        );
        assert_eq!(
            sql,
            "UPDATE \"users\" SET \"name\" = 'O''Brien', \"active\" = 1 WHERE \"id\" = 1;\n\
             UPDATE \"users\" SET \"name\" = NULL, \"active\" = 0 WHERE \"id\" = 2;\n"
        );
    }

    #[test]
    fn export_updates_falls_back_when_key_cols_empty() {
        let columns = [
            ColumnInfo::named("id", "INT"),
            ColumnInfo::named("name", "TEXT"),
            ColumnInfo::named("note", "TEXT"),
        ];
        // Column 0 is present and non-null -> uses column 0.
        let row1 = vec![
            CellValue::Int(10),
            CellValue::Text("Alice".into()),
            CellValue::Null,
        ];
        // Column 0 is NULL -> falls back to all non-null columns (`name`).
        let row2 = vec![
            CellValue::Null,
            CellValue::Text("Bob".into()),
            CellValue::Null,
        ];

        let sql = export_updates(
            DbKind::Mysql,
            "people",
            &columns,
            &[0, 1, 2],
            &[],
            [row1.as_slice(), row2.as_slice()],
        );
        assert_eq!(
            sql,
            "UPDATE `people` SET `name` = 'Alice', `note` = NULL WHERE `id` = 10;\n\
             UPDATE `people` SET `id` = NULL, `note` = NULL WHERE `name` = 'Bob';\n"
        );

        // Explicit composite key_cols
        let composite = export_updates(
            DbKind::Postgres,
            "people",
            &columns,
            &[0, 1, 2],
            &[0, 1],
            [row1.as_slice()],
        );
        assert_eq!(
            composite,
            "UPDATE \"people\" SET \"note\" = NULL WHERE \"id\" = 10 AND \"name\" = 'Alice';\n"
        );
    }

    #[test]
    fn json_lines_outputs_one_compact_object_per_line() {
        let columns = [
            ColumnInfo::named("id", "INT"),
            ColumnInfo::named("name", "TEXT"),
            ColumnInfo::named("ok", "BOOL"),
        ];
        let row1 = vec![CellValue::Int(1), CellValue::Text("Alice".into()), CellValue::Bool(true)];
        let row2 = vec![CellValue::Int(2), CellValue::Null, CellValue::Bool(false)];

        let out = export(
            ExportFormat::JsonLines,
            DbKind::Sqlite,
            "users",
            &columns,
            &[0, 1, 2],
            [row1.as_slice(), row2.as_slice()],
        );
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 2);
        let v1: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
        let v2: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(v1, serde_json::json!({"id": 1, "name": "Alice", "ok": true}));
        assert_eq!(v2, serde_json::json!({"id": 2, "name": null, "ok": false}));
    }

    #[test]
    fn yaml_outputs_list_of_row_objects_with_safe_quoting() {
        let columns = [
            ColumnInfo::named("id", "INT"),
            ColumnInfo::named("name", "TEXT"),
            ColumnInfo::named("tag", "TEXT"),
            ColumnInfo::named("empty", "TEXT"),
            ColumnInfo::named("flag", "BOOL"),
        ];
        let row1 = vec![
            CellValue::Int(1),
            CellValue::Text("Alice".into()),
            CellValue::Text("true".into()),
            CellValue::Null,
            CellValue::Bool(false),
        ];
        let row2 = vec![
            CellValue::Int(2),
            CellValue::Text("a: b".into()),
            CellValue::Text("123".into()),
            CellValue::Text("".into()),
            CellValue::Bool(true),
        ];

        let out = export(
            ExportFormat::Yaml,
            DbKind::Sqlite,
            "users",
            &columns,
            &[0, 1, 2, 3, 4],
            [row1.as_slice(), row2.as_slice()],
        );
        assert_eq!(
            out,
            "- id: 1\n  name: Alice\n  tag: \"true\"\n  empty: null\n  flag: false\n\
             - id: 2\n  name: \"a: b\"\n  tag: \"123\"\n  empty: \"\"\n  flag: true\n"
        );
    }

    #[test]
    fn export_mongo_preserves_nested_structures_and_filters_columns() {
        let doc = MongoValue::Document(vec![
            ("_id".into(), MongoValue::ObjectId("abc123".into())),
            ("name".into(), MongoValue::String("Bin 1".into())),
            ("secret".into(), MongoValue::String("hidden".into())),
            (
                "meta".into(),
                MongoValue::Document(vec![
                    ("zone".into(), MongoValue::String("A".into())),
                    ("tags".into(), MongoValue::Array(vec![MongoValue::Int32(1), MongoValue::Int32(2)])),
                ]),
            ),
        ]);
        let visible = vec!["_id".to_string(), "name".to_string(), "meta".to_string()];

        let json = export_mongo(ExportFormat::Json, "bins", [&doc], Some(&visible));
        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(
            parsed,
            serde_json::json!([{
                "_id": "abc123",
                "name": "Bin 1",
                "meta": { "zone": "A", "tags": [1, 2] }
            }])
        );

        let yaml = export_mongo(ExportFormat::Yaml, "bins", [&doc], Some(&visible));
        assert!(yaml.contains("  meta:\n"));
        assert!(yaml.contains("    zone: A\n"));
        assert!(yaml.contains("    tags:\n      - 1\n      - 2\n"));
        assert!(!yaml.contains("secret"));

        let csv = export_mongo(ExportFormat::Csv, "bins", [&doc], Some(&visible));
        assert!(csv.starts_with("_id,name,meta\n"));
        assert!(csv.contains("abc123,Bin 1,"));
        assert!(!csv.contains("secret"));
    }
}
