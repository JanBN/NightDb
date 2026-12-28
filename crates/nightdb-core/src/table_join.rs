//! Related columns pulled in through foreign keys, the way a table grid joins a lookup.
use crate::driver::{quote_ident, quote_table};
use crate::filter::{FilterParseError, SqlParam, compile_table_where, compile_table_where_with};
use crate::model::{ColumnInfo, DbKind, TableInfo, TableQuery};

/// Alias of the opened table once a join is present.
pub const BASE_ALIAS: &str = "_t";

const MAX_DEPTH: usize = 6;

/// One `LEFT JOIN` needed to read an added column.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TableJoin {
    pub alias: String,
    pub schema: Option<String>,
    pub table: String,
    pub parent_alias: String,
    /// `(column on the parent, column on the referenced table)`.
    pub on: Vec<(String, String)>,
}

/// A column of a referenced table, shown under a unique name such as `customer_id.name`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AddedColumn {
    pub name: String,
    pub alias: String,
    pub column: String,
    pub data_type: String,
    pub nullable: bool,
}

impl AddedColumn {
    pub fn info(&self) -> ColumnInfo {
        ColumnInfo {
            name: self.name.clone(),
            data_type: self.data_type.clone(),
            nullable: true,
            is_primary_key: false,
            default_value: None,
        }
    }
}

/// Foreign key that can be expanded: every column of the constraint, and the table it points at.
#[derive(Debug, Clone)]
pub struct ExpandableFk {
    pub from_columns: Vec<String>,
    pub to_schema: Option<String>,
    pub to_table: String,
    pub to_columns: Vec<String>,
}

impl TableQuery {
    pub fn joined(&self) -> bool {
        !self.joins.is_empty()
    }

    /// Base columns plus the columns added through foreign keys.
    pub fn filter_columns(&self) -> Vec<ColumnInfo> {
        let mut cols = self.columns.clone();
        cols.extend(self.added.iter().map(AddedColumn::info));
        cols
    }

    /// SQL expression of a result column. Joined queries qualify it with a table alias.
    pub fn col_sql(&self, kind: DbKind, name: &str) -> String {
        if let Some(added) = self.added.iter().find(|a| a.name == name) {
            format!(
                "{}.{}",
                quote_ident(kind, &added.alias),
                quote_ident(kind, &added.column)
            )
        } else if self.joined() {
            format!(
                "{}.{}",
                quote_ident(kind, BASE_ALIAS),
                quote_ident(kind, name)
            )
        } else {
            quote_ident(kind, name)
        }
    }

    /// `FROM` clause. Unchanged when nothing is joined, so ordinary table reads stay as they were.
    pub fn from_sql(&self, kind: DbKind) -> String {
        let table = quote_table(kind, self.schema.as_deref(), &self.table);
        if !self.joined() {
            return table;
        }
        let mut sql = format!("{table} AS {}", quote_ident(kind, BASE_ALIAS));
        for join in &self.joins {
            let target = quote_table(kind, join.schema.as_deref(), &join.table);
            let alias = quote_ident(kind, &join.alias);
            let parent = quote_ident(kind, &join.parent_alias);
            let on = join
                .on
                .iter()
                .map(|(from, to)| {
                    format!(
                        "{parent}.{} = {alias}.{}",
                        quote_ident(kind, from),
                        quote_ident(kind, to)
                    )
                })
                .collect::<Vec<_>>()
                .join(" AND ");
            sql.push_str(&format!(" LEFT JOIN {target} AS {alias} ON {on}"));
        }
        sql
    }

    /// `SELECT` list with stable aliases. `convert` may wrap the source expression.
    pub fn select_sql(&self, kind: DbKind, convert: impl Fn(&ColumnInfo, &str) -> String) -> String {
        let mut parts = Vec::new();
        for column in &self.columns {
            let source = self.col_sql(kind, &column.name);
            let expr = convert(column, &source);
            if expr == source {
                parts.push(format!("{source} AS {}", quote_ident(kind, &column.name)));
            } else {
                parts.push(expr);
            }
        }
        for added in &self.added {
            let info = added.info();
            let source = self.col_sql(kind, &added.name);
            let expr = convert(&info, &source);
            if expr == source {
                parts.push(format!("{source} AS {}", quote_ident(kind, &added.name)));
            } else {
                parts.push(expr);
            }
        }
        parts.join(", ")
    }

