//! Window layout, keyboard shortcuts and dispatch of what the views ask for.
use std::collections::HashSet;
use std::time::Duration;

use egui::{Align2, Frame, Key, Margin, Modifiers, RichText, Sense, Stroke, Ui, vec2};
use rustdb_core::filter::parse_filter;
use rustdb_core::model::{CellValue, ConnectionConfig, new_connection_id};
use rustdb_core::sql::split_statements;

use crate::dialogs::{self, ConnectionForm, FormResult};
use crate::fonts::semibold;
use crate::grid::GridModel;
use crate::query_view::{self, QueryAction};
use crate::quick_open::{self, Pick, QuickOpen};
use crate::settings::render_settings_modal;
use crate::sidebar::{self, SidebarAction};
use crate::state::*;
use crate::table_view::{self, Relations, TableAction};
use crate::theme::{Palette, Radius, Space, TextSize, ThemeMode};
use crate::widgets::{self, Icon};
use crate::{Confirm, RustDbApp, config, inspector, table_panel};

const ACTIVITY_W: f32 = 44.0;
const TOAST_TIME: Duration = Duration::from_secs(4);

fn bar(p: Palette, x: i8, y: i8) -> Frame {
    Frame::new()
        .fill(p.panel_bg)
        .inner_margin(Margin::symmetric(x, y))
        .stroke(Stroke::new(1.0, p.border))
}

