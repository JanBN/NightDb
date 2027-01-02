//! Secondary sidebar of a table tab: columns, filters and references.
use egui::{Align2, FontId, Frame, Id, Margin, RichText, Sense, Ui, pos2, vec2};
use nightdb_core::model::{ColumnInfo, TableInfo};
use nightdb_core::table_join::expandable_fk;

use crate::fonts::semibold;
use crate::state::{DetailLink, TableTab};
use crate::table_view::{Relations, TableAction, apply_filters};
use crate::theme::{FILTER_ACTIVE, Palette, Radius, Space, TextSize};
use crate::widgets::{self, Icon};

const HEADER_H: f32 = 28.0;
const ROW_H: f32 = 22.0;

pub struct TablePanel {
    pub columns_open: bool,
    pub filters_open: bool,
    pub references_open: bool,
    pub search: String,
    /// Column being dragged in the columns list.
    drag: Option<usize>,
}

impl Default for TablePanel {
    fn default() -> Self {
        Self {
            columns_open: true,
            filters_open: true,
            references_open: true,
            search: String::new(),
            drag: None,
        }
    }
}

/// Clickable section title; returns true when it was toggled.
fn header(ui: &mut Ui, title: &str, count: usize, open: bool) -> bool {
    let p = Palette::of(ui);
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), HEADER_H), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, title));
    let fill = if response.hovered() {
        p.hover
    } else {
        p.control
    };
    ui.painter().rect_filled(rect, 0.0, fill);
    let chevron = egui::Rect::from_center_size(
        pos2(rect.left() + 12.0, rect.center().y),
        vec2(14.0, 14.0),
    );
    let icon = if open {
        Icon::ChevronDown
    } else {
        Icon::ChevronRight
    };
    widgets::paint_icon(ui.painter(), chevron, icon, p.text_dim);
    ui.painter().text(
        pos2(rect.left() + 24.0, rect.center().y),
        Align2::LEFT_CENTER,
        title,
        semibold(TextSize::XS),
        p.text,
    );
    if count > 0 {
        ui.painter().text(
            pos2(rect.right() - 10.0, rect.center().y),
            Align2::RIGHT_CENTER,
            count.to_string(),
            FontId::proportional(TextSize::XS),
            p.text_dim,
        );
    }
    response.clicked()
}

fn body(ui: &mut Ui, contents: impl FnOnce(&mut Ui)) {
    Frame::new()
        .inner_margin(Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(Space::XS, Space::XS);
            contents(ui);
        });
}

pub fn show(
    ui: &mut Ui,
    tab: &mut TableTab,
    relations: &Relations,
    schema_tables: &[TableInfo],
    actions: &mut Vec<TableAction>,
) {
    let mut state = std::mem::take(&mut tab.panel);
    let p = Palette::of(ui);
    let height = ui.available_height();
    let plain = || Frame::new().fill(p.panel_bg);
    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

    let min_filters = if state.filters_open {
        HEADER_H + 24.0
    } else {
        HEADER_H
    };
    let min_refs = if state.references_open {
        (HEADER_H + 28.0).min((height * 0.30).max(HEADER_H))
    } else {
        HEADER_H
    };
    let min_cols = if state.columns_open {
        (HEADER_H + 32.0).min((height * 0.40).max(HEADER_H))
    } else {
        HEADER_H
    };
    let max_cols = (height - min_refs - min_filters).max(min_cols);
    let max_refs = (height * 0.6)
        .max(min_refs)
        .min((height - min_cols - min_filters).max(min_refs));

    // Columns on top, references at the bottom, filters take what is left.
    let columns_id = Id::unique(("panel-columns", tab.id, state.columns_open));
    let columns = egui::Panel::top(columns_id).frame(plain());
    let columns = if state.columns_open {
        columns
            .resizable(true)
            .default_size((height * 0.48).clamp(min_cols, max_cols))
            .size_range(min_cols..=max_cols)
    } else {
        columns.resizable(false).exact_size(HEADER_H)
    };
    columns.show(ui, |ui| {
        if header(ui, "COLUMNS", tab.columns.len(), state.columns_open) {
            state.columns_open = !state.columns_open;
        }
        if state.columns_open {
            body(ui, |ui| columns_section(ui, &mut state, tab, schema_tables, actions));
        }
    });

    let references_id = Id::unique(("panel-references", tab.id, state.references_open));
    let references = egui::Panel::bottom(references_id).frame(plain());
    let references = if state.references_open {
        references
            .resizable(true)
            .default_size((height * 0.24).clamp(min_refs, max_refs))
            .size_range(min_refs..=max_refs)
    } else {
        references.resizable(false).exact_size(HEADER_H)
    };
    references.show(ui, |ui| {
        if header(ui, "REFERENCES", relations.links.len(), state.references_open) {
            state.references_open = !state.references_open;
        }
        if state.references_open {
            references_section(ui, tab, relations, actions);
        }
    });

    egui::CentralPanel::default()
        .frame(plain())
        .show(ui, |ui| {
            let active = filtered_columns(tab).len();
            if header(ui, "FILTERS", active, state.filters_open) {
                state.filters_open = !state.filters_open;
            }
            if state.filters_open {
                filters_section(ui, tab, actions);
            }
        });
    tab.panel = state;
}

