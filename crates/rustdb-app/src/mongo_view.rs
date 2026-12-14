//! Native egui result viewer for MongoDB documents (Tree, Table, and JSON modes).

use std::collections::HashSet;

use egui::{Color32, CornerRadius, FontId, RichText, Sense, Stroke, StrokeKind, Ui, vec2};
use rustdb_core::model::{IndexInfo, QueryResult};
use rustdb_core::mongo::MongoValue;

use crate::theme::{Palette, Radius, Space, TextSize};

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum MongoViewMode {
    #[default]
    Tree,
    Table,
    Json,
}

impl MongoViewMode {
    pub fn from_pref(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "table" => Self::Table,
            "json" => Self::Json,
            _ => Self::Tree,
        }
    }

    pub fn as_pref(self) -> &'static str {
        match self {
            Self::Tree => "tree",
            Self::Table => "table",
            Self::Json => "json",
        }
    }
}

#[derive(Clone, Debug)]
pub struct MongoViewState {
    pub mode: MongoViewMode,
    pub expanded: HashSet<String>,
    pub page: usize,
    pub page_size: usize,
    pub selected_path: Option<String>,
    pub search: String,
    pub columns_panel_open: bool,
    pub columns_search: String,
    pub hidden_columns: HashSet<String>,
    pub focused_column: Option<String>,
    pub scroll_to_col_x: Option<f32>,
}

impl Default for MongoViewState {
    fn default() -> Self {
        Self {
            mode: MongoViewMode::Tree,
            expanded: HashSet::new(),
            page: 0,
            page_size: 50,
            selected_path: None,
            search: String::new(),
            columns_panel_open: true,
            columns_search: String::new(),
            hidden_columns: HashSet::new(),
            focused_column: None,
            scroll_to_col_x: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum MongoViewAction {
    OpenQueryBuilder,
    RunExplain,
    CopyText(String),
    Refresh,
    EditDocument(MongoValue),
    ViewPrefsChanged(MongoViewMode, usize),
}

/// Render MongoDB query results with Tree, Table, and JSON views.
pub fn show_mongo_results(
    ui: &mut Ui,
    result: &QueryResult,
    indexes: &[IndexInfo],
    state: &mut MongoViewState,
    actions: &mut Vec<MongoViewAction>,
) {
    let p = Palette::of(ui);
    let Some(mongo) = result.mongo.as_ref() else {
        ui.centered_and_justified(|ui| {
            ui.label(
                RichText::new("No MongoDB result available.")
                    .color(p.text_dim)
                    .size(TextSize::MD),
            );
        });
        return;
    };

    if state.page_size == 0 {
        state.page_size = 50;
    }

    let total_docs = mongo.docs.len();
    let page_size = state.page_size.max(1);
    let total_pages = total_docs.div_ceil(page_size).max(1);
    if state.page >= total_pages {
        state.page = total_pages - 1;
    }
    let start = state.page * page_size;
    let end = (start + page_size).min(total_docs);
    let page_docs = &mongo.docs[start..end];

    // Auto-expand the first document once on initial render so Tree mode isn't blank,
    // while still allowing "Collapse All" to keep all nodes collapsed afterwards.
    let init_id = ui.scope_id().with("mongo_tree_auto_expanded");
    let already_init = ui.data(|d| d.get_temp::<bool>(init_id).unwrap_or(false));
    if !already_init && !page_docs.is_empty() && state.expanded.is_empty() {
        state.expanded.insert("0".to_string());
    }
    if !already_init {
        ui.data_mut(|d| d.insert_temp(init_id, true));
    }

    // Top toolbar
    egui::Frame::new()
        .fill(p.panel_bg)
        .stroke(Stroke::new(1.0, p.border))
        .inner_margin(egui::Margin::symmetric(Space::SM as i8, Space::XS as i8))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if let Some(coll) = mongo.collection.as_deref().filter(|s| !s.is_empty()) {
                    egui::Frame::new()
                        .fill(p.control)
                        .corner_radius(CornerRadius::same(Radius::SM as u8))
                        .inner_margin(egui::Margin::symmetric(6, 2))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(coll)
                                    .size(TextSize::SM)
                                    .strong()
                                    .color(p.accent),
                            );
                        });
                }

