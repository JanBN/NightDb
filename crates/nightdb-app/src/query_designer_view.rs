//! Visual Query Designer tab: diagram canvas, join editor, columns grid, live SQL, and results.

use egui::{
    Align, CornerRadius, CursorIcon, FontId, Frame, Margin, Pos2, Rect, RichText,
    Sense, Stroke, Ui, Vec2, pos2, vec2,
};
use nightdb_core::query_designer::{
    validate_filter_text, DesignerAggregate, DesignerJoinType, DesignerTable, JoinColumnPair,
};
use nightdb_core::sql::{TokenKind, tokenize};
use nightdb_core::model::{DatabaseSchema, DbKind, TableInfo};

use crate::fonts::semibold;
use crate::grid::{Grid, GridOptions, group};
use crate::state::{DesignerDragColumn, DesignerSubTab, QueryDesignerTab, SessionKey};
use crate::theme::{Palette, Radius, TabColor, TextSize};
use crate::widgets::{self, Icon};

pub enum QueryDesignerAction {
    Run(String),
    Cancel,
    OpenSql(String),
    SaveSql(String),
    ShowInspector,
}

pub fn show(
    ui: &mut Ui,
    tab: &mut QueryDesignerTab,
    schema: &DatabaseSchema,
    actions: &mut Vec<QueryDesignerAction>,
) {
    let p = Palette::of(ui);

    // Keyboard shortcuts: Ctrl+Enter / F5 to execute.
    let run_now = ui.input_mut(|i| {
        i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter)
            || i.consume_key(egui::Modifiers::NONE, egui::Key::F5)
    });
    if run_now && tab.running.is_none() {
        let sql = tab.generated_sql();
        if !sql.is_empty() {
            actions.push(QueryDesignerAction::Run(sql));
        }
    }

    // Top toolbar.
    Frame::new()
        .fill(p.panel_bg)
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            toolbar(ui, tab, actions);
        });
    widgets::hline(ui);

    let avail_h = ui.available_height().max(240.0);
    let splitter_h = 6.0_f32;
    let min_top = 100.0_f32;
    let min_bottom = 110.0_f32;
    let max_top = (avail_h - min_bottom - splitter_h).max(min_top);
    let top_h = (avail_h * tab.split_ratio).clamp(min_top, max_top);
    let avail_w = ui.available_width();

    // Top diagram canvas with explicit height so the splitter below is always placed at top_h.
    ui.allocate_ui_with_layout(
        vec2(avail_w, top_h),
        egui::Layout::top_down(Align::Min),
        |ui| {
            ui.set_min_size(vec2(avail_w, top_h));
            ui.set_clip_rect(ui.max_rect());
            diagram_canvas(ui, tab, schema);
        },
    );

    // Explicit draggable horizontal splitter between Diagram and Columns/SQL/Results.
    let (splitter_rect, splitter_resp) =
        ui.allocate_exact_size(vec2(avail_w, splitter_h), Sense::drag());
    if splitter_resp.hovered() || splitter_resp.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
    }
    if splitter_resp.dragged() {
        let new_top = (top_h + splitter_resp.drag_delta().y).clamp(min_top, max_top);
        tab.split_ratio = (new_top / avail_h).clamp(0.15, 0.85);
    }
    let splitter_color = if splitter_resp.hovered() || splitter_resp.dragged() {
        p.accent
    } else {
        p.border
    };
    ui.painter().line_segment(
        [
            pos2(splitter_rect.left(), splitter_rect.center().y),
            pos2(splitter_rect.right(), splitter_rect.center().y),
        ],
        Stroke::new(
            if splitter_resp.hovered() || splitter_resp.dragged() {
                2.0
            } else {
                1.0
            },
            splitter_color,
        ),
    );

    // Bottom pane (Columns / SQL / Results).
    let bottom_rect = ui.available_rect_before_wrap();
    ui.allocate_ui_with_layout(
        bottom_rect.size(),
        egui::Layout::top_down(Align::Min),
        |ui| {
            ui.set_min_size(bottom_rect.size());
            ui.set_clip_rect(ui.max_rect());
            bottom_pane(ui, tab, actions);
        },
    );

    // Modals / Popovers.
    add_table_window(ui, tab, schema);
    alias_editor_window(ui, tab);
    reference_editor_window(ui, tab);
}

fn toolbar(
    ui: &mut Ui,
    tab: &mut QueryDesignerTab,
    actions: &mut Vec<QueryDesignerAction>,
) {
    let p = Palette::of(ui);
    let sql = tab.generated_sql();
    let has_sql = !sql.trim().is_empty();

    ui.horizontal_wrapped(|ui| {
        if tab.running.is_some() {
            if widgets::icon_text_button(ui, Icon::Stop, "Kill", false, None).clicked() {
                actions.push(QueryDesignerAction::Cancel);
            }
        } else {
            let run_btn = ui.add_enabled(
                has_sql,
                egui::Button::new(
                    RichText::new("▶ Execute")
                        .size(TextSize::SM)
                        .color(if has_sql { p.accent_text } else { p.text_dim }),
                )
                .fill(if has_sql { p.accent_fill } else { p.panel_bg }),
            );
            if run_btn.on_hover_text("Execute generated SQL (Ctrl+Enter / F5)").clicked() {
                actions.push(QueryDesignerAction::Run(sql.clone()));
            }
        }

        if ui
            .add_enabled(has_sql, egui::Button::new("Open SQL"))
            .on_hover_text("Open generated SQL in a new SQL Editor tab")
            .clicked()
        {
            actions.push(QueryDesignerAction::OpenSql(sql.clone()));
        }

        if ui
            .add_enabled(has_sql, egui::Button::new("Save SQL"))
            .on_hover_text("Save generated SQL to a .sql file")
            .clicked()
        {
            actions.push(QueryDesignerAction::SaveSql(sql.clone()));
        }

        ui.separator();

        if widgets::icon_text_button(ui, Icon::Plus, "Add table", tab.show_add_table_popup, None)
            .on_hover_text("Pick a table or view from the schema (or drag from sidebar)")
            .clicked()
        {
            tab.show_add_table_popup = !tab.show_add_table_popup;
        }

        if ui
            .add_enabled(
                !tab.designer.tables.is_empty(),
                egui::Button::new("Arrange"),
            )
            .on_hover_text("Auto-arrange tables cleanly")
            .clicked()
        {
            tab.designer.auto_arrange();
            tab.canvas_pan = Vec2::ZERO;
        }

        ui.separator();

        ui.checkbox(&mut tab.designer.settings.is_distinct, "DISTINCT")
            .on_hover_text("SELECT DISTINCT");

        ui.checkbox(&mut tab.designer.settings.show_data_types, "Types")
            .on_hover_text("Show column data types in diagram");

        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            if widgets::icon_button_bordered(ui, widgets::Icon::Plus, "Zoom in", 20.0).clicked() {
                tab.zoom = (tab.zoom + 0.1).min(1.8);
            }
            if ui
                .small_button(format!("{}%", (tab.zoom * 100.0).round() as i32))
                .on_hover_text("Reset zoom & pan")
                .clicked()
            {
                tab.zoom = 1.0;
                tab.canvas_pan = Vec2::ZERO;
            }
            if widgets::icon_button_bordered(ui, widgets::Icon::Minus, "Zoom out", 20.0).clicked() {
                tab.zoom = (tab.zoom - 0.1).max(0.5);
            }
        });
    });
}