fn columns_section(
    ui: &mut Ui,
    state: &mut TablePanel,
    tab: &mut TableTab,
    schema: &[TableInfo],
    actions: &mut Vec<TableAction>,
) {
    let p = Palette::of(ui);
    widgets::filter_text_edit(ui, &mut state.search, Some(f32::INFINITY), |te| {
        te.hint_text("Search columns…")
    });
    ui.horizontal(|ui| {
        if ui.small_button("Show all").clicked() {
            tab.grid.hidden.iter_mut().for_each(|h| *h = false);
        }
        if ui.small_button("Hide all").clicked() {
            tab.grid.hidden.iter_mut().for_each(|h| *h = true);
            if let Some(first) = tab.grid.hidden.first_mut() {
                *first = false;
            }
        }
        if ui.small_button("Reset").on_hover_text("Restore order, widths and visibility").clicked()
        {
            tab.grid.reset_layout();
            if !tab.ref_added.is_empty() {
                tab.set_ref_added(Vec::new(), schema);
                tab.expanded_refs.clear();
                actions.push(TableAction::Reload { tab_id: tab.id });
            }
        }
    });
    let needle = state.search.to_lowercase();
    let rows = column_rows(tab, schema, &needle);
    let order: Vec<usize> = rows
        .iter()
        .filter_map(|row| match row {
            ColRow::Base { col } => Some(*col),
            ColRow::Ref { .. } => None,
        })
        .collect();
    ui.spacing_mut().interact_size.y = ROW_H;
    ui.spacing_mut().item_spacing.y = 0.0;
    let pointer = ui.input(|i| i.pointer.latest_pos());
    // Where the dragged columns would land: (column to put them before, line y).
    let mut drop_at: Option<(Option<usize>, f32)> = None;
    let list = egui::ScrollArea::vertical()
        .id_salt(("cols-scroll", tab.id))
        .auto_shrink([false, false])
        .show_rows(ui, ROW_H, rows.len(), |ui, range| {
            for row in &rows[range] {
                let rect = match row {
                    ColRow::Base { col } => column_row(ui, p, state, tab, schema, *col, &order),
                    ColRow::Ref {
                        unique,
                        depth,
                        column,
                        expandable,
                    } => ref_row(
                        ui, p, tab, schema, unique, *depth, column, *expandable, actions,
                    ),
                };
                if state.drag.is_some()
                    && let ColRow::Base { col } = row
                    && let Some(at) = pointer
                    && rect.y_range().contains(at.y)
                    && ui.clip_rect().contains(at)
                {
                    drop_at = Some(if at.y < rect.center().y {
                        (Some(*col), rect.top())
                    } else {
                        let full = tab.grid.ordered();
                        let next = full.iter().position(|&c| c == *col).map(|i| i + 1);
                        (next.and_then(|i| full.get(i).copied()), rect.bottom())
                    });
                }
            }
            // Auto-scroll while dragging near the edges.
            if state.drag.is_some()
                && let Some(at) = pointer
            {
                let view = ui.clip_rect();
                if at.y > view.bottom() - 16.0 {
                    ui.scroll_with_delta(vec2(0.0, -8.0));
                    ui.ctx().request_repaint();
                } else if at.y < view.top() + 16.0 {
                    ui.scroll_with_delta(vec2(0.0, 8.0));
                    ui.ctx().request_repaint();
                }
            }
        });
    let Some(drag) = state.drag else {
        return;
    };
    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
    let moving = tab.grid.targets(drag, &order);
    if let Some((_, y)) = drop_at {
        ui.painter().with_clip_rect(list.inner_rect).hline(
            list.inner_rect.x_range(),
            y,
            egui::Stroke::new(2.0, p.accent),
        );
    }
    if ui.input(|i| !i.pointer.primary_down()) {
        if let Some((before, _)) = drop_at {
            tab.grid.move_columns(&moving, before);
        }
        state.drag = None;
    }
}