                let elapsed_secs = result.elapsed_ms as f64 / 1000.0;
                ui.label(
                    RichText::new(format!("{elapsed_secs:.3} s"))
                        .size(TextSize::SM)
                        .color(p.text_dim),
                );

                let doc_count = mongo.total_count.unwrap_or(total_docs as u64);
                ui.label(
                    RichText::new(format!("{doc_count} Docs"))
                        .size(TextSize::SM)
                        .color(p.text),
                );

                ui.separator();

                // Page size selector
                let mut selected_ps = state.page_size;
                egui::ComboBox::from_id_salt(ui.scope_id().with("mongo-page-size"))
                    .width(64.0)
                    .selected_text(format!("{selected_ps}"))
                    .show_ui(ui, |ui| {
                        for ps in [50usize, 100, 500] {
                            if ui.selectable_value(&mut selected_ps, ps, format!("{ps}")).clicked()
                                && state.page_size != ps
                            {
                                state.page_size = ps;
                                state.page = 0;
                                actions.push(MongoViewAction::ViewPrefsChanged(
                                    state.mode,
                                    state.page_size,
                                ));
                            }
                        }
                    });

                // Pagination controls
                if ui
                    .add_enabled(state.page > 0, egui::Button::new("<"))
                    .clicked()
                {
                    state.page = state.page.saturating_sub(1);
                }
                ui.label(
                    RichText::new(format!("p. {}", state.page + 1))
                        .size(TextSize::SM)
                        .color(p.text),
                );
                if ui
                    .add_enabled(state.page + 1 < total_pages, egui::Button::new(">"))
                    .clicked()
                {
                    state.page += 1;
                }
                let range_label = if total_docs == 0 {
                    "0 - 0".to_string()
                } else {
                    format!("{} - {}", start + 1, end)
                };
                ui.label(
                    RichText::new(range_label)
                        .size(TextSize::SM)
                        .color(p.text_dim),
                );

                ui.separator();

                // Search filter
                ui.add(
                    egui::TextEdit::singleline(&mut state.search)
                        .hint_text("Filter…")
                        .desired_width(110.0),
                );

                if state.mode == MongoViewMode::Tree {
                    if ui.button("Expand").on_hover_text("Expand All").clicked() {
                        expand_all_docs(page_docs, &mut state.expanded);
                    }
                    if ui.button("Collapse").on_hover_text("Collapse All").clicked() {
                        state.expanded.clear();
                    }
                }

                ui.separator();

                for (mode, label) in [
                    (MongoViewMode::Tree, "Tree"),
                    (MongoViewMode::Table, "Table"),
                    (MongoViewMode::Json, "JSON"),
                ] {
                    let active = state.mode == mode;
                    if ui.selectable_label(active, label).clicked() && state.mode != mode {
                        state.mode = mode;
                        actions.push(MongoViewAction::ViewPrefsChanged(
                            state.mode,
                            state.page_size,
                        ));
                    }
                }

                ui.separator();

                if ui.button("Refresh").clicked() {
                    actions.push(MongoViewAction::Refresh);
                }
            });
        });

    ui.add_space(Space::XS);

    if page_docs.is_empty() {
        ui.centered_and_justified(|ui| {
            ui.label(
                RichText::new("No documents returned.")
                    .color(p.text_dim)
                    .size(TextSize::MD),
            );
        });
        return;
    }

    match state.mode {
        MongoViewMode::Tree => {
            show_tree_mode(ui, page_docs, start, indexes, state, actions, &p);
        }
        MongoViewMode::Table => {
            show_table_mode(ui, page_docs, state, actions, &p);
        }
        MongoViewMode::Json => {
            show_json_mode(ui, page_docs, actions, &p);
        }
    }
}

struct TreeRow {
    path: String,
    depth: usize,
    doc_idx: usize,
    key_label: String,
    raw_key: String,
    has_children: bool,
    is_expanded: bool,
    value_text: String,
    copy_value_text: String,
    type_name: &'static str,
    value_color: Color32,
    type_color: Color32,
    index_badge: Option<&'static str>,
}

