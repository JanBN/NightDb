//! Background database work and the handling of its results.
use std::time::Instant;

use nightdb_core::changes::{RowChange, cascade_paths, preview_sql};
use nightdb_core::driver::{DbError, DbResult, ScriptProgress, ScriptProgressSink};
use nightdb_core::export::{ExportFormat, export};
use nightdb_core::model::{ColumnInfo, ConnectionConfig, DbKind, QueryResult, TableInfo};
use nightdb_drivers::create_driver;
use rust_i18n::t;

use crate::state::*;
use crate::tabs::TabGroupSide;
use crate::{Confirm, Review, NightDbApp};

const LOG_LIMIT: usize = 500;
const EXPORT_CHUNK: u64 = 20_000;

impl NightDbApp {
    /// Run a future on the database runtime and deliver its event to the UI.
    fn spawn(&self, work: impl std::future::Future<Output = AppEvent> + Send + 'static) {
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.rt.spawn(async move {
            let _ = tx.send(work.await);
            ctx.request_repaint();
        });
    }

    pub fn config(&self, conn_id: &str) -> Option<&ConnectionConfig> {
        self.connections.iter().find(|c| c.id == conn_id)
    }

    /// Connection configuration with any session-only (unsaved) passwords filled in.
    pub fn resolved_config(&self, conn_id: &str) -> Option<ConnectionConfig> {
        let mut config = self.config(conn_id)?.clone();
        if (config.password.is_empty() || config.prompt_password)
            && let Some(pw) = self.runtime_passwords.get(conn_id)
        {
            config.password = pw.clone();
        }
        if config.ssh.enabled
            && config.ssh.auth_method == nightdb_core::model::SshAuthMethod::Password
            && config.ssh.password.is_empty()
            && let Some(pw) = self.runtime_ssh_passwords.get(conn_id)
        {
            config.ssh.password = pw.clone();
        }
        Some(config)
    }

    fn open_password_prompt(
        &mut self,
        key: SessionKey,
        need_db_password: bool,
        need_ssh_password: bool,
        error_message: Option<String>,
    ) {
        let Some(cfg) = self.config(&key.conn_id).cloned() else {
            return;
        };
        if !need_db_password && !need_ssh_password {
            return;
        }
        self.password_prompt = Some(crate::dialogs::PasswordPromptDialog {
            key,
            conn_name: cfg.name,
            kind: cfg.kind,
            host: cfg.host,
            username: cfg.username,
            need_db_password,
            need_ssh_password,
            db_password: String::new(),
            ssh_password: String::new(),
            show_db_password: false,
            show_ssh_password: false,
            save_password: false,
            error_message,
            ssh_host: cfg.ssh.host,
            ssh_username: cfg.ssh.username,
        });
    }

    /// Open (or re-read) one database of a connection.
    pub fn connect(&mut self, key: SessionKey) {
        let Some(mut config) = self.resolved_config(&key.conn_id) else {
            return;
        };
        let need_db_pw = config.kind != DbKind::Sqlite
            && config.prompt_password
            && config.password.is_empty();
        let need_ssh_pw = config.ssh.enabled
            && config.ssh.auth_method == nightdb_core::model::SshAuthMethod::Password
            && config.ssh.password.is_empty()
            && config.prompt_password;
        if need_db_pw || need_ssh_pw {
            if self.password_prompt.is_none() {
                self.open_password_prompt(key, need_db_pw, need_ssh_pw, None);
            }
            return;
        }
        if !key.database.is_empty() {
            config.database = key.database.clone();
        }
        let reused_mongo = if config.kind == DbKind::Mongo && !key.database.is_empty() {
            let base_key = SessionKey {
                conn_id: key.conn_id.clone(),
                database: String::new(),
            };
            self.sessions.get(&base_key).and_then(|s| {
                s.driver
                    .as_any()
                    .and_then(|a| a.downcast_ref::<nightdb_drivers::mongo::MongoDriver>())
                    .map(|m| {
                        std::sync::Arc::new(m.with_database(&key.database))
                            as std::sync::Arc<dyn nightdb_core::driver::DbDriver>
                    })
            })
        } else {
            None
        };
        let driver = if let Some(d) = reused_mongo {
            d
        } else {
            match create_driver(&config) {
                Ok(d) => d,
                Err(e) => {
                    self.toast(true, e.to_string());
                    return;
                }
            }
        };
        let list_databases = key.database.is_empty();
        if list_databases
            && let Some(c) = self.connections.iter_mut().find(|c| c.id == key.conn_id)
        {
            c.last_connected_at = Some(chrono::Utc::now().timestamp());
            c.connect_count = c.connect_count.saturating_add(1);
            self.save_connections();
        }
        let previous = self.sessions.remove(&key);
        let (schema, databases) =
            previous.map_or_else(Default::default, |s| (s.schema, s.databases));
        self.sessions.insert(
            key.clone(),
            Session {
                status: SessionStatus::Connecting,
                driver: driver.clone(),
                schema,
                databases,
            },
        );
        self.sidebar.expand(key.clone());
        self.spawn(async move {
            match driver.list_schema().await {
                Ok(schema) => {
                    let (databases, database_sizes) = if list_databases {
                        let dbs = driver.list_databases().await.unwrap_or_default();
                        let sizes = if dbs.is_empty() {
                            std::collections::HashMap::new()
                        } else {
                            driver.list_database_sizes().await.unwrap_or_default()
                        };
                        (dbs, sizes)
                    } else {
                        (Vec::new(), std::collections::HashMap::new())
                    };
                    AppEvent::SessionReady {
                        key,
                        driver,
                        schema,
                        databases,
                        database_sizes,
                    }
                }
                Err(e) => AppEvent::SessionFailed {
                    key,
                    error: e.to_string(),
                },
            }
        });
    }

    pub fn disconnect(&mut self, conn_id: &str) {
        self.sessions.retain(|k, _| k.conn_id != conn_id);
        self.runtime_passwords.remove(conn_id);
        self.runtime_ssh_passwords.remove(conn_id);
    }

    pub fn test_connection(&mut self, config: ConnectionConfig) {
        self.spawn(async move {
            let result = match create_driver(&config) {
                Ok(driver) => driver
                    .list_schema()
                    .await
                    .map(|s| format!("Connected. {} tables and views.", s.tables.len()))
                    .map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            };
            AppEvent::Tested(result)
        });
    }

    /// Session driver for `key`; connects first when needed.
    pub fn target(&mut self, key: &SessionKey) -> Option<Target> {
        if !self.sessions.contains_key(key) {
            self.connect(key.clone());
        }
        let config = self.config(&key.conn_id)?;
        let (kind, read_only) = (config.kind, config.read_only);
        let driver = self.sessions.get(key)?.driver.clone();
        Some(Target {
            key: key.clone(),
            driver,
            kind,
            read_only,
        })
    }

    pub(crate) fn next_id(&mut self) -> u64 {
        self.next_tab_id += 1;
        self.next_tab_id
    }

    fn push_tab_or_replace_preview(&mut self, mut tab: WorkspaceTab, preview: bool) {
        tab.set_preview(preview);
        let new_id = tab.id();
        let focused = self.tab_manager.focused_group;
        if preview
            && let Some(idx) = self
                .tabs
                .iter()
                .position(|t| t.preview() && !t.pinned() && self.tab_manager.group_of(t.id()) == focused)
        {
            let old_id = self.tabs[idx].id();
            self.tab_manager.right_tabs.remove(&old_id);
            self.tabs[idx] = tab;
        } else {
            self.tabs.push(tab);
        }
        if self.tab_manager.split_open && focused == TabGroupSide::Right {
            self.tab_manager.right_tabs.insert(new_id);
        }
    }