enum ColRow {
    Base { col: usize },
    Ref {
        unique: String,
        depth: usize,
        column: ColumnInfo,
        expandable: bool,
    },
}

fn column_rows(tab: &TableTab, schema: &[TableInfo], needle: &str) -> Vec<ColRow> {
    let mut order = tab.grid.ordered().to_vec();
    let base_len = tab.table.columns.len();
    if order.len() != tab.columns.len() {
        order = (0..tab.columns.len().max(base_len)).collect();
    }
    // The tree lists table columns; added related columns sit under their foreign key.
    order.retain(|&c| c < base_len);
    if order.len() != base_len {
        order = (0..base_len).collect();
    }
    let mut rows = Vec::new();
    let path = vec![(tab.table.schema.clone(), tab.table.name.clone())];
    for col in order {
        let Some(column) = tab.table.columns.get(col) else {
            continue;
        };
        let unique = column.name.clone();
        let kids = child_rows(tab, schema, &tab.table, &path, &unique, 1, needle);
        let self_hit = needle.is_empty() || column.name.to_lowercase().contains(needle);
        if self_hit || !kids.is_empty() {
            rows.push(ColRow::Base { col });
            if tab.expanded_refs.contains(&unique) || (!needle.is_empty() && !kids.is_empty()) {
                rows.extend(kids);
            }
        }
    }
    rows
}

fn child_rows(
    tab: &TableTab,
    schema: &[TableInfo],
    table: &TableInfo,
    path: &[(Option<String>, String)],
    prefix: &str,
    depth: usize,
    needle: &str,
) -> Vec<ColRow> {
    let fk_col = prefix.rsplit('.').next().unwrap_or(prefix);
    let Some((_, target)) = expandable_fk(table, schema, fk_col, path) else {
        return Vec::new();
    };
    let mut next_path = path.to_vec();
    next_path.push((target.schema.clone(), target.name.clone()));
    let mut rows = Vec::new();
    for column in &target.columns {
        let unique = format!("{prefix}.{}", column.name);
        let expandable = expandable_fk(&target, schema, &column.name, &next_path).is_some();
        let kids = if expandable {
            child_rows(tab, schema, &target, &next_path, &unique, depth + 1, needle)
        } else {
            Vec::new()
        };
        let hit = needle.is_empty()
            || unique.to_lowercase().contains(needle)
            || column.name.to_lowercase().contains(needle);
        if hit || !kids.is_empty() {
            rows.push(ColRow::Ref {
                unique: unique.clone(),
                depth,
                column: column.clone(),
                expandable,
            });
            if expandable && (tab.expanded_refs.contains(&unique) || (!needle.is_empty() && !kids.is_empty()))
            {
                rows.extend(kids);
            }
        }
    }
    rows
}

