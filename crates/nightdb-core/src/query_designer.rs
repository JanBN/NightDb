//! Query Designer model, component analyzer, and SQL generator.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::driver::{quote_ident, quote_table};
use crate::filter::{normalize_mssql_temporal, parse_filter, typed, FilterExpr, FilterParseError};
use crate::model::{DbKind, TableInfo, TypeClass};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum DesignerJoinType {
    #[default]
    InnerJoin,
    LeftJoin,
    RightJoin,
    FullOuterJoin,
    CrossJoin,
    WhereExists,
    WhereNotExists,
}

impl DesignerJoinType {
    pub const ALL: &[DesignerJoinType] = &[
        DesignerJoinType::InnerJoin,
        DesignerJoinType::LeftJoin,
        DesignerJoinType::RightJoin,
        DesignerJoinType::FullOuterJoin,
        DesignerJoinType::CrossJoin,
        DesignerJoinType::WhereExists,
        DesignerJoinType::WhereNotExists,
    ];

    pub fn label(&self) -> &'static str {
        match self {
            Self::InnerJoin => "inner join",
            Self::LeftJoin => "left join",
            Self::RightJoin => "right join",
            Self::FullOuterJoin => "full outer join",
            Self::CrossJoin => "cross join",
            Self::WhereExists => "where exists",
            Self::WhereNotExists => "where not exists",
        }
    }

    pub fn sql_keyword(&self) -> &'static str {
        match self {
            Self::InnerJoin => "INNER JOIN",
            Self::LeftJoin => "LEFT JOIN",
            Self::RightJoin => "RIGHT JOIN",
            Self::FullOuterJoin => "FULL OUTER JOIN",
            Self::CrossJoin => "CROSS JOIN",
            Self::WhereExists => "WHERE EXISTS",
            Self::WhereNotExists => "WHERE NOT EXISTS",
        }
    }

    pub fn is_join(&self) -> bool {
        matches!(
            self,
            Self::InnerJoin | Self::LeftJoin | Self::RightJoin | Self::FullOuterJoin
        )
    }

    pub fn is_exists(&self) -> bool {
        matches!(self, Self::WhereExists | Self::WhereNotExists)
    }

    pub fn is_cross_join(&self) -> bool {
        matches!(self, Self::CrossJoin)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinColumnPair {
    pub source: String,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesignerReference {
    pub designer_id: String,
    pub join_type: DesignerJoinType,
    pub source_id: String,
    pub target_id: String,
    pub columns: Vec<JoinColumnPair>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DesignerTable {
    pub designer_id: String,
    pub table: TableInfo,
    pub alias: Option<String>,
    pub left: f32,
    pub top: f32,
    /// Optional user accent color index (same palette index as ConnectionConfig::color).
    pub color: Option<u8>,
    pub selected: bool,
}

impl DesignerTable {
    pub fn qualifier<'a>(&'a self) -> &'a str {
        match &self.alias {
            Some(a) if !a.trim().is_empty() => a.trim(),
            _ => &self.table.name,
        }
    }

    pub fn display_header(&self) -> String {
        match &self.alias {
            Some(a) if !a.trim().is_empty() => format!("{} ({})", self.table.display_name(), a.trim()),
            _ => self.table.display_name(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum DesignerAggregate {
    #[default]
    None,
    Max,
    Min,
    Sum,
    Avg,
    Count,
    CountDistinct,
}

impl DesignerAggregate {
    pub const ALL: &[DesignerAggregate] = &[
        DesignerAggregate::None,
        DesignerAggregate::Max,
        DesignerAggregate::Min,
        DesignerAggregate::Sum,
        DesignerAggregate::Avg,
        DesignerAggregate::Count,
        DesignerAggregate::CountDistinct,
    ];

    pub fn label(&self) -> &'static str {
        match self {
            Self::None => "---",
            Self::Max => "MAX",
            Self::Min => "MIN",
            Self::Sum => "SUM",
            Self::Avg => "AVG",
            Self::Count => "COUNT",
            Self::CountDistinct => "COUNT DISTINCT",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DesignerColumn {
    pub designer_id: String,
    pub column_name: String,
    pub alias: String,
    pub is_grouped: bool,
    pub aggregate: DesignerAggregate,
    pub is_output: bool,
    /// `0` = unsorted, `>0` = ASC (priority = val), `<0` = DESC (priority = -val).
    pub sort_order: i32,
    pub filter: String,
    pub additional_filters: Vec<String>,
    pub group_filter: String,
    pub additional_group_filters: Vec<String>,
    pub is_custom_expression: bool,
    pub custom_expression: String,
}

impl DesignerColumn {
    pub fn has_meaningful_state(&self) -> bool {
        self.is_output
            || self.is_grouped
            || !self.alias.trim().is_empty()
            || self.aggregate != DesignerAggregate::None
            || self.sort_order != 0
            || !self.filter.trim().is_empty()
            || self.additional_filters.iter().any(|f| !f.trim().is_empty())
            || !self.group_filter.trim().is_empty()
            || self
                .additional_group_filters
                .iter()
                .any(|f| !f.trim().is_empty())
            || self.is_custom_expression
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DesignerSettings {
    pub is_distinct: bool,
    pub additional_filter_count: usize,
    pub additional_group_filter_count: usize,
    pub show_data_types: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct QueryDesignerState {
    pub settings: DesignerSettings,
    pub tables: Vec<DesignerTable>,
    pub columns: Vec<DesignerColumn>,
    pub references: Vec<DesignerReference>,
    #[serde(skip)]
    next_seq: u64,
}

impl QueryDesignerState {
    fn next_id(&mut self, prefix: &str) -> String {
        self.next_seq += 1;
        format!("{}_{}", prefix, self.next_seq)
    }

    pub fn new_table_alias(&self, table: &TableInfo) -> Option<String> {
        let used: HashSet<&str> = self
            .tables
            .iter()
            .map(|t| t.qualifier())
            .collect();
        if !used.contains(table.name.as_str()) {
            return None;
        }
        let mut idx = 2usize;
        loop {
            let candidate = format!("{}{}", table.name, idx);
            if !used.contains(candidate.as_str()) {
                return Some(candidate);
            }
            idx += 1;
        }
    }

    /// Adds a table at `(left, top)` and auto-creates an `INNER JOIN` if exactly one FK
    /// connects it with tables already on the canvas.
    pub fn add_table(&mut self, table: TableInfo, left: f32, top: f32) -> String {
        let designer_id = self.next_id(&table.name);
        let alias = self.new_table_alias(&table);

        // Find FK connections between the new table and existing tables.
        let mut fk_matches: Vec<(String, String, Vec<JoinColumnPair>)> = Vec::new();
        for fk in &table.foreign_keys {
            let matching: Vec<&DesignerTable> = self
                .tables
                .iter()
                .filter(|t| {
                    t.table.name == fk.to_table
                        && (fk.to_schema.is_none() || t.table.schema == fk.to_schema)
                })
                .collect();
            if matching.len() == 1 {
                fk_matches.push((
                    designer_id.clone(),
                    matching[0].designer_id.clone(),
                    vec![JoinColumnPair {
                        source: fk.from_column.clone(),
                        target: fk.to_column.clone(),
                    }],
                ));
            }
        }
        for existing in &self.tables {
            for fk in &existing.table.foreign_keys {
                if fk.to_table == table.name
                    && (fk.to_schema.is_none() || fk.to_schema == table.schema)
                {
                    fk_matches.push((
                        existing.designer_id.clone(),
                        designer_id.clone(),
                        vec![JoinColumnPair {
                            source: fk.from_column.clone(),
                            target: fk.to_column.clone(),
                        }],
                    ));
                }
            }
        }

        self.tables.push(DesignerTable {
            designer_id: designer_id.clone(),
            table,
            alias,
            left: left.max(10.0),
            top: top.max(10.0),
            color: None,
            selected: false,
        });

        if fk_matches.len() == 1 {
            let (source_id, target_id, columns) = fk_matches.into_iter().next().unwrap();
            let ref_id = self.next_id("ref");
            self.references.push(DesignerReference {
                designer_id: ref_id,
                join_type: DesignerJoinType::InnerJoin,
                source_id,
                target_id,
                columns,
            });
        }

        designer_id
    }

    pub fn remove_table(&mut self, designer_id: &str) {
        self.tables.retain(|t| t.designer_id != designer_id);
        self.references
            .retain(|r| r.source_id != designer_id && r.target_id != designer_id);
        self.columns
            .retain(|c| c.is_custom_expression || c.designer_id != designer_id);
    }

    pub fn cleanup_columns(&mut self) {
        self.columns.retain(|c| c.has_meaningful_state());
    }

    pub fn select_column(&mut self, designer_id: &str, column_name: &str) {
        if self
            .columns
            .iter()
            .any(|c| !c.is_custom_expression && c.designer_id == designer_id && c.column_name == column_name)
        {
            return;
        }
        self.cleanup_columns();
        self.columns.push(DesignerColumn {
            designer_id: designer_id.to_string(),
            column_name: column_name.to_string(),
            ..Default::default()
        });
    }

    pub fn set_column_output(&mut self, designer_id: &str, column_name: &str, is_output: bool) {
        if let Some(col) = self.columns.iter_mut().find(|c| {
            !c.is_custom_expression && c.designer_id == designer_id && c.column_name == column_name
        }) {
            col.is_output = is_output;
        } else if is_output {
            self.cleanup_columns();
            self.columns.push(DesignerColumn {
                designer_id: designer_id.to_string(),
                column_name: column_name.to_string(),
                is_output: true,
                ..Default::default()
            });
        }
    }

    pub fn is_column_output(&self, designer_id: &str, column_name: &str) -> bool {
        self.columns.iter().any(|c| {
            !c.is_custom_expression
                && c.designer_id == designer_id
                && c.column_name == column_name
                && c.is_output
        })
    }

    pub fn set_column_sort(&mut self, designer_id: &str, column_name: &str, direction: i32) {
        let next_prio = self
            .columns
            .iter()
            .map(|c| c.sort_order.abs())
            .max()
            .unwrap_or(0)
            + 1;
        let sort_val = if direction == 0 {
            0
        } else if direction > 0 {
            next_prio
        } else {
            -next_prio
        };
        if let Some(col) = self.columns.iter_mut().find(|c| {
            !c.is_custom_expression && c.designer_id == designer_id && c.column_name == column_name
        }) {
            col.sort_order = sort_val;
        } else if sort_val != 0 {
            self.cleanup_columns();
            self.columns.push(DesignerColumn {
                designer_id: designer_id.to_string(),
                column_name: column_name.to_string(),
                sort_order: sort_val,
                ..Default::default()
            });
        }
    }

    pub fn add_custom_expression(&mut self) {
        self.columns.push(DesignerColumn {
            is_custom_expression: true,
            is_output: true,
            ..Default::default()
        });
    }

    pub fn add_or_condition(&mut self) {
        self.settings.additional_filter_count += 1;
        let needed = self.settings.additional_filter_count;
        for col in &mut self.columns {
            if col.additional_filters.len() < needed {
                col.additional_filters.resize(needed, String::new());
            }
        }
    }

    pub fn create_reference(
        &mut self,
        source_id: &str,
        source_col: &str,
        target_id: &str,
        target_col: &str,
    ) {
        if source_id == target_id {
            return;
        }
        if let Some(existing) = self.references.iter_mut().find(|r| {
            (r.source_id == source_id && r.target_id == target_id)
                || (r.source_id == target_id && r.target_id == source_id)
        }) {
            let pair = if existing.source_id == source_id {
                JoinColumnPair {
                    source: source_col.to_string(),
                    target: target_col.to_string(),
                }
            } else {
                JoinColumnPair {
                    source: target_col.to_string(),
                    target: source_col.to_string(),
                }
            };
            if !existing.columns.contains(&pair) {
                existing.columns.push(pair);
            }
            return;
        }

        let join_type = if self.are_connected_in_component(source_id, target_id) {
            DesignerJoinType::CrossJoin
        } else {
            DesignerJoinType::InnerJoin
        };
        let ref_id = self.next_id("ref");
        self.references.push(DesignerReference {
            designer_id: ref_id,
            join_type,
            source_id: source_id.to_string(),
            target_id: target_id.to_string(),
            columns: vec![JoinColumnPair {
                source: source_col.to_string(),
                target: target_col.to_string(),
            }],
        });
    }

    fn are_connected_in_component(&self, id1: &str, id2: &str) -> bool {
        let components = build_components(self);
        components.iter().any(|comp| {
            let ids = comp.all_table_ids();
            ids.contains(&id1) && ids.contains(&id2)
        })
    }

    /// Clean layered/grid auto-arrange so tables do not overlap.
    pub fn auto_arrange(&mut self) {
        if self.tables.is_empty() {
            return;
        }
        let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();
        for t in &self.tables {
            adj.entry(t.designer_id.as_str()).or_default();
        }
        for r in &self.references {
            adj.entry(r.source_id.as_str())
                .or_default()
                .push(r.target_id.as_str());
            adj.entry(r.target_id.as_str())
                .or_default()
                .push(r.source_id.as_str());
        }

        let mut visited: HashSet<String> = HashSet::new();
        let mut layers: Vec<Vec<usize>> = Vec::new();
        let id_to_idx: HashMap<String, usize> = self
            .tables
            .iter()
            .enumerate()
            .map(|(i, t)| (t.designer_id.clone(), i))
            .collect();

        for start in 0..self.tables.len() {
            let start_id = self.tables[start].designer_id.clone();
            if visited.contains(&start_id) {
                continue;
            }
            let mut queue = std::collections::VecDeque::new();
            queue.push_back((start_id.clone(), 0usize));
            visited.insert(start_id);

            let base_layer = layers.len();
            while let Some((curr_id, depth)) = queue.pop_front() {
                let layer_idx = base_layer + depth;
                if layers.len() <= layer_idx {
                    layers.resize_with(layer_idx + 1, Vec::new);
                }
                if let Some(&idx) = id_to_idx.get(&curr_id) {
                    layers[layer_idx].push(idx);
                }
                if let Some(neighbors) = adj.get(curr_id.as_str()) {
                    for &next_id in neighbors {
                        if !visited.contains(next_id) {
                            visited.insert(next_id.to_string());
                            queue.push_back((next_id.to_string(), depth + 1));
                        }
                    }
                }
            }
        }

        let col_spacing = 290.0_f32;
        let row_gap = 28.0_f32;
        let mut x = 32.0_f32;
        for layer in layers {
            if layer.is_empty() {
                continue;
            }
            let mut y = 32.0_f32;
            for idx in layer {
                let tbl = &mut self.tables[idx];
                tbl.left = x;
                tbl.top = y;
                let est_height = 36.0 + (tbl.table.columns.len().min(14) as f32) * 22.0 + 16.0;
                y += est_height + row_gap;
            }
            x += col_spacing;
        }
    }
}

#[derive(Debug)]
struct Component<'a> {
    tables: Vec<&'a DesignerTable>,
    joins: Vec<&'a DesignerReference>,
    sub_components: Vec<Component<'a>>,
    parent_reference: Option<&'a DesignerReference>,
}

impl<'a> Component<'a> {
    fn all_table_ids(&self) -> Vec<&'a str> {
        let mut ids: Vec<&'a str> = self.tables.iter().map(|t| t.designer_id.as_str()).collect();
        for sub in &self.sub_components {
            ids.extend(sub.all_table_ids());
        }
        ids
    }
}

fn build_components<'a>(designer: &'a QueryDesignerState) -> Vec<Component<'a>> {
    let mut remaining: Vec<&'a DesignerTable> = designer.tables.iter().collect();
    let mut components = Vec::new();
    while !remaining.is_empty() {
        if let Some(comp) = parse_component(designer, &mut remaining, None) {
            components.push(comp);
        } else {
            break;
        }
    }
    components
}

fn parse_component<'a>(
    designer: &'a QueryDesignerState,
    remaining: &mut Vec<&'a DesignerTable>,
    root: Option<&'a DesignerTable>,
) -> Option<Component<'a>> {
    let root = match root {
        Some(r) => r,
        None => *remaining
            .iter()
            .min_by(|a, b| a.top.total_cmp(&b.top))?,
    };
    remaining.retain(|t| t.designer_id != root.designer_id);

    let mut comp = Component {
        tables: vec![root],
        joins: Vec::new(),
        sub_components: Vec::new(),
        parent_reference: None,
    };

    loop {
        let mut found_idx = None;
        let mut found_ref = None;
        for (idx, candidate) in remaining.iter().enumerate() {
            if let Some(r) = designer.references.iter().find(|r| {
                r.join_type.is_join()
                    && ((comp.tables.iter().any(|t| t.designer_id == r.source_id)
                        && r.target_id == candidate.designer_id)
                        || (comp.tables.iter().any(|t| t.designer_id == r.target_id)
                            && r.source_id == candidate.designer_id))
            }) {
                found_idx = Some(idx);
                found_ref = Some(r);
                break;
            }
        }
        if let (Some(idx), Some(r)) = (found_idx, found_ref) {
            let tbl = remaining.remove(idx);
            comp.tables.push(tbl);
            comp.joins.push(r);
        } else {
            break;
        }
    }

    loop {
        let mut found_idx = None;
        let mut found_ref = None;
        for (idx, candidate) in remaining.iter().enumerate() {
            if let Some(r) = designer.references.iter().find(|r| {
                r.join_type.is_exists()
                    && ((comp.tables.iter().any(|t| t.designer_id == r.source_id)
                        && r.target_id == candidate.designer_id)
                        || (comp.tables.iter().any(|t| t.designer_id == r.target_id)
                            && r.source_id == candidate.designer_id))
            }) {
                found_idx = Some(idx);
                found_ref = Some(r);
                break;
            }
        }
        if let (Some(idx), Some(r)) = (found_idx, found_ref) {
            let sub_root = remaining[idx];
            if let Some(mut sub) = parse_component(designer, remaining, Some(sub_root)) {
                sub.parent_reference = Some(r);
                comp.sub_components.push(sub);
            }
        } else {
            break;
        }
    }

    Some(comp)
}

fn find_table<'a>(designer: &'a QueryDesignerState, designer_id: &str) -> Option<&'a DesignerTable> {
    designer.tables.iter().find(|t| t.designer_id == designer_id)
}

fn table_from_clause(table: &DesignerTable, kind: DbKind) -> String {
    let tbl_sql = quote_table(kind, table.table.schema.as_deref(), &table.table.name);
    match &table.alias {
        Some(a) if !a.trim().is_empty() => format!("{} {}", tbl_sql, quote_ident(kind, a.trim())),
        _ => tbl_sql,
    }
}

fn column_ref_sql(designer: &QueryDesignerState, col: &DesignerColumn, kind: DbKind) -> String {
    if col.is_custom_expression {
        return col.custom_expression.trim().to_string();
    }
    if let Some(tbl) = find_table(designer, &col.designer_id) {
        format!(
            "{}.{}",
            quote_ident(kind, tbl.qualifier()),
            quote_ident(kind, &col.column_name)
        )
    } else {
        quote_ident(kind, &col.column_name)
    }
}

fn column_type_class(designer: &QueryDesignerState, col: &DesignerColumn) -> TypeClass {
    if col.is_custom_expression {
        return TypeClass::Other;
    }
    find_table(designer, &col.designer_id)
        .and_then(|t| t.table.columns.iter().find(|c| c.name == col.column_name))
        .map(|c| c.class())
        .unwrap_or(TypeClass::Other)
}

fn result_field_expr_sql(
    designer: &QueryDesignerState,
    col: &DesignerColumn,
    select_is_grouped: bool,
    kind: DbKind,
) -> (String, Option<String>) {
    let base = column_ref_sql(designer, col, kind);
    let alias = if col.alias.trim().is_empty() {
        None
    } else {
        Some(col.alias.trim().to_string())
    };
    if select_is_grouped && !col.is_grouped {
        let agg = if col.aggregate == DesignerAggregate::None {
            DesignerAggregate::Max
        } else {
            col.aggregate
        };
        let expr = match agg {
            DesignerAggregate::CountDistinct => format!("COUNT(DISTINCT {})", base),
            _ => format!("{}({})", agg.label(), base),
        };
        let auto_alias = alias.or_else(|| {
            if col.is_custom_expression {
                None
            } else {
                Some(format!("{}({})", agg.label(), col.column_name))
            }
        });
        (expr, auto_alias)
    } else {
        (base, alias)
    }
}

fn join_conditions_sql(
    designer: &QueryDesignerState,
    reference: &DesignerReference,
    kind: DbKind,
) -> Vec<String> {
    let Some(src) = find_table(designer, &reference.source_id) else {
        return Vec::new();
    };
    let Some(dst) = find_table(designer, &reference.target_id) else {
        return Vec::new();
    };
    reference
        .columns
        .iter()
        .map(|pair| {
            format!(
                "{}.{} = {}.{}",
                quote_ident(kind, src.qualifier()),
                quote_ident(kind, &pair.source),
                quote_ident(kind, dst.qualifier()),
                quote_ident(kind, &pair.target)
            )
        })
        .collect()
}

fn quote_sql_string(s: &str, kind: DbKind) -> String {
    let escaped = s.replace('\'', "''");
    if kind == DbKind::Mssql && !s.is_ascii() {
        format!("N'{escaped}'")
    } else {
        format!("'{escaped}'")
    }
}

fn literal_for_value(raw: &str, class: TypeClass, kind: DbKind) -> String {
    if class.is_numeric() {
        if raw.parse::<i64>().is_ok() || raw.parse::<f64>().is_ok() {
            return raw.to_string();
        }
    }
    if kind == DbKind::Mssql
        && class.is_temporal()
        && let Some(iso) = normalize_mssql_temporal(raw)
    {
        return quote_sql_string(&iso, kind);
    }
    quote_sql_string(raw, kind)
}

fn compile_filter_expr_inline(
    expr: &FilterExpr,
    expr_sql: &str,
    class: TypeClass,
    kind: DbKind,
) -> Option<String> {
    let col_text = match kind {
        DbKind::Sqlite | DbKind::Postgres => format!("CAST({expr_sql} AS TEXT)"),
        DbKind::Mysql => format!("CAST({expr_sql} AS CHAR)"),
        DbKind::Mssql if class.is_temporal() || class == TypeClass::Time => {
            format!("CONVERT(NVARCHAR(50), {expr_sql}, 121)")
        }
        DbKind::Mssql if class == TypeClass::Other => {
            format!("CAST({expr_sql} AS NVARCHAR(4000))")
        }
        DbKind::Mssql => format!("CAST({expr_sql} AS NVARCHAR(MAX))"),
        DbKind::Mongo => expr_sql.to_string(),
    };
    let like_op = match kind {
        DbKind::Postgres => "ILIKE",
        _ => "LIKE",
    };

    match expr {
        FilterExpr::MatchAll => None,
        FilterExpr::Or(items) => {
            let parts: Vec<String> = items
                .iter()
                .filter_map(|e| compile_filter_expr_inline(e, expr_sql, class, kind))
                .collect();
            if parts.is_empty() {
                None
            } else if parts.len() == 1 {
                Some(parts.into_iter().next().unwrap())
            } else {
                Some(format!("({})", parts.join(" OR ")))
            }
        }
        FilterExpr::And(items) => {
            let parts: Vec<String> = items
                .iter()
                .filter_map(|e| compile_filter_expr_inline(e, expr_sql, class, kind))
                .collect();
            if parts.is_empty() {
                None
            } else if parts.len() == 1 {
                Some(parts.into_iter().next().unwrap())
            } else {
                Some(format!("({})", parts.join(" AND ")))
            }
        }
        FilterExpr::Not(inner) => compile_filter_expr_inline(inner, expr_sql, class, kind)
            .map(|s| format!("NOT ({s})")),
        FilterExpr::IsNull => Some(format!("{expr_sql} IS NULL")),
        FilterExpr::IsNotNull => Some(format!("{expr_sql} IS NOT NULL")),
        FilterExpr::IsEmpty => Some(format!("({expr_sql} IS NULL OR {col_text} = '')")),
        FilterExpr::IsNotEmpty => Some(format!("({expr_sql} IS NOT NULL AND {col_text} <> '')")),
        FilterExpr::BoolEq(b) => {
            let lit = match kind {
                DbKind::Sqlite | DbKind::Mssql => {
                    if *b {
                        "1"
                    } else {
                        "0"
                    }
                }
                DbKind::Postgres | DbKind::Mysql | DbKind::Mongo => {
                    if *b {
                        "TRUE"
                    } else {
                        "FALSE"
                    }
                }
            };
            Some(format!("{expr_sql} = {lit}"))
        }
        FilterExpr::Eq(v) => Some(format!("{expr_sql} = {}", literal_for_value(v, class, kind))),
        FilterExpr::Ne(v) => Some(format!("{expr_sql} <> {}", literal_for_value(v, class, kind))),
        FilterExpr::Lt(v) => Some(format!("{expr_sql} < {}", literal_for_value(v, class, kind))),
        FilterExpr::Le(v) => Some(format!("{expr_sql} <= {}", literal_for_value(v, class, kind))),
        FilterExpr::Gt(v) => Some(format!("{expr_sql} > {}", literal_for_value(v, class, kind))),
        FilterExpr::Ge(v) => Some(format!("{expr_sql} >= {}", literal_for_value(v, class, kind))),
        FilterExpr::Contains(v) => Some(format!(
            "{col_text} {like_op} {}",
            quote_sql_string(&format!("%{v}%"), kind)
        )),
        FilterExpr::StartsWith(v) => Some(format!(
            "{col_text} {like_op} {}",
            quote_sql_string(&format!("{v}%"), kind)
        )),
        FilterExpr::EndsWith(v) => Some(format!(
            "{col_text} {like_op} {}",
            quote_sql_string(&format!("%{v}"), kind)
        )),
        FilterExpr::Like(v) => Some(format!(
            "{col_text} {like_op} {}",
            quote_sql_string(v, kind)
        )),
        FilterExpr::DateRange { start, end } => {
            let (s, e) = if kind == DbKind::Mssql && class.is_temporal() {
                (
                    normalize_mssql_temporal(start).unwrap_or_else(|| start.clone()),
                    normalize_mssql_temporal(end).unwrap_or_else(|| end.clone()),
                )
            } else {
                (start.clone(), end.clone())
            };
            Some(format!(
                "({expr_sql} >= {} AND {expr_sql} < {})",
                quote_sql_string(&s, kind),
                quote_sql_string(&e, kind)
            ))
        }
    }
}

pub fn validate_filter_text(text: &str) -> Result<(), FilterParseError> {
    parse_filter(text).map(|_| ())
}

fn dump_subcomponent_exists(
    designer: &QueryDesignerState,
    sub: &Component<'_>,
    kind: DbKind,
    indent: &str,
) -> String {
    let mut lines = Vec::new();
    let kw = match sub.parent_reference.map(|r| r.join_type) {
        Some(DesignerJoinType::WhereNotExists) => "NOT EXISTS",
        _ => "EXISTS",
    };
    lines.push(format!("{kw} ("));
    let inner_indent = format!("{indent}  ");
    lines.push(format!("{inner_indent}SELECT *"));
    if let Some(primary) = sub.tables.first() {
        lines.push(format!("{inner_indent}FROM {}", table_from_clause(primary, kind)));
        for (tbl, join_ref) in sub.tables.iter().skip(1).zip(sub.joins.iter()) {
            let conds = join_conditions_sql(designer, join_ref, kind);
            let on_clause = if conds.is_empty() {
                "1 = 1".to_string()
            } else {
                conds.join(" AND ")
            };
            lines.push(format!(
                "{inner_indent}  {} {} ON {}",
                join_ref.join_type.sql_keyword(),
                table_from_clause(tbl, kind),
                on_clause
            ));
        }
    }
    let mut wheres = Vec::new();
    if let Some(parent_ref) = sub.parent_reference {
        wheres.extend(join_conditions_sql(designer, parent_ref, kind));
    }
    let sub_ids: HashSet<&str> = sub.tables.iter().map(|t| t.designer_id.as_str()).collect();
    for nested in &sub.sub_components {
        wheres.push(dump_subcomponent_exists(designer, nested, kind, &inner_indent));
    }
    if let Some(cond) = build_where_for_tables(designer, &sub_ids, kind, false, false) {
        wheres.push(cond);
    }
    if !wheres.is_empty() {
        lines.push(format!("{inner_indent}WHERE {}", wheres.join(" AND ")));
    }
    lines.push(format!("{indent})"));
    lines.join("\n")
}

fn build_where_for_tables(
    designer: &QueryDesignerState,
    table_ids: &HashSet<&str>,
    kind: DbKind,
    include_custom: bool,
    is_having: bool,
) -> Option<String> {
    let select_is_grouped = designer
        .columns
        .iter()
        .any(|c| c.is_grouped || c.aggregate != DesignerAggregate::None);
    let extra_count = if is_having {
        designer.settings.additional_group_filter_count
    } else {
        designer.settings.additional_filter_count
    };

    let mut or_branches = Vec::new();
    for branch_idx in 0..=extra_count {
        let mut and_parts = Vec::new();
        for col in &designer.columns {
            if col.is_custom_expression {
                if !include_custom || col.custom_expression.trim().is_empty() {
                    continue;
                }
            } else if !table_ids.contains(col.designer_id.as_str()) {
                continue;
            }
            let filter_str = if is_having {
                if branch_idx == 0 {
                    col.group_filter.as_str()
                } else {
                    col.additional_group_filters
                        .get(branch_idx - 1)
                        .map(String::as_str)
                        .unwrap_or("")
                }
            } else if branch_idx == 0 {
                col.filter.as_str()
            } else {
                col.additional_filters
                    .get(branch_idx - 1)
                    .map(String::as_str)
                    .unwrap_or("")
            };
            if filter_str.trim().is_empty() {
                continue;
            }
            let Ok(parsed) = parse_filter(filter_str) else {
                continue;
            };
            let expr_sql = if is_having {
                result_field_expr_sql(designer, col, select_is_grouped, kind).0
            } else {
                column_ref_sql(designer, col, kind)
            };
            let class = column_type_class(designer, col);
            let parsed = typed(parsed, class);
            if let Some(cond) = compile_filter_expr_inline(&parsed, &expr_sql, class, kind) {
                and_parts.push(cond);
            }
        }
        if !and_parts.is_empty() {
            if and_parts.len() == 1 {
                or_branches.push(and_parts.into_iter().next().unwrap());
            } else {
                or_branches.push(format!("({})", and_parts.join(" AND ")));
            }
        }
    }

    if or_branches.is_empty() {
        None
    } else if or_branches.len() == 1 {
        Some(or_branches.into_iter().next().unwrap())
    } else {
        Some(format!("({})", or_branches.join(" OR ")))
    }
}

/// Generates a formatted SQL `SELECT` query from the `QueryDesignerState` for `kind`.
pub fn generate_sql(designer: &QueryDesignerState, kind: DbKind) -> String {
    if designer.tables.is_empty() {
        return String::new();
    }

    let components = build_components(designer);
    if components.is_empty() {
        return String::new();
    }

    let mut top_level_ids: HashSet<&str> = HashSet::new();
    for comp in &components {
        for t in &comp.tables {
            top_level_ids.insert(t.designer_id.as_str());
        }
    }

    let top_cols: Vec<&DesignerColumn> = designer
        .columns
        .iter()
        .filter(|c| {
            (c.is_custom_expression && !c.custom_expression.trim().is_empty())
                || (!c.is_custom_expression && top_level_ids.contains(c.designer_id.as_str()))
        })
        .collect();

    let select_is_grouped = top_cols
        .iter()
        .any(|c| c.is_grouped || c.aggregate != DesignerAggregate::None);
    let output_cols: Vec<&&DesignerColumn> = top_cols.iter().filter(|c| c.is_output).collect();

    let mut sql = String::new();
    sql.push_str("SELECT");
    if designer.settings.is_distinct {
        sql.push_str(" DISTINCT");
    }

    if output_cols.is_empty() {
        sql.push_str(" *\n");
    } else {
        sql.push('\n');
        for (i, col) in output_cols.iter().enumerate() {
            let (expr, alias) = result_field_expr_sql(designer, col, select_is_grouped, kind);
            sql.push_str("  ");
            sql.push_str(&expr);
            if let Some(a) = alias {
                sql.push_str(" AS ");
                sql.push_str(&quote_ident(kind, &a));
            }
            if i + 1 < output_cols.len() {
                sql.push(',');
            }
            sql.push('\n');
        }
    }

    // FROM + JOINs
    sql.push_str("FROM ");
    for (ci, comp) in components.iter().enumerate() {
        let Some(primary) = comp.tables.first() else {
            continue;
        };
        if ci == 0 {
            sql.push_str(&table_from_clause(primary, kind));
            sql.push('\n');
        } else {
            sql.push_str("  CROSS JOIN ");
            sql.push_str(&table_from_clause(primary, kind));
            sql.push('\n');
        }
        for (tbl, join_ref) in comp.tables.iter().skip(1).zip(comp.joins.iter()) {
            let conds = join_conditions_sql(designer, join_ref, kind);
            let on_clause = if conds.is_empty() {
                "1 = 1".to_string()
            } else {
                conds.join(" AND ")
            };
            sql.push_str(&format!(
                "  {} {} ON {}\n",
                join_ref.join_type.sql_keyword(),
                table_from_clause(tbl, kind),
                on_clause
            ));
        }
    }

    // WHERE
    let mut where_parts = Vec::new();
    for comp in &components {
        for sub in &comp.sub_components {
            where_parts.push(dump_subcomponent_exists(designer, sub, kind, ""));
        }
    }
    for r in &designer.references {
        if r.join_type.is_cross_join()
            && top_level_ids.contains(r.source_id.as_str())
            && top_level_ids.contains(r.target_id.as_str())
        {
            where_parts.extend(join_conditions_sql(designer, r, kind));
        }
    }
    if let Some(cond) = build_where_for_tables(designer, &top_level_ids, kind, true, false) {
        where_parts.push(cond);
    }
    if !where_parts.is_empty() {
        sql.push_str("WHERE ");
        sql.push_str(&where_parts.join("\n  AND "));
        sql.push('\n');
    }

    // GROUP BY
    let grouped: Vec<String> = top_cols
        .iter()
        .filter(|c| c.is_grouped)
        .map(|c| column_ref_sql(designer, c, kind))
        .collect();
    if !grouped.is_empty() {
        sql.push_str("GROUP BY ");
        sql.push_str(&grouped.join(", "));
        sql.push('\n');
    }

    // HAVING
    if let Some(having) = build_where_for_tables(designer, &top_level_ids, kind, true, true) {
        sql.push_str("HAVING ");
        sql.push_str(&having);
        sql.push('\n');
    }

    // ORDER BY
    let mut ordered: Vec<&DesignerColumn> = top_cols
        .iter()
        .copied()
        .filter(|c| c.sort_order != 0)
        .collect();
    ordered.sort_by_key(|c| c.sort_order.abs());
    if !ordered.is_empty() {
        let parts: Vec<String> = ordered
            .iter()
            .map(|c| {
                let dir = if c.sort_order < 0 { "DESC" } else { "ASC" };
                format!("{} {dir}", column_ref_sql(designer, c, kind))
            })
            .collect();
        sql.push_str("ORDER BY ");
        sql.push_str(&parts.join(", "));
        sql.push('\n');
    }

    sql.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ColumnInfo, ForeignKeyInfo};

    fn sample_table(name: &str, cols: &[&str]) -> TableInfo {
        TableInfo {
            schema: None,
            name: name.to_string(),
            is_view: false,
            columns: cols
                .iter()
                .map(|c| ColumnInfo::named(*c, "INTEGER"))
                .collect(),
            foreign_keys: Vec::new(),
            indexes: Vec::new(),
        }
    }

    #[test]
    fn generates_inner_join_and_filter_sql() {
        let mut d = QueryDesignerState::default();
        let mut orders = sample_table("orders", &["id", "customer_id", "total"]);
        orders.foreign_keys.push(ForeignKeyInfo {
            name: String::new(),
            from_column: "customer_id".into(),
            to_schema: None,
            to_table: "customers".into(),
            to_column: "id".into(),
        });
        let customers = sample_table("customers", &["id", "name"]);

        let c_id = d.add_table(customers, 20.0, 20.0);
        let o_id = d.add_table(orders, 300.0, 40.0);
        assert_eq!(d.references.len(), 1);
        assert_eq!(d.references[0].join_type, DesignerJoinType::InnerJoin);

        d.set_column_output(&c_id, "name", true);
        d.set_column_output(&o_id, "total", true);
        d.set_column_sort(&o_id, "total", -1);
        d.columns[1].filter = ">100".into();

        let sql = generate_sql(&d, DbKind::Postgres);
        assert!(sql.contains("SELECT"));
        assert!(sql.contains("\"customers\".\"name\""));
        assert!(sql.contains("\"orders\".\"total\""));
        assert!(sql.contains("INNER JOIN \"orders\" ON \"orders\".\"customer_id\" = \"customers\".\"id\""));
        assert!(sql.contains("WHERE \"orders\".\"total\" > 100"));
        assert!(sql.contains("ORDER BY \"orders\".\"total\" DESC"));
    }

    #[test]
    fn generates_group_by_and_default_max_aggregate() {
        let mut d = QueryDesignerState::default();
        let orders = sample_table("orders", &["id", "customer_id", "total"]);
        let o_id = d.add_table(orders, 20.0, 20.0);
        d.set_column_output(&o_id, "customer_id", true);
        d.columns[0].is_grouped = true;
        d.set_column_output(&o_id, "total", true);

        let sql = generate_sql(&d, DbKind::Sqlite);
        assert!(sql.contains("MAX(\"orders\".\"total\") AS \"MAX(total)\""));
        assert!(sql.contains("GROUP BY \"orders\".\"customer_id\""));
    }

    #[test]
    fn generates_or_filter_branches() {
        let mut d = QueryDesignerState::default();
        let users = sample_table("users", &["id", "name"]);
        let u_id = d.add_table(users, 20.0, 20.0);
        d.set_column_output(&u_id, "name", true);
        d.columns[0].filter = "^A".into();
        d.add_or_condition();
        d.columns[0].additional_filters[0] = "^B".into();

        let sql = generate_sql(&d, DbKind::Mssql);
        assert!(sql.contains("OR"));
        assert!(sql.contains("LIKE 'A%'"));
        assert!(sql.contains("LIKE 'B%'"));
    }

    #[test]
    fn auto_aliases_duplicate_tables() {
        let mut d = QueryDesignerState::default();
        let t1 = sample_table("nodes", &["id", "parent_id"]);
        let id1 = d.add_table(t1.clone(), 20.0, 20.0);
        let id2 = d.add_table(t1, 320.0, 20.0);
        assert!(d.tables.iter().find(|t| t.designer_id == id1).unwrap().alias.is_none());
        assert_eq!(
            d.tables.iter().find(|t| t.designer_id == id2).unwrap().alias.as_deref(),
            Some("nodes2")
        );
    }

    #[test]
    fn supports_where_exists_subcomponent() {
        let mut d = QueryDesignerState::default();
        let c_id = d.add_table(sample_table("customers", &["id", "name"]), 20.0, 20.0);
        let o_id = d.add_table(sample_table("orders", &["id", "customer_id"]), 300.0, 40.0);
        d.create_reference(&c_id, "id", &o_id, "customer_id");
        d.references[0].join_type = DesignerJoinType::WhereExists;
        d.set_column_output(&c_id, "name", true);

        let sql = generate_sql(&d, DbKind::Postgres);
        assert!(sql.contains("WHERE EXISTS ("));
        assert!(sql.contains("FROM \"orders\""));
    }
}