fn diagram_canvas(ui: &mut Ui, tab: &mut QueryDesignerTab, schema: &DatabaseSchema) {
    let p = Palette::of(ui);
    let canvas_rect = ui.available_rect_before_wrap();
    let painter = ui.painter_at(canvas_rect);

    // Subtle dot grid background.
    let grid_step = (24.0 * tab.zoom).max(10.0);
    let dot_color = p.border.gamma_multiply(0.45);
    let ox = tab.canvas_pan.x.rem_euclid(grid_step);
    let oy = tab.canvas_pan.y.rem_euclid(grid_step);
    let mut x = canvas_rect.left() + ox;
    while x < canvas_rect.right() {
        let mut y = canvas_rect.top() + oy;
        while y < canvas_rect.bottom() {
            painter.circle_filled(pos2(x, y), 1.0, dot_color);
            y += grid_step;
        }
        x += grid_step;
    }

    // Background interaction for panning and zoom.
    let bg_resp = ui.interact(
        canvas_rect,
        egui::Id::unique(("designer-bg", tab.id)),
        Sense::click_and_drag(),
    );
    if bg_resp.dragged_by(egui::PointerButton::Middle)
        || (bg_resp.dragged_by(egui::PointerButton::Primary) && tab.drag_column.is_none())
    {
        tab.canvas_pan += bg_resp.drag_delta();
    }
    if bg_resp.hovered() {
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        if ui.input(|i| i.modifiers.ctrl) && scroll.abs() > 0.1 {
            let factor = if scroll > 0.0 { 1.08 } else { 0.92 };
            tab.zoom = (tab.zoom * factor).clamp(0.5, 1.8);
        }
    }

    // Handle table drop from sidebar.
    if egui::DragAndDrop::payload::<(SessionKey, TableInfo)>(ui.ctx()).is_some() {
        if canvas_rect.contains(ui.ctx().pointer_interact_pos().unwrap_or_default()) {
            painter.rect_stroke(
                canvas_rect.shrink(2.0),
                Radius::SM,
                Stroke::new(2.0, p.accent),
                egui::StrokeKind::Inside,
            );
            if ui.input(|i| i.pointer.any_released()) {
                if let Some((key, tbl)) = egui::DragAndDrop::take_payload::<(SessionKey, TableInfo)>(ui.ctx())
                    .map(|arc| (*arc).clone())
                {
                    if key == tab.target.key {
                        let drop_pos = ui
                            .ctx()
                            .pointer_interact_pos()
                            .unwrap_or(canvas_rect.center());
                        let world_x = (drop_pos.x - canvas_rect.left() - tab.canvas_pan.x) / tab.zoom;
                        let world_y = (drop_pos.y - canvas_rect.top() - tab.canvas_pan.y) / tab.zoom;
                        tab.designer.add_table(tbl, world_x, world_y);
                    }
                }
            }
        }
    }

    // Empty state hint.
    if tab.designer.tables.is_empty() {
        painter.text(
            canvas_rect.center(),
            egui::Align2::CENTER_CENTER,
            "Drag tables from the sidebar here or click '+ Add table'",
            FontId::proportional(TextSize::MD),
            p.text_dim,
        );
    }

    // Compute screen rects for each table and each column row.
    let zoom = tab.zoom;
    let pan = tab.canvas_pan;
    let to_screen = |wx: f32, wy: f32| -> Pos2 {
        pos2(
            canvas_rect.left() + pan.x + wx * zoom,
            canvas_rect.top() + pan.y + wy * zoom,
        )
    };

    let filter_lc = tab.column_filter.trim().to_ascii_lowercase();
    let table_w = 215.0 * zoom;
    let header_h = 26.0 * zoom;
    let row_h = 21.0 * zoom;
    let pad_b = 6.0 * zoom;

    let mut table_rects: std::collections::HashMap<String, Rect> = std::collections::HashMap::new();
    let mut col_rects: std::collections::HashMap<(String, String), Rect> =
        std::collections::HashMap::new();

    for tbl in &tab.designer.tables {
        let visible_cols: Vec<&str> = tbl
            .table
            .columns
            .iter()
            .filter(|c| filter_lc.is_empty() || c.name.to_ascii_lowercase().contains(&filter_lc))
            .map(|c| c.name.as_str())
            .collect();
        let total_h = header_h + (visible_cols.len().max(1) as f32) * row_h + pad_b;
        let top_left = to_screen(tbl.left, tbl.top);
        let rect = Rect::from_min_size(top_left, vec2(table_w, total_h));
        table_rects.insert(tbl.designer_id.clone(), rect);
        for (idx, col_name) in visible_cols.iter().enumerate() {
            let y = top_left.y + header_h + (idx as f32) * row_h;
            let r = Rect::from_min_size(pos2(top_left.x, y), vec2(table_w, row_h));
            col_rects.insert((tbl.designer_id.clone(), (*col_name).to_string()), r);
        }
    }

    // 1) Draw JOIN reference lines & clickable badges underneath/between tables.
    let mut clicked_ref: Option<String> = None;
    let mut join_badges: Vec<(String, String, Pos2)> = Vec::new();
    for r in &tab.designer.references {
        let Some(&src_tbl_rect) = table_rects.get(&r.source_id) else {
            continue;
        };
        let Some(&dst_tbl_rect) = table_rects.get(&r.target_id) else {
            continue;
        };

        let first_pair = r.columns.first();
        let src_y = first_pair
            .and_then(|p| col_rects.get(&(r.source_id.clone(), p.source.clone())))
            .map_or(src_tbl_rect.center().y, |cr| cr.center().y);
        let dst_y = first_pair
            .and_then(|p| col_rects.get(&(r.target_id.clone(), p.target.clone())))
            .map_or(dst_tbl_rect.center().y, |cr| cr.center().y);

        let src_on_left = src_tbl_rect.center().x <= dst_tbl_rect.center().x;
        let p1 = pos2(
            if src_on_left {
                src_tbl_rect.right()
            } else {
                src_tbl_rect.left()
            },
            src_y,
        );
        let p4 = pos2(
            if src_on_left {
                dst_tbl_rect.left()
            } else {
                dst_tbl_rect.right()
            },
            dst_y,
        );
        let mid_x = (p1.x + p4.x) * 0.5;
        let p2 = pos2(mid_x, p1.y);
        let p3 = pos2(mid_x, p4.y);

        let line_color = if r.join_type.is_exists() {
            p.modified
        } else {
            p.accent
        };
        let stroke = Stroke::new((1.6 * zoom).max(1.2), line_color);
        painter.line_segment([p1, p2], stroke);
        painter.line_segment([p2, p3], stroke);
        painter.line_segment([p3, p4], stroke);

        // Arrowhead pointing into target table.
        let dir = if src_on_left { -1.0 } else { 1.0 };
        let aw = 7.0 * zoom;
        let ah = 4.5 * zoom;
        painter.add(egui::Shape::convex_polygon(
            vec![p4, pos2(p4.x + dir * aw, p4.y - ah), pos2(p4.x + dir * aw, p4.y + ah)],
            line_color,
            Stroke::NONE,
        ));

        let mid_pt = pos2(mid_x, (p1.y + p4.y) * 0.5);
        join_badges.push((r.designer_id.clone(), r.join_type.label().to_string(), mid_pt));
    }

    // 2) Render each table card.
    let mut remove_table_id: Option<String> = None;
    let mut add_refs_for_table: Option<String> = None;
    let mut add_fk_target: Option<(String, nightdb_core::model::ForeignKeyInfo)> = None;
    let mut new_ref: Option<(String, String, String, String)> = None;

    let table_count = tab.designer.tables.len();
    for ti in 0..table_count {
        let designer_id = tab.designer.tables[ti].designer_id.clone();
        let Some(&tbl_rect) = table_rects.get(&designer_id) else {
            continue;
        };
        if !canvas_rect.intersects(tbl_rect.expand(40.0)) {
            continue;
        }

        let header_rect = Rect::from_min_size(tbl_rect.min, vec2(table_w, header_h));
        let accent_tint = tab.designer.tables[ti]
            .color
            .and_then(|c| TabColor::ALL.get(c as usize))
            .and_then(|tc| tc.rgb());

        // Card shadow & body.
        painter.rect(
            tbl_rect,
            Radius::SM,
            p.panel_bg,
            Stroke::new(1.0, p.border),
            egui::StrokeKind::Outside,
        );

        let header_fill = accent_tint.unwrap_or(p.accent_fill.gamma_multiply(0.22));
        painter.rect_filled(
            header_rect,
            CornerRadius {
                nw: 4,
                ne: 4,
                sw: 0,
                se: 0,
            },
            header_fill,
        );

        // Header drag & context menu.
        let hdr_resp = ui.interact(
            header_rect,
            egui::Id::unique(("designer-tbl-hdr", tab.id, &designer_id)),
            Sense::click_and_drag(),
        );
        if hdr_resp.dragged() {
            let delta = hdr_resp.drag_delta() / zoom;
            let tbl = &mut tab.designer.tables[ti];
            tbl.left = (tbl.left + delta.x).max(4.0);
            tbl.top = (tbl.top + delta.y).max(4.0);
        }
        if hdr_resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::Grab);
        }

        let header_title = tab.designer.tables[ti].display_header();
        let close_rect = Rect::from_center_size(
            pos2(header_rect.right() - 12.0 * zoom, header_rect.center().y),
            vec2(16.0 * zoom, 16.0 * zoom),
        );
        let title_clip = Rect::from_min_max(
            pos2(header_rect.left() + 8.0 * zoom, header_rect.top()),
            pos2(close_rect.left() - 4.0, header_rect.bottom()),
        );
        ui.painter_at(title_clip).text(
            pos2(title_clip.left(), header_rect.center().y),
            egui::Align2::LEFT_CENTER,
            &header_title,
            semibold((TextSize::SM * zoom).clamp(9.0, 16.0)),
            p.text,
        );

        let close_resp = ui.interact(
            close_rect,
            egui::Id::unique(("designer-tbl-close", tab.id, &designer_id)),
            Sense::click(),
        );
        painter.text(
            close_rect.center(),
            egui::Align2::CENTER_CENTER,
            "×",
            FontId::proportional((14.0 * zoom).clamp(10.0, 18.0)),
            if close_resp.hovered() { p.deleted } else { p.text_dim },
        );
        if close_resp.clicked() {
            remove_table_id = Some(designer_id.clone());
        }

        hdr_resp.context_menu(|ui| {
            ui.set_min_width(180.0);
            if ui.button("Copy name").clicked() {
                ui.ctx().copy_text(tab.designer.tables[ti].table.display_name());
                ui.close();
            }
            ui.separator();
            if ui.button("Remove table").clicked() {
                remove_table_id = Some(designer_id.clone());
                ui.close();
            }
            ui.separator();
            if ui.button("Set table alias…").clicked() {
                tab.editing_alias_table = Some(designer_id.clone());
                tab.alias_draft = tab.designer.tables[ti].alias.clone().unwrap_or_default();
                ui.close();
            }
            if tab.designer.tables[ti].alias.is_some() && ui.button("Remove alias").clicked() {
                tab.designer.tables[ti].alias = None;
                ui.close();
            }
            if ui.button("Add referenced tables").clicked() {
                add_refs_for_table = Some(designer_id.clone());
                ui.close();
            }
            ui.menu_button("Color", |ui| {
                for (ci, tc) in TabColor::ALL.iter().enumerate() {
                    let label = format!("{tc:?}");
                    if ui.button(label).clicked() {
                        tab.designer.tables[ti].color = if ci == 0 { None } else { Some(ci as u8) };
                        ui.close();
                    }
                }
            });
        });

        // Column rows.
        let columns_snapshot: Vec<_> = tab.designer.tables[ti]
            .table
            .columns
            .iter()
            .filter(|c| filter_lc.is_empty() || c.name.to_ascii_lowercase().contains(&filter_lc))
            .cloned()
            .collect();
        let fks_snapshot = tab.designer.tables[ti].table.foreign_keys.clone();

        for col in columns_snapshot {
            let Some(&row_rect) = col_rects.get(&(designer_id.clone(), col.name.clone())) else {
                continue;
            };
            if !canvas_rect.intersects(row_rect) {
                continue;
            }

            let is_output = tab.designer.is_column_output(&designer_id, &col.name);
            let col_meta = tab.designer.columns.iter().find(|c| {
                !c.is_custom_expression && c.designer_id == designer_id && c.column_name == col.name
            });
            let has_filter = col_meta.is_some_and(|c| !c.filter.trim().is_empty());
            let sort_order = col_meta.map_or(0, |c| c.sort_order);
            let is_grouped = col_meta.is_some_and(|c| c.is_grouped);

            let row_resp = ui.interact(
                row_rect,
                egui::Id::unique(("designer-col-row", tab.id, &designer_id, &col.name)),
                Sense::click_and_drag(),
            );

            let is_drag_src = tab
                .drag_column
                .as_ref()
                .is_some_and(|d| d.designer_id == designer_id && d.column_name == col.name);
            let is_drag_target = tab.drag_column.as_ref().is_some_and(|d| {
                d.designer_id != designer_id
                    && row_rect.contains(ui.ctx().pointer_interact_pos().unwrap_or_default())
            });

            if is_drag_target {
                painter.rect_filled(row_rect, 0.0, p.accent_fill.gamma_multiply(0.28));
            } else if is_drag_src || row_resp.hovered() {
                painter.rect_filled(row_rect, 0.0, p.hover);
            }

            // Checkbox rect.
            let cb_size = (13.0 * zoom).clamp(9.0, 16.0);
            let cb_rect = Rect::from_center_size(
                pos2(row_rect.left() + 14.0 * zoom, row_rect.center().y),
                vec2(cb_size, cb_size),
            );
            let cb_resp = ui.interact(
                cb_rect.expand(3.0),
                egui::Id::unique(("designer-col-cb", tab.id, &designer_id, &col.name)),
                Sense::click(),
            );
            if cb_resp.clicked() {
                tab.designer
                    .set_column_output(&designer_id, &col.name, !is_output);
            }
            painter.rect(
                cb_rect,
                CornerRadius::same(2),
                if is_output { p.accent_fill } else { p.bg },
                Stroke::new(1.0, if is_output { p.accent } else { p.border }),
                egui::StrokeKind::Inside,
            );
            if is_output {
                painter.text(
                    cb_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "✓",
                    FontId::proportional((10.0 * zoom).clamp(8.0, 13.0)),
                    p.accent_text,
                );
            }

            // PK / FK / column icon.
            let fk = fks_snapshot.iter().find(|f| f.from_column == col.name);
            let icon_rect = Rect::from_center_size(
                pos2(cb_rect.right() + 10.0 * zoom, row_rect.center().y),
                vec2(12.0 * zoom, 12.0 * zoom),
            );
            if col.is_primary_key {
                widgets::paint_icon(&painter, icon_rect, Icon::Key, p.modified);
            } else if fk.is_some() {
                widgets::paint_icon(&painter, icon_rect, Icon::Link, p.accent);
            } else {
                painter.circle_filled(icon_rect.center(), 2.2 * zoom, p.text_dim);
            }

            // Column name + optional type + badges.
            let mut label_text = col.name.clone();
            if tab.designer.settings.show_data_types && !col.data_type.is_empty() {
                label_text.push_str(&format!("  {}", col.data_type.to_ascii_lowercase()));
            }
            let badge_space = (if has_filter { 16.0 } else { 0.0 }
                + if sort_order != 0 { 16.0 } else { 0.0 }
                + if is_grouped { 16.0 } else { 0.0 })
                * zoom;
            let text_clip = Rect::from_min_max(
                pos2(icon_rect.right() + 5.0 * zoom, row_rect.top()),
                pos2((row_rect.right() - 6.0 - badge_space).max(icon_rect.right() + 12.0), row_rect.bottom()),
            );
            ui.painter_at(text_clip).text(
                pos2(text_clip.left(), row_rect.center().y),
                egui::Align2::LEFT_CENTER,
                &label_text,
                FontId::proportional((TextSize::SM * zoom).clamp(9.0, 15.0)),
                if col.is_primary_key { p.text } else { p.text_dim },
            );

            // Right-side column badges (filter, sort, group).
            let mut bx = row_rect.right() - 10.0 * zoom;
            if has_filter {
                let r = Rect::from_center_size(
                    pos2(bx, row_rect.center().y),
                    vec2(11.0 * zoom, 11.0 * zoom),
                );
                widgets::paint_icon(&painter, r, Icon::Filter, p.accent);
                bx -= 14.0 * zoom;
            }
            if sort_order != 0 {
                let r = Rect::from_center_size(
                    pos2(bx, row_rect.center().y),
                    vec2(11.0 * zoom, 11.0 * zoom),
                );
                widgets::paint_icon(
                    &painter,
                    r,
                    if sort_order > 0 {
                        Icon::ArrowUp
                    } else {
                        Icon::ArrowDown
                    },
                    p.accent,
                );
                bx -= 14.0 * zoom;
            }
            if is_grouped {
                painter.text(
                    pos2(bx, row_rect.center().y),
                    egui::Align2::CENTER_CENTER,
                    "G",
                    semibold((10.0 * zoom).clamp(8.0, 13.0)),
                    p.modified,
                );
            }

            // Drag column to another column to create JOIN.
            if row_resp.drag_started() {
                tab.drag_column = Some(DesignerDragColumn {
                    designer_id: designer_id.clone(),
                    column_name: col.name.clone(),
                });
            }
            if row_resp.clicked() && !cb_resp.clicked() {
                tab.designer.select_column(&designer_id, &col.name);
            }
            if is_drag_target && ui.input(|i| i.pointer.any_released()) {
                if let Some(src) = tab.drag_column.take() {
                    new_ref = Some((
                        src.designer_id,
                        src.column_name,
                        designer_id.clone(),
                        col.name.clone(),
                    ));
                }
            }

            row_resp.context_menu(|ui| {
                ui.set_min_width(170.0);
                if ui.button("Copy name").clicked() {
                    ui.ctx().copy_text(col.name.clone());
                    ui.close();
                }
                ui.separator();
                if ui.button("Sort ascending").clicked() {
                    tab.designer.set_column_sort(&designer_id, &col.name, 1);
                    ui.close();
                }
                if ui.button("Sort descending").clicked() {
                    tab.designer.set_column_sort(&designer_id, &col.name, -1);
                    ui.close();
                }
                if ui.button("Unsort").clicked() {
                    tab.designer.set_column_sort(&designer_id, &col.name, 0);
                    ui.close();
                }
                if let Some(fk_info) = fk.cloned() {
                    ui.separator();
                    if ui
                        .button(format!("Add referenced table ({})", fk_info.to_table))
                        .clicked()
                    {
                        add_fk_target = Some((designer_id.clone(), fk_info));
                        ui.close();
                    }
                }
            });
        }
    }

    // Draw interactive join pills on top of lines.
    for (ref_id, label, mid_pt) in join_badges {
        let pill_w = (label.len() as f32 * 6.5 + 16.0).max(66.0);
        let pill_rect = Rect::from_center_size(mid_pt, vec2(pill_w, 20.0));
        if !canvas_rect.intersects(pill_rect) {
            continue;
        }
        let resp = ui.interact(
            pill_rect,
            egui::Id::unique(("designer-join-pill", tab.id, &ref_id)),
            Sense::click(),
        );
        let fill = if resp.hovered() { p.hover } else { p.panel_bg };
        painter.rect(
            pill_rect,
            Radius::SM,
            fill,
            Stroke::new(1.0, if resp.hovered() { p.accent } else { p.border }),
            egui::StrokeKind::Inside,
        );
        painter.text(
            pill_rect.center(),
            egui::Align2::CENTER_CENTER,
            &label,
            FontId::proportional(TextSize::XS),
            p.text,
        );
        if resp.clicked() {
            clicked_ref = Some(ref_id);
        }
    }

    // Live drag line while dragging a column to create a JOIN.
    if let Some(src) = &tab.drag_column {
        if let Some(&src_rect) = col_rects.get(&(src.designer_id.clone(), src.column_name.clone())) {
            if let Some(ptr) = ui.ctx().pointer_interact_pos() {
                painter.line_segment(
                    [src_rect.center(), ptr],
                    Stroke::new(2.0, p.accent),
                );
            }
        }
        if ui.input(|i| i.pointer.any_released()) {
            tab.drag_column = None;
        }
    }

    // Apply deferred canvas mutations.
    if let Some(id) = remove_table_id {
        tab.designer.remove_table(&id);
    }
    if let Some((src_id, src_col, dst_id, dst_col)) = new_ref {
        tab.designer
            .create_reference(&src_id, &src_col, &dst_id, &dst_col);
    }
    if let Some(ref_id) = clicked_ref {
        tab.editing_reference = Some(ref_id);
    }
    if let Some(tbl_id) = add_refs_for_table {
        add_referenced_tables_for(tab, schema, &tbl_id);
    }
    if let Some((src_id, fk)) = add_fk_target {
        if let Some(target_tbl) = schema.tables.iter().find(|t| {
            t.name == fk.to_table && (fk.to_schema.is_none() || t.schema == fk.to_schema)
        }) {
            let base = tab
                .designer
                .tables
                .iter()
                .find(|t| t.designer_id == src_id)
                .map_or((40.0, 40.0), |t| (t.left + 290.0, t.top + 30.0));
            let new_id = tab.designer.add_table(target_tbl.clone(), base.0, base.1);
            // Ensure reference exists even if multiple FKs were present.
            if !tab.designer.references.iter().any(|r| {
                (r.source_id == src_id && r.target_id == new_id)
                    || (r.source_id == new_id && r.target_id == src_id)
            }) {
                tab.designer
                    .create_reference(&src_id, &fk.from_column, &new_id, &fk.to_column);
            }
        }
    }

    // Top-right overlay: "Drag & drop column here" + "Filter columns" input.
    let overlay_w = 270.0_f32.min(canvas_rect.width() - 16.0);
    if overlay_w > 120.0 {
        let overlay_rect = Rect::from_min_size(
            pos2(canvas_rect.right() - overlay_w - 8.0, canvas_rect.top() + 8.0),
            vec2(overlay_w, 26.0),
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(overlay_rect), |ui| {
            widgets::filter_text_edit(
                ui,
                &mut tab.column_filter,
                Some(overlay_w),
                |te| te.hint_text("Filter columns…"),
            );
        });
    }
}