/// One line of the columns list: click selects (Ctrl/Shift for more), drag reorders,
/// and the checkbox or context menu shows/hides every selected column.
fn column_row(
    ui: &mut Ui,
    p: Palette,
    state: &mut TablePanel,
    tab: &mut TableTab,
    schema: &[TableInfo],
    col: usize,
    list: &[usize],
) -> egui::Rect {
    let column = &tab.table.columns[col];
    let name = column.name.clone();
    let data_type = column.data_type.to_lowercase();
    let is_key = column.is_primary_key;
    let path = [(tab.table.schema.clone(), tab.table.name.clone())];
    let expandable = expandable_fk(&tab.table, schema, &name, &path).is_some();
    let expanded = tab.expanded_refs.contains(&name);
    let is_reference = expandable
        || tab
            .table
            .foreign_keys
            .iter()
            .any(|f| f.from_column == name);
    let grid_col = tab.columns.iter().position(|c| c.name == name).unwrap_or(col);
    let row = egui::Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), ROW_H));
    // The whole line selects and drags; the checkbox and filter button sit on top of it.
    let response = ui.interact(row, ui.scope_id().with(("col-row", col)), Sense::click_and_drag());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
    if tab.grid.is_picked(grid_col) {
        ui.painter().rect_filled(row, Radius::SM, p.selected);
    } else if state.drag.is_none() && ui.rect_contains_pointer(row) {
        ui.painter().rect_filled(row, Radius::SM, p.hover);
    }
    ui.horizontal(|ui| {
        ui.set_height(ROW_H);
        // Selectable text would swallow the clicks meant for the row.
        ui.style_mut().interaction.selectable_labels = false;
        expand_button(ui, p, expandable, expanded, &name, &mut tab.expanded_refs);
        let mut shown = !tab.grid.hidden.get(grid_col).copied().unwrap_or(false);
        if ui.checkbox(&mut shown, "").changed() {
            let targets = tab.grid.targets(grid_col, list);
            tab.grid.set_hidden(&targets, !shown);
        }
        let (icon, _) = ui.allocate_exact_size(vec2(14.0, ROW_H), Sense::hover());
        if is_key {
            widgets::paint_icon(ui.painter(), icon, Icon::Key, p.modified);
        } else if is_reference {
            widgets::paint_icon(ui.painter(), icon, Icon::Link, p.accent);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::icon_button(ui, Icon::Filter, "Filter by this column").clicked()
                && !tab.panel_filters.contains(&name)
            {
                tab.panel_filters.push(name.clone());
            }
            ui.label(
                RichText::new(data_type)
                    .size(TextSize::XS)
                    .color(p.text_dim),
            );
            let (rect, _) = ui.allocate_exact_size(
                vec2(ui.available_width().max(0.0), ROW_H),
                Sense::hover(),
            );
            let color = if shown { p.text } else { p.text_dim };
            ui.painter().with_clip_rect(rect.intersect(ui.clip_rect())).text(
                pos2(rect.left(), rect.center().y),
                Align2::LEFT_CENTER,
                &name,
                FontId::proportional(TextSize::SM),
                color,
            );
        });
    });
    let shown = !tab.grid.hidden.get(grid_col).copied().unwrap_or(false);
    if response.clicked() {
        let m = ui.input(|i| i.modifiers);
        if m.command || m.shift {
            tab.grid.pick(grid_col, m.command, m.shift, list);
        } else {
            tab.grid.pick_only(grid_col);
            if shown {
                tab.grid.reveal_column(grid_col);
            }
        }
    }
    if response.drag_started_by(egui::PointerButton::Primary) {
        if !tab.grid.is_picked(grid_col) {
            tab.grid.pick_only(grid_col);
        }
        state.drag = Some(grid_col);
    }
    if response.secondary_clicked() && !tab.grid.is_picked(grid_col) {
        tab.grid.pick_only(grid_col);
    }
    response.context_menu(|ui| {
        let targets = tab.grid.targets(grid_col, list);
        let count = match targets.len() {
            1 => "column".to_string(),
            n => format!("{n} columns"),
        };
        for (verb, hidden) in [("Show", false), ("Hide", true)] {
            if ui.button(format!("{verb} {count}")).clicked() {
                tab.grid.set_hidden(&targets, hidden);
                ui.close();
            }
        }
        ui.separator();
        let label = if targets.len() > 1 { "Copy names" } else { "Copy name" };
        if ui.button(label).clicked() {
            let names: Vec<&str> = targets
                .iter()
                .filter_map(|&c| tab.columns.get(c))
                .map(|c| c.name.as_str())
                .collect();
            ui.ctx().copy_text(names.join(", "));
            ui.close();
        }
    });
    if state.drag.is_none() {
        response.on_hover_text(
            "Click: scroll to column · Ctrl/Shift+click: select · Drag: move",
        );
    }
    row
}