    pub fn compile_where(
        &self,
        kind: DbKind,
        params: &mut Vec<SqlParam>,
    ) -> Result<String, FilterParseError> {
        if !self.joined() {
            return compile_table_where(
                &self.filters,
                self.search_text.as_deref(),
                &self.columns,
                kind,
                params,
            );
        }
        let columns = self.filter_columns();
        compile_table_where_with(
            &self.filters,
            self.search_text.as_deref(),
            &columns,
            kind,
            params,
            |name| self.col_sql(kind, name),
        )
    }
}

/// Resolve checked related columns into joins. Unknown or unsafe paths are dropped.
pub fn plan_joins(
    base: &TableInfo,
    schema: &[TableInfo],
    added: &[String],
) -> (Vec<TableJoin>, Vec<AddedColumn>) {
    let mut joins = Vec::new();
    let mut columns = Vec::new();
    for name in added {
        let path: Vec<&str> = name.split('.').collect();
        if path.len() < 2 {
            continue;
        }
        if let Some(col) = resolve_path(base, schema, &path, &mut joins) {
            if !columns.iter().any(|c: &AddedColumn| c.name == col.name) {
                columns.push(col);
            }
        }
    }
    (joins, columns)
}

/// Whether `column` of `table` can open the referenced table. `path` is the chain of tables already on the way here, including `table`.
pub fn expandable_fk(
    table: &TableInfo,
    schema: &[TableInfo],
    column: &str,
    path: &[(Option<String>, String)],
) -> Option<(ExpandableFk, TableInfo)> {
    if path.len() >= MAX_DEPTH {
        return None;
    }
    let fk = fk_of(table, column)?;
    let target = find_table(schema, fk.to_schema.as_deref(), &fk.to_table)?.clone();
    if !columns_unique(&target, &fk.to_columns) {
        return None;
    }
    let seen = path
        .iter()
        .filter(|(schema, name)| same_table(schema.as_deref(), name, target.schema.as_deref(), &target.name))
        .count();
    if seen >= 2 {
        return None;
    }
    Some((fk, target))
}

/// Columns of the referenced table, in schema order.
pub fn referenced_columns(
    table: &TableInfo,
    schema: &[TableInfo],
    column: &str,
    path: &[(Option<String>, String)],
) -> Option<Vec<ColumnInfo>> {
    let (_, target) = expandable_fk(table, schema, column, path)?;
    Some(target.columns)
}

fn resolve_path(
    base: &TableInfo,
    schema: &[TableInfo],
    path: &[&str],
    joins: &mut Vec<TableJoin>,
) -> Option<AddedColumn> {
    let mut table = base.clone();
    let mut tables = vec![(base.schema.clone(), base.name.clone())];
    let mut prefix: Vec<String> = Vec::new();
    let mut parent_alias = BASE_ALIAS.to_string();

    for (i, segment) in path.iter().enumerate() {
        let last = i + 1 == path.len();
        if last {
            let column = table.columns.iter().find(|c| c.name == *segment)?;
            let alias = alias_for(&prefix);
            return Some(AddedColumn {
                name: path.join("."),
                alias,
                column: column.name.clone(),
                data_type: column.data_type.clone(),
                nullable: column.nullable,
            });
        }
        let (fk, target) = expandable_fk(&table, schema, segment, &tables)?;
        prefix.push((*segment).to_string());
        let alias = alias_for(&prefix);
        if !joins.iter().any(|j| j.alias == alias) {
            joins.push(TableJoin {
                alias: alias.clone(),
                schema: target.schema.clone(),
                table: target.name.clone(),
                parent_alias: parent_alias.clone(),
                on: fk
                    .from_columns
                    .iter()
                    .cloned()
                    .zip(fk.to_columns.iter().cloned())
                    .collect(),
            });
        }
        parent_alias = alias;
        tables.push((target.schema.clone(), target.name.clone()));
        table = target;
    }
    None
}

fn alias_for(prefix: &[String]) -> String {
    format!("{}_ref", prefix.join("."))
}

fn fk_of(table: &TableInfo, column: &str) -> Option<ExpandableFk> {
    let first = table.foreign_keys.iter().find(|fk| fk.from_column == column)?;
    let mut group: Vec<_> = if first.name.is_empty() {
        vec![first]
    } else {
        table
            .foreign_keys
            .iter()
            .filter(|fk| fk.name == first.name)
            .collect()
    };
    group.sort_by_key(|fk| {
        table
            .columns
            .iter()
            .position(|c| c.name == fk.from_column)
            .unwrap_or(usize::MAX)
    });
    group.dedup_by(|a, b| a.from_column == b.from_column);
    if group.is_empty() {
        return None;
    }
    Some(ExpandableFk {
        from_columns: group.iter().map(|fk| fk.from_column.clone()).collect(),
        to_schema: first.to_schema.clone(),
        to_table: first.to_table.clone(),
        to_columns: group.iter().map(|fk| fk.to_column.clone()).collect(),
    })
}