fn add_referenced_tables_for(
    tab: &mut QueryDesignerTab,
    schema: &DatabaseSchema,
    designer_id: &str,
) {
    let Some(src) = tab
        .designer
        .tables
        .iter()
        .find(|t| t.designer_id == designer_id)
        .cloned()
    else {
        return;
    };
    let mut offset_y = 0.0_f32;
    for fk in &src.table.foreign_keys {
        let already = tab.designer.tables.iter().any(|t| {
            t.table.name == fk.to_table && (fk.to_schema.is_none() || t.table.schema == fk.to_schema)
        });
        if already {
            continue;
        }
        if let Some(target_tbl) = schema.tables.iter().find(|t| {
            t.name == fk.to_table && (fk.to_schema.is_none() || t.schema == fk.to_schema)
        }) {
            tab.designer
                .add_table(target_tbl.clone(), src.left + 290.0, src.top + offset_y);
            offset_y += 160.0;
        }
    }
}

fn bottom_pane(
    ui: &mut Ui,
    tab: &mut QueryDesignerTab,
    actions: &mut Vec<QueryDesignerAction>,
) {
    let p = Palette::of(ui);
    Frame::new()
        .fill(p.panel_bg)
        .inner_margin(Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let res_label = if tab.results.is_empty() {
                    "Results".to_string()
                } else {
                    format!(
                        "Results ({})",
                        group(tab.results[0].result.rows.len() as u64)
                    )
                };
                let items = [
                    (DesignerSubTab::Columns, "Columns"),
                    (DesignerSubTab::Sql, "SQL"),
                    (DesignerSubTab::Results, res_label.as_str()),
                ];
                if let Some(next) = widgets::segmented(ui, tab.sub_tab, &items) {
                    tab.sub_tab = next;
                }
            });
        });
    widgets::hline(ui);

    match tab.sub_tab {
        DesignerSubTab::Columns => columns_grid(ui, tab),
        DesignerSubTab::Sql => sql_preview_tab(ui, tab),
        DesignerSubTab::Results => results_tab(ui, tab, actions),
    }
}