fn expand_button(
    ui: &mut Ui,
    p: Palette,
    expandable: bool,
    expanded: bool,
    unique: &str,
    expanded_refs: &mut std::collections::BTreeSet<String>,
) {
    let (rect, response) = ui.allocate_exact_size(vec2(14.0, ROW_H), Sense::click());
    if !expandable {
        return;
    }
    let label = if expanded {
        format!("Collapse {unique}")
    } else {
        format!("Expand {unique}")
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
    let icon = if expanded { Icon::Minus } else { Icon::Plus };
    let color = if response.hovered() { p.text } else { p.text_dim };
    widgets::paint_icon(
        ui.painter(),
        egui::Rect::from_center_size(rect.center(), vec2(12.0, 12.0)),
        icon,
        color,
    );
    if response.clicked() {
        if expanded {
            expanded_refs.remove(unique);
        } else {
            expanded_refs.insert(unique.to_string());
        }
    }
    response.on_hover_text(if expanded {
        "Hide related columns"
    } else {
        "Show columns of the referenced table"
    });
}

fn ref_row(
    ui: &mut Ui,
    p: Palette,
    tab: &mut TableTab,
    schema: &[TableInfo],
    unique: &str,
    depth: usize,
    column: &ColumnInfo,
    expandable: bool,
    actions: &mut Vec<TableAction>,
) -> egui::Rect {
    let row = egui::Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), ROW_H));
    let response = ui.interact(row, ui.scope_id().with(("ref-row", unique)), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, unique));
    if ui.rect_contains_pointer(row) {
        ui.painter().rect_filled(row, Radius::SM, p.hover);
    }
    let expanded = tab.expanded_refs.contains(unique);
    let mut shown = tab.ref_added.iter().any(|name| name == unique);
    let grid_col = tab.columns.iter().position(|c| c.name == unique);
    ui.horizontal(|ui| {
        ui.set_height(ROW_H);
        ui.style_mut().interaction.selectable_labels = false;
        ui.add_space(depth as f32 * 12.0);
        expand_button(ui, p, expandable, expanded, unique, &mut tab.expanded_refs);
        if ui.checkbox(&mut shown, "").changed() {
            let mut added = tab.ref_added.clone();
            if shown {
                if !added.iter().any(|name| name == unique) {
                    added.push(unique.to_string());
                }
            } else {
                added.retain(|name| name != unique);
                tab.filters.remove(unique);
                tab.panel_filters.retain(|name| name != unique);
                tab.sorts.retain(|s| s.column != unique);
            }
            tab.set_ref_added(added, schema);
            actions.push(TableAction::Reload { tab_id: tab.id });
        }
        let (icon, _) = ui.allocate_exact_size(vec2(14.0, ROW_H), Sense::hover());
        if expandable {
            widgets::paint_icon(ui.painter(), icon, Icon::Link, p.accent);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::icon_button(ui, Icon::Filter, "Filter by this column").clicked() {
                if !tab.ref_added.iter().any(|name| name == unique) {
                    let mut added = tab.ref_added.clone();
                    added.push(unique.to_string());
                    tab.set_ref_added(added, schema);
                    actions.push(TableAction::Reload { tab_id: tab.id });
                }
                if !tab.panel_filters.iter().any(|name| name == unique) {
                    tab.panel_filters.push(unique.to_string());
                }
            }
            ui.label(
                RichText::new(column.data_type.to_lowercase())
                    .size(TextSize::XS)
                    .color(p.text_dim),
            );
            let (rect, _) = ui.allocate_exact_size(
                vec2(ui.available_width().max(0.0), ROW_H),
                Sense::hover(),
            );
            let color = if shown { p.text } else { p.text_dim };
            ui.painter()
                .with_clip_rect(rect.intersect(ui.clip_rect()))
                .text(
                    pos2(rect.left(), rect.center().y),
                    Align2::LEFT_CENTER,
                    unique,
                    FontId::proportional(TextSize::SM),
                    color,
                );
        });
    });
    if response.clicked()
        && let Some(col) = grid_col
    {
        tab.grid.pick_only(col);
        if shown {
            tab.grid.reveal_column(col);
        }
    }
    response.context_menu(|ui| {
        if ui.button("Copy name").clicked() {
            ui.ctx().copy_text(unique.to_string());
            ui.close();
        }
    });
    row
}