fn show_tree_mode(
    ui: &mut Ui,
    page_docs: &[MongoValue],
    page_offset: usize,
    indexes: &[IndexInfo],
    state: &mut MongoViewState,
    actions: &mut Vec<MongoViewAction>,
    p: &Palette,
) {
    let search_q = state.search.trim().to_ascii_lowercase();
    let mut rows = Vec::new();
    for (doc_idx, doc) in page_docs.iter().enumerate() {
        let abs_idx = page_offset + doc_idx;
        let path = doc_idx.to_string();
        let root_label = root_doc_label(abs_idx, doc);
        flatten_node(
            doc,
            doc_idx,
            &path,
            0,
            root_label,
            format!("doc_{abs_idx}"),
            &state.expanded,
            indexes,
            &search_q,
            p,
            &mut rows,
        );
    }

    let avail_w = ui.available_width().max(300.0);
    let key_w = (avail_w * 0.36).max(160.0);
    let type_w = 92.0;
    let val_w = (avail_w - key_w - type_w - Space::MD * 2.0).max(140.0);

    // Column headers
    egui::Frame::new()
        .fill(p.panel_bg)
        .stroke(Stroke::new(1.0, p.border))
        .inner_margin(egui::Margin::symmetric(Space::XS as i8, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    vec2(key_w, 18.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_min_width(key_w);
                        ui.set_max_width(key_w);
                        ui.label(RichText::new("Key").strong().size(TextSize::SM).color(p.text_dim));
                    },
                );
                ui.allocate_ui_with_layout(
                    vec2(val_w, 18.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_min_width(val_w);
                        ui.set_max_width(val_w);
                        ui.label(
                            RichText::new("Value")
                                .strong()
                                .size(TextSize::SM)
                                .color(p.text_dim),
                        );
                    },
                );
                ui.allocate_ui_with_layout(
                    vec2(type_w, 18.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_min_width(type_w);
                        ui.set_max_width(type_w);
                        ui.label(
                            RichText::new("Type")
                                .strong()
                                .size(TextSize::SM)
                                .color(p.text_dim),
                        );
                    },
                );
            });
        });

    let row_h = 22.0;
    let mut toggle_path: Option<String> = None;

    egui::ScrollArea::vertical()
        .id_salt(ui.scope_id().with("mongo-tree-scroll"))
        .auto_shrink([false, false])
        .show_rows(ui, row_h, rows.len(), |ui, range| {
            for row_idx in range {
                let row = &rows[row_idx];
                let is_selected = state.selected_path.as_deref() == Some(&row.path);
                let bg = if is_selected {
                    p.selected
                } else if row_idx % 2 == 1 {
                    p.row_alt
                } else {
                    p.bg
                };

                let (rect, resp) = ui.allocate_exact_size(
                    vec2(ui.available_width().max(avail_w), row_h),
                    Sense::click(),
                );
                if ui.is_rect_visible(rect) {
                    let fill = if resp.hovered() && !is_selected {
                        p.hover
                    } else {
                        bg
                    };
                    ui.painter().rect_filled(rect, 0.0, fill);
                    ui.painter().line_segment(
                        [rect.left_bottom(), rect.right_bottom()],
                        Stroke::new(0.5, p.border),
                    );

                    let indent = row.depth as f32 * 16.0;
                    let key_x = rect.left() + Space::XS + indent;
                    let mono_font = FontId::monospace(TextSize::SM);

                    // Disclosure triangle
                    if row.has_children {
                        let arrow = if row.is_expanded { "▼" } else { "▶" };
                        ui.painter().text(
                            egui::pos2(key_x, rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            arrow,
                            FontId::proportional(10.0),
                            p.text_dim,
                        );
                    }

                    // Key label + optional index badge
                    let label_x = key_x + 14.0;
                    let key_clip = egui::Rect::from_min_max(
                        egui::pos2(label_x, rect.top()),
                        egui::pos2(rect.left() + key_w, rect.bottom()),
                    );
                    let key_galley = ui.painter().layout_no_wrap(
                        row.key_label.clone(),
                        mono_font.clone(),
                        p.text,
                    );
                    let badge_x = label_x + key_galley.size().x + 6.0;
                    ui.painter().with_clip_rect(key_clip).galley(
                        egui::pos2(label_x, rect.center().y - key_galley.size().y * 0.5),
                        key_galley,
                        p.text,
                    );
                    if let Some(badge) = row.index_badge {
                        ui.painter().with_clip_rect(key_clip).text(
                            egui::pos2(badge_x, rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            badge,
                            FontId::proportional(TextSize::XS),
                            p.accent,
                        );
                    }

                    // Value column
                    let val_x = rect.left() + key_w + Space::XS;
                    let val_clip = egui::Rect::from_min_max(
                        egui::pos2(val_x, rect.top()),
                        egui::pos2(val_x + val_w, rect.bottom()),
                    );
                    ui.painter().with_clip_rect(val_clip).text(
                        egui::pos2(val_x, rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        &row.value_text,
                        mono_font.clone(),
                        row.value_color,
                    );

                    // Type column
                    let type_x = rect.left() + key_w + val_w + Space::SM;
                    ui.painter().text(
                        egui::pos2(type_x, rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        row.type_name,
                        FontId::proportional(TextSize::XS),
                        row.type_color,
                    );
                }

                if resp.clicked() {
                    state.selected_path = Some(row.path.clone());
                    if row.has_children {
                        // Toggle if clicking near the disclosure triangle or double-clicking
                        if let Some(pos) = resp.interact_pointer_pos() {
                            let indent = row.depth as f32 * 16.0;
                            let tri_max_x = rect.left() + Space::XS + indent + 18.0;
                            if pos.x <= tri_max_x {
                                toggle_path = Some(row.path.clone());
                            }
                        }
                    }
                }
                if resp.double_clicked() && row.has_children {
                    toggle_path = Some(row.path.clone());
                }

                resp.context_menu(|ui| {
                    if ui.button("View / Edit Document…").clicked() {
                        actions.push(MongoViewAction::EditDocument(
                            page_docs[row.doc_idx].clone(),
                        ));
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Copy Value").clicked() {
                        actions.push(MongoViewAction::CopyText(row.copy_value_text.clone()));
                        ui.close();
                    }
                    if ui.button("Copy Key").clicked() {
                        actions.push(MongoViewAction::CopyText(row.raw_key.clone()));
                        ui.close();
                    }
                    if ui.button("Copy Document JSON").clicked() {
                        let json = page_docs[row.doc_idx].to_shell_json(0);
                        actions.push(MongoViewAction::CopyText(json));
                        ui.close();
                    }
                });
            }
        });

    if let Some(path) = toggle_path {
        if !state.expanded.remove(&path) {
            state.expanded.insert(path);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn flatten_node(
    val: &MongoValue,
    doc_idx: usize,
    path: &str,
    depth: usize,
    key_label: String,
    raw_key: String,
    expanded: &HashSet<String>,
    indexes: &[IndexInfo],
    search_q: &str,
    p: &Palette,
    out: &mut Vec<TreeRow>,
) {
    let has_children = matches!(
        val,
        MongoValue::Document(fields) if !fields.is_empty()
    ) || matches!(
        val,
        MongoValue::Array(items) if !items.is_empty()
    );
    let is_expanded = has_children && expanded.contains(path);

    let value_text = val.inline_summary(120);
    let copy_value_text = match val {
        MongoValue::String(s) => s.clone(),
        MongoValue::ObjectId(id) => id.clone(),
        MongoValue::DateTime(dt) => dt.clone(),
        MongoValue::Document(_) | MongoValue::Array(_) => val.to_shell_json(0),
        _ => value_text.clone(),
    };

    let index_badge = if depth == 1 {
        find_index_badge(&raw_key, indexes)
    } else {
        None
    };

    let matches_search = search_q.is_empty()
        || key_label.to_ascii_lowercase().contains(search_q)
        || value_text.to_ascii_lowercase().contains(search_q)
        || subtree_matches(val, search_q);

    if !matches_search {
        return;
    }

    let (value_color, type_color) = bson_colors(val, p);

    out.push(TreeRow {
        path: path.to_string(),
        depth,
        doc_idx,
        key_label,
        raw_key,
        has_children,
        is_expanded,
        value_text,
        copy_value_text,
        type_name: val.type_name(),
        value_color,
        type_color,
        index_badge,
    });

    if is_expanded {
        match val {
            MongoValue::Document(fields) => {
                for (k, child) in fields {
                    let child_path = format!("{path}.{k}");
                    flatten_node(
                        child,
                        doc_idx,
                        &child_path,
                        depth + 1,
                        k.clone(),
                        k.clone(),
                        expanded,
                        indexes,
                        search_q,
                        p,
                        out,
                    );
                }
            }
            MongoValue::Array(items) => {
                for (idx, child) in items.iter().enumerate() {
                    let child_path = format!("{path}.{idx}");
                    let key = format!("[{idx}]");
                    flatten_node(
                        child,
                        doc_idx,
                        &child_path,
                        depth + 1,
                        key.clone(),
                        key,
                        expanded,
                        indexes,
                        search_q,
                        p,
                        out,
                    );
                }
            }
            _ => {}
        }
    }
}

pub(crate) fn doc_matches_search(doc: &MongoValue, search: &str) -> bool {
    let q = search.trim().to_ascii_lowercase();
    q.is_empty() || subtree_matches(doc, &q)
}

fn subtree_matches(val: &MongoValue, search_q: &str) -> bool {
    match val {
        MongoValue::Document(fields) => fields.iter().any(|(k, v)| {
            k.to_ascii_lowercase().contains(search_q) || subtree_matches(v, search_q)
        }),
        MongoValue::Array(items) => items.iter().any(|v| subtree_matches(v, search_q)),
        _ => val.inline_summary(120).to_ascii_lowercase().contains(search_q),
    }
}

fn root_doc_label(abs_idx: usize, doc: &MongoValue) -> String {
    if let MongoValue::Document(fields) = doc {
        if let Some((_, id_val)) = fields.iter().find(|(k, _)| k == "_id") {
            return format!("({abs_idx}) {}", id_val.inline_summary(48));
        }
    }
    format!("({abs_idx}) Document")
}

fn find_index_badge(field: &str, indexes: &[IndexInfo]) -> Option<&'static str> {
    for idx in indexes {
        if idx.columns.iter().any(|c| c == field) {
            if idx.primary {
                return Some("(pk index)");
            }
            if idx.unique {
                return Some("(unique index)");
            }
            return Some("(asc index)");
        }
    }
    None
}

fn expand_all_docs(docs: &[MongoValue], expanded: &mut HashSet<String>) {
    fn walk(val: &MongoValue, path: &str, expanded: &mut HashSet<String>) {
        match val {
            MongoValue::Document(fields) if !fields.is_empty() => {
                expanded.insert(path.to_string());
                for (k, child) in fields {
                    walk(child, &format!("{path}.{k}"), expanded);
                }
            }
            MongoValue::Array(items) if !items.is_empty() => {
                expanded.insert(path.to_string());
                for (i, child) in items.iter().enumerate() {
                    walk(child, &format!("{path}.{i}"), expanded);
                }
            }
            _ => {}
        }
    }

    for (idx, doc) in docs.iter().enumerate() {
        walk(doc, &idx.to_string(), expanded);
    }
}

fn show_table_mode(
    ui: &mut Ui,
    page_docs: &[MongoValue],
    state: &mut MongoViewState,
    actions: &mut Vec<MongoViewAction>,
    p: &Palette,
) {
    let all_columns = collect_table_columns(page_docs);
    if all_columns.is_empty() {
        ui.centered_and_justified(|ui| {
            ui.label(
                RichText::new("Documents have no top-level fields.")
                    .color(p.text_dim)
                    .size(TextSize::MD),
            );
        });
        return;
    }

    let col_w = 160.0_f32;
    let row_h = 24.0_f32;

    // Collapsible left Columns chooser panel (only shown in Table mode).
    let panel_id = ui.scope_id().with(("mongo-table-cols", state.columns_panel_open));
    let left = egui::Panel::left(panel_id)
        .frame(egui::Frame::new().fill(p.panel_bg).stroke(Stroke::new(1.0, p.border)));
    let left = if state.columns_panel_open {
        left.resizable(true)
            .default_size(200.0)
            .size_range(150.0..=340.0)
    } else {
        left.resizable(false).exact_size(28.0)
    };
    let mut jump_to_col: Option<String> = None;
    left.show_inside(ui, |ui| {
        if !state.columns_panel_open {
            ui.vertical_centered(|ui| {
                ui.add_space(6.0);
                if ui
                    .small_button("»")
                    .on_hover_text("Expand Columns panel")
                    .clicked()
                {
                    state.columns_panel_open = true;
                }
            });
            return;
        }

        // Header bar
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            if ui
                .small_button("«")
                .on_hover_text("Collapse Columns panel")
                .clicked()
            {
                state.columns_panel_open = false;
            }
            ui.label(
                RichText::new(format!("COLUMNS ({})", all_columns.len()))
                    .strong()
                    .size(TextSize::XS)
                    .color(p.text_dim),
            );
        });
        ui.separator();

        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut state.columns_search)
                    .hint_text("Filter columns…")
                    .desired_width(ui.available_width() - 4.0),
            );
        });
        ui.horizontal(|ui| {
            if ui.small_button("All").clicked() {
                state.hidden_columns.clear();
            }
            if ui.small_button("None").clicked() {
                state.hidden_columns = all_columns.iter().cloned().collect();
                if let Some(first) = all_columns.first() {
                    state.hidden_columns.remove(first);
                }
            }
        });
        ui.separator();

        let needle = state.columns_search.to_ascii_lowercase();
        let filtered: Vec<&String> = all_columns
            .iter()
            .filter(|c| needle.is_empty() || c.to_ascii_lowercase().contains(&needle))
            .collect();

        egui::ScrollArea::vertical()
            .id_salt(ui.scope_id().with("mongo-cols-list"))
            .auto_shrink([false, false])
            .show_rows(ui, 22.0, filtered.len(), |ui, range| {
                for idx in range {
                    let col = filtered[idx];
                    let mut visible = !state.hidden_columns.contains(col);
                    let is_focused = state.focused_column.as_deref() == Some(col.as_str());
                    ui.horizontal(|ui| {
                        if ui.checkbox(&mut visible, "").changed() {
                            if visible {
                                state.hidden_columns.remove(col);
                            } else if all_columns.len().saturating_sub(state.hidden_columns.len()) > 1 {
                                state.hidden_columns.insert(col.clone());
                            }
                        }
                        let text = RichText::new(col)
                            .size(TextSize::SM)
                            .color(if is_focused { p.accent } else if visible { p.text } else { p.text_dim });
                        if ui.selectable_label(is_focused, text).clicked() {
                            state.hidden_columns.remove(col);
                            state.focused_column = Some(col.clone());
                            jump_to_col = Some(col.clone());
                        }
                    });
                }
            });
    });

    let columns: Vec<String> = all_columns
        .into_iter()
        .filter(|c| !state.hidden_columns.contains(c))
        .collect();

    if let Some(target_col) = jump_to_col {
        if let Some(pos) = columns.iter().position(|c| c == &target_col) {
            state.scroll_to_col_x = Some(pos as f32 * col_w);
        }
    }

    egui::CentralPanel::default()
        .frame(egui::Frame::new().fill(p.bg))
        .show_inside(ui, |ui| {
            let total_w = (columns.len() as f32 * col_w).max(ui.available_width());

            let mut hscroll = egui::ScrollArea::horizontal()
                .id_salt(ui.scope_id().with("mongo-table-hscroll"))
                .auto_shrink([false, false]);
            if let Some(offset_x) = state.scroll_to_col_x.take() {
                hscroll = hscroll.horizontal_scroll_offset(offset_x);
            }

            hscroll.show(ui, |ui| {
            // Header row
            let (hdr_rect, _) =
                ui.allocate_exact_size(vec2(total_w, row_h), Sense::hover());
            if ui.is_rect_visible(hdr_rect) {
                ui.painter().rect_filled(hdr_rect, 0.0, p.panel_bg);
                ui.painter().rect_stroke(
                    hdr_rect,
                    0.0,
                    Stroke::new(1.0, p.border),
                    StrokeKind::Inside,
                );
                for (c_idx, col_name) in columns.iter().enumerate() {
                    let x = hdr_rect.left() + c_idx as f32 * col_w;
                    let is_focused = state.focused_column.as_deref() == Some(col_name.as_str());
                    if is_focused {
                        let col_hdr = egui::Rect::from_min_max(
                            egui::pos2(x, hdr_rect.top()),
                            egui::pos2(x + col_w, hdr_rect.bottom()),
                        );
                        ui.painter().rect_filled(col_hdr, 0.0, p.selected);
                    }
                    let cell_clip = egui::Rect::from_min_max(
                        egui::pos2(x + 6.0, hdr_rect.top()),
                        egui::pos2(x + col_w - 6.0, hdr_rect.bottom()),
                    );
                    ui.painter().with_clip_rect(cell_clip).text(
                        egui::pos2(x + 6.0, hdr_rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        col_name,
                        FontId::proportional(TextSize::SM),
                        if is_focused { p.accent } else { p.text },
                    );
                    if c_idx > 0 {
                        ui.painter().line_segment(
                            [
                                egui::pos2(x, hdr_rect.top()),
                                egui::pos2(x, hdr_rect.bottom()),
                            ],
                            Stroke::new(1.0, p.border),
                        );
                    }
                }
            }

            // Virtualized rows
            egui::ScrollArea::vertical()
                .id_salt(ui.scope_id().with("mongo-table-vscroll"))
                .auto_shrink([false, false])
                .show_rows(ui, row_h, page_docs.len(), |ui, range| {
                    let mono = FontId::monospace(TextSize::SM);
                    for doc_idx in range {
                        let doc = &page_docs[doc_idx];
                        let (row_rect, row_resp) =
                            ui.allocate_exact_size(vec2(total_w, row_h), Sense::click());
                        if ui.is_rect_visible(row_rect) {
                            let bg = if row_resp.hovered() {
                                p.hover
                            } else if doc_idx % 2 == 1 {
                                p.row_alt
                            } else {
                                p.bg
                            };
                            ui.painter().rect_filled(row_rect, 0.0, bg);
                            ui.painter().line_segment(
                                [row_rect.left_bottom(), row_rect.right_bottom()],
                                Stroke::new(0.5, p.border),
                            );

                            for (c_idx, col_name) in columns.iter().enumerate() {
                                let x = row_rect.left() + c_idx as f32 * col_w;
                                if c_idx > 0 {
                                    ui.painter().line_segment(
                                        [
                                            egui::pos2(x, row_rect.top()),
                                            egui::pos2(x, row_rect.bottom()),
                                        ],
                                        Stroke::new(0.5, p.border),
                                    );
                                }
                                let val = doc_field(doc, col_name);
                                let (text, color) = match val {
                                    Some(v) => (v.inline_summary(48), bson_colors(v, p).0),
                                    None => ("—".to_string(), p.text_dim),
                                };
                                let cell_clip = egui::Rect::from_min_max(
                                    egui::pos2(x + 6.0, row_rect.top()),
                                    egui::pos2(x + col_w - 6.0, row_rect.bottom()),
                                );
                                ui.painter().with_clip_rect(cell_clip).text(
                                    egui::pos2(x + 6.0, row_rect.center().y),
                                    egui::Align2::LEFT_CENTER,
                                    text,
                                    mono.clone(),
                                    color,
                                );
                            }
                        }

                        if row_resp.double_clicked() {
                            actions.push(MongoViewAction::EditDocument(doc.clone()));
                        }

                        row_resp.context_menu(|ui| {
                            if ui.button("View / Edit Document…").clicked() {
                                actions.push(MongoViewAction::EditDocument(doc.clone()));
                                ui.close();
                            }
                            if ui.button("Copy Document JSON").clicked() {
                                actions.push(MongoViewAction::CopyText(doc.to_shell_json(0)));
                                ui.close();
                            }
                        });
                    }
                });
            });
        });
}

