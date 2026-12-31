//! Window layout, keyboard shortcuts and dispatch of what the views ask for.
use std::collections::HashSet;
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

use egui::{Align2, Frame, Key, Margin, Modifiers, RichText, Sense, Stroke, StrokeKind, Ui, vec2};
use nightdb_core::filter::parse_filter;
use nightdb_core::model::{CellValue, ConnectionConfig, DbKind, new_connection_id};
use nightdb_core::sql::split_statements;
use rust_i18n::t;

use crate::command_palette::{self, CommandAction, CommandPalette, PaletteResult};
use crate::dialogs::{self, ConnectionForm, FormResult, GroupDialog, GroupDialogTarget};
use crate::er_diagram_view;
use crate::fonts::semibold;
use crate::grid::GridModel;
use crate::query_designer_view::{self, QueryDesignerAction};
use crate::query_view::{self, QueryAction};
use crate::quick_open::{self, Pick, QuickOpen};
use crate::settings::render_connection_organizer_modal;
use crate::sidebar::{self, SidebarAction};
use crate::state::*;
use crate::table_view::{self, TableAction};
use crate::tabs::{TabBarContext, TabBarOutput, TabGroupSide, contrasting_fg};
use crate::theme::{Palette, Radius, Space, TextSize, ThemeMode};
use crate::theme_picker::{self, ThemePicker, ThemePickerAction};
use crate::widgets::{self, Icon};
use crate::{Confirm, NightDbApp, config, inspector};

const ACTIVITY_W: f32 = 44.0;
const TOAST_TIME: Duration = Duration::from_secs(4);

fn bar(p: Palette, x: i8, y: i8) -> Frame {
    Frame::new()
        .fill(p.panel_bg)
        .inner_margin(Margin::symmetric(x, y))
        .stroke(Stroke::new(1.0, p.border))
}

