//! Interactive Entity-Relationship (ER) Diagram tab for visualizing database schemas and foreign keys.

use std::collections::HashMap;

use egui::{
    Align, CornerRadius, CursorIcon, FontId, Frame, Margin, Pos2, Rect, RichText, Sense, Stroke,
    Ui, Vec2, pos2, vec2,
};
use rustdb_core::er_diagram::{ErTableNode, resolve_fk_target, table_key};
use rustdb_core::model::{ColumnInfo, DatabaseSchema, TableInfo};

use crate::fonts::semibold;
use crate::state::ErDiagramTab;
use crate::theme::{Palette, Radius, TabColor, TextSize};
use crate::widgets::{self, Icon};

const HEADER_H: f32 = 28.0;
const ROW_H: f32 = 20.0;
const PAD_BOTTOM: f32 = 6.0;
const MAX_VISIBLE_COLS: usize = 24;

pub enum ErDiagramAction {
    OpenTable(TableInfo),
    RefreshSchema,
}

pub fn show(
    ui: &mut Ui,
    tab: &mut ErDiagramTab,
    schema: &DatabaseSchema,
    actions: &mut Vec<ErDiagramAction>,
) {
    let p = Palette::of(ui);

    // Top toolbar.
    Frame::new()
        .fill(p.panel_bg)
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            toolbar(ui, tab, schema, actions);
        });
    widgets::hline(ui);

    // Main interactive canvas.
    let canvas_rect = ui.available_rect_before_wrap();
    if canvas_rect.width() < 20.0 || canvas_rect.height() < 20.0 {
        return;
    }

    if tab.fit_pending {
        tab.fit_pending = false;
        fit_to_view(tab, schema, canvas_rect.size());
    }

    ui.set_clip_rect(canvas_rect);

    let bg_resp = ui.allocate_rect(canvas_rect, Sense::click_and_drag());
    ui.painter().rect_filled(canvas_rect, 0.0, p.bg);
    draw_grid_dots(ui.painter(), canvas_rect, tab.canvas_pan, tab.zoom, p.border);

    // Mouse-wheel zoom centered on cursor.
    if bg_resp.hovered() {
        let scroll_y = ui.input(|i| i.smooth_scroll_delta.y);
        if scroll_y.abs() > 0.5 {
            let old_zoom = tab.zoom;
            let factor = (1.0 + scroll_y * 0.002).clamp(0.75, 1.35);
            let new_zoom = (old_zoom * factor).clamp(0.25, 2.5);
            if let Some(pointer) = ui.input(|i| i.pointer.hover_pos()) {
                let rel = pointer - canvas_rect.min;
                let world_before = (rel - tab.canvas_pan) / old_zoom;
                tab.zoom = new_zoom;
                tab.canvas_pan = rel - world_before * new_zoom;
            } else {
                tab.zoom = new_zoom;
            }
        }
    }

    // Pan with background drag or middle-mouse drag.
    let middle_drag = ui.input(|i| i.pointer.middle_down());
    if bg_resp.dragged() || (bg_resp.hovered() && middle_drag) {
        let delta = ui.input(|i| i.pointer.delta());
        tab.canvas_pan += delta;
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    } else if bg_resp.clicked() {
        tab.diagram.selected_table = None;
    }

    // Build lookup maps for tables and visible columns.
    let table_map: HashMap<String, &TableInfo> = schema
        .tables
        .iter()
        .map(|t| (table_key(t.schema.as_deref(), &t.name), t))
        .collect();
    let all_tables: Vec<&TableInfo> = schema.tables.iter().collect();

    let zoom = tab.zoom;
    let origin = canvas_rect.min + tab.canvas_pan;
    let filter = tab.diagram.filter_text.trim().to_ascii_lowercase();

    // Precompute card rects and visible column Y positions in screen space.
    struct CardLayout<'a> {
        node_idx: usize,
        key: String,
        rect: Rect,
        table: Option<&'a TableInfo>,
        visible_cols: Vec<&'a ColumnInfo>,
        col_y: HashMap<String, f32>,
        matches_filter: bool,
    }

    let mut layouts: Vec<CardLayout<'_>> = Vec::with_capacity(tab.diagram.nodes.len());
    let mut key_to_layout: HashMap<String, usize> = HashMap::new();

    for (idx, node) in tab.diagram.nodes.iter().enumerate() {
        let key = node.key();
        let table = table_map.get(&key).copied();
        let visible_cols = visible_columns(node, table, tab.diagram.show_only_keys);
        let h = card_height(node, visible_cols.len(), table);
        let top_left = origin + vec2(node.x * zoom, node.y * zoom);
        let rect = Rect::from_min_size(top_left, vec2(node.width * zoom, h * zoom));

        let mut col_y = HashMap::new();
        for (ci, col) in visible_cols.iter().enumerate() {
            let y = top_left.y + (HEADER_H + (ci as f32 + 0.5) * ROW_H) * zoom;
            col_y.insert(col.name.clone(), y);
        }

        let matches_filter = filter.is_empty()
            || node.name.to_ascii_lowercase().contains(&filter)
            || node
                .schema
                .as_deref()
                .is_some_and(|s| s.to_ascii_lowercase().contains(&filter))
            || visible_cols
                .iter()
                .any(|c| c.name.to_ascii_lowercase().contains(&filter));

        key_to_layout.insert(key.clone(), layouts.len());
        layouts.push(CardLayout {
            node_idx: idx,
            key,
            rect,
            table,
            visible_cols,
            col_y,
            matches_filter,
        });
    }

    // Draw FK relationship Bezier lines behind cards.
    let pointer_pos = ui.input(|i| i.pointer.hover_pos());
    let mut hovered_fk: Option<String> = None;

    for layout in &layouts {
        let Some(table) = layout.table else {
            continue;
        };
        for fk in &table.foreign_keys {
            let Some(target_idx) = resolve_fk_target(
                &all_tables,
                table.schema.as_deref(),
                fk.to_schema.as_deref(),
                &fk.to_table,
            ) else {
                continue;
            };
            let target_tbl = all_tables[target_idx];
            let target_key = table_key(target_tbl.schema.as_deref(), &target_tbl.name);
            let Some(&to_layout_idx) = key_to_layout.get(&target_key) else {
                continue;
            };
            let to_layout = &layouts[to_layout_idx];

            let from_y = layout
                .col_y
                .get(&fk.from_column)
                .copied()
                .unwrap_or_else(|| layout.rect.top() + HEADER_H * 0.5 * zoom);
            let to_y = to_layout
                .col_y
                .get(&fk.to_column)
                .copied()
                .unwrap_or_else(|| to_layout.rect.top() + HEADER_H * 0.5 * zoom);

            let (start, end, dir_from, dir_to) = if layout.key == to_layout.key {
                // Self-referential FK loop on the right side.
                let x = layout.rect.right();
                (pos2(x, from_y), pos2(x, to_y), 1.0_f32, 1.0_f32)
            } else if layout.rect.center().x <= to_layout.rect.center().x {
                (
                    pos2(layout.rect.right(), from_y),
                    pos2(to_layout.rect.left(), to_y),
                    1.0_f32,
                    -1.0_f32,
                )
            } else {
                (
                    pos2(layout.rect.left(), from_y),
                    pos2(to_layout.rect.right(), to_y),
                    -1.0_f32,
                    1.0_f32,
                )
            };

            let is_selected = tab
                .diagram
                .selected_table
                .as_deref()
                .is_some_and(|sel| sel == layout.key || sel == to_layout.key);
            let dimmed = !filter.is_empty() && !layout.matches_filter && !to_layout.matches_filter;

            let ctrl_offset = if layout.key == to_layout.key {
                (55.0 * zoom).max(28.0)
            } else {
                ((end.x - start.x).abs() * 0.45).clamp(32.0 * zoom, 150.0 * zoom)
            };
            let c1 = pos2(start.x + dir_from * ctrl_offset, start.y);
            let c2 = pos2(end.x + dir_to * ctrl_offset, end.y);

            let near_curve = pointer_pos.is_some_and(|pt| {
                let mid = cubic_point(start, c1, c2, end, 0.5);
                pt.distance(mid) < 18.0 || pt.distance(start) < 12.0 || pt.distance(end) < 12.0
            });
            if near_curve {
                hovered_fk = Some(format!(
                    "{}.{}  →  {}.{}",
                    table.name, fk.from_column, target_tbl.name, fk.to_column
                ));
            }

            let stroke_color = if near_curve || is_selected {
                p.accent
            } else if dimmed {
                p.border.gamma_multiply(0.35)
            } else {
                p.text_dim.gamma_multiply(0.75)
            };
            let stroke_w = if near_curve || is_selected {
                2.2 * zoom.clamp(0.7, 1.3)
            } else {
                1.35 * zoom.clamp(0.7, 1.2)
            };

            let bezier = egui::epaint::CubicBezierShape::from_points_stroke(
                [start, c1, c2, end],
                false,
                egui::Color32::TRANSPARENT,
                Stroke::new(stroke_w, stroke_color),
            );
            ui.painter().add(bezier);

            // "Many" dot on FK side, arrow/one bar on PK side.
            let r = (3.5 * zoom).clamp(2.5, 5.0);
            ui.painter().circle_filled(start, r, stroke_color);
            draw_target_marker(ui.painter(), end, dir_to, stroke_color, zoom);
        }
    }

    // Draw interactive table cards.
    let mut drag_updates: Vec<(usize, Vec2)> = Vec::new();
    let mut toggle_collapse: Option<usize> = None;
    let mut select_key: Option<String> = None;
    let mut open_table: Option<TableInfo> = None;

    for layout in &layouts {
        let node = &tab.diagram.nodes[layout.node_idx];
        let is_selected = tab.diagram.selected_table.as_deref() == Some(layout.key.as_str());
        let dimmed = !filter.is_empty() && !layout.matches_filter;

        let card_resp = ui.interact(
            layout.rect,
            ui.scope_id().with(("er_card", &layout.key)),
            Sense::click_and_drag(),
        );
        if card_resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::Grab);
        }
        if card_resp.clicked() {
            select_key = Some(layout.key.clone());
        }
        if card_resp.double_clicked()
            && let Some(tbl) = layout.table
        {
            open_table = Some(tbl.clone());
        }
        if card_resp.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            drag_updates.push((layout.node_idx, card_resp.drag_delta() / zoom));
            select_key = Some(layout.key.clone());
        }

        let card_fill = if dimmed {
            p.panel_bg.gamma_multiply(0.65)
        } else {
            p.panel_bg
        };
        let border_stroke = if is_selected {
            Stroke::new(2.0, p.accent)
        } else if card_resp.hovered() {
            Stroke::new(1.5, p.text_dim)
        } else {
            Stroke::new(1.0, p.border)
        };

        let rounding = (Radius::MD * zoom).clamp(3.0, 10.0);
        ui.painter().rect(
            layout.rect,
            rounding,
            card_fill,
            border_stroke,
            egui::StrokeKind::Inside,
        );

        // Header bar.
        let header_rect = Rect::from_min_size(
            layout.rect.min,
            vec2(layout.rect.width(), HEADER_H * zoom),
        );
        let accent = TabColor::ALL
            .get(node.color_index)
            .and_then(|c| c.rgb())
            .unwrap_or(p.accent);
        let header_bg = if dimmed {
            p.control.gamma_multiply(0.6)
        } else {
            accent.gamma_multiply(0.18)
        };
        ui.painter().rect_filled(
            header_rect,
            CornerRadius {
                nw: rounding as u8,
                ne: rounding as u8,
                sw: 0,
                se: 0,
            },
            header_bg,
        );
        ui.painter().line_segment(
            [header_rect.left_bottom(), header_rect.right_bottom()],
            Stroke::new(1.0, p.border),
        );

        // Collapse toggle button in header right.
        let collapse_size = (18.0 * zoom).clamp(12.0, 22.0);
        let collapse_rect = Rect::from_center_size(
            pos2(header_rect.right() - 14.0 * zoom, header_rect.center().y),
            vec2(collapse_size, collapse_size),
        );
        let collapse_resp = ui.interact(
            collapse_rect,
            ui.scope_id().with(("er_collapse", &layout.key)),
            Sense::click(),
        );
        if collapse_resp.clicked() {
            toggle_collapse = Some(layout.node_idx);
        }
        let arrow = if node.collapsed { "▸" } else { "▾" };
        ui.painter().text(
            collapse_rect.center(),
            egui::Align2::CENTER_CENTER,
            arrow,
            FontId::proportional((11.0 * zoom).clamp(8.0, 14.0)),
            p.text_dim,
        );

        // Table title.
        let title_text = layout
            .table
            .map(TableInfo::display_name)
            .unwrap_or_else(|| node.name.clone());
        let title_font = semibold((12.0 * zoom).clamp(8.5, 16.0));
        let title_color = if dimmed { p.text_dim } else { p.text };
        ui.painter().text(
            pos2(header_rect.left() + 10.0 * zoom, header_rect.center().y),
            egui::Align2::LEFT_CENTER,
            truncate_text(&title_text, (layout.rect.width() - 34.0 * zoom) / (7.0 * zoom).max(4.0)),
            title_font,
            title_color,
        );

        // Columns.
        if !node.collapsed {
            let font_size = (11.0 * zoom).clamp(8.0, 14.0);
            let badge_font = semibold((9.0 * zoom).clamp(6.5, 11.5));
            let col_font = FontId::proportional(font_size);
            let type_font = FontId::monospace((10.0 * zoom).clamp(7.0, 12.5));

            for (ci, col) in layout.visible_cols.iter().enumerate() {
                let row_top = header_rect.bottom() + (ci as f32) * ROW_H * zoom;
                let row_rect = Rect::from_min_size(
                    pos2(layout.rect.left() + 2.0, row_top),
                    vec2(layout.rect.width() - 4.0, ROW_H * zoom),
                );
                let is_fk = layout
                    .table
                    .is_some_and(|t| t.foreign_keys.iter().any(|fk| fk.from_column == col.name));

                if pointer_pos.is_some_and(|pt| row_rect.contains(pt)) {
                    ui.painter()
                        .rect_filled(row_rect, 2.0, p.hover.gamma_multiply(0.7));
                }

                let mut text_x = row_rect.left() + 8.0 * zoom;
                if col.is_primary_key {
                    ui.painter().text(
                        pos2(text_x, row_rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        "PK",
                        badge_font.clone(),
                        p.modified,
                    );
                    text_x += 22.0 * zoom;
                } else if is_fk {
                    ui.painter().text(
                        pos2(text_x, row_rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        "FK",
                        badge_font.clone(),
                        p.accent,
                    );
                    text_x += 22.0 * zoom;
                }

                let name_color = if dimmed {
                    p.text_dim
                } else if col.is_primary_key || is_fk {
                    p.text
                } else {
                    p.text_dim
                };
                ui.painter().text(
                    pos2(text_x, row_rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    &col.name,
                    col_font.clone(),
                    name_color,
                );

                if tab.diagram.show_data_types && !col.data_type.is_empty() {
                    ui.painter().text(
                        pos2(row_rect.right() - 8.0 * zoom, row_rect.center().y),
                        egui::Align2::RIGHT_CENTER,
                        &col.data_type,
                        type_font.clone(),
                        p.text_dim.gamma_multiply(0.8),
                    );
                }
            }

            if let Some(tbl) = layout.table {
                let total = tbl.columns.len();
                if total > layout.visible_cols.len() && !tab.diagram.show_only_keys {
                    let more_y =
                        header_rect.bottom() + (layout.visible_cols.len() as f32 + 0.5) * ROW_H * zoom;
                    ui.painter().text(
                        pos2(layout.rect.left() + 10.0 * zoom, more_y),
                        egui::Align2::LEFT_CENTER,
                        format!("+{} more columns…", total - layout.visible_cols.len()),
                        FontId::proportional((10.0 * zoom).clamp(7.0, 12.0)),
                        p.text_dim,
                    );
                }
            }
        }
    }

    // Apply mutations after drawing.
    for (idx, delta) in drag_updates {
        if let Some(node) = tab.diagram.nodes.get_mut(idx) {
            node.x += delta.x;
            node.y += delta.y;
        }
    }
    if let Some(idx) = toggle_collapse
        && let Some(node) = tab.diagram.nodes.get_mut(idx)
    {
        node.collapsed = !node.collapsed;
    }
    if let Some(key) = select_key {
        tab.diagram.selected_table = Some(key);
    }
    if let Some(tbl) = open_table {
        actions.push(ErDiagramAction::OpenTable(tbl));
    }

    // Hover tooltip for FK relationship or bottom help hint.
    if let Some(fk_label) = hovered_fk {
        egui::Tooltip::always_open(
            ui.ctx().clone(),
            ui.layer_id(),
            ui.scope_id().with("er_fk_tooltip"),
            egui::PopupAnchor::Pointer,
        )
        .show(|ui| {
            ui.label(RichText::new(fk_label).font(FontId::monospace(TextSize::SM)));
        });
    }

    // Subtle bottom-left status hint.
    let hint_pos = pos2(canvas_rect.left() + 12.0, canvas_rect.bottom() - 10.0);
    ui.painter().text(
        hint_pos,
        egui::Align2::LEFT_BOTTOM,
        "Drag card to move · Drag canvas to pan · Scroll to zoom · Double-click table to open",
        FontId::proportional(TextSize::XS),
        p.text_dim.gamma_multiply(0.75),
    );
}

fn toolbar(
    ui: &mut Ui,
    tab: &mut ErDiagramTab,
    schema: &DatabaseSchema,
    actions: &mut Vec<ErDiagramAction>,
) {
    let p = Palette::of(ui);
    ui.horizontal_wrapped(|ui| {
        if widgets::icon_text_button(ui, Icon::Refresh, "Auto Layout", false, None).clicked() {
            tab.diagram.auto_layout(schema);
            tab.fit_pending = true;
        }
        if ui
            .button("Fit View")
            .on_hover_text("Fit entire diagram in viewport")
            .clicked()
        {
            tab.fit_pending = true;
        }
        ui.separator();

        if ui.small_button("−").on_hover_text("Zoom out").clicked() {
            tab.zoom = (tab.zoom / 1.15).clamp(0.25, 2.5);
        }
        if ui
            .small_button(format!("{}%", (tab.zoom * 100.0).round() as i32))
            .on_hover_text("Reset zoom to 100%")
            .clicked()
        {
            tab.zoom = 1.0;
        }
        if ui.small_button("+").on_hover_text("Zoom in").clicked() {
            tab.zoom = (tab.zoom * 1.15).clamp(0.25, 2.5);
        }
        ui.separator();

        ui.checkbox(&mut tab.diagram.show_only_keys, "Keys only");
        ui.checkbox(&mut tab.diagram.show_data_types, "Types");
        if ui
            .checkbox(&mut tab.diagram.show_views, "Views")
            .changed()
        {
            tab.diagram.sync_schema(schema);
            tab.diagram.auto_layout(schema);
            tab.fit_pending = true;
        }
        ui.separator();

        ui.add(
            egui::TextEdit::singleline(&mut tab.diagram.filter_text)
                .hint_text("Filter tables or columns…")
                .desired_width(160.0),
        );
        if !tab.diagram.filter_text.is_empty() && ui.small_button("×").clicked() {
            tab.diagram.filter_text.clear();
        }

        if ui
            .small_button("Sync")
            .on_hover_text("Refresh schema")
            .clicked()
        {
            actions.push(ErDiagramAction::RefreshSchema);
        }

        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            let fk_count: usize = schema
                .tables
                .iter()
                .filter(|t| !t.is_view || tab.diagram.show_views)
                .map(|t| t.foreign_keys.len())
                .sum();
            ui.label(
                RichText::new(format!(
                    "{} tables · {} relations",
                    tab.diagram.nodes.len(),
                    fk_count
                ))
                .color(p.text_dim)
                .size(TextSize::SM),
            );
        });
    });
}

