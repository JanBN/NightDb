//! Window layout, keyboard shortcuts and dispatch of what the views ask for.
use std::collections::HashSet;
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

use egui::{Align2, Frame, Key, Margin, Modifiers, RichText, Sense, Stroke, StrokeKind, Ui, vec2};
use rustdb_core::filter::parse_filter;
use rustdb_core::model::{CellValue, ConnectionConfig, DbKind, new_connection_id};
use rustdb_core::sql::split_statements;

use crate::dialogs::{self, ConnectionForm, FormResult, GroupDialog, GroupDialogTarget};
use crate::er_diagram_view;
use crate::fonts::semibold;
use crate::grid::GridModel;
use crate::query_designer_view::{self, QueryDesignerAction};
use crate::query_view::{self, QueryAction};
use crate::quick_open::{self, Pick, QuickOpen};
use crate::settings::render_settings_modal;
use crate::sidebar::{self, SidebarAction};
use crate::state::*;
use crate::table_view::{self, Relations, TableAction};
use crate::tabs::{TabBarContext, contrasting_fg};
use crate::theme::{Palette, Radius, Space, TabColor, TextSize, ThemeMode};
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
        self.handle_wheel_zoom(&ctx);
        self.shortcuts(&ctx);
        let p = Palette::of(ui);

        let status_key = self.status_bar_key();
        let status_conn_rgb = status_key
            .as_ref()
            .and_then(|k| self.config(&k.conn_id))
            .and_then(|c| TabColor::ALL.get(c.color as usize))
            .and_then(|tc| tc.rgb());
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

        egui::Panel::top("top-bar")
            .frame(bar(p, 10, 7))
            .show(ui, |ui| self.top_bar(ui));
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
            if self.settings.show_only_tabs_from_selected_db
                && let Some(sel) = &self.sidebar.selected_source
            {
                let active_matches = self.active_tab.is_some_and(|id| {
                    self.tabs
                        .iter()
                        .any(|t| t.id() == id && &t.target().key == sel)
                });
                if !active_matches {
                    self.active_tab = self
                        .tabs
                        .iter()
                        .rfind(|t| &t.target().key == sel)
                        .map(|t| t.id());
                }
            }
            self.handle_explorer_file_drop(&ctx, explorer.response.rect, p);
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

    pub(crate) fn new_query_designer(&mut self) {
        match self.current_key() {
            Some(key) => self.open_query_designer(&key, None),
            None => match self.connections.first() {
                Some(c) => {
                    let key = SessionKey {
                        conn_id: c.id.clone(),
                        database: String::new(),
                    };
                    self.open_query_designer(&key, None);
                }
                None => self.form = Some(ConnectionForm::new_connection()),
            },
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
            ctx.set_zoom_factor(self.settings.ui_scale);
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
            ui.label(RichText::new("RustDB").font(semibold(TextSize::LG)));
            ui.add_space(Space::MD);
            if widgets::icon_text_button(ui, Icon::Plus, "Connection", false, None)
                .on_hover_text("Ctrl+N")
                .clicked()
            {
                self.form = Some(ConnectionForm::new_connection());
            }
            let active_is_mongo = self
                .current_key()
                .and_then(|k| self.config(&k.conn_id))
                .is_some_and(|c| c.kind == DbKind::Mongo);
            if widgets::primary_button(ui, Some(Icon::Sql), "New query")
                .on_hover_text("Ctrl+T")
                .clicked()
            {
                self.new_query();
            }
            if !active_is_mongo
                && widgets::icon_text_button(ui, Icon::Columns, "Query designer", false, None)
                    .on_hover_text("Visual Query Designer")
                    .clicked()
            {
                self.new_query_designer();
            }

            // Search field in the middle of the bar.
            let right_btn_w = 24.0 + Space::SM;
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
                if item(ui, Icon::Terminal, self.show_sql_log, "Query log") {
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

    fn status_bar_key(&self) -> Option<SessionKey> {
        if self.settings.show_only_tabs_from_selected_db {
            self.sidebar
                .selected_source
                .clone()
                .or_else(|| self.current_key())
        } else {
            self.active_tab
                .and_then(|id| self.tabs.iter().find(|t| t.id() == id))
                .map(|t| t.target().key.clone())
                .or_else(|| self.sidebar.selected_source.clone())
                .or_else(|| self.current_key())
        }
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
                ui.label(small(
                    "Ctrl+P go to · Ctrl+T query · F4 value · F5 refresh".into(),
                ));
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
        if self.tabs.is_empty() {
            self.welcome(ui);
            return;
        }
        let selected_db = self
            .sidebar
            .selected_source
            .clone()
            .or_else(|| self.current_key());
        let tab_out = self.tab_manager.render_tab_bar(
            ui,
            &mut self.tabs,
            &mut self.active_tab,
            &TabBarContext {
                connections: &self.connections,
                selected_db: selected_db.as_ref(),
                show_only_tabs_from_selected_db: self.settings.show_only_tabs_from_selected_db,
                show_server_name_in_tab_group: self.settings.show_server_name_in_tab_group,
            },
        );
        if let Some(db) = tab_out.select_db {
            self.sidebar.selected_source = Some(db);
        }
        if tab_out.new_query {
            self.new_query();
        }
        if tab_out.new_connection {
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
            if self.settings.show_only_tabs_from_selected_db {
                self.welcome(ui);
            }
            return;
        };
        let Some(index) = self.tabs.iter().position(|t| t.id() == id) else {
            return;
        };
        if self.settings.show_only_tabs_from_selected_db
            && let Some(sel) = &self.sidebar.selected_source
            && &self.tabs[index].target().key != sel
        {
            self.welcome(ui);
            return;
        }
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
        let mut designer_actions = Vec::new();
        let mut er_actions = Vec::new();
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
            WorkspaceTab::QueryDesigner(d) => {
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing = vec2(Space::SM, Space::XS);
                    query_designer_view::show(ui, d, &schema, &mut designer_actions);
                });
            }
            WorkspaceTab::ErDiagram(e) => {
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing = vec2(Space::SM, Space::XS);
                    er_diagram_view::show(ui, e, &schema, &mut er_actions);
                });
            }
        }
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
                RichText::new("Native database client for SQLite, PostgreSQL, MySQL, SQL Server and MongoDB")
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
                if let Some(path) = rfd::FileDialog::new()
                    .set_file_name("rustdb-connections.json")
                    .add_filter("JSON", &["json"])
                    .save_file()
                {
                    let safe: Vec<ConnectionConfig> = self
                        .connections
                        .iter()
                        .map(|c| ConnectionConfig {
                            password: String::new(),
                            ..c.clone()
                        })
                        .collect();
                    match serde_json::to_string_pretty(&safe)
                        .map_err(|e| e.to_string())
                        .and_then(|json| std::fs::write(&path, json).map_err(|e| e.to_string()))
                    {
                        Ok(()) => self.toast(
                            false,
                            format!("Exported {} connections (without passwords)", safe.len()),
                        ),
                        Err(e) => self.toast(true, format!("Export failed: {e}")),
                    }
                }
            }
            SidebarAction::ImportConnections => {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("JSON", &["json"])
                    .pick_file()
                {
                    match std::fs::read_to_string(&path)
                        .map_err(|e| e.to_string())
                        .and_then(|raw| {
                            serde_json::from_str::<Vec<ConnectionConfig>>(&raw)
                                .map_err(|e| e.to_string())
                        }) {
                        Ok(imported) => {
                            let count = imported.len();
                            for mut c in imported {
                                c.id = new_connection_id();
                                c.sort_order = self.connections.len() as i32;
                                self.connections.push(c);
                            }
                            self.save_connections();
                            self.toast(false, format!("Imported {count} connections"));
                        }
                        Err(e) => self.toast(true, format!("Import failed: {e}")),
                    }
                }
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
                    }
                    self.activate(id);
                } else {
                    self.open_query_designer(&key, Some(table));
                }
            }
            SidebarAction::OpenTable(key, table) => {
                self.open_table_view(&key, table, TableView::Data, None);
            }
            SidebarAction::OpenTableNewTab(key, table) => {
                self.open_table_view_with_mode(&key, table, TableView::Data, None, true);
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
            SidebarAction::CopyCollections(key, colls) => {
                let count = colls.len();
                self.mongo_clipboard = Some((key, colls));
                self.toast(
                    false,
                    format!(
                        "Copied {count} collection{} to clipboard",
                        if count == 1 { "" } else { "s" }
                    ),
                );
            }
            SidebarAction::PasteCollections(dst_key) => {
                if let Some((src_key, colls)) = self.mongo_clipboard.clone() {
                    let target_db = if dst_key.database.is_empty() {
                        None
                    } else {
                        Some(dst_key.database.clone())
                    };
                    self.mongo_copy_dlg.open = true;
                    self.mongo_copy_dlg.src_conn_id = src_key.conn_id;
                    self.mongo_copy_dlg.src_db = src_key.database;
                    self.mongo_copy_dlg.dst_conn_id = dst_key.conn_id;
                    self.mongo_copy_dlg.dst_db = dst_key.database;
                    self.mongo_copy_dlg.items = colls
                        .into_iter()
                        .map(|coll| rustdb_core::mongo::MongoCopyOptions {
                            source_collection: coll.clone(),
                            target_collection: coll,
                            target_db: target_db.clone(),
                            drop_target: self.mongo_copy_dlg.replace_existing,
                            copy_indexes: self.mongo_copy_dlg.restore_indexes,
                            ..Default::default()
                        })
                        .collect();
                } else {
                    self.toast(
                        true,
                        "No MongoDB collections copied yet (use Copy Collection(s) or Ctrl+C first)".to_string(),
                    );
                }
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
            TableAction::OpenMongoQueryBuilder => {
                if let Some((coll, fields)) = self.table_mut(master).map(|t| {
                    (
                        t.table.name.clone(),
                        build_vqb_fields(&t.columns, &t.rows),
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
                    let driver = q.target.driver.clone();
                    self.cancel(driver);
                }
            }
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
                        rustdb_core::mongo::extract_mongo_statement_at_cursor(&q.sql, cursor_byte);
                    let parsed = rustdb_core::mongo::MongoVqbState::from_mongo_script(stmt)
                        .or_else(|| rustdb_core::mongo::MongoVqbState::from_mongo_script(&q.sql));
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
                        .map(|r| build_vqb_fields(&r.result.columns, &r.result.rows))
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
                            fields = build_vqb_fields(&t.columns, &[]);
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
                        let (_, _, stmt) = rustdb_core::mongo::extract_mongo_statement_at_cursor(
                            &q.sql,
                            cursor_byte,
                        );
                        if let Some(st) =
                            rustdb_core::mongo::MongoVqbState::from_mongo_script(stmt)
                                .or_else(|| rustdb_core::mongo::MongoVqbState::from_mongo_script(&q.sql))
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
        if let Some(action) = crate::mongo_copy_dialog::show(ctx, &mut self.mongo_copy_dlg) {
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
                                self.settings.connection_view.collapsed_groups.insert(new_name);
                            }
                            self.settings.save();
                            self.save_connections();
                        }
                    }
                }
            }
        }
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
                self.catalog.remove_connection(&id);
                self.rt.spawn_blocking(move || crate::catalog::delete_connection(&id));
                self.save_connections();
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
        let over_explorer = ctx
            .input(|i| i.pointer.hover_pos())
            .is_none_or(|pos| explorer_rect.contains(pos));
        if !over_explorer {
            return;
        }

        if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::unique("explorer-drop-overlay"),
            ));
            let box_rect = explorer_rect.shrink(4.0);
            painter.rect_filled(box_rect, Radius::MD, p.accent.gamma_multiply(0.14));
            painter.rect_stroke(
                box_rect,
                Radius::MD,
                Stroke::new(2.0, p.accent),
                StrokeKind::Inside,
            );
            let label = painter.layout_no_wrap(
                "Drop SQLite file to add DB".to_string(),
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
            self.add_sqlite_from_path(file.path());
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
    columns: &[rustdb_core::model::ColumnInfo],
    rows: &[Vec<rustdb_core::model::CellValue>],
) -> Vec<crate::mongo_query_builder::MongoVqbField> {
    use std::collections::BTreeSet;
    use rustdb_core::model::CellValue;

    columns
        .iter()
        .enumerate()
        .map(|(col_idx, col)| {
            let mut seen = BTreeSet::new();
            for row in rows.iter().take(200) {
                if seen.len() >= 40 {
                    break;
                }
                if let Some(cell) = row.get(col_idx) {
                    let s = match cell {
                        CellValue::Null | CellValue::Bytes(_) => continue,
                        CellValue::Bool(b) => b.to_string(),
                        CellValue::Int(i) => i.to_string(),
                        CellValue::Float(f) => f.to_string(),
                        CellValue::Text(t) => {
                            let trimmed = t.trim();
                            if trimmed.is_empty()
                                || trimmed.len() > 120
                                || trimmed.starts_with('{')
                                || trimmed.starts_with('[')
                            {
                                continue;
                            }
                            trimmed.to_string()
                        }
                    };
                    seen.insert(s);
                }
            }
            crate::mongo_query_builder::MongoVqbField {
                name: col.name.clone(),
                ty: rustdb_core::mongo::MongoVqbType::from_type_hint(&col.data_type),
                sample_values: seen.into_iter().collect(),
            }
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
    let (s, e, stmt) = rustdb_core::mongo::extract_mongo_statement_at_cursor(sql, cursor_byte);
    if !stmt.is_empty() {
        sql.replace_range(s..e, replacement);
    } else {
        if !sql.ends_with('\n') {
            sql.push('\n');
        }
        sql.push_str(replacement);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rustdb_drop_test_{name}_{}_{}",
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
}
