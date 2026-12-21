//! Staged row changes and their SQL, shared by drivers and the SQL preview.
use crate::driver::{quote_ident, quote_table};
use crate::model::{CellValue, DbKind, TableInfo};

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
    /// Delete the rows referencing a row that is about to be deleted. `path` leads from
    /// the edited table to the referencing one; `key` identifies the row in the former.
    Cascade {
        path: Vec<RefStep>,
        key: Vec<(String, CellValue)>,
    },
}

impl RowChange {
    /// Whether matching any other number of rows means the data changed under us.
    pub fn expects_one_row(&self) -> bool {
        matches!(self, Self::Update { .. } | Self::Delete { .. })
    }
}

/// One hop along a foreign key, from the referenced table to the referencing one.
#[derive(Debug, Clone, PartialEq)]
pub struct RefStep {
    pub schema: Option<String>,
    pub table: String,
    /// `(column of this table, column of the referenced table)`.
    pub columns: Vec<(String, String)>,
}

/// Longest list of referencing paths; beyond it the database refuses the delete anyway.
const MAX_PATHS: usize = 200;

/// Every foreign key path leading to `table`, deepest first so it is safe to delete in order.
/// Cycles (including self references) are not followed.
pub fn cascade_paths(
    kind: DbKind,
    tables: &[TableInfo],
    schema: Option<&str>,
    table: &str,
) -> Vec<Vec<RefStep>> {
    fn walk(
        kind: DbKind,
        tables: &[TableInfo],
        parent: (Option<&str>, &str),
        visited: &mut Vec<(Option<String>, String)>,
        path: &mut Vec<RefStep>,
        out: &mut Vec<Vec<RefStep>>,
    ) {
        let same = |a: &str, b: &str| match kind {
            DbKind::Sqlite => a.eq_ignore_ascii_case(b),
            _ => a == b,
        };
        for child in tables.iter().filter(|t| !t.is_view) {
            let id = (child.schema.clone(), child.name.clone());
            if visited.contains(&id) {
                continue;
            }
            let mut keys: Vec<(&str, Vec<(String, String)>)> = Vec::new();
            for fk in &child.foreign_keys {
                let to_schema = fk.to_schema.as_deref().or(child.schema.as_deref());
                if !same(&fk.to_table, parent.1)
                    || matches!((to_schema, parent.0), (Some(a), Some(b)) if !same(a, b))
                {
                    continue;
                }
                let column = (fk.from_column.clone(), fk.to_column.clone());
                match keys.iter_mut().find(|(name, _)| *name == fk.name) {
                    Some((_, columns)) => columns.push(column),
                    None => keys.push((&fk.name, vec![column])),
                }
            }
            for (_, columns) in keys {
                if out.len() >= MAX_PATHS {
                    return;
                }
                path.push(RefStep {
                    schema: child.schema.clone(),
                    table: child.name.clone(),
                    columns,
                });
                visited.push(id.clone());
                let parent = (child.schema.as_deref(), child.name.as_str());
                walk(kind, tables, parent, visited, path, out);
                visited.pop();
                out.push(path.clone());
                path.pop();
            }
        }
    }
    let mut out = Vec::new();
    let mut visited = vec![(schema.map(str::to_string), table.to_string())];
    walk(kind, tables, (schema, table), &mut visited, &mut Vec::new(), &mut out);
    out
}

/// `changes` with the referencing rows of every deleted row removed first.
pub fn with_cascade(changes: &[RowChange], paths: &[Vec<RefStep>]) -> Vec<RowChange> {
    let mut out = Vec::new();
    for change in changes {
        if let RowChange::Delete { key } = change {
            out.extend(paths.iter().map(|path| RowChange::Cascade {
                path: path.clone(),
                key: key.clone(),
            }));
        }
        out.push(change.clone());
    }
    out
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
    let condition = |prefix: &str,
                     key: &[(String, CellValue)],
                     ph: &mut dyn FnMut(&CellValue) -> String| {
        key.iter()
            .map(|(c, v)| {
                let column = format!("{prefix}{}", quote_ident(kind, c));
                if v.is_null() {
                    format!("{column} IS NULL")
                } else {
                    format!("{column} = {}", ph(v))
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
            let cond = condition("", key, placeholder);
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
            let cond = condition("", key, placeholder);
            format!("DELETE FROM {target} WHERE {cond}")
        }
        RowChange::Cascade { path, key } => {
            let mut cond = condition("_r0.", key, placeholder);
            let mut parent = target.clone();
            let mut child_table = target;
            for (i, step) in path.iter().enumerate() {
                child_table = quote_table(kind, step.schema.as_deref(), &step.table);
                // The innermost level is the deleted table itself, which has no alias.
                let child = if i + 1 == path.len() {
                    child_table.clone()
                } else {
                    format!("_r{}", i + 1)
                };
                let join = step
                    .columns
                    .iter()
                    .map(|(c, p)| {
                        format!(
                            "{child}.{} = _r{i}.{}",
                            quote_ident(kind, c),
                            quote_ident(kind, p)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(" AND ");
                cond = format!("EXISTS (SELECT 1 FROM {parent} _r{i} WHERE {join} AND {cond})");
                parent = child_table.clone();
            }
            format!("DELETE FROM {child_table} WHERE {cond}")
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
