#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

rust_i18n::i18n!("../../locales", fallback = "en");

mod backend;
mod catalog;
mod code_format;
mod command_palette;
mod config;
mod conn_transfer_dialog;
mod db_admin_dialog;
mod db_dump_dialog;
mod dialogs;
mod editor;
mod editor_find;
mod editor_keys;
mod er_diagram_view;
mod fonts;
mod grid;
mod i18n;
mod inspector;
mod markdown;
mod mcp_server;
mod mcp_view;
mod mongo_copy_dialog;
mod mongo_doc_dialog;
mod mongo_query_builder;
mod mongo_debug_panel;
mod mongo_view;
mod open_vsx;
mod preview;
mod quick_open;
mod query_designer_view;
mod query_view;
mod settings;
mod settings_dialog;
mod shell;
mod sidebar;
mod state;
mod table_panel;
mod table_view;
mod tabs;
mod theme;
mod theme_picker;
mod theme_store;
mod vscode_theme;
mod widgets;
mod workspace;

#[cfg(test)]
mod ui_tests;

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender};
use std::time::Instant;

use eframe::egui;
use nightdb_core::changes::{RefStep, RowChange, preview_sql, with_cascade};
use nightdb_core::model::{ConnectionConfig, DbKind};
use nightdb_drivers::sample::ensure_sample_sqlite;

use crate::catalog::CatalogCache;
use crate::command_palette::CommandPalette;
use crate::config::History;
use crate::dialogs::{ConnectionForm, GroupDialog};
use crate::inspector::Inspector;
use crate::quick_open::QuickOpen;
use crate::settings::{AppSettings, apply_current_theme};
use crate::settings_dialog::SettingsModal;
use crate::sidebar::SidebarState;
use crate::state::{AppEvent, PendingAction, Session, SessionKey, SqlLogEntry, WorkspaceTab};
use crate::tabs::TabManager;
use crate::theme_picker::ThemePicker;
use crate::theme_store::ThemeBrowserState;

/// A question that must be answered before something is thrown away.
pub enum Confirm {
    Reload { tab: u64, count: usize },
    CloseTab { tab: u64, count: usize },
    DeleteConnection { id: String, name: String },
    DropMongoCollections { key: SessionKey, names: Vec<String> },
    ClearMongoCollections { key: SessionKey, names: Vec<String> },
    DropMongoDatabase { keys: Vec<SessionKey> },
    Quit,
}

/// Staged changes awaiting approval.
pub struct Review {
    pub tab: u64,
    pub sql: String,
    pub kind: DbKind,
    pub changes: Vec<RowChange>,
    /// Changes as staged in the grid, without the cascade.
    pub staged: Vec<RowChange>,
    pub schema: Option<String>,
    pub table: String,
    /// Foreign key paths leading to the table; empty when nothing is being deleted.
    pub paths: Vec<Vec<RefStep>>,
    /// Referencing tables and whether their rows are deleted too.
    pub references: Vec<(Option<String>, String, bool)>,
    pub cascade: bool,
    pub committing: bool,
    pub error: Option<String>,
}

impl Review {
    /// Recompute the statements after the cascade choice changed.
    pub fn rebuild(&mut self) {
        // A path is only followed while every table along it stays selected.
        let selected = |step: &RefStep| {
            self.references
                .iter()
                .any(|(s, t, on)| *on && *s == step.schema && *t == step.table)
        };
        let paths: Vec<_> = self
            .paths
            .iter()
            .filter(|p| self.cascade && p.iter().all(selected))
            .cloned()
            .collect();
        self.changes = with_cascade(&self.staged, &paths);
        self.sql = preview_sql(self.kind, self.schema.as_deref(), &self.table, &self.changes);
        self.error = None;
    }
}

#[derive(Debug, Clone)]
pub enum MongoClipboard {
    Collections {
        key: SessionKey,
        names: Vec<String>,
        views: Vec<String>,
    },
    Database {
        key: SessionKey,
    },
}