    pub fn promote_tab(&mut self, id: u64) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id() == id) {
            tab.set_preview(false);
        }
    }

    pub fn duplicate_tab(&mut self, id: u64) {
        self.duplicate_tab_in_side(id, None);
    }

    pub fn split_tab_right(&mut self, id: u64) {
        self.duplicate_tab_to_side(id, TabGroupSide::Right);
    }

    pub fn duplicate_tab_to_side(&mut self, id: u64, target_side: TabGroupSide) {
        self.duplicate_tab_in_side(id, Some(target_side));
    }

    fn duplicate_tab_in_side(&mut self, id: u64, target_side: Option<TabGroupSide>) {
        let Some(idx) = self.tabs.iter().position(|t| t.id() == id) else {
            return;
        };
        let new_id = self.next_id();
        let dup = match &self.tabs[idx] {
            WorkspaceTab::Table(t) => {
                let mut copy = TableTab::new(new_id, t.target.clone(), t.table.clone());
                copy.view = t.view;
                copy.color = t.color;
                copy.filters = t.filters.clone();
                copy.applied_filters = t.applied_filters.clone();
                copy.search = t.search.clone();
                copy.applied_search = t.applied_search.clone();
                copy.panel_filters = t.panel_filters.clone();
                copy.sorts = t.sorts.clone();
                copy.applied_sorts = t.applied_sorts.clone();
                copy.columns = t.columns.clone();
                copy.rows = t.rows.clone();
                copy.total = t.total;
                copy.exhausted = t.exhausted;
                copy.elapsed_ms = t.elapsed_ms;
                copy.sql = t.sql.clone();
                copy.mongo_result = t.mongo_result.clone();
                copy.mongo_view = t.mongo_view.clone();
                copy.expanded_refs = t.expanded_refs.clone();
                copy.ref_added = t.ref_added.clone();
                copy.ref_joins = t.ref_joins.clone();
                copy.ref_columns = t.ref_columns.clone();
                WorkspaceTab::Table(Box::new(copy))
            }
            WorkspaceTab::Query(q) => {
                let mut copy = QueryTab::new(
                    new_id,
                    q.target.clone(),
                    q.title.clone(),
                    q.sql.clone(),
                );
                copy.color = q.color;
                copy.editor_height = q.editor_height;
                copy.selection = q.selection;
                copy.mongo_view = q.mongo_view.clone();
                copy.results = q
                    .results
                    .iter()
                    .map(|r| ResultSet::new(r.result.clone()))
                    .collect();
                copy.active_result = q.active_result;
                copy.messages = q.messages.clone();
                copy.console_logs = q.console_logs.clone();
                copy.console_pretty = q.console_pretty;
                WorkspaceTab::Query(Box::new(copy))
            }
            WorkspaceTab::QueryDesigner(d) => {
                let mut copy =
                    QueryDesignerTab::new(new_id, d.target.clone(), d.title.clone());
                copy.color = d.color;
                copy.designer = d.designer.clone();
                copy.sub_tab = d.sub_tab;
                copy.column_filter = d.column_filter.clone();
                copy.canvas_pan = d.canvas_pan;
                copy.zoom = d.zoom;
                copy.split_ratio = d.split_ratio;
                copy.results = d
                    .results
                    .iter()
                    .map(|r| ResultSet::new(r.result.clone()))
                    .collect();
                copy.active_result = d.active_result;
                copy.messages = d.messages.clone();
                WorkspaceTab::QueryDesigner(Box::new(copy))
            }
            WorkspaceTab::ErDiagram(e) => WorkspaceTab::ErDiagram(Box::new(ErDiagramTab {
                id: new_id,
                target: e.target.clone(),
                title: e.title.clone(),
                pinned: false,
                preview: false,
                color: e.color,
                diagram: e.diagram.clone(),
                canvas_pan: e.canvas_pan,
                zoom: e.zoom,
                fit_pending: e.fit_pending,
            })),
            WorkspaceTab::Mcp(m) => WorkspaceTab::Mcp(Box::new(McpTab {
                id: new_id,
                title: m.title.clone(),
                pinned: false,
                preview: false,
                color: m.color,
            })),
        };
        let pinned_count = self.tabs.iter().filter(|t| t.pinned()).count();
        let insert_idx = (idx + 1).max(pinned_count);
        let side = target_side.unwrap_or_else(|| self.tab_manager.group_of(id));
        self.tabs.insert(insert_idx, dup);
        if side == TabGroupSide::Right {
            if !self.tab_manager.split_open {
                self.tab_manager.split_open = true;
            }
            self.tab_manager.right_tabs.insert(new_id);
        }
        self.tab_manager.focus_group(side, &mut self.active_tab);
        self.activate(new_id);
        self.tab_manager
            .reconcile_groups(&self.tabs, &mut self.active_tab);
    }

    /// Focus the tab of a table, opening it if needed. Returns its id.
    pub fn open_table(&mut self, key: &SessionKey, table: TableInfo) -> Option<u64> {
        self.open_table_with_mode(key, table, false, true)
    }

    fn open_table_with_mode(
        &mut self,
        key: &SessionKey,
        table: TableInfo,
        new_tab: bool,
        preview: bool,
    ) -> Option<u64> {
        let target = self.target(key)?;
        if target.kind == DbKind::Mongo {
            if !new_tab {
                let existing = self.tabs.iter().find_map(|t| match t {
                    WorkspaceTab::Query(q) if q.target.key == *key && q.title == table.name => {
                        Some(q.id)
                    }
                    _ => None,
                });
                if let Some(id) = existing {
                    if !preview {
                        self.promote_tab(id);
                    }
                    self.activate(id);
                    return Some(id);
                }
            }
            let is_plain_ident = !table.name.is_empty()
                && table.name.chars().enumerate().all(|(i, c)| {
                    (c.is_ascii_alphanumeric() || c == '_' || c == '$')
                        && (i > 0 || !c.is_ascii_digit())
                });
            let coll_expr = if is_plain_ident {
                format!("db.{}", table.name)
            } else {
                format!("db.getCollection({:?})", table.name)
            };
            let script = format!(
                "{coll_expr}.find({{}})\n    .projection({{}})\n    .sort({{_id: -1}})\n    .limit(50)"
            );
            let id = self.next_id();
            let mut tab = QueryTab::new(id, target, table.name, script.clone());
            tab.editor_height = 120.0;
            tab.mongo_view.mode =
                crate::mongo_view::MongoViewMode::from_pref(&self.settings.mongo_view_mode);
            tab.mongo_view.page_size = match self.settings.mongo_page_size {
                0 => 0,
                100 => 100,
                500 => 500,
                _ => 50,
            };
            self.push_tab_or_replace_preview(WorkspaceTab::Query(Box::new(tab)), preview);
            self.activate(id);
            self.run_query(id, script);
            if preview && let Some(tab) = self.tabs.iter_mut().find(|t| t.id() == id) {
                tab.set_preview(true);
            }
            return Some(id);
        }

        if !new_tab {
            let existing = self.tabs.iter().find_map(|t| match t {
                WorkspaceTab::Table(t)
                    if t.target.key == *key
                        && t.table.name == table.name
                        && t.table.schema == table.schema =>
                {
                    Some(t.id)
                }
                _ => None,
            });
            if let Some(id) = existing {
                if !preview {
                    self.promote_tab(id);
                }
                self.activate(id);
                return Some(id);
            }
        }
        let id = self.next_id();
        let mut t = TableTab::new(id, target, table);
        if t.target.kind == DbKind::Mongo {
            t.mongo_view.mode =
                crate::mongo_view::MongoViewMode::from_pref(&self.settings.mongo_view_mode);
            t.mongo_view.page_size = match self.settings.mongo_page_size {
                0 => 0,
                100 => 100,
                500 => 500,
                _ => 50,
            };
        }
        self.push_tab_or_replace_preview(WorkspaceTab::Table(Box::new(t)), preview);
        self.activate(id);
        self.reload(id, false);
        Some(id)
    }

    pub fn activate(&mut self, id: u64) {
        let side = self.tab_manager.group_of(id);
        self.tab_manager.focus_group(side, &mut self.active_tab);
        self.active_tab = Some(id);
        self.tab_manager.scroll_to_active_tab = true;
        if let Some(key) = self
            .tabs
            .iter()
            .find(|t| t.id() == id)
            .and_then(|t| t.target())
            .map(|tg| tg.key.clone())
        {
            self.sidebar.selected_source = Some(key);
        }
    }

    pub fn open_table_view(
        &mut self,
        key: &SessionKey,
        table: TableInfo,
        view: TableView,
        focus_column: Option<String>,
    ) {
        self.open_table_view_with_mode(key, table, view, focus_column, false, true);
    }

    pub fn open_table_view_with_mode(
        &mut self,
        key: &SessionKey,
        table: TableInfo,
        view: TableView,
        focus_column: Option<String>,
        new_tab: bool,
        preview: bool,
    ) {
        if self.target(key).is_none() {
            self.pending_opens.push((
                key.clone(),
                PendingAction::OpenTable {
                    table,
                    view,
                    focus_column,
                    new_tab,
                    preview,
                },
            ));
            self.connect(key.clone());
            return;
        }
        if let Some(id) = self.open_table_with_mode(key, table, new_tab, preview)
            && let Some(t) = self.table_mut(id)
        {
            t.view = view;
            if let Some(col_name) = focus_column
                && let Some(col) = t.columns.iter().position(|c| c.name == col_name)
            {
                t.grid.focus_column(col);
            }
        }
    }

    pub fn open_query(&mut self, key: &SessionKey, title: Option<String>, mut sql: String) {
        let Some(target) = self.target(key) else {
            if title.is_none() && sql.is_empty() {
                self.pending_opens.push((key.clone(), PendingAction::NewQuery));
                self.connect(key.clone());
            }
            return;
        };
        if target.kind == DbKind::Mongo && sql.trim().is_empty() {
            sql = "db.getCollectionNames()".to_string();
        }
        let preview = title.is_none() && sql.trim().is_empty();
        let id = self.next_id();
        let title = title.unwrap_or_else(|| {
            self.query_count += 1;
            format!("Query {}", self.query_count)
        });
        let is_mongo = target.kind == DbKind::Mongo;
        let mut tab = QueryTab::new(id, target, title, sql);
        if is_mongo {
            tab.mongo_view.mode =
                crate::mongo_view::MongoViewMode::from_pref(&self.settings.mongo_view_mode);
            tab.mongo_view.page_size = match self.settings.mongo_page_size {
                0 => 0,
                100 => 100,
                500 => 500,
                _ => 50,
            };
        }
        self.push_tab_or_replace_preview(WorkspaceTab::Query(Box::new(tab)), preview);
        self.activate(id);
    }

    pub fn open_query_designer(&mut self, key: &SessionKey, initial_table: Option<TableInfo>) {
        let Some(target) = self.target(key) else {
            let action = match initial_table {
                Some(tbl) => PendingAction::DesignTable(tbl),
                None => PendingAction::NewQueryDesigner,
            };
            self.pending_opens.push((key.clone(), action));
            self.connect(key.clone());
            return;
        };
        let id = self.next_id();
        self.query_count += 1;
        let title = format!("Design #{}", self.query_count);
        let mut tab = QueryDesignerTab::new(id, target, title);
        if let Some(tbl) = initial_table {
            tab.designer.add_table(tbl, 40.0, 40.0);
        }
        self.push_tab_or_replace_preview(WorkspaceTab::QueryDesigner(Box::new(tab)), true);
        self.activate(id);
    }

    pub fn open_er_diagram(&mut self, key: &SessionKey) {
        if let Some(existing) = self.tabs.iter().find_map(|t| match t {
            WorkspaceTab::ErDiagram(e) if e.target.key == *key => Some(e.id),
            _ => None,
        }) {
            self.activate(existing);
            return;
        }
        let Some(target) = self.target(key) else {
            self.pending_opens
                .push((key.clone(), PendingAction::OpenErDiagram));
            self.connect(key.clone());
            return;
        };
        let schema = self
            .sessions
            .get(key)
            .map(|s| s.schema.clone())
            .unwrap_or_default();
        let db_label = if key.database.is_empty() {
            self.config(&key.conn_id)
                .map_or_else(|| "ER Diagram".to_string(), |c| format!("ER: {}", c.name))
        } else {
            format!("ER: {}", key.database)
        };
        let id = self.next_id();
        let tab = ErDiagramTab::new(id, target, db_label, &schema);
        self.push_tab_or_replace_preview(WorkspaceTab::ErDiagram(Box::new(tab)), true);
        self.activate(id);
    }

    pub fn er_diagram_action(
        &mut self,
        id: u64,
        action: crate::er_diagram_view::ErDiagramAction,
    ) {
        let Some(key) = self
            .tabs
            .iter()
            .find(|t| t.id() == id)
            .and_then(|t| t.target())
            .map(|tg| tg.key.clone())
        else {
            return;
        };
        match action {
            crate::er_diagram_view::ErDiagramAction::OpenTable(table) => {
                self.open_table(&key, table);
            }
            crate::er_diagram_view::ErDiagramAction::RefreshSchema => {
                self.connect(key);
            }
        }
    }

    pub fn open_routine_or_connect(
        &mut self,
        key: &SessionKey,
        routine: nightdb_core::model::RoutineInfo,
    ) {
        if self.target(key).is_none() {
            self.pending_opens
                .push((key.clone(), PendingAction::OpenRoutine(routine)));
            self.connect(key.clone());
            return;
        }
        self.open_query(key, Some(routine.name), routine.definition);
    }

    /// Crawl all databases of a connection in the background and save their schemas to `catalog.db`.
    pub fn index_catalog(&mut self, conn_id: &str) {
        let Some(base_config) = self.resolved_config(conn_id) else {
            return;
        };
        let conn_name = base_config.name.clone();
        let cid = base_config.id.clone();
        self.toast(false, format!("Indexing databases for {conn_name}..."));
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.rt.spawn(async move {
            let driver = match create_driver(&base_config) {
                Ok(d) => d,
                Err(e) => {
                    let _ = tx.send(AppEvent::Notice(true, e.to_string()));
                    ctx.request_repaint();
                    return;
                }
            };
            let databases = match driver.list_databases().await {
                Ok(dbs) if !dbs.is_empty() => {
                    let _ = tx.send(AppEvent::CatalogDatabasesIndexed {
                        conn_id: cid.clone(),
                        databases: dbs.clone(),
                    });
                    if let Ok(sizes) = driver.list_database_sizes().await
                        && !sizes.is_empty()
                    {
                        let _ = tx.send(AppEvent::CatalogDatabaseSizesIndexed {
                            conn_id: cid.clone(),
                            sizes,
                        });
                    }
                    ctx.request_repaint();
                    dbs
                }
                Ok(_) => vec![String::new()],
                Err(e) => {
                    let _ = tx.send(AppEvent::Notice(
                        true,
                        format!("Could not list databases for {conn_name}: {e}"),
                    ));
                    ctx.request_repaint();
                    return;
                }
            };

            let mut indexed = 0usize;
            for db in databases {
                let mut cfg = base_config.clone();
                if !db.is_empty() {
                    cfg.database = db.clone();
                }
                let Ok(db_driver) = create_driver(&cfg) else {
                    continue;
                };
                if let Ok(schema) = db_driver.list_schema().await {
                    indexed += 1;
                    let _ = tx.send(AppEvent::CatalogIndexed {
                        key: SessionKey {
                            conn_id: cid.clone(),
                            database: db,
                        },
                        schema,
                    });
                    ctx.request_repaint();
                }
            }
            let _ = tx.send(AppEvent::Notice(
                false,
                format!("Indexed {indexed} database(s) for {conn_name}"),
            ));
            ctx.request_repaint();
        });
    }

    /// The session a new query should use: the active tab's, else any connected one.
    pub fn current_key(&self) -> Option<SessionKey> {
        self.active_tab
            .and_then(|id| self.tabs.iter().find(|t| t.id() == id))
            .and_then(|t| t.target())
            .map(|tg| tg.key.clone())
            .or_else(|| {
                self.connections.iter().find_map(|c| {
                    self.sessions
                        .keys()
                        .find(|k| k.conn_id == c.id)
                        .cloned()
                })
            })
    }

    /// A table tab or detail pane, including recently closed ones.
    pub fn table_mut(&mut self, id: u64) -> Option<&mut TableTab> {
        for tab in self
            .tabs
            .iter_mut()
            .chain(self.tab_manager.closed_tabs.iter_mut())
        {
            if let WorkspaceTab::Table(t) = tab
                && let Some(found) = t.find_mut(id)
            {
                return Some(found);
            }
        }
        None
    }

    pub fn query_mut(&mut self, id: u64) -> Option<&mut QueryTab> {
        self.tabs
            .iter_mut()
            .chain(self.tab_manager.closed_tabs.iter_mut())
            .find_map(|t| match t {
                WorkspaceTab::Query(q) if q.id == id => Some(&mut **q),
                _ => None,
            })
    }

    pub fn query_designer_mut(&mut self, id: u64) -> Option<&mut QueryDesignerTab> {
        self.tabs
            .iter_mut()
            .chain(self.tab_manager.closed_tabs.iter_mut())
            .find_map(|t| match t {
                WorkspaceTab::QueryDesigner(d) if d.id == id => Some(&mut **d),
                _ => None,
            })
    }

    /// Fetch the first page again; asks before throwing staged changes away.
    pub fn reload(&mut self, id: u64, discard: bool) {
        let Some(tab) = self.table_mut(id) else {
            return;
        };
        if tab.has_changes() && !discard {
            let count = tab.change_count();
            self.confirm = Some(Confirm::Reload { tab: id, count });
            return;
        }
        tab.discard_changes();
        tab.generation += 1;
        tab.applied_filters = tab.filters.clone();
        tab.applied_search = tab.search.clone();
        tab.applied_sorts = tab.sorts.clone();
        tab.error = None;
        tab.total = None;
        tab.loading = Some(Loading::Reset);
        tab.exhausted = false;
        let (driver, query, generation) =
            (tab.target.driver.clone(), tab.query(0), tab.generation);
        self.spawn(async move {
            AppEvent::Page {
                tab: id,
                generation,
                result: driver.fetch_table(&query).await.map_err(|e| e.to_string()),
            }
        });
    }

    pub fn load_more(&mut self, id: u64) {
        let Some(tab) = self.table_mut(id) else {
            return;
        };
        if tab.loading.is_some() || tab.exhausted {
            return;
        }
        tab.loading = Some(Loading::Append);
        tab.error = None;
        let query = tab.query(tab.rows.len() as u64);
        let (driver, generation) = (tab.target.driver.clone(), tab.generation);
        self.spawn(async move {
            AppEvent::Page {
                tab: id,
                generation,
                result: driver.fetch_table(&query).await.map_err(|e| e.to_string()),
            }
        });
    }

    pub fn cancel(&mut self, driver: std::sync::Arc<dyn nightdb_core::driver::DbDriver>) {
        self.rt.spawn(async move { driver.cancel().await });
    }

    pub fn review_changes(&mut self, id: u64) {
        let Some(tab) = self.table_mut(id) else {
            return;
        };
        if !tab.has_changes() || tab.committing || tab.read_only_reason().is_some() {
            return;
        }
        let changes = tab.changes();
        let kind = tab.target.kind;
        let schema = tab.table.schema.clone();
        let table = tab.table.name.clone();
        let key = tab.target.key.clone();
        let sql = preview_sql(kind, schema.as_deref(), &table, &changes);
        let deletes = changes.iter().any(|c| matches!(c, RowChange::Delete { .. }));
        let paths = match self.sessions.get(&key) {
            Some(session) if deletes => {
                cascade_paths(kind, &session.schema.tables, schema.as_deref(), &table)
            }
            _ => Vec::new(),
        };
        let mut references: Vec<(Option<String>, String, bool)> = Vec::new();
        for step in paths.iter().filter_map(|p| p.last()) {
            let entry = (step.schema.clone(), step.table.clone(), true);
            if !references.contains(&entry) {
                references.push(entry);
            }
        }
        references.sort();
        self.review = Some(Review {
            tab: id,
            sql,
            kind,
            staged: changes.clone(),
            changes,
            schema,
            table,
            paths,
            references,
            cascade: false,
            committing: false,
            error: None,
        });
    }

    pub fn commit_review(&mut self) {
        let Some(review) = &mut self.review else {
            return;
        };
        if review.committing {
            return;
        }
        review.committing = true;
        review.error = None;
        let id = review.tab;
        let sql = review.sql.clone();
        let changes = review.changes.clone();
        self.start_commit(id, &sql, changes);
    }

    pub fn commit(&mut self, review: Review) {
        self.start_commit(review.tab, &review.sql, review.changes);
    }

    fn ensure_conn_writable(&mut self, conn_id: &str, operation: &str) -> bool {
        let Some(cfg) = self.config(conn_id) else {
            return true;
        };
        if let Err(msg) = nightdb_core::write_guard::ensure_writable_operation(
            cfg.read_only,
            &cfg.name,
            operation,
        ) {
            self.toast(true, msg);
            return false;
        }
        true
    }

    fn start_commit(
        &mut self,
        id: u64,
        sql: &str,
        changes: Vec<RowChange>,
    ) {
        let Some(conn_id) = self
            .table_mut(id)
            .map(|tab| tab.target.key.conn_id.clone())
        else {
            return;
        };
        if !self.ensure_conn_writable(&conn_id, "commit changes") {
            return;
        }
        let Some(tab) = self.table_mut(id) else {
            return;
        };
        tab.committing = true;
        tab.error = None;
        let driver = tab.target.driver.clone();
        let schema = tab.table.schema.clone();
        let table = tab.table.name.clone();
        self.log(sql, 0, format!("{} changes", changes.len()), false);
        self.spawn(async move {
            AppEvent::Applied {
                tab: id,
                result: driver
                    .apply_changes(schema.as_deref(), &table, &changes)
                    .await
                    .map_err(|e| e.to_string()),
            }
        });
    }

    pub fn fetch_ddl(&mut self, id: u64) {
        let Some(tab) = self.table_mut(id) else {
            return;
        };
        if tab.ddl.is_some() {
            return;
        }
        tab.ddl = Some(Ok("Loading…".into()));
        let (driver, table) = (tab.target.driver.clone(), tab.table.clone());
        self.spawn(async move {
            AppEvent::Ddl {
                tab: id,
                result: driver.table_ddl(&table).await.map_err(|e| e.to_string()),
            }
        });
    }

    /// Write every row matching the current filters to a file.
    pub fn export_all(&mut self, id: u64, format: ExportFormat) {
        let Some(tab) = self.table_mut(id) else {
            return;
        };
        let Some(path) = rfd::FileDialog::new()
            .set_file_name(format!("{}.{}", tab.table.name, format.extension()))
            .save_file()
        else {
            return;
        };
        let driver = tab.target.driver.clone();
        let kind = tab.target.kind;
        let table = tab.table.name.clone();
        let columns = tab.columns.clone();
        let visible = tab.grid.visible();
        let mut query = tab.query(0);
        query.limit = EXPORT_CHUNK;
        self.toast(false, "Exporting…".into());
        self.spawn(async move {
            let mut rows = Vec::new();
            loop {
                query.offset = rows.len() as u64;
                match driver.fetch_table(&query).await {
                    Ok(page) => {
                        let last = (page.rows.len() as u64) < EXPORT_CHUNK;
                        rows.extend(page.rows);
                        if last {
                            break;
                        }
                    }
                    Err(e) => return AppEvent::Notice(true, e.to_string()),
                }
            }
            let text = export(
                format,
                kind,
                &table,
                &columns,
                &visible,
                rows.iter().map(Vec::as_slice),
            );
            match std::fs::write(&path, text) {
                Ok(()) => AppEvent::Notice(
                    false,
                    format!("Exported {} rows to {}", rows.len(), path.display()),
                ),
                Err(e) => AppEvent::Notice(true, format!("Export failed: {e}")),
            }
        });
    }

    pub fn run_query(&mut self, id: u64, sql: String) {
        if sql.trim().is_empty() {
            return;
        }
        let Some((conn_id, tab_db, kind, read_only, driver, use_transaction, tx_session)) =
            self.query_mut(id).map(|tab| {
                (
                    tab.target.key.conn_id.clone(),
                    tab.target.key.database.clone(),
                    tab.target.kind,
                    tab.target.read_only,
                    tab.target.driver.clone(),
                    tab.use_transaction,
                    tab.tx_session.clone(),
                )
            })
        else {
            return;
        };
        let connection = self.config(&conn_id).map_or(String::new(), |c| c.name.clone());
        let effective_ro = read_only || self.config(&conn_id).is_some_and(|c| c.read_only);
        if let Err(msg) =
            nightdb_core::write_guard::ensure_writable_script(effective_ro, &connection, kind, &sql)
        {
            if let Some(tab) = self.query_mut(id) {
                tab.messages = vec![(true, msg.clone())];
            }
            self.log(&sql, 0, msg.clone(), true);
            self.toast(true, msg);
            return;
        }
        let Some(tab) = self.query_mut(id) else {
            return;
        };
        tab.running = Some(Instant::now());
        tab.generation += 1;
        tab.mongo_view.counting_all = false;
        tab.messages.clear();
        tab.console_logs.clear();
        tab.results.clear();
        let generation = tab.generation;
        self.history.push(&connection, &sql);
        if use_transaction {
            if let Some(tx) = tx_session {
                self.spawn(async move {
                    let result = tx
                        .execute(&sql, MAX_QUERY_ROWS)
                        .await
                        .map_err(|e| e.to_string());
                    AppEvent::Script {
                        tab: id,
                        generation,
                        result,
                        partial: Vec::new(),
                    }
                });
            } else {
                self.spawn(async move {
                    match driver.begin_transaction().await {
                        Ok(tx) => {
                            let result = tx
                                .execute(&sql, MAX_QUERY_ROWS)
                                .await
                                .map_err(|e| e.to_string());
                            AppEvent::TxStarted {
                                tab: id,
                                generation,
                                tx,
                                result,
                            }
                        }
                        Err(e) => AppEvent::Script {
                            tab: id,
                            generation,
                            result: Err(e.to_string()),
                            partial: Vec::new(),
                        },
                    }
                });
            }
        } else {
            let drop_dbs = nightdb_core::sql::extract_drop_database_names(&sql, kind);
            let mut exec_driver = driver;
            let drivers_to_close = if !drop_dbs.is_empty() {
                let effective_tab_db = if tab_db.is_empty() {
                    self.config(&conn_id)
                        .map(|c| c.database.clone())
                        .unwrap_or_default()
                } else {
                    tab_db.clone()
                };
                if drop_dbs.iter().any(|d| d == &effective_tab_db)
                    && let Ok(admin_driver) = self.driver_for_admin_db_op(&conn_id)
                {
                    exec_driver = admin_driver;
                }
                self.disconnect_database_sessions(&conn_id, &drop_dbs)
            } else {
                Vec::new()
            };
            // Console lines and statement results reach the UI while the script still runs.
            let progress_tx = self.tx.clone();
            let progress_ctx = self.ctx.clone();
            let progress: ScriptProgressSink = std::sync::Arc::new(move |progress| {
                let _ = progress_tx.send(AppEvent::ScriptOutput {
                    tab: id,
                    generation,
                    progress,
                });
                progress_ctx.request_repaint();
            });
            self.spawn(async move {
                let had_local = !drivers_to_close.is_empty();
                if had_local {
                    for d in &drivers_to_close {
                        d.close().await;
                    }
                    drop(drivers_to_close);
                    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
                }
                let (mut result, mut partial) = split_script_error(
                    exec_driver
                        .execute_script_streaming(&sql, MAX_QUERY_ROWS, progress.clone())
                        .await,
                );
                let max_retries = if had_local { 6 } else { 0 };
                let mut attempt = 0;
                while let Err(ref e) = result
                    && attempt < max_retries
                    && e.contains("is being accessed")
                {
                    attempt += 1;
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    (result, partial) = split_script_error(
                        exec_driver
                            .execute_script_streaming(&sql, MAX_QUERY_ROWS, progress.clone())
                            .await,
                    );
                }
                AppEvent::Script {
                    tab: id,
                    generation,
                    result,
                    partial,
                }
            });
        }
    }

    /// Starts an interactive V8 CDP debug session for a MongoDB JavaScript query.
    pub fn debug_mongo_query(&mut self, id: u64, sql: String) {
        if sql.trim().is_empty() {
            return;
        }
        let Some((conn_id, kind, read_only, driver)) = self.query_mut(id).map(|tab| {
            (
                tab.target.key.conn_id.clone(),
                tab.target.kind,
                tab.target.read_only,
                tab.target.driver.clone(),
            )
        }) else {
            return;
        };
        if kind != DbKind::Mongo {
            return;
        }
        if !nightdb_drivers::mongo_v8::is_v8_node_available() {
            let exe = if cfg!(windows) { "node.exe" } else { "node" };
            let target_path = crate::config::config_dir()
                .unwrap_or_else(std::env::temp_dir)
                .join("v8-runtime")
                .join(exe);
            self.v8_runtime_dlg = Some(crate::dialogs::V8RuntimeDialog::new(
                id,
                sql,
                target_path,
            ));
            return;
        }
        let connection = self.config(&conn_id).map_or(String::new(), |c| c.name.clone());
        let effective_ro = read_only || self.config(&conn_id).is_some_and(|c| c.read_only);
        if let Err(msg) =
            nightdb_core::write_guard::ensure_writable_script(effective_ro, &connection, kind, &sql)
        {
            if let Some(tab) = self.query_mut(id) {
                tab.messages = vec![(true, msg.clone())];
            }
            self.log(&sql, 0, msg.clone(), true);
            self.toast(true, msg);
            return;
        }
        if driver
            .as_any()
            .and_then(|a| a.downcast_ref::<nightdb_drivers::mongo::MongoDriver>())
            .is_none()
        {
            self.toast(true, "MongoDB driver not available for debugging.".to_string());
            return;
        }

        let Some(tab) = self.query_mut(id) else {
            return;
        };
        // Abort any previous debug session on this tab.
        if let Some(prev) = tab.mongo_debug.session.take() {
            prev.send(nightdb_core::mongo_debug::DebugCommand::Abort);
        }

        tab.running = Some(Instant::now());
        tab.generation += 1;
        tab.mongo_view.counting_all = false;
        tab.messages.clear();
        tab.console_logs.clear();
        tab.mongo_debug.paused = None;
        tab.mongo_debug.expanded_objects.clear();
        tab.mongo_debug.console_history.clear();
        tab.mongo_debug.show_panel = true;
        let generation = tab.generation;
        let initial_breakpoints: Vec<u32> = tab.mongo_debug.breakpoints.iter().copied().collect();
        let initial_watches: Vec<String> = tab.mongo_debug.watches.clone();

        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
        let (evt_tx, evt_rx) = std::sync::mpsc::channel();
        let aborted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        tab.mongo_debug.session = Some(nightdb_core::mongo_debug::MongoDebugSessionHandle::new(
            cmd_tx,
            aborted.clone(),
        ));

        self.history.push(&connection, &sql);

        // Forward debug events from the V8 worker thread to the UI event loop.
        let ui_tx = self.tx.clone();
        let ui_ctx = self.ctx.clone();
        std::thread::Builder::new()
            .name("nightdb-debug-fwd".into())
            .spawn(move || {
                while let Ok(event) = evt_rx.recv() {
                    if ui_tx
                        .send(AppEvent::MongoDebug {
                            tab: id,
                            generation,
                            event,
                        })
                        .is_err()
                    {
                        break;
                    }
                    ui_ctx.request_repaint();
                }
            })
            .ok();

        self.spawn(async move {
            let (result, partial) = match driver
                .as_any()
                .and_then(|a| a.downcast_ref::<nightdb_drivers::mongo::MongoDriver>())
            {
                Some(mongo_driver) => {
                    split_script_error(
                        mongo_driver
                            .debug_js_script(
                                &sql,
                                MAX_QUERY_ROWS,
                                initial_breakpoints,
                                initial_watches,
                                cmd_rx,
                                evt_tx,
                                aborted,
                            )
                            .await,
                    )
                }
                None => (
                    Err("MongoDB driver not available for debugging.".to_string()),
                    Vec::new(),
                ),
            };
            AppEvent::Script {
                tab: id,
                generation,
                result,
                partial,
            }
        });
    }

    /// Downloads the official portable Node.js (V8) binary with live progress updates.
    pub fn start_v8_runtime_download(&mut self) {
        let Some(ref mut dlg) = self.v8_runtime_dlg else {
            return;
        };
        if dlg.downloading {
            return;
        }
        dlg.downloading = true;
        dlg.error = None;
        dlg.downloaded = 0;
        dlg.total = None;
        dlg.status = "Connecting to nodejs.org…".to_string();
        dlg.cancel_flag
            .store(false, std::sync::atomic::Ordering::SeqCst);

        let target_path = dlg.target_path.clone();
        let cancel_flag = dlg.cancel_flag.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();

        std::thread::Builder::new()
            .name("nightdb-v8-download".into())
            .spawn(move || {
                let res = download_portable_node(&target_path, &cancel_flag, &tx, &ctx);
                if cancel_flag.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                let _ = tx.send(AppEvent::V8DownloadFinished(res));
                ctx.request_repaint();
            })
            .ok();
    }

    pub fn finish_query_tx(&mut self, id: u64, commit: bool) {
        let Some(tab) = self.query_mut(id) else {
            return;
        };
        let Some(tx) = tab.tx_session.clone() else {
            return;
        };
        tab.tx_busy = true;
        self.spawn(async move {
            let result = if commit {
                tx.commit().await
            } else {
                tx.rollback().await
            }
            .map_err(|e| e.to_string());
            AppEvent::TxFinished {
                tab: id,
                commit,
                result,
            }
        });
    }

    pub fn run_designer_query(&mut self, id: u64, sql: String) {
        if sql.trim().is_empty() {
            return;
        }
        let Some((conn_id, kind, read_only, driver)) = self.query_designer_mut(id).map(|tab| {
            (
                tab.target.key.conn_id.clone(),
                tab.target.kind,
                tab.target.read_only,
                tab.target.driver.clone(),
            )
        }) else {
            return;
        };
        let connection = self.config(&conn_id).map_or(String::new(), |c| c.name.clone());
        let effective_ro = read_only || self.config(&conn_id).is_some_and(|c| c.read_only);
        if let Err(msg) =
            nightdb_core::write_guard::ensure_writable_script(effective_ro, &connection, kind, &sql)
        {
            if let Some(tab) = self.query_designer_mut(id) {
                tab.messages = vec![(true, msg.clone())];
            }
            self.log(&sql, 0, msg.clone(), true);
            self.toast(true, msg);
            return;
        }
        let Some(tab) = self.query_designer_mut(id) else {
            return;
        };
        tab.running = Some(Instant::now());
        tab.generation += 1;
        tab.messages.clear();
        tab.sub_tab = DesignerSubTab::Results;
        let generation = tab.generation;
        self.history.push(&connection, &sql);
        self.spawn(async move {
            let result = driver
                .execute_script(&sql, MAX_QUERY_ROWS)
                .await
                .map_err(|e| e.to_string());
            AppEvent::Script {
                tab: id,
                generation,
                result,
                partial: Vec::new(),
            }
        });
    }

    pub fn log(&mut self, sql: &str, elapsed_ms: u128, status: String, is_error: bool) {
        self.sql_log.push(SqlLogEntry {
            time: chrono::Local::now().format("%H:%M:%S").to_string(),
            sql: sql.to_string(),
            elapsed_ms,
            status,
            is_error,
        });
        let extra = self.sql_log.len().saturating_sub(LOG_LIMIT);
        self.sql_log.drain(..extra);
    }

    pub fn toast(&mut self, error: bool, text: String) {
        self.toasts.push((Instant::now(), error, text));
    }

    pub fn process_events(&mut self) {
        while let Ok(event) = self.rx.try_recv() {
            match event {
                AppEvent::SessionReady {
                    key,
                    driver,
                    schema,
                    databases,
                    database_sizes,
                } => self.session_ready(key, driver, schema, databases, database_sizes),
                AppEvent::SessionFailed { key, error } => {
                    self.log(&format!("Connect {}", key.database), 0, error.clone(), true);
                    self.pending_opens.retain(|(k, _)| k != &key);
                    if let Some(s) = self.sessions.get_mut(&key) {
                        s.status = SessionStatus::Failed(error.clone());
                    }
                    if is_auth_error(&error)
                        && self.password_prompt.is_none()
                        && let Some(cfg) = self.config(&key.conn_id).cloned()
                        && cfg.kind != DbKind::Sqlite
                    {
                        let is_ssh_auth = error.to_ascii_lowercase().contains("ssh")
                            && cfg.ssh.enabled
                            && cfg.ssh.auth_method == nightdb_core::model::SshAuthMethod::Password;
                        if is_ssh_auth {
                            self.runtime_ssh_passwords.remove(&key.conn_id);
                            self.open_password_prompt(key, false, true, Some(error));
                        } else {
                            self.runtime_passwords.remove(&key.conn_id);
                            self.open_password_prompt(key, true, false, Some(error));
                        }
                    }
                }
                AppEvent::CatalogDatabasesIndexed { conn_id, databases } => {
                    self.catalog.databases.insert(conn_id.clone(), databases.clone());
                    self.sync_mcp_databases();
                    self.rt.spawn_blocking(move || {
                        crate::catalog::save_databases(&conn_id, &databases);
                    });
                }
                AppEvent::CatalogDatabaseSizesIndexed { conn_id, sizes } => {
                    for (db, &bytes) in &sizes {
                        self.catalog.database_sizes.insert(
                            SessionKey {
                                conn_id: conn_id.clone(),
                                database: db.clone(),
                            },
                            bytes,
                        );
                    }
                    self.rt.spawn_blocking(move || {
                        crate::catalog::save_database_sizes(&conn_id, &sizes);
                    });
                }
                AppEvent::CatalogIndexed { key, schema } => {
                    let schema_arc = std::sync::Arc::new(schema.clone());
                    self.catalog.schemas.insert(key.clone(), schema_arc);
                    self.catalog
                        .synced_at
                        .insert(key.clone(), chrono::Utc::now().timestamp());
                    self.rt.spawn_blocking(move || {
                        crate::catalog::save_schema(&key, &schema);
                    });
                }
                AppEvent::Page {
                    tab,
                    generation,
                    result,
                } => {
                    self.page_loaded(tab, generation, result);
                    // New master rows mean the detail pane may show the wrong record.
                    self.sync_detail(tab);
                }
                AppEvent::Count {
                    tab,
                    generation,
                    total,
                } => {
                    if let Some(t) = self.table_mut(tab)
                        && t.generation == generation
                    {
                        t.total = Some(total);
                    }
                }
                AppEvent::MongoCountAll {
                    tab,
                    generation,
                    result_index,
                    collection,
                    result,
                } => {
                    self.mongo_count_all_done(tab, generation, result_index, collection, result);
                }
                AppEvent::ScriptOutput {
                    tab,
                    generation,
                    progress,
                } => {
                    if let Some(q) = self.query_mut(tab)
                        && q.generation == generation
                        && q.running.is_some()
                    {
                        match progress {
                            ScriptProgress::Log(line) => q.console_logs.push(line),
                            ScriptProgress::Result(res) => {
                                if !res.columns.is_empty() {
                                    q.results.push(ResultSet::new(res));
                                }
                            }
                        }
                    }
                }
                AppEvent::Script {
                    tab,
                    generation,
                    result,
                    partial,
                } => self.script_done(tab, generation, result, partial),
                AppEvent::MongoDebug {
                    tab,
                    generation,
                    event,
                } => {
                    if let Some(q) = self.query_mut(tab)
                        && q.generation == generation
                    {
                        use nightdb_core::mongo_debug::DebugEvent;
                        match event {
                            DebugEvent::Started { engine } => {
                                q.mongo_debug.engine_name = Some(engine);
                            }
                            DebugEvent::Paused(state) => {
                                q.mongo_debug.expanded_objects.clear();
                                q.mongo_debug.paused = Some(state);
                            }
                            DebugEvent::Resumed => {
                                q.mongo_debug.paused = None;
                            }
                            DebugEvent::ConsoleLog(line) => {
                                q.console_logs.push(line);
                            }
                            DebugEvent::EvalResult {
                                expression,
                                result,
                                ..
                            } => {
                                q.mongo_debug.console_history.push((expression, result));
                            }
                            DebugEvent::PropertiesResult {
                                object_id,
                                result: Ok(vars),
                                ..
                            } => {
                                q.mongo_debug.expanded_objects.insert(object_id, vars);
                            }
                            DebugEvent::PropertiesResult { .. } => {}
                            DebugEvent::JsonSerialized { result, .. } => match result {
                                Ok(json) => {
                                    self.ctx.copy_text(json);
                                    self.toast(false, "Copied as JSON".to_string());
                                }
                                Err(e) => {
                                    self.toast(true, format!("Copy as JSON failed: {e}"));
                                }
                            },
                            DebugEvent::WatchesUpdated(watches) => {
                                if let Some(ref mut paused) = q.mongo_debug.paused {
                                    paused.watches = watches;
                                }
                            }
                        }
                    }
                }
                AppEvent::V8DownloadProgress {
                    downloaded,
                    total,
                    status,
                } => {
                    if let Some(ref mut dlg) = self.v8_runtime_dlg {
                        dlg.downloaded = downloaded;
                        dlg.total = total;
                        dlg.status = status;
                    }
                }
                AppEvent::V8DownloadFinished(res) => match res {
                    Ok(path) => {
                        nightdb_drivers::mongo_v8::set_managed_node_path(path);
                        if let Some(dlg) = self.v8_runtime_dlg.take() {
                            self.toast(false, "V8 runtime installed.".to_string());
                            self.debug_mongo_query(dlg.pending_tab_id, dlg.pending_sql);
                        }
                    }
                    Err(e) => {
                        if let Some(ref mut dlg) = self.v8_runtime_dlg {
                            dlg.downloading = false;
                            dlg.error = Some(e);
                        }
                    }
                },
                AppEvent::TxStarted {
                    tab,
                    generation,
                    tx,
                    result,
                } => {
                    let keep = self
                        .query_mut(tab)
                        .is_some_and(|q| q.generation == generation);
                    if keep {
                        if let Some(q) = self.query_mut(tab) {
                            q.tx_session = Some(tx);
                        }
                        self.script_done(tab, generation, result, Vec::new());
                    } else {
                        self.rt.spawn(async move {
                            let _ = tx.rollback().await;
                        });
                    }
                }
                AppEvent::TxFinished {
                    tab,
                    commit,
                    result,
                } => {
                    if let Some(q) = self.query_mut(tab) {
                        q.tx_busy = false;
                        match &result {
                            Ok(()) => {
                                q.tx_session = None;
                                let msg = if commit {
                                    "Transaction committed."
                                } else {
                                    "Transaction rolled back."
                                };
                                q.messages.push((false, msg.to_string()));
                                self.log(if commit { "COMMIT" } else { "ROLLBACK" }, 0, msg.to_string(), false);
                                self.toast(false, msg.to_string());
                            }
                            Err(e) => {
                                if !commit {
                                    q.tx_session = None;
                                }
                                let err_msg = format!(
                                    "{} failed: {e}",
                                    if commit { "Commit" } else { "Rollback" }
                                );
                                q.messages.push((true, err_msg.clone()));
                                self.log(
                                    if commit { "COMMIT" } else { "ROLLBACK" },
                                    0,
                                    err_msg.clone(),
                                    true,
                                );
                                self.toast(true, err_msg);
                            }
                        }
                    }
                }
                AppEvent::Applied { tab, result } => {
                    if let Some(t) = self.table_mut(tab) {
                        t.committing = false;
                    }
                    match result {
                        Ok(affected) => {
                            if self.review.as_ref().is_some_and(|r| r.tab == tab) {
                                self.review = None;
                            }
                            if let Some(t) = self.table_mut(tab) {
                                t.discard_changes();
                                self.toast(false, format!(
                                    "Saved, {affected} row{} affected",
                                    if affected == 1 { "" } else { "s" }
                                ));
                                self.reload(tab, true);
                            }
                        }
                        Err(e) => {
                            self.log("COMMIT", 0, e.clone(), true);
                            if let Some(review) = &mut self.review
                                && review.tab == tab
                            {
                                review.committing = false;
                                review.error = Some(format!("Nothing was saved. {e}"));
                            } else if let Some(t) = self.table_mut(tab) {
                                t.error = Some(format!("Nothing was saved. {e}"));
                            }
                        }
                    }
                }
                AppEvent::Ddl { tab, result } => {
                    if let Some(t) = self.table_mut(tab) {
                        t.ddl = Some(result);
                    }
                }
                AppEvent::Tested(result) => {
                    if let Some(form) = &mut self.form {
                        form.testing = false;
                        form.test_result = Some(result);
                    }
                }
                AppEvent::Notice(error, text) => self.toast(error, text),
                AppEvent::MongoCopyProgress(progress) => {
                    self.mongo_copy_progress.progress = progress;
                }
                AppEvent::MongoCopied { target, report } => {
                    self.mongo_copy_progress.finished = true;
                    self.mongo_copy_progress.result = Some(report.clone());
                    let desc = if self.mongo_copy_progress.src_db.is_empty() {
                        format!("MongoDB copy -> {}", target.database)
                    } else {
                        format!(
                            "MongoDB copy {} -> {}",
                            self.mongo_copy_progress.src_db, target.database
                        )
                    };
                    // Nobody is looking at the dialog any more, so report by toast.
                    if self.mongo_copy_progress.hidden {
                        self.mongo_copy_progress.active = false;
                        match &report {
                            Ok(msg) => self.toast(false, format!("{desc}: {msg}")),
                            Err(e) => self.toast(true, format!("{desc} failed: {e}")),
                        }
                    }
                    match &report {
                        Ok(msg) => {
                            self.log(&desc, 0, msg.clone(), false);
                            if !target.database.is_empty() {
                                let server_key = SessionKey {
                                    conn_id: target.conn_id.clone(),
                                    database: String::new(),
                                };
                                if self.sessions.contains_key(&server_key) {
                                    self.connect(server_key);
                                }
                            }
                            self.connect(target);
                        }
                        Err(e) => {
                            self.log(&desc, 0, e.clone(), true);
                        }
                    }
                }
                AppEvent::MongoDocUpdated(result) => match result {
                    Ok(msg) => {
                        self.toast(false, msg);
                        if let Some(active) = self.active_tab {
                            if let Some(q) = self.query_mut(active) {
                                let sql = crate::query_view::sql_to_run(q, false);
                                if !sql.trim().is_empty() && q.running.is_none() {
                                    self.run_query(active, sql);
                                }
                            } else if self.table_mut(active).is_some() {
                                self.reload(active, false);
                            }
                        }
                    }
                    Err(e) => {
                        self.toast(true, format!("MongoDB update failed: {e}"));
                    }
                },
                AppEvent::DumpProgress(progress) => {
                    self.db_dump_progress.progress = progress;
                }
                AppEvent::DumpFinished(result, conn_id) => {
                    self.db_dump_progress.active = false;
                    match result {
                        Ok(summary) => {
                            let msg = if summary.is_import {
                                format!(
                                    "Imported {} statements ({:.1} KB) from {}",
                                    summary.statements,
                                    summary.bytes as f64 / 1024.0,
                                    summary.path
                                )
                            } else {
                                format!(
                                    "Exported {} database(s), {} tables, {} rows ({:.1} KB) to {}",
                                    summary.databases,
                                    summary.tables,
                                    summary.rows,
                                    summary.bytes as f64 / 1024.0,
                                    summary.path
                                )
                            };
                            self.toast(false, msg);
                            if summary.is_import {
                                let server_key = SessionKey {
                                    conn_id,
                                    database: String::new(),
                                };
                                if self.sessions.contains_key(&server_key) {
                                    self.connect(server_key);
                                }
                            }
                        }
                        Err(e) => {
                            self.toast(true, e);
                        }
                    }
                }
                AppEvent::McpServerStarted(port) => {
                    self.mcp.enabled = true;
                    self.toast(false, t!("mcp.server.started", port = port).into_owned());
                }
                AppEvent::McpServerFailed(err) => {
                    self.mcp.enabled = false;
                    self.mcp.runtime = None;
                    self.toast(true, err);
                }
                AppEvent::McpApprovalRequested(req) => {
                    self.mcp.pending_requests.push(req);
                    let is_focused = self.ctx.input(|i| i.viewport().focused).unwrap_or(false);
                    if !is_focused {
                        self.mcp.attention_requested = true;
                    }
                    self.ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                        egui::UserAttentionType::Informational,
                    ));
                }
                AppEvent::McpRequestExpired(req_id) => {
                    self.mcp.pending_requests.retain(|r| r.id != req_id);
                    if self.mcp.pending_requests.is_empty() {
                        self.mcp.attention_requested = false;
                    }
                }
                AppEvent::McpExecutionStarted(exec) => {
                    self.mcp.active_executions.push(exec);
                }
                AppEvent::McpExecutionFinished(exec_id) => {
                    self.mcp.active_executions.retain(|e| e.id != exec_id);
                }
                AppEvent::McpLogAdded(entry) => {
                    self.mcp.activity_log.insert(0, entry);
                    if self.mcp.activity_log.len() > LOG_LIMIT {
                        self.mcp.activity_log.truncate(LOG_LIMIT);
                    }
                }
                AppEvent::AdminSqlDone {
                    key,
                    description,
                    refresh_server,
                    dropped_database,
                    result,
                } => match result {
                    Ok(msg) => {
                        self.log(&description, 0, msg.clone(), false);
                        self.toast(false, msg);
                        if let Some(dropped_db) = dropped_database {
                            let drop_key = SessionKey {
                                conn_id: key.conn_id.clone(),
                                database: dropped_db.clone(),
                            };
                            self.sessions.remove(&drop_key);
                            self.tabs.retain(|t| t.session_key() != Some(&drop_key));
                            self.tab_manager
                                .reconcile_groups(&self.tabs, &mut self.active_tab);
                            self.catalog.schemas.remove(&drop_key);
                            if let Some(dbs) = self.catalog.databases.get_mut(&key.conn_id) {
                                dbs.retain(|d| d != &dropped_db);
                                let cid = key.conn_id.clone();
                                let updated = dbs.clone();
                                self.rt.spawn_blocking(move || {
                                    crate::catalog::save_databases(&cid, &updated);
                                });
                            }
                            let server_key = SessionKey {
                                conn_id: key.conn_id.clone(),
                                database: String::new(),
                            };
                            if let Some(server_session) = self.sessions.get_mut(&server_key) {
                                server_session.databases.retain(|d| d != &dropped_db);
                            }
                            self.sync_mcp_databases();
                        }
                        if refresh_server {
                            let server_key = SessionKey {
                                conn_id: key.conn_id.clone(),
                                database: String::new(),
                            };
                            if self.sessions.contains_key(&server_key) {
                                self.connect(server_key);
                            }
                        } else if self.sessions.contains_key(&key) {
                            self.connect(key);
                        }
                    }
                    Err(err) => {
                        self.log(&description, 0, err.clone(), true);
                        self.toast(true, err);
                        // A script can fail half way; show what is really left.
                        if !refresh_server && self.sessions.contains_key(&key) {
                            self.connect(key);
                        }
                    }
                },
                AppEvent::DropDatabaseProgress {
                    status,
                    completed,
                    total,
                } => {
                    if let Some(dlg) = &mut self.sql_prompt_dlg
                        && dlg.in_progress
                    {
                        dlg.status_message = Some(status);
                        dlg.progress = Some((completed, total));
                    }
                }
                AppEvent::DatabasesDropped {
                    conn_id,
                    dropped,
                    errors,
                } => {
                    for db in &dropped {
                        let drop_key = SessionKey {
                            conn_id: conn_id.clone(),
                            database: db.clone(),
                        };
                        self.sessions.remove(&drop_key);
                        self.tabs.retain(|t| t.session_key() != Some(&drop_key));
                        self.sidebar.selected_databases.remove(&drop_key);
                        if self.sidebar.selected_source.as_ref() == Some(&drop_key) {
                            self.sidebar.selected_source = None;
                        }
                        self.catalog.schemas.remove(&drop_key);
                    }
                    if !dropped.is_empty() {
                        self.tab_manager
                            .reconcile_groups(&self.tabs, &mut self.active_tab);
                        if let Some(dbs) = self.catalog.databases.get_mut(&conn_id) {
                            dbs.retain(|d| !dropped.contains(d));
                            let cid = conn_id.clone();
                            let updated = dbs.clone();
                            self.rt.spawn_blocking(move || {
                                crate::catalog::save_databases(&cid, &updated);
                            });
                        }
                        let server_key = SessionKey {
                            conn_id: conn_id.clone(),
                            database: String::new(),
                        };
                        if let Some(server_session) = self.sessions.get_mut(&server_key) {
                            server_session.databases.retain(|d| !dropped.contains(d));
                        }
                        self.sync_mcp_databases();
                        if self.sessions.contains_key(&server_key) {
                            self.connect(server_key);
                        }
                    }
                    if errors.is_empty() {
                        if let Some(dlg) = &self.sql_prompt_dlg
                            && matches!(
                                dlg.target,
                                crate::db_admin_dialog::SqlPromptTarget::DropDatabase { .. }
                            )
                        {
                            self.sql_prompt_dlg = None;
                        }
                        let msg = if dropped.len() == 1 {
                            format!("Drop database {} succeeded.", dropped[0])
                        } else {
                            format!("Dropped {} databases.", dropped.len())
                        };
                        self.log("Drop database", 0, msg.clone(), false);
                        self.toast(false, msg);
                    } else {
                        let err_list: Vec<String> = errors
                            .iter()
                            .map(|(db, e)| format!("{db}: {e}"))
                            .collect();
                        if let Some(dlg) = &mut self.sql_prompt_dlg
                            && let crate::db_admin_dialog::SqlPromptTarget::DropDatabase {
                                keys,
                                ..
                            } = &mut dlg.target
                        {
                            keys.retain(|k| !dropped.contains(&k.database));
                            dlg.in_progress = false;
                            dlg.status_message = None;
                            dlg.progress = None;
                            dlg.error = Some(err_list.join("\n"));
                        }
                        let msg = if dropped.is_empty() {
                            format!("Failed to drop database(s): {}", err_list.join("; "))
                        } else {
                            format!(
                                "Dropped {} database(s); failed: {}",
                                dropped.len(),
                                err_list.join("; ")
                            )
                        };
                        self.log("Drop database", 0, msg.clone(), true);
                        self.toast(true, msg);
                    }
                }
                AppEvent::DbSettingsLoaded { key, result } => {
                    if let Some(dlg) = &mut self.db_settings_dlg
                        && dlg.key == key
                    {
                        dlg.loading = false;
                        dlg.applying = false;
                        match result {
                            Ok(results) => {
                                apply_db_settings_results(dlg, &results);
                            }
                            Err(err) => {
                                dlg.error = Some(err);
                            }
                        }
                    }
                }
                AppEvent::DbStorageLoaded { key, result } => {
                    if let Some(dlg) = &mut self.db_tools_dlg
                        && dlg.key == key
                    {
                        dlg.storage_loading = false;
                        match result {
                            Ok(results) => {
                                dlg.storage_error = None;
                                dlg.storage_rows = parse_storage_rows(&results);
                            }
                            Err(err) => {
                                dlg.storage_error = Some(err);
                            }
                        }
                    }
                }
                AppEvent::DbActivityLoaded { key, result } => {
                    if let Some(dlg) = &mut self.db_tools_dlg
                        && dlg.key == key
                    {
                        dlg.activity_loading = false;
                        match result {
                            Ok(results) => {
                                dlg.activity_error = None;
                                dlg.processes = parse_process_rows(&results);
                            }
                            Err(err) => {
                                dlg.activity_error = Some(err);
                            }
                        }
                    }
                }
                AppEvent::DbMaintenanceDone { key, label, result } => {
                    if let Some(dlg) = &mut self.db_tools_dlg
                        && dlg.key == key
                    {
                        dlg.maint_running = false;
                        match result {
                            Ok(results) => {
                                let out = format_maintenance_results(&label, &results);
                                dlg.maint_output = out;
                                self.toast(false, format!("{label} completed."));
                            }
                            Err(err) => {
                                dlg.maint_output = format!("{label} failed:\n{err}");
                                self.toast(true, err);
                            }
                        }
                    } else if let Err(err) = result {
                        self.toast(true, err);
                    } else {
                        self.toast(false, format!("{label} completed."));
                    }
                }
            }
        }
    }

    fn session_ready(
        &mut self,
        key: SessionKey,
        driver: std::sync::Arc<dyn nightdb_core::driver::DbDriver>,
        schema: nightdb_core::model::DatabaseSchema,
        databases: Vec<String>,
        database_sizes: std::collections::HashMap<String, u64>,
    ) {
        let schema_raw = schema;
        let schema = std::sync::Arc::new(schema_raw.clone());
        let Some(session) = self.sessions.get_mut(&key) else {
            return;
        };
        session.status = SessionStatus::Ready;
        session.schema = schema.clone();
        session.databases = databases.clone();
        session.driver = driver.clone();

        // Persist discovered databases & schema to the local metadata catalog.
        if !databases.is_empty() {
            self.catalog
                .databases
                .insert(key.conn_id.clone(), databases.clone());
            for (db, &bytes) in &database_sizes {
                self.catalog.database_sizes.insert(
                    SessionKey {
                        conn_id: key.conn_id.clone(),
                        database: db.clone(),
                    },
                    bytes,
                );
            }
            self.sync_mcp_databases();
            let cid = key.conn_id.clone();
            self.rt.spawn_blocking(move || {
                crate::catalog::save_databases(&cid, &databases);
                crate::catalog::save_database_sizes(&cid, &database_sizes);
            });
        }
        self.catalog.schemas.insert(key.clone(), schema.clone());
        self.catalog
            .synced_at
            .insert(key.clone(), chrono::Utc::now().timestamp());
        let cat_key = key.clone();
        self.rt.spawn_blocking(move || {
            crate::catalog::save_schema(&cat_key, &schema_raw);
        });

        // Bring open tabs up to date with the re-read schema.
        let mut changed = Vec::new();
        for tab in &mut self.tabs {
            match tab {
                WorkspaceTab::Table(t) if t.target.key == key => {
                    t.target.driver = driver.clone();
                    if let Some(info) = schema
                        .tables
                        .iter()
                        .find(|x| x.name == t.table.name && x.schema == t.table.schema)
                    {
                        let same: Vec<&str> =
                            t.table.columns.iter().map(|c| c.name.as_str()).collect();
                        if same != info.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>()
                        {
                            changed.push(t.id);
                            t.columns = info.columns.clone();
                            t.grid.reset_layout();
                        }
                        t.table = info.clone();
                        t.ddl = None;
                    }
                }
                WorkspaceTab::Query(q) if q.target.key == key => q.target.driver = driver.clone(),
                WorkspaceTab::QueryDesigner(d) if d.target.key == key => {
                    d.target.driver = driver.clone();
                }
                WorkspaceTab::ErDiagram(e) if e.target.key == key => {
                    e.target.driver = driver.clone();
                    e.diagram.sync_schema(&schema);
                }
                _ => {}
            }
        }
        for id in changed {
            self.reload(id, true);
        }

        // Fulfill any offline-initiated opens waiting for this session.
        let mut remaining = Vec::with_capacity(self.pending_opens.len());
        let mut ready_actions = Vec::new();
        for (pending_key, action) in self.pending_opens.drain(..) {
            if pending_key == key {
                ready_actions.push(action);
            } else {
                remaining.push((pending_key, action));
            }
        }
        self.pending_opens = remaining;
        for action in ready_actions {
            match action {
                PendingAction::OpenTable {
                    table,
                    view,
                    focus_column,
                    new_tab,
                    preview,
                } => self.open_table_view_with_mode(&key, table, view, focus_column, new_tab, preview),
                PendingAction::OpenRoutine(routine) => self.open_routine_or_connect(&key, routine),
                PendingAction::NewQuery => self.open_query(&key, None, String::new()),
                PendingAction::NewQueryDesigner => self.open_query_designer(&key, None),
                PendingAction::DesignTable(tbl) => self.open_query_designer(&key, Some(tbl)),
                PendingAction::OpenErDiagram => self.open_er_diagram(&key),
            }
        }
    }

    fn page_loaded(&mut self, id: u64, generation: u64, result: Result<QueryResult, String>) {
        let Some(tab) = self.table_mut(id) else {
            return;
        };
        if tab.generation != generation {
            return;
        }
        let Some(loading) = tab.loading.take() else {
            return;
        };
        let page = match result {
            Ok(page) => page,
            Err(e) => {
                if loading == Loading::Reset {
                    tab.rows.clear();
                    tab.mongo_result = None;
                    tab.grid.reset_view();
                }
                tab.error = Some(e.clone());
                self.log("SELECT", 0, e, true);
                return;
            }
        };
        let fetched = page.rows.len();
        tab.elapsed_ms = page.elapsed_ms;
        tab.exhausted = (fetched as u64) < PAGE_SIZE;
        let sql = page.executed_sql.clone().unwrap_or_default();
        let count = if loading == Loading::Reset {
            tab.mongo_result = if page.mongo.is_some() {
                Some(page.clone())
            } else {
                None
            };
            tab.columns = merge_columns(&tab.display_columns(), page.columns);
            tab.rows = page.rows;
            tab.sql = sql.clone();
            tab.grid.reset_view();
            if tab.exhausted {
                tab.total = Some(fetched as u64);
                None
            } else {
                Some((tab.target.driver.clone(), tab.query(0)))
            }
        } else {
            if let Some(existing) = &mut tab.mongo_result
                && let (Some(dst_m), Some(src_m)) = (&mut existing.mongo, page.mongo)
            {
                dst_m.docs.extend(src_m.docs);
                existing.rows.extend(page.rows.clone());
            }
            tab.rows.extend(page.rows);
            if tab.exhausted {
                tab.total = Some(tab.rows.len() as u64);
            }
            None
        };
        self.log(&sql, page.elapsed_ms, format!("{fetched} rows"), false);
        if let Some((driver, query)) = count {
            // Counting can be slow on large tables, so the rows are shown first.
            let tx = self.tx.clone();
            let ctx = self.ctx.clone();
            self.rt.spawn(async move {
                if let Ok(total) = driver.count_table(&query).await {
                    let _ = tx.send(AppEvent::Count {
                        tab: id,
                        generation,
                        total,
                    });
                    ctx.request_repaint();
                }
            });
        }
    }

    pub fn count_mongo_all(
        &mut self,
        tab_id: u64,
        result_index: Option<usize>,
        collection: String,
    ) {
        let target_info = if result_index.is_some() {
            self.query_mut(tab_id)
                .map(|q| (q.target.driver.clone(), q.generation))
        } else {
            self.table_mut(tab_id)
                .map(|t| (t.target.driver.clone(), t.generation))
        };
        let Some((driver, generation)) = target_info else {
            return;
        };
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.rt.spawn(async move {
            let query = nightdb_core::model::TableQuery {
                table: collection.clone(),
                ..Default::default()
            };
            let result = driver
                .count_table(&query)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(AppEvent::MongoCountAll {
                tab: tab_id,
                generation,
                result_index,
                collection,
                result,
            });
            ctx.request_repaint();
        });
    }

    fn mongo_count_all_done(
        &mut self,
        tab_id: u64,
        generation: u64,
        result_index: Option<usize>,
        _collection: String,
        result: Result<u64, String>,
    ) {
        if let Some(idx) = result_index {
            let Some(q) = self.query_mut(tab_id) else {
                return;
            };
            if q.generation != generation {
                return;
            }
            q.mongo_view.counting_all = false;
            match result {
                Ok(total) => {
                    if let Some(rs) = q.results.get_mut(idx)
                        && let Some(mongo) = rs.result.mongo.as_mut()
                    {
                        mongo.total_count = Some(total);
                    }
                }
                Err(e) => {
                    self.toast(true, format!("Count All failed: {e}"));
                }
            }
        } else {
            let Some(t) = self.table_mut(tab_id) else {
                return;
            };
            if t.generation != generation {
                return;
            }
            t.mongo_view.counting_all = false;
            match result {
                Ok(total) => {
                    t.total = Some(total);
                    if let Some(res) = t.mongo_result.as_mut()
                        && let Some(mongo) = res.mongo.as_mut()
                    {
                        mongo.total_count = Some(total);
                    }
                }
                Err(e) => {
                    self.toast(true, format!("Count All failed: {e}"));
                }
            }
        }
    }

    fn script_done(
        &mut self,
        id: u64,
        generation: u64,
        result: Result<Vec<QueryResult>, String>,
        partial: Vec<QueryResult>,
    ) {
        if let Some(tab) = self.query_designer_mut(id) {
            if tab.generation != generation {
                return;
            }
            let elapsed = tab
                .running
                .take()
                .map_or(0, |t| t.elapsed().as_millis());
            let sql_fallback = tab.generated_sql();
            let mut log = Vec::new();
            tab.results.clear();
            match result {
                Ok(results) => {
                    for (i, r) in results.into_iter().enumerate() {
                        let sql = r
                            .executed_sql
                            .clone()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| sql_fallback.clone());
                        let status = match r.affected_rows {
                            Some(n) => format!("{n} rows affected"),
                            None => format!("{} rows", r.rows.len()),
                        };
                        tab.messages.push((
                            false,
                            format!("Statement {}: {status} ({} ms)", i + 1, r.elapsed_ms),
                        ));
                        log.push((sql, r.elapsed_ms, status, false));
                        if !r.columns.is_empty() {
                            tab.results.push(ResultSet::new(r));
                        }
                    }
                    tab.messages.push((false, format!("Finished in {elapsed} ms")));
                    tab.active_result = if tab.results.is_empty() {
                        tab.results.len()
                    } else {
                        0
                    };
                }
                Err(e) => {
                    tab.messages.push((true, e.clone()));
                    tab.active_result = 0;
                    log.push((sql_fallback, elapsed, e, true));
                }
            }
            for (sql, ms, status, error) in log {
                self.log(&sql, ms, status, error);
            }
            return;
        }
        let Some(tab) = self.query_mut(id) else {
            return;
        };
        if tab.generation != generation {
            return;
        }
        tab.mongo_debug.session = None;
        tab.mongo_debug.paused = None;
        let elapsed = tab
            .running
            .take()
            .map_or(0, |t| t.elapsed().as_millis());
        let key = tab.target.key.clone();
        let mut log: Vec<(String, u128, String, bool)> = Vec::new();
        let mut schema_changed = false;
        tab.results.clear();
        tab.console_logs.clear();
        let (results, error) = match result {
            Ok(results) => (results, None),
            Err(e) => (partial, Some(e)),
        };
        // Keep a tab for an empty result so it lines up with its statement.
        let several = results.len() > 1;
        for (i, mut r) in results.into_iter().enumerate() {
            let sql = r
                .executed_sql
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| tab.sql.clone());
            let logs = std::mem::take(&mut r.console_logs);
            if !logs.is_empty() {
                tab.console_logs.extend(logs);
            }
            let status = match r.affected_rows {
                Some(n) => format!("{n} rows affected"),
                None => format!("{} rows", r.rows.len()),
            };
            tab.messages.push((
                false,
                format!("Statement {}: {status} ({} ms)", i + 1, r.elapsed_ms),
            ));
            schema_changed |= changes_schema(&sql);
            // Results of one JS script share its source; record it in history once.
            if log.last().is_none_or(|(last, ..)| *last != sql) {
                log.push((sql, r.elapsed_ms, status, false));
            }
            if !r.columns.is_empty() || (several && r.mongo.is_some()) {
                tab.results.push(ResultSet::new(r));
            }
        }
        if !tab.console_logs.is_empty() {
            tab.messages.push((
                false,
                format!("Console: {} log entries", tab.console_logs.len()),
            ));
        }
        match error {
            None => {
                tab.messages.push((false, format!("Finished in {elapsed} ms")));
                tab.active_result = if tab.results.is_empty() {
                    tab.results.len()
                } else {
                    0
                };
            }
            Some(e) => {
                tab.messages.push((true, e.clone()));
                // Open Messages so the error is not hidden behind partial results.
                tab.active_result = tab.results.len() + tab.console_logs.len();
                log.clear();
                log.push((tab.sql.clone(), elapsed, e, true));
                // Earlier statements of the script may have run.
                schema_changed = changes_schema(&tab.sql);
            }
        }
        for (sql, ms, status, error) in log {
            self.log(&sql, ms, status, error);
        }
        if schema_changed {
            self.connect(key);
        }
    }

    pub fn copy_mongo_collections(&mut self, dlg: &crate::mongo_copy_dialog::MongoCopyDialog) {
        if self.mongo_copy_progress.active && !self.mongo_copy_progress.finished {
            self.toast(true, "A MongoDB copy is already in progress".to_string());
            return;
        }
        if !self.ensure_conn_writable(&dlg.dst_conn_id, "copy collections") {
            return;
        }
        let src_key = SessionKey {
            conn_id: dlg.src_conn_id.clone(),
            database: dlg.src_db.clone(),
        };
        let dst_key = SessionKey {
            conn_id: dlg.dst_conn_id.clone(),
            database: dlg.dst_db.clone(),
        };

        let resolve_driver = |key: &SessionKey| -> Result<std::sync::Arc<dyn nightdb_core::driver::DbDriver>, String> {
            if let Some(session) = self.sessions.get(key) {
                return Ok(session.driver.clone());
            }
            let Some(mut cfg) = self.config(&key.conn_id).cloned() else {
                return Err(format!("Connection '{}' not found", key.conn_id));
            };
            if !key.database.is_empty() {
                cfg.database = key.database.clone();
            }
            create_driver(&cfg).map_err(|e| e.to_string())
        };

        let src_driver = match resolve_driver(&src_key) {
            Ok(d) => d,
            Err(e) => {
                self.toast(true, format!("Source driver error: {e}"));
                return;
            }
        };
        let dst_driver = match resolve_driver(&dst_key) {
            Ok(d) => d,
            Err(e) => {
                self.toast(true, format!("Target driver error: {e}"));
                return;
            }
        };

        let src_db = dlg.src_db.clone();
        let dst_db = dlg.dst_db.clone();
        let views = dlg.views.clone();
        let replace_existing = dlg.replace_existing;
        let mut items = dlg.items.clone();
        for item in &mut items {
            item.drop_target = dlg.replace_existing;
            item.copy_indexes = dlg.restore_indexes;
            if !dst_db.trim().is_empty() {
                item.target_db = Some(dst_db.clone());
            }
        }
        let conflict_mode = match dlg.conflict_mode {
            1 => nightdb_drivers::mongo::MongoCopyConflictMode::SkipExisting,
            2 => nightdb_drivers::mongo::MongoCopyConflictMode::ErrorOnDuplicate,
            _ => nightdb_drivers::mongo::MongoCopyConflictMode::OverwriteSameId,
        };

        let cancel_flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let tuning = std::sync::Arc::new(nightdb_drivers::mongo::MongoCopyTuning::new(
            dlg.src_conn_id == dlg.dst_conn_id,
        ));
        self.mongo_copy_progress = crate::mongo_copy_dialog::MongoCopyProgressState {
            active: true,
            tuning: Some(tuning.clone()),
            is_database_copy: dlg.is_database_copy,
            src_db: src_db.clone(),
            dst_db: dst_db.clone(),
            progress: nightdb_drivers::mongo::MongoCopyProgress {
                phase: "Preparing copy…".to_string(),
                collection_total: items.len(),
                ..Default::default()
            },
            finished: false,
            result: None,
            cancel_flag: cancel_flag.clone(),
            ..Default::default()
        };

        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.rt.spawn(async move {
            let report = match (
                src_driver
                    .as_any()
                    .and_then(|a| a.downcast_ref::<nightdb_drivers::mongo::MongoDriver>()),
                dst_driver
                    .as_any()
                    .and_then(|a| a.downcast_ref::<nightdb_drivers::mongo::MongoDriver>()),
            ) {
                (Some(src), Some(dst)) => {
                    let coll_res = if !items.is_empty() {
                        nightdb_drivers::mongo::copy_collections_with_progress(
                            src,
                            &src_db,
                            dst,
                            &dst_db,
                            &items,
                            conflict_mode,
                            &tuning,
                            Some(&cancel_flag),
                            |progress| {
                                let _ = tx.send(AppEvent::MongoCopyProgress(progress));
                                ctx.request_repaint();
                            },
                        )
                        .await
                    } else {
                        Ok(Default::default())
                    };
                    match coll_res {
                        Ok(r) => {
                            if cancel_flag.load(std::sync::atomic::Ordering::Relaxed) {
                                Err("Copy cancelled by user".to_string())
                            } else {
                                let view_res = if !views.is_empty() {
                                    let _ = tx.send(AppEvent::MongoCopyProgress(
                                        nightdb_drivers::mongo::MongoCopyProgress {
                                            phase: "Copying views".to_string(),
                                            collection: format!("{} view(s)", views.len()),
                                            collection_index: items.len(),
                                            collection_total: items.len(),
                                            docs_copied: 0,
                                            docs_total: None,
                                            total_docs_copied: r.copied_docs,
                                            total_indexes_copied: r.copied_indexes,
                                            server_side: true,
                                        },
                                    ));
                                    ctx.request_repaint();
                                    nightdb_drivers::mongo::copy_views(
                                        src,
                                        &src_db,
                                        dst,
                                        &dst_db,
                                        &views,
                                        replace_existing,
                                    )
                                    .await
                                } else {
                                    Ok(0)
                                };
                                view_res.map(|vc| {
                                    if vc > 0 {
                                        format!(
                                            "Copied {} document(s), {} index(es), {} collection(s), {} view(s)",
                                            r.copied_docs, r.copied_indexes, r.collections_processed, vc
                                        )
                                    } else {
                                        format!(
                                            "Copied {} document(s), {} index(es) across {} collection(s)",
                                            r.copied_docs, r.copied_indexes, r.collections_processed
                                        )
                                    }
                                })
                                .map_err(|e| e.to_string())
                            }
                        }
                        Err(e) => Err(e.to_string()),
                    }
                }
                _ => Err("Source or target connection is not a MongoDB driver".to_string()),
            };
            let _ = tx.send(AppEvent::MongoCopied {
                target: dst_key,
                report,
            });
            ctx.request_repaint();
        });
    }

    fn resolve_mongo_driver(&self, key: &SessionKey) -> Result<std::sync::Arc<dyn nightdb_core::driver::DbDriver>, String> {
        if let Some(session) = self.sessions.get(key) {
            return Ok(session.driver.clone());
        }
        let server_key = SessionKey {
            conn_id: key.conn_id.clone(),
            database: String::new(),
        };
        if let Some(session) = self.sessions.get(&server_key) {
            return Ok(session.driver.clone());
        }
        let Some(mut cfg) = self.config(&key.conn_id).cloned() else {
            return Err(format!("Connection '{}' not found", key.conn_id));
        };
        if !key.database.is_empty() {
            cfg.database = key.database.clone();
        }
        create_driver(&cfg).map_err(|e| e.to_string())
    }

    pub fn create_mongo_collection(&mut self, key: SessionKey, coll_name: String) {
        if !self.ensure_conn_writable(&key.conn_id, "create collection") {
            return;
        }
        let driver = match self.resolve_mongo_driver(&key) {
            Ok(d) => d,
            Err(e) => {
                self.toast(true, e);
                return;
            }
        };
        let db_name = key.database.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.rt.spawn(async move {
            let report = match driver
                .as_any()
                .and_then(|a| a.downcast_ref::<nightdb_drivers::mongo::MongoDriver>())
            {
                Some(m) => nightdb_drivers::mongo::create_collection(m, &db_name, &coll_name)
                    .await
                    .map(|_| format!("Created collection `{db_name}.{coll_name}`"))
                    .map_err(|e| e.to_string()),
                None => Err("Not a MongoDB driver".to_string()),
            };
            let _ = tx.send(AppEvent::MongoCopied {
                target: key,
                report,
            });
            ctx.request_repaint();
        });
    }

    /// Copies a collection with its indexes into a new one in the same database.
    pub fn backup_mongo_collection(&mut self, key: SessionKey, name: String, backup: String) {
        if self.mongo_copy_progress.active && !self.mongo_copy_progress.finished {
            self.toast(true, "A MongoDB copy is already in progress".to_string());
            return;
        }
        if backup.is_empty() {
            self.toast(true, "Backup collection name cannot be empty".to_string());
            return;
        }
        if !self.ensure_conn_writable(&key.conn_id, "backup collection") {
            return;
        }
        let driver = match self.resolve_mongo_driver(&key) {
            Ok(d) => d,
            Err(e) => {
                self.toast(true, e);
                return;
            }
        };

        let cancel_flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.mongo_copy_progress = crate::mongo_copy_dialog::MongoCopyProgressState {
            active: true,
            src_db: key.database.clone(),
            dst_db: key.database.clone(),
            progress: nightdb_drivers::mongo::MongoCopyProgress {
                phase: "Preparing backup…".to_string(),
                collection: name.clone(),
                collection_total: 1,
                ..Default::default()
            },
            cancel_flag: cancel_flag.clone(),
            ..Default::default()
        };

        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.rt.spawn(async move {
            let report = match driver
                .as_any()
                .and_then(|a| a.downcast_ref::<nightdb_drivers::mongo::MongoDriver>())
            {
                Some(m) => nightdb_drivers::mongo::backup_collection(
                    m,
                    &key.database,
                    &name,
                    &backup,
                    Some(&cancel_flag),
                    |progress| {
                        let _ = tx.send(AppEvent::MongoCopyProgress(progress));
                        ctx.request_repaint();
                    },
                )
                .await
                .map(|r| {
                    format!(
                        "Backed up `{name}` to `{backup}`: {} document(s), {} index(es)",
                        r.copied_docs, r.copied_indexes
                    )
                })
                .map_err(|e| e.to_string()),
                None => Err("Not a MongoDB driver".to_string()),
            };
            let _ = tx.send(AppEvent::MongoCopied {
                target: key,
                report,
            });
            ctx.request_repaint();
        });
    }

    pub fn rename_mongo_collection(
        &mut self,
        key: SessionKey,
        old_name: String,
        new_name: String,
    ) {
        if !self.ensure_conn_writable(&key.conn_id, "rename collection") {
            return;
        }
        let driver = match self.resolve_mongo_driver(&key) {
            Ok(d) => d,
            Err(e) => {
                self.toast(true, e);
                return;
            }
        };
        let db_name = key.database.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.rt.spawn(async move {
            let report = match driver
                .as_any()
                .and_then(|a| a.downcast_ref::<nightdb_drivers::mongo::MongoDriver>())
            {
                Some(m) => nightdb_drivers::mongo::rename_collection(
                    m, &db_name, &old_name, &new_name,
                )
                .await
                .map(|_| format!("Renamed `{old_name}` to `{new_name}`"))
                .map_err(|e| e.to_string()),
                None => Err("Not a MongoDB driver".to_string()),
            };
            let _ = tx.send(AppEvent::MongoCopied {
                target: key,
                report,
            });
            ctx.request_repaint();
        });
    }

    pub fn rename_mongo_database(&mut self, key: SessionKey, new_db: String) {
        if !self.ensure_conn_writable(&key.conn_id, "rename database") {
            return;
        }
        let driver = match self.resolve_mongo_driver(&key) {
            Ok(d) => d,
            Err(e) => {
                self.toast(true, e);
                return;
            }
        };
        let old_db = key.database.clone();
        self.sessions.remove(&key);
        let target = SessionKey {
            conn_id: key.conn_id.clone(),
            database: new_db.clone(),
        };
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.rt.spawn(async move {
            let report = match driver
                .as_any()
                .and_then(|a| a.downcast_ref::<nightdb_drivers::mongo::MongoDriver>())
            {
                Some(m) => nightdb_drivers::mongo::rename_database(m, &old_db, &new_db)
                    .await
                    .map(|_| format!("Renamed database `{old_db}` to `{new_db}`"))
                    .map_err(|e| e.to_string()),
                None => Err("Not a MongoDB driver".to_string()),
            };
            let _ = tx.send(AppEvent::MongoCopied { target, report });
            ctx.request_repaint();
        });
    }

    pub fn clear_mongo_collections(&mut self, key: SessionKey, names: Vec<String>) {
        if !self.ensure_conn_writable(&key.conn_id, "clear collections") {
            return;
        }
        let driver = match self.resolve_mongo_driver(&key) {
            Ok(d) => d,
            Err(e) => {
                self.toast(true, e);
                return;
            }
        };
        let db_name = key.database.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.rt.spawn(async move {
            let report = match driver
                .as_any()
                .and_then(|a| a.downcast_ref::<nightdb_drivers::mongo::MongoDriver>())
            {
                Some(m) => {
                    let mut total = 0_u64;
                    let mut err = None;
                    for coll in &names {
                        match nightdb_drivers::mongo::clear_collection(m, &db_name, coll).await {
                            Ok(n) => total += n,
                            Err(e) => {
                                err = Some(e.to_string());
                                break;
                            }
                        }
                    }
                    match err {
                        Some(e) => Err(e),
                        None => Ok(format!(
                            "Cleared {total} document(s) from {} collection(s)",
                            names.len()
                        )),
                    }
                }
                None => Err("Not a MongoDB driver".to_string()),
            };
            let _ = tx.send(AppEvent::MongoCopied {
                target: key,
                report,
            });
            ctx.request_repaint();
        });
    }

    pub fn drop_mongo_collections(&mut self, key: SessionKey, names: Vec<String>) {
        if !self.ensure_conn_writable(&key.conn_id, "drop collections") {
            return;
        }
        let driver = match self.resolve_mongo_driver(&key) {
            Ok(d) => d,
            Err(e) => {
                self.toast(true, e);
                return;
            }
        };
        let db_name = key.database.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.rt.spawn(async move {
            let report = match driver
                .as_any()
                .and_then(|a| a.downcast_ref::<nightdb_drivers::mongo::MongoDriver>())
            {
                Some(m) => {
                    let mut err = None;
                    for coll in &names {
                        if let Err(e) =
                            nightdb_drivers::mongo::drop_collection(m, &db_name, coll).await
                        {
                            err = Some(e.to_string());
                            break;
                        }
                    }
                    match err {
                        Some(e) => Err(e),
                        None => Ok(format!("Dropped {} collection(s)/view(s)", names.len())),
                    }
                }
                None => Err("Not a MongoDB driver".to_string()),
            };
            let _ = tx.send(AppEvent::MongoCopied {
                target: key,
                report,
            });
            ctx.request_repaint();
        });
    }

    pub fn drop_mongo_databases(&mut self, keys: Vec<SessionKey>) {
        let Some(first) = keys.first() else {
            return;
        };
        let conn_id = first.conn_id.clone();
        if !self.ensure_conn_writable(&conn_id, "drop database") {
            return;
        }
        let driver = match self.resolve_mongo_driver(first) {
            Ok(d) => d,
            Err(e) => {
                self.toast(true, e);
                return;
            }
        };
        let db_names: Vec<String> = keys.iter().map(|k| k.database.clone()).collect();
        self.spawn(async move {
            let mut dropped = Vec::new();
            let mut errors = Vec::new();
            match driver
                .as_any()
                .and_then(|a| a.downcast_ref::<nightdb_drivers::mongo::MongoDriver>())
            {
                Some(m) => {
                    for db_name in db_names {
                        match nightdb_drivers::mongo::drop_database(m, &db_name).await {
                            Ok(_) => dropped.push(db_name),
                            Err(e) => errors.push((db_name, e.to_string())),
                        }
                    }
                }
                None => {
                    for db_name in db_names {
                        errors.push((db_name, "Not a MongoDB driver".to_string()));
                    }
                }
            }
            AppEvent::DatabasesDropped {
                conn_id,
                dropped,
                errors,
            }
        });
    }

    pub fn drop_sql_databases(&mut self, keys: Vec<SessionKey>, kind: DbKind, force: bool) {
        let Some(first) = keys.first() else {
            return;
        };
        let conn_id = first.conn_id.clone();
        if !self.ensure_conn_writable(&conn_id, "drop database") {
            return;
        }
        let driver = match self.driver_for_admin_db_op(&conn_id) {
            Ok(d) => d,
            Err(e) => {
                self.toast(true, e);
                return;
            }
        };
        let db_names: Vec<String> = keys.iter().map(|k| k.database.clone()).collect();
        let drivers_to_close = self.disconnect_database_sessions(&conn_id, &db_names);
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.rt.spawn(async move {
            let total = db_names.len();
            let send_progress = |status: String, completed: usize| {
                let _ = tx.send(AppEvent::DropDatabaseProgress {
                    status,
                    completed,
                    total,
                });
                ctx.request_repaint();
            };

            let had_local = !drivers_to_close.is_empty();
            if had_local {
                send_progress("Closing active NightDB connections...".to_string(), 0);
                for d in &drivers_to_close {
                    d.close().await;
                }
                drop(drivers_to_close);
                // Give the server backend a moment to tear down the closed socket.
                tokio::time::sleep(std::time::Duration::from_millis(120)).await;
            }

            let mut dropped = Vec::new();
            let mut errors = Vec::new();
            let max_retries = if had_local { 8 } else { 3 };
            for (idx, db_name) in db_names.into_iter().enumerate() {
                send_progress(format!("Dropping database '{db_name}'..."), idx);
                match nightdb_core::db_admin::build_drop_database_sql(kind, &db_name, force) {
                    Ok(sql) => {
                        let mut res = driver.execute_script(&sql, 100).await;
                        let mut attempt = 0;
                        while let Err(ref e) = res
                            && attempt < max_retries
                            && e.to_string().contains("is being accessed")
                        {
                            attempt += 1;
                            send_progress(
                                format!(
                                    "Waiting for connections to '{db_name}' to close ({attempt}/{max_retries})..."
                                ),
                                idx,
                            );
                            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                            res = driver.execute_script(&sql, 100).await;
                        }
                        match res {
                            Ok(_) => {
                                dropped.push(db_name);
                                send_progress(
                                    format!("Dropped {}/{total} database(s)...", idx + 1),
                                    idx + 1,
                                );
                            }
                            Err(e) => errors.push((db_name, e.to_string())),
                        }
                    }
                    Err(e) => errors.push((db_name, e)),
                }
            }
            let _ = tx.send(AppEvent::DatabasesDropped {
                conn_id,
                dropped,
                errors,
            });
            ctx.request_repaint();
        });
    }

    pub fn update_mongo_document(
        &mut self,
        key: SessionKey,
        collection: String,
        id_value: nightdb_core::mongo::MongoValue,
        new_doc: nightdb_core::mongo::MongoValue,
    ) {
        if !self.ensure_conn_writable(&key.conn_id, "update document") {
            return;
        }
        let Some(driver) = self.sessions.get(&key).map(|s| s.driver.clone()) else {
            self.toast(true, "Not connected to MongoDB.".to_string());
            return;
        };
        let coll_lit =
            serde_json::to_string(&collection).unwrap_or_else(|_| format!("{collection:?}"));
        let id_lit = id_value.to_shell_json(0);
        let doc_lit = new_doc.to_shell_json(0);
        let script =
            format!("db.getCollection({coll_lit}).replaceOne({{ _id: {id_lit} }}, {doc_lit})");
        self.spawn(async move {
            let res = driver
                .execute_script(&script, 1)
                .await
                .map(|_| format!("Updated document in `{collection}`"))
                .map_err(|e| e.to_string());
            AppEvent::MongoDocUpdated(res)
        });
    }

    pub fn execute_admin_sql(
        &mut self,
        key: SessionKey,
        sql: String,
        description: String,
        refresh_server: bool,
        dropped_database: Option<String>,
        use_maintenance_db: bool,
    ) {
        if !self.ensure_conn_writable(&key.conn_id, &description) {
            return;
        }
        let driver_res = if use_maintenance_db {
            self.driver_for_admin_db_op(&key.conn_id)
        } else {
            self.driver_for_session_or_conn(&key)
        };
        let driver = match driver_res {
            Ok(d) => d,
            Err(e) => {
                self.toast(true, e);
                return;
            }
        };
        let drivers_to_close = if use_maintenance_db
            && let Some(ref db_name) = dropped_database
        {
            self.disconnect_database_sessions(&key.conn_id, std::slice::from_ref(db_name))
        } else {
            Vec::new()
        };
        let desc = description.clone();
        self.spawn(async move {
            let had_local = !drivers_to_close.is_empty();
            if had_local {
                for d in &drivers_to_close {
                    d.close().await;
                }
                drop(drivers_to_close);
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            let mut exec_res = driver.execute_script(&sql, 100).await;
            let mut attempt = 0;
            while let Err(ref e) = exec_res
                && had_local
                && attempt < 5
                && e.to_string().contains("is being accessed")
            {
                attempt += 1;
                tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                exec_res = driver.execute_script(&sql, 100).await;
            }
            let res = exec_res
                .map(|_| format!("{desc} succeeded."))
                .map_err(|e| e.to_string());
            AppEvent::AdminSqlDone {
                key,
                description: desc,
                refresh_server,
                dropped_database,
                result: res,
            }
        });
    }

    pub fn load_db_settings(&mut self, key: SessionKey, kind: DbKind) {
        let Some(sql) = nightdb_core::db_admin::build_database_settings_query(kind, &key.database) else {
            if let Some(dlg) = &mut self.db_settings_dlg {
                dlg.loading = false;
                dlg.error = Some("Database settings are not supported for this engine.".into());
            }
            return;
        };
        let driver = match self.driver_for_session_or_conn(&key) {
            Ok(d) => d,
            Err(e) => {
                if let Some(dlg) = &mut self.db_settings_dlg {
                    dlg.loading = false;
                    dlg.error = Some(e);
                }
                return;
            }
        };
        self.spawn(async move {
            let result = driver
                .execute_script(&sql, 100)
                .await
                .map_err(|e| e.to_string());
            AppEvent::DbSettingsLoaded { key, result }
        });
    }

    pub fn apply_db_settings(&mut self, key: SessionKey, kind: DbKind, stmts: Vec<String>) {
        if !self.ensure_conn_writable(&key.conn_id, "update database settings") {
            return;
        }
        let driver = match self.driver_for_session_or_conn(&key) {
            Ok(d) => d,
            Err(e) => {
                self.toast(true, e);
                return;
            }
        };
        let sql = stmts.join("\n");
        let reload_sql = nightdb_core::db_admin::build_database_settings_query(kind, &key.database);
        if let Some(dlg) = &mut self.db_settings_dlg {
            dlg.applying = true;
        }
        self.spawn(async move {
            let res = driver.execute_script(&sql, 100).await;
            match res {
                Ok(_) => {
                    if let Some(q) = reload_sql {
                        let reloaded = driver.execute_script(&q, 100).await.map_err(|e| e.to_string());
                        AppEvent::DbSettingsLoaded { key, result: reloaded }
                    } else {
                        AppEvent::DbSettingsLoaded {
                            key,
                            result: Ok(Vec::new()),
                        }
                    }
                }
                Err(e) => AppEvent::DbSettingsLoaded {
                    key,
                    result: Err(e.to_string()),
                },
            }
        });
    }

    pub fn load_db_storage(&mut self, key: SessionKey, kind: DbKind) {
        let Some(sql) = nightdb_core::db_admin::build_storage_breakdown_query(kind, &key.database)
        else {
            if let Some(dlg) = &mut self.db_tools_dlg {
                dlg.storage_loading = false;
                dlg.storage_error = Some("Storage breakdown is not supported for this engine.".into());
            }
            return;
        };
        let driver = match self.driver_for_session_or_conn(&key) {
            Ok(d) => d,
            Err(e) => {
                if let Some(dlg) = &mut self.db_tools_dlg {
                    dlg.storage_loading = false;
                    dlg.storage_error = Some(e);
                }
                return;
            }
        };
        self.spawn(async move {
            let result = driver
                .execute_script(&sql, 2000)
                .await
                .map_err(|e| e.to_string());
            AppEvent::DbStorageLoaded { key, result }
        });
    }

    pub fn load_db_activity(&mut self, key: SessionKey, kind: DbKind) {
        let Some(sql) = nightdb_core::db_admin::build_process_list_query(kind) else {
            if let Some(dlg) = &mut self.db_tools_dlg {
                dlg.activity_loading = false;
            }
            return;
        };
        let driver = match self.driver_for_session_or_conn(&key) {
            Ok(d) => d,
            Err(e) => {
                if let Some(dlg) = &mut self.db_tools_dlg {
                    dlg.activity_loading = false;
                    dlg.activity_error = Some(e);
                }
                return;
            }
        };
        self.spawn(async move {
            let result = driver
                .execute_script(&sql, 500)
                .await
                .map_err(|e| e.to_string());
            AppEvent::DbActivityLoaded { key, result }
        });
    }

    pub fn kill_db_process(&mut self, key: SessionKey, kind: DbKind, pid: String) {
        if !self.ensure_conn_writable(&key.conn_id, "kill process") {
            return;
        }
        let sql = match nightdb_core::db_admin::build_kill_process_sql(kind, &pid) {
            Ok(s) => s,
            Err(e) => {
                self.toast(true, e);
                return;
            }
        };
        let driver = match self.driver_for_session_or_conn(&key) {
            Ok(d) => d,
            Err(e) => {
                self.toast(true, e);
                return;
            }
        };
        let reload_sql = nightdb_core::db_admin::build_process_list_query(kind);
        self.spawn(async move {
            match driver.execute_script(&sql, 10).await {
                Ok(_) => {
                    if let Some(q) = reload_sql {
                        let result = driver.execute_script(&q, 500).await.map_err(|e| e.to_string());
                        AppEvent::DbActivityLoaded { key, result }
                    } else {
                        AppEvent::DbActivityLoaded {
                            key,
                            result: Ok(Vec::new()),
                        }
                    }
                }
                Err(e) => AppEvent::DbActivityLoaded {
                    key,
                    result: Err(e.to_string()),
                },
            }
        });
    }

    pub fn run_db_maintenance(&mut self, key: SessionKey, label: String, sql: String) {
        if !self.ensure_conn_writable(&key.conn_id, &label) {
            return;
        }
        let driver = match self.driver_for_session_or_conn(&key) {
            Ok(d) => d,
            Err(e) => {
                self.toast(true, e);
                return;
            }
        };
        if let Some(dlg) = &mut self.db_tools_dlg {
            dlg.maint_running = true;
        }
        self.spawn(async move {
            let result = driver
                .execute_script(&sql, 500)
                .await
                .map_err(|e| e.to_string());
            AppEvent::DbMaintenanceDone { key, label, result }
        });
    }

    fn driver_for_session_or_conn(
        &self,
        key: &SessionKey,
    ) -> Result<std::sync::Arc<dyn nightdb_core::driver::DbDriver>, String> {
        if let Some(session) = self.sessions.get(key)
            && matches!(session.status, SessionStatus::Ready)
        {
            return Ok(session.driver.clone());
        }
        let mut cfg = self
            .resolved_config(&key.conn_id)
            .ok_or_else(|| "Connection configuration not found.".to_string())?;
        if !key.database.is_empty() {
            cfg.database = key.database.clone();
        }
        create_driver(&cfg).map_err(|e| e.to_string())
    }

    /// Disconnect any open NightDB sessions and tab drivers targeting the given
    /// databases so server-side DROP/RENAME DATABASE commands are not blocked by our own pool.
    fn disconnect_database_sessions(
        &mut self,
        conn_id: &str,
        db_names: &[String],
    ) -> Vec<std::sync::Arc<dyn nightdb_core::driver::DbDriver>> {
        let mut drivers = Vec::new();
        for db in db_names {
            let db_key = SessionKey {
                conn_id: conn_id.to_string(),
                database: db.clone(),
            };
            if let Some(session) = self.sessions.remove(&db_key) {
                drivers.push(session.driver);
            }
        }
        let server_matches = if let Some(cfg) = self.resolved_config(conn_id) {
            let default_db = if cfg.database.is_empty() && cfg.kind == DbKind::Postgres {
                cfg.username.as_str()
            } else {
                cfg.database.as_str()
            };
            !default_db.is_empty() && db_names.iter().any(|db| db == default_db)
        } else {
            false
        };
        if server_matches {
            let server_key = SessionKey {
                conn_id: conn_id.to_string(),
                database: String::new(),
            };
            if let Some(session) = self.sessions.remove(&server_key) {
                drivers.push(session.driver);
            }
        }
        for tab in &self.tabs {
            if let Some(target) = tab.target()
                && target.key.conn_id == conn_id
                && (db_names.iter().any(|db| db == &target.key.database)
                    || (server_matches && target.key.database.is_empty()))
            {
                drivers.push(target.driver.clone());
            }
        }
        drivers
    }

    fn driver_for_admin_db_op(
        &self,
        conn_id: &str,
    ) -> Result<std::sync::Arc<dyn nightdb_core::driver::DbDriver>, String> {
        let mut cfg = self
            .resolved_config(conn_id)
            .ok_or_else(|| "Connection configuration not found.".to_string())?;
        let maintenance_db = match cfg.kind {
            DbKind::Postgres => "postgres",
            DbKind::Mssql => "master",
            _ => "",
        };
        let server_uses_maintenance_db = if maintenance_db.is_empty() {
            cfg.database.is_empty()
        } else {
            cfg.database.eq_ignore_ascii_case(maintenance_db)
        };
        let server_key = SessionKey {
            conn_id: conn_id.to_string(),
            database: String::new(),
        };
        if server_uses_maintenance_db
            && let Some(session) = self.sessions.get(&server_key)
            && matches!(session.status, SessionStatus::Ready)
        {
            return Ok(session.driver.clone());
        }
        cfg.database = maintenance_db.to_string();
        create_driver(&cfg).map_err(|e| e.to_string())
    }

    fn driver_for_connection(
        &self,
        conn_id: &str,
    ) -> Result<std::sync::Arc<dyn nightdb_core::driver::DbDriver>, String> {
        if let Some((_, session)) = self
            .sessions
            .iter()
            .find(|(k, s)| k.conn_id == conn_id && matches!(s.status, SessionStatus::Ready))
        {
            return Ok(session.driver.clone());
        }
        let cfg = self
            .resolved_config(conn_id)
            .ok_or_else(|| "Connection configuration not found.".to_string())?;
        create_driver(&cfg).map_err(|e| e.to_string())
    }

    pub fn start_mysql_export(
        &mut self,
        conn_id: String,
        databases: Vec<String>,
        options: nightdb_core::dump::DumpOptions,
        destination: std::path::PathBuf,
    ) {
        if self.db_dump_progress.active {
            self.toast(true, "Another export/import operation is already running.".into());
            return;
        }
        let driver = match self.driver_for_connection(&conn_id) {
            Ok(d) => d,
            Err(e) => {
                self.toast(true, e);
                return;
            }
        };
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.db_dump_progress = crate::db_dump_dialog::DbDumpProgressState {
            active: true,
            is_import: false,
            progress: nightdb_core::dump::DumpProgress {
                phase: "Exporting".into(),
                database: databases.first().cloned().unwrap_or_default(),
                db_index: 1,
                db_total: databases.len(),
                ..Default::default()
            },
            cancel_flag: cancel.clone(),
        };
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.rt.spawn(async move {
            let res = nightdb_drivers::mysql_dump::export_mysql_databases(
                &driver,
                &databases,
                &options,
                &destination,
                &cancel,
                |progress| {
                    let _ = tx.send(AppEvent::DumpProgress(progress));
                    ctx.request_repaint();
                },
            )
            .await
            .map_err(|e| e.to_string());
            let _ = tx.send(AppEvent::DumpFinished(res, conn_id));
            ctx.request_repaint();
        });
    }

    pub fn start_mysql_import(
        &mut self,
        conn_id: String,
        source_path: std::path::PathBuf,
        target_database: Option<String>,
    ) {
        if self.db_dump_progress.active {
            self.toast(true, "Another export/import operation is already running.".into());
            return;
        }
        if !self.ensure_conn_writable(&conn_id, "import database") {
            return;
        }
        let driver = match self.driver_for_connection(&conn_id) {
            Ok(d) => d,
            Err(e) => {
                self.toast(true, e);
                return;
            }
        };
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.db_dump_progress = crate::db_dump_dialog::DbDumpProgressState {
            active: true,
            is_import: true,
            progress: nightdb_core::dump::DumpProgress {
                phase: "Importing".into(),
                database: target_database.clone().unwrap_or_default(),
                db_index: 1,
                db_total: 1,
                ..Default::default()
            },
            cancel_flag: cancel.clone(),
        };
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.rt.spawn(async move {
            let res = nightdb_drivers::mysql_dump::import_mysql_path(
                &driver,
                &source_path,
                target_database.as_deref(),
                &cancel,
                |progress| {
                    let _ = tx.send(AppEvent::DumpProgress(progress));
                    ctx.request_repaint();
                },
            )
            .await
            .map_err(|e| e.to_string());
            let _ = tx.send(AppEvent::DumpFinished(res, conn_id));
            ctx.request_repaint();
        });
    }

    pub fn open_mcp_tab(&mut self) {
        self.settings.ensure_mcp_token();
        self.mcp.attention_requested = false;
        if let Some(existing_id) = self.tabs.iter().find_map(|t| match t {
            WorkspaceTab::Mcp(m) => Some(m.id),
            _ => None,
        }) {
            self.active_tab = Some(existing_id);
            self.tab_manager.scroll_to_active_tab = true;
            return;
        }
        self.next_tab_id += 1;
        let id = self.next_tab_id;
        self.push_tab_or_replace_preview(
            WorkspaceTab::Mcp(Box::new(McpTab {
                id,
                title: "MCP Server".to_string(),
                pinned: false,
                preview: true,
                color: crate::theme::TabColor::None,
            })),
            true,
        );
        self.active_tab = Some(id);
        self.tab_manager.scroll_to_active_tab = true;
    }

    pub fn sync_mcp_connections(&self) {
        if let Some(rt) = &self.mcp.runtime {
            rt.set_connections(self.connections.clone());
        }
    }

    pub fn sync_mcp_databases(&self) {
        if let Some(rt) = &self.mcp.runtime {
            rt.set_databases(self.catalog.databases.clone());
        }
    }

    pub fn toggle_mcp_server(&mut self) {
        if self.mcp.enabled || self.mcp.runtime.is_some() {
            self.mcp.attention_requested = false;
            if let Some(rt) = self.mcp.runtime.take() {
                rt.stop();
            }
            self.mcp.enabled = false;
            for mut req in self.mcp.pending_requests.drain(..) {
                if let Some(tx) = req.responder.take() {
                    let _ = tx.send(crate::mcp_server::McpApprovalDecision::Reject {
                        reason: t!("mcp.server.stopped_reject_reason").into_owned(),
                    });
                }
            }
            self.toast(false, t!("mcp.server.stopped_toast").into_owned());
        } else {
            self.settings.ensure_mcp_token();
            let runtime = crate::mcp_server::McpServerRuntime::start(
                &self.rt,
                self.settings.mcp_port,
                self.settings.mcp_token.clone(),
                self.settings.mcp_policy,
                self.connections.clone(),
                self.catalog.databases.clone(),
                self.tx.clone(),
                self.ctx.clone(),
            );
            self.mcp.runtime = Some(runtime);
            self.mcp.enabled = true;
        }
    }

    pub fn handle_mcp_actions(&mut self, actions: Vec<crate::mcp_view::McpUiAction>) {
        use crate::mcp_server::McpApprovalDecision;
        use crate::mcp_view::McpUiAction;

        for action in actions {
            match action {
                McpUiAction::ToggleServer => self.toggle_mcp_server(),
                McpUiAction::SetPolicy(pol) => {
                    self.settings.mcp_policy = pol;
                    self.settings.save();
                    if let Some(rt) = &self.mcp.runtime {
                        rt.set_policy(pol);
                    }
                }
                McpUiAction::SetPort(new_port) => {
                    if self.settings.mcp_port != new_port {
                        self.settings.mcp_port = new_port;
                        self.settings.save();
                        if self.mcp.enabled {
                            self.toggle_mcp_server();
                            self.toggle_mcp_server();
                        } else {
                            self.toast(false, t!("mcp.server.port_set", port = new_port).into_owned());
                        }
                    }
                }
                McpUiAction::ApproveRequest(req_id) => {
                    if let Some(pos) = self.mcp.pending_requests.iter().position(|r| r.id == req_id) {
                        let mut req = self.mcp.pending_requests.remove(pos);
                        if let Some(tx) = req.responder.take() {
                            let edited = if req.edited_query != req.query_text {
                                Some(req.edited_query.clone())
                            } else {
                                None
                            };
                            let _ = tx.send(McpApprovalDecision::Approve { edited_query: edited });
                        }
                    }
                }
                McpUiAction::RejectRequest(req_id, reason) => {
                    if let Some(pos) = self.mcp.pending_requests.iter().position(|r| r.id == req_id) {
                        let mut req = self.mcp.pending_requests.remove(pos);
                        if let Some(tx) = req.responder.take() {
                            let _ = tx.send(McpApprovalDecision::Reject { reason });
                        }
                    }
                }
                McpUiAction::ApproveAll => {
                    for mut req in self.mcp.pending_requests.drain(..) {
                        if let Some(tx) = req.responder.take() {
                            let edited = if req.edited_query != req.query_text {
                                Some(req.edited_query.clone())
                            } else {
                                None
                            };
                            let _ = tx.send(McpApprovalDecision::Approve { edited_query: edited });
                        }
                    }
                }
                McpUiAction::RejectAll => {
                    for mut req in self.mcp.pending_requests.drain(..) {
                        if let Some(tx) = req.responder.take() {
                            let _ = tx.send(McpApprovalDecision::Reject {
                                reason: t!("mcp.server.bulk_rejected_reason").into_owned(),
                            });
                        }
                    }
                }
                McpUiAction::StopExecution(exec_id, reason) => {
                    if let Some(exec) = self.mcp.active_executions.iter_mut().find(|e| e.id == exec_id) {
                        exec.stopping = true;
                        if let Ok(mut guard) = exec.abort_reason.lock() {
                            *guard = reason;
                        }
                        if let Some(tx) = exec.cancel_tx.take() {
                            let _ = tx.send(());
                        }
                        if let Some(driver) = exec.driver.clone() {
                            self.rt.spawn(async move {
                                driver.cancel().await;
                            });
                        }
                    }
                }
                McpUiAction::ClearLog => {
                    self.mcp.activity_log.clear();
                }
                McpUiAction::OpenInQueryTab {
                    server_id,
                    database,
                    query,
                } => {
                    let key = SessionKey {
                        conn_id: server_id,
                        database,
                    };
                    self.open_query(&key, None, query);
                }
            }
        }
    }
}

