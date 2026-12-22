//! Workspace session persistence (%APPDATA%\NightDB\workspace.json):
//! open databases, tabs, active tab, sidebar/panel layout, and window geometry.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;

use egui::vec2;
use nightdb_core::er_diagram::ErDiagram;
use nightdb_core::model::{SortSpec, TableInfo};
use nightdb_core::query_designer::QueryDesignerState;
use nightdb_core::search::SearchScope;
use serde::{Deserialize, Serialize};

use crate::NightDbApp;
use crate::config;
use crate::grid::GridLayoutSnapshot;
use crate::mongo_view::{MongoViewMode, MongoViewState};
use crate::state::{
    DesignerSubTab, ErDiagramTab, QueryDesignerTab, QueryTab, SessionKey, TableTab, TableView,
    WorkspaceTab,
};
use crate::tabs::TabGroupSide;
use crate::theme::TabColor;

const WORKSPACE_FILE: &str = "workspace.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkspaceSnapshot {
    pub version: u32,
    pub open_sessions: Vec<SessionKey>,
    pub selected_db: Option<SessionKey>,
    pub expanded_nodes: Vec<SessionKey>,
    pub tabs: Vec<SavedTab>,
    pub active_tab: Option<usize>,
    pub query_count: u32,
    pub show_sidebar: bool,
    pub sidebar_objects_side: bool,
    pub show_objects_sidebar: bool,
    pub show_table_panel: bool,
    pub show_sql_log: bool,
    /// Top bar visibility, toggled by F11.
    pub show_top_bar: bool,
    pub inspector_open: bool,
    pub sidebar_split_ratio: f32,
    pub sidebar_connections_open: bool,
    pub sidebar_objects_open: bool,
    pub window_size: Option<[f32; 2]>,
    pub window_pos: Option<[f32; 2]>,
    pub window_maximized: bool,
    #[serde(default)]
    pub split_open: bool,
    #[serde(default = "default_split_ratio")]
    pub split_ratio: f32,
    #[serde(default)]
    pub focused_right: bool,
    #[serde(default)]
    pub right_tab_indices: Vec<usize>,
    #[serde(default)]
    pub secondary_active_tab: Option<usize>,
    /// Search box of the Connections pane.
    pub conn_search: String,
    /// Search box of the Objects pane.
    pub object_search: String,
    /// Names / Columns / Code chips of the Objects search.
    pub search_scope: Option<[bool; 3]>,
}

/// Filters of a MongoDB result view.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedMongoFilters {
    pub search: String,
    pub json_search: String,
    pub column_filters: BTreeMap<String, String>,
}

impl SavedMongoFilters {
    fn capture(view: &MongoViewState) -> Self {
        Self {
            search: view.search.clone(),
            json_search: view.json_search.clone(),
            column_filters: view.column_filters.clone().into_iter().collect(),
        }
    }

    fn restore(self, view: &mut MongoViewState) {
        view.search = self.search;
        view.json_search = self.json_search;
        view.column_filters = self.column_filters.into_iter().collect();
    }
}

fn default_split_ratio() -> f32 {
    0.5
}

