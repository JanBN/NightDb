//! Workspace tabs bar (ported from RustGit): pinning, tab colors, drag-and-drop reordering,
//! context menu actions, reopen closed tabs, keyboard shortcuts, and tab overflow menu.
use rustdb_core::driver::quote_table;
use rustdb_core::model::DbKind;

use crate::fonts::semibold;
use crate::state::WorkspaceTab;
use crate::theme::{Palette, Radius, Space, TabColor, TextSize};
use crate::widgets::{Icon, Pointer as _, paint_icon, paint_list_icon, paint_pin_icon, tab_strip};
use egui::{
    Align, Color32, CornerRadius, CursorIcon, FontId, Key, Modifiers, Order, Rect, Sense, Stroke,
    pos2, vec2,
};

const MAX_CLOSED_TABS: usize = 20;
const TEXT_NUDGE_Y: f32 = 1.0;

enum TabAction {
    Select(u64),
    Close(u64),
    TogglePin(u64),
    SetColor(u64, TabColor),
    CloseOthers(u64),
    CloseLeft(u64),
    CloseRight(u64),
    CloseUnpinned,
    ReopenClosed,
    MoveBy(u64, isize),
    CopyTitle(String),
    CopySelectSql(String),
    NewQuery,
    NewConnection,
}

pub struct TabManager {
    pub closed_tabs: Vec<WorkspaceTab>,
    pub tab_drag: Option<u64>,
    pub scroll_to_active_tab: bool,
    /// A tab with unsaved changes the user asked to close.
    pub confirm_close: Option<u64>,
}

impl Default for TabManager {
    fn default() -> Self {
        Self {
            closed_tabs: Vec::new(),
            tab_drag: None,
            scroll_to_active_tab: false,
            confirm_close: None,
        }
    }
}

impl TabManager {
    pub fn tab_index(tabs: &[WorkspaceTab], id: u64) -> Option<usize> {
        tabs.iter().position(|t| t.id() == id)
    }

    pub fn is_tab_pinned(tabs: &[WorkspaceTab], id: u64) -> bool {
        tabs.iter().find(|t| t.id() == id).is_some_and(|t| t.pinned())
    }

    pub fn pinned_tab_count(tabs: &[WorkspaceTab]) -> usize {
        tabs.iter().filter(|t| t.pinned()).count()
    }

    fn push_closed_tab(&mut self, tab: WorkspaceTab) {
        let id = tab.id();
        self.closed_tabs.retain(|t| t.id() != id);
        self.closed_tabs.push(tab);
        if self.closed_tabs.len() > MAX_CLOSED_TABS {
            let overflow = self.closed_tabs.len() - MAX_CLOSED_TABS;
            self.closed_tabs.drain(0..overflow);
        }
    }

    pub fn reopen_closed_tab(
        &mut self,
        tabs: &mut Vec<WorkspaceTab>,
        active_tab: &mut Option<u64>,
    ) {
        if let Some(tab) = self.closed_tabs.pop() {
            let id = tab.id();
            let boundary = if tab.pinned() {
                Self::pinned_tab_count(tabs)
            } else {
                tabs.len()
            };
            tabs.insert(boundary, tab);
            *active_tab = Some(id);
            self.scroll_to_active_tab = true;
        }
    }

    pub fn close_tab(
        &mut self,
        tabs: &mut Vec<WorkspaceTab>,
        active_tab: &mut Option<u64>,
        id: u64,
    ) {
        let Some(idx) = Self::tab_index(tabs, id) else {
            return;
        };
        if tabs[idx].pinned() {
            return;
        }
        if tabs[idx].pending_edits_count() > 0 {
            self.confirm_close = Some(id);
            return;
        }
        let was_selected = *active_tab == Some(id);
        let removed = tabs.remove(idx);
        self.push_closed_tab(removed);
        if was_selected {
            let next_idx = idx.min(tabs.len().saturating_sub(1));
            *active_tab = tabs.get(next_idx).map(|t| t.id());
        }
    }

    pub fn set_tab_color(tabs: &mut [WorkspaceTab], id: u64, color: TabColor) {
        if let Some(tab) = tabs.iter_mut().find(|t| t.id() == id) {
            tab.set_color(color);
        }
    }