fn columns_grid(ui: &mut Ui, tab: &mut QueryDesignerTab) {
    let p = Palette::of(ui);
    let extra_filters = tab.designer.settings.additional_filter_count;
    let is_grouped = tab
        .designer
        .columns
        .iter()
        .any(|c| c.is_grouped || c.aggregate != DesignerAggregate::None);

    let table_names: std::collections::HashMap<String, String> = tab
        .designer
        .tables
        .iter()
        .map(|t| (t.designer_id.clone(), t.display_header()))
        .collect();

    egui::ScrollArea::both()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            Frame::new()
                .inner_margin(Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    egui::Grid::new(egui::Id::unique(("designer-cols-grid", tab.id)))
                        .striped(true)
                        .min_col_width(48.0)
                        .spacing(vec2(8.0, 4.0))
                        .show(ui, |ui| {
                            // Header row.
                            for hdr in [
                                "Column/Expression",
                                "Table",
                                "Output",
                                "Alias",
                                "Group by",
                                "Aggregate",
                                "Sort order",
                                "Filter",
                            ] {
                                ui.label(RichText::new(hdr).font(semibold(TextSize::SM)));
                            }
                            if is_grouped {
                                ui.label(RichText::new("Group filter").font(semibold(TextSize::SM)));
                            }
                            for idx in 0..extra_filters {
                                ui.label(
                                    RichText::new(format!("Filter (OR {})", idx + 1))
                                        .font(semibold(TextSize::SM)),
                                );
                            }
                            ui.label("");
                            ui.end_row();

                            let mut remove_idx: Option<usize> = None;
                            let mut swap_indices: Option<(usize, usize)> = None;
                            let col_len = tab.designer.columns.len();

                            for i in 0..col_len {
                                let col = &mut tab.designer.columns[i];
                                if col.additional_filters.len() < extra_filters {
                                    col.additional_filters.resize(extra_filters, String::new());
                                }

                                // Column / Expression
                                if col.is_custom_expression {
                                    widgets::clearable_text_edit(
                                        ui,
                                        &mut col.custom_expression,
                                        Some(150.0),
                                        |te| te.hint_text("e.g. COUNT(*) or a + b"),
                                    );
                                } else {
                                    ui.label(&col.column_name);
                                }

                                // Table
                                if col.is_custom_expression {
                                    ui.label(RichText::new("(expression)").color(p.text_dim));
                                } else {
                                    let tname = table_names
                                        .get(&col.designer_id)
                                        .map(String::as_str)
                                        .unwrap_or("?");
                                    ui.label(RichText::new(tname).color(p.text_dim));
                                }

                                // Output
                                ui.checkbox(&mut col.is_output, "");

                                // Alias
                                widgets::clearable_text_edit(
                                    ui,
                                    &mut col.alias,
                                    Some(90.0),
                                    |te| te,
                                );

                                // Group by
                                ui.checkbox(&mut col.is_grouped, "");

                                // Aggregate
                                egui::ComboBox::from_id_salt(("agg", tab.id, i))
                                    .selected_text(col.aggregate.label())
                                    .width(105.0)
                                    .show_ui(ui, |ui| {
                                        for &agg in DesignerAggregate::ALL {
                                            ui.selectable_value(
                                                &mut col.aggregate,
                                                agg,
                                                agg.label(),
                                            );
                                        }
                                    });

                                // Sort order
                                let sort_label = match col.sort_order {
                                    0 => "None".to_string(),
                                    n if n > 0 => format!("ASC ({n})"),
                                    n => format!("DESC ({})", -n),
                                };
                                egui::ComboBox::from_id_salt(("sort", tab.id, i))
                                    .selected_text(sort_label)
                                    .width(90.0)
                                    .show_ui(ui, |ui| {
                                        if ui.selectable_label(col.sort_order == 0, "None").clicked() {
                                            col.sort_order = 0;
                                        }
                                        if ui.selectable_label(col.sort_order > 0, "ASC").clicked() {
                                            col.sort_order = (i as i32) + 1;
                                        }
                                        if ui.selectable_label(col.sort_order < 0, "DESC").clicked() {
                                            col.sort_order = -((i as i32) + 1);
                                        }
                                    });

                                // Filter (with live validation)
                                filter_cell(ui, &mut col.filter, "Filter…");

                                // Group filter (HAVING)
                                if is_grouped {
                                    filter_cell(ui, &mut col.group_filter, "HAVING…");
                                }

                                // Additional OR filters
                                for f in col.additional_filters.iter_mut().take(extra_filters) {
                                    filter_cell(ui, f, "OR…");
                                }

                                // Row actions: delete, move up, move down
                                ui.horizontal(|ui| {
                                    if widgets::icon_button(ui, widgets::Icon::Trash, "Remove row")
                                        .clicked()
                                    {
                                        remove_idx = Some(i);
                                    }
                                    if ui
                                        .add_enabled_ui(i > 0, |ui| {
                                            widgets::icon_button_bordered(
                                                ui,
                                                widgets::Icon::ArrowUp,
                                                "Move up",
                                                20.0,
                                            )
                                        })
                                        .inner
                                        .clicked()
                                    {
                                        swap_indices = Some((i, i - 1));
                                    }
                                    if ui
                                        .add_enabled_ui(i + 1 < col_len, |ui| {
                                            widgets::icon_button_bordered(
                                                ui,
                                                widgets::Icon::ArrowDown,
                                                "Move down",
                                                20.0,
                                            )
                                        })
                                        .inner
                                        .clicked()
                                    {
                                        swap_indices = Some((i, i + 1));
                                    }
                                });

                                ui.end_row();
                            }

                            if let Some(idx) = remove_idx {
                                tab.designer.columns.remove(idx);
                            } else if let Some((a, b)) = swap_indices {
                                tab.designer.columns.swap(a, b);
                            }
                        });

                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if widgets::primary_button(ui, Some(Icon::Plus), "Add custom expression")
                            .clicked()
                        {
                            tab.designer.add_custom_expression();
                        }
                        if widgets::primary_button(ui, Some(Icon::Filter), "Add OR condition")
                            .clicked()
                        {
                            tab.designer.add_or_condition();
                        }
                    });
                });
        });
}