impl Default for WorkspaceSnapshot {
    fn default() -> Self {
        Self {
            version: 1,
            open_sessions: Vec::new(),
            selected_db: None,
            expanded_nodes: Vec::new(),
            tabs: Vec::new(),
            active_tab: None,
            query_count: 0,
            show_sidebar: true,
            sidebar_objects_side: false,
            show_objects_sidebar: true,
            show_table_panel: true,
            show_sql_log: false,
            show_top_bar: true,
            inspector_open: false,
            sidebar_split_ratio: 0.42,
            sidebar_connections_open: true,
            sidebar_objects_open: true,
            window_size: None,
            window_pos: None,
            window_maximized: false,
            split_open: false,
            split_ratio: 0.5,
            focused_right: false,
            right_tab_indices: Vec::new(),
            secondary_active_tab: None,
            conn_search: String::new(),
            object_search: String::new(),
            search_scope: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum SavedTab {
    Table {
        key: SessionKey,
        table: TableInfo,
        view: TableView,
        pinned: bool,
        #[serde(default)]
        preview: bool,
        color: TabColor,
        #[serde(default)]
        filters: HashMap<String, String>,
        #[serde(default)]
        search: String,
        #[serde(default)]
        panel_filters: Vec<String>,
        #[serde(default)]
        sorts: Vec<SortSpec>,
        #[serde(default)]
        grid_layout: Option<GridLayoutSnapshot>,
        #[serde(default)]
        mongo_mode: Option<String>,
        #[serde(default)]
        mongo_page_size: Option<usize>,
        #[serde(default)]
        mongo_filters: SavedMongoFilters,
        /// Search box of the columns list in the table panel.
        #[serde(default)]
        panel_search: String,
    },
    Query {
        key: SessionKey,
        title: String,
        sql: String,
        #[serde(default)]
        file: Option<PathBuf>,
        pinned: bool,
        #[serde(default)]
        preview: bool,
        color: TabColor,
        editor_height: f32,
        #[serde(default)]
        selection: Option<(usize, usize)>,
        #[serde(default = "default_true")]
        console_pretty: bool,
        #[serde(default)]
        mongo_mode: Option<String>,
        #[serde(default)]
        mongo_page_size: Option<usize>,
        #[serde(default)]
        mongo_filters: SavedMongoFilters,
    },
    QueryDesigner {
        key: SessionKey,
        title: String,
        pinned: bool,
        #[serde(default)]
        preview: bool,
        color: TabColor,
        designer: QueryDesignerState,
        sub_tab: DesignerSubTab,
        #[serde(default)]
        column_filter: String,
        canvas_pan: [f32; 2],
        zoom: f32,
        split_ratio: f32,
    },
    ErDiagram {
        key: SessionKey,
        title: String,
        pinned: bool,
        #[serde(default)]
        preview: bool,
        color: TabColor,
        diagram: ErDiagram,
        canvas_pan: [f32; 2],
        zoom: f32,
    },
}

fn default_true() -> bool {
    true
}

pub fn load_workspace() -> Option<WorkspaceSnapshot> {
    config::read(WORKSPACE_FILE)
}

pub fn save_workspace_snapshot(snapshot: &WorkspaceSnapshot) {
    if let Ok(json) = serde_json::to_string_pretty(snapshot) {
        let _ = config::write(WORKSPACE_FILE, &json);
    }
}

impl NightDbApp {
    pub fn capture_workspace(&self) -> WorkspaceSnapshot {
        let (window_size, window_pos, window_maximized) = self.ctx.input(|i| {
            let vp = i.viewport();
            let size = vp
                .inner_rect
                .map(|r| [r.width().max(400.0), r.height().max(300.0)]);
            let pos = vp.outer_rect.map(|r| [r.min.x, r.min.y]);
            let maximized = vp.maximized.unwrap_or(false);
            (size, pos, maximized)
        });

        let mut open_sessions: Vec<SessionKey> = self.sessions.keys().cloned().collect();
        open_sessions.sort_by(|a, b| (&a.conn_id, &a.database).cmp(&(&b.conn_id, &b.database)));

        let mut expanded_nodes = self.sidebar.expanded_keys();
        expanded_nodes.sort_by(|a, b| (&a.conn_id, &a.database).cmp(&(&b.conn_id, &b.database)));

        let tabs: Vec<SavedTab> = self
            .tabs
            .iter()
            .filter_map(|tab| match tab {
                WorkspaceTab::Table(t) => Some(SavedTab::Table {
                    key: t.target.key.clone(),
                    table: t.table.clone(),
                    view: t.view,
                    pinned: t.pinned,
                    preview: t.preview,
                    color: t.color,
                    filters: t.filters.clone(),
                    search: t.search.clone(),
                    panel_filters: t.panel_filters.clone(),
                    sorts: t.sorts.clone(),
                    grid_layout: Some(t.grid.snapshot_layout()),
                    mongo_mode: Some(t.mongo_view.mode.as_pref().to_string()),
                    mongo_page_size: Some(t.mongo_view.page_size),
                    mongo_filters: SavedMongoFilters::capture(&t.mongo_view),
                    panel_search: t.panel.search.clone(),
                }),
                WorkspaceTab::Query(q) => Some(SavedTab::Query {
                    key: q.target.key.clone(),
                    title: q.title.clone(),
                    sql: q.sql.clone(),
                    file: q.file.clone(),
                    pinned: q.pinned,
                    preview: q.preview,
                    color: q.color,
                    editor_height: q.editor_height,
                    selection: q.selection,
                    console_pretty: q.console_pretty,
                    mongo_mode: Some(q.mongo_view.mode.as_pref().to_string()),
                    mongo_page_size: Some(q.mongo_view.page_size),
                    mongo_filters: SavedMongoFilters::capture(&q.mongo_view),
                }),
                WorkspaceTab::QueryDesigner(d) => Some(SavedTab::QueryDesigner {
                    key: d.target.key.clone(),
                    title: d.title.clone(),
                    pinned: d.pinned,
                    preview: d.preview,
                    color: d.color,
                    designer: d.designer.clone(),
                    sub_tab: d.sub_tab,
                    column_filter: d.column_filter.clone(),
                    canvas_pan: [d.canvas_pan.x, d.canvas_pan.y],
                    zoom: d.zoom,
                    split_ratio: d.split_ratio,
                }),
                WorkspaceTab::ErDiagram(e) => Some(SavedTab::ErDiagram {
                    key: e.target.key.clone(),
                    title: e.title.clone(),
                    pinned: e.pinned,
                    preview: e.preview,
                    color: e.color,
                    diagram: e.diagram.clone(),
                    canvas_pan: [e.canvas_pan.x, e.canvas_pan.y],
                    zoom: e.zoom,
                }),
                WorkspaceTab::Mcp(_) => None,
            })
            .collect();

        let active_tab = self
            .active_tab
            .and_then(|id| self.tabs.iter().position(|t| t.id() == id));
        let secondary_active_tab = self
            .tab_manager
            .secondary_active_tab
            .and_then(|id| self.tabs.iter().position(|t| t.id() == id));
        let right_tab_indices: Vec<usize> = self
            .tabs
            .iter()
            .enumerate()
            .filter(|(_, t)| self.tab_manager.right_tabs.contains(&t.id()))
            .map(|(i, _)| i)
            .collect();

        WorkspaceSnapshot {
            version: 1,
            open_sessions,
            selected_db: self.sidebar.selected_source.clone(),
            expanded_nodes,
            tabs,
            active_tab,
            query_count: self.query_count,
            show_sidebar: self.show_sidebar,
            sidebar_objects_side: self.sidebar_objects_side,
            show_objects_sidebar: self.show_objects_sidebar,
            show_table_panel: self.show_table_panel,
            show_sql_log: self.show_sql_log,
            show_top_bar: self.show_top_bar,
            inspector_open: self.inspector.open,
            sidebar_split_ratio: self.sidebar.split_ratio(),
            sidebar_connections_open: self.sidebar.connections_open,
            sidebar_objects_open: self.sidebar.objects_open,
            window_size,
            window_pos,
            window_maximized,
            split_open: self.tab_manager.split_open,
            split_ratio: self.tab_manager.split_ratio,
            focused_right: self.tab_manager.focused_group == TabGroupSide::Right,
            right_tab_indices,
            secondary_active_tab,
            conn_search: self.sidebar.conn_search.clone(),
            object_search: self.sidebar.search.clone(),
            search_scope: Some({
                let s = self.sidebar.scope();
                [s.names, s.columns, s.code]
            }),
        }
    }

    pub fn save_workspace(&self) {
        let snapshot = self.capture_workspace();
        save_workspace_snapshot(&snapshot);
    }

    pub fn save_workspace_if_changed(&mut self) {
        let snapshot = self.capture_workspace();
        if let Ok(json) = serde_json::to_string_pretty(&snapshot)
            && json != self.last_workspace_json
        {
            if config::write(WORKSPACE_FILE, &json).is_ok() {
                self.last_workspace_json = json;
            }
        }
    }

    pub fn restore_workspace(&mut self, snapshot: WorkspaceSnapshot) {
        self.show_sidebar = snapshot.show_sidebar;
        self.sidebar_objects_side = snapshot.sidebar_objects_side;
        self.show_objects_sidebar = snapshot.show_objects_sidebar;
        self.show_table_panel = snapshot.show_table_panel;
        self.show_sql_log = snapshot.show_sql_log;
        self.show_top_bar = snapshot.show_top_bar;
        self.inspector.open = snapshot.inspector_open;
        self.sidebar.connections_open = snapshot.sidebar_connections_open;
        self.sidebar.objects_open = snapshot.sidebar_objects_open;
        self.sidebar.set_split_ratio(snapshot.sidebar_split_ratio);
        self.query_count = snapshot.query_count;
        self.sidebar.conn_search = snapshot.conn_search;
        self.sidebar.search = snapshot.object_search;
        if let Some([names, columns, code]) = snapshot.search_scope {
            self.sidebar.set_scope(SearchScope {
                names,
                columns,
                code,
            });
        }

        let mut needed_sessions: Vec<SessionKey> = Vec::new();
        let mut seen: HashSet<SessionKey> = HashSet::new();
        let mut push_key = |key: &SessionKey| {
            if self.config(&key.conn_id).is_some() && seen.insert(key.clone()) {
                needed_sessions.push(key.clone());
            }
        };

        for key in &snapshot.open_sessions {
            push_key(key);
        }
        if let Some(sel) = &snapshot.selected_db {
            push_key(sel);
        }
        for tab in &snapshot.tabs {
            let key = match tab {
                SavedTab::Table { key, .. }
                | SavedTab::Query { key, .. }
                | SavedTab::QueryDesigner { key, .. }
                | SavedTab::ErDiagram { key, .. } => key,
            };
            push_key(key);
        }

        // Connect base connections (empty database) before specific databases so
        // drivers like Mongo can reuse the base client.
        needed_sessions.sort_by_key(|k| !k.database.is_empty());
        for key in needed_sessions {
            if !self.sessions.contains_key(&key) {
                self.connect(key);
            }
        }

        let valid_expanded: Vec<SessionKey> = snapshot
            .expanded_nodes
            .into_iter()
            .filter(|k| self.config(&k.conn_id).is_some())
            .collect();
        self.sidebar.set_expanded_keys(valid_expanded);
        self.sidebar.selected_source = snapshot
            .selected_db
            .filter(|k| self.config(&k.conn_id).is_some());

        let mut restored_ids: Vec<Option<u64>> = Vec::with_capacity(snapshot.tabs.len());
        for saved in snapshot.tabs {
            let id = match saved {
                SavedTab::Table {
                    key,
                    table,
                    view,
                    pinned,
                    preview,
                    color,
                    filters,
                    search,
                    panel_filters,
                    sorts,
                    grid_layout,
                    mongo_mode,
                    mongo_page_size,
                    mongo_filters,
                    panel_search,
                } => {
                    let Some(target) = self.target(&key) else {
                        restored_ids.push(None);
                        continue;
                    };
                    let id = self.next_id();
                    let mut tab = TableTab::new(id, target, table);
                    tab.view = view;
                    tab.pinned = pinned;
                    tab.preview = preview && !pinned;
                    tab.color = color;
                    tab.filters = filters;
                    tab.search = search;
                    tab.panel_filters = panel_filters;
                    tab.sorts = sorts;
                    tab.panel.search = panel_search;
                    mongo_filters.restore(&mut tab.mongo_view);
                    if let Some(layout) = grid_layout {
                        tab.grid.restore_layout(layout);
                    }
                    if let Some(mode) = mongo_mode {
                        tab.mongo_view.mode = MongoViewMode::from_pref(&mode);
                    }
                    if let Some(ps) = mongo_page_size {
                        tab.mongo_view.page_size = match ps {
                            0 => 0,
                            100 => 100,
                            500 => 500,
                            _ => 50,
                        };
                    }
                    self.tabs.push(WorkspaceTab::Table(Box::new(tab)));
                    self.reload(id, false);
                    Some(id)
                }
                SavedTab::Query {
                    key,
                    title,
                    sql,
                    file,
                    pinned,
                    preview,
                    color,
                    editor_height,
                    selection,
                    console_pretty,
                    mongo_mode,
                    mongo_page_size,
                    mongo_filters,
                } => {
                    let Some(target) = self.target(&key) else {
                        restored_ids.push(None);
                        continue;
                    };
                    let id = self.next_id();
                    let mut tab = QueryTab::new(id, target, title, sql);
                    tab.file = file;
                    tab.pinned = pinned;
                    tab.preview = preview && !pinned;
                    tab.color = color;
                    tab.editor_height = editor_height.clamp(80.0, 900.0);
                    tab.selection = selection;
                    tab.console_pretty = console_pretty;
                    mongo_filters.restore(&mut tab.mongo_view);
                    if let Some(mode) = mongo_mode {
                        tab.mongo_view.mode = MongoViewMode::from_pref(&mode);
                    }
                    if let Some(ps) = mongo_page_size {
                        tab.mongo_view.page_size = match ps {
                            0 => 0,
                            100 => 100,
                            500 => 500,
                            _ => 50,
                        };
                    }
                    self.tabs.push(WorkspaceTab::Query(Box::new(tab)));
                    Some(id)
                }
                SavedTab::QueryDesigner {
                    key,
                    title,
                    pinned,
                    preview,
                    color,
                    designer,
                    sub_tab,
                    column_filter,
                    canvas_pan,
                    zoom,
                    split_ratio,
                } => {
                    let Some(target) = self.target(&key) else {
                        restored_ids.push(None);
                        continue;
                    };
                    let id = self.next_id();
                    let mut tab = QueryDesignerTab::new(id, target, title);
                    tab.pinned = pinned;
                    tab.preview = preview && !pinned;
                    tab.color = color;
                    tab.designer = designer;
                    tab.sub_tab = sub_tab;
                    tab.column_filter = column_filter;
                    tab.canvas_pan = vec2(canvas_pan[0], canvas_pan[1]);
                    tab.zoom = zoom.clamp(0.25, 3.0);
                    tab.split_ratio = split_ratio.clamp(0.15, 0.85);
                    self.tabs
                        .push(WorkspaceTab::QueryDesigner(Box::new(tab)));
                    Some(id)
                }
                SavedTab::ErDiagram {
                    key,
                    title,
                    pinned,
                    preview,
                    color,
                    diagram,
                    canvas_pan,
                    zoom,
                } => {
                    let Some(target) = self.target(&key) else {
                        restored_ids.push(None);
                        continue;
                    };
                    let id = self.next_id();
                    let tab = ErDiagramTab {
                        id,
                        target,
                        title,
                        pinned,
                        preview: preview && !pinned,
                        color,
                        diagram,
                        canvas_pan: vec2(canvas_pan[0], canvas_pan[1]),
                        zoom: zoom.clamp(0.2, 3.0),
                        fit_pending: false,
                    };
                    self.tabs.push(WorkspaceTab::ErDiagram(Box::new(tab)));
                    Some(id)
                }
            };
            restored_ids.push(id);
        }

        self.active_tab = snapshot
            .active_tab
            .and_then(|idx| restored_ids.get(idx).copied().flatten())
            .or_else(|| self.tabs.last().map(|t| t.id()));
        self.tab_manager.split_open = snapshot.split_open;
        self.tab_manager.split_ratio = snapshot.split_ratio.clamp(0.2, 0.8);
        self.tab_manager.focused_group = if snapshot.focused_right {
            TabGroupSide::Right
        } else {
            TabGroupSide::Left
        };
        self.tab_manager.right_tabs = snapshot
            .right_tab_indices
            .iter()
            .filter_map(|&idx| restored_ids.get(idx).copied().flatten())
            .collect();
        self.tab_manager.secondary_active_tab = snapshot
            .secondary_active_tab
            .and_then(|idx| restored_ids.get(idx).copied().flatten());
        self.tab_manager
            .reconcile_groups(&self.tabs, &mut self.active_tab);
        if self.active_tab.is_some() {
            self.tab_manager.scroll_to_active_tab = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nightdb_core::model::{SortDir, TableInfo};

    #[test]
    fn workspace_snapshot_roundtrip() {
        let key = SessionKey {
            conn_id: "c1".to_string(),
            database: "appdb".to_string(),
        };
        let mut filters = HashMap::new();
        filters.insert("status".to_string(), "=active".to_string());
        let snap = WorkspaceSnapshot {
            version: 1,
            open_sessions: vec![key.clone()],
            selected_db: Some(key.clone()),
            expanded_nodes: vec![key.clone()],
            tabs: vec![
                SavedTab::Table {
                    key: key.clone(),
                    table: TableInfo {
                        name: "users".to_string(),
                        ..Default::default()
                    },
                    view: TableView::Data,
                    pinned: true,
                    preview: false,
                    color: TabColor::Blue,
                    filters,
                    search: "alice".to_string(),
                    panel_filters: vec!["status".to_string()],
                    sorts: vec![SortSpec {
                        column: "id".to_string(),
                        dir: SortDir::Desc,
                    }],
                    grid_layout: Some(GridLayoutSnapshot {
                        signature: vec!["id".to_string(), "status".to_string()],
                        order: vec![1, 0],
                        hidden: vec![false, false],
                        widths: vec![80.0, 140.0],
                        pinned: vec![0],
                    }),
                    mongo_mode: None,
                    mongo_page_size: None,
                    mongo_filters: SavedMongoFilters::default(),
                    panel_search: "stat".to_string(),
                },
                SavedTab::Query {
                    key: key.clone(),
                    title: "My Query".to_string(),
                    sql: "SELECT * FROM users;".to_string(),
                    file: None,
                    pinned: false,
                    preview: false,
                    color: TabColor::Green,
                    editor_height: 240.0,
                    selection: Some((7, 12)),
                    console_pretty: true,
                    mongo_mode: None,
                    mongo_page_size: None,
                    mongo_filters: SavedMongoFilters {
                        column_filters: BTreeMap::from([("state".into(), "=1".into())]),
                        ..Default::default()
                    },
                },
                SavedTab::QueryDesigner {
                    key: key.clone(),
                    title: "Design #1".to_string(),
                    pinned: false,
                    preview: false,
                    color: TabColor::None,
                    designer: QueryDesignerState::default(),
                    sub_tab: DesignerSubTab::Sql,
                    column_filter: "email".to_string(),
                    canvas_pan: [12.5, -4.0],
                    zoom: 1.25,
                    split_ratio: 0.6,
                },
                SavedTab::ErDiagram {
                    key,
                    title: "ER: appdb".to_string(),
                    pinned: false,
                    preview: false,
                    color: TabColor::Amber,
                    diagram: ErDiagram::default(),
                    canvas_pan: [-20.0, 30.0],
                    zoom: 0.9,
                },
            ],
            active_tab: Some(1),
            query_count: 3,
            show_sidebar: true,
            sidebar_objects_side: true,
            show_objects_sidebar: false,
            show_table_panel: false,
            show_sql_log: true,
            show_top_bar: false,
            inspector_open: true,
            sidebar_split_ratio: 0.5,
            sidebar_connections_open: true,
            sidebar_objects_open: false,
            window_size: Some([1280.0, 800.0]),
            window_pos: Some([100.0, 50.0]),
            window_maximized: false,
            conn_search: "avecz plann".to_string(),
            object_search: "state".to_string(),
            search_scope: Some([true, false, false]),
            ..Default::default()
        };

        let json = serde_json::to_string_pretty(&snap).expect("serialize");
        let parsed: WorkspaceSnapshot = serde_json::from_str(&json).expect("deserialize");

        assert_eq!(parsed.open_sessions.len(), 1);
        assert_eq!(parsed.selected_db, snap.selected_db);
        assert_eq!(parsed.tabs.len(), 4);
        assert_eq!(parsed.active_tab, Some(1));
        assert_eq!(parsed.window_size, Some([1280.0, 800.0]));
        assert_eq!(parsed.window_pos, Some([100.0, 50.0]));
        assert!(!parsed.show_table_panel);
        assert!(parsed.sidebar_objects_side);
        assert!(!parsed.show_objects_sidebar);
        assert!(parsed.show_sql_log);
        assert!(!parsed.show_top_bar);
        assert!(parsed.inspector_open);
        assert_eq!(parsed.conn_search, "avecz plann");
        assert_eq!(parsed.object_search, "state");
        assert_eq!(parsed.search_scope, Some([true, false, false]));
        assert!(matches!(
            &parsed.tabs[1],
            SavedTab::Query { mongo_filters, .. } if mongo_filters.column_filters["state"] == "=1"
        ));
    }
}