impl NightDbApp {
    pub fn frame(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        self.process_events();
        if self.mcp.attention_requested {
            let focused = ctx.input(|i| {
                i.viewport().focused == Some(true)
                    || i.events
                        .iter()
                        .any(|e| matches!(e, egui::Event::WindowFocused(true)))
            });
            if focused {
                self.mcp.attention_requested = false;
                if !self.mcp.pending_requests.is_empty() {
                    self.open_mcp_tab();
                }
            }
        }
        self.guard_quit();
        self.handle_wheel_zoom(&ctx);
        self.shortcuts(&ctx);
        let p = Palette::of(ui);

        let status_key = self.status_bar_key();
        let status_conn_rgb = status_key
            .as_ref()
            .and_then(|k| self.config(&k.conn_id))
            .and_then(|c| {
                crate::theme::effective_connection_color(
                    c,
                    &self.settings.connection_view.group_meta,
                )
            });
        let (status_frame, status_fg, status_fg_dim, status_colored) =
            if let Some(rgb) = status_conn_rgb {
                let fg = contrasting_fg(rgb);
                let frame = Frame::new()
                    .fill(rgb)
                    .inner_margin(Margin::symmetric(10, 3))
                    .stroke(Stroke::new(1.0, p.border));
                (frame, fg, fg.gamma_multiply(0.82), true)
            } else {
                (bar(p, 10, 3), p.text, p.text_dim, false)
            };

        if self.show_top_bar {
            egui::Panel::top("top-bar")
                .frame(bar(p, 10, 7))
                .show(ui, |ui| self.top_bar(ui));
        }
        egui::Panel::bottom("status-bar")
            .frame(status_frame)
            .show(ui, |ui| {
                self.status_bar(ui, status_key, status_fg, status_fg_dim, status_colored)
            });
        egui::Panel::left("activity-bar")
            .resizable(false)
            .exact_size(ACTIVITY_W)
            .frame(bar(p, 4, 6))
            .show(ui, |ui| self.activity_bar(ui));
        if self.show_sql_log {
            egui::Panel::bottom("sql-log")
                .resizable(true)
                .default_size(180.0)
                .min_size(80.0)
                .frame(bar(p, 10, 6))
                .show(ui, |ui| self.sql_log_panel(ui));
        }
        if self.theme_browser.open {
            egui::Panel::left("themes")
                .default_size(280.0)
                .size_range(220.0..=440.0)
                .frame(bar(p, 10, 10))
                .show(ui, |ui| self.themes_sidebar_ui(ui));
        } else if self.sidebar_objects_side {
            if self.show_sidebar || self.show_objects_sidebar {
                let mut actions = Vec::new();
                let mut panel_rects = Vec::new();
                let mut drop_rect = None;
                let active = self.active_tab.and_then(|id| {
                    self.tabs.iter().find_map(|t| match t {
                        WorkspaceTab::Table(t) if t.id == id => {
                            Some((t.target.key.clone(), t.table.display_name()))
                        }
                        _ => None,
                    })
                });
                let open_tables: HashSet<(SessionKey, String)> = self
                    .tabs
                    .iter()
                    .filter_map(|t| match t {
                        WorkspaceTab::Table(t) => {
                            Some((t.target.key.clone(), t.table.display_name()))
                        }
                        WorkspaceTab::Query(q) if q.target.kind == DbKind::Mongo => {
                            Some((q.target.key.clone(), q.title.clone()))
                        }
                        _ => None,
                    })
                    .collect();

                if self.show_sidebar {
                    let conn_panel = egui::Panel::left("explorer-connections")
                        .default_size(240.0)
                        .size_range(180.0..=480.0)
                        .resizable(true)
                        .frame(bar(p, 8, 8))
                        .show(ui, |ui| {
                            let r = sidebar::show_connections_panel(
                                ui,
                                &mut self.sidebar,
                                &self.connections,
                                &self.sessions,
                                &self.catalog,
                                &mut self.settings.connection_view,
                                active.as_ref(),
                                &open_tables,
                                &mut actions,
                            );
                            panel_rects.push(r);
                        });
                    drop_rect = Some(conn_panel.response.rect);
                }

                if self.show_objects_sidebar {
                    egui::Panel::left("explorer-objects")
                        .default_size(250.0)
                        .size_range(180.0..=520.0)
                        .resizable(true)
                        .frame(bar(p, 8, 8))
                        .show(ui, |ui| {
                            let r = sidebar::show_objects_panel(
                                ui,
                                &mut self.sidebar,
                                &self.connections,
                                &self.sessions,
                                &self.catalog,
                                &mut self.settings.connection_view,
                                active.as_ref(),
                                &open_tables,
                                self.show_sidebar,
                                &mut actions,
                            );
                            panel_rects.push(r);
                        });
                }

                sidebar::update_focus_for_rects(ui, &mut self.sidebar, &panel_rects);
                sidebar::handle_keyboard(
                    ui,
                    &mut self.sidebar,
                    &self.connections,
                    &self.sessions,
                    &self.catalog,
                    None,
                    &mut actions,
                );
                for action in actions {
                    self.sidebar_action(action);
                }
                if let Some(rect) = drop_rect {
                    self.handle_explorer_file_drop(&ctx, rect, p);
                }
            }
        } else if self.show_sidebar {
            let mut actions = Vec::new();
            let explorer = egui::Panel::left("explorer")
                .default_size(250.0)
                .size_range(180.0..=520.0)
                .resizable(true)
                .frame(bar(p, 8, 8))
                .show(ui, |ui| {
                    let active = self.active_tab.and_then(|id| {
                        self.tabs.iter().find_map(|t| match t {
                            WorkspaceTab::Table(t) if t.id == id => {
                                Some((t.target.key.clone(), t.table.display_name()))
                            }
                            _ => None,
                        })
                    });
                    let open_tables: HashSet<(SessionKey, String)> = self
                        .tabs
                        .iter()
                        .filter_map(|t| match t {
                            WorkspaceTab::Table(t) => {
                                Some((t.target.key.clone(), t.table.display_name()))
                            }
                            WorkspaceTab::Query(q) if q.target.kind == DbKind::Mongo => {
                                Some((q.target.key.clone(), q.title.clone()))
                            }
                            _ => None,
                        })
                        .collect();
                    sidebar::show(
                        ui,
                        &mut self.sidebar,
                        &self.connections,
                        &self.sessions,
                        &self.catalog,
                        &mut self.settings.connection_view,
                        active.as_ref(),
                        &open_tables,
                        &mut actions,
                    );
                });
            for action in actions {
                self.sidebar_action(action);
            }
            self.handle_explorer_file_drop(&ctx, explorer.response.rect, p);
        }
        let mut notice = None;
        if self.inspector.open {
            egui::Panel::right("inspector")
                .default_size(340.0)
                .size_range(240.0..=900.0)
                .resizable(true)
                .frame(bar(p, 10, 8))
                .show(ui, |ui| {
                    let tab = self
                        .active_tab
                        .and_then(|id| self.tabs.iter_mut().find(|t| t.id() == id));
                    notice = inspector::show(ui, &mut self.inspector, tab);
                });
        }
        if let Some((error, text)) = notice {
            self.toast(error, text);
        }
        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg))
            .show(ui, |ui| self.workspace(ui));

        // After the panels, so that an open "find in grid" bar gets F3 first.
        if !self.modal_open() && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F3)) {
            self.inspector.open = !self.inspector.open;
            ctx.request_repaint();
        }
        self.dialogs(&ctx);
        self.toasts(&ctx);
        if self.last_workspace_save.elapsed() >= Duration::from_secs(5) {
            self.save_workspace_if_changed();
            self.last_workspace_save = Instant::now();
        }
    }

    /// Closing the window must not silently drop staged changes.
    fn guard_quit(&mut self) {
        let close_req = self.ctx.input(|i| i.viewport().close_requested());
        let dirty = self.tabs.iter().any(|t| t.pending_edits_count() > 0);
        if dirty && !self.quitting && close_req {
            self.ctx
                .send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm = Some(Confirm::Quit);
        } else if close_req {
            self.save_workspace();
        }
    }

    fn connected_query_targets(&self) -> Vec<dialogs::NewQueryTarget> {
        let current = self.current_key();
        let mut out = Vec::new();
        for conn in &self.connections {
            let ready_sessions: Vec<(&SessionKey, &Session)> = self
                .sessions
                .iter()
                .filter(|(k, s)| {
                    k.conn_id == conn.id && matches!(s.status, SessionStatus::Ready)
                })
                .collect();
            if ready_sessions.is_empty() {
                continue;
            }
            let mut seen_dbs: HashSet<String> = HashSet::new();
            let mut all_dbs: Vec<String> = Vec::new();
            for (k, s) in &ready_sessions {
                if !k.database.is_empty() && seen_dbs.insert(k.database.clone()) {
                    all_dbs.push(k.database.clone());
                }
                for db in &s.databases {
                    if !db.is_empty() && seen_dbs.insert(db.clone()) {
                        all_dbs.push(db.clone());
                    }
                }
            }
            if all_dbs.is_empty() {
                let key = ready_sessions[0].0.clone();
                let db_name = if conn.database.is_empty() {
                    String::new()
                } else {
                    conn.database.clone()
                };
                out.push(dialogs::NewQueryTarget {
                    is_current: current.as_ref() == Some(&key),
                    is_connected: true,
                    key,
                    conn_name: conn.name.clone(),
                    db_name,
                    kind: conn.kind,
                });
            } else {
                for db in all_dbs {
                    let key = ready_sessions
                        .iter()
                        .find(|(k, _)| {
                            k.database == db || (k.database.is_empty() && conn.database == db)
                        })
                        .map(|(k, _)| (*k).clone())
                        .unwrap_or_else(|| SessionKey {
                            conn_id: conn.id.clone(),
                            database: db.clone(),
                        });
                    let is_connected = self
                        .sessions
                        .get(&key)
                        .is_some_and(|s| matches!(s.status, SessionStatus::Ready));
                    out.push(dialogs::NewQueryTarget {
                        is_current: current.as_ref() == Some(&key),
                        is_connected,
                        key,
                        conn_name: conn.name.clone(),
                        db_name: db,
                        kind: conn.kind,
                    });
                }
            }
        }
        out
    }

    fn new_query(&mut self) {
        let targets = self.connected_query_targets();
        let connected_conns = targets
            .iter()
            .map(|t| &t.key.conn_id)
            .collect::<HashSet<_>>()
            .len();
        if connected_conns > 1 {
            self.new_query_picker = Some(dialogs::NewQueryPicker::new(targets));
            return;
        }
        if let Some(target) = targets
            .iter()
            .find(|t| t.is_current)
            .or_else(|| targets.iter().find(|t| t.is_connected))
            .or_else(|| targets.first())
        {
            self.open_query(&target.key, None, String::new());
            return;
        }
        match self.current_key() {
            Some(key) => self.open_query(&key, None, String::new()),
            None => match self.connections.first() {
                Some(c) => {
                    let key = SessionKey {
                        conn_id: c.id.clone(),
                        database: String::new(),
                    };
                    self.open_query(&key, None, String::new());
                }
                None => self.form = Some(ConnectionForm::new_connection()),
            },
        }
    }

    fn new_query_in_current_tab(&mut self, side: TabGroupSide) {
        if let Some(key) = self
            .tab_manager
            .active_for(side, self.active_tab)
            .and_then(|id| self.tabs.iter().find(|t| t.id() == id))
            .and_then(|t| t.target())
            .map(|tg| tg.key.clone())
        {
            self.open_query(&key, None, String::new());
            return;
        }
        self.new_query();
    }

    pub(crate) fn new_query_designer(&mut self) {
        let Some(key) = self.current_key() else {
            return;
        };
        if self
            .config(&key.conn_id)
            .is_some_and(|c| c.kind.is_sql())
        {
            self.open_query_designer(&key, None);
        }
    }

    /// UI Zoom with Ctrl + MouseWheel (0.5% per step).
    fn handle_wheel_zoom(&mut self, ctx: &egui::Context) {
        let wheel_steps: f32 = ctx.input_mut(|i| {
            let mut steps = 0.0f32;
            i.events.retain(|ev| {
                if let egui::Event::MouseWheel {
                    delta, modifiers, ..
                } = ev
                    && modifiers.command
                    && delta.y != 0.0
                {
                    steps += delta.y.signum();
                    return false;
                }
                true
            });
            if steps != 0.0 {
                i.smooth_scroll_delta = egui::Vec2::ZERO;
            }
            steps
        });
        if wheel_steps != 0.0 {
            let next = (self.settings.ui_scale + wheel_steps * 0.005).clamp(0.80, 1.50);
            self.settings.set_ui_scale(next);
            self.settings_modal.set_ui_scale(self.settings.ui_scale);
            ctx.set_zoom_factor(self.settings.ui_scale);
        }
    }

    fn open_theme_picker(&mut self, ctx: &egui::Context) {
        self.theme_browser.refresh_installed();
        let active_id = if ctx.theme() == egui::Theme::Dark {
            self.settings.dark_theme_id.clone()
        } else {
            self.settings.light_theme_id.clone()
        };
        self.theme_picker = Some(ThemePicker::open(&self.theme_browser.installed, active_id));
    }

    fn execute_command(&mut self, ctx: &egui::Context, action: CommandAction) {
        match action {
            CommandAction::SelectColorTheme => self.open_theme_picker(ctx),
            CommandAction::OpenThemeBrowser => {
                self.theme_browser.open = true;
            }
            CommandAction::ToggleThemeMode => {
                let next = self.settings.theme_mode.next();
                self.settings.set_theme_mode(next);
                self.apply_theme(ctx);
            }
            CommandAction::OpenSettings => {
                self.settings_modal.open = true;
            }
            CommandAction::QuickOpen => {
                self.quick_open = Some(QuickOpen::default());
            }
            CommandAction::NewQuery => self.new_query(),
            CommandAction::NewConnection => {
                self.form = Some(ConnectionForm::new_connection());
            }
            CommandAction::NewQueryDesigner => self.new_query_designer(),
            CommandAction::ToggleExplorer => {
                self.show_sidebar = !self.show_sidebar;
            }
            CommandAction::ToggleObjectsSideBySide => {
                self.sidebar_objects_side = !self.sidebar_objects_side;
                if self.sidebar_objects_side {
                    self.show_objects_sidebar = true;
                } else {
                    self.show_sidebar = true;
                    self.sidebar.objects_open = true;
                }
            }
            CommandAction::ToggleObjectsPanel => {
                if !self.sidebar_objects_side {
                    self.sidebar_objects_side = true;
                    self.show_objects_sidebar = true;
                } else {
                    self.show_objects_sidebar = !self.show_objects_sidebar;
                }
            }
            CommandAction::ToggleTablePanel => {
                self.show_table_panel = !self.show_table_panel;
            }
            CommandAction::ToggleBothSidebars => {
                let all_shown = self.show_sidebar
                    && self.show_table_panel
                    && (!self.sidebar_objects_side || self.show_objects_sidebar);
                let show = !all_shown;
                self.show_sidebar = show;
                if self.sidebar_objects_side {
                    self.show_objects_sidebar = show;
                }
                self.show_table_panel = show;
            }
            CommandAction::ToggleSqlLog => {
                self.show_sql_log = !self.show_sql_log;
            }
            CommandAction::ToggleInspector => {
                self.inspector.open = !self.inspector.open;
            }
            CommandAction::FocusExplorerSearch => {
                if self.sidebar_objects_side {
                    self.show_objects_sidebar = true;
                } else {
                    self.show_sidebar = true;
                }
                self.sidebar.focus_search = true;
            }
            CommandAction::ZoomIn => {
                let next = (self.settings.ui_scale + 0.05).clamp(0.80, 1.50);
                self.settings.set_ui_scale(next);
                ctx.set_zoom_factor(self.settings.ui_scale);
            }
            CommandAction::ZoomOut => {
                let next = (self.settings.ui_scale - 0.05).clamp(0.80, 1.50);
                self.settings.set_ui_scale(next);
                ctx.set_zoom_factor(self.settings.ui_scale);
            }
            CommandAction::ZoomReset => {
                self.settings.set_ui_scale(1.0);
                ctx.set_zoom_factor(self.settings.ui_scale);
            }
            CommandAction::ReloadActiveTable => {
                if let Some(id) = self.active_table() {
                    self.reload(id, false);
                }
            }
            CommandAction::ReviewActiveChanges => {
                if let Some(id) = self.active_table() {
                    self.review_changes(id);
                }
            }
            CommandAction::CreateDatabase => {
                if let Some(key) = self.current_key()
                    && let Some(cfg) = self.config(&key.conn_id).cloned()
                {
                    if matches!(cfg.kind, DbKind::Postgres | DbKind::Mysql | DbKind::Mssql) {
                        self.create_db_dlg = Some(crate::db_admin_dialog::CreateDbDialog::new(
                            key.conn_id,
                            cfg.kind,
                        ));
                    } else {
                        self.toast(true, format!("Create Database is not supported for {}.", cfg.kind.label()));
                    }
                } else {
                    self.toast(true, "Connect to a server first.".into());
                }
            }
            CommandAction::DatabaseSettings => {
                if let Some(key) = self.current_key() {
                    self.open_db_settings_modal(key);
                } else {
                    self.toast(true, "Select or connect to a database first.".into());
                }
            }
            CommandAction::CreateTable => {
                if let Some(key) = self.current_key()
                    && let Some(cfg) = self.config(&key.conn_id).cloned()
                {
                    if cfg.kind.is_sql() {
                        self.create_table_dlg =
                            Some(crate::db_admin_dialog::CreateTableDialog::new(key, cfg.kind));
                    } else {
                        self.toast(true, "Use Create Collection for MongoDB.".into());
                    }
                } else {
                    self.toast(true, "Select or connect to a database first.".into());
                }
            }
            CommandAction::StorageBreakdown => {
                if let Some(key) = self.current_key() {
                    self.open_db_tools_modal(key, crate::db_admin_dialog::DbToolsTab::Storage);
                } else {
                    self.toast(true, "Select or connect to a database first.".into());
                }
            }
            CommandAction::ActivityMonitor => {
                if let Some(key) = self.current_key() {
                    self.open_db_tools_modal(key, crate::db_admin_dialog::DbToolsTab::Activity);
                } else {
                    self.toast(true, "Select or connect to a database first.".into());
                }
            }
            CommandAction::MaintenanceTools => {
                if let Some(key) = self.current_key() {
                    self.open_db_tools_modal(key, crate::db_admin_dialog::DbToolsTab::Maintenance);
                } else {
                    self.toast(true, "Select or connect to a database first.".into());
                }
            }
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        if self.modal_open() {
            self.chord_k_until = None;
            return;
        }
        let pressed = |mods: Modifiers, key: Key| ctx.input_mut(|i| i.consume_key(mods, key));

        if let Some(deadline) = self.chord_k_until {
            if Instant::now() > deadline {
                self.chord_k_until = None;
            } else {
                if pressed(Modifiers::NONE, Key::T) || pressed(Modifiers::COMMAND, Key::T) {
                    self.chord_k_until = None;
                    self.open_theme_picker(ctx);
                    return;
                }
                if pressed(Modifiers::NONE, Key::Escape) {
                    self.chord_k_until = None;
                    return;
                }
                let other_key = ctx.input(|i| {
                    i.events.iter().any(|ev| {
                        matches!(
                            ev,
                            egui::Event::Key {
                                pressed: true,
                                key,
                                ..
                            } if !matches!(key, Key::K | Key::T)
                        )
                    })
                });
                if other_key {
                    self.chord_k_until = None;
                } else {
                    ctx.request_repaint_after(Duration::from_millis(200));
                }
            }
        }

        if pressed(Modifiers::NONE, Key::F1)
            || pressed(Modifiers::COMMAND | Modifiers::SHIFT, Key::P)
        {
            self.command_palette = Some(CommandPalette::default());
            return;
        }
        // Ctrl+Shift+K deletes lines in the editor.
        if !ctx.input(|i| i.modifiers.shift) && pressed(Modifiers::COMMAND, Key::K) {
            self.chord_k_until = Some(Instant::now() + Duration::from_secs(3));
            ctx.request_repaint_after(Duration::from_millis(200));
            return;
        }
        if pressed(Modifiers::COMMAND, Key::P) {
            self.quick_open = Some(QuickOpen::default());
        }
        // A paused debugger owns F11 (Step Into / Step Out).
        let debug_paused = self.active_tab.is_some_and(|id| {
            self.tabs.iter().any(|t| {
                matches!(t, WorkspaceTab::Query(q) if q.id == id && q.mongo_debug.paused.is_some())
            })
        });
        if !debug_paused && pressed(Modifiers::NONE, Key::F11) {
            self.show_top_bar = !self.show_top_bar;
        }
        if pressed(Modifiers::COMMAND, Key::Num1) {
            self.show_sidebar = !self.show_sidebar;
        }
        if pressed(Modifiers::COMMAND, Key::Num2) {
            self.show_table_panel = !self.show_table_panel;
        }
        if pressed(Modifiers::COMMAND, Key::Num3) {
            if !self.sidebar_objects_side {
                self.sidebar_objects_side = true;
                self.show_objects_sidebar = true;
            } else {
                self.show_objects_sidebar = !self.show_objects_sidebar;
            }
        }
        if pressed(Modifiers::COMMAND, Key::B) {
            let all_shown = self.show_sidebar
                && self.show_table_panel
                && (!self.sidebar_objects_side || self.show_objects_sidebar);
            let show = !all_shown;
            self.show_sidebar = show;
            if self.sidebar_objects_side {
                self.show_objects_sidebar = show;
            }
            self.show_table_panel = show;
        }
        if pressed(Modifiers::COMMAND | Modifiers::SHIFT, Key::F) {
            if self.sidebar_objects_side {
                self.show_objects_sidebar = true;
            } else {
                self.show_sidebar = true;
            }
            self.sidebar.focus_search = true;
        }
        if pressed(Modifiers::COMMAND, Key::T) {
            self.new_query();
        }
        if pressed(Modifiers::COMMAND, Key::N) {
            self.form = Some(ConnectionForm::new_connection());
        }
        if pressed(Modifiers::COMMAND, Key::Backslash)
            && let Some(id) = self.active_tab
        {
            self.split_tab_right(id);
        }
        if pressed(Modifiers::COMMAND | Modifiers::ALT, Key::ArrowRight)
            && let Some(id) = self.active_tab
        {
            self.tab_manager.move_tab_to_group(
                &mut self.tabs,
                &mut self.active_tab,
                id,
                TabGroupSide::Right,
                None,
            );
        }
        if pressed(Modifiers::COMMAND | Modifiers::ALT, Key::ArrowLeft)
            && let Some(id) = self.active_tab
        {
            self.tab_manager.move_tab_to_group(
                &mut self.tabs,
                &mut self.active_tab,
                id,
                TabGroupSide::Left,
                None,
            );
        }
        if self.tab_manager.split_open {
            if pressed(Modifiers::COMMAND, Key::Num1) {
                self.tab_manager
                    .focus_group(TabGroupSide::Left, &mut self.active_tab);
            }
            if pressed(Modifiers::COMMAND, Key::Num2) {
                self.tab_manager
                    .focus_group(TabGroupSide::Right, &mut self.active_tab);
            }
        }
        self.tab_manager
            .handle_shortcuts(ctx, &mut self.tabs, &mut self.active_tab, false);
        // Table tab keys; query tabs handle F5 and Ctrl+S themselves.
        let table = self.active_tab.and_then(|id| {
            self.tabs.iter().find_map(|t| match t {
                WorkspaceTab::Table(t) if t.id == id => Some(id),
                _ => None,
            })
        });
        if let Some(id) = table {
            if pressed(Modifiers::NONE, Key::F4)
                && let Some(t) = self.table_mut(id)
            {
                t.view = if t.view == TableView::Form {
                    TableView::Data
                } else {
                    TableView::Form
                };
            }
            if !self.sidebar.sidebar_focused && pressed(Modifiers::NONE, Key::F5) {
                self.reload(id, false);
            }
            if pressed(Modifiers::COMMAND, Key::S) {
                self.review_changes(id);
            }
        }
    }

    fn top_bar(&mut self, ui: &mut Ui) {
        let p = Palette::of(ui);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = Space::SM;
            let (mark, _) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::hover());
            if let Some(tex) = &self.brand_icon {
                ui.painter().image(
                    tex.id(),
                    mark,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    egui::Color32::WHITE,
                );
            } else {
                ui.painter().rect_filled(mark, Radius::MD, p.accent_fill);
                widgets::paint_icon(ui.painter(), mark, Icon::Database, p.accent_text);
            }
            ui.label(RichText::new("NightDB").font(semibold(TextSize::LG)));
            ui.add_space(Space::MD);
            if widgets::icon_text_button(ui, Icon::Plus, "Connection", false, None)
                .on_hover_text("Ctrl+N")
                .clicked()
            {
                self.form = Some(ConnectionForm::new_connection());
            }
            let active_is_sql = self
                .current_key()
                .and_then(|k| self.config(&k.conn_id))
                .is_some_and(|c| c.kind.is_sql());
            if widgets::primary_button(ui, Some(Icon::Sql), "New query")
                .on_hover_text("Ctrl+T")
                .clicked()
            {
                self.new_query();
            }
            if active_is_sql
                && widgets::icon_text_button(ui, Icon::Columns, "Query designer", false, None)
                    .on_hover_text("Visual Query Designer")
                    .clicked()
            {
                self.new_query_designer();
            }

            // Search field in the middle of the bar.
            let right_btn_w = 220.0;
            let avail_for_search = (ui.available_width() - right_btn_w).max(0.0);
            let width = 340.0_f32.min(avail_for_search);
            if width > 140.0 {
                ui.add_space(((avail_for_search - width) / 2.0).max(0.0));
                let (rect, response) = ui.allocate_exact_size(vec2(width, 26.0), Sense::click());
                let border = if response.hovered() { p.accent } else { p.border };
                ui.painter().rect(
                    rect,
                    Radius::MD,
                    p.bg,
                    Stroke::new(1.0, border),
                    egui::StrokeKind::Inside,
                );
                let icon = egui::Rect::from_center_size(
                    egui::pos2(rect.left() + 14.0, rect.center().y),
                    vec2(14.0, 14.0),
                );
                widgets::paint_icon(ui.painter(), icon, Icon::Search, p.text_dim);
                for (x, align, text) in [
                    (rect.left() + 28.0, Align2::LEFT_CENTER, "Go to table, view or column…"),
                    (rect.right() - 8.0, Align2::RIGHT_CENTER, "Ctrl+P"),
                ] {
                    ui.painter().text(
                        egui::pos2(x, rect.center().y),
                        align,
                        text,
                        egui::FontId::proportional(TextSize::SM),
                        p.text_dim,
                    );
                }
                if response.clicked() {
                    self.quick_open = Some(QuickOpen::default());
                }
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let icon = match self.settings.theme_mode {
                    ThemeMode::Light => Icon::Sun,
                    ThemeMode::System => Icon::ThemeSystem,
                    ThemeMode::Dark => Icon::Moon,
                };
                let tip = format!("Theme: {}", self.settings.theme_mode.label());
                if widgets::icon_button(ui, icon, &tip).clicked() {
                    let next = self.settings.theme_mode.next();
                    self.settings.set_theme_mode(next);
                    self.apply_theme(ui.ctx());
                }

                // MCP Tab button
                let pending_cnt = self.mcp.pending_requests.len();
                let tab_label = if pending_cnt > 0 {
                    format!("MCP Tab ({pending_cnt})")
                } else {
                    "MCP Tab".to_string()
                };
                let tab_btn = egui::Button::new(
                    RichText::new(&tab_label)
                        .font(semibold(TextSize::XS))
                        .color(if pending_cnt > 0 { p.modified } else { p.text }),
                )
                .fill(p.control)
                .stroke(Stroke::new(
                    1.0,
                    if pending_cnt > 0 { p.modified.gamma_multiply(0.6) } else { p.border },
                ))
                .corner_radius(Radius::MD)
                .min_size(vec2(72.0, 26.0));
                if ui
                    .add(tab_btn)
                    .on_hover_text(t!("mcp.ui.tab_tooltip").as_ref())
                    .clicked()
                {
                    self.open_mcp_tab();
                }

                // MCP ON / OFF toggle pill
                let (mcp_text, mcp_bg, mcp_stroke, mcp_fg) = if self.mcp.enabled {
                    (
                        "MCP ON",
                        p.added.gamma_multiply(0.15),
                        p.added.gamma_multiply(0.55),
                        p.added,
                    )
                } else {
                    ("MCP OFF", p.control, p.border, p.text_dim)
                };
                let mcp_btn = egui::Button::new(
                    RichText::new(format!("● {mcp_text}"))
                        .font(semibold(TextSize::XS))
                        .color(mcp_fg),
                )
                .fill(mcp_bg)
                .stroke(Stroke::new(1.0, mcp_stroke))
                .corner_radius(Radius::MD)
                .min_size(vec2(78.0, 26.0));
                let mcp_toggle = ui
                    .add(mcp_btn)
                    .on_hover_text(if self.mcp.enabled {
                        t!("mcp.ui.toggle_stop_tooltip").into_owned()
                    } else {
                        t!("mcp.ui.toggle_start_tooltip").into_owned()
                    });
                if mcp_toggle.clicked() {
                    let was_off = !self.mcp.enabled;
                    self.toggle_mcp_server();
                    if was_off {
                        self.open_mcp_tab();
                    }
                }
            });
        });
    }

    /// Far left strip: which sidebars are open, then themes and settings.
    fn activity_bar(&mut self, ui: &mut Ui) {
        let p = Palette::of(ui);
        let table_tab = self.active_table().is_some();
        let themes = self.theme_browser.open;
        ui.vertical_centered(|ui| {
            ui.spacing_mut().item_spacing.y = Space::XS;
            let item = |ui: &mut Ui, icon: Icon, active: bool, tip: &str| {
                let (rect, response) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::click());
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
                if response.hovered() {
                    ui.painter().rect_filled(rect, Radius::MD, p.hover);
                } else if active {
                    ui.painter().rect_filled(rect, Radius::MD, p.selected);
                }
                if active {
                    let mark = egui::Rect::from_min_size(
                        egui::pos2(rect.left() - 3.0, rect.top() + 6.0),
                        vec2(2.5, rect.height() - 12.0),
                    );
                    ui.painter().rect_filled(mark, 1.5, p.accent);
                }
                let color = if active || response.hovered() {
                    p.text
                } else {
                    p.text_dim
                };
                widgets::paint_icon(ui.painter(), rect, icon, color);
                response
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(tip)
                    .clicked()
            };

            let explorer = self.show_sidebar && !themes;
            let explorer_tip = if self.sidebar_objects_side {
                "Connections (Ctrl+1)"
            } else {
                "Explorer (Ctrl+1)"
            };
            if item(ui, Icon::Database, explorer, explorer_tip) {
                if themes {
                    self.close_themes_browser(&ui.ctx().clone());
                    self.show_sidebar = true;
                } else {
                    self.show_sidebar = !self.show_sidebar;
                }
            }
            if self.sidebar_objects_side {
                let objects = self.show_objects_sidebar && !themes;
                if item(
                    ui,
                    Icon::Table,
                    objects,
                    "Tables, Views & Collections (Ctrl+3)",
                ) {
                    if themes {
                        self.close_themes_browser(&ui.ctx().clone());
                        self.show_objects_sidebar = true;
                    } else {
                        self.show_objects_sidebar = !self.show_objects_sidebar;
                    }
                }
            }
            let panel = self.show_table_panel && !themes;
            if table_tab
                && item(ui, Icon::Columns, panel, "Columns, filters, references (Ctrl+2)")
            {
                if themes {
                    self.close_themes_browser(&ui.ctx().clone());
                    self.show_table_panel = true;
                } else {
                    self.show_table_panel = !self.show_table_panel;
                }
            }

            ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                if item(ui, Icon::Settings, self.settings_modal.open, "Settings") {
                    self.settings_modal.open = true;
                }
                if item(ui, Icon::Theme, themes, "Colour themes") {
                    self.open_theme_store(&ui.ctx().clone());
                }
                if item(ui, Icon::Terminal, self.show_sql_log, "Query log") {
                    self.show_sql_log = !self.show_sql_log;
                }
                if item(ui, Icon::Info, self.inspector.open, "Cell inspector (F3)") {
                    self.inspector.open = !self.inspector.open;
                }
            });
        });
    }

    fn active_table(&self) -> Option<u64> {
        let active = self.active_tab?;
        self.tabs.iter().find_map(|t| match t {
            WorkspaceTab::Table(t) if t.id == active => Some(active),
            _ => None,
        })
    }

    fn status_bar_key(&self) -> Option<SessionKey> {
        self.active_tab
            .and_then(|id| self.tabs.iter().find(|t| t.id() == id))
            .and_then(|t| t.target())
            .map(|tg| tg.key.clone())
            .or_else(|| self.sidebar.selected_source.clone())
            .or_else(|| self.current_key())
    }

    fn status_bar(
        &mut self,
        ui: &mut Ui,
        status_key: Option<SessionKey>,
        fg: egui::Color32,
        fg_dim: egui::Color32,
        is_colored: bool,
    ) {
        let p = Palette::of(ui);
        let small = |text: String| RichText::new(text).size(TextSize::XS).color(fg_dim);
        ui.horizontal(|ui| {
            match status_key {
                Some(key) => {
                    let session = self.sessions.get(&key);
                    let (dot_color, status) = match session.map(|s| &s.status) {
                        Some(SessionStatus::Ready) => (p.added, "connected"),
                        Some(SessionStatus::Connecting) => (p.modified, "connecting…"),
                        Some(SessionStatus::Failed(_)) => (p.deleted, "connection failed"),
                        None => (fg_dim, "disconnected"),
                    };
                    let (dot, _) = ui.allocate_exact_size(vec2(10.0, 14.0), Sense::hover());
                    ui.painter().circle_filled(dot.center(), 3.5, dot_color);
                    if is_colored {
                        ui.painter().circle_stroke(
                            dot.center(),
                            4.0,
                            Stroke::new(1.0, fg.gamma_multiply(0.55)),
                        );
                    }
                    if let Some(c) = self.config(&key.conn_id) {
                        let (icon_rect, _) =
                            ui.allocate_exact_size(vec2(13.0, 14.0), Sense::hover());
                        if is_colored {
                            widgets::paint_engine_icon_with_color(
                                ui.painter(),
                                icon_rect,
                                c.kind,
                                fg,
                            );
                        } else {
                            widgets::paint_engine_icon(ui.painter(), icon_rect, c.kind);
                        }
                        ui.label(RichText::new(&c.name).font(semibold(TextSize::XS)).color(fg));
                        ui.label(small(format!("{} · {status}", c.kind.label())));
                    }
                    if !key.database.is_empty() {
                        ui.label(small(key.database.clone()));
                    }
                    if let Some(s) = session {
                        let views = s.schema.tables.iter().filter(|t| t.is_view).count();
                        let tables = s.schema.tables.len() - views;
                        let many = |n: usize| if n == 1 { "" } else { "s" };
                        ui.label(small(format!(
                            "{tables} table{} · {views} view{}",
                            many(tables),
                            many(views)
                        )));
                    }
                }
                None => {
                    ui.label(small("Not connected".into()));
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(small(concat!("v", env!("CARGO_PKG_VERSION")).into()));
                if self.chord_k_until.is_some() {
                    ui.label(
                        RichText::new("(Ctrl+K) was pressed. Waiting for second key of chord…")
                            .size(TextSize::XS)
                            .color(if is_colored { fg } else { p.accent }),
                    );
                } else {
                    ui.label(small(
                        "F1 commands · Ctrl+K T theme · Ctrl+P go to · Ctrl+T query · F3 value · F4 form · F5 refresh".into(),
                    ));
                }
            });
        });
    }

    fn sql_log_panel(&mut self, ui: &mut Ui) {
        let p = Palette::of(ui);
        ui.horizontal(|ui| {
            widgets::section_label(ui, "QUERY LOG");
            if ui.small_button("Clear").clicked() {
                self.sql_log.clear();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::icon_button(ui, Icon::Close, "Close").clicked() {
                    self.show_sql_log = false;
                }
            });
        });
        egui::ScrollArea::vertical()
            .stick_to_bottom(true)
            .auto_shrink([false, false])
            .show_rows(ui, 20.0, self.sql_log.len(), |ui, range| {
                for entry in &self.sql_log[range] {
                    ui.horizontal(|ui| {
                        let mono = |text: &str, color| {
                            RichText::new(text).monospace().size(TextSize::XS).color(color)
                        };
                        ui.label(mono(&entry.time, p.text_dim));
                        let color = if entry.is_error { p.deleted } else { p.added };
                        let status: String = entry.status.chars().take(80).collect();
                        ui.label(mono(&format!("{} ms · {status}", entry.elapsed_ms), color));
                        let line: String = entry
                            .sql
                            .split_whitespace()
                            .collect::<Vec<_>>()
                            .join(" ")
                            .chars()
                            .take(300)
                            .collect();
                        let response = ui.add(
                            egui::Label::new(mono(&line, p.text))
                                .truncate()
                                .sense(Sense::click()),
                        );
                        if response.on_hover_text("Click to copy").clicked() {
                            ui.ctx().copy_text(entry.sql.clone());
                        }
                    });
                }
            });
    }

    fn workspace(&mut self, ui: &mut Ui) {
        if self.theme_browser.open && self.theme_browser.selected.is_some() {
            self.theme_detail_ui(ui);
            return;
        }
        self.tab_manager
            .reconcile_groups(&self.tabs, &mut self.active_tab);
        if self.tabs.is_empty() {
            self.welcome(ui);
            return;
        }
        let ctx = ui.ctx().clone();
        if !self.tab_manager.split_open {
            let pane_rect = ui.available_rect_before_wrap();
            let out = self.render_pane(ui, TabGroupSide::Left);
            self.tab_manager.finish_tab_drag(
                &ctx,
                &mut self.tabs,
                &mut self.active_tab,
                out.tab_bar_rect,
                &out.rendered_tabs,
                pane_rect,
                None,
            );
            self.apply_deferred_tab_output(&out);
            return;
        }

        let p = Palette::of(ui);
        let total_rect = ui.available_rect_before_wrap();
        let divider_w = 5.0_f32;
        let usable_w = (total_rect.width() - divider_w).max(200.0);
        let left_w = (usable_w * self.tab_manager.split_ratio)
            .clamp(160.0, (usable_w - 160.0).max(160.0));
        let left_rect = egui::Rect::from_min_size(total_rect.min, vec2(left_w, total_rect.height()));
        let div_rect = egui::Rect::from_min_size(
            egui::pos2(left_rect.right(), total_rect.top()),
            vec2(divider_w, total_rect.height()),
        );
        let right_rect = egui::Rect::from_min_max(
            egui::pos2(div_rect.right(), total_rect.top()),
            total_rect.max,
        );

        // Update focus if the user clicked inside either pane.
        if ctx.input(|i| i.pointer.any_pressed())
            && let Some(pos) = ctx.pointer_interact_pos()
        {
            if left_rect.contains(pos) {
                self.tab_manager
                    .focus_group(TabGroupSide::Left, &mut self.active_tab);
            } else if right_rect.contains(pos) {
                self.tab_manager
                    .focus_group(TabGroupSide::Right, &mut self.active_tab);
            }
        }

        let mut left_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(left_rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        left_ui.set_clip_rect(left_rect);
        let left_out = left_ui
            .push_id("split-pane-left", |ui| self.render_pane(ui, TabGroupSide::Left))
            .inner;

        let mut right_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(right_rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        right_ui.set_clip_rect(right_rect);
        let right_out = right_ui
            .push_id("split-pane-right", |ui| self.render_pane(ui, TabGroupSide::Right))
            .inner;

        // Interactive split divider.
        let div_resp = ui
            .interact(
                div_rect,
                ui.scope_id().with("workspace-split-divider"),
                Sense::click_and_drag(),
            )
            .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
        if div_resp.double_clicked() {
            self.tab_manager.split_ratio = 0.5;
        } else if div_resp.dragged()
            && let Some(pos) = ctx.pointer_interact_pos()
        {
            self.tab_manager.split_ratio =
                ((pos.x - total_rect.left()) / usable_w).clamp(0.2, 0.8);
        }
        let div_active = div_resp.hovered() || div_resp.dragged();
        ui.painter().vline(
            div_rect.center().x,
            total_rect.top()..=total_rect.bottom(),
            Stroke::new(
                if div_active { 2.0 } else { 1.0 },
                if div_active { p.accent } else { p.border },
            ),
        );

        ui.allocate_rect(total_rect, Sense::hover());

        self.tab_manager.finish_tab_drag(
            &ctx,
            &mut self.tabs,
            &mut self.active_tab,
            left_out.tab_bar_rect,
            &left_out.rendered_tabs,
            left_rect,
            Some((
                right_out.tab_bar_rect,
                &right_out.rendered_tabs,
                right_rect,
            )),
        );
        self.apply_deferred_tab_output(&left_out);
        self.apply_deferred_tab_output(&right_out);
    }

    fn apply_deferred_tab_output(&mut self, out: &TabBarOutput) {
        if let Some(id) = out.split_tab_right {
            self.split_tab_right(id);
        }
        if let Some((id, side)) = out.duplicate_to_side {
            self.duplicate_tab_to_side(id, side);
        }
        if let Some((id, side)) = out.move_to_side {
            self.tab_manager.move_tab_to_group(
                &mut self.tabs,
                &mut self.active_tab,
                id,
                side,
                None,
            );
        }
        if out.merge_split {
            self.tab_manager
                .merge_split(&self.tabs, &mut self.active_tab);
        }
    }

    fn render_pane(&mut self, ui: &mut Ui, side: TabGroupSide) -> TabBarOutput {
        let selected_db = self
            .sidebar
            .selected_source
            .clone()
            .or_else(|| self.current_key());
        let is_split = self.tab_manager.split_open;
        let is_focused = !is_split || self.tab_manager.focused_group == side;
        let tab_out = self.tab_manager.render_tab_bar(
            ui,
            &mut self.tabs,
            &mut self.active_tab,
            &TabBarContext {
                connections: &self.connections,
                group_meta: &self.settings.connection_view.group_meta,
                selected_db: selected_db.as_ref(),
                show_only_tabs_from_selected_db: false,
                show_server_name_in_tab_group: false,
                pane_side: side,
                is_split,
                is_focused,
            },
        );
        if let Some(db) = &tab_out.select_db {
            self.sidebar.selected_source = Some(db.clone());
        }
        if tab_out.new_query {
            self.new_query_in_current_tab(side);
        }
        if let Some(tab_id) = tab_out.duplicate_tab {
            self.duplicate_tab(tab_id);
        }
        if let Some(tab) = self.tab_manager.confirm_close.take() {
            let count = self
                .tabs
                .iter()
                .find(|t| t.id() == tab)
                .map_or(0, |t| t.pending_edits_count());
            self.confirm = Some(Confirm::CloseTab { tab, count });
        }
        let Some(id) = self.tab_manager.active_for(side, self.active_tab) else {
            return tab_out;
        };
        let Some(index) = self.tabs.iter().position(|t| t.id() == id) else {
            return tab_out;
        };
        if matches!(self.tabs[index], WorkspaceTab::Mcp(_)) {
            ui.spacing_mut().item_spacing.y = 0.0;
            let actions = ui
                .push_id(("pane-mcp", side, id), |ui| {
                    crate::mcp_view::render_mcp_tab(
                        ui,
                        &mut self.mcp,
                        self.settings.mcp_port,
                        &self.settings.mcp_token,
                        self.settings.mcp_policy,
                        &self.connections,
                    )
                })
                .inner;
            self.handle_mcp_actions(actions);
            return tab_out;
        }
        let Some(key) = self.tabs[index].target().map(|tg| tg.key.clone()) else {
            return tab_out;
        };
        let schema = self
            .sessions
            .get(&key)
            .map(|s| s.schema.clone())
            .unwrap_or_default();
        let connection = self
            .config(&key.conn_id)
            .map_or(String::new(), |c| {
                if key.database.is_empty() {
                    c.name.clone()
                } else {
                    format!("{} / {}", c.name, key.database)
                }
            });
        let mut table_actions = Vec::new();
        let mut query_actions = Vec::new();
        let mut designer_actions = Vec::new();
        let mut er_actions = Vec::new();
        ui.spacing_mut().item_spacing.y = 0.0;
        let tab_ref = &mut self.tabs[index];
        let history = &mut self.history;
        let show_table_panel = self.show_table_panel;
        let table_panel_width = &mut self.table_panel_width;
        ui.push_id(("pane-body", side, id), |ui| {
        match tab_ref {
            WorkspaceTab::Table(t) => {
                let prev = t.preview.then(|| {
                    (
                        t.view,
                        t.filters
                            .iter()
                            .filter(|(_, v)| !v.is_empty())
                            .map(|(k, v)| (k.clone(), v.clone()))
                            .collect::<std::collections::BTreeMap<_, _>>(),
                        t.search.clone(),
                        t.panel_filters.clone(),
                        t.sorts.clone(),
                        t.mongo_view.mode,
                        t.mongo_view.page_size,
                        t.mongo_view.page,
                    )
                });
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing = vec2(Space::SM, Space::XS);
                    table_view::show(
                        ui,
                        t,
                        show_table_panel,
                        table_panel_width,
                        &schema.tables,
                        &mut table_actions,
                    );
                });
                if let Some((view, filters, search, panel_filters, sorts, mm, mps, mp)) = prev {
                    let action_mutates = table_actions.iter().any(|a| {
                        !matches!(
                            a,
                            TableAction::LoadMore { .. }
                                | TableAction::ToggleInspector
                                | TableAction::ShowInspector
                                | TableAction::Cancel
                                | TableAction::CopyText(_)
                                | TableAction::Toast { .. }
                        )
                    });
                    let filters_changed = t
                        .filters
                        .iter()
                        .filter(|(_, v)| !v.is_empty())
                        .count()
                        != filters.len()
                        || t.filters
                            .iter()
                            .filter(|(_, v)| !v.is_empty())
                            .any(|(k, v)| filters.get(k) != Some(v));
                    if t.view != view
                        || filters_changed
                        || t.search != search
                        || t.panel_filters != panel_filters
                        || t.sorts != sorts
                        || t.mongo_view.mode != mm
                        || t.mongo_view.page_size != mps
                        || t.mongo_view.page != mp
                        || t.has_changes()
                        || action_mutates
                    {
                        t.preview = false;
                    }
                }
            }
            WorkspaceTab::Query(q) => {
                let prev = q.preview.then(|| {
                    (
                        q.sql.clone(),
                        q.file.clone(),
                        q.mongo_view.mode,
                        q.mongo_view.page_size,
                        q.mongo_view.page,
                    )
                });
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing = vec2(Space::SM, Space::XS);
                    query_view::show(
                        ui,
                        q,
                        &schema,
                        history,
                        &connection,
                        &mut query_actions,
                    );
                });
                if let Some((sql, file, mm, mps, mp)) = prev {
                    let action_mutates = query_actions.iter().any(|a| {
                        !matches!(
                            a,
                            QueryAction::ShowInspector
                                | QueryAction::Cancel
                                | QueryAction::CopyText(_)
                        )
                    });
                    if q.sql != sql
                        || q.file != file
                        || q.mongo_view.mode != mm
                        || q.mongo_view.page_size != mps
                        || q.mongo_view.page != mp
                        || action_mutates
                    {
                        q.preview = false;
                    }
                }
            }
            WorkspaceTab::QueryDesigner(d) => {
                let prev = d.preview.then(|| {
                    (
                        d.sub_tab,
                        d.column_filter.clone(),
                        d.designer.tables.len(),
                        d.designer.columns.len(),
                        d.designer.references.len(),
                        d.generated_sql(),
                    )
                });
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing = vec2(Space::SM, Space::XS);
                    query_designer_view::show(ui, d, &schema, &mut designer_actions);
                });
                if let Some((sub_tab, col_filter, tables_len, cols_len, refs_len, sql)) = prev {
                    if d.sub_tab != sub_tab
                        || d.column_filter != col_filter
                        || d.designer.tables.len() != tables_len
                        || d.designer.columns.len() != cols_len
                        || d.designer.references.len() != refs_len
                        || d.generated_sql() != sql
                        || !designer_actions.is_empty()
                    {
                        d.preview = false;
                    }
                }
            }
            WorkspaceTab::ErDiagram(e) => {
                let prev = e
                    .preview
                    .then_some((e.fit_pending, e.zoom, e.canvas_pan));
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing = vec2(Space::SM, Space::XS);
                    er_diagram_view::show(ui, e, &schema, &mut er_actions);
                });
                if let Some((was_fit_pending, zoom, pan)) = prev {
                    if (!was_fit_pending && (e.zoom != zoom || e.canvas_pan != pan))
                        || !er_actions.is_empty()
                    {
                        e.preview = false;
                    }
                }
            }
            WorkspaceTab::Mcp(_) => {}
        }
        });
        for action in table_actions {
            self.table_action(id, action);
        }
        for action in query_actions {
            self.query_action(id, action);
        }
        for action in designer_actions {
            self.query_designer_action(id, action);
        }
        for action in er_actions {
            self.er_diagram_action(id, action);
        }
        tab_out
    }

    fn welcome(&mut self, ui: &mut Ui) {
        let p = Palette::of(ui);
        let mut connect = None;
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() * 0.22).max(20.0));
            let (mark, _) = ui.allocate_exact_size(vec2(56.0, 56.0), Sense::hover());
            ui.painter().rect_filled(mark, 14.0, p.accent_fill);
            widgets::paint_icon(ui.painter(), mark, Icon::Database, p.accent_text);
            ui.add_space(Space::MD);
            ui.label(RichText::new("NightDB").font(semibold(24.0)));
            ui.label(
                RichText::new("Native database client for SQLite, PostgreSQL, MySQL, SQL Server and MongoDB")
                    .color(p.text_dim),
            );
            ui.add_space(Space::MD);
            let btn_font = egui::FontId::proportional(TextSize::SM);
            let w1 = 16.0
                + 15.0
                + ui.painter()
                    .layout_no_wrap("New connection…".into(), btn_font.clone(), p.text)
                    .size()
                    .x;
            let w2 = 16.0
                + 15.0
                + ui.painter()
                    .layout_no_wrap("Import connections…".into(), btn_font, p.text)
                    .size()
                    .x;
            let row_w = w1 + ui.spacing().item_spacing.x + w2;
            ui.horizontal(|ui| {
                ui.add_space(((ui.available_width() - row_w) * 0.5).max(0.0));
                if widgets::icon_text_button(ui, Icon::Plus, "New connection…", false, None)
                    .clicked()
                {
                    self.form = Some(ConnectionForm::new_connection());
                }
                if widgets::icon_text_button(
                    ui,
                    Icon::Download,
                    "Import connections…",
                    false,
                    None,
                )
                .clicked()
                {
                    self.import_modal.open_empty();
                }
            });
            if !self.connections.is_empty() {
                ui.add_space(Space::MD);
            }
            for config in self.connections.iter().take(8) {
                let (rect, response) =
                    ui.allocate_exact_size(vec2(360.0, 40.0), Sense::click());
                let fill = if response.hovered() { p.hover } else { p.panel_bg };
                ui.painter().rect(
                    rect,
                    Radius::MD,
                    fill,
                    Stroke::new(1.0, p.border),
                    egui::StrokeKind::Inside,
                );
                let badge = egui::Rect::from_center_size(
                    egui::pos2(rect.left() + 24.0, rect.center().y),
                    vec2(26.0, 20.0),
                );
                let conn_color = crate::theme::effective_connection_color(
                    config,
                    &self.settings.connection_view.group_meta,
                );
                widgets::engine_badge_with_color(ui, badge, config.kind, conn_color);
                ui.painter().text(
                    egui::pos2(rect.left() + 46.0, rect.center().y),
                    Align2::LEFT_CENTER,
                    &config.name,
                    semibold(TextSize::MD),
                    p.text,
                );
                if response.on_hover_text(config.summary()).clicked() {
                    connect = Some(config.id.clone());
                }
                ui.add_space(Space::XS);
            }
        });
        if let Some(conn_id) = connect {
            self.show_sidebar = true;
            let key = SessionKey {
                conn_id,
                database: String::new(),
            };
            if self.sessions.contains_key(&key) {
                self.sidebar.expand(key);
            } else {
                self.connect(key);
            }
        }
    }

    fn sidebar_action(&mut self, action: SidebarAction) {
        match action {
            SidebarAction::Connect(key) | SidebarAction::Refresh(key) => self.connect(key),
            SidebarAction::IndexCatalog(id) => self.index_catalog(&id),
            SidebarAction::Disconnect(id) => self.disconnect(&id),
            SidebarAction::NewConnection => {
                self.form = Some(ConnectionForm::new_connection().with_groups(self.group_names()));
            }
            SidebarAction::EditConnection(id) => {
                let groups = self.group_names();
                if let Some(c) = self.config(&id) {
                    self.form = Some(ConnectionForm::edit(c.clone()).with_groups(groups));
                }
            }
            SidebarAction::DuplicateConnection(id) => {
                if let Some(c) = self.config(&id) {
                    let copy = ConnectionConfig {
                        id: new_connection_id(),
                        name: format!("{} (copy)", c.name),
                        ..c.clone()
                    };
                    self.connections.push(copy);
                    self.save_connections();
                }
            }
            SidebarAction::DeleteConnection(id) => {
                if let Some(c) = self.config(&id) {
                    self.confirm = Some(Confirm::DeleteConnection {
                        name: c.name.clone(),
                        id,
                    });
                }
            }
            SidebarAction::TogglePin(id) => {
                if let Some(c) = self.connections.iter_mut().find(|c| c.id == id) {
                    c.pinned = !c.pinned;
                    self.save_connections();
                }
            }
            SidebarAction::ToggleReadOnly(id) => {
                if let Some(c) = self.connections.iter_mut().find(|c| c.id == id) {
                    c.read_only = !c.read_only;
                    let ro = c.read_only;
                    for tab in &mut self.tabs {
                        match tab {
                            WorkspaceTab::Table(t) if t.target.key.conn_id == id => {
                                t.target.read_only = ro;
                            }
                            WorkspaceTab::Query(q) if q.target.key.conn_id == id => {
                                q.target.read_only = ro;
                            }
                            WorkspaceTab::QueryDesigner(d) if d.target.key.conn_id == id => {
                                d.target.read_only = ro;
                            }
                            _ => {}
                        }
                    }
                    self.save_connections();
                }
            }
            SidebarAction::SetColor(id, color) => {
                if let Some(c) = self.connections.iter_mut().find(|c| c.id == id) {
                    c.color = color;
                    self.save_connections();
                }
            }
            SidebarAction::SetGroup(id, group) => {
                if let Some(c) = self.connections.iter_mut().find(|c| c.id == id) {
                    c.group = group;
                    self.save_connections();
                }
            }
            SidebarAction::SetEnvironment(id, env) => {
                if let Some(c) = self.connections.iter_mut().find(|c| c.id == id) {
                    c.environment = env;
                    self.save_connections();
                }
            }
            SidebarAction::OpenOrganizer => {
                self.settings_modal.open_organizer = true;
            }
            SidebarAction::PromptNewGroupFor(id) => {
                self.group_dialog = Some(GroupDialog {
                    title: "Move to new group".into(),
                    name: String::new(),
                    color: 0,
                    pinned: false,
                    notes: String::new(),
                    target: GroupDialogTarget::AssignConnection(id),
                });
            }
            SidebarAction::PromptNewGroup => {
                self.group_dialog = Some(GroupDialog {
                    title: "New connection group".into(),
                    name: String::new(),
                    color: 0,
                    pinned: false,
                    notes: String::new(),
                    target: GroupDialogTarget::NewGroup,
                });
            }
            SidebarAction::PromptRenameGroup(old) => {
                let meta = self
                    .settings
                    .connection_view
                    .group_meta
                    .get(&old)
                    .cloned()
                    .unwrap_or_default();
                self.group_dialog = Some(GroupDialog {
                    title: format!("Edit group “{old}”"),
                    name: old.clone(),
                    color: meta.color,
                    pinned: meta.pinned,
                    notes: meta.notes,
                    target: GroupDialogTarget::RenameGroup(old),
                });
            }
            SidebarAction::NewConnectionInGroup(group) => {
                let mut form = ConnectionForm::new_connection().with_groups(self.group_names());
                if let Some(meta) = self.settings.connection_view.group_meta.get(&group) {
                    form.config.color = meta.color;
                }
                form.config.group = group;
                self.form = Some(form);
            }
            SidebarAction::ToggleGroupPin(group) => {
                let meta = self
                    .settings
                    .connection_view
                    .group_meta
                    .entry(group)
                    .or_default();
                meta.pinned = !meta.pinned;
                self.settings.save();
            }
            SidebarAction::SetGroupColor(group, color) => {
                let meta = self
                    .settings
                    .connection_view
                    .group_meta
                    .entry(group)
                    .or_default();
                meta.color = color;
                self.settings.save();
            }
            SidebarAction::SetGroupReadOnly(group, read_only) => {
                let mut changed = false;
                for c in &mut self.connections {
                    let g = c.group.trim();
                    let matches = if group == "Ungrouped" {
                        g.is_empty()
                    } else {
                        g == group
                    };
                    if matches && c.read_only != read_only {
                        c.read_only = read_only;
                        changed = true;
                    }
                }
                if changed {
                    self.save_connections();
                }
            }
            SidebarAction::DeleteGroup(group) => {
                let mut changed = false;
                for c in &mut self.connections {
                    if c.group.trim() == group {
                        c.group.clear();
                        changed = true;
                    }
                }
                self.settings.connection_view.group_meta.remove(&group);
                self.settings.connection_view.collapsed_groups.remove(&group);
                self.settings
                    .connection_view
                    .group_order
                    .retain(|g| g != &group);
                self.settings.save();
                if changed {
                    self.save_connections();
                    self.toast(false, format!("Group “{group}” removed"));
                }
            }
            SidebarAction::ConnectGroup(group) => {
                let ids: Vec<String> = self
                    .connections
                    .iter()
                    .filter(|c| {
                        let g = c.group.trim();
                        if group == "Ungrouped" {
                            g.is_empty()
                        } else {
                            g == group
                        }
                    })
                    .map(|c| c.id.clone())
                    .collect();
                for conn_id in ids {
                    let key = SessionKey {
                        conn_id,
                        database: String::new(),
                    };
                    if !self.sessions.contains_key(&key) {
                        self.connect(key);
                    }
                }
            }
            SidebarAction::DisconnectGroup(group) => {
                let ids: Vec<String> = self
                    .connections
                    .iter()
                    .filter(|c| {
                        let g = c.group.trim();
                        if group == "Ungrouped" {
                            g.is_empty()
                        } else {
                            g == group
                        }
                    })
                    .map(|c| c.id.clone())
                    .collect();
                for conn_id in ids {
                    self.disconnect(&conn_id);
                }
            }
            SidebarAction::ConnectSubGroup(group, kind) => {
                let ids: Vec<String> = self
                    .connections
                    .iter()
                    .filter(|c| {
                        let g = c.group.trim();
                        let group_match = if group == "Ungrouped" {
                            g.is_empty()
                        } else {
                            g == group
                        };
                        group_match && c.kind == kind
                    })
                    .map(|c| c.id.clone())
                    .collect();
                for conn_id in ids {
                    let key = SessionKey {
                        conn_id,
                        database: String::new(),
                    };
                    if !self.sessions.contains_key(&key) {
                        self.connect(key);
                    }
                }
            }
            SidebarAction::DisconnectSubGroup(group, kind) => {
                let ids: Vec<String> = self
                    .connections
                    .iter()
                    .filter(|c| {
                        let g = c.group.trim();
                        let group_match = if group == "Ungrouped" {
                            g.is_empty()
                        } else {
                            g == group
                        };
                        group_match && c.kind == kind
                    })
                    .map(|c| c.id.clone())
                    .collect();
                for conn_id in ids {
                    self.disconnect(&conn_id);
                }
            }
            SidebarAction::ConnectIds(ids) => {
                for conn_id in ids {
                    let key = SessionKey {
                        conn_id,
                        database: String::new(),
                    };
                    if !self.sessions.contains_key(&key) {
                        self.connect(key);
                    }
                }
            }
            SidebarAction::DisconnectIds(ids) => {
                for conn_id in ids {
                    self.disconnect(&conn_id);
                }
            }
            SidebarAction::MoveConnection(id, delta) => {
                // Ensure sort_order is initialized sequentially before swapping.
                for (idx, c) in self.connections.iter_mut().enumerate() {
                    c.sort_order = idx as i32;
                }
                if let Some(pos) = self.connections.iter().position(|c| c.id == id) {
                    let target = (pos as isize + delta as isize)
                        .clamp(0, self.connections.len().saturating_sub(1) as isize)
                        as usize;
                    if target != pos {
                        self.connections.swap(pos, target);
                        for (idx, c) in self.connections.iter_mut().enumerate() {
                            c.sort_order = idx as i32;
                        }
                        self.save_connections();
                    }
                }
            }
            SidebarAction::MoveConnectionToGroup { id, group } => {
                if let Some(c) = self.connections.iter_mut().find(|c| c.id == id)
                    && c.group.trim() != group.trim()
                {
                    c.group = group;
                    self.save_connections();
                }
            }
            SidebarAction::MoveConnectionRelative {
                id,
                target_id,
                after,
            } => {
                if let Some(target_group) = self
                    .connections
                    .iter()
                    .find(|c| c.id == target_id)
                    .map(|c| c.group.clone())
                    && let Some(src_idx) = self.connections.iter().position(|c| c.id == id)
                {
                    let mut moved = self.connections.remove(src_idx);
                    moved.group = target_group;
                    if let Some(dst_idx) = self.connections.iter().position(|c| c.id == target_id) {
                        let insert_idx = dst_idx + usize::from(after);
                        self.connections.insert(insert_idx, moved);
                    } else {
                        self.connections.push(moved);
                    }
                    for (idx, c) in self.connections.iter_mut().enumerate() {
                        c.sort_order = idx as i32;
                    }
                    if self.settings.connection_view.sort_by
                        != crate::settings::ConnectionSortBy::Manual
                    {
                        self.settings.connection_view.sort_by =
                            crate::settings::ConnectionSortBy::Manual;
                        self.settings.save();
                    }
                    self.save_connections();
                }
            }
            SidebarAction::ReorderGroup {
                group,
                target_group,
                after,
            } => {
                let mut order = crate::sidebar::ordered_group_names(
                    &self.connections,
                    &self.sessions,
                    &self.settings.connection_view,
                );
                if let Some(src) = order.iter().position(|g| g == &group) {
                    let moved = order.remove(src);
                    if let Some(dst) = order.iter().position(|g| g == &target_group) {
                        order.insert(dst + usize::from(after), moved);
                    } else {
                        order.push(moved);
                    }
                    self.settings.connection_view.group_order = order;
                    self.settings.save();
                }
            }
            SidebarAction::MoveGroupDelta(group, delta) => {
                let mut order = crate::sidebar::ordered_group_names(
                    &self.connections,
                    &self.sessions,
                    &self.settings.connection_view,
                );
                if let Some(pos) = order.iter().position(|g| g == &group) {
                    let target = (pos as isize + delta as isize)
                        .clamp(0, order.len().saturating_sub(1) as isize)
                        as usize;
                    if target != pos {
                        order.swap(pos, target);
                        self.settings.connection_view.group_order = order;
                        self.settings.save();
                    }
                }
            }
            SidebarAction::ReorderEngine {
                kind,
                target_kind,
                after,
            } => {
                let all_kinds = [
                    nightdb_core::model::DbKind::Sqlite,
                    nightdb_core::model::DbKind::Postgres,
                    nightdb_core::model::DbKind::Mysql,
                    nightdb_core::model::DbKind::Mssql,
                    nightdb_core::model::DbKind::Mongo,
                ];
                let existing = &self.settings.connection_view.engine_order;
                let mut order: Vec<nightdb_core::model::DbKind> = all_kinds.to_vec();
                order.sort_by(|a, b| {
                    let pa = existing.iter().position(|k| k == a);
                    let pb = existing.iter().position(|k| k == b);
                    match (pa, pb) {
                        (Some(x), Some(y)) => x.cmp(&y),
                        (Some(_), None) => std::cmp::Ordering::Less,
                        (None, Some(_)) => std::cmp::Ordering::Greater,
                        (None, None) => a.label().cmp(b.label()),
                    }
                });
                if let Some(src) = order.iter().position(|k| *k == kind) {
                    let moved = order.remove(src);
                    if let Some(dst) = order.iter().position(|k| *k == target_kind) {
                        order.insert(dst + usize::from(after), moved);
                    } else {
                        order.push(moved);
                    }
                    self.settings.connection_view.engine_order = order;
                    self.settings.save();
                }
            }
            SidebarAction::ConnectAll => {
                let ids: Vec<String> = self.connections.iter().map(|c| c.id.clone()).collect();
                for conn_id in ids {
                    let key = SessionKey {
                        conn_id,
                        database: String::new(),
                    };
                    if !self.sessions.contains_key(&key) {
                        self.connect(key);
                    }
                }
            }
            SidebarAction::DisconnectAll => {
                let ids: Vec<String> = self.connections.iter().map(|c| c.id.clone()).collect();
                for conn_id in ids {
                    self.disconnect(&conn_id);
                }
            }
            SidebarAction::ExportConnections => {
                self.export_modal.open_for(&self.connections);
            }
            SidebarAction::ImportConnections => {
                self.import_modal.open_empty();
            }
            SidebarAction::SettingsChanged => {
                self.settings.save();
            }
            SidebarAction::NewQuery(key) => self.open_query(&key, None, String::new()),
            SidebarAction::NewQueryDesigner(key) => self.open_query_designer(&key, None),
            SidebarAction::OpenErDiagram(key) => self.open_er_diagram(&key),
            SidebarAction::DesignTable(key, table) => {
                self.open_query_designer(&key, Some(table));
            }
            SidebarAction::AddToQueryDesigner(key, table) => {
                let target_id = self
                    .active_tab
                    .and_then(|aid| {
                        self.tabs.iter().find_map(|t| match t {
                            WorkspaceTab::QueryDesigner(d)
                                if d.id == aid && d.target.key == key =>
                            {
                                Some(d.id)
                            }
                            _ => None,
                        })
                    })
                    .or_else(|| {
                        self.tabs.iter().find_map(|t| match t {
                            WorkspaceTab::QueryDesigner(d) if d.target.key == key => Some(d.id),
                            _ => None,
                        })
                    });
                if let Some(id) = target_id {
                    if let Some(d) = self.query_designer_mut(id) {
                        let n = d.designer.tables.len() as f32;
                        let x = 32.0 + (n % 3.0) * 260.0;
                        let y = 32.0 + (n / 3.0).floor() * 200.0;
                        d.designer.add_table(table, x, y);
                        d.preview = false;
                    }
                    self.activate(id);
                } else {
                    self.open_query_designer(&key, Some(table));
                }
            }
            SidebarAction::OpenTable(key, table) => {
                self.open_table_view(&key, table, TableView::Data, None);
            }
            SidebarAction::OpenTablePermanent(key, table) => {
                self.open_table_view_with_mode(&key, table, TableView::Data, None, false, false);
            }
            SidebarAction::OpenTableNewTab(key, table) => {
                self.open_table_view_with_mode(&key, table, TableView::Data, None, true, false);
            }
            SidebarAction::OpenColumn(key, table, column) => {
                self.open_table_view(&key, table, TableView::Data, Some(column));
            }
            SidebarAction::OpenStructure(key, table) => {
                self.open_table_view(&key, table, TableView::Structure, None);
            }
            SidebarAction::OpenDdl(key, table) => {
                self.open_table_view(&key, table, TableView::Ddl, None);
            }
            SidebarAction::OpenRoutine(key, routine) => {
                self.open_routine_or_connect(&key, routine);
            }
            SidebarAction::CopyCollections(key, colls, views) => {
                let count = colls.len() + views.len();
                // Ctrl+V only reaches the app while the system clipboard is not empty.
                let names: Vec<&str> = colls.iter().chain(&views).map(String::as_str).collect();
                self.ctx.copy_text(names.join("\n"));
                self.mongo_clipboard = Some(crate::MongoClipboard::Collections {
                    key,
                    names: colls,
                    views,
                });
                self.toast(
                    false,
                    format!(
                        "Copied {count} object{} to clipboard",
                        if count == 1 { "" } else { "s" }
                    ),
                );
            }
            SidebarAction::CopyDatabase(key) => {
                let db = key.database.clone();
                self.ctx.copy_text(db.clone());
                self.mongo_clipboard = Some(crate::MongoClipboard::Database { key });
                self.toast(false, format!("Copied database '{db}' to clipboard"));
            }
            SidebarAction::ExportDatabases(keys) => {
                if let Some(first) = keys.first() {
                    let conn_id = first.conn_id.clone();
                    let conn_name = self
                        .config(&conn_id)
                        .map(|c| c.name.clone())
                        .unwrap_or_else(|| conn_id.clone());
                    let databases: Vec<String> = keys
                        .into_iter()
                        .filter(|k| k.conn_id == conn_id && !k.database.is_empty())
                        .map(|k| k.database)
                        .collect();
                    if !databases.is_empty() {
                        self.db_export_dlg.open_for(conn_id, conn_name, databases);
                    }
                }
            }
            SidebarAction::ImportDatabases(key) => {
                let conn_name = self
                    .config(&key.conn_id)
                    .map(|c| c.name.clone())
                    .unwrap_or_else(|| key.conn_id.clone());
                self.db_import_dlg.open_server(key.conn_id, conn_name);
            }
            SidebarAction::ImportIntoDatabase(key) => {
                let conn_name = self
                    .config(&key.conn_id)
                    .map(|c| c.name.clone())
                    .unwrap_or_else(|| key.conn_id.clone());
                self.db_import_dlg
                    .open_database(key.conn_id, conn_name, key.database);
            }
            SidebarAction::CreateMongoDatabase(key) => {
                self.mongo_prompt = Some(crate::dialogs::MongoPromptDialog {
                    title: "Create MongoDB Database".into(),
                    primary_label: "Database Name".into(),
                    primary_value: String::new(),
                    secondary_label: Some("Initial Collection".into()),
                    secondary_value: "collection1".into(),
                    submit_label: "Create".into(),
                    target: crate::dialogs::MongoPromptTarget::CreateDatabase {
                        conn_id: key.conn_id,
                    },
                });
            }
            SidebarAction::CreateMongoCollection(key) => {
                self.mongo_prompt = Some(crate::dialogs::MongoPromptDialog {
                    title: format!("Create Collection in \"{}\"", key.database),
                    primary_label: "Collection Name".into(),
                    primary_value: String::new(),
                    secondary_label: None,
                    secondary_value: String::new(),
                    submit_label: "Create".into(),
                    target: crate::dialogs::MongoPromptTarget::CreateCollection { key },
                });
            }
            SidebarAction::RenameMongoDatabase(key) => {
                self.mongo_prompt = Some(crate::dialogs::MongoPromptDialog {
                    title: format!("Rename Database \"{}\"", key.database),
                    primary_label: "New Database Name".into(),
                    primary_value: key.database.clone(),
                    secondary_label: None,
                    secondary_value: String::new(),
                    submit_label: "Rename".into(),
                    target: crate::dialogs::MongoPromptTarget::RenameDatabase { key },
                });
            }
            SidebarAction::RenameMongoCollection(key, old_name) => {
                self.mongo_prompt = Some(crate::dialogs::MongoPromptDialog {
                    title: format!("Rename Collection \"{old_name}\""),
                    primary_label: "New Collection Name".into(),
                    primary_value: old_name.clone(),
                    secondary_label: None,
                    secondary_value: String::new(),
                    submit_label: "Rename".into(),
                    target: crate::dialogs::MongoPromptTarget::RenameCollection { key, old_name },
                });
            }
            SidebarAction::ClearMongoCollections(key, names) => {
                self.confirm = Some(Confirm::ClearMongoCollections { key, names });
            }
            SidebarAction::DropMongoCollections(key, names) => {
                self.confirm = Some(Confirm::DropMongoCollections { key, names });
            }
            SidebarAction::DropMongoDatabase(keys) => {
                if !keys.is_empty() {
                    self.confirm = Some(Confirm::DropMongoDatabase { keys });
                }
            }
            SidebarAction::CreateDatabase(key) => {
                if let Some(cfg) = self.config(&key.conn_id).cloned() {
                    self.create_db_dlg = Some(crate::db_admin_dialog::CreateDbDialog::new(
                        key.conn_id,
                        cfg.kind,
                    ));
                }
            }
            SidebarAction::DatabaseSettings(key) => {
                self.open_db_settings_modal(key);
            }
            SidebarAction::RenameDatabase(key) => {
                if let Some(cfg) = self.config(&key.conn_id).cloned() {
                    self.sql_prompt_dlg = Some(crate::db_admin_dialog::SqlPromptDialog {
                        title: format!("Rename Database \"{}\"", key.database),
                        description: "Renames the database on the server.".into(),
                        input_label: Some("New Name".into()),
                        input_value: key.database.clone(),
                        checkbox_label: None,
                        checkbox_value: false,
                        danger: false,
                        submit_label: "Rename".into(),
                        target: crate::db_admin_dialog::SqlPromptTarget::RenameDatabase {
                            key,
                            kind: cfg.kind,
                        },
                        in_progress: false,
                        status_message: None,
                        progress: None,
                        error: None,
                    });
                }
            }
            SidebarAction::DropDatabase(keys) => {
                if let Some(first) = keys.first()
                    && let Some(cfg) = self.config(&first.conn_id).cloned()
                {
                    let force_lbl = match cfg.kind {
                        DbKind::Postgres => Some("Force disconnect active sessions (WITH FORCE)".into()),
                        DbKind::Mssql => Some("Rollback active transactions immediately (SINGLE_USER)".into()),
                        _ => None,
                    };
                    let (title, description, submit_label) = if keys.len() == 1 {
                        let db = &first.database;
                        (
                            format!("Drop Database \"{db}\""),
                            format!(
                                "This will permanently delete database '{db}' and all its tables/data."
                            ),
                            "Drop Database".into(),
                        )
                    } else {
                        let preview_names: Vec<&str> =
                            keys.iter().take(5).map(|k| k.database.as_str()).collect();
                        let list = if keys.len() > 5 {
                            format!("{}, … (+{} more)", preview_names.join(", "), keys.len() - 5)
                        } else {
                            preview_names.join(", ")
                        };
                        (
                            format!("Drop {} Databases", keys.len()),
                            format!(
                                "This will permanently delete {} databases ({list}) and all their tables/data.",
                                keys.len()
                            ),
                            format!("Drop {} Databases", keys.len()),
                        )
                    };
                    self.sql_prompt_dlg = Some(crate::db_admin_dialog::SqlPromptDialog {
                        title,
                        description,
                        input_label: None,
                        input_value: String::new(),
                        checkbox_label: force_lbl,
                        checkbox_value: false,
                        danger: true,
                        submit_label,
                        target: crate::db_admin_dialog::SqlPromptTarget::DropDatabase {
                            keys,
                            kind: cfg.kind,
                        },
                        in_progress: false,
                        status_message: None,
                        progress: None,
                        error: None,
                    });
                }
            }
            SidebarAction::OpenDbTools(key, tab) => {
                self.open_db_tools_modal(key, tab);
            }
            SidebarAction::CreateTable(key) => {
                if let Some(cfg) = self.config(&key.conn_id).cloned() {
                    self.create_table_dlg =
                        Some(crate::db_admin_dialog::CreateTableDialog::new(key, cfg.kind));
                }
            }
            SidebarAction::RenameTable(key, table) => {
                if let Some(cfg) = self.config(&key.conn_id).cloned() {
                    let obj = if table.is_view { "View" } else { "Table" };
                    self.sql_prompt_dlg = Some(crate::db_admin_dialog::SqlPromptDialog {
                        title: format!("Rename {obj} \"{}\"", table.name),
                        description: String::new(),
                        input_label: Some("New Name".into()),
                        input_value: table.name.clone(),
                        checkbox_label: None,
                        checkbox_value: false,
                        danger: false,
                        submit_label: "Rename".into(),
                        target: crate::db_admin_dialog::SqlPromptTarget::RenameTable {
                            key,
                            kind: cfg.kind,
                            table,
                        },
                        in_progress: false,
                        status_message: None,
                        progress: None,
                        error: None,
                    });
                }
            }
            SidebarAction::DuplicateTable(key, table) => {
                if let Some(cfg) = self.config(&key.conn_id).cloned() {
                    self.sql_prompt_dlg = Some(crate::db_admin_dialog::SqlPromptDialog {
                        title: format!("Duplicate Table \"{}\"", table.name),
                        description: "Creates a copy of this table in the same schema.".into(),
                        input_label: Some("New Table Name".into()),
                        input_value: format!("{}_copy", table.name),
                        checkbox_label: Some("Copy existing rows (data)".into()),
                        checkbox_value: true,
                        danger: false,
                        submit_label: "Duplicate".into(),
                        target: crate::db_admin_dialog::SqlPromptTarget::DuplicateTable {
                            key,
                            kind: cfg.kind,
                            table,
                        },
                        in_progress: false,
                        status_message: None,
                        progress: None,
                        error: None,
                    });
                }
            }
            SidebarAction::BackupTable(key, table) => {
                if let Some(cfg) = self.config(&key.conn_id).cloned() {
                    let today = chrono::Local::now().date_naive();
                    self.sql_prompt_dlg = Some(crate::db_admin_dialog::SqlPromptDialog {
                        title: format!("Backup Table \"{}\"", table.name),
                        description: "Copies all rows into a new table in the same schema.".into(),
                        input_label: Some("Backup Table Name".into()),
                        input_value: nightdb_core::db_admin::backup_name(&table.name, today),
                        checkbox_label: None,
                        checkbox_value: true,
                        danger: false,
                        submit_label: "Backup".into(),
                        target: crate::db_admin_dialog::SqlPromptTarget::DuplicateTable {
                            key,
                            kind: cfg.kind,
                            table,
                        },
                        in_progress: false,
                        status_message: None,
                        progress: None,
                        error: None,
                    });
                }
            }
            SidebarAction::BackupMongoCollection(key, name) => {
                let today = chrono::Local::now().date_naive();
                self.mongo_prompt = Some(crate::dialogs::MongoPromptDialog {
                    title: format!("Backup Collection \"{name}\""),
                    primary_label: "Backup Collection Name".into(),
                    primary_value: nightdb_core::db_admin::backup_name(&name, today),
                    secondary_label: None,
                    secondary_value: String::new(),
                    submit_label: "Backup".into(),
                    target: crate::dialogs::MongoPromptTarget::BackupCollection { key, name },
                });
            }
            SidebarAction::TruncateTable(key, table) => {
                if let Some(cfg) = self.config(&key.conn_id).cloned() {
                    self.sql_prompt_dlg = Some(crate::db_admin_dialog::SqlPromptDialog {
                        title: format!("Truncate Table \"{}\"", table.name),
                        description: "Deletes ALL rows from this table. The table structure is kept.".into(),
                        input_label: None,
                        input_value: String::new(),
                        checkbox_label: None,
                        checkbox_value: false,
                        danger: true,
                        submit_label: "Truncate".into(),
                        target: crate::db_admin_dialog::SqlPromptTarget::TruncateTable {
                            key,
                            kind: cfg.kind,
                            table,
                        },
                        in_progress: false,
                        status_message: None,
                        progress: None,
                        error: None,
                    });
                }
            }
            SidebarAction::DropTable(key, table) => {
                if let Some(cfg) = self.config(&key.conn_id).cloned() {
                    let obj = if table.is_view { "View" } else { "Table" };
                    let cascade_lbl = if matches!(cfg.kind, DbKind::Postgres | DbKind::Mysql) {
                        Some("CASCADE (drop dependent views/constraints)".into())
                    } else {
                        None
                    };
                    self.sql_prompt_dlg = Some(crate::db_admin_dialog::SqlPromptDialog {
                        title: format!("Drop {obj} \"{}\"", table.name),
                        description: format!("Permanently deletes {obj} '{}' and all its data.", table.name),
                        input_label: None,
                        input_value: String::new(),
                        checkbox_label: cascade_lbl,
                        checkbox_value: false,
                        danger: true,
                        submit_label: format!("Drop {obj}"),
                        target: crate::db_admin_dialog::SqlPromptTarget::DropTable {
                            key,
                            kind: cfg.kind,
                            table,
                        },
                        in_progress: false,
                        status_message: None,
                        progress: None,
                        error: None,
                    });
                }
            }
            SidebarAction::DropTables(key, tables) => {
                if let Some(cfg) = self.config(&key.conn_id).cloned() {
                    let cascade_lbl = if matches!(cfg.kind, DbKind::Postgres | DbKind::Mysql) {
                        Some("CASCADE (drop dependent views/constraints)".into())
                    } else {
                        None
                    };
                    let count = tables.len();
                    self.sql_prompt_dlg = Some(crate::db_admin_dialog::SqlPromptDialog {
                        title: format!("Drop {count} objects"),
                        description: format!(
                            "Permanently deletes these {count} tables/views and all their data."
                        ),
                        input_label: None,
                        input_value: String::new(),
                        checkbox_label: cascade_lbl,
                        checkbox_value: false,
                        danger: true,
                        submit_label: format!("Drop {count} objects"),
                        target: crate::db_admin_dialog::SqlPromptTarget::DropTables {
                            key,
                            kind: cfg.kind,
                            tables: nightdb_core::db_admin::order_for_drop(tables),
                        },
                        in_progress: false,
                        status_message: None,
                        progress: None,
                        error: None,
                    });
                }
            }
            SidebarAction::DropRoutine(key, routine) => {
                if let Some(cfg) = self.config(&key.conn_id).cloned() {
                    let cascade_lbl = if matches!(cfg.kind, DbKind::Postgres | DbKind::Mysql) {
                        Some("CASCADE".into())
                    } else {
                        None
                    };
                    self.sql_prompt_dlg = Some(crate::db_admin_dialog::SqlPromptDialog {
                        title: format!("Drop \"{}\"", routine.name),
                        description: format!("Permanently deletes '{}' from the database.", routine.name),
                        input_label: None,
                        input_value: String::new(),
                        checkbox_label: cascade_lbl,
                        checkbox_value: false,
                        danger: true,
                        submit_label: "Drop".into(),
                        target: crate::db_admin_dialog::SqlPromptTarget::DropRoutine {
                            key,
                            kind: cfg.kind,
                            routine,
                        },
                        in_progress: false,
                        status_message: None,
                        progress: None,
                        error: None,
                    });
                }
            }
            SidebarAction::CreateIndex(key, table) => {
                if let Some(cfg) = self.config(&key.conn_id).cloned() {
                    self.create_index_dlg = Some(crate::db_admin_dialog::CreateIndexDialog::new(
                        key, cfg.kind, &table,
                    ));
                }
            }
            SidebarAction::GenerateSampleData(key, table) => {
                if let Some(cfg) = self.config(&key.conn_id).cloned() {
                    self.sample_data_dlg = Some(crate::db_admin_dialog::SampleDataDialog {
                        key,
                        kind: cfg.kind,
                        table,
                        row_count: 10,
                    });
                }
            }
            SidebarAction::GenerateTableSql(key, table, tmpl) => {
                if let Some(cfg) = self.config(&key.conn_id).cloned() {
                    let sql = match tmpl {
                        sidebar::SqlTemplateKind::Select => {
                            nightdb_core::db_admin::build_select_template(cfg.kind, &table)
                        }
                        sidebar::SqlTemplateKind::Insert => {
                            nightdb_core::db_admin::build_insert_template(cfg.kind, &table)
                        }
                        sidebar::SqlTemplateKind::Update => {
                            nightdb_core::db_admin::build_update_template(cfg.kind, &table)
                        }
                        sidebar::SqlTemplateKind::Delete => {
                            nightdb_core::db_admin::build_delete_template(cfg.kind, &table)
                        }
                    };
                    self.open_query(&key, Some(format!("{} SQL", table.name)), sql);
                }
            }
            SidebarAction::PasteCollections(dst_key) => {
                match self.mongo_clipboard.clone() {
                    Some(crate::MongoClipboard::Collections {
                        key: src_key,
                        names: colls,
                        views,
                    }) => {
                        let dst_db = if dst_key.database.is_empty() {
                            src_key.database.clone()
                        } else {
                            dst_key.database.clone()
                        };
                        self.mongo_copy_dlg.open = true;
                        self.mongo_copy_dlg.is_database_copy = false;
                        self.mongo_copy_dlg.src_conn_id = src_key.conn_id;
                        self.mongo_copy_dlg.src_db = src_key.database;
                        self.mongo_copy_dlg.dst_conn_id = dst_key.conn_id;
                        self.mongo_copy_dlg.dst_db = dst_db.clone();
                        self.mongo_copy_dlg.views = views;
                        self.mongo_copy_dlg.items = colls
                            .into_iter()
                            .map(|coll| nightdb_core::mongo::MongoCopyOptions {
                                source_collection: coll.clone(),
                                target_collection: coll,
                                target_db: Some(dst_db.clone()),
                                drop_target: self.mongo_copy_dlg.replace_existing,
                                copy_indexes: self.mongo_copy_dlg.restore_indexes,
                                ..Default::default()
                            })
                            .collect();
                    }
                    Some(crate::MongoClipboard::Database { key: src_key }) => {
                        let schema = self
                            .sessions
                            .get(&src_key)
                            .map(|s| &s.schema)
                            .or_else(|| self.catalog.schema_for(&src_key));
                        let (colls, views): (Vec<String>, Vec<String>) = schema
                            .map(|s| {
                                let c = s
                                    .tables
                                    .iter()
                                    .filter(|t| !t.is_view)
                                    .map(|t| t.name.clone())
                                    .collect();
                                let v = s
                                    .tables
                                    .iter()
                                    .filter(|t| t.is_view)
                                    .map(|t| t.name.clone())
                                    .collect();
                                (c, v)
                            })
                            .unwrap_or_default();
                        if colls.is_empty() && views.is_empty() {
                            self.toast(
                                true,
                                format!(
                                    "Database '{}' has no loaded collections to copy (open or refresh it first)",
                                    src_key.database
                                ),
                            );
                            return;
                        }
                        let dst_db = if !dst_key.database.is_empty() {
                            dst_key.database.clone()
                        } else if dst_key.conn_id == src_key.conn_id {
                            format!("{}_copy", src_key.database)
                        } else {
                            src_key.database.clone()
                        };
                        self.mongo_copy_dlg.open = true;
                        self.mongo_copy_dlg.is_database_copy = true;
                        self.mongo_copy_dlg.src_conn_id = src_key.conn_id;
                        self.mongo_copy_dlg.src_db = src_key.database;
                        self.mongo_copy_dlg.dst_conn_id = dst_key.conn_id;
                        self.mongo_copy_dlg.dst_db = dst_db.clone();
                        self.mongo_copy_dlg.views = views;
                        self.mongo_copy_dlg.items = colls
                            .into_iter()
                            .map(|coll| nightdb_core::mongo::MongoCopyOptions {
                                source_collection: coll.clone(),
                                target_collection: coll,
                                target_db: Some(dst_db.clone()),
                                drop_target: self.mongo_copy_dlg.replace_existing,
                                copy_indexes: self.mongo_copy_dlg.restore_indexes,
                                ..Default::default()
                            })
                            .collect();
                    }
                    None => {
                        self.toast(
                            true,
                            "No MongoDB collections or database copied yet (use Ctrl+C first)".to_string(),
                        );
                    }
                }
            }
            SidebarAction::ToggleObjectsSideBySide => {
                self.sidebar_objects_side = !self.sidebar_objects_side;
                if self.sidebar_objects_side {
                    self.show_objects_sidebar = true;
                } else {
                    self.show_sidebar = true;
                    self.sidebar.objects_open = true;
                }
            }
            SidebarAction::HideConnectionsPanel => {
                self.show_sidebar = false;
            }
            SidebarAction::HideObjectsPanel => {
                self.show_objects_sidebar = false;
            }
            SidebarAction::ShowConnectionsPanel => {
                self.show_sidebar = true;
            }
        }
    }

    fn table_action(&mut self, master: u64, action: TableAction) {
        match action {
            TableAction::Reload { tab_id } => self.reload(tab_id, false),
            TableAction::LoadMore { tab_id } => self.load_more(tab_id),
            TableAction::ReviewChanges { tab_id } => self.review_changes(tab_id),
            TableAction::Export { format, tab_id } => self.export_all(tab_id, format),
            TableAction::FetchDdl => self.fetch_ddl(master),
            TableAction::OpenTable {
                schema,
                table,
                column,
                value,
            } => self.open_reference(master, schema, &table, column, value),
            TableAction::OpenDetail { parent_id, link } => self.open_detail(parent_id, link),
            TableAction::CloseDetail { parent_id } => {
                if let Some(t) = self.table_mut(parent_id) {
                    if let Some(d) = &t.detail
                        && d.has_any_changes()
                    {
                        t.error = Some("Save or revert the detail changes first".into());
                    } else {
                        t.detail = None;
                        t.detail_link = None;
                    }
                }
            }
            TableAction::SyncDetail { parent_id } => self.sync_detail(parent_id),
            TableAction::OpenQuery { sql } => {
                if let Some(t) = self.table_mut(master) {
                    let key = t.target.key.clone();
                    self.open_query(&key, None, sql);
                }
            }
            TableAction::ToggleInspector => self.inspector.open = !self.inspector.open,
            TableAction::ShowInspector => self.inspector.open = true,
            TableAction::Cancel => {
                if let Some(t) = self.table_mut(master) {
                    let driver = t.target.driver.clone();
                    self.cancel(driver);
                }
            }
            TableAction::Toast { error, text } => self.toast(error, text),
            TableAction::OpenMongoQueryBuilder => {
                if let Some((coll, fields)) = self.table_mut(master).map(|t| {
                    let mongo = t.mongo_result.as_ref().and_then(|r| r.mongo.as_ref());
                    (
                        t.table.name.clone(),
                        build_vqb_fields(&t.columns, &t.rows, mongo),
                    )
                }) {
                    self.mongo_vqb.collection = coll;
                    self.mongo_vqb.available_fields = fields;
                    self.mongo_vqb.can_reload = false;
                    self.mongo_vqb.open = true;
                }
            }
            TableAction::RunMongoExplain => {
                if let Some((key, coll)) = self
                    .table_mut(master)
                    .map(|t| (t.target.key.clone(), t.table.name.clone()))
                {
                    let sql = format!("db.{coll}.find({{}}).explain(\"executionStats\")");
                    self.open_query(&key, Some(format!("Explain {coll}")), sql.clone());
                    if let Some(active) = self.active_tab {
                        self.run_query(active, sql);
                    }
                }
            }
            TableAction::CountMongoAll { collection } => {
                self.count_mongo_all(master, None, collection);
            }
            TableAction::CopyText(text) => {
                self.ctx.copy_text(text);
                self.toast(false, "Copied to clipboard".to_string());
            }
            TableAction::EditMongoDoc {
                collection,
                read_only,
                doc,
                mode,
            } => {
                if let Some(key) = self.table_mut(master).map(|t| t.target.key.clone()) {
                    self.mongo_doc_dlg
                        .open_doc(key, collection, read_only, doc, mode);
                }
            }
            TableAction::MongoViewPrefsChanged(mode, ps) => {
                self.settings.mongo_view_mode = mode.as_pref().to_string();
                self.settings.mongo_page_size = ps;
                self.settings.save();
            }
            TableAction::AddColumn => {
                if let Some(t) = self.table_mut(master).map(|t| (t.target.key.clone(), t.target.kind, t.table.clone())) {
                    self.add_column_dlg = Some(crate::db_admin_dialog::AddColumnDialog::new(
                        t.0, t.1, t.2.schema, t.2.name,
                    ));
                }
            }
            TableAction::RenameColumn(old_col) => {
                if let Some((key, kind, table)) = self
                    .table_mut(master)
                    .map(|t| (t.target.key.clone(), t.target.kind, t.table.clone()))
                {
                    self.sql_prompt_dlg = Some(crate::db_admin_dialog::SqlPromptDialog {
                        title: format!("Rename Column \"{old_col}\""),
                        description: format!("Table: {}", table.display_name()),
                        input_label: Some("New Column Name".into()),
                        input_value: old_col.clone(),
                        checkbox_label: None,
                        checkbox_value: false,
                        danger: false,
                        submit_label: "Rename".into(),
                        target: crate::db_admin_dialog::SqlPromptTarget::RenameColumn {
                            key,
                            kind,
                            schema: table.schema,
                            table: table.name,
                            old_col,
                        },
                        in_progress: false,
                        status_message: None,
                        progress: None,
                        error: None,
                    });
                }
            }
            TableAction::DropColumn(col_name) => {
                if let Some((key, kind, table)) = self
                    .table_mut(master)
                    .map(|t| (t.target.key.clone(), t.target.kind, t.table.clone()))
                {
                    let sql = nightdb_core::db_admin::build_drop_column_sql(
                        kind,
                        table.schema.as_deref(),
                        &table.name,
                        &col_name,
                    );
                    self.execute_admin_sql(
                        key,
                        sql,
                        format!("Drop column {col_name}"),
                        false,
                        None,
                        false,
                    );
                }
            }
            TableAction::CreateIndex => {
                if let Some((key, kind, table)) = self
                    .table_mut(master)
                    .map(|t| (t.target.key.clone(), t.target.kind, t.table.clone()))
                {
                    self.create_index_dlg = Some(crate::db_admin_dialog::CreateIndexDialog::new(
                        key, kind, &table,
                    ));
                }
            }
            TableAction::DropIndex(idx_name) => {
                if let Some((key, kind, table)) = self
                    .table_mut(master)
                    .map(|t| (t.target.key.clone(), t.target.kind, t.table.clone()))
                {
                    let sql = nightdb_core::db_admin::build_drop_index_sql(
                        kind,
                        table.schema.as_deref(),
                        &table.name,
                        &idx_name,
                    );
                    self.execute_admin_sql(
                        key,
                        sql,
                        format!("Drop index {idx_name}"),
                        false,
                        None,
                        false,
                    );
                }
            }
        }
    }

    fn query_designer_action(&mut self, id: u64, action: QueryDesignerAction) {
        match action {
            QueryDesignerAction::Run(sql) => {
                self.run_designer_query(id, sql);
            }
            QueryDesignerAction::Cancel => {
                if let Some(d) = self.query_designer_mut(id) {
                    let driver = d.target.driver.clone();
                    self.cancel(driver);
                }
            }
            QueryDesignerAction::OpenSql(sql) => {
                if let Some(d) = self.query_designer_mut(id) {
                    let key = d.target.key.clone();
                    self.open_query(&key, None, sql);
                }
            }
            QueryDesignerAction::SaveSql(sql) => {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("SQL", &["sql"])
                    .set_file_name("query.sql")
                    .save_file()
                {
                    if let Err(e) = std::fs::write(&path, sql) {
                        self.toast(true, format!("Save failed: {e}"));
                    } else {
                        self.toast(false, format!("Saved to {}", path.display()));
                    }
                }
            }
            QueryDesignerAction::ShowInspector => self.inspector.open = true,
        }
    }

    fn query_action(&mut self, id: u64, action: QueryAction) {
        match action {
            QueryAction::Run(sql) => {
                let kind = self.query_mut(id).map(|q| q.target.kind).unwrap_or_default();
                if !split_statements(&sql, kind).is_empty() {
                    self.run_query(id, sql);
                }
            }
            QueryAction::Cancel => {
                if let Some(q) = self.query_mut(id) {
                    if let Some(session) = q.mongo_debug.session.take() {
                        session.send(nightdb_core::mongo_debug::DebugCommand::Abort);
                    }
                    let driver = q.target.driver.clone();
                    let tx = q.tx_session.clone();
                    self.cancel(driver);
                    if let Some(tx) = tx {
                        self.rt.spawn(async move { tx.cancel().await });
                    }
                }
            }
            QueryAction::CommitTx => self.finish_query_tx(id, true),
            QueryAction::RollbackTx => self.finish_query_tx(id, false),
            QueryAction::ShowInspector => self.inspector.open = true,
            QueryAction::Open => {
                let kind = self
                    .query_mut(id)
                    .map(|q| q.target.kind)
                    .unwrap_or_default();
                let (filter_name, ext) = query_file_spec(kind);
                let Some(path) = rfd::FileDialog::new()
                    .add_filter(filter_name, &[ext])
                    .add_filter("All files", &["*"])
                    .pick_file()
                else {
                    return;
                };
                match std::fs::read_to_string(&path) {
                    Ok(sql) => {
                        let Some(key) = self.query_mut(id).map(|q| q.target.key.clone()) else {
                            return;
                        };
                        let title = path.file_name().map(|n| n.to_string_lossy().into_owned());
                        self.open_query(&key, title, sql);
                        if let Some(active) = self.active_tab
                            && let Some(q) = self.query_mut(active)
                        {
                            q.file = Some(path);
                        }
                    }
                    Err(e) => self.toast(true, format!("Could not open the file: {e}")),
                }
            }
            QueryAction::Save { save_as } => {
                let Some(q) = self.query_mut(id) else {
                    return;
                };
                let (filter_name, ext) = query_file_spec(q.target.kind);
                let default_name = default_query_file_name(&q.title, ext);
                let path = q.file.clone().filter(|_| !save_as).or_else(|| {
                    rfd::FileDialog::new()
                        .add_filter(filter_name, &[ext])
                        .set_file_name(&default_name)
                        .save_file()
                });
                let Some(path) = path else {
                    return;
                };
                match std::fs::write(&path, &q.sql) {
                    Ok(()) => {
                        if let Some(name) = path.file_name() {
                            q.title = name.to_string_lossy().into_owned();
                        }
                        let text = format!("Saved {}", path.display());
                        q.file = Some(path);
                        self.toast(false, text);
                    }
                    Err(e) => self.toast(true, format!("Could not save the file: {e}")),
                }
            }
            QueryAction::OpenMongoQueryBuilder => {
                let mut open_info = None;
                if let Some(q) = self.query_mut(id) {
                    let q_key = q.target.key.clone();
                    let cursor_byte = q
                        .selection
                        .map(|(_, e)| {
                            q.sql.char_indices().nth(e).map(|(b, _)| b).unwrap_or(q.sql.len())
                        })
                        .unwrap_or(0);
                    let (_, _, stmt) =
                        nightdb_core::mongo::extract_mongo_statement_at_cursor(&q.sql, cursor_byte);
                    let parsed = nightdb_core::mongo::MongoVqbState::from_mongo_script(stmt)
                        .or_else(|| nightdb_core::mongo::MongoVqbState::from_mongo_script(&q.sql));
                    let active_res = q.results.get(q.active_result);
                    let coll = parsed
                        .as_ref()
                        .map(|p| p.collection.clone())
                        .or_else(|| {
                            active_res
                                .and_then(|r| r.result.mongo.as_ref())
                                .and_then(|m| m.collection.clone())
                        })
                        .unwrap_or_default();
                    let fields = active_res
                        .map(|r| {
                            build_vqb_fields(&r.result.columns, &r.result.rows, r.result.mongo.as_ref())
                        })
                        .unwrap_or_default();
                    open_info = Some((q_key, coll, fields, parsed));
                }
                if let Some((q_key, mut coll, mut fields, parsed)) = open_info {
                    if fields.is_empty()
                        && let Some(sess) = self.sessions.get(&q_key)
                    {
                        let table = if coll.is_empty() {
                            sess.schema.tables.first()
                        } else {
                            sess.schema.tables.iter().find(|t| t.name == coll)
                        };
                        if let Some(t) = table {
                            if coll.is_empty() {
                                coll = t.name.clone();
                            }
                            fields = build_vqb_fields(&t.columns, &[], None);
                        }
                    }
                    if let Some(st) = parsed {
                        self.mongo_vqb.collection = st.collection.clone();
                        self.mongo_vqb.state = st;
                    } else if !coll.is_empty() {
                        self.mongo_vqb.collection = coll;
                    }
                    self.mongo_vqb.available_fields = fields;
                    self.mongo_vqb.can_reload = true;
                    self.mongo_vqb.open = true;
                }
            }
            QueryAction::RunMongoExplain(sql) => {
                let trimmed = sql.trim().trim_end_matches(';');
                if !trimmed.is_empty() {
                    let explain_sql = if trimmed.contains(".explain(") {
                        trimmed.to_string()
                    } else {
                        format!("{trimmed}.explain(\"executionStats\")")
                    };
                    self.run_query(id, explain_sql);
                }
            }
            QueryAction::CountMongoAll {
                result_index,
                collection,
            } => {
                self.count_mongo_all(id, Some(result_index), collection);
            }
            QueryAction::CopyText(text) => {
                self.ctx.copy_text(text);
                self.toast(false, "Copied to clipboard".to_string());
            }
            QueryAction::EditMongoDoc {
                collection,
                read_only,
                doc,
                mode,
            } => {
                if let Some(key) = self.query_mut(id).map(|q| q.target.key.clone()) {
                    self.mongo_doc_dlg
                        .open_doc(key, collection, read_only, doc, mode);
                }
            }
            QueryAction::MongoViewPrefsChanged(mode, ps) => {
                self.settings.mongo_view_mode = mode.as_pref().to_string();
                self.settings.mongo_page_size = ps;
                self.settings.save();
            }
            QueryAction::Debug(sql) => {
                if !sql.trim().is_empty() {
                    self.debug_mongo_query(id, sql);
                }
            }
            QueryAction::DebugContinue => {
                if let Some(q) = self.query_mut(id)
                    && let Some(ref session) = q.mongo_debug.session
                {
                    session.send(nightdb_core::mongo_debug::DebugCommand::Continue);
                }
            }
            QueryAction::DebugStepOver => {
                if let Some(q) = self.query_mut(id)
                    && let Some(ref session) = q.mongo_debug.session
                {
                    session.send(nightdb_core::mongo_debug::DebugCommand::StepOver);
                }
            }
            QueryAction::DebugStepInto => {
                if let Some(q) = self.query_mut(id)
                    && let Some(ref session) = q.mongo_debug.session
                {
                    session.send(nightdb_core::mongo_debug::DebugCommand::StepInto);
                }
            }
            QueryAction::DebugStepOut => {
                if let Some(q) = self.query_mut(id)
                    && let Some(ref session) = q.mongo_debug.session
                {
                    session.send(nightdb_core::mongo_debug::DebugCommand::StepOut);
                }
            }
            QueryAction::DebugPause => {
                if let Some(q) = self.query_mut(id)
                    && let Some(ref session) = q.mongo_debug.session
                {
                    session.send(nightdb_core::mongo_debug::DebugCommand::Pause);
                }
            }
            QueryAction::DebugStop => {
                if let Some(q) = self.query_mut(id)
                    && let Some(session) = q.mongo_debug.session.take()
                {
                    session.send(nightdb_core::mongo_debug::DebugCommand::Abort);
                    q.mongo_debug.paused = None;
                }
            }
            QueryAction::DebugToggleBreakpoint(line) => {
                if let Some(q) = self.query_mut(id) {
                    if !q.mongo_debug.breakpoints.remove(&line) {
                        q.mongo_debug.breakpoints.insert(line);
                    }
                    if let Some(ref session) = q.mongo_debug.session {
                        let lines: Vec<u32> = q.mongo_debug.breakpoints.iter().copied().collect();
                        session.send(nightdb_core::mongo_debug::DebugCommand::SetBreakpoints {
                            lines,
                        });
                    }
                }
            }
            QueryAction::DebugSelectFrame(idx) => {
                if let Some(q) = self.query_mut(id) {
                    if let Some(ref mut paused) = q.mongo_debug.paused
                        && idx < paused.frames.len()
                    {
                        paused.selected_frame = idx;
                    }
                    if let Some(ref session) = q.mongo_debug.session {
                        session.send(nightdb_core::mongo_debug::DebugCommand::SelectFrame {
                            frame_index: idx,
                        });
                    }
                }
            }
            QueryAction::DebugEval(expression) => {
                if let Some(q) = self.query_mut(id) {
                    let req_id = q.mongo_debug.alloc_req_id();
                    let call_frame_id = q.mongo_debug.paused.as_ref().and_then(|st| {
                        st.frames
                            .get(st.selected_frame)
                            .map(|f| f.call_frame_id.clone())
                    });
                    if let Some(ref session) = q.mongo_debug.session {
                        session.send(nightdb_core::mongo_debug::DebugCommand::Eval {
                            request_id: req_id,
                            call_frame_id,
                            expression,
                        });
                    }
                }
            }
            QueryAction::DebugAddWatch(expr) => {
                if let Some(q) = self.query_mut(id) {
                    if !q.mongo_debug.watches.contains(&expr) {
                        q.mongo_debug.watches.push(expr);
                        if let Some(ref session) = q.mongo_debug.session {
                            session.send(nightdb_core::mongo_debug::DebugCommand::SetWatches {
                                expressions: q.mongo_debug.watches.clone(),
                            });
                        }
                    }
                }
            }
            QueryAction::DebugRemoveWatch(idx) => {
                if let Some(q) = self.query_mut(id)
                    && idx < q.mongo_debug.watches.len()
                {
                    q.mongo_debug.watches.remove(idx);
                    if let Some(ref session) = q.mongo_debug.session {
                        session.send(nightdb_core::mongo_debug::DebugCommand::SetWatches {
                            expressions: q.mongo_debug.watches.clone(),
                        });
                    }
                }
            }
            QueryAction::DebugExpandObject(object_id) => {
                if let Some(q) = self.query_mut(id) {
                    let req_id = q.mongo_debug.alloc_req_id();
                    if let Some(ref session) = q.mongo_debug.session {
                        session.send(nightdb_core::mongo_debug::DebugCommand::GetProperties {
                            request_id: req_id,
                            object_id,
                        });
                    }
                }
            }
            QueryAction::DebugCopyAsJson(var) => {
                if let Some(object_id) = var.object_id {
                    if let Some(q) = self.query_mut(id) {
                        let req_id = q.mongo_debug.alloc_req_id();
                        if let Some(ref session) = q.mongo_debug.session {
                            session.send(
                                nightdb_core::mongo_debug::DebugCommand::SerializeJson {
                                    request_id: req_id,
                                    object_id,
                                },
                            );
                        } else {
                            self.toast(true, "Debug session is not active".to_string());
                        }
                    }
                } else {
                    let json = match var.type_name.as_str() {
                        "undefined" => "null".to_string(),
                        "string" => {
                            let inner = var
                                .value
                                .strip_prefix('"')
                                .and_then(|s| s.strip_suffix('"'))
                                .unwrap_or(&var.value);
                            serde_json::to_string(inner).unwrap_or_else(|_| var.value.clone())
                        }
                        "number" | "boolean" => {
                            if var.subtype.as_deref() == Some("null")
                                || matches!(var.value.as_str(), "NaN" | "Infinity" | "-Infinity")
                            {
                                "null".to_string()
                            } else {
                                var.value.clone()
                            }
                        }
                        _ => {
                            if var.subtype.as_deref() == Some("null") {
                                "null".to_string()
                            } else {
                                serde_json::to_string(&var.value)
                                    .unwrap_or_else(|_| var.value.clone())
                            }
                        }
                    };
                    self.ctx.copy_text(json);
                    self.toast(false, "Copied as JSON".to_string());
                }
            }
        }
    }

    /// Follow a foreign key: the referenced table filtered to one row.
    fn open_reference(
        &mut self,
        master: u64,
        schema: Option<String>,
        table: &str,
        column: String,
        value: CellValue,
    ) {
        let Some(key) = self.table_mut(master).map(|t| t.target.key.clone()) else {
            return;
        };
        let info = self.sessions.get(&key).and_then(|s| {
            s.schema
                .tables
                .iter()
                .find(|t| t.name == table && (schema.is_none() || t.schema == schema))
                .cloned()
        });
        let Some(info) = info else {
            self.toast(true, format!("Table {table} was not found"));
            return;
        };
        let Some(id) = self.open_table(&key, info) else {
            return;
        };
        if let Some(t) = self.table_mut(id) {
            t.filters.clear();
            t.search.clear();
            t.filters.insert(column, equals_filter(&value));
            t.view = TableView::Data;
        }
        self.reload(id, false);
    }

    pub(crate) fn open_detail(&mut self, master: u64, link: DetailLink) {
        let Some(t) = self.table_mut(master) else {
            return;
        };
        if t.detail.as_ref().is_some_and(|d| d.has_any_changes()) {
            t.error = Some("Save or revert the detail changes first".into());
            return;
        }
        let target = t.target.clone();
        let info = self.sessions.get(&target.key).and_then(|s| {
            s.schema
                .tables
                .iter()
                .find(|x| x.name == link.table && x.schema == link.table_schema)
                .or_else(|| s.schema.tables.iter().find(|x| x.name == link.table))
                .cloned()
        });
        let Some(info) = info else {
            return;
        };
        self.next_tab_id += 1;
        let detail = TableTab::new(self.next_tab_id, target, info);
        if let Some(t) = self.table_mut(master) {
            if t.grid.selected_cell().is_none() {
                t.grid.select(0, 0);
            }
            t.view = TableView::Data;
            t.detail_link = Some(link);
            t.detail = Some(Box::new(detail));
        }
        self.sync_detail(master);
    }

    /// Filter the detail pane by the selected master rows.
    pub(crate) fn sync_detail(&mut self, master: u64) {
        let Some(t) = self.table_mut(master) else {
            return;
        };
        let Some(link) = t.detail_link.clone() else {
            return;
        };
        let (first, last) = t.grid.selection().map_or((0, 0), |s| s.0);
        let mut values = Vec::new();
        let mut seen = HashSet::new();
        let mut capped = false;
        if let Some(col) = t.columns.iter().position(|c| c.name == link.master_col) {
            for row in first..(last + 1).min(t.row_count()) {
                let value = t.value(row, col);
                // NULL never references anything, so it only counts when nothing else does.
                if value.is_null() {
                    continue;
                }
                let filter = equals_filter(value);
                if seen.contains(&filter) {
                    continue;
                }
                if values.len() == MAX_DETAIL_KEYS {
                    capped = true;
                    break;
                }
                seen.insert(filter.clone());
                values.push(filter);
            }
        }
        t.detail_capped = capped;
        let Some(detail) = t.detail.as_deref_mut() else {
            return;
        };
        // Staged detail changes stay put rather than being replaced.
        if detail.has_changes() {
            return;
        }
        let filter = if values.is_empty() {
            equals_filter(&CellValue::Null)
        } else {
            values.join(",")
        };
        if detail.filters.get(&link.detail_col) == Some(&filter) && detail.generation > 0 {
            return;
        }
        detail.filters.insert(link.detail_col, filter);
        let id = detail.id;
        self.reload(id, false);
    }

    pub(crate) fn group_names(&self) -> Vec<String> {
        let mut groups: Vec<String> = self
            .connections
            .iter()
            .map(|c| c.group.trim())
            .filter(|g| !g.is_empty())
            .map(ToString::to_string)
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect();
        groups.sort_by_key(|g| g.to_ascii_lowercase());
        groups
    }

    pub(crate) fn save_connections(&mut self) {
        self.sync_mcp_connections();
        if let Err(e) = config::save_connections(&self.connections) {
            self.toast(true, e);
        }
        let list = self.connections.clone();
        self.rt.spawn_blocking(move || {
            for c in &list {
                crate::catalog::save_connection_meta(c);
            }
        });
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        self.connection_dialog(ctx);
        match crate::conn_transfer_dialog::show_export_modal(
            ctx,
            &mut self.export_modal,
            &self.connections,
        ) {
            crate::conn_transfer_dialog::ExportModalAction::None => {}
            crate::conn_transfer_dialog::ExportModalAction::CopyUris(text) => {
                ctx.copy_text(text);
                self.toast(false, "Copied connection URIs to clipboard".into());
            }
            crate::conn_transfer_dialog::ExportModalAction::Export {
                selected_ids,
                destination,
                format,
                options,
            } => {
                let selected: Vec<ConnectionConfig> = self
                    .connections
                    .iter()
                    .filter(|c| selected_ids.contains(&c.id))
                    .cloned()
                    .collect();
                let app_cfg = if options.include_app_config {
                    serde_json::to_value(&self.settings).ok()
                } else {
                    None
                };
                let hist = if options.include_history {
                    serde_json::to_value(&self.history.entries).ok()
                } else {
                    None
                };
                match nightdb_core::conn_transfer::export_connections_bytes(
                    &selected, format, &options, app_cfg, hist,
                ) {
                    Ok(bytes) => {
                        if let Err(e) = std::fs::write(&destination, bytes) {
                            self.export_modal.error = Some(format!("Write failed: {e}"));
                        } else {
                            let count = selected.len();
                            self.export_modal.open = false;
                            self.export_modal.passphrase.clear();
                            self.toast(
                                false,
                                format!("Exported {count} connections to {}", destination.display()),
                            );
                        }
                    }
                    Err(e) => {
                        self.export_modal.error = Some(e.to_string());
                    }
                }
            }
        }
        match crate::conn_transfer_dialog::show_import_modal(
            ctx,
            &mut self.import_modal,
            &self.connections,
        ) {
            crate::conn_transfer_dialog::ImportModalAction::None => {}
            crate::conn_transfer_dialog::ImportModalAction::Import {
                connections,
                strategy,
            } => {
                let stats = nightdb_core::conn_transfer::merge_connections(
                    &mut self.connections,
                    connections,
                    strategy,
                );
                self.save_connections();
                self.import_modal.open = false;
                self.import_modal.passphrase.clear();
                self.import_modal.raw_bytes.clear();
                self.toast(
                    false,
                    format!(
                        "Imported: {} added, {} overwritten, {} renamed, {} skipped",
                        stats.added, stats.overwritten, stats.renamed, stats.skipped
                    ),
                );
            }
        }
        if let Some(action) = crate::mongo_query_builder::show(ctx, &mut self.mongo_vqb) {
            match action {
                crate::mongo_query_builder::VqbAction::RunScript(script) => {
                    if let Some(active) = self.active_tab
                        && let Some(q) = self.query_mut(active)
                    {
                        replace_statement_at_cursor(&mut q.sql, q.selection, &script);
                        self.run_query(active, script);
                    } else if let Some(key) = self.current_key() {
                        self.open_query(&key, None, script.clone());
                        if let Some(active) = self.active_tab {
                            self.run_query(active, script);
                        }
                    }
                }
                crate::mongo_query_builder::VqbAction::RunInNewTab(script) => {
                    if let Some(key) = self.current_key() {
                        self.open_query(&key, None, script.clone());
                        if let Some(active) = self.active_tab {
                            self.run_query(active, script);
                        }
                    }
                }
                crate::mongo_query_builder::VqbAction::ApplyToEditor(script) => {
                    if let Some(active) = self.active_tab
                        && let Some(q) = self.query_mut(active)
                    {
                        replace_statement_at_cursor(&mut q.sql, q.selection, &script);
                    } else if let Some(key) = self.current_key() {
                        self.open_query(&key, None, script);
                    }
                }
                crate::mongo_query_builder::VqbAction::ReloadFromEditor => {
                    if let Some(active) = self.active_tab
                        && let Some(q) = self.query_mut(active)
                    {
                        let cursor_byte = q
                            .selection
                            .map(|(_, e)| {
                                q.sql.char_indices().nth(e).map(|(b, _)| b).unwrap_or(q.sql.len())
                            })
                            .unwrap_or(0);
                        let (_, _, stmt) = nightdb_core::mongo::extract_mongo_statement_at_cursor(
                            &q.sql,
                            cursor_byte,
                        );
                        if let Some(st) =
                            nightdb_core::mongo::MongoVqbState::from_mongo_script(stmt)
                                .or_else(|| nightdb_core::mongo::MongoVqbState::from_mongo_script(&q.sql))
                        {
                            self.mongo_vqb.collection = st.collection.clone();
                            self.mongo_vqb.state = st;
                            self.toast(false, "Reloaded query from editor".to_string());
                        } else {
                            self.toast(
                                true,
                                "Could not parse a find() or where() query from the active editor"
                                    .to_string(),
                            );
                        }
                    }
                }
            }
        }
        if let Some(crate::db_dump_dialog::DbExportAction::StartExport {
            conn_id,
            databases,
            options,
            destination,
        }) = crate::db_dump_dialog::show_export(ctx, &mut self.db_export_dlg)
        {
            self.start_mysql_export(conn_id, databases, options, destination);
        }
        if let Some(crate::db_dump_dialog::DbImportAction::StartImport {
            conn_id,
            source_path,
            target_database,
        }) = crate::db_dump_dialog::show_import(ctx, &mut self.db_import_dlg)
        {
            self.start_mysql_import(conn_id, source_path, target_database);
        }
        crate::db_dump_dialog::show_progress(ctx, &self.db_dump_progress);
        let src_conn = self
            .config(&self.mongo_copy_dlg.src_conn_id)
            .filter(|_| self.mongo_copy_dlg.open)
            .cloned();
        let dst_conn = self
            .config(&self.mongo_copy_dlg.dst_conn_id)
            .filter(|_| self.mongo_copy_dlg.open)
            .cloned();
        if let Some(action) = crate::mongo_copy_dialog::show(
            ctx,
            &mut self.mongo_copy_dlg,
            src_conn.as_ref(),
            dst_conn.as_ref(),
        ) {
            match action {
                crate::mongo_copy_dialog::MongoCopyAction::Execute(dlg) => {
                    self.copy_mongo_collections(&dlg);
                }
                crate::mongo_copy_dialog::MongoCopyAction::Preview(script) => {
                    let key = SessionKey {
                        conn_id: self.mongo_copy_dlg.dst_conn_id.clone(),
                        database: self.mongo_copy_dlg.dst_db.clone(),
                    };
                    self.open_query(&key, Some("Copy Collections Preview".into()), script);
                }
            }
        }
        crate::mongo_copy_dialog::show_progress(ctx, &mut self.mongo_copy_progress);
        if let Some(action) = crate::mongo_doc_dialog::show(ctx, &mut self.mongo_doc_dlg) {
            match action {
                crate::mongo_doc_dialog::MongoDocAction::CopyJson(text) => {
                    self.ctx.copy_text(text);
                    self.toast(false, "Copied to clipboard".to_string());
                }
                crate::mongo_doc_dialog::MongoDocAction::UpdateDoc {
                    key,
                    collection,
                    id_value,
                    new_doc,
                } => {
                    self.update_mongo_document(key, collection, id_value, new_doc);
                }
            }
        }
        if let Some(dialog) = &mut self.v8_runtime_dlg
            && let Some(action) = dialogs::v8_runtime_dialog(ctx, dialog)
        {
            match action {
                dialogs::V8RuntimeAction::Download => self.start_v8_runtime_download(),
                dialogs::V8RuntimeAction::Cancel => {
                    if let Some(dlg) = self.v8_runtime_dlg.take() {
                        dlg.cancel_flag
                            .store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                }
            }
        }
        if let Some(dialog) = &mut self.password_prompt
            && let Some(confirmed) = dialogs::password_prompt_dialog(ctx, dialog)
        {
            let dialog = self.password_prompt.take().unwrap();
            if confirmed {
                if dialog.need_db_password {
                    self.runtime_passwords
                        .insert(dialog.key.conn_id.clone(), dialog.db_password.clone());
                }
                if dialog.need_ssh_password {
                    self.runtime_ssh_passwords
                        .insert(dialog.key.conn_id.clone(), dialog.ssh_password.clone());
                }
                if dialog.save_password {
                    if let Some(c) = self
                        .connections
                        .iter_mut()
                        .find(|c| c.id == dialog.key.conn_id)
                    {
                        if dialog.need_db_password {
                            c.password = dialog.db_password;
                            c.prompt_password = false;
                        }
                        if dialog.need_ssh_password {
                            c.ssh.password = dialog.ssh_password;
                        }
                    }
                    self.save_connections();
                }
                self.connect(dialog.key);
            } else {
                self.pending_opens.retain(|(k, _)| k != &dialog.key);
            }
        }
        if let Some(dialog) = &mut self.mongo_prompt
            && let Some(confirmed) = dialogs::mongo_prompt_dialog(ctx, dialog)
        {
            let dialog = self.mongo_prompt.take().unwrap();
            if confirmed {
                let primary = dialog.primary_value.trim().to_string();
                let secondary = dialog.secondary_value.trim().to_string();
                match dialog.target {
                    crate::dialogs::MongoPromptTarget::CreateDatabase { conn_id } => {
                        let key = SessionKey {
                            conn_id,
                            database: primary,
                        };
                        self.create_mongo_collection(key, secondary);
                    }
                    crate::dialogs::MongoPromptTarget::CreateCollection { key } => {
                        self.create_mongo_collection(key, primary);
                    }
                    crate::dialogs::MongoPromptTarget::RenameCollection { key, old_name } => {
                        self.rename_mongo_collection(key, old_name, primary);
                    }
                    crate::dialogs::MongoPromptTarget::BackupCollection { key, name } => {
                        self.backup_mongo_collection(key, name, primary);
                    }
                    crate::dialogs::MongoPromptTarget::RenameDatabase { key } => {
                        self.rename_mongo_database(key, primary);
                    }
                }
            }
        }
        self.render_db_admin_modals(ctx);
        if let Some(dialog) = &mut self.group_dialog
            && let Some(confirmed) = dialogs::group_dialog(ctx, dialog)
        {
            let dialog = self.group_dialog.take().unwrap();
            if confirmed {
                let new_name = dialog.name.trim().to_string();
                if !new_name.is_empty() {
                    let meta = crate::settings::ConnectionGroupMeta {
                        color: dialog.color,
                        pinned: dialog.pinned,
                        notes: dialog.notes.trim().to_string(),
                    };
                    match dialog.target {
                        GroupDialogTarget::NewGroup => {
                            self.settings
                                .connection_view
                                .group_meta
                                .insert(new_name.clone(), meta);
                            self.settings.save();
                            let mut form = ConnectionForm::new_connection()
                                .with_groups(self.group_names());
                            form.config.group = new_name;
                            form.config.color = dialog.color;
                            self.form = Some(form);
                        }
                        GroupDialogTarget::AssignConnection(id) => {
                            self.settings
                                .connection_view
                                .group_meta
                                .insert(new_name.clone(), meta);
                            self.settings.save();
                            if let Some(c) = self.connections.iter_mut().find(|c| c.id == id) {
                                c.group = new_name;
                                self.save_connections();
                            }
                        }
                        GroupDialogTarget::RenameGroup(old) => {
                            for c in &mut self.connections {
                                if c.group.trim() == old {
                                    c.group = new_name.clone();
                                }
                            }
                            self.settings.connection_view.group_meta.remove(&old);
                            self.settings
                                .connection_view
                                .group_meta
                                .insert(new_name.clone(), meta);
                            if self.settings.connection_view.collapsed_groups.remove(&old) {
                                self.settings
                                    .connection_view
                                    .collapsed_groups
                                    .insert(new_name.clone());
                            }
                            for g in &mut self.settings.connection_view.group_order {
                                if g == &old {
                                    *g = new_name.clone();
                                }
                            }
                            self.settings.save();
                            self.save_connections();
                        }
                    }
                }
            }
        }
        if let Some(review) = &mut self.review {
            match dialogs::review(ctx, review) {
                Some(true) => self.commit_review(),
                Some(false) => self.review = None,
                None => {}
            }
        }
        if let Some(picker) = &mut self.new_query_picker {
            if let Some(choice) = dialogs::new_query_picker_dialog(ctx, picker) {
                self.new_query_picker = None;
                if let Some(key) = choice {
                    self.open_query(&key, None, String::new());
                }
            }
        }
        self.confirm_dialog(ctx);
        if let Some(state) = &mut self.quick_open {
            match quick_open::show(
                ctx,
                state,
                &self.connections,
                &self.sessions,
                &self.catalog,
            ) {
                Some(Pick::Close) => self.quick_open = None,
                Some(Pick::Open(action)) => {
                    self.quick_open = None;
                    self.sidebar_action(action);
                }
                None => {}
            }
        }
        let has_active_table = self.active_table().is_some();
        if let Some(state) = &mut self.command_palette {
            match command_palette::show(ctx, state, has_active_table) {
                Some(PaletteResult::Close) => self.command_palette = None,
                Some(PaletteResult::Run(action)) => {
                    self.command_palette = None;
                    self.execute_command(ctx, action);
                }
                None => {}
            }
        }
        if let Some(state) = &mut self.theme_picker {
            match theme_picker::show(ctx, state, &self.theme_browser.installed) {
                Some(ThemePickerAction::Preview(idx)) => {
                    if let Some(item) = self.theme_browser.installed.get(idx) {
                        let (kind, palette, syntect_theme) =
                            (item.kind, item.palette, item.syntect_theme.clone());
                        self.apply_live_preview_parts(ctx, kind, palette, syntect_theme);
                    }
                }
                Some(ThemePickerAction::Confirm(idx)) => {
                    let chosen = self
                        .theme_browser
                        .installed
                        .get(idx)
                        .map(|i| (i.id.clone(), i.kind));
                    self.theme_picker = None;
                    if let Some((id, kind)) = chosen {
                        self.apply_theme_now(ctx, id, kind);
                    }
                }
                Some(ThemePickerAction::Cancel) => {
                    self.theme_picker = None;
                    self.theme_browser.live_preview_dirty = false;
                    self.apply_theme(ctx);
                }
                Some(ThemePickerAction::OpenMarketplace) => {
                    self.theme_picker = None;
                    self.theme_browser.live_preview_dirty = false;
                    self.apply_theme(ctx);
                    self.theme_browser.open = true;
                }
                None => {}
            }
        }
        self.settings_window(ctx);
        if render_connection_organizer_modal(
            ctx,
            &mut self.settings_modal.open_organizer,
            &mut self.settings.connection_view,
            &self.connections,
        ) {
            self.settings.save();
        }
    }

    fn connection_dialog(&mut self, ctx: &egui::Context) {
        let Some(form) = &mut self.form else {
            return;
        };
        let (config, connect) = match dialogs::connection_form(ctx, form) {
            FormResult::Open => return,
            FormResult::Cancel => {
                self.form = None;
                return;
            }
            FormResult::Test(config) => {
                form.testing = true;
                form.test_result = None;
                self.test_connection(config);
                return;
            }
            FormResult::CreateFile(config) => {
                if let Err(e) = nightdb_drivers::sqlite::create_database(&config.file_path) {
                    form.test_result = Some(Err(e.to_string()));
                    return;
                }
                (config, true)
            }
            FormResult::ImportConnections => {
                self.form = None;
                self.import_modal.open_empty();
                return;
            }
            FormResult::Save { config, connect } => (config, connect),
        };
        self.form = None;
        let id = config.id.clone();
        match self.connections.iter_mut().find(|c| c.id == id) {
            Some(existing) => {
                if *existing != config {
                    *existing = config;
                    // Open sessions still point at the old settings.
                    self.disconnect(&id);
                }
            }
            None => self.connections.push(config),
        }
        self.save_connections();
        if connect {
            self.show_sidebar = true;
            self.connect(SessionKey {
                conn_id: id,
                database: String::new(),
            });
        }
    }

    fn confirm_dialog(&mut self, ctx: &egui::Context) {
        let Some(confirm) = &self.confirm else {
            return;
        };
        let plural = |n: usize| if n == 1 { "" } else { "s" };
        let (title, text, action) = match confirm {
            Confirm::Reload { count, .. } => (
                "Discard unsaved changes?",
                format!(
                    "Reloading throws away {count} unsaved row change{}.",
                    plural(*count)
                ),
                "Discard and reload",
            ),
            Confirm::CloseTab { count, .. } => (
                "Close tab with unsaved changes?",
                format!("{count} row change{} will be lost.", plural(*count)),
                "Discard and close",
            ),
            Confirm::DeleteConnection { name, .. } => (
                "Delete connection?",
                format!("“{name}” is removed from NightDB. The database itself is not touched."),
                "Delete",
            ),
            Confirm::DropMongoCollections { key, names } => (
                if names.len() > 1 {
                    "Drop collections?"
                } else {
                    "Drop collection?"
                },
                format!(
                    "Permanently drop {} in database “{}”? This cannot be undone.",
                    if names.len() == 1 {
                        format!("“{}”", names[0])
                    } else {
                        format!("{} collections", names.len())
                    },
                    key.database
                ),
                "Drop",
            ),
            Confirm::ClearMongoCollections { key, names } => (
                if names.len() > 1 {
                    "Clear collections?"
                } else {
                    "Clear collection?"
                },
                format!(
                    "Delete all documents in {} (database “{}”)? Indexes will be kept.",
                    if names.len() == 1 {
                        format!("“{}”", names[0])
                    } else {
                        format!("{} collections", names.len())
                    },
                    key.database
                ),
                "Clear",
            ),
            Confirm::DropMongoDatabase { keys } => {
                if keys.len() == 1 {
                    (
                        "Drop database?",
                        format!(
                            "Permanently drop database “{}” and all its collections? This cannot be undone.",
                            keys[0].database
                        ),
                        "Drop Database",
                    )
                } else {
                    (
                        "Drop databases?",
                        format!(
                            "Permanently drop {} databases and all their collections? This cannot be undone.",
                            keys.len()
                        ),
                        "Drop Databases",
                    )
                }
            }
            Confirm::Quit => (
                "Quit with unsaved changes?",
                "Some tables have row changes that were not committed.".to_string(),
                "Discard and quit",
            ),
        };
        let Some(yes) = dialogs::confirm(ctx, title, &text, action) else {
            return;
        };
        match self.confirm.take() {
            Some(Confirm::Reload { tab, .. }) => {
                if yes {
                    self.reload(tab, true);
                } else if let Some(t) = self.table_mut(tab) {
                    // Put the controls back to what the rows on screen reflect.
                    t.filters = t.applied_filters.clone();
                    t.search = t.applied_search.clone();
                    t.sorts = t.applied_sorts.clone();
                }
            }
            Some(Confirm::CloseTab { tab, .. }) if yes => {
                if let Some(t) = self.table_mut(tab) {
                    t.discard_all_changes();
                }
                self.tab_manager
                    .close_tab(&mut self.tabs, &mut self.active_tab, tab);
            }
            Some(Confirm::DeleteConnection { id, .. }) if yes => {
                self.disconnect(&id);
                self.connections.retain(|c| c.id != id);
                self.catalog.remove_connection(&id);
                self.rt.spawn_blocking(move || crate::catalog::delete_connection(&id));
                self.save_connections();
            }
            Some(Confirm::DropMongoCollections { key, names }) if yes => {
                self.drop_mongo_collections(key, names);
            }
            Some(Confirm::ClearMongoCollections { key, names }) if yes => {
                self.clear_mongo_collections(key, names);
            }
            Some(Confirm::DropMongoDatabase { keys }) if yes => {
                self.drop_mongo_databases(keys);
            }
            Some(Confirm::Quit) if yes => {
                self.save_workspace();
                self.quitting = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            _ => {}
        }
    }

    fn toasts(&mut self, ctx: &egui::Context) {
        self.toasts.retain(|t| t.0.elapsed() < TOAST_TIME);
        if self.toasts.is_empty() {
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(250));
        let p = Palette::for_ctx(ctx);
        egui::Area::new(egui::Id::unique("toasts"))
            .order(egui::Order::Tooltip)
            .anchor(Align2::RIGHT_BOTTOM, vec2(-16.0, -36.0))
            .interactable(false)
            .show(ctx, |ui| {
                for (_, error, text) in &self.toasts {
                    Frame::new()
                        .fill(p.raised)
                        .stroke(Stroke::new(1.0, if *error { p.deleted } else { p.border }))
                        .corner_radius(Radius::MD)
                        .inner_margin(Margin::symmetric(14, 9))
                        .show(ui, |ui| {
                            ui.set_max_width(420.0);
                            let color = if *error { p.deleted } else { p.text };
                            ui.add(egui::Label::new(RichText::new(text).color(color)).wrap());
                        });
                }
            });
    }

    fn handle_explorer_file_drop(
        &mut self,
        ctx: &egui::Context,
        explorer_rect: egui::Rect,
        p: Palette,
    ) {
        if self.modal_open() {
            return;
        }
        let hovered_import = ctx.input(|i| {
            i.raw.hovered_files.iter().any(|f| {
                f.path.as_ref().is_some_and(|p| is_import_archive_file(p))
            })
        });
        let dropped_import = ctx.input(|i| {
            i.raw.dropped_files.iter().any(|f| is_import_archive_file(f.path()))
        });
        let over_explorer = ctx
            .input(|i| i.pointer.hover_pos())
            .is_none_or(|pos| explorer_rect.contains(pos));
        if !over_explorer && !hovered_import && !dropped_import {
            return;
        }

        if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::unique("explorer-drop-overlay"),
            ));
            let box_rect = if hovered_import {
                ctx.content_rect().shrink(8.0)
            } else {
                explorer_rect.shrink(4.0)
            };
            painter.rect_filled(box_rect, Radius::MD, p.accent.gamma_multiply(0.14));
            painter.rect_stroke(
                box_rect,
                Radius::MD,
                Stroke::new(2.0, p.accent),
                StrokeKind::Inside,
            );
            let hint = if hovered_import {
                "Drop dbgateconfig.zip / connections JSON to import"
            } else {
                "Drop SQLite file to add DB"
            };
            let label = painter.layout_no_wrap(
                hint.to_string(),
                egui::FontId::proportional(TextSize::MD),
                p.text,
            );
            let pill_rect =
                egui::Rect::from_center_size(box_rect.center(), label.size() + vec2(20.0, 12.0));
            painter.rect_filled(pill_rect, Radius::MD, p.panel_bg.gamma_multiply(0.95));
            painter.rect_stroke(
                pill_rect,
                Radius::MD,
                Stroke::new(1.0, p.accent),
                StrokeKind::Inside,
            );
            painter.galley(pill_rect.center() - label.size() * 0.5, label, p.text);
        }

        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        for file in dropped {
            let path = file.path();
            if is_import_archive_file(path) {
                match std::fs::read(path) {
                    Ok(bytes) => self
                        .import_modal
                        .open_from_bytes(Some(path.to_path_buf()), bytes),
                    Err(e) => self.toast(true, format!("Could not read {}: {e}", path.display())),
                }
            } else {
                self.add_sqlite_from_path(path);
            }
        }
    }

    fn add_sqlite_from_path(&mut self, path: &Path) {
        if !is_sqlite_file(path) {
            let label = path.file_name().map_or_else(
                || path.display().to_string(),
                |s| s.to_string_lossy().into_owned(),
            );
            self.toast(true, format!("Not a SQLite database: {label}"));
            return;
        }

        if let Some(existing) = self
            .connections
            .iter()
            .find(|c| c.kind == DbKind::Sqlite && paths_match(Path::new(&c.file_path), path))
        {
            let id = existing.id.clone();
            let name = existing.name.clone();
            self.connect(SessionKey {
                conn_id: id,
                database: String::new(),
            });
            self.toast(false, format!("Connected to {name}"));
            return;
        }

        let name = path
            .file_stem()
            .map_or_else(|| "SQLite".to_string(), |s| s.to_string_lossy().into_owned());
        let config = ConnectionConfig::new_sqlite(name.clone(), path.to_string_lossy().into_owned());
        let id = config.id.clone();
        self.connections.push(config);
        self.save_connections();
        self.connect(SessionKey {
            conn_id: id,
            database: String::new(),
        });
        self.toast(false, format!("Added SQLite database: {name}"));
    }
}