fn visible_columns<'a>(
    node: &ErTableNode,
    table: Option<&'a TableInfo>,
    only_keys: bool,
) -> Vec<&'a ColumnInfo> {
    let Some(t) = table else {
        return Vec::new();
    };
    if node.collapsed {
        return Vec::new();
    }
    if only_keys {
        t.columns
            .iter()
            .filter(|c| {
                c.is_primary_key || t.foreign_keys.iter().any(|fk| fk.from_column == c.name)
            })
            .take(MAX_VISIBLE_COLS)
            .collect()
    } else {
        t.columns.iter().take(MAX_VISIBLE_COLS).collect()
    }
}

fn card_height(node: &ErTableNode, visible_col_count: usize, table: Option<&TableInfo>) -> f32 {
    if node.collapsed {
        return HEADER_H + 2.0;
    }
    let extra_row = match table {
        Some(t) if t.columns.len() > visible_col_count && visible_col_count == MAX_VISIBLE_COLS => {
            1
        }
        _ => 0,
    };
    HEADER_H + ((visible_col_count + extra_row).max(1) as f32) * ROW_H + PAD_BOTTOM
}

fn fit_to_view(tab: &mut ErDiagramTab, schema: &DatabaseSchema, viewport: Vec2) {
    if tab.diagram.nodes.is_empty() {
        tab.zoom = 1.0;
        tab.canvas_pan = Vec2::ZERO;
        return;
    }
    let mut min_x = f32::MAX;
    let mut min_y = f32::MAX;
    let mut max_x = f32::MIN;
    let mut max_y = f32::MIN;

    for node in &tab.diagram.nodes {
        let tbl = schema.tables.iter().find(|t| node.matches_table(t));
        let cols = visible_columns(node, tbl, tab.diagram.show_only_keys);
        let h = card_height(node, cols.len(), tbl);
        min_x = min_x.min(node.x);
        min_y = min_y.min(node.y);
        max_x = max_x.max(node.x + node.width);
        max_y = max_y.max(node.y + h);
    }

    let content_w = (max_x - min_x).max(100.0);
    let content_h = (max_y - min_y).max(100.0);
    let pad = 40.0;
    let zx = (viewport.x - pad * 2.0) / content_w;
    let zy = (viewport.y - pad * 2.0) / content_h;
    let zoom = zx.min(zy).clamp(0.25, 1.15);
    tab.zoom = zoom;

    let scaled_w = content_w * zoom;
    let scaled_h = content_h * zoom;
    tab.canvas_pan = vec2(
        (viewport.x - scaled_w) * 0.5 - min_x * zoom,
        (viewport.y - scaled_h) * 0.5 - min_y * zoom,
    );
}