/// Columns listed in the filters section: filtered ones and those added by hand.
fn filtered_columns(tab: &TableTab) -> Vec<String> {
    let filled = |map: &std::collections::HashMap<String, String>, name: &str| {
        map.get(name).is_some_and(|v| !v.trim().is_empty())
    };
    tab.columns
        .iter()
        .map(|c| c.name.as_str())
        .filter(|name| {
            filled(&tab.filters, name)
                || filled(&tab.applied_filters, name)
                || tab.panel_filters.iter().any(|p| p == name)
        })
        .map(str::to_string)
        .collect()
}

fn filters_section(ui: &mut Ui, tab: &mut TableTab, actions: &mut Vec<TableAction>) {
    let p = Palette::of(ui);
    egui::ScrollArea::vertical()
        .id_salt(("filters-scroll", tab.id))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            body(ui, |ui| {
                ui.label(
                    RichText::new("All columns")
                        .size(TextSize::XS)
                        .color(p.text_dim),
                );
                let search = widgets::filter_text_edit(
                    ui,
                    &mut tab.search,
                    Some(f32::INFINITY),
                    |te| {
                        te.id(Id::unique(("panel-search", tab.id)))
                            .hint_text("Search all columns…")
                    },
                );
                if search.lost_focus() && tab.search != tab.applied_search {
                    apply_filters(tab, false, actions);
                }
                for name in filtered_columns(tab) {
                    ui.add_space(Space::XS);
                    let mut remove = false;
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&name).font(semibold(TextSize::SM)));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            remove = widgets::icon_button(ui, Icon::Close, "Remove filter")
                                .clicked();
                        });
                    });
                    let col_class = tab
                        .columns
                        .iter()
                        .find(|c| c.name == name)
                        .map_or(nightdb_core::model::TypeClass::Other, |c| c.class());
                    let text = tab.filters.entry(name.clone()).or_default();
                    let active = !text.trim().is_empty();
                    let validation_err = if active {
                        nightdb_core::filter::validate_filter(text, col_class).err()
                    } else {
                        None
                    };
                    let invalid = validation_err.is_some();
                    let mut input = widgets::clearable_text_edit(
                        ui,
                        text,
                        Some(f32::INFINITY),
                        |te| {
                            te.id(Id::unique(("panel-filter", tab.id, &name)))
                                .hint_text("e.g. ^abc, >10, NULL")
                        },
                    );
                    if let Some(err) = &validation_err {
                        input = input.on_hover_text(err);
                    }
                    if invalid {
                        ui.painter().rect_stroke(
                            input.rect,
                            Radius::MD,
                            egui::Stroke::new(1.5, p.deleted),
                            egui::StrokeKind::Inside,
                        );
                    } else if active {
                        ui.painter().rect_stroke(
                            input.rect,
                            Radius::MD,
                            egui::Stroke::new(1.5, FILTER_ACTIVE),
                            egui::StrokeKind::Inside,
                        );
                    }
                    if remove {
                        tab.filters.remove(&name);
                        tab.panel_filters.retain(|n| n != &name);
                    }
                    if remove || (input.lost_focus() && !invalid) {
                        apply_filters(tab, false, actions);
                    }
                }
                if tab.has_filters() {
                    ui.add_space(Space::SM);
                    if widgets::icon_text_button(
                        ui,
                        Icon::Filter,
                        "Clear all filters",
                        false,
                        Some(FILTER_ACTIVE),
                    )
                    .clicked()
                    {
                        tab.filters.clear();
                        tab.panel_filters.clear();
                        tab.search.clear();
                        apply_filters(tab, false, actions);
                    }
                }
            });
        });
}