fn filter_cell(ui: &mut Ui, value: &mut String, hint: &str) {
    let p = Palette::of(ui);
    let err = if value.trim().is_empty() {
        None
    } else {
        validate_filter_text(value).err()
    };
    let resp = widgets::clearable_text_edit(ui, value, Some(110.0), |te| {
        let mut te = te.hint_text(hint);
        if err.is_some() {
            te = te.text_color(p.deleted);
        }
        te
    });
    if let Some(e) = err {
        resp.on_hover_text(format!("Filter syntax error: {e}"));
    }
}

fn sql_preview_tab(ui: &mut Ui, tab: &QueryDesignerTab) {
    let p = Palette::of(ui);
    let sql = tab.generated_sql();
    Frame::new()
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Generated SQL").font(semibold(TextSize::SM)));
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Copy SQL").clicked() && !sql.is_empty() {
                        ui.ctx().copy_text(sql.clone());
                    }
                });
            });
            ui.add_space(6.0);
            egui::ScrollArea::both()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if sql.is_empty() {
                        ui.label(
                            RichText::new("Add at least one table to generate SQL.")
                                .color(p.text_dim),
                        );
                    } else {
                        let job = highlight_sql_job(&sql, tab.target.kind, &p);
                        ui.add(egui::Label::new(job).selectable(true));
                    }
                });
        });
}

