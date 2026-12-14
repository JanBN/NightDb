use std::fmt::Write as _;

use crate::changes::sql_literal;
use crate::driver::quote_ident;
use crate::model::{CellValue, ColumnInfo, DbKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Csv,
    Tsv,
    Json,
    SqlInsert,
    Markdown,
}

impl ExportFormat {
    pub const ALL: [ExportFormat; 5] = [
        ExportFormat::Csv,
        ExportFormat::Tsv,
        ExportFormat::Json,
        ExportFormat::SqlInsert,
        ExportFormat::Markdown,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ExportFormat::Csv => "CSV",
            ExportFormat::Tsv => "Tab separated (Excel)",
            ExportFormat::Json => "JSON",
            ExportFormat::SqlInsert => "SQL INSERT",
            ExportFormat::Markdown => "Markdown table",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            ExportFormat::Csv => "csv",
            ExportFormat::Tsv => "tsv",
            ExportFormat::Json => "json",
            ExportFormat::SqlInsert => "sql",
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
                .map(|row| {
                    let mut map = serde_json::Map::new();
                    for (name, cell) in names.iter().zip(cells(row)) {
                        map.insert((*name).to_string(), json_value(cell));
                    }
                    serde_json::Value::Object(map)
                })
                .collect();
            out = serde_json::to_string_pretty(&objects).unwrap_or_else(|_| "[]".to_string());
        }
        ExportFormat::SqlInsert => {
            let cols = names
                .iter()
                .map(|n| quote_ident(kind, n))
                .collect::<Vec<_>>()
                .join(", ");
            let table = quote_ident(kind, table);
            for row in rows {
                let vals = cells(row)
                    .into_iter()
                    .map(|c| sql_literal(kind, c))
                    .collect::<Vec<_>>()
                    .join(", ");
                let _ = writeln!(out, "INSERT INTO {table} ({cols}) VALUES ({vals});");
            }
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
}