fn draw_grid_dots(
    painter: &egui::Painter,
    rect: Rect,
    pan: Vec2,
    zoom: f32,
    color: egui::Color32,
) {
    let step = (24.0 * zoom).clamp(12.0, 48.0);
    let offset_x = pan.x.rem_euclid(step);
    let offset_y = pan.y.rem_euclid(step);
    let dot_color = color.gamma_multiply(0.35);
    let mut x = rect.left() + offset_x;
    while x < rect.right() {
        let mut y = rect.top() + offset_y;
        while y < rect.bottom() {
            painter.circle_filled(pos2(x, y), 1.0, dot_color);
            y += step;
        }
        x += step;
    }
}

fn draw_target_marker(
    painter: &egui::Painter,
    end: Pos2,
    dir_to: f32,
    color: egui::Color32,
    zoom: f32,
) {
    // Draw a small arrowhead pointing into the target table card.
    let len = (8.0 * zoom).clamp(5.0, 12.0);
    let spread = (4.5 * zoom).clamp(3.0, 7.0);
    let p1 = pos2(end.x + dir_to * len, end.y - spread);
    let p2 = pos2(end.x + dir_to * len, end.y + spread);
    painter.line_segment([end, p1], Stroke::new(1.6, color));
    painter.line_segment([end, p2], Stroke::new(1.6, color));
}

fn cubic_point(p0: Pos2, p1: Pos2, p2: Pos2, p3: Pos2, t: f32) -> Pos2 {
    let u = 1.0 - t;
    let tt = t * t;
    let uu = u * u;
    let uuu = uu * u;
    let ttt = tt * t;
    pos2(
        uuu * p0.x + 3.0 * uu * t * p1.x + 3.0 * u * tt * p2.x + ttt * p3.x,
        uuu * p0.y + 3.0 * uu * t * p1.y + 3.0 * u * tt * p2.y + ttt * p3.y,
    )
}

fn truncate_text(s: &str, max_chars: f32) -> String {
    let limit = max_chars.max(6.0) as usize;
    if s.chars().count() <= limit {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(limit.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}