fn highlight_sql_job(sql: &str, kind: DbKind, p: &Palette) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    let font = FontId::monospace(TextSize::SM);
    for (tok, range) in tokenize(sql, kind) {
        let color = match tok {
            TokenKind::Keyword => p.accent,
            TokenKind::String => p.modified,
            TokenKind::Number => p.added,
            TokenKind::Comment => p.text_dim,
            _ => p.text,
        };
        job.append(
            &sql[range],
            0.0,
            egui::TextFormat {
                font_id: font.clone(),
                color,
                ..Default::default()
            },
        );
    }
    job
}

fn results_tab(
    ui: &mut Ui,
    tab: &mut QueryDesignerTab,
    actions: &mut Vec<QueryDesignerAction>,
) {
    let p = Palette::of(ui);
    if tab.results.is_empty() && tab.messages.is_empty() {
        ui.centered_and_justified(|ui| {
            ui.label(
                RichText::new(if tab.running.is_some() {
                    "Running…"
                } else {
                    "Click 'Execute' (or press Ctrl+Enter) to run the designed query"
                })
                .color(p.text_dim),
            );
        });
        return;
    }

    let mut labels: Vec<(usize, String)> = tab
        .results
        .iter()
        .enumerate()
        .map(|(i, r)| {
            (
                i,
                format!("Result {} · {}", i + 1, group(r.result.rows.len() as u64)),
            )
        })
        .collect();
    labels.push((tab.results.len(), "Messages".to_string()));
    tab.active_result = tab.active_result.min(tab.results.len());

    Frame::new()
        .fill(p.panel_bg)
        .inner_margin(Margin::symmetric(10, 4))
        .show(ui, |ui| {
            let items: Vec<(usize, &str)> = labels.iter().map(|(i, s)| (*i, s.as_str())).collect();
            if let Some(i) = widgets::segmented(ui, tab.active_result, &items) {
                tab.active_result = i;
            }
        });
    widgets::hline(ui);

    let index = tab.active_result;
    if index >= tab.results.len() {
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                Frame::new()
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        for (error, text) in &tab.messages {
                            let color = if *error { p.deleted } else { p.text };
                            ui.add(
                                egui::Label::new(RichText::new(text).monospace().color(color))
                                    .selectable(true)
                                    .wrap(),
                            );
                        }
                    });
            });
        return;
    }

    let kind = tab.target.kind;
    let tab_id = tab.id;
    let set = &mut tab.results[index];
    let mut grid = std::mem::take(&mut set.grid);
    let mut filters = std::mem::take(&mut set.filters);
    let sorts = set.sorts.clone();
    let events = Grid {
        id: egui::Id::unique(("designer-result-grid", tab_id, index)),
        model: &*set,
        state: &mut grid,
        filters: Some(&mut filters),
        options: GridOptions {
            sorts: &sorts,
            kind: Some(kind),
            table_name: "result",
            ..Default::default()
        },
    }
    .show(ui);
    set.grid = grid;
    set.filters = filters;
    for event in events {
        if let crate::grid::GridEvent::OpenInspector = event {
            actions.push(QueryDesignerAction::ShowInspector);
        }
    }
}