pub struct NightDbApp {
    pub ctx: egui::Context,
    pub rt: tokio::runtime::Runtime,
    pub tx: Sender<AppEvent>,
    pub rx: Receiver<AppEvent>,
    pub connections: Vec<ConnectionConfig>,
    pub sessions: HashMap<SessionKey, Session>,
    pub catalog: CatalogCache,
    pub pending_opens: Vec<(SessionKey, PendingAction)>,
    pub tabs: Vec<WorkspaceTab>,
    pub active_tab: Option<u64>,
    pub next_tab_id: u64,
    pub query_count: u32,
    pub tab_manager: TabManager,
    pub sidebar: SidebarState,
    pub inspector: Inspector,
    pub history: History,
    pub sql_log: Vec<SqlLogEntry>,
    pub show_sidebar: bool,
    /// Whether the Tables/Objects pane is pinned as a separate side panel 2 next to Connections.
    pub sidebar_objects_side: bool,
    /// Whether the separate Objects side panel 2 is visible when `sidebar_objects_side` is true.
    pub show_objects_sidebar: bool,
    /// The columns / filters / references sidebar of table tabs.
    pub show_table_panel: bool,
    /// Toggled by F11.
    pub show_top_bar: bool,
    pub table_panel_width: f32,
    pub show_sql_log: bool,
    pub settings: AppSettings,
    pub settings_modal: SettingsModal,
    pub mcp: mcp_view::McpState,
    pub theme_browser: ThemeBrowserState,
    pub form: Option<ConnectionForm>,
    pub group_dialog: Option<GroupDialog>,
    pub review: Option<Review>,
    pub confirm: Option<Confirm>,
    pub quick_open: Option<QuickOpen>,
    pub command_palette: Option<CommandPalette>,
    pub theme_picker: Option<ThemePicker>,
    pub chord_k_until: Option<Instant>,
    pub toasts: Vec<(Instant, bool, String)>,
    pub quitting: bool,
    pub brand_icon: Option<egui::TextureHandle>,
    pub mongo_vqb: mongo_query_builder::MongoQueryBuilderDialog,
    pub mongo_copy_dlg: mongo_copy_dialog::MongoCopyDialog,
    pub mongo_copy_progress: mongo_copy_dialog::MongoCopyProgressState,
    pub db_export_dlg: db_dump_dialog::DbExportDialog,
    pub db_import_dlg: db_dump_dialog::DbImportDialog,
    pub db_dump_progress: db_dump_dialog::DbDumpProgressState,
    pub mongo_doc_dlg: mongo_doc_dialog::MongoDocDialog,
    pub mongo_clipboard: Option<MongoClipboard>,
    pub mongo_prompt: Option<dialogs::MongoPromptDialog>,
    pub create_db_dlg: Option<db_admin_dialog::CreateDbDialog>,
    pub db_settings_dlg: Option<db_admin_dialog::DbSettingsDialog>,
    pub sql_prompt_dlg: Option<db_admin_dialog::SqlPromptDialog>,
    pub create_table_dlg: Option<db_admin_dialog::CreateTableDialog>,
    pub add_column_dlg: Option<db_admin_dialog::AddColumnDialog>,
    pub create_index_dlg: Option<db_admin_dialog::CreateIndexDialog>,
    pub sample_data_dlg: Option<db_admin_dialog::SampleDataDialog>,
    pub db_tools_dlg: Option<db_admin_dialog::DbToolsDialog>,
    pub password_prompt: Option<dialogs::PasswordPromptDialog>,
    pub v8_runtime_dlg: Option<dialogs::V8RuntimeDialog>,
    pub new_query_picker: Option<dialogs::NewQueryPicker>,
    pub runtime_passwords: HashMap<String, String>,
    pub runtime_ssh_passwords: HashMap<String, String>,
    pub export_modal: conn_transfer_dialog::ExportConnectionsModal,
    pub import_modal: conn_transfer_dialog::ImportConnectionsModal,
    pub last_workspace_save: Instant,
    pub last_workspace_json: String,
}

impl NightDbApp {
    pub fn new(ctx: &egui::Context) -> Self {
        if let Some(dir) = config::config_dir() {
            let exe = if cfg!(windows) { "node.exe" } else { "node" };
            let managed = dir.join("v8-runtime").join(exe);
            if managed.is_file() {
                nightdb_drivers::mongo_v8::set_managed_node_path(managed);
            }
        }
        theme::setup(ctx);
        let settings = AppSettings::load();
        fonts::apply(ctx, &settings.look);
        apply_current_theme(ctx, &settings);

        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("Failed to create tokio runtime");
        let (tx, rx) = std::sync::mpsc::channel();

        let mut toasts = Vec::new();
        let connections = config::load_connections().unwrap_or_else(|| {
            // First start: a demo database to click around in.
            let Some(dir) = config::config_dir() else {
                return Vec::new();
            };
            let _ = std::fs::create_dir_all(&dir);
            let path = dir.join("sample.sqlite").display().to_string();
            if let Err(e) = ensure_sample_sqlite(&path) {
                toasts.push((Instant::now(), true, e.to_string()));
                return Vec::new();
            }
            let list = vec![ConnectionConfig::new_sqlite("Demo shop", &path)];
            if let Err(e) = config::save_connections(&list) {
                toasts.push((Instant::now(), true, e));
            }
            list
        });

        let catalog = catalog::load_catalog();
        for c in &connections {
            let cfg = c.clone();
            rt.spawn_blocking(move || catalog::save_connection_meta(&cfg));
        }

        let mcp = mcp_view::McpState::new(settings.mcp_port);
        let mut app = Self {
            ctx: ctx.clone(),
            rt,
            tx,
            rx,
            connections,
            sessions: HashMap::new(),
            catalog,
            pending_opens: Vec::new(),
            tabs: Vec::new(),
            active_tab: None,
            next_tab_id: 0,
            query_count: 0,
            tab_manager: TabManager::default(),
            sidebar: SidebarState::default(),
            inspector: Inspector::default(),
            history: History::load(),
            sql_log: Vec::new(),
            show_sidebar: true,
            sidebar_objects_side: false,
            show_objects_sidebar: true,
            show_table_panel: true,
            show_top_bar: true,
            table_panel_width: 250.0,
            show_sql_log: false,
            settings,
            settings_modal: SettingsModal::default(),
            mcp,
            theme_browser: ThemeBrowserState::new(),
            form: None,
            group_dialog: None,
            review: None,
            confirm: None,
            quick_open: None,
            command_palette: None,
            theme_picker: None,
            chord_k_until: None,
            toasts,
            quitting: false,
            brand_icon: load_brand_texture(ctx),
            mongo_vqb: Default::default(),
            mongo_copy_dlg: Default::default(),
            mongo_copy_progress: Default::default(),
            db_export_dlg: Default::default(),
            db_import_dlg: Default::default(),
            db_dump_progress: Default::default(),
            mongo_doc_dlg: Default::default(),
            mongo_clipboard: None,
            mongo_prompt: None,
            create_db_dlg: None,
            db_settings_dlg: None,
            sql_prompt_dlg: None,
            create_table_dlg: None,
            add_column_dlg: None,
            create_index_dlg: None,
            sample_data_dlg: None,
            db_tools_dlg: None,
            password_prompt: None,
            v8_runtime_dlg: None,
            new_query_picker: None,
            runtime_passwords: HashMap::new(),
            runtime_ssh_passwords: HashMap::new(),
            export_modal: Default::default(),
            import_modal: Default::default(),
            last_workspace_save: Instant::now(),
            last_workspace_json: String::new(),
        };
        if let Some(snapshot) = workspace::load_workspace() {
            app.restore_workspace(snapshot);
        } else if let Some(first) = app.connections.first()
            && first.kind == DbKind::Sqlite
        {
            // Local files open instantly; servers wait until they are asked for.
            let key = SessionKey {
                conn_id: first.id.clone(),
                database: String::new(),
            };
            app.connect(key);
        }
        app
    }