fn columns_unique(table: &TableInfo, cols: &[String]) -> bool {
    if cols.is_empty() {
        return false;
    }
    let mut pk: Vec<String> = table
        .columns
        .iter()
        .filter(|c| c.is_primary_key)
        .map(|c| c.name.clone())
        .collect();
    pk.sort();
    let mut want = cols.to_vec();
    want.sort();
    if !pk.is_empty() && pk == want {
        return true;
    }
    table.indexes.iter().any(|index| {
        if !index.unique || index.columns.len() != cols.len() {
            return false;
        }
        let mut have = index.columns.clone();
        have.sort();
        have == want
    })
}

fn find_table<'a>(
    schema: &'a [TableInfo],
    want_schema: Option<&str>,
    name: &str,
) -> Option<&'a TableInfo> {
    schema
        .iter()
        .find(|table| {
            table.name == name
                && match (table.schema.as_deref(), want_schema) {
                    (Some(a), Some(b)) if !a.is_empty() && !b.is_empty() => a == b,
                    _ => true,
                }
        })
        .or_else(|| schema.iter().find(|table| table.name == name))
}

fn same_table(a_schema: Option<&str>, a: &str, b_schema: Option<&str>, b: &str) -> bool {
    a == b
        && match (a_schema, b_schema) {
            (Some(x), Some(y)) if !x.is_empty() && !y.is_empty() => x == y,
            _ => true,
        }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ForeignKeyInfo, IndexInfo};

    fn col(name: &str, pk: bool) -> ColumnInfo {
        ColumnInfo {
            name: name.into(),
            data_type: "INTEGER".into(),
            nullable: !pk,
            is_primary_key: pk,
            default_value: None,
        }
    }

    fn schema() -> (TableInfo, Vec<TableInfo>) {
        let customers = TableInfo {
            schema: Some("main".into()),
            name: "customers".into(),
            columns: vec![col("id", true), col("name", false), col("country", false)],
            indexes: vec![IndexInfo {
                name: "pk".into(),
                columns: vec!["id".into()],
                unique: true,
                primary: true,
            }],
            ..Default::default()
        };
        let orders = TableInfo {
            schema: Some("main".into()),
            name: "orders".into(),
            columns: vec![col("id", true), col("customer_id", false)],
            foreign_keys: vec![ForeignKeyInfo {
                name: "fk_customer".into(),
                from_column: "customer_id".into(),
                to_schema: None,
                to_table: "customers".into(),
                to_column: "id".into(),
            }],
            ..Default::default()
        };
        (orders.clone(), vec![orders, customers])
    }

    #[test]
    fn plans_a_lookup_join_and_names_the_added_column() {
        let (orders, schema) = schema();
        let (joins, added) = plan_joins(&orders, &schema, &["customer_id.name".into()]);
        assert_eq!(joins.len(), 1);
        assert_eq!(joins[0].alias, "customer_id_ref");
        assert_eq!(joins[0].table, "customers");
        assert_eq!(joins[0].on, vec![("customer_id".into(), "id".into())]);
        assert_eq!(added[0].name, "customer_id.name");
        assert_eq!(added[0].column, "name");

        let query = TableQuery {
            schema: Some("main".into()),
            table: "orders".into(),
            columns: orders.columns.clone(),
            joins,
            added,
            ..Default::default()
        };
        let sql = query.from_sql(DbKind::Sqlite);
        assert!(sql.contains("LEFT JOIN"));
        assert!(sql.contains("\"customer_id_ref\""));
        assert_eq!(
            query.col_sql(DbKind::Sqlite, "customer_id.name"),
            "\"customer_id_ref\".\"name\""
        );
        let select = query.select_sql(DbKind::Sqlite, |_, source| source.to_string());
        assert!(select.contains("AS \"customer_id.name\""));
    }

    #[test]
    fn ignores_a_path_that_is_not_a_foreign_key() {
        let (orders, schema) = schema();
        let (joins, added) = plan_joins(&orders, &schema, &["id.name".into()]);
        assert!(joins.is_empty());
        assert!(added.is_empty());
    }
}
