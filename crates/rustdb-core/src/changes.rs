//! Staged row changes and their SQL, shared by drivers and the SQL preview.
use crate::driver::{quote_ident, quote_table};
use crate::model::{CellValue, DbKind};

#[derive(Debug, Clone, PartialEq)]
pub enum RowChange {
    Update {
        key: Vec<(String, CellValue)>,
        set: Vec<(String, CellValue)>,
    },
    Insert {
        values: Vec<(String, CellValue)>,
    },
    Delete {
        key: Vec<(String, CellValue)>,
    },
}

/// Build the statement for one change. `placeholder(value, n)` renders the n-th value (1-based).
pub fn change_sql(
    kind: DbKind,
    schema: Option<&str>,
    table: &str,
    change: &RowChange,
    placeholder: &mut dyn FnMut(&CellValue) -> String,
) -> String {
    let target = quote_table(kind, schema, table);
    let condition = |key: &[(String, CellValue)], ph: &mut dyn FnMut(&CellValue) -> String| {
        key.iter()
            .map(|(c, v)| {
                if v.is_null() {
                    format!("{} IS NULL", quote_ident(kind, c))
                } else {
                    format!("{} = {}", quote_ident(kind, c), ph(v))
                }
            })
            .collect::<Vec<_>>()
            .join(" AND ")
    };
    match change {
        RowChange::Update { key, set } => {
            let assignments = set
                .iter()
                .map(|(c, v)| format!("{} = {}", quote_ident(kind, c), placeholder(v)))
                .collect::<Vec<_>>()
                .join(", ");
            let cond = condition(key, placeholder);
            format!("UPDATE {target} SET {assignments} WHERE {cond}")
        }
        RowChange::Insert { values } => {
            if values.is_empty() {
                return match kind {
                    DbKind::Mysql => format!("INSERT INTO {target} () VALUES ()"),
                    _ => format!("INSERT INTO {target} DEFAULT VALUES"),
                };
            }
            let cols = values
                .iter()
                .map(|(c, _)| quote_ident(kind, c))
                .collect::<Vec<_>>()
                .join(", ");
            let vals = values
                .iter()
                .map(|(_, v)| placeholder(v))
                .collect::<Vec<_>>()
                .join(", ");
            format!("INSERT INTO {target} ({cols}) VALUES ({vals})")
        }
        RowChange::Delete { key } => {
            let cond = condition(key, placeholder);
            format!("DELETE FROM {target} WHERE {cond}")
        }
    }
}

/// Literal SQL value, for previews and clipboard only (execution always binds parameters).
pub fn sql_literal(kind: DbKind, value: &CellValue) -> String {
    match value {
        CellValue::Null => "NULL".to_string(),
        CellValue::Bool(b) => match kind {
            DbKind::Sqlite | DbKind::Mssql => if *b { "1" } else { "0" }.to_string(),
            _ => if *b { "TRUE" } else { "FALSE" }.to_string(),
        },
        CellValue::Int(i) => i.to_string(),
        CellValue::Float(f) => f.to_string(),
        CellValue::Text(s) => {
            let mut s = s.replace('\'', "''");
            if kind == DbKind::Mysql {
                s = s.replace('\\', "\\\\");
            }
            // Without `N` SQL Server would squeeze the text into the database code page.
            let prefix = if kind == DbKind::Mssql { "N" } else { "" };
            format!("{prefix}'{s}'")
        }
        CellValue::Bytes(b) => {
            let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
            match kind {
                DbKind::Postgres => format!("'\\x{hex}'"),
                DbKind::Mssql => format!("0x{hex}"),
                _ => format!("X'{hex}'"),
            }
        }
    }
}

/// Readable script of all changes, as shown before committing.
pub fn preview_sql(
    kind: DbKind,
    schema: Option<&str>,
    table: &str,
    changes: &[RowChange],
) -> String {
    let mut out = String::new();
    for change in changes {
        let mut lit = |v: &CellValue| sql_literal(kind, v);
        out.push_str(&change_sql(kind, schema, table, change, &mut lit));
        out.push_str(";\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_server_preview_uses_brackets_and_unicode_literals() {
        let sql = preview_sql(
            DbKind::Mssql,
            Some("dbo"),
            "t",
            &[
                RowChange::Update {
                    key: vec![("id".into(), CellValue::Int(1))],
                    set: vec![
                        ("name".into(), CellValue::Text("Ľubo's".into())),
                        ("on".into(), CellValue::Bool(true)),
                        ("raw".into(), CellValue::Bytes(vec![0, 255])),
                    ],
                },
                RowChange::Insert { values: vec![] },
            ],
        );
        assert_eq!(
            sql,
            "UPDATE [dbo].[t] SET [name] = N'Ľubo''s', [on] = 1, [raw] = 0x00ff WHERE [id] = 1;\n\
             INSERT INTO [dbo].[t] DEFAULT VALUES;\n"
        );
    }

    #[test]
    fn preview_escapes_quotes_and_handles_null_keys() {
        let sql = preview_sql(
            DbKind::Sqlite,
            Some("main"),
            "t",
            &[RowChange::Update {
                key: vec![("id".into(), CellValue::Int(1)), ("x".into(), CellValue::Null)],
                set: vec![("na\"me".into(), CellValue::Text("O'Brien".into()))],
            }],
        );
        assert_eq!(
            sql,
            "UPDATE \"main\".\"t\" SET \"na\"\"me\" = 'O''Brien' WHERE \"id\" = 1 AND \"x\" IS NULL;\n"
        );
    }
}