    pub fn toggle_pin_tab(tabs: &mut Vec<WorkspaceTab>, id: u64) {
        let Some(idx) = Self::tab_index(tabs, id) else {
            return;
        };
        let mut entry = tabs.remove(idx);
        let next_pinned = !entry.pinned();
        entry.set_pinned(next_pinned);
        let boundary = tabs.iter().filter(|t| t.pinned()).count();
        tabs.insert(boundary, entry);
    }

    pub fn close_other_tabs(
        &mut self,
        tabs: &mut Vec<WorkspaceTab>,
        active_tab: &mut Option<u64>,
        keep_id: u64,
    ) {
        let mut kept = Vec::with_capacity(tabs.len());
        let mut closed = Vec::new();
        for t in tabs.drain(..) {
            if t.pinned() || t.id() == keep_id || t.pending_edits_count() > 0 {
                kept.push(t);
            } else {
                closed.push(t);
            }
        }
        *tabs = kept;
        for c in closed {
            self.push_closed_tab(c);
        }
        if let Some(sel) = *active_tab
            && !tabs.iter().any(|t| t.id() == sel)
        {
            *active_tab = Some(keep_id);
        }
    }

    pub fn close_tabs_to_left(
        &mut self,
        tabs: &mut Vec<WorkspaceTab>,
        active_tab: &mut Option<u64>,
        target_id: u64,
    ) {
        let Some(idx) = Self::tab_index(tabs, target_id) else {
            return;
        };
        let mut kept = Vec::with_capacity(tabs.len());
        let mut closed = Vec::new();
        for (i, t) in tabs.drain(..).enumerate() {
            if i >= idx || t.pinned() || t.pending_edits_count() > 0 {
                kept.push(t);
            } else {
                closed.push(t);
            }
        }
        *tabs = kept;
        for c in closed {
            self.push_closed_tab(c);
        }
        if let Some(sel) = *active_tab
            && !tabs.iter().any(|t| t.id() == sel)
        {
            *active_tab = Some(target_id);
        }
    }

    pub fn close_tabs_to_right(
        &mut self,
        tabs: &mut Vec<WorkspaceTab>,
        active_tab: &mut Option<u64>,
        target_id: u64,
    ) {
        let Some(idx) = Self::tab_index(tabs, target_id) else {
            return;
        };
        let mut kept = Vec::with_capacity(tabs.len());
        let mut closed = Vec::new();
        for (i, t) in tabs.drain(..).enumerate() {
            if i <= idx || t.pinned() || t.pending_edits_count() > 0 {
                kept.push(t);
            } else {
                closed.push(t);
            }
        }
        *tabs = kept;
        for c in closed {
            self.push_closed_tab(c);
        }
        if let Some(sel) = *active_tab
            && !tabs.iter().any(|t| t.id() == sel)
        {
            *active_tab = Some(target_id);
        }
    }

    pub fn close_unpinned_tabs(
        &mut self,
        tabs: &mut Vec<WorkspaceTab>,
        active_tab: &mut Option<u64>,
    ) {
        let mut kept = Vec::with_capacity(tabs.len());
        let mut closed = Vec::new();
        for t in tabs.drain(..) {
            if t.pinned() || t.pending_edits_count() > 0 {
                kept.push(t);
            } else {
                closed.push(t);
            }
        }
        *tabs = kept;
        for c in closed {
            self.push_closed_tab(c);
        }
        if let Some(sel) = *active_tab
            && !tabs.iter().any(|t| t.id() == sel)
        {
            *active_tab = tabs.first().map(|t| t.id());
        }
    }

    pub fn move_tab(tabs: &mut Vec<WorkspaceTab>, id: u64, insert_idx: usize) {
        let Some(from_idx) = Self::tab_index(tabs, id) else {
            return;
        };
        let pinned = tabs[from_idx].pinned();
        let pinned_count = Self::pinned_tab_count(tabs);
        let (group_start, group_end) = if pinned {
            (0, pinned_count)
        } else {
            (pinned_count, tabs.len())
        };
        let clamped = insert_idx.clamp(group_start, group_end);
        let target = if from_idx < clamped {
            clamped.saturating_sub(1)
        } else {
            clamped
        };
        if target == from_idx {
            return;
        }
        let item = tabs.remove(from_idx);
        tabs.insert(target, item);
    }