pub(crate) fn collect_table_columns(docs: &[MongoValue]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut cols = Vec::new();
    let has_id = docs.iter().any(|d| doc_field(d, "_id").is_some());
    if has_id {
        seen.insert("_id".to_string());
        cols.push("_id".to_string());
    }
    for doc in docs {
        if let MongoValue::Document(fields) = doc {
            for (k, _) in fields {
                if seen.insert(k.clone()) {
                    cols.push(k.clone());
                }
            }
        }
    }
    cols
}

fn doc_field<'a>(doc: &'a MongoValue, key: &str) -> Option<&'a MongoValue> {
    match doc {
        MongoValue::Document(fields) => fields.iter().find(|(k, _)| k == key).map(|(_, v)| v),
        _ => None,
    }
}

fn show_json_mode(
    ui: &mut Ui,
    page_docs: &[MongoValue],
    actions: &mut Vec<MongoViewAction>,
    p: &Palette,
) {
    let all_json = if page_docs.len() == 1 {
        page_docs[0].to_shell_json(0)
    } else {
        let mut out = String::from("[\n");
        for (idx, doc) in page_docs.iter().enumerate() {
            out.push_str("  ");
            out.push_str(&doc.to_shell_json(2));
            if idx + 1 < page_docs.len() {
                out.push(',');
            }
            out.push('\n');
        }
        out.push(']');
        out
    };

    ui.horizontal(|ui| {
        if ui.button("Copy All JSON").clicked() {
            actions.push(MongoViewAction::CopyText(all_json.clone()));
        }
        ui.label(
            RichText::new(format!("{} documents on page", page_docs.len()))
                .size(TextSize::XS)
                .color(p.text_dim),
        );
    });

    ui.add_space(Space::XS);

    egui::ScrollArea::vertical()
        .id_salt(ui.scope_id().with("mongo-json-scroll"))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let mut read_only_ref: &str = &all_json;
            ui.add(
                egui::TextEdit::multiline(&mut read_only_ref)
                    .font(egui::TextStyle::Monospace)
                    .desired_width(f32::INFINITY),
            );
        });
}