fn references_section(
    ui: &mut Ui,
    tab: &TableTab,
    relations: &Relations,
    actions: &mut Vec<TableAction>,
) {
    let p = Palette::of(ui);
    egui::ScrollArea::vertical()
        .id_salt(("refs-scroll", tab.id))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            body(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                if relations.links.is_empty() {
                    ui.label(
                        RichText::new("No foreign keys")
                            .size(TextSize::SM)
                            .color(p.text_dim),
                    );
                }
                for (dependent, title) in [(false, "Referenced tables"), (true, "Dependent tables")]
                {
                    let links: Vec<&DetailLink> = relations
                        .links
                        .iter()
                        .filter(|(_, d)| *d == dependent)
                        .map(|(l, _)| l)
                        .collect();
                    if links.is_empty() {
                        continue;
                    }
                    ui.label(RichText::new(title).size(TextSize::XS).color(p.text_dim));
                    for link in links {
                        reference_row(ui, p, tab, link, actions);
                    }
                    ui.add_space(Space::SM);
                }
            });
        });
}

fn reference_row(
    ui: &mut Ui,
    p: Palette,
    tab: &TableTab,
    link: &DetailLink,
    actions: &mut Vec<TableAction>,
) {
    let selected = tab.detail.is_some() && tab.detail_link.as_ref() == Some(link);
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &link.table));
    if selected {
        ui.painter().rect_filled(rect, Radius::SM, p.selected);
    } else if response.hovered() {
        ui.painter().rect_filled(rect, Radius::SM, p.hover);
    }
    let icon =
        egui::Rect::from_center_size(pos2(rect.left() + 10.0, rect.center().y), vec2(14.0, 14.0));
    widgets::paint_icon(ui.painter(), icon, Icon::Table, p.accent);
    let left_x = rect.left() + 22.0;
    let right_x = rect.right() - 6.0;
    let avail = (right_x - left_x).max(0.0);
    let gap = 6.0;
    let hint_text = format!("{} = {}", link.detail_col, link.master_col);
    let table_full = ui.painter().layout_no_wrap(
        link.table.clone(),
        FontId::proportional(TextSize::SM),
        p.text,
    );
    let hint_full = ui.painter().layout_no_wrap(
        hint_text.clone(),
        FontId::proportional(TextSize::XS),
        p.text_dim,
    );
    let (table_galley, hint_galley) = if table_full.size().x + gap + hint_full.size().x <= avail {
        (table_full, hint_full)
    } else {
        let table_max = (avail * 0.6)
            .max(avail - hint_full.size().x - gap)
            .min(avail);
        let table_galley = if table_full.size().x <= table_max {
            table_full
        } else {
            elided_galley(
                ui.painter(),
                link.table.clone(),
                FontId::proportional(TextSize::SM),
                p.text,
                table_max,
            )
        };
        let hint_max = (avail - table_galley.size().x - gap).max(0.0);
        let hint_galley = if hint_full.size().x <= hint_max {
            hint_full
        } else {
            elided_galley(
                ui.painter(),
                hint_text.clone(),
                FontId::proportional(TextSize::XS),
                p.text_dim,
                hint_max,
            )
        };
        (table_galley, hint_galley)
    };
    let clipped = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    clipped.galley(
        pos2(left_x, rect.center().y - table_galley.size().y / 2.0),
        table_galley.clone(),
        p.text,
    );
    if hint_galley.size().x > 0.0 && avail > table_galley.size().x + gap {
        let hint_x = (right_x - hint_galley.size().x).max(left_x + table_galley.size().x + gap);
        clipped.galley(
            pos2(hint_x, rect.center().y - hint_galley.size().y / 2.0),
            hint_galley,
            p.text_dim,
        );
    }
    let action_tip = if selected {
        "Click to close the detail"
    } else {
        "Show matching rows below"
    };
    let tip = format!("{} ({})\n{action_tip}", link.table, hint_text);
    if response.on_hover_text(tip).clicked() {
        actions.push(if selected {
            TableAction::CloseDetail { parent_id: tab.id }
        } else {
            TableAction::OpenDetail {
                parent_id: tab.id,
                link: link.clone(),
            }
        });
    }
}

fn elided_galley(
    painter: &egui::Painter,
    text: String,
    font_id: FontId,
    color: egui::Color32,
    max_width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::single_section(
        text,
        egui::TextFormat {
            font_id,
            color,
            ..Default::default()
        },
    );
    job.wrap = egui::text::TextWrapping {
        max_width: max_width.max(0.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    painter.layout_job(job)
}