    pub fn move_tab_by(tabs: &mut Vec<WorkspaceTab>, id: u64, delta: isize) {
        let Some(idx) = Self::tab_index(tabs, id) else {
            return;
        };
        let pinned = tabs[idx].pinned();
        let pinned_count = Self::pinned_tab_count(tabs);
        let (group_start, group_end) = if pinned {
            (0, pinned_count)
        } else {
            (pinned_count, tabs.len())
        };
        if group_end <= group_start {
            return;
        }
        let next = (idx as isize + delta)
            .clamp(group_start as isize, (group_end - 1) as isize) as usize;
        if next == idx {
            return;
        }
        let item = tabs.remove(idx);
        tabs.insert(next, item);
    }

    pub fn cycle_tab(
        &mut self,
        tabs: &[WorkspaceTab],
        active_tab: &mut Option<u64>,
        reverse: bool,
    ) {
        if tabs.len() <= 1 {
            return;
        }
        let cur = active_tab
            .and_then(|s| Self::tab_index(tabs, s))
            .unwrap_or(0);
        let len = tabs.len();
        let next = if reverse {
            (cur + len - 1) % len
        } else {
            (cur + 1) % len
        };
        if let Some(id) = tabs.get(next).map(|t| t.id()) {
            *active_tab = Some(id);
            self.scroll_to_active_tab = true;
        }
    }