fn add_table_window(ui: &mut Ui, tab: &mut QueryDesignerTab, schema: &DatabaseSchema) {
    if !tab.show_add_table_popup {
        return;
    }
    let mut open = tab.show_add_table_popup;
    egui::Window::new("Add Table / View")
        .id(egui::Id::unique(("designer-add-table", tab.id)))
        .open(&mut open)
        .resizable(true)
        .default_size(vec2(300.0, 360.0))
        .show(ui.ctx(), |ui| {
            widgets::filter_text_edit(
                ui,
                &mut tab.add_table_search,
                Some(f32::INFINITY),
                |te| te.hint_text("Search tables & views…"),
            );
            ui.add_space(6.0);
            let q = tab.add_table_search.trim().to_ascii_lowercase();
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for tbl in &schema.tables {
                        let name = tbl.display_name();
                        if !q.is_empty() && !name.to_ascii_lowercase().contains(&q) {
                            continue;
                        }
                        if ui.button(&name).clicked() {
                            let n = tab.designer.tables.len() as f32;
                            let x = 32.0 + (n % 3.0) * 260.0;
                            let y = 32.0 + (n / 3.0).floor() * 200.0;
                            tab.designer.add_table(tbl.clone(), x, y);
                        }
                    }
                });
        });
    tab.show_add_table_popup = open;
}