    pub fn apply_theme(&self, ctx: &egui::Context) {
        apply_current_theme(ctx, &self.settings);
    }

    pub fn open_theme_store(&mut self, ctx: &egui::Context) {
        if self.theme_browser.open {
            self.close_themes_browser(ctx);
        } else {
            self.theme_browser.open = true;
        }
    }

    pub fn close_themes_browser(&mut self, ctx: &egui::Context) {
        self.theme_browser.open = false;
        if self.theme_browser.live_preview && self.theme_browser.live_preview_dirty {
            self.theme_browser.live_preview_dirty = false;
            self.apply_theme(ctx);
        }
    }

    pub fn modal_open(&self) -> bool {
        self.form.is_some()
            || self.review.is_some()
            || self.confirm.is_some()
            || self.export_modal.open
            || self.import_modal.open
            || self.quick_open.is_some()
            || self.command_palette.is_some()
            || self.theme_picker.is_some()
            || self.settings_modal.open
            || self.mongo_vqb.open
            || self.mongo_copy_dlg.open
            || (self.mongo_copy_progress.active && !self.mongo_copy_progress.hidden)
            || self.mongo_doc_dlg.open
            || self.db_export_dlg.open
            || self.db_import_dlg.open
            || self.db_dump_progress.active
            || self.create_db_dlg.is_some()
            || self.db_settings_dlg.is_some()
            || self.sql_prompt_dlg.is_some()
            || self.create_table_dlg.is_some()
            || self.add_column_dlg.is_some()
            || self.create_index_dlg.is_some()
            || self.sample_data_dlg.is_some()
            || self.db_tools_dlg.is_some()
            || self.v8_runtime_dlg.is_some()
    }
}

impl eframe::App for NightDbApp {
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.process_events();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.frame(ui);
    }
}

impl Drop for NightDbApp {
    fn drop(&mut self) {
        self.save_workspace();
    }
}

fn load_app_icon() -> Option<egui::IconData> {
    let bytes = include_bytes!("../assets/icon.png");
    let img = image::load_from_memory(bytes).ok()?.into_rgba8();
    let (width, height) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    })
}

fn load_brand_texture(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let icon = load_app_icon()?;
    let color_img = egui::ColorImage::from_rgba_unmultiplied(
        [icon.width as usize, icon.height as usize],
        &icon.rgba,
    );
    Some(ctx.load_texture("nightdb_brand_icon", color_img, egui::TextureOptions::LINEAR))
}

fn main() -> eframe::Result<()> {
    let saved_ws = workspace::load_workspace();
    let initial_size = saved_ws
        .as_ref()
        .and_then(|w| w.window_size)
        .unwrap_or([1440.0, 900.0]);
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([initial_size[0].max(400.0), initial_size[1].max(300.0)])
        .with_min_inner_size([800.0, 500.0])
        .with_title("NightDB");
    if let Some(ws) = &saved_ws {
        if let Some(pos) = ws.window_pos {
            viewport = viewport.with_position([pos[0], pos[1]]);
        }
        if ws.window_maximized {
            viewport = viewport.with_maximized(true);
        }
    }
    if let Some(icon) = load_app_icon() {
        viewport = viewport.with_icon(std::sync::Arc::new(icon));
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "NightDB",
        options,
        Box::new(|cc| Ok(Box::new(NightDbApp::new(&cc.egui_ctx)))),
    )
}