fn bson_colors(val: &MongoValue, p: &Palette) -> (Color32, Color32) {
    let dark = p.bg.r() < 128;
    match val {
        MongoValue::String(_) => {
            let c = if dark {
                Color32::from_rgb(152, 195, 121)
            } else {
                Color32::from_rgb(26, 127, 55)
            };
            (c, c)
        }
        MongoValue::ObjectId(_) => {
            let c = if dark {
                Color32::from_rgb(229, 192, 123)
            } else {
                Color32::from_rgb(168, 107, 0)
            };
            (c, c)
        }
        MongoValue::Int32(_)
        | MongoValue::Int64(_)
        | MongoValue::Double(_)
        | MongoValue::Decimal128(_) => {
            let c = if dark {
                Color32::from_rgb(97, 175, 239)
            } else {
                Color32::from_rgb(37, 99, 235)
            };
            (c, c)
        }
        MongoValue::Boolean(_) => {
            let c = if dark {
                Color32::from_rgb(198, 120, 221)
            } else {
                Color32::from_rgb(130, 80, 223)
            };
            (c, c)
        }
        MongoValue::Null | MongoValue::Undefined => (p.text_dim, p.text_dim),
        MongoValue::DateTime(_) => {
            let c = if dark {
                Color32::from_rgb(86, 182, 194)
            } else {
                Color32::from_rgb(14, 116, 144)
            };
            (c, c)
        }
        MongoValue::Binary { .. } | MongoValue::Regex { .. } => (p.modified, p.modified),
        MongoValue::Array(_) | MongoValue::Document(_) => (p.text_dim, p.accent),
    }
}