fn alias_editor_window(ui: &mut Ui, tab: &mut QueryDesignerTab) {
    let Some(target_id) = tab.editing_alias_table.clone() else {
        return;
    };
    let mut open = true;
    let mut close_now = false;
    egui::Window::new("Set Table Alias")
        .id(egui::Id::unique(("designer-alias", tab.id)))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .show(ui.ctx(), |ui| {
            ui.label("Alias:");
            let resp = widgets::clearable_text_edit(ui, &mut tab.alias_draft, None, |te| te);
            let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button("Apply").clicked() || enter {
                    if let Some(tbl) = tab
                        .designer
                        .tables
                        .iter_mut()
                        .find(|t| t.designer_id == target_id)
                    {
                        let trimmed = tab.alias_draft.trim().to_string();
                        tbl.alias = if trimmed.is_empty() { None } else { Some(trimmed) };
                    }
                    close_now = true;
                }
                if ui.button("Cancel").clicked() {
                    close_now = true;
                }
            });
        });
    if !open || close_now {
        tab.editing_alias_table = None;
    }
}

fn reference_editor_window(ui: &mut Ui, tab: &mut QueryDesignerTab) {
    let Some(ref_id) = tab.editing_reference.clone() else {
        return;
    };
    let Some(ref_idx) = tab
        .designer
        .references
        .iter()
        .position(|r| r.designer_id == ref_id)
    else {
        tab.editing_reference = None;
        return;
    };

    let src_id = tab.designer.references[ref_idx].source_id.clone();
    let dst_id = tab.designer.references[ref_idx].target_id.clone();
    let src_cols: Vec<String> = tab
        .designer
        .tables
        .iter()
        .find(|t| t.designer_id == src_id)
        .map(|t| t.table.columns.iter().map(|c| c.name.clone()).collect())
        .unwrap_or_default();
    let dst_cols: Vec<String> = tab
        .designer
        .tables
        .iter()
        .find(|t| t.designer_id == dst_id)
        .map(|t| t.table.columns.iter().map(|c| c.name.clone()).collect())
        .unwrap_or_default();
    let src_name = tab
        .designer
        .tables
        .iter()
        .find(|t| t.designer_id == src_id)
        .map_or_else(|| "Source".to_string(), DesignerTable::display_header);
    let dst_name = tab
        .designer
        .tables
        .iter()
        .find(|t| t.designer_id == dst_id)
        .map_or_else(|| "Target".to_string(), DesignerTable::display_header);

    let mut open = true;
    let mut delete_ref = false;
    egui::Window::new("Edit Join")
        .id(egui::Id::unique(("designer-join-edit", tab.id)))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .show(ui.ctx(), |ui| {
            let reference = &mut tab.designer.references[ref_idx];
            ui.label(RichText::new(format!("{src_name}  →  {dst_name}")).font(semibold(TextSize::SM)));
            ui.add_space(6.0);
            egui::ComboBox::from_label("Join type")
                .selected_text(reference.join_type.label())
                .show_ui(ui, |ui| {
                    for &jt in DesignerJoinType::ALL {
                        ui.selectable_value(&mut reference.join_type, jt, jt.label());
                    }
                });
            ui.add_space(8.0);
            ui.label(RichText::new("Join columns:").font(semibold(TextSize::XS)));
            let mut remove_pair: Option<usize> = None;
            for (pi, pair) in reference.columns.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt(("j-src", pi))
                        .selected_text(&pair.source)
                        .width(120.0)
                        .show_ui(ui, |ui| {
                            for c in &src_cols {
                                ui.selectable_value(&mut pair.source, c.clone(), c);
                            }
                        });
                    ui.label("=");
                    egui::ComboBox::from_id_salt(("j-dst", pi))
                        .selected_text(&pair.target)
                        .width(120.0)
                        .show_ui(ui, |ui| {
                            for c in &dst_cols {
                                ui.selectable_value(&mut pair.target, c.clone(), c);
                            }
                        });
                    if widgets::icon_button(ui, widgets::Icon::Trash, "Remove column pair").clicked()
                    {
                        remove_pair = Some(pi);
                    }
                });
            }
            if let Some(pi) = remove_pair {
                reference.columns.remove(pi);
            }
            if ui.button("+ Add column pair").clicked() {
                if let (Some(s), Some(d)) = (src_cols.first(), dst_cols.first()) {
                    reference.columns.push(JoinColumnPair {
                        source: s.clone(),
                        target: d.clone(),
                    });
                }
            }
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Delete Join").clicked() {
                    delete_ref = true;
                }
                if ui.button("Done").clicked() {
                    tab.editing_reference = None;
                }
            });
        });

    if delete_ref {
        tab.designer.references.remove(ref_idx);
        tab.editing_reference = None;
    } else if !open {
        tab.editing_reference = None;
    }
}