/// Column metadata of the table, in the order the server returned the columns.
fn merge_columns(table: &[ColumnInfo], result: Vec<ColumnInfo>) -> Vec<ColumnInfo> {
    if result.is_empty() {
        return table.to_vec();
    }
    result
        .into_iter()
        .map(|c| {
            table
                .iter()
                .find(|t| t.name == c.name)
                .cloned()
                .unwrap_or(c)
        })
        .collect()
}

fn changes_schema(sql: &str) -> bool {
    nightdb_core::sql::tokenize(sql, DbKind::Sqlite)
        .into_iter()
        .filter(|(kind, _)| *kind == nightdb_core::sql::TokenKind::Keyword)
        .any(|(_, range)| {
            ["CREATE", "DROP", "ALTER", "RENAME"]
                .iter()
                .any(|k| sql[range.clone()].eq_ignore_ascii_case(k))
        })
}

fn is_auth_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    [
        "password",
        "authentication failed",
        "auth failed",
        "auth error",
        "access denied",
        "login failed",
        "28p01",
        "28000",
        "scram",
        "sasl",
        "unauthorized",
        "invalid credentials",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn cell_str(cell: &nightdb_core::model::CellValue) -> String {
    use nightdb_core::model::CellValue;
    match cell {
        CellValue::Null => String::new(),
        other => other.as_display_string(),
    }
}

fn cell_u64(cell: &nightdb_core::model::CellValue) -> u64 {
    use nightdb_core::model::CellValue;
    match cell {
        CellValue::Int(i) => (*i).max(0) as u64,
        CellValue::Float(f) => (*f).max(0.0) as u64,
        CellValue::Text(s) => s.trim().parse::<u64>().unwrap_or(0),
        _ => 0,
    }
}

fn cell_i64(cell: &nightdb_core::model::CellValue) -> i64 {
    use nightdb_core::model::CellValue;
    match cell {
        CellValue::Int(i) => *i,
        CellValue::Float(f) => *f as i64,
        CellValue::Text(s) => s.trim().parse::<i64>().unwrap_or(0),
        _ => 0,
    }
}

fn apply_db_settings_results(
    dlg: &mut crate::db_admin_dialog::DbSettingsDialog,
    results: &[nightdb_core::model::QueryResult],
) {
    match dlg.kind {
        DbKind::Postgres => {
            if let Some(row) = results.first().and_then(|r| r.rows.first()) {
                if row.len() >= 9 {
                    dlg.pg_owner = cell_str(&row[1]);
                    dlg.pg_encoding = cell_str(&row[2]);
                    dlg.pg_lc_collate = cell_str(&row[3]);
                    dlg.pg_lc_ctype = cell_str(&row[4]);
                    dlg.pg_conn_limit = cell_i64(&row[5]) as i32;
                    dlg.size_bytes = cell_u64(&row[6]);
                    dlg.pg_comment = cell_str(&row[7]);
                    dlg.server_version = cell_str(&row[8]);
                }
            }
        }
        DbKind::Mysql => {
            if let Some(row) = results.first().and_then(|r| r.rows.first()) {
                if row.len() >= 5 {
                    dlg.mysql_charset = cell_str(&row[1]);
                    dlg.mysql_collation = cell_str(&row[2]);
                    dlg.size_bytes = cell_u64(&row[3]);
                    dlg.server_version = cell_str(&row[4]);
                }
            }
        }
        DbKind::Mssql => {
            if let Some(row) = results.first().and_then(|r| r.rows.first()) {
                if row.len() >= 8 {
                    dlg.mssql_owner = cell_str(&row[1]);
                    dlg.mssql_collation = cell_str(&row[2]);
                    dlg.mssql_recovery_model = cell_str(&row[3]);
                    dlg.mssql_read_only = matches!(
                        row[4],
                        nightdb_core::model::CellValue::Bool(true)
                            | nightdb_core::model::CellValue::Int(1)
                    );
                    dlg.mssql_user_access = cell_str(&row[5]);
                    dlg.size_bytes = cell_u64(&row[6]);
                    dlg.server_version = cell_str(&row[7]);
                }
            }
        }
        DbKind::Sqlite => {
            let val_at = |idx: usize| -> String {
                results
                    .get(idx)
                    .and_then(|r| r.rows.first())
                    .and_then(|row| row.first())
                    .map(cell_str)
                    .unwrap_or_default()
            };
            let int_at = |idx: usize| -> i64 {
                results
                    .get(idx)
                    .and_then(|r| r.rows.first())
                    .and_then(|row| row.first())
                    .map(cell_i64)
                    .unwrap_or(0)
            };
            dlg.sqlite_journal_mode = val_at(0);
            dlg.sqlite_synchronous = match int_at(1) {
                0 => "OFF".into(),
                1 => "NORMAL".into(),
                2 => "FULL".into(),
                3 => "EXTRA".into(),
                _ => val_at(1),
            };
            dlg.sqlite_foreign_keys = int_at(2) != 0;
            dlg.sqlite_auto_vacuum = match int_at(3) {
                0 => "NONE".into(),
                1 => "FULL".into(),
                2 => "INCREMENTAL".into(),
                _ => val_at(3),
            };
            dlg.sqlite_cache_size = int_at(4);
            dlg.sqlite_temp_store = match int_at(5) {
                0 => "DEFAULT".into(),
                1 => "FILE".into(),
                2 => "MEMORY".into(),
                _ => val_at(5),
            };
            dlg.sqlite_busy_timeout = int_at(6);
            dlg.sqlite_page_size = int_at(7);
            dlg.sqlite_page_count = int_at(8);
            dlg.size_bytes = (dlg.sqlite_page_size.max(0) as u64)
                .saturating_mul(dlg.sqlite_page_count.max(0) as u64);
            dlg.server_version = format!("SQLite {}", val_at(9));
        }
        DbKind::Mongo => {}
    }
}

fn parse_storage_rows(
    results: &[nightdb_core::model::QueryResult],
) -> Vec<crate::db_admin_dialog::StorageTableRow> {
    let Some(res) = results.first() else {
        return Vec::new();
    };
    res.rows
        .iter()
        .filter(|row| row.len() >= 6)
        .map(|row| crate::db_admin_dialog::StorageTableRow {
            schema: cell_str(&row[0]),
            table: cell_str(&row[1]),
            row_estimate: cell_u64(&row[2]),
            data_bytes: cell_u64(&row[3]),
            index_bytes: cell_u64(&row[4]),
            total_bytes: cell_u64(&row[5]),
        })
        .collect()
}

fn parse_process_rows(
    results: &[nightdb_core::model::QueryResult],
) -> Vec<crate::db_admin_dialog::ProcessRow> {
    let Some(res) = results.first() else {
        return Vec::new();
    };
    res.rows
        .iter()
        .filter(|row| row.len() >= 6)
        .map(|row| crate::db_admin_dialog::ProcessRow {
            pid: cell_str(&row[0]),
            username: cell_str(&row[1]),
            database: cell_str(&row[2]),
            state: cell_str(&row[3]),
            duration_sec: cell_u64(&row[4]),
            query: cell_str(&row[5]),
        })
        .collect()
}

fn format_maintenance_results(
    label: &str,
    results: &[nightdb_core::model::QueryResult],
) -> String {
    let mut out = format!("=== {label} ===\n");
    for (i, res) in results.iter().enumerate() {
        if res.rows.is_empty() {
            out.push_str(&format!(
                "Statement {}: OK ({} affected rows, {} ms)\n",
                i + 1,
                res.affected_rows.unwrap_or(0),
                res.elapsed_ms
            ));
        } else {
            let hdr: Vec<&str> = res.columns.iter().map(|c| c.name.as_str()).collect();
            out.push_str(&hdr.join(" | "));
            out.push('\n');
            for row in &res.rows {
                let vals: Vec<String> = row.iter().map(cell_str).collect();
                out.push_str(&vals.join(" | "));
                out.push('\n');
            }
        }
    }
    out
}

fn download_portable_node(
    target_path: &std::path::Path,
    cancel_flag: &std::sync::Arc<std::sync::atomic::AtomicBool>,
    tx: &std::sync::mpsc::Sender<AppEvent>,
    ctx: &egui::Context,
) -> Result<std::path::PathBuf, String> {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (target_path, cancel_flag, tx, ctx);
        return Err(
            "Automatic download is only supported on Windows. Please install Node.js via your package manager."
                .to_string(),
        );
    }

    #[cfg(target_os = "windows")]
    {
        use std::io::{Read, Write};
        use std::sync::atomic::Ordering;

        const NODE_URL: &str = "https://nodejs.org/dist/v22.14.0/node-v22.14.0-win-x64.zip";

        let parent = target_path
            .parent()
            .ok_or_else(|| "Invalid V8 runtime destination path".to_string())?;
        std::fs::create_dir_all(parent).map_err(|e| format!("Failed to create directory: {e}"))?;

        let zip_path = parent.join("node-download.zip.tmp");
        let exe_tmp = parent.join("node.exe.tmp");
        let _ = std::fs::remove_file(&zip_path);
        let _ = std::fs::remove_file(&exe_tmp);

        let resp = ureq::get(NODE_URL)
            .call()
            .map_err(|e| format!("Download request failed: {e}"))?;

        let total = resp
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok());

        let mut reader = resp.into_body().into_reader();
        let mut zip_file = std::fs::File::create(&zip_path)
            .map_err(|e| format!("Failed to create temp archive: {e}"))?;

        let mut buf = [0u8; 64 * 1024];
        let mut downloaded: u64 = 0;
        let mut last_reported: u64 = 0;

        loop {
            if cancel_flag.load(Ordering::SeqCst) {
                drop(zip_file);
                let _ = std::fs::remove_file(&zip_path);
                return Err("Download cancelled".to_string());
            }
            let n = reader
                .read(&mut buf)
                .map_err(|e| format!("Download read error: {e}"))?;
            if n == 0 {
                break;
            }
            zip_file
                .write_all(&buf[..n])
                .map_err(|e| format!("Failed to write archive: {e}"))?;
            downloaded += n as u64;
            if downloaded - last_reported >= 128 * 1024 || total == Some(downloaded) {
                last_reported = downloaded;
                let _ = tx.send(AppEvent::V8DownloadProgress {
                    downloaded,
                    total,
                    status: "Downloading portable Node.js v22.14.0…".to_string(),
                });
                ctx.request_repaint();
            }
        }
        drop(zip_file);

        let _ = tx.send(AppEvent::V8DownloadProgress {
            downloaded,
            total,
            status: "Extracting node.exe…".to_string(),
        });
        ctx.request_repaint();

        let archive_file = std::fs::File::open(&zip_path)
            .map_err(|e| format!("Failed to open downloaded archive: {e}"))?;
        let mut archive = zip::ZipArchive::new(archive_file)
            .map_err(|e| format!("Invalid zip archive: {e}"))?;

        let mut found = false;
        for i in 0..archive.len() {
            let mut entry = archive
                .by_index(i)
                .map_err(|e| format!("Zip read error: {e}"))?;
            if entry.name().ends_with("/node.exe") {
                let mut out_file = std::fs::File::create(&exe_tmp)
                    .map_err(|e| format!("Failed to create node.exe: {e}"))?;
                std::io::copy(&mut entry, &mut out_file)
                    .map_err(|e| format!("Failed to extract node.exe: {e}"))?;
                found = true;
                break;
            }
        }
        drop(archive);
        let _ = std::fs::remove_file(&zip_path);

        if !found {
            let _ = std::fs::remove_file(&exe_tmp);
            return Err("node.exe not found inside downloaded archive".to_string());
        }

        if target_path.exists() {
            let _ = std::fs::remove_file(target_path);
        }
        std::fs::rename(&exe_tmp, target_path)
            .map_err(|e| format!("Failed to finalize node.exe: {e}"))?;

        Ok(target_path.to_path_buf())
    }
}

/// Splits a script outcome into the UI result and what ran before a failure.
fn split_script_error(
    result: DbResult<Vec<QueryResult>>,
) -> (Result<Vec<QueryResult>, String>, Vec<QueryResult>) {
    match result {
        Ok(results) => (Ok(results), Vec::new()),
        Err(DbError::Script { message, results }) => (Err(message), results),
        Err(e) => (Err(e.to_string()), Vec::new()),
    }
}