impl RustDbApp {
    pub fn frame(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        self.process_events();
        self.guard_quit();
        self.shortcuts(&ctx);
        let p = Palette::of(ui);

        egui::Panel::top("top-bar")
            .frame(bar(p, 10, 7))
            .show(ui, |ui| self.top_bar(ui));
        egui::Panel::bottom("status-bar")
            .frame(bar(p, 10, 3))
            .show(ui, |ui| self.status_bar(ui));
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
        } else if self.show_sidebar {
            let mut actions = Vec::new();
            egui::Panel::left("explorer")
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
                    sidebar::show(
                        ui,
                        &mut self.sidebar,
                        &self.connections,
                        &self.sessions,
                        active.as_ref(),
                        &mut actions,
                    );
                });
            for action in actions {
                self.sidebar_action(action);
            }
        }
        self.table_sidebar(ui);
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
                    inspector::show(ui, &mut self.inspector, tab);
                });
        }
        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg))
            .show(ui, |ui| self.workspace(ui));

        self.dialogs(&ctx);
        self.toasts(&ctx);
    }

    /// Closing the window must not silently drop staged changes.
    fn guard_quit(&mut self) {
        let dirty = self.tabs.iter().any(|t| t.pending_edits_count() > 0);
        if dirty && !self.quitting && self.ctx.input(|i| i.viewport().close_requested()) {
            self.ctx
                .send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm = Some(Confirm::Quit);
        }
    }

    fn new_query(&mut self) {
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

    fn shortcuts(&mut self, ctx: &egui::Context) {
        if self.modal_open() {
            return;
        }
        let pressed = |mods: Modifiers, key: Key| ctx.input_mut(|i| i.consume_key(mods, key));
        if pressed(Modifiers::COMMAND, Key::P) || pressed(Modifiers::COMMAND, Key::K) {
            self.quick_open = Some(QuickOpen::default());
        }
        if pressed(Modifiers::COMMAND, Key::Num1) {
            self.show_sidebar = !self.show_sidebar;
        }
        if pressed(Modifiers::COMMAND, Key::Num2) {
            self.show_table_panel = !self.show_table_panel;
        }
        if pressed(Modifiers::COMMAND, Key::B) {
            let show = !(self.show_sidebar && self.show_table_panel);
            self.show_sidebar = show;
            self.show_table_panel = show;
        }
        if pressed(Modifiers::COMMAND | Modifiers::SHIFT, Key::F) {
            self.show_sidebar = true;
            self.sidebar.focus_search = true;
        }
        if pressed(Modifiers::COMMAND, Key::T) {
            self.new_query();
        }
        if pressed(Modifiers::COMMAND, Key::N) {
            self.form = Some(ConnectionForm::new_connection());
        }
        if pressed(Modifiers::NONE, Key::F4) {
            self.inspector.open = !self.inspector.open;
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
            if pressed(Modifiers::NONE, Key::F5) {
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
            let (mark, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
            ui.painter().rect_filled(mark, Radius::MD, p.accent_fill);
            widgets::paint_icon(ui.painter(), mark, Icon::Database, p.accent_text);
            ui.label(RichText::new("RustDB").font(semibold(TextSize::LG)));
            ui.add_space(Space::MD);
            if widgets::icon_text_button(ui, Icon::Plus, "Connection", false, None)
                .on_hover_text("Ctrl+N")
                .clicked()
            {
                self.form = Some(ConnectionForm::new_connection());
            }
            if widgets::primary_button(ui, Some(Icon::Sql), "New query")
                .on_hover_text("Ctrl+T")
                .clicked()
            {
                self.new_query();
            }

            // Search field in the middle of the bar.
            let width = 340.0_f32.min(ui.available_width());
            if width > 140.0 {
                ui.add_space(((ui.available_width() - width) / 2.0).max(0.0));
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
            if item(ui, Icon::Database, explorer, "Explorer (Ctrl+1)") {
                if themes {
                    self.close_themes_browser(&ui.ctx().clone());
                    self.show_sidebar = true;
                } else {
                    self.show_sidebar = !self.show_sidebar;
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
                let icon = match self.settings.theme_mode {
                    ThemeMode::Light => Icon::Sun,
                    ThemeMode::System => Icon::ThemeSystem,
                    ThemeMode::Dark => Icon::Moon,
                };
                let tip = format!("Theme: {}", self.settings.theme_mode.label());
                if item(ui, icon, false, &tip) {
                    let next = self.settings.theme_mode.next();
                    self.settings.set_theme_mode(next);
                    self.apply_theme(ui.ctx());
                }
                if item(ui, Icon::Terminal, self.show_sql_log, "SQL log") {
                    self.show_sql_log = !self.show_sql_log;
                }
                if item(ui, Icon::Info, self.inspector.open, "Cell inspector (F4)") {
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

    /// Second sidebar, shown while a table tab is active.
    fn table_sidebar(&mut self, ui: &mut Ui) {
        if !self.show_table_panel || self.theme_browser.open {
            return;
        }
        let Some(id) = self.active_table() else {
            return;
        };
        let p = Palette::of(ui);
        let mut actions = Vec::new();
        egui::Panel::left("table-panel")
            .default_size(250.0)
            .size_range(200.0..=480.0)
            .resizable(true)
            .frame(bar(p, 0, 0))
            .show(ui, |ui| {
                let Some(WorkspaceTab::Table(tab)) = self.tabs.iter_mut().find(|t| t.id() == id)
                else {
                    return;
                };
                let relations = self
                    .sessions
                    .get(&tab.target.key)
                    .map_or_else(
                        || Relations { links: Vec::new() },
                        |s| Relations::of(&tab.table, &s.schema.tables),
                    );
                table_panel::show(ui, &mut self.table_panel, tab, &relations, &mut actions);
            });
        for action in actions {
            self.table_action(id, action);
        }
    }

    fn status_bar(&mut self, ui: &mut Ui) {
        let p = Palette::of(ui);
        let small = |text: String| RichText::new(text).size(TextSize::XS).color(p.text_dim);
        ui.horizontal(|ui| {
            match self.current_key() {
                Some(key) => {
                    let session = self.sessions.get(&key);
                    let (color, status) = match session.map(|s| &s.status) {
                        Some(SessionStatus::Ready) => (p.added, "connected"),
                        Some(SessionStatus::Connecting) => (p.modified, "connecting…"),
                        Some(SessionStatus::Failed(_)) => (p.deleted, "connection failed"),
                        None => (p.text_dim, "disconnected"),
                    };
                    let (dot, _) = ui.allocate_exact_size(vec2(8.0, 14.0), Sense::hover());
                    ui.painter().circle_filled(dot.center(), 3.5, color);
                    if let Some(c) = self.config(&key.conn_id) {
                        ui.label(RichText::new(&c.name).font(semibold(TextSize::XS)));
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
                ui.label(small(
                    "Ctrl+P go to · Ctrl+T query · F4 value · F5 refresh".into(),
                ));
            });
        });
    }

    fn sql_log_panel(&mut self, ui: &mut Ui) {
        let p = Palette::of(ui);
        ui.horizontal(|ui| {
            widgets::section_label(ui, "SQL LOG");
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
        if self.tabs.is_empty() {
            self.welcome(ui);
            return;
        }
        let (new_query, new_connection) =
            self.tab_manager
                .render_tab_bar(ui, &mut self.tabs, &mut self.active_tab);
        if new_query {
            self.new_query();
        }
        if new_connection {
            self.form = Some(ConnectionForm::new_connection());
        }
        if let Some(tab) = self.tab_manager.confirm_close.take() {
            let count = self
                .tabs
                .iter()
                .find(|t| t.id() == tab)
                .map_or(0, |t| t.pending_edits_count());
            self.confirm = Some(Confirm::CloseTab { tab, count });
        }
        let Some(id) = self.active_tab else {
            return;
        };
        let Some(index) = self.tabs.iter().position(|t| t.id() == id) else {
            return;
        };
        let key = self.tabs[index].target().key.clone();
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
        ui.spacing_mut().item_spacing.y = 0.0;
        match &mut self.tabs[index] {
            WorkspaceTab::Table(t) => {
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing = vec2(Space::SM, Space::XS);
                    table_view::show(ui, t, &mut table_actions);
                });
            }
            WorkspaceTab::Query(q) => {
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing = vec2(Space::SM, Space::XS);
                    query_view::show(
                        ui,
                        q,
                        &schema,
                        &mut self.history,
                        &connection,
                        &mut query_actions,
                    );
                });
            }
        }
        for action in table_actions {
            self.table_action(id, action);
        }
        for action in query_actions {
            self.query_action(id, action);
        }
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
            ui.label(RichText::new("RustDB").font(semibold(24.0)));
            ui.label(
                RichText::new("Native database client for SQLite, PostgreSQL, MySQL and SQL Server")
                    .color(p.text_dim),
            );
            ui.add_space(Space::LG);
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
                widgets::engine_badge(ui, badge, config.kind);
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
            ui.add_space(Space::SM);
            if ui.button("New connection…").clicked() {
                self.form = Some(ConnectionForm::new_connection());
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
            SidebarAction::Disconnect(id) => self.disconnect(&id),
            SidebarAction::NewConnection => self.form = Some(ConnectionForm::new_connection()),
            SidebarAction::EditConnection(id) => {
                if let Some(c) = self.config(&id) {
                    self.form = Some(ConnectionForm::edit(c.clone()));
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
            SidebarAction::NewQuery(key) => self.open_query(&key, None, String::new()),
            SidebarAction::OpenTable(key, table) => {
                self.open_table(&key, table);
            }
            SidebarAction::OpenColumn(key, table, column) => {
                if let Some(id) = self.open_table(&key, table)
                    && let Some(t) = self.table_mut(id)
                {
                    t.view = TableView::Data;
                    if let Some(col) = t.columns.iter().position(|c| c.name == column) {
                        t.grid.focus_column(col);
                    }
                }
            }
            SidebarAction::OpenStructure(key, table) => {
                if let Some(id) = self.open_table(&key, table)
                    && let Some(t) = self.table_mut(id)
                {
                    t.view = TableView::Structure;
                }
            }
            SidebarAction::OpenDdl(key, table) => {
                if let Some(id) = self.open_table(&key, table)
                    && let Some(t) = self.table_mut(id)
                {
                    t.view = TableView::Ddl;
                }
            }
            SidebarAction::OpenRoutine(key, routine) => {
                self.open_query(&key, Some(routine.name), routine.definition);
            }
        }
    }

    fn table_action(&mut self, master: u64, action: TableAction) {
        let detail_id = self
            .table_mut(master)
            .and_then(|t| t.detail.as_ref().map(|d| d.id));
        let pick = |detail: bool| if detail { detail_id } else { Some(master) };
        match action {
            TableAction::Reload { detail } => {
                if let Some(id) = pick(detail) {
                    self.reload(id, false);
                }
            }
            TableAction::LoadMore { detail } => {
                if let Some(id) = pick(detail) {
                    self.load_more(id);
                }
            }
            TableAction::ReviewChanges { detail } => {
                if let Some(id) = pick(detail) {
                    self.review_changes(id);
                }
            }
            TableAction::Export { format, detail } => {
                if let Some(id) = pick(detail) {
                    self.export_all(id, format);
                }
            }
            TableAction::FetchDdl => self.fetch_ddl(master),
            TableAction::OpenTable {
                schema,
                table,
                column,
                value,
            } => self.open_reference(master, schema, &table, column, value),
            TableAction::OpenDetail(link) => self.open_detail(master, link),
            TableAction::CloseDetail => {
                if let Some(t) = self.table_mut(master) {
                    if let Some(d) = &t.detail
                        && d.has_changes()
                    {
                        t.error = Some("Save or revert the detail changes first".into());
                    } else {
                        t.detail = None;
                        t.detail_link = None;
                    }
                }
            }
            TableAction::SyncDetail => self.sync_detail(master),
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
                    let driver = q.target.driver.clone();
                    self.cancel(driver);
                }
            }
            QueryAction::ShowInspector => self.inspector.open = true,
            QueryAction::Open => {
                let Some(path) = rfd::FileDialog::new()
                    .add_filter("SQL", &["sql"])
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
                let path = q.file.clone().filter(|_| !save_as).or_else(|| {
                    rfd::FileDialog::new()
                        .add_filter("SQL", &["sql"])
                        .set_file_name(format!("{}.sql", q.title))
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
        if t.detail.as_ref().is_some_and(|d| d.has_changes()) {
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

    fn save_connections(&mut self) {
        if let Err(e) = config::save_connections(&self.connections) {
            self.toast(true, e);
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        self.connection_dialog(ctx);
        if let Some(review) = &self.review {
            match dialogs::review(
                ctx,
                &review.sql,
                review.kind,
                review.changes.len(),
                review.committing,
                review.error.as_deref(),
            ) {
                Some(true) => self.commit_review(),
                Some(false) => self.review = None,
                None => {}
            }
        }
        self.confirm_dialog(ctx);
        if let Some(state) = &mut self.quick_open {
            match quick_open::show(ctx, state, &self.connections, &self.sessions) {
                Some(Pick::Close) => self.quick_open = None,
                Some(Pick::Open(action)) => {
                    self.quick_open = None;
                    self.sidebar_action(action);
                }
                None => {}
            }
        }
        let mut open_themes = false;
        render_settings_modal(
            ctx,
            &mut self.settings_modal,
            &mut self.settings,
            &mut open_themes,
        );
        if open_themes {
            self.theme_browser.open = true;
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
                if let Err(e) = rustdb_drivers::sqlite::create_database(&config.file_path) {
                    form.test_result = Some(Err(e.to_string()));
                    return;
                }
                (config, true)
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
                format!("“{name}” is removed from RustDB. The database itself is not touched."),
                "Delete",
            ),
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
                    t.discard_changes();
                    if let Some(d) = &mut t.detail {
                        d.discard_changes();
                    }
                }
                self.tab_manager
                    .close_tab(&mut self.tabs, &mut self.active_tab, tab);
            }
            Some(Confirm::DeleteConnection { id, .. }) if yes => {
                self.disconnect(&id);
                self.connections.retain(|c| c.id != id);
                self.save_connections();
            }
            Some(Confirm::Quit) if yes => {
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