const SQLITE_HEADER: &[u8; 16] = b"SQLite format 3\0";
const SQLITE_EXTENSIONS: &[&str] = &["sqlite", "sqlite3", "db", "db3", "s3db", "sl3"];

fn is_import_archive_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip") || ext.eq_ignore_ascii_case("json"))
}

fn is_sqlite_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    if meta.len() == 0 {
        return path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| SQLITE_EXTENSIONS.iter().any(|x| ext.eq_ignore_ascii_case(x)));
    }
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut header = [0u8; 16];
    file.read_exact(&mut header).is_ok() && &header == SQLITE_HEADER
}

fn paths_match(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => a == b,
    }
}

/// Filter expression matching exactly `value`.
fn equals_filter(value: &CellValue) -> String {
    if value.is_null() {
        return "NULL".into();
    }
    let text = value.as_display_string();
    let plain = !text.is_empty() && !text.contains([' ', ',', '"', '\'', '\\']);
    let filter = if plain {
        format!("={text}")
    } else {
        format!("=\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
    };
    debug_assert!(parse_filter(&filter).is_ok());
    filter
}

/// File-dialog filter label and extension for a query tab's database dialect.
fn query_file_spec(kind: DbKind) -> (&'static str, &'static str) {
    match kind {
        DbKind::Mongo => ("JavaScript", "js"),
        _ => ("SQL", "sql"),
    }
}

/// Default file name for saving a query tab, avoiding duplicate extensions.
fn default_query_file_name(title: &str, ext: &str) -> String {
    let suffix = format!(".{ext}");
    if title.len() > suffix.len()
        && title[title.len() - suffix.len()..].eq_ignore_ascii_case(&suffix)
    {
        title.to_string()
    } else {
        format!("{title}.{ext}")
    }
}

fn build_vqb_fields(
    columns: &[nightdb_core::model::ColumnInfo],
    rows: &[Vec<nightdb_core::model::CellValue>],
    mongo: Option<&nightdb_core::mongo::MongoResult>,
) -> Vec<crate::mongo_query_builder::MongoVqbField> {
    use std::collections::{BTreeMap, BTreeSet};
    use nightdb_core::model::CellValue;
    use nightdb_core::mongo::{MongoValue, MongoVqbType, parse_mongo_doc_literal};

    struct FieldAcc {
        ty: MongoVqbType,
        samples: BTreeSet<String>,
    }

    fn push_sample(acc: &mut FieldAcc, s: String) {
        if acc.samples.len() < 40 && !s.is_empty() && s.len() <= 120 {
            acc.samples.insert(s);
        }
    }

    fn merge_type(existing: MongoVqbType, incoming: MongoVqbType) -> MongoVqbType {
        match existing {
            MongoVqbType::Any | MongoVqbType::Null | MongoVqbType::Json
                if !matches!(incoming, MongoVqbType::Any | MongoVqbType::Null) =>
            {
                incoming
            }
            _ => existing,
        }
    }

    fn record_mongo_value(
        val: &MongoValue,
        prefix: &str,
        depth: usize,
        fields: &mut BTreeMap<String, FieldAcc>,
    ) {
        match val {
            MongoValue::Document(entries) => {
                if !prefix.is_empty() {
                    fields.entry(prefix.to_string()).or_insert_with(|| FieldAcc {
                        ty: MongoVqbType::Json,
                        samples: BTreeSet::new(),
                    });
                }
                if depth >= 6 {
                    return;
                }
                for (k, v) in entries {
                    let path = if prefix.is_empty() {
                        k.clone()
                    } else {
                        format!("{prefix}.{k}")
                    };
                    record_mongo_value(v, &path, depth + 1, fields);
                }
            }
            MongoValue::Array(items) => {
                if !prefix.is_empty() {
                    fields.entry(prefix.to_string()).or_insert_with(|| FieldAcc {
                        ty: MongoVqbType::Json,
                        samples: BTreeSet::new(),
                    });
                }
                if depth >= 6 {
                    return;
                }
                for item in items.iter().take(10) {
                    record_mongo_value(item, prefix, depth + 1, fields);
                }
            }
            _ => {
                if prefix.is_empty() {
                    return;
                }
                let ty = MongoVqbType::from_type_hint(val.type_name());
                let acc = fields.entry(prefix.to_string()).or_insert_with(|| FieldAcc {
                    ty,
                    samples: BTreeSet::new(),
                });
                acc.ty = merge_type(acc.ty, ty);
                let sample = match val {
                    MongoValue::Boolean(b) => Some(b.to_string()),
                    MongoValue::Int32(i) => Some(i.to_string()),
                    MongoValue::Int64(i) => Some(i.to_string()),
                    MongoValue::Double(f) => Some(f.to_string()),
                    MongoValue::Decimal128(s) => Some(s.clone()),
                    MongoValue::String(s) => Some(s.trim().to_string()),
                    MongoValue::ObjectId(id) => Some(id.clone()),
                    MongoValue::DateTime(dt) => Some(dt.clone()),
                    _ => None,
                };
                if let Some(s) = sample {
                    push_sample(acc, s);
                }
            }
        }
    }

    let mut map: BTreeMap<String, FieldAcc> = BTreeMap::new();

    if let Some(m) = mongo
        && !m.docs.is_empty()
    {
        for doc in m.docs.iter().take(200) {
            record_mongo_value(doc, "", 0, &mut map);
        }
        // Ensure any schema/result columns not present in sampled docs are still included.
        for col in columns {
            let ty = MongoVqbType::from_type_hint(&col.data_type);
            map.entry(col.name.clone()).or_insert_with(|| FieldAcc {
                ty,
                samples: BTreeSet::new(),
            });
        }
        return map
            .into_iter()
            .map(|(name, acc)| crate::mongo_query_builder::MongoVqbField {
                name,
                ty: acc.ty,
                sample_values: acc.samples.into_iter().collect(),
            })
            .collect();
    }

    for (col_idx, col) in columns.iter().enumerate() {
        let base_ty = MongoVqbType::from_type_hint(&col.data_type);
        let entry = map.entry(col.name.clone()).or_insert_with(|| FieldAcc {
            ty: base_ty,
            samples: BTreeSet::new(),
        });
        entry.ty = merge_type(entry.ty, base_ty);

        for row in rows.iter().take(200) {
            let Some(cell) = row.get(col_idx) else {
                continue;
            };
            match cell {
                CellValue::Null | CellValue::Bytes(_) => {}
                CellValue::Bool(b) => {
                    if let Some(acc) = map.get_mut(&col.name) {
                        push_sample(acc, b.to_string());
                    }
                }
                CellValue::Int(i) => {
                    if let Some(acc) = map.get_mut(&col.name) {
                        push_sample(acc, i.to_string());
                    }
                }
                CellValue::Float(f) => {
                    if let Some(acc) = map.get_mut(&col.name) {
                        push_sample(acc, f.to_string());
                    }
                }
                CellValue::Text(t) => {
                    let trimmed = t.trim();
                    if trimmed.starts_with('{') {
                        if let Ok(doc) = parse_mongo_doc_literal(trimmed) {
                            record_mongo_value(&doc, &col.name, 1, &mut map);
                        }
                    } else if trimmed.starts_with('[') {
                        let wrapped = format!("{{ \"_\": {trimmed} }}");
                        if let Ok(MongoValue::Document(mut pairs)) =
                            parse_mongo_doc_literal(&wrapped)
                            && let Some((_, arr)) = pairs.pop()
                        {
                            record_mongo_value(&arr, &col.name, 1, &mut map);
                        }
                    } else if let Some(acc) = map.get_mut(&col.name) {
                        push_sample(acc, trimmed.to_string());
                    }
                }
            }
        }
    }

    map.into_iter()
        .map(|(name, acc)| crate::mongo_query_builder::MongoVqbField {
            name,
            ty: acc.ty,
            sample_values: acc.samples.into_iter().collect(),
        })
        .collect()
}

fn replace_statement_at_cursor(
    sql: &mut String,
    selection: Option<(usize, usize)>,
    replacement: &str,
) {
    if sql.trim().is_empty() {
        *sql = replacement.to_string();
        return;
    }
    if let Some((start_c, end_c)) = selection
        && start_c != end_c
    {
        let (a, b) = if start_c <= end_c {
            (start_c, end_c)
        } else {
            (end_c, start_c)
        };
        let sb = sql.char_indices().nth(a).map(|(i, _)| i).unwrap_or(sql.len());
        let eb = sql.char_indices().nth(b).map(|(i, _)| i).unwrap_or(sql.len());
        sql.replace_range(sb..eb, replacement);
        return;
    }
    let cursor_byte = selection
        .map(|(_, e)| sql.char_indices().nth(e).map(|(i, _)| i).unwrap_or(sql.len()))
        .unwrap_or(sql.len());
    let (s, e, stmt) = nightdb_core::mongo::extract_mongo_statement_at_cursor(sql, cursor_byte);
    if !stmt.is_empty() {
        sql.replace_range(s..e, replacement);
    } else {
        if !sql.ends_with('\n') {
            sql.push('\n');
        }
        sql.push_str(replacement);
    }
}

impl NightDbApp {
    fn open_db_settings_modal(&mut self, key: SessionKey) {
        let Some(cfg) = self.config(&key.conn_id).cloned() else {
            return;
        };
        let (tables, views, routines) = self
            .sessions
            .get(&key)
            .map(|s| {
                let t = s.schema.tables.iter().filter(|t| !t.is_view).count();
                let v = s.schema.tables.iter().filter(|t| t.is_view).count();
                let r = s.schema.routines.len();
                (t, v, r)
            })
            .unwrap_or((0, 0, 0));
        self.db_settings_dlg = Some(crate::db_admin_dialog::DbSettingsDialog::new(
            key.clone(),
            cfg.kind,
            tables,
            views,
            routines,
        ));
        self.load_db_settings(key, cfg.kind);
    }

    fn open_db_tools_modal(&mut self, key: SessionKey, tab: crate::db_admin_dialog::DbToolsTab) {
        let Some(cfg) = self.config(&key.conn_id).cloned() else {
            return;
        };
        let tables = self
            .sessions
            .get(&key)
            .map(|s| s.schema.tables.clone())
            .or_else(|| self.catalog.schemas.get(&key).map(|s| s.tables.clone()))
            .unwrap_or_default();
        self.db_tools_dlg = Some(crate::db_admin_dialog::DbToolsDialog::new(
            key.clone(),
            cfg.kind,
            tab,
            tables,
        ));
        match tab {
            crate::db_admin_dialog::DbToolsTab::Storage => self.load_db_storage(key, cfg.kind),
            crate::db_admin_dialog::DbToolsTab::Activity => self.load_db_activity(key, cfg.kind),
            crate::db_admin_dialog::DbToolsTab::Maintenance => {}
        }
    }

    fn render_db_admin_modals(&mut self, ctx: &egui::Context) {
        if let Some(dlg) = &mut self.create_db_dlg
            && let Some(confirmed) = crate::db_admin_dialog::show_create_db_dialog(ctx, dlg)
        {
            let dlg = self.create_db_dlg.take().unwrap();
            if confirmed {
                match nightdb_core::db_admin::build_create_database_sql(dlg.kind, &dlg.spec()) {
                    Ok(sql) => {
                        let key = SessionKey {
                            conn_id: dlg.conn_id,
                            database: String::new(),
                        };
                        self.execute_admin_sql(
                            key,
                            sql,
                            format!("Create database {}", dlg.name.trim()),
                            true,
                            None,
                            true,
                        );
                    }
                    Err(e) => self.toast(true, e),
                }
            }
        }

        let db_settings_ro = self
            .db_settings_dlg
            .as_ref()
            .is_some_and(|d| self.config(&d.key.conn_id).is_some_and(|c| c.read_only));
        if let Some(dlg) = &mut self.db_settings_dlg {
            if let Some(act) = crate::db_admin_dialog::show_db_settings_dialog(ctx, dlg, db_settings_ro) {
                match act {
                    crate::db_admin_dialog::DbSettingsAction::Close => {
                        self.db_settings_dlg = None;
                    }
                    crate::db_admin_dialog::DbSettingsAction::Refresh => {
                        let key = dlg.key.clone();
                        let kind = dlg.kind;
                        dlg.loading = true;
                        dlg.error = None;
                        self.load_db_settings(key, kind);
                    }
                    crate::db_admin_dialog::DbSettingsAction::Apply(stmts) => {
                        let key = dlg.key.clone();
                        let kind = dlg.kind;
                        self.apply_db_settings(key, kind, stmts);
                    }
                }
            }
        }

        if let Some(dlg) = &mut self.sql_prompt_dlg
            && let Some(res) = crate::db_admin_dialog::show_sql_prompt_dialog(ctx, dlg)
        {
            match res {
                Err(()) => {
                    self.sql_prompt_dlg = None;
                }
                Ok(stmts) => {
                    if let crate::db_admin_dialog::SqlPromptTarget::DropDatabase { keys, kind } =
                        &dlg.target
                    {
                        let keys = keys.clone();
                        let kind = *kind;
                        let force = dlg.checkbox_value;
                        dlg.in_progress = true;
                        dlg.error = None;
                        dlg.progress = Some((0, keys.len()));
                        dlg.status_message = Some(if keys.len() == 1 {
                            format!("Closing sessions and dropping '{}'...", keys[0].database)
                        } else {
                            format!("Closing sessions and dropping {} databases...", keys.len())
                        });
                        self.drop_sql_databases(keys, kind, force);
                    } else {
                        let dlg = self.sql_prompt_dlg.take().unwrap();
                        let sql = stmts.join("\n");
                        match dlg.target {
                            crate::db_admin_dialog::SqlPromptTarget::RenameDatabase {
                                key, ..
                            } => {
                                let old_db = key.database.clone();
                                self.execute_admin_sql(
                                    key,
                                    sql,
                                    format!("Rename database {old_db}"),
                                    true,
                                    Some(old_db),
                                    true,
                                );
                            }
                            crate::db_admin_dialog::SqlPromptTarget::DropDatabase { .. } => {}
                            crate::db_admin_dialog::SqlPromptTarget::RenameTable {
                                key,
                                table,
                                ..
                            } => {
                                self.execute_admin_sql(
                                    key,
                                    sql,
                                    format!("Rename {}", table.name),
                                    false,
                                    None,
                                    false,
                                );
                            }
                            crate::db_admin_dialog::SqlPromptTarget::DuplicateTable {
                                key,
                                table,
                                ..
                            } => {
                                self.execute_admin_sql(
                                    key,
                                    sql,
                                    format!("{} {}", dlg.submit_label, table.name),
                                    false,
                                    None,
                                    false,
                                );
                            }
                            crate::db_admin_dialog::SqlPromptTarget::TruncateTable {
                                key,
                                table,
                                ..
                            } => {
                                self.execute_admin_sql(
                                    key,
                                    sql,
                                    format!("Truncate {}", table.name),
                                    false,
                                    None,
                                    false,
                                );
                            }
                            crate::db_admin_dialog::SqlPromptTarget::DropTable {
                                key,
                                table,
                                ..
                            } => {
                                self.execute_admin_sql(
                                    key,
                                    sql,
                                    format!("Drop {}", table.name),
                                    false,
                                    None,
                                    false,
                                );
                            }
                            crate::db_admin_dialog::SqlPromptTarget::DropTables {
                                key,
                                tables,
                                ..
                            } => {
                                self.execute_admin_sql(
                                    key,
                                    sql,
                                    format!("Drop {} objects", tables.len()),
                                    false,
                                    None,
                                    false,
                                );
                            }
                            crate::db_admin_dialog::SqlPromptTarget::DropRoutine {
                                key,
                                routine,
                                ..
                            } => {
                                self.execute_admin_sql(
                                    key,
                                    sql,
                                    format!("Drop {}", routine.name),
                                    false,
                                    None,
                                    false,
                                );
                            }
                            crate::db_admin_dialog::SqlPromptTarget::RenameColumn {
                                key,
                                old_col,
                                ..
                            } => {
                                self.execute_admin_sql(
                                    key,
                                    sql,
                                    format!("Rename column {old_col}"),
                                    false,
                                    None,
                                    false,
                                );
                            }
                        }
                    }
                }
            }
        }

        if let Some(dlg) = &mut self.create_table_dlg
            && let Some(res) = crate::db_admin_dialog::show_create_table_dialog(ctx, dlg)
        {
            let dlg = self.create_table_dlg.take().unwrap();
            if let Ok(sql) = res {
                self.execute_admin_sql(
                    dlg.key,
                    sql,
                    format!("Create table {}", dlg.name.trim()),
                    false,
                    None,
                    false,
                );
            }
        }

        if let Some(dlg) = &mut self.add_column_dlg
            && let Some(res) = crate::db_admin_dialog::show_add_column_dialog(ctx, dlg)
        {
            let dlg = self.add_column_dlg.take().unwrap();
            if let Ok(sql) = res {
                self.execute_admin_sql(
                    dlg.key,
                    sql,
                    format!("Add column {}", dlg.col.name.trim()),
                    false,
                    None,
                    false,
                );
            }
        }

        if let Some(dlg) = &mut self.create_index_dlg
            && let Some(res) = crate::db_admin_dialog::show_create_index_dialog(ctx, dlg)
        {
            let dlg = self.create_index_dlg.take().unwrap();
            if let Ok(sql) = res {
                self.execute_admin_sql(
                    dlg.key,
                    sql,
                    format!("Create index {}", dlg.idx_name.trim()),
                    false,
                    None,
                    false,
                );
            }
        }

        if let Some(dlg) = &mut self.sample_data_dlg
            && let Some(act) = crate::db_admin_dialog::show_sample_data_dialog(ctx, dlg)
        {
            let dlg = self.sample_data_dlg.take().unwrap();
            match act {
                crate::db_admin_dialog::SampleDataAction::Cancel => {}
                crate::db_admin_dialog::SampleDataAction::Execute(sql) => {
                    self.execute_admin_sql(
                        dlg.key,
                        sql,
                        format!("Insert {} sample rows into {}", dlg.row_count, dlg.table.name),
                        false,
                        None,
                        false,
                    );
                }
                crate::db_admin_dialog::SampleDataAction::OpenInQuery(sql) => {
                    self.open_query(
                        &dlg.key,
                        Some(format!("Sample {}", dlg.table.name)),
                        sql,
                    );
                }
            }
        }

        let db_tools_ro = self
            .db_tools_dlg
            .as_ref()
            .is_some_and(|d| self.config(&d.key.conn_id).is_some_and(|c| c.read_only));
        if let Some(dlg) = &mut self.db_tools_dlg {
            if let Some(act) = crate::db_admin_dialog::show_db_tools_dialog(ctx, dlg, db_tools_ro) {
                match act {
                    crate::db_admin_dialog::DbToolsAction::Close => {
                        self.db_tools_dlg = None;
                    }
                    crate::db_admin_dialog::DbToolsAction::RefreshStorage => {
                        let key = dlg.key.clone();
                        let kind = dlg.kind;
                        dlg.storage_loading = true;
                        dlg.storage_error = None;
                        self.load_db_storage(key, kind);
                    }
                    crate::db_admin_dialog::DbToolsAction::RefreshActivity => {
                        let key = dlg.key.clone();
                        let kind = dlg.kind;
                        dlg.activity_loading = true;
                        dlg.activity_error = None;
                        self.load_db_activity(key, kind);
                    }
                    crate::db_admin_dialog::DbToolsAction::KillProcess(pid) => {
                        let key = dlg.key.clone();
                        let kind = dlg.kind;
                        self.kill_db_process(key, kind, pid);
                    }
                    crate::db_admin_dialog::DbToolsAction::RunMaintenance { action_id, sql } => {
                        let key = dlg.key.clone();
                        self.run_db_maintenance(key, action_id, sql);
                    }
                    crate::db_admin_dialog::DbToolsAction::OpenTable(schema, table) => {
                        let key = dlg.key.clone();
                        let found = dlg
                            .available_tables
                            .iter()
                            .find(|t| t.name == table && (schema.is_empty() || t.schema.as_deref() == Some(&schema)))
                            .cloned();
                        self.db_tools_dlg = None;
                        if let Some(tbl) = found {
                            self.open_table(&key, tbl);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nightdb_drop_test_{name}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn detects_valid_and_invalid_sqlite_files() {
        let dir = temp_dir("detect");

        let valid = dir.join("app.sqlite");
        std::fs::write(&valid, b"SQLite format 3\0rest-of-page").unwrap();
        assert!(is_sqlite_file(&valid));

        let valid_no_ext = dir.join("custom_name");
        std::fs::write(&valid_no_ext, b"SQLite format 3\0more").unwrap();
        assert!(is_sqlite_file(&valid_no_ext));

        let empty_sqlite = dir.join("empty.db");
        std::fs::write(&empty_sqlite, b"").unwrap();
        assert!(is_sqlite_file(&empty_sqlite));

        let fake_db = dir.join("not_sqlite.db");
        std::fs::write(&fake_db, b"just plain text content").unwrap();
        assert!(!is_sqlite_file(&fake_db));

        let empty_txt = dir.join("empty.txt");
        std::fs::write(&empty_txt, b"").unwrap();
        assert!(!is_sqlite_file(&empty_txt));

        assert!(!is_sqlite_file(&dir));
        assert!(!is_sqlite_file(&dir.join("missing.sqlite")));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn matches_equivalent_paths() {
        let dir = temp_dir("paths");
        let file = dir.join("data.sqlite");
        std::fs::write(&file, b"SQLite format 3\0").unwrap();
        let dot_path = dir.join(".").join("data.sqlite");
        assert!(paths_match(&file, &dot_path));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn query_file_spec_uses_js_for_mongo_and_sql_otherwise() {
        assert_eq!(query_file_spec(DbKind::Mongo), ("JavaScript", "js"));
        assert_eq!(query_file_spec(DbKind::Sqlite), ("SQL", "sql"));
        assert_eq!(query_file_spec(DbKind::Postgres), ("SQL", "sql"));
        assert_eq!(default_query_file_name("Query 1", "js"), "Query 1.js");
        assert_eq!(default_query_file_name("script.js", "js"), "script.js");
        assert_eq!(default_query_file_name("script.JS", "js"), "script.JS");
        assert_eq!(default_query_file_name("Query 1", "sql"), "Query 1.sql");
        assert_eq!(default_query_file_name("query.sql", "sql"), "query.sql");
    }

    #[test]
    fn build_vqb_fields_extracts_nested_dot_notation() {
        use nightdb_core::mongo::{MongoResult, MongoValue, MongoVqbType};

        let mongo = MongoResult {
            collection: Some("dustbinCollectionPlanStates".to_string()),
            docs: vec![MongoValue::Document(vec![
                ("_id".to_string(), MongoValue::ObjectId("6b0d926c8884".to_string())),
                (
                    "collectionPlace".to_string(),
                    MongoValue::Document(vec![
                        (
                            "collectionPlaceId".to_string(),
                            MongoValue::ObjectId("507f1f77bcf86cd799439011".to_string()),
                        ),
                        ("name".to_string(), MongoValue::String("Main".to_string())),
                    ]),
                ),
                (
                    "items".to_string(),
                    MongoValue::Array(vec![MongoValue::Document(vec![(
                        "price".to_string(),
                        MongoValue::Int32(42),
                    )])]),
                ),
            ])],
            ..Default::default()
        };

        let fields = build_vqb_fields(&[], &[], Some(&mongo));
        let names: Vec<&str> = fields.iter().map(|f| f.name.as_str()).collect();
        assert!(names.contains(&"_id"));
        assert!(names.contains(&"collectionPlace"));
        assert!(names.contains(&"collectionPlace.collectionPlaceId"));
        assert!(names.contains(&"collectionPlace.name"));
        assert!(names.contains(&"items"));
        assert!(names.contains(&"items.price"));

        let cp_id = fields
            .iter()
            .find(|f| f.name == "collectionPlace.collectionPlaceId")
            .unwrap();
        assert_eq!(cp_id.ty, MongoVqbType::ObjectId);
        assert_eq!(cp_id.sample_values, vec!["507f1f77bcf86cd799439011"]);

        let price = fields.iter().find(|f| f.name == "items.price").unwrap();
        assert_eq!(price.ty, MongoVqbType::Int32);
        assert_eq!(price.sample_values, vec!["42"]);
    }
}
