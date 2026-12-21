use std::collections::{BTreeSet, HashMap, VecDeque};

use serde::{Deserialize, Serialize};

use crate::model::{DatabaseSchema, TableInfo};

pub const DEFAULT_CARD_WIDTH: f32 = 225.0;
const CARD_HEADER_H: f32 = 28.0;
const CARD_ROW_H: f32 = 20.0;
const CARD_PAD_BOTTOM: f32 = 8.0;
const H_GAP: f32 = 100.0;
const V_GAP: f32 = 44.0;
const MARGIN: f32 = 40.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErTableNode {
    pub schema: Option<String>,
    pub name: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub color_index: usize,
    pub collapsed: bool,
}

impl ErTableNode {
    pub fn key(&self) -> String {
        table_key(self.schema.as_deref(), &self.name)
    }

    pub fn matches_table(&self, table: &TableInfo) -> bool {
        self.name == table.name && self.schema == table.schema
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErDiagram {
    pub nodes: Vec<ErTableNode>,
    pub selected_table: Option<String>,
    pub show_data_types: bool,
    pub show_only_keys: bool,
    pub show_views: bool,
    pub filter_text: String,
}

impl Default for ErDiagram {
    fn default() -> Self {
        Self {
            nodes: Vec::new(),
            selected_table: None,
            show_data_types: true,
            show_only_keys: false,
            show_views: false,
            filter_text: String::new(),
        }
    }
}

pub fn table_key(schema: Option<&str>, name: &str) -> String {
    match schema {
        Some(s) if !s.is_empty() => format!("{s}.{name}"),
        _ => name.to_string(),
    }
}

/// Find the index of a target table in `tables` referenced by a foreign key.
pub fn resolve_fk_target(
    tables: &[&TableInfo],
    from_schema: Option<&str>,
    to_schema: Option<&str>,
    to_table: &str,
) -> Option<usize> {
    if let Some(ts) = to_schema.filter(|s| !s.is_empty())
        && let Some(idx) = tables
            .iter()
            .position(|t| t.name.eq_ignore_ascii_case(to_table) && t.schema.as_deref() == Some(ts))
    {
        return Some(idx);
    }
    if let Some(fs) = from_schema.filter(|s| !s.is_empty())
        && let Some(idx) = tables
            .iter()
            .position(|t| t.name.eq_ignore_ascii_case(to_table) && t.schema.as_deref() == Some(fs))
    {
        return Some(idx);
    }
    tables
        .iter()
        .position(|t| t.name.eq_ignore_ascii_case(to_table))
}

impl ErDiagram {
    /// Build an ER diagram from a `DatabaseSchema`, optionally restricted to a specific schema name.
    pub fn from_schema(schema: &DatabaseSchema, schema_filter: Option<&str>) -> Self {
        let mut diagram = Self::default();
        let tables: Vec<&TableInfo> = schema
            .tables
            .iter()
            .filter(|t| !t.is_view)
            .filter(|t| match schema_filter {
                Some(sf) if !sf.is_empty() => t.schema.as_deref() == Some(sf),
                _ => true,
            })
            .collect();

        for (i, t) in tables.iter().enumerate() {
            diagram.nodes.push(ErTableNode {
                schema: t.schema.clone(),
                name: t.name.clone(),
                x: MARGIN,
                y: MARGIN,
                width: DEFAULT_CARD_WIDTH,
                color_index: (i % 6) + 1,
                collapsed: false,
            });
        }
        diagram.auto_layout(schema);
        diagram
    }

    /// Add any missing tables (or remove dropped ones) while preserving existing node positions.
    pub fn sync_schema(&mut self, schema: &DatabaseSchema) {
        let include = |t: &&TableInfo| !t.is_view || self.show_views;
        let valid_keys: BTreeSet<String> = schema
            .tables
            .iter()
            .filter(include)
            .map(|t| table_key(t.schema.as_deref(), &t.name))
            .collect();
        self.nodes.retain(|n| valid_keys.contains(&n.key()));

        let max_y = self
            .nodes
            .iter()
            .map(|n| n.y + 220.0)
            .fold(MARGIN, f32::max);
        let mut next_x = MARGIN;
        let mut next_y = max_y;
        let mut added = 0usize;

        for t in schema.tables.iter().filter(include) {
            if !self.nodes.iter().any(|n| n.matches_table(t)) {
                let idx = self.nodes.len();
                self.nodes.push(ErTableNode {
                    schema: t.schema.clone(),
                    name: t.name.clone(),
                    x: next_x,
                    y: next_y,
                    width: DEFAULT_CARD_WIDTH,
                    color_index: (idx % 6) + 1,
                    collapsed: false,
                });
                added += 1;
                next_x += DEFAULT_CARD_WIDTH + H_GAP;
                if added.is_multiple_of(4) {
                    next_x = MARGIN;
                    next_y += 220.0;
                }
            }
        }
    }

    /// Estimate the rendered height of a node's card for layout spacing.
    pub fn estimated_card_height(&self, node: &ErTableNode, table: Option<&TableInfo>) -> f32 {
        let Some(t) = table else {
            return CARD_HEADER_H + CARD_ROW_H + CARD_PAD_BOTTOM;
        };
        if node.collapsed {
            return CARD_HEADER_H + CARD_PAD_BOTTOM;
        }
        let col_count = if self.show_only_keys {
            t.columns
                .iter()
                .filter(|c| {
                    c.is_primary_key || t.foreign_keys.iter().any(|fk| fk.from_column == c.name)
                })
                .count()
                .max(1)
        } else {
            t.columns.len().clamp(1, 18)
        };
        CARD_HEADER_H + (col_count as f32) * CARD_ROW_H + CARD_PAD_BOTTOM
    }

    /// Arrange all nodes into non-overlapping connected components + isolated grid.
    pub fn auto_layout(&mut self, schema: &DatabaseSchema) {
        let n = self.nodes.len();
        if n == 0 {
            return;
        }

        let table_refs: Vec<Option<&TableInfo>> = self
            .nodes
            .iter()
            .map(|node| schema.tables.iter().find(|t| node.matches_table(t)))
            .collect();
        let all_tables: Vec<&TableInfo> = table_refs.iter().flatten().copied().collect();

        // Build undirected adjacency and incoming-FK count (to pick good roots).
        let mut adj: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); n];
        let mut in_degree: Vec<usize> = vec![0; n];
        let mut key_to_node: HashMap<String, usize> = HashMap::with_capacity(n);
        for (i, node) in self.nodes.iter().enumerate() {
            key_to_node.insert(node.key(), i);
        }

        for (i, t_opt) in table_refs.iter().enumerate() {
            let Some(t) = t_opt else { continue };
            for fk in &t.foreign_keys {
                if let Some(target_table_idx) = resolve_fk_target(
                    &all_tables,
                    t.schema.as_deref(),
                    fk.to_schema.as_deref(),
                    &fk.to_table,
                ) {
                    let target_key = table_key(
                        all_tables[target_table_idx].schema.as_deref(),
                        &all_tables[target_table_idx].name,
                    );
                    if let Some(&j) = key_to_node.get(&target_key)
                        && i != j
                    {
                        adj[i].insert(j);
                        adj[j].insert(i);
                        in_degree[j] += 1;
                    }
                }
            }
        }

        // Find connected components.
        let mut visited = vec![false; n];
        let mut connected_comps: Vec<Vec<usize>> = Vec::new();
        let mut isolated: Vec<usize> = Vec::new();

        for start in 0..n {
            if visited[start] {
                continue;
            }
            visited[start] = true;
            if adj[start].is_empty() {
                isolated.push(start);
                continue;
            }
            let mut comp = Vec::new();
            let mut q = VecDeque::new();
            q.push_back(start);
            while let Some(u) = q.pop_front() {
                comp.push(u);
                for &v in &adj[u] {
                    if !visited[v] {
                        visited[v] = true;
                        q.push_back(v);
                    }
                }
            }
            connected_comps.push(comp);
        }

        // Largest connected components first.
        connected_comps.sort_by(|a, b| b.len().cmp(&a.len()));

        let mut cursor_y = MARGIN;

        for comp in connected_comps {
            // Pick root with highest in-degree (most referenced), tie-broken by total degree.
            let root = *comp
                .iter()
                .max_by_key(|&&idx| (in_degree[idx], adj[idx].len()))
                .unwrap();

            let mut layer_of: HashMap<usize, usize> = HashMap::new();
            let mut layers: Vec<Vec<usize>> = Vec::new();
            let mut q = VecDeque::new();
            layer_of.insert(root, 0);
            q.push_back(root);
            while let Some(u) = q.pop_front() {
                let l = layer_of[&u];
                if layers.len() <= l {
                    layers.resize_with(l + 1, Vec::new);
                }
                layers[l].push(u);
                for &v in &adj[u] {
                    if !layer_of.contains_key(&v) {
                        layer_of.insert(v, l + 1);
                        q.push_back(v);
                    }
                }
            }

            let mut comp_max_y = cursor_y;
            for (col_idx, layer) in layers.iter().enumerate() {
                let x = MARGIN + (col_idx as f32) * (DEFAULT_CARD_WIDTH + H_GAP);
                let mut y = cursor_y;
                for &node_idx in layer {
                    let h = self.estimated_card_height(&self.nodes[node_idx], table_refs[node_idx]);
                    self.nodes[node_idx].x = x;
                    self.nodes[node_idx].y = y;
                    y += h + V_GAP;
                }
                comp_max_y = comp_max_y.max(y);
            }
            cursor_y = comp_max_y + V_GAP * 0.5;
        }

        // Lay out isolated tables in a neat grid below connected components.
        if !isolated.is_empty() {
            let cols = (isolated.len() as f32).sqrt().ceil().max(1.0) as usize;
            let cols = cols.clamp(1, 5);
            let mut row_y = cursor_y;
            for chunk in isolated.chunks(cols) {
                let mut max_row_h = 0.0_f32;
                for (col_idx, &node_idx) in chunk.iter().enumerate() {
                    let h = self.estimated_card_height(&self.nodes[node_idx], table_refs[node_idx]);
                    self.nodes[node_idx].x = MARGIN + (col_idx as f32) * (DEFAULT_CARD_WIDTH + H_GAP * 0.6);
                    self.nodes[node_idx].y = row_y;
                    max_row_h = max_row_h.max(h);
                }
                row_y += max_row_h + V_GAP;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ColumnInfo, ForeignKeyInfo};

    fn make_table(name: &str, fks: Vec<(&str, &str, &str)>) -> TableInfo {
        TableInfo {
            schema: None,
            name: name.to_string(),
            is_view: false,
            columns: vec![
                ColumnInfo {
                    name: "id".to_string(),
                    data_type: "INTEGER".to_string(),
                    nullable: false,
                    is_primary_key: true,
                    default_value: None,
                },
                ColumnInfo {
                    name: "name".to_string(),
                    data_type: "TEXT".to_string(),
                    nullable: false,
                    is_primary_key: false,
                    default_value: None,
                },
            ],
            foreign_keys: fks
                .into_iter()
                .map(|(from_col, to_tbl, to_col)| ForeignKeyInfo {
                    name: String::new(),
                    from_column: from_col.to_string(),
                    to_schema: None,
                    to_table: to_tbl.to_string(),
                    to_column: to_col.to_string(),
                })
                .collect(),
            indexes: Vec::new(),
        }
    }

    #[test]
    fn auto_layout_places_nodes_without_overlap() {
        let schema = DatabaseSchema {
            tables: vec![
                make_table("customers", vec![]),
                make_table("orders", vec![("customer_id", "customers", "id")]),
                make_table("order_items", vec![("order_id", "orders", "id")]),
                make_table("audit_log", vec![]),
            ],
            routines: vec![],
        };

        let diagram = ErDiagram::from_schema(&schema, None);
        assert_eq!(diagram.nodes.len(), 4);

        // Verify no two node bounding boxes overlap.
        for i in 0..diagram.nodes.len() {
            let a = &diagram.nodes[i];
            let ta = schema.tables.iter().find(|t| a.matches_table(t));
            let ha = diagram.estimated_card_height(a, ta);
            for j in (i + 1)..diagram.nodes.len() {
                let b = &diagram.nodes[j];
                let tb = schema.tables.iter().find(|t| b.matches_table(t));
                let hb = diagram.estimated_card_height(b, tb);
                let overlap_x = a.x < b.x + b.width && a.x + a.width > b.x;
                let overlap_y = a.y < b.y + hb && a.y + ha > b.y;
                assert!(
                    !(overlap_x && overlap_y),
                    "Nodes {} and {} overlap!",
                    a.name,
                    b.name
                );
            }
        }
    }

    #[test]
    fn sync_schema_preserves_existing_positions() {
        let mut schema = DatabaseSchema {
            tables: vec![make_table("customers", vec![])],
            routines: vec![],
        };
        let mut diagram = ErDiagram::from_schema(&schema, None);
        diagram.nodes[0].x = 500.0;
        diagram.nodes[0].y = 350.0;

        schema.tables.push(make_table("orders", vec![]));
        diagram.sync_schema(&schema);

        assert_eq!(diagram.nodes.len(), 2);
        let cust = diagram.nodes.iter().find(|n| n.name == "customers").unwrap();
        assert_eq!(cust.x, 500.0);
        assert_eq!(cust.y, 350.0);
    }
}