    pub fn handle_shortcuts(
        &mut self,
        ctx: &egui::Context,
        tabs: &mut Vec<WorkspaceTab>,
        active_tab: &mut Option<u64>,
        modal_open: bool,
    ) {
        if modal_open {
            return;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Tab)) {
            self.cycle_tab(tabs, active_tab, true);
            return;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Tab)) {
            self.cycle_tab(tabs, active_tab, false);
            return;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::T)) {
            self.reopen_closed_tab(tabs, active_tab);
            return;
        }
        let typing = ctx.egui_wants_keyboard_input();
        if !typing
            && ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::W))
            && let Some(sel) = *active_tab
            && !Self::is_tab_pinned(tabs, sel)
        {
            self.close_tab(tabs, active_tab, sel);
        }
    }

    /// Render the RustGit-style tab strip with `[≡ N]` list and `+` new tab buttons.
    /// Returns `(new_query_requested, new_connection_requested)`.
    pub fn render_tab_bar(
        &mut self,
        ui: &mut egui::Ui,
        tabs: &mut Vec<WorkspaceTab>,
        active_tab: &mut Option<u64>,
    ) -> (bool, bool) {
        let p = Palette::of(ui);
        let ctx = ui.ctx().clone();
        let selected = *active_tab;
        let total_tabs = tabs.len();
        let pinned_count = Self::pinned_tab_count(tabs);
        let last_closed_title = self.closed_tabs.last().map(|t| t.title());
        let mut action: Option<TabAction> = None;

        struct RenderedTab {
            idx: usize,
            pinned: bool,
            rect: Rect,
        }
        let mut rendered: Vec<RenderedTab> = Vec::with_capacity(total_tabs);
        let mut tab_bar_rect = Rect::NOTHING;
        let scroll_to_active = self.scroll_to_active_tab;
        self.scroll_to_active_tab = false;

        let tab_h = 34.0;
        let bar_radius = CornerRadius::same(Radius::LG as u8);
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

        let count_str = total_tabs.to_string();
        let count_w = ui
            .painter()
            .layout_no_wrap(count_str.clone(), semibold(TextSize::SM), p.text)
            .size()
            .x;
        let list_btn_w = (26.0 + count_w).max(44.0);
        let add_btn_w = 32.0;
        let right_controls_w = list_btn_w + 6.0 + add_btn_w;

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            let bar_w = (ui.available_width() - right_controls_w - 8.0).max(140.0);
            tab_bar_rect = tab_strip(ui, "workspace-tabs-scroll", bar_w, tab_h, |ui| {
                for (idx, tab) in tabs.iter().enumerate() {
                    if idx == pinned_count && pinned_count > 0 && pinned_count < total_tabs {
                        let (sep_rect, _) =
                            ui.allocate_exact_size(vec2(6.0, tab_h), Sense::hover());
                        ui.painter().vline(
                            sep_rect.center().x,
                            (sep_rect.top() + 6.0)..=(sep_rect.bottom() - 6.0),
                            Stroke::new(1.5, p.accent.gamma_multiply(0.45)),
                        );
                    }

                    let id = tab.id();
                    let pinned = tab.pinned();
                    let tab_color = tab.color();
                    let is_active = selected == Some(id);
                    let is_dragging_this = self.tab_drag == Some(id);
                    let can_close_tab = !pinned;
                    let name = tab.title();
                    let edits = tab.pending_edits_count();
                    let is_table = matches!(tab, WorkspaceTab::Table(_));
                    let is_view = matches!(tab, WorkspaceTab::Table(t) if t.table.is_view);

                    let font = if is_active {
                        semibold(TextSize::SM)
                    } else {
                        FontId::proportional(TextSize::SM)
                    };
                    let text_col = if is_dragging_this {
                        p.text_dim.gamma_multiply(0.45)
                    } else if is_active {
                        p.accent
                    } else {
                        p.text_dim
                    };
                    let title_g = ui.painter().layout_no_wrap(name.clone(), font, text_col);

                    let badge_g = (edits > 0).then(|| {
                        ui.painter().layout_no_wrap(
                            edits.to_string(),
                            semibold(TextSize::XS),
                            p.modified,
                        )
                    });
                    let badge_w = badge_g
                        .as_ref()
                        .map(|g| 6.0 + (g.size().x + 10.0).max(18.0))
                        .unwrap_or(0.0);

                    let icon_w = 18.0;
                    let close_w = if can_close_tab { 18.0 } else { 0.0 };
                    let right_pad = if can_close_tab { 8.0 } else { 12.0 };
                    let min_w = if pinned { 64.0 } else { 88.0 };
                    let w = (12.0 + icon_w + title_g.size().x + badge_w + close_w + right_pad)
                        .max(min_w);

                    let (rect, resp) =
                        ui.allocate_exact_size(vec2(w, tab_h), Sense::click_and_drag());

                    if is_active && scroll_to_active {
                        resp.scroll_to_me(Some(Align::Center));
                    }

                    let bg = if is_active {
                        p.bg
                    } else if resp.hovered() && self.tab_drag.is_none() {
                        p.hover
                    } else {
                        Color32::TRANSPARENT
                    };
                    ui.painter().rect_filled(rect, CornerRadius::ZERO, bg);

                    // Top accent bar on active tab, or custom TabColor stripe.
                    if is_active {
                        let accent_col = tab_color.rgb().unwrap_or(p.accent);
                        let top_bar = Rect::from_min_max(
                            pos2(rect.left(), rect.top()),
                            pos2(rect.right(), rect.top() + 2.5),
                        );
                        ui.painter()
                            .rect_filled(top_bar, CornerRadius::ZERO, accent_col);
                    } else if let Some(rgb) = tab_color.rgb() {
                        let stripe = Rect::from_min_max(
                            pos2(rect.left() + 4.0, rect.top() + 1.0),
                            pos2(rect.right() - 4.0, rect.top() + 3.0),
                        );
                        ui.painter().rect_filled(stripe, 1.0, rgb);
                    }

                    // Crisp full-height vertical divider on the right edge of each tab.
                    ui.painter().vline(
                        rect.right() - 0.5,
                        rect.top()..=rect.bottom(),
                        Stroke::new(1.0, p.border),
                    );

                    let mut x = rect.left() + 12.0;
                    let cy = rect.center().y;
                    let icon_col = if is_active {
                        p.accent
                    } else if resp.hovered() {
                        p.text
                    } else {
                        p.text_dim
                    };

                    if pinned {
                        paint_pin_icon(ui.painter(), pos2(x + 4.0, cy), icon_col);
                    } else {
                        let icon = if !is_table {
                            Icon::Sql
                        } else if is_view {
                            Icon::View
                        } else {
                            Icon::Table
                        };
                        let ir = Rect::from_center_size(pos2(x + 5.0, cy), vec2(13.0, 13.0));
                        paint_icon(ui.painter(), ir, icon, icon_col);
                    }
                    x += icon_w;

                    if !is_active && resp.hovered() && !is_dragging_this {
                        let hover_g = ui.painter().layout_no_wrap(
                            name.clone(),
                            FontId::proportional(TextSize::SM),
                            p.text,
                        );
                        ui.painter().galley(
                            pos2(x, cy - hover_g.size().y * 0.5 - TEXT_NUDGE_Y),
                            hover_g,
                            Color32::TRANSPARENT,
                        );
                    } else {
                        ui.painter().galley(
                            pos2(x, cy - title_g.size().y * 0.5 - TEXT_NUDGE_Y),
                            title_g.clone(),
                            Color32::TRANSPARENT,
                        );
                    }
                    x += title_g.size().x;

                    if let Some(bg_g) = badge_g {
                        paint_tab_pill(ui.painter(), x, cy, 6.0, bg_g, p.modified);
                    }

                    let mut close_clicked = false;
                    if can_close_tab && (is_active || resp.hovered()) && self.tab_drag.is_none() {
                        let close_rect = Rect::from_center_size(
                            pos2(rect.right() - 12.0, cy),
                            vec2(16.0, 16.0),
                        );
                        let close_resp = ui
                            .interact(
                                close_rect,
                                ui.scope_id().with(("tab-close", id)),
                                Sense::click(),
                            )
                            .pointer();
                        let col = if close_resp.hovered() {
                            p.text
                        } else {
                            p.text_dim
                        };
                        if close_resp.hovered() {
                            ui.painter().rect_filled(close_rect, Radius::SM, p.hover);
                        }
                        paint_icon(ui.painter(), close_rect, Icon::Close, col);
                        if close_resp.clicked() {
                            close_clicked = true;
                            action = Some(TabAction::Close(id));
                        }
                    }

                    if !close_clicked {
                        if resp.drag_started() {
                            self.tab_drag = Some(id);
                        } else if resp.middle_clicked() && can_close_tab {
                            action = Some(TabAction::Close(id));
                        } else if resp.clicked() && !is_active {
                            action = Some(TabAction::Select(id));
                        }
                    }

                    // Context menu for tab operations (all options from RustGit).
                    let has_other_unpinned = tabs.iter().any(|t| !t.pinned() && t.id() != id);
                    let has_unpinned_left = tabs[..idx].iter().any(|t| !t.pinned());
                    let has_unpinned_right = tabs[idx + 1..].iter().any(|t| !t.pinned());
                    let has_closable_unpinned = tabs.iter().any(|t| !t.pinned());
                    let (group_start, group_end) = if pinned {
                        (0, pinned_count)
                    } else {
                        (pinned_count, total_tabs)
                    };
                    let can_move_left = idx > group_start;
                    let can_move_right = idx + 1 < group_end;
                    let select_sql = match tab {
                        WorkspaceTab::Table(t) => {
                            let name = quote_table(
                                t.target.kind,
                                t.table.schema.as_deref(),
                                &t.table.name,
                            );
                            Some(match t.target.kind {
                                DbKind::Mssql => format!("SELECT TOP 100 * FROM {name};"),
                                _ => format!("SELECT * FROM {name} LIMIT 100;"),
                            })
                        }
                        WorkspaceTab::Query(_) => None,
                    };

                    resp.context_menu(|ui| {
                        ui.set_min_width(190.0);
                        let pin_label = if pinned { "Unpin Tab" } else { "Pin Tab" };
                        if ui.button(pin_label).clicked() {
                            action = Some(TabAction::TogglePin(id));
                            ui.close();
                        }
                        ui.menu_button("Tab Color", |ui| {
                            ui.set_min_width(130.0);
                            for c in TabColor::ALL {
                                let prefix = if tab_color == c { "✓ " } else { "   " };
                                let label = format!("{prefix}{}", c.label());
                                let rt = if let Some(rgb) = c.rgb() {
                                    egui::RichText::new(label).color(rgb)
                                } else {
                                    egui::RichText::new(label)
                                };
                                if ui.button(rt).clicked() {
                                    action = Some(TabAction::SetColor(id, c));
                                    ui.close();
                                }
                            }
                        });
                        ui.separator();
                        if ui
                            .add_enabled(can_close_tab, egui::Button::new("Close"))
                            .clicked()
                        {
                            action = Some(TabAction::Close(id));
                            ui.close();
                        }
                        if ui
                            .add_enabled(has_other_unpinned, egui::Button::new("Close Others"))
                            .clicked()
                        {
                            action = Some(TabAction::CloseOthers(id));
                            ui.close();
                        }
                        if ui
                            .add_enabled(has_unpinned_left, egui::Button::new("Close to the Left"))
                            .clicked()
                        {
                            action = Some(TabAction::CloseLeft(id));
                            ui.close();
                        }
                        if ui
                            .add_enabled(
                                has_unpinned_right,
                                egui::Button::new("Close to the Right"),
                            )
                            .clicked()
                        {
                            action = Some(TabAction::CloseRight(id));
                            ui.close();
                        }
                        if ui
                            .add_enabled(
                                has_closable_unpinned,
                                egui::Button::new("Close All Unpinned"),
                            )
                            .clicked()
                        {
                            action = Some(TabAction::CloseUnpinned);
                            ui.close();
                        }
                        ui.separator();
                        let reopen_label = match &last_closed_title {
                            Some(t) => format!("Reopen {t}"),
                            None => "Reopen Closed Tab".to_string(),
                        };
                        if ui
                            .add_enabled(
                                last_closed_title.is_some(),
                                egui::Button::new(reopen_label),
                            )
                            .clicked()
                        {
                            action = Some(TabAction::ReopenClosed);
                            ui.close();
                        }
                        ui.separator();
                        if ui
                            .add_enabled(can_move_left, egui::Button::new("Move Left"))
                            .clicked()
                        {
                            action = Some(TabAction::MoveBy(id, -1));
                            ui.close();
                        }
                        if ui
                            .add_enabled(can_move_right, egui::Button::new("Move Right"))
                            .clicked()
                        {
                            action = Some(TabAction::MoveBy(id, 1));
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Copy Tab Name").clicked() {
                            action = Some(TabAction::CopyTitle(name.clone()));
                            ui.close();
                        }
                        if let Some(sql) = select_sql
                            && ui.button("Copy SELECT SQL").clicked()
                        {
                            action = Some(TabAction::CopySelectSql(sql));
                            ui.close();
                        }
                    });

                    let cursor = if self.tab_drag.is_some() {
                        CursorIcon::Grabbing
                    } else {
                        CursorIcon::PointingHand
                    };
                    let resp = resp.on_hover_cursor(cursor);
                    if self.tab_drag.is_none() {
                        resp.on_hover_ui(|ui| {
                            let header = if pinned {
                                format!("{name}  (Pinned)")
                            } else {
                                name.clone()
                            };
                            ui.label(egui::RichText::new(header).strong());
                            if let WorkspaceTab::Table(t) = tab {
                                ui.label(
                                    egui::RichText::new(format!(
                                        "{} columns  •  {} rows loaded",
                                        t.table.columns.len(),
                                        t.rows.len()
                                    ))
                                    .small()
                                    .color(p.text_dim),
                                );
                                if edits > 0 {
                                    ui.label(
                                        egui::RichText::new(format!("{edits} pending edit(s)"))
                                            .small()
                                            .color(p.modified),
                                    );
                                }
                            } else {
                                ui.label(
                                    egui::RichText::new("SQL Query tab")
                                        .small()
                                        .color(p.text_dim),
                                );
                            }
                        });
                    }

                    rendered.push(RenderedTab { idx, pinned, rect });
                }
            });

            // Far-right "[≡ N]" (open tabs list) and "+" (new tab) rounded buttons.
            ui.add_space(Space::SM);
            let (list_rect, list_resp) =
                ui.allocate_exact_size(vec2(list_btn_w, tab_h), Sense::click());
            let list_resp = list_resp
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text("Open tabs");
            ui.painter().rect_filled(
                list_rect,
                bar_radius,
                if list_resp.hovered() { p.hover } else { p.bg },
            );
            ui.painter().rect_stroke(
                list_rect,
                bar_radius,
                Stroke::new(1.0, p.border),
                egui::StrokeKind::Inside,
            );
            let list_col = if list_resp.hovered() {
                p.text
            } else {
                p.text_dim
            };
            paint_list_icon(
                ui.painter(),
                pos2(list_rect.left() + 14.0, list_rect.center().y),
                list_col,
            );
            ui.painter().text(
                pos2(list_rect.left() + 24.0, list_rect.center().y),
                egui::Align2::LEFT_CENTER,
                &count_str,
                semibold(TextSize::SM),
                p.text,
            );

            ui.add_space(Space::SM);
            let (add_rect, add_resp) =
                ui.allocate_exact_size(vec2(add_btn_w, tab_h), Sense::click());
            let add_resp = add_resp
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text("New SQL Query or Connection");
            ui.painter().rect_filled(
                add_rect,
                bar_radius,
                if add_resp.hovered() { p.hover } else { p.bg },
            );
            ui.painter().rect_stroke(
                add_rect,
                bar_radius,
                Stroke::new(1.0, p.border),
                egui::StrokeKind::Inside,
            );
            ui.painter().text(
                add_rect.center(),
                egui::Align2::CENTER_CENTER,
                "+",
                FontId::proportional(TextSize::LG),
                if add_resp.hovered() {
                    p.text
                } else {
                    p.text_dim
                },
            );

            egui::Popup::menu(&add_resp).show(|ui| {
                ui.set_min_width(180.0);
                if ui.button("New SQL Query").clicked() {
                    action = Some(TabAction::NewQuery);
                    ui.close();
                }
                if ui.button("New Connection…").clicked() {
                    action = Some(TabAction::NewConnection);
                    ui.close();
                }
            });

            egui::Popup::menu(&list_resp).show(|ui| {
                ui.set_min_width(220.0);
                for tab in tabs.iter() {
                    let id = tab.id();
                    let is_active = selected == Some(id);
                    let prefix = if is_active {
                        "● "
                    } else if tab.pinned() {
                        "◆ "
                    } else {
                        "   "
                    };
                    let edits = tab.pending_edits_count();
                    let suffix = if edits > 0 {
                        format!("  ({edits})")
                    } else {
                        String::new()
                    };
                    let label = format!("{prefix}{}{suffix}", tab.title());
                    let rt = if is_active {
                        egui::RichText::new(label).strong().color(p.accent)
                    } else {
                        egui::RichText::new(label)
                    };
                    if ui.button(rt).clicked() {
                        action = Some(TabAction::Select(id));
                        ui.close();
                    }
                }
                if last_closed_title.is_some() || total_tabs > 1 {
                    ui.separator();
                }
                if let Some(title) = &last_closed_title
                    && ui.button(format!("Reopen {title}")).clicked()
                {
                    action = Some(TabAction::ReopenClosed);
                    ui.close();
                }
                if tabs.iter().any(|t| !t.pinned()) && ui.button("Close All Unpinned").clicked() {
                    action = Some(TabAction::CloseUnpinned);
                    ui.close();
                }
            });
        });

        // Drag-and-drop reordering & visual drop indicator.
        if let Some(drag_id) = self.tab_drag {
            let drag_pinned = Self::is_tab_pinned(tabs, drag_id);
            let group_tabs: Vec<&RenderedTab> = rendered
                .iter()
                .filter(|t| t.pinned == drag_pinned)
                .collect();

            let pointer_pos = ctx.pointer_interact_pos();
            let mut insert_idx = Self::tab_index(tabs, drag_id).unwrap_or(0);
            let mut indicator_x: Option<f32> = None;

            if let (Some(pos), false) = (pointer_pos, group_tabs.is_empty()) {
                let mut found = false;
                for t in &group_tabs {
                    if pos.x < t.rect.center().x {
                        insert_idx = t.idx;
                        indicator_x = Some(t.rect.left() - 1.0);
                        found = true;
                        break;
                    }
                }
                if !found && let Some(last) = group_tabs.last() {
                    insert_idx = last.idx + 1;
                    indicator_x = Some(last.rect.right() + 1.0);
                }
            }

            if ctx.input(|i| i.pointer.any_down()) {
                ctx.set_cursor_icon(CursorIcon::Grabbing);
                if let Some(ix) = indicator_x {
                    let top = tab_bar_rect.top() + 2.0;
                    let bot = tab_bar_rect.bottom() - 2.0;
                    let painter = ctx.layer_painter(egui::LayerId::new(
                        Order::Foreground,
                        egui::Id::unique("tab-drop-indicator"),
                    ));
                    painter.vline(ix, top..=bot, Stroke::new(2.0, p.accent));
                    painter.circle_filled(pos2(ix, top), 2.5, p.accent);
                    painter.circle_filled(pos2(ix, bot), 2.5, p.accent);
                }
                if let Some(pos) = pointer_pos {
                    let label = tabs
                        .iter()
                        .find(|t| t.id() == drag_id)
                        .map(|t| t.title())
                        .unwrap_or_default();
                    egui::Area::new(egui::Id::unique("tab-drag-ghost"))
                        .order(Order::Tooltip)
                        .interactable(false)
                        .fixed_pos(pos + vec2(12.0, 10.0))
                        .show(&ctx, |ui| {
                            egui::Frame::NONE
                                .fill(p.panel_bg)
                                .stroke(Stroke::new(1.0, p.accent))
                                .corner_radius(Radius::MD)
                                .inner_margin(egui::Margin::symmetric(10, 4))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        if drag_pinned {
                                            let (r, _) = ui.allocate_exact_size(
                                                vec2(10.0, 12.0),
                                                Sense::hover(),
                                            );
                                            paint_pin_icon(ui.painter(), r.center(), p.accent);
                                        }
                                        ui.label(
                                            egui::RichText::new(label)
                                                .strong()
                                                .size(TextSize::SM)
                                                .color(p.text),
                                        );
                                    });
                                });
                        });
                }
            } else {
                Self::move_tab(tabs, drag_id, insert_idx);
                self.tab_drag = None;
            }
        }

        let mut new_query = false;
        let mut new_conn = false;
        if let Some(act) = action {
            match act {
                TabAction::Select(id) => {
                    *active_tab = Some(id);
                    self.scroll_to_active_tab = true;
                }
                TabAction::Close(id) => self.close_tab(tabs, active_tab, id),
                TabAction::TogglePin(id) => Self::toggle_pin_tab(tabs, id),
                TabAction::SetColor(id, color) => Self::set_tab_color(tabs, id, color),
                TabAction::CloseOthers(id) => self.close_other_tabs(tabs, active_tab, id),
                TabAction::CloseLeft(id) => self.close_tabs_to_left(tabs, active_tab, id),
                TabAction::CloseRight(id) => self.close_tabs_to_right(tabs, active_tab, id),
                TabAction::CloseUnpinned => self.close_unpinned_tabs(tabs, active_tab),
                TabAction::ReopenClosed => self.reopen_closed_tab(tabs, active_tab),
                TabAction::MoveBy(id, delta) => Self::move_tab_by(tabs, id, delta),
                TabAction::CopyTitle(title) => ctx.copy_text(title),
                TabAction::CopySelectSql(sql) => ctx.copy_text(sql),
                TabAction::NewQuery => new_query = true,
                TabAction::NewConnection => new_conn = true,
            }
        }
        (new_query, new_conn)
    }
}

fn paint_tab_pill(
    painter: &egui::Painter,
    x: f32,
    cy: f32,
    gap: f32,
    galley: std::sync::Arc<egui::Galley>,
    color: Color32,
) -> f32 {
    let pill_w = (galley.size().x + 10.0).max(18.0);
    let pill_h = 16.0;
    let pill_rect =
        Rect::from_center_size(pos2(x + gap + pill_w * 0.5, cy), vec2(pill_w, pill_h));
    painter.rect_filled(
        pill_rect,
        CornerRadius::same(Radius::LG as u8),
        color.gamma_multiply(0.16),
    );
    painter.rect_stroke(
        pill_rect,
        CornerRadius::same(Radius::LG as u8),
        Stroke::new(0.75, color.gamma_multiply(0.45)),
        egui::StrokeKind::Inside,
    );
    painter.galley(
        pos2(
            pill_rect.center().x - galley.size().x * 0.5,
            pill_rect.center().y - galley.size().y * 0.5 - TEXT_NUDGE_Y,
        ),
        galley,
        Color32::TRANSPARENT,
    );
    gap + pill_w
}
