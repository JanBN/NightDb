//! Native egui result viewer for MongoDB documents (Tree, Table, and JSON modes).

use std::collections::{HashMap, HashSet};

use egui::{
    Color32, CornerRadius, CursorIcon, Event, FontId, Key, Pos2, Rect, RichText, Sense, Stroke,
    StrokeKind, Ui, pos2, vec2,
};
use nightdb_core::filter::{eval_cell, parse_filter, typed, validate_filter};
use nightdb_core::model::{CellValue, IndexInfo, QueryResult, TypeClass};
use nightdb_core::mongo::MongoValue;
use rust_i18n::t;

use crate::code_format::{self, ContentKind};
use crate::theme::{FILTER_ACTIVE, Palette, Radius, Space, TextSize};
use crate::widgets::{self, Icon, Pointer as _, paint_icon};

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
    /// Selected cell `(page_doc_idx, leaf_path_key)` in Table mode.
    pub selected_cell: Option<(usize, String)>,
    pub search: String,
    pub columns_panel_open: bool,
    pub columns_search: String,
    pub hidden_columns: HashSet<String>,
    pub focused_column: Option<String>,
    pub scroll_to_col_x: Option<f32>,
    /// Maximum nesting generations expanded as table columns (1 = flat, 2 = 1 subdoc level, etc.).
    pub max_col_depth: usize,
    /// Per-leaf-column SQL-style filter expressions keyed by dot-path.
    pub column_filters: HashMap<String, String>,
    /// Scratch input for the filter operator popup menu.
    pub filter_menu_input: String,
    /// Collapsed parent nodes in the Columns TreeView.
    pub collapsed_col_nodes: HashSet<String>,
    /// Per-leaf-column widths in pixels.
    pub col_widths: HashMap<String, f32>,
    /// Active sort column `(path_key, ascending)`.
    pub sort_column: Option<(String, bool)>,
    /// Show line numbers in JSON view mode.
    pub json_line_numbers: bool,
    /// Wrap long lines in JSON view mode.
    pub json_word_wrap: bool,
    /// Search query inside JSON view mode.
    pub json_search: String,
    /// Active match index for JSON view search.
    pub json_search_match_idx: usize,
    /// True while a background `Count All` query is running.
    pub counting_all: bool,
}

impl Default for MongoViewState {
    fn default() -> Self {
        Self {
            mode: MongoViewMode::Tree,
            expanded: HashSet::new(),
            page: 0,
            page_size: 50,
            selected_path: None,
            selected_cell: None,
            search: String::new(),
            columns_panel_open: true,
            columns_search: String::new(),
            hidden_columns: HashSet::new(),
            focused_column: None,
            scroll_to_col_x: None,
            max_col_depth: 2,
            column_filters: HashMap::new(),
            filter_menu_input: String::new(),
            collapsed_col_nodes: HashSet::new(),
            col_widths: HashMap::new(),
            sort_column: None,
            json_line_numbers: true,
            json_word_wrap: false,
            json_search: String::new(),
            json_search_match_idx: 0,
            counting_all: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum MongoViewAction {
    OpenQueryBuilder,
    RunExplain,
    CopyText(String),
    Refresh,
    CountAll(String),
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

    state.max_col_depth = state.max_col_depth.clamp(1, 8);

    let all_docs = &mongo.docs;
    let col_tree = if state.mode == MongoViewMode::Table {
        build_column_tree(all_docs, state.max_col_depth)
    } else {
        Vec::new()
    };

    // In Table mode, apply column filters, global search, and sorting before pagination.
    let filtered_indices: Option<Vec<usize>> = if state.mode == MongoViewMode::Table {
        let mut active_filters = Vec::new();
        for leaf in iter_leaves(&col_tree) {
            if let Some(raw) = state.column_filters.get(&leaf.path_key) {
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    if let Ok(parsed) = parse_filter(trimmed) {
                        active_filters.push((leaf.segments.clone(), typed(parsed, leaf.type_class)));
                    }
                }
            }
        }
        let search_q = state.search.trim();
        let has_filters = !active_filters.is_empty() || !search_q.is_empty();
        let mut indices: Vec<usize> = if has_filters {
            all_docs
                .iter()
                .enumerate()
                .filter(|(_, doc)| {
                    if !search_q.is_empty() && !doc_matches_search(doc, search_q) {
                        return false;
                    }
                    active_filters.iter().all(|(segs, expr)| {
                        let cell = mongo_to_cell(doc_field_path(doc, segs));
                        eval_cell(expr, &cell)
                    })
                })
                .map(|(i, _)| i)
                .collect()
        } else {
            (0..all_docs.len()).collect()
        };

        if let Some((sort_key, asc)) = &state.sort_column {
            if let Some(leaf) = iter_leaves(&col_tree)
                .into_iter()
                .find(|l| &l.path_key == sort_key)
            {
                let segs = leaf.segments.clone();
                let asc = *asc;
                indices.sort_by(|&a, &b| {
                    let va = doc_field_path(&all_docs[a], &segs);
                    let vb = doc_field_path(&all_docs[b], &segs);
                    let ord = compare_mongo_opt(va, vb);
                    if asc { ord } else { ord.reverse() }
                });
            }
        }
        Some(indices)
    } else {
        None
    };

    let total_docs = filtered_indices
        .as_ref()
        .map_or(all_docs.len(), |v| v.len());
    let effective_page_size = if state.page_size == 0 {
        total_docs.max(1)
    } else {
        state.page_size.max(1)
    };
    let total_pages = total_docs.div_ceil(effective_page_size).max(1);
    if state.page >= total_pages {
        state.page = total_pages - 1;
    }
    let start = state.page * effective_page_size;
    let end = (start + effective_page_size).min(total_docs);

    let owned_page_docs: Vec<MongoValue>;
    let page_docs: &[MongoValue] = if let Some(indices) = &filtered_indices {
        owned_page_docs = indices[start..end]
            .iter()
            .map(|&i| all_docs[i].clone())
            .collect();
        &owned_page_docs
    } else {
        &all_docs[start..end]
    };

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

                let doc_count = mongo.total_count.unwrap_or(all_docs.len() as u64);
                let doc_count_str = crate::grid::group(doc_count);
                let count_label = if filtered_indices.is_some() && total_docs != all_docs.len() {
                    format!(
                        "{} / {doc_count_str} Docs",
                        crate::grid::group(total_docs as u64)
                    )
                } else {
                    format!("{doc_count_str} Docs")
                };
                let count_resp = ui.label(
                    RichText::new(count_label)
                        .size(TextSize::SM)
                        .color(p.text),
                );
                if let Some(total) = mongo.total_count {
                    count_resp.on_hover_text(format!(
                        "Total documents in collection: {}",
                        crate::grid::group(total)
                    ));
                }

                ui.separator();

                // Page size selector (0 = All)
                let mut selected_ps = state.page_size;
                let selected_ps_text = if selected_ps == 0 {
                    "All".to_string()
                } else {
                    format!("{selected_ps}")
                };
                egui::ComboBox::from_id_salt(ui.scope_id().with("mongo-page-size"))
                    .width(64.0)
                    .selected_text(selected_ps_text)
                    .show_ui(ui, |ui| {
                        for ps in [50usize, 100, 500, 0] {
                            let label = if ps == 0 {
                                "All".to_string()
                            } else {
                                format!("{ps}")
                            };
                            if ui.selectable_value(&mut selected_ps, ps, label).clicked()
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
                    .add_enabled_ui(state.page > 0, |ui| {
                        widgets::icon_button_bordered(ui, Icon::ChevronLeft, "Previous page", 24.0)
                    })
                    .inner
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
                    .add_enabled_ui(state.page + 1 < total_pages, |ui| {
                        widgets::icon_button_bordered(ui, Icon::ChevronRight, "Next page", 24.0)
                    })
                    .inner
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
                widgets::filter_text_edit(ui, &mut state.search, Some(110.0), |te| {
                    te.hint_text("Filter…")
                });

                if state.mode == MongoViewMode::Tree {
                    if ui.button("Expand").on_hover_text("Expand All").clicked() {
                        expand_all_docs(page_docs, &mut state.expanded);
                    }
                    if ui.button("Collapse").on_hover_text("Collapse All").clicked() {
                        state.expanded.clear();
                    }
                } else if state.mode == MongoViewMode::Table {
                    ui.label(
                        RichText::new("Depth")
                            .size(TextSize::SM)
                            .color(p.text_dim),
                    );
                    let mut depth = state.max_col_depth;
                    egui::ComboBox::from_id_salt(ui.scope_id().with("mongo-col-depth"))
                        .width(44.0)
                        .selected_text(format!("{depth}"))
                        .show_ui(ui, |ui| {
                            for d in 1usize..=6 {
                                if ui.selectable_value(&mut depth, d, format!("{d}")).clicked() {
                                    state.max_col_depth = d;
                                }
                            }
                        })
                        .response
                        .on_hover_text("Maximum subdocument nesting depth expanded as columns");

                    let has_col_filters = state.column_filters.values().any(|v| !v.trim().is_empty());
                    if has_col_filters
                        && widgets::icon_text_button(
                            ui,
                            Icon::Filter,
                            "Clear",
                            false,
                            Some(FILTER_ACTIVE),
                        )
                        .on_hover_text("Clear all column filters")
                        .clicked()
                    {
                        state.column_filters.clear();
                        state.page = 0;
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

                if !mongo.is_explain
                    && let Some(coll) = mongo.collection.as_deref().filter(|c| !c.is_empty())
                {
                    if ui
                        .add_enabled(!state.counting_all, egui::Button::new("Count All"))
                        .on_hover_text("Count all documents in this collection")
                        .clicked()
                    {
                        state.counting_all = true;
                        actions.push(MongoViewAction::CountAll(coll.to_string()));
                    }
                    if state.counting_all {
                        ui.add(egui::Spinner::new().size(14.0));
                    } else if let Some(total) = mongo.total_count {
                        let total_str = crate::grid::group(total);
                        ui.label(
                            RichText::new(format!("{total_str} Docs"))
                                .size(TextSize::SM)
                                .strong()
                                .color(p.text),
                        )
                        .on_hover_text(format!("Total documents in collection: {total_str}"));
                    }
                }
            });
        });

    ui.add_space(Space::XS);

    if all_docs.is_empty() || (state.mode != MongoViewMode::Table && page_docs.is_empty()) {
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
            show_table_mode(ui, &col_tree, page_docs, state, actions, &p);
        }
        MongoViewMode::Json => {
            show_json_mode(ui, page_docs, state, actions, &p);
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
    let copy_value_text = mongo_value_copy_text(val);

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

#[derive(Clone, Debug)]
struct ColNode {
    name: String,
    path_key: String,
    segments: Vec<String>,
    children: Vec<ColNode>,
    type_class: TypeClass,
}

impl ColNode {
    fn is_leaf(&self) -> bool {
        self.children.is_empty()
    }

    fn collect_leaves<'a>(&'a self, out: &mut Vec<&'a ColNode>) {
        if self.children.is_empty() {
            out.push(self);
        } else {
            for child in &self.children {
                child.collect_leaves(out);
            }
        }
    }

    fn matches_search(&self, needle: &str) -> bool {
        if needle.is_empty()
            || self.name.to_ascii_lowercase().contains(needle)
            || self.path_key.to_ascii_lowercase().contains(needle)
        {
            return true;
        }
        self.children.iter().any(|c| c.matches_search(needle))
    }
}

fn build_column_tree(docs: &[MongoValue], max_depth: usize) -> Vec<ColNode> {
    build_tree_at_prefix(docs, &[], 1, max_depth.max(1))
}

fn build_tree_at_prefix(
    docs: &[MongoValue],
    prefix: &[String],
    depth: usize,
    max_depth: usize,
) -> Vec<ColNode> {
    let mut seen = HashSet::new();
    let mut names = Vec::new();
    if prefix.is_empty() && docs.iter().any(|d| doc_field(d, "_id").is_some()) {
        seen.insert("_id".to_string());
        names.push("_id".to_string());
    }
    for doc in docs {
        if let Some(MongoValue::Document(fields)) = doc_at_prefix(doc, prefix) {
            for (k, _) in fields {
                if seen.insert(k.clone()) {
                    names.push(k.clone());
                }
            }
        }
    }

    names
        .into_iter()
        .map(|name| {
            let mut segments = prefix.to_vec();
            segments.push(name.clone());
            let path_key = segments.join(".");
            let children = if depth < max_depth && has_non_empty_subdoc(docs, &segments) {
                build_tree_at_prefix(docs, &segments, depth + 1, max_depth)
            } else {
                Vec::new()
            };
            let type_class = if children.is_empty() {
                infer_column_type_class(docs, &segments)
            } else {
                TypeClass::Json
            };
            ColNode {
                name,
                path_key,
                segments,
                children,
                type_class,
            }
        })
        .collect()
}

fn doc_at_prefix<'a>(doc: &'a MongoValue, prefix: &[String]) -> Option<&'a MongoValue> {
    if prefix.is_empty() {
        Some(doc)
    } else {
        doc_field_path(doc, prefix)
    }
}

fn has_non_empty_subdoc(docs: &[MongoValue], segments: &[String]) -> bool {
    docs.iter().any(|doc| {
        matches!(
            doc_field_path(doc, segments),
            Some(MongoValue::Document(fields)) if !fields.is_empty()
        )
    })
}

fn iter_leaves<'a>(nodes: &'a [ColNode]) -> Vec<&'a ColNode> {
    let mut out = Vec::new();
    for n in nodes {
        n.collect_leaves(&mut out);
    }
    out
}

fn prune_visible_tree(nodes: &[ColNode], hidden: &HashSet<String>) -> Vec<ColNode> {
    nodes
        .iter()
        .filter_map(|n| {
            if n.is_leaf() {
                (!hidden.contains(&n.path_key)).then(|| n.clone())
            } else {
                let children = prune_visible_tree(&n.children, hidden);
                if children.is_empty() {
                    None
                } else {
                    Some(ColNode {
                        name: n.name.clone(),
                        path_key: n.path_key.clone(),
                        segments: n.segments.clone(),
                        children,
                        type_class: n.type_class,
                    })
                }
            }
        })
        .collect()
}

fn tree_max_depth(nodes: &[ColNode]) -> usize {
    nodes
        .iter()
        .map(|n| {
            if n.children.is_empty() {
                1
            } else {
                1 + tree_max_depth(&n.children)
            }
        })
        .max()
        .unwrap_or(1)
}

fn doc_field_path<'a>(doc: &'a MongoValue, segments: &[String]) -> Option<&'a MongoValue> {
    let mut cur = doc;
    for seg in segments {
        match cur {
            MongoValue::Document(fields) => {
                cur = fields.iter().find(|(k, _)| k == seg).map(|(_, v)| v)?;
            }
            _ => return None,
        }
    }
    Some(cur)
}

fn mongo_to_cell(val: Option<&MongoValue>) -> CellValue {
    match val {
        None | Some(MongoValue::Null) | Some(MongoValue::Undefined) => CellValue::Null,
        Some(MongoValue::Boolean(b)) => CellValue::Bool(*b),
        Some(MongoValue::Int32(i)) => CellValue::Int(*i as i64),
        Some(MongoValue::Int64(i)) => CellValue::Int(*i),
        Some(MongoValue::Double(f)) => CellValue::Float(*f),
        Some(MongoValue::Decimal128(s)) => s
            .trim()
            .parse::<f64>()
            .map(CellValue::Float)
            .unwrap_or_else(|_| CellValue::Text(s.clone())),
        Some(MongoValue::String(s)) => CellValue::Text(s.clone()),
        Some(MongoValue::ObjectId(id)) => CellValue::Text(id.clone()),
        Some(MongoValue::DateTime(dt)) => CellValue::Text(dt.clone()),
        Some(MongoValue::Regex { pattern, options }) => {
            CellValue::Text(format!("/{pattern}/{options}"))
        }
        Some(other) => CellValue::Text(other.inline_summary(256)),
    }
}

fn infer_column_type_class(docs: &[MongoValue], segments: &[String]) -> TypeClass {
    let mut inferred: Option<TypeClass> = None;
    for doc in docs.iter().take(200) {
        let Some(val) = doc_field_path(doc, segments) else {
            continue;
        };
        let cls = match val {
            MongoValue::Null | MongoValue::Undefined => continue,
            MongoValue::Boolean(_) => TypeClass::Bool,
            MongoValue::Int32(_) | MongoValue::Int64(_) => TypeClass::Int,
            MongoValue::Double(_) => TypeClass::Float,
            MongoValue::Decimal128(_) => TypeClass::Decimal,
            MongoValue::DateTime(_) => TypeClass::DateTime,
            MongoValue::Binary { .. } => TypeClass::Binary,
            MongoValue::Document(_) | MongoValue::Array(_) => TypeClass::Json,
            MongoValue::String(_) | MongoValue::ObjectId(_) | MongoValue::Regex { .. } => {
                TypeClass::Text
            }
        };
        inferred = Some(match inferred {
            None => cls,
            Some(prev) if prev == cls => prev,
            Some(TypeClass::Int) if cls == TypeClass::Float => TypeClass::Float,
            Some(TypeClass::Float) if cls == TypeClass::Int => TypeClass::Float,
            Some(_) => return TypeClass::Text,
        });
    }
    inferred.unwrap_or(TypeClass::Text)
}

fn compare_mongo_opt(a: Option<&MongoValue>, b: Option<&MongoValue>) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let ca = mongo_to_cell(a);
    let cb = mongo_to_cell(b);
    match (ca.is_null(), cb.is_null()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        _ => match (ca.as_f64(), cb.as_f64()) {
            (Some(x), Some(y)) => x.total_cmp(&y),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            _ => ca
                .as_display_string()
                .to_lowercase()
                .cmp(&cb.as_display_string().to_lowercase()),
        },
    }
}

struct TreeColRow<'a> {
    node: &'a ColNode,
    depth: usize,
}

fn flatten_col_tree_rows<'a>(
    nodes: &'a [ColNode],
    depth: usize,
    needle: &str,
    collapsed: &HashSet<String>,
    out: &mut Vec<TreeColRow<'a>>,
) {
    for node in nodes {
        if !node.matches_search(needle) {
            continue;
        }
        out.push(TreeColRow { node, depth });
        let expanded = !needle.is_empty() || !collapsed.contains(&node.path_key);
        if !node.children.is_empty() && expanded {
            flatten_col_tree_rows(&node.children, depth + 1, needle, collapsed, out);
        }
    }
}

struct LeafLayout {
    path_key: String,
    segments: Vec<String>,
    type_class: TypeClass,
    x: f32,
    w: f32,
}

struct HeaderCell {
    label: String,
    path_key: String,
    level: usize,
    row_span: usize,
    x: f32,
    w: f32,
    is_leaf: bool,
}

fn layout_header_cells(
    nodes: &[ColNode],
    level: usize,
    max_levels: usize,
    col_widths: &HashMap<String, f32>,
    cursor_x: &mut f32,
    leaves: &mut Vec<LeafLayout>,
    cells: &mut Vec<HeaderCell>,
) -> f32 {
    let mut total_w = 0.0;
    for node in nodes {
        if node.is_leaf() {
            let w = col_widths
                .get(&node.path_key)
                .copied()
                .unwrap_or(160.0)
                .clamp(70.0, 600.0);
            let x = *cursor_x;
            *cursor_x += w;
            leaves.push(LeafLayout {
                path_key: node.path_key.clone(),
                segments: node.segments.clone(),
                type_class: node.type_class,
                x,
                w,
            });
            cells.push(HeaderCell {
                label: node.name.clone(),
                path_key: node.path_key.clone(),
                level,
                row_span: max_levels - level,
                x,
                w,
                is_leaf: true,
            });
            total_w += w;
        } else {
            let start_x = *cursor_x;
            let span_w = layout_header_cells(
                &node.children,
                level + 1,
                max_levels,
                col_widths,
                cursor_x,
                leaves,
                cells,
            );
            cells.push(HeaderCell {
                label: node.name.clone(),
                path_key: node.path_key.clone(),
                level,
                row_span: 1,
                x: start_x,
                w: span_w,
                is_leaf: false,
            });
            total_w += span_w;
        }
    }
    total_w
}

/// Line height of the columns tree.
const COL_ROW_H: f32 = 22.0;

fn show_table_mode(
    ui: &mut Ui,
    col_tree: &[ColNode],
    page_docs: &[MongoValue],
    state: &mut MongoViewState,
    actions: &mut Vec<MongoViewAction>,
    p: &Palette,
) {
    let all_leaves = iter_leaves(col_tree);
    if all_leaves.is_empty() {
        ui.centered_and_justified(|ui| {
            ui.label(
                RichText::new("Documents have no top-level fields.")
                    .color(p.text_dim)
                    .size(TextSize::MD),
            );
        });
        return;
    }

    let total_leaf_count = all_leaves.len();
    let row_h = 24.0_f32;
    let name_h = 24.0_f32;
    let filter_h = 28.0_f32;

    // Collapsible left Columns TreeView panel (only shown in Table mode).
    let panel_id = ui.scope_id().with(("mongo-table-cols", state.columns_panel_open));
    let left = egui::Panel::left(panel_id)
        .frame(egui::Frame::new().fill(p.panel_bg).stroke(Stroke::new(1.0, p.border)));
    let left = if state.columns_panel_open {
        left.resizable(true)
            .default_size(220.0)
            .size_range(160.0..=360.0)
    } else {
        left.resizable(false).exact_size(28.0)
    };
    let mut jump_to_col: Option<String> = None;
    left.show_inside(ui, |ui| {
        if !state.columns_panel_open {
            ui.vertical_centered(|ui| {
                ui.add_space(6.0);
                if widgets::icon_button_bordered(
                    ui,
                    Icon::ChevronsRight,
                    "Expand Columns panel",
                    20.0,
                )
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
            if widgets::icon_button_bordered(
                ui,
                Icon::ChevronsLeft,
                "Collapse Columns panel",
                20.0,
            )
            .clicked()
            {
                state.columns_panel_open = false;
            }
            ui.label(
                RichText::new(format!("COLUMNS ({total_leaf_count})"))
                    .strong()
                    .size(TextSize::XS)
                    .color(p.text_dim),
            );
        });
        ui.separator();

        ui.horizontal(|ui| {
            let col_w = ui.available_width() - 4.0;
            widgets::filter_text_edit(ui, &mut state.columns_search, Some(col_w), |te| {
                te.hint_text("Filter columns…")
            });
        });
        ui.horizontal(|ui| {
            if ui.small_button("All").clicked() {
                state.hidden_columns.clear();
            }
            if ui.small_button("None").clicked() {
                state.hidden_columns = all_leaves.iter().map(|l| l.path_key.clone()).collect();
                if let Some(first) = all_leaves.first() {
                    state.hidden_columns.remove(&first.path_key);
                }
            }
            if !col_tree.iter().all(|n| n.is_leaf()) {
                if widgets::icon_button_bordered(ui, Icon::Plus, "Expand all groups", 20.0)
                    .clicked()
                {
                    state.collapsed_col_nodes.clear();
                }
                if widgets::icon_button_bordered(ui, Icon::Minus, "Collapse all groups", 20.0)
                    .clicked()
                {
                    for n in col_tree {
                        if !n.is_leaf() {
                            state.collapsed_col_nodes.insert(n.path_key.clone());
                        }
                    }
                }
            }
        });
        ui.separator();

        let needle = state.columns_search.to_ascii_lowercase();
        let mut tree_rows = Vec::new();
        flatten_col_tree_rows(
            col_tree,
            0,
            &needle,
            &state.collapsed_col_nodes,
            &mut tree_rows,
        );

        ui.spacing_mut().item_spacing.y = 0.0;
        ui.spacing_mut().interact_size.y = COL_ROW_H;
        egui::ScrollArea::vertical()
            .id_salt(ui.scope_id().with("mongo-cols-list"))
            .auto_shrink([false, false])
            .show_rows(ui, COL_ROW_H, tree_rows.len(), |ui, range| {
                for idx in range {
                    let row = &tree_rows[idx];
                    let node = row.node;
                    let has_children = !node.children.is_empty();
                    let is_focused = state.focused_column.as_deref() == Some(node.path_key.as_str());

                    let mut desc_leaves = Vec::new();
                    node.collect_leaves(&mut desc_leaves);
                    let visible_desc = desc_leaves
                        .iter()
                        .filter(|l| !state.hidden_columns.contains(&l.path_key))
                        .count();
                    let all_desc_visible = visible_desc == desc_leaves.len();
                    let partial_desc = visible_desc > 0 && visible_desc < desc_leaves.len();

                    // The whole line is one target; the chevron and checkbox sit on top of it.
                    let (rect, response) = ui.allocate_exact_size(
                        vec2(ui.available_width(), COL_ROW_H),
                        Sense::click(),
                    );
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, true, &node.name)
                    });
                    if is_focused {
                        ui.painter().rect_filled(rect, Radius::SM, p.selected);
                    } else if ui.rect_contains_pointer(rect) {
                        ui.painter().rect_filled(rect, Radius::SM, p.hover);
                    }

                    let mut line = ui.new_child(
                        egui::UiBuilder::new()
                            .id_salt(&node.path_key)
                            .max_rect(rect)
                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    );
                    {
                        let ui = &mut line;
                        ui.spacing_mut().item_spacing.x = Space::XS;
                        ui.add_space(Space::XS + row.depth as f32 * 14.0);
                        if has_children {
                            let is_collapsed =
                                needle.is_empty() && state.collapsed_col_nodes.contains(&node.path_key);
                            let icon = if is_collapsed {
                                Icon::ChevronRight
                            } else {
                                Icon::ChevronDown
                            };
                            if widgets::icon_button_sized(ui, icon, "", 18.0).clicked() {
                                if is_collapsed {
                                    state.collapsed_col_nodes.remove(&node.path_key);
                                } else {
                                    state.collapsed_col_nodes.insert(node.path_key.clone());
                                }
                            }
                        } else if !col_tree.iter().all(|n| n.is_leaf()) {
                            ui.add_space(18.0);
                        }

                        let mut checked = all_desc_visible || partial_desc;
                        let cb = egui::Checkbox::new(&mut checked, "").indeterminate(partial_desc);
                        if ui.add(cb).changed() {
                            if all_desc_visible {
                                // Hide all descendant leaves, keeping at least 1 leaf visible overall.
                                let currently_visible = total_leaf_count
                                    .saturating_sub(state.hidden_columns.len());
                                let to_hide = desc_leaves.len();
                                if currently_visible > to_hide {
                                    for l in &desc_leaves {
                                        state.hidden_columns.insert(l.path_key.clone());
                                    }
                                } else {
                                    // Keep the first leaf outside or first leaf of this group.
                                    for l in desc_leaves.iter().skip(1) {
                                        state.hidden_columns.insert(l.path_key.clone());
                                    }
                                }
                            } else {
                                for l in &desc_leaves {
                                    state.hidden_columns.remove(&l.path_key);
                                }
                            }
                        }

                        let label_str = if has_children {
                            format!("{} ({})", node.name, desc_leaves.len())
                        } else {
                            node.name.clone()
                        };
                        let color = if is_focused {
                            p.accent
                        } else if visible_desc > 0 {
                            p.text
                        } else {
                            p.text_dim
                        };
                        let text_rect = ui.available_rect_before_wrap();
                        ui.painter()
                            .with_clip_rect(text_rect.intersect(ui.clip_rect()))
                            .text(
                                pos2(text_rect.left(), rect.center().y),
                                egui::Align2::LEFT_CENTER,
                                label_str,
                                egui::FontId::proportional(TextSize::SM),
                                color,
                            );
                    }
                    if response.clicked() {
                        for l in &desc_leaves {
                            state.hidden_columns.remove(&l.path_key);
                        }
                        if let Some(first_leaf) = desc_leaves.first() {
                            state.focused_column = Some(first_leaf.path_key.clone());
                            jump_to_col = Some(first_leaf.path_key.clone());
                        }
                    }
                }
            });
    });

    let visible_tree = prune_visible_tree(col_tree, &state.hidden_columns);
    let max_levels = tree_max_depth(&visible_tree);
    let mut cursor_x = 0.0_f32;
    let mut leaves = Vec::new();
    let mut header_cells = Vec::new();
    let cols_total_w = layout_header_cells(
        &visible_tree,
        0,
        max_levels,
        &state.col_widths,
        &mut cursor_x,
        &mut leaves,
        &mut header_cells,
    );

    if let Some(target_key) = jump_to_col {
        if let Some(leaf) = leaves.iter().find(|l| l.path_key == target_key) {
            state.scroll_to_col_x = Some(leaf.x);
        }
    }

    let total_hdr_h = max_levels as f32 * name_h + filter_h;

    egui::CentralPanel::default()
        .frame(egui::Frame::new().fill(p.bg))
        .show_inside(ui, |ui| {
            let total_w = cols_total_w.max(ui.available_width());

            let mut hscroll = egui::ScrollArea::horizontal()
                .id_salt(ui.scope_id().with("mongo-table-hscroll"))
                .auto_shrink([false, false]);
            if let Some(offset_x) = state.scroll_to_col_x.take() {
                hscroll = hscroll.horizontal_scroll_offset(offset_x);
            }

            hscroll.show(ui, |ui| {
                // Multi-row grouped header + bottom filter row
                let (hdr_rect, _) =
                    ui.allocate_exact_size(vec2(total_w, total_hdr_h), Sense::hover());
                let hdr_visible = ui.is_rect_visible(hdr_rect);
                if hdr_visible {
                    ui.painter().rect_filled(hdr_rect, 0.0, p.panel_bg);
                    ui.painter().rect_stroke(
                        hdr_rect,
                        0.0,
                        Stroke::new(1.0, p.border),
                        StrokeKind::Inside,
                    );

                    // Draw grouped & leaf name cells
                    for cell in &header_cells {
                        let y0 = hdr_rect.top() + cell.level as f32 * name_h;
                        let y1 = y0 + cell.row_span as f32 * name_h;
                        let x0 = hdr_rect.left() + cell.x;
                        let x1 = x0 + cell.w;
                        let cell_rect = Rect::from_min_max(pos2(x0, y0), pos2(x1, y1));

                        let is_focused = cell.is_leaf
                            && state.focused_column.as_deref() == Some(cell.path_key.as_str());
                        if is_focused {
                            ui.painter().rect_filled(cell_rect, 0.0, p.selected);
                        }

                        // Cell borders
                        ui.painter().line_segment(
                            [pos2(x1, y0), pos2(x1, y1)],
                            Stroke::new(1.0, p.border),
                        );
                        ui.painter().line_segment(
                            [pos2(x0, y1), pos2(x1, y1)],
                            Stroke::new(1.0, p.border),
                        );

                        if cell.is_leaf {
                            // Sort indicator & click-to-sort
                            let sort_dir = state
                                .sort_column
                                .as_ref()
                                .filter(|(k, _)| k == &cell.path_key)
                                .map(|(_, asc)| *asc);
                            let label_text = match sort_dir {
                                Some(true) => format!("{} ▲", cell.label),
                                Some(false) => format!("{} ▼", cell.label),
                                None => cell.label.clone(),
                            };

                            let resize_w = 6.0;
                            let click_rect = Rect::from_min_max(
                                pos2(x0, y0),
                                pos2((x1 - resize_w).max(x0), y1),
                            );
                            let click_resp = ui.interact(
                                click_rect,
                                ui.scope_id().with(("mongo-col-sort", &cell.path_key)),
                                Sense::click(),
                            );
                            if click_resp.hovered() && !is_focused {
                                ui.painter().rect_filled(cell_rect, 0.0, p.hover);
                            }
                            if click_resp.clicked() {
                                state.focused_column = Some(cell.path_key.clone());
                                state.sort_column = match sort_dir {
                                    None => Some((cell.path_key.clone(), true)),
                                    Some(true) => Some((cell.path_key.clone(), false)),
                                    Some(false) => None,
                                };
                                state.page = 0;
                            }

                            // Resize handle on right edge
                            let resize_rect = Rect::from_min_max(
                                pos2((x1 - resize_w).max(x0), y0),
                                pos2(x1 + 2.0, y1),
                            );
                            let resize_resp = ui
                                .interact(
                                    resize_rect,
                                    ui.scope_id().with(("mongo-col-resize", &cell.path_key)),
                                    Sense::drag(),
                                )
                                .on_hover_cursor(CursorIcon::ResizeHorizontal);
                            if resize_resp.dragged() {
                                let new_w = (cell.w + resize_resp.drag_delta().x).clamp(70.0, 600.0);
                                state.col_widths.insert(cell.path_key.clone(), new_w);
                            }

                            let text_clip = Rect::from_min_max(
                                pos2(x0 + 6.0, y0),
                                pos2((x1 - 6.0).max(x0 + 6.0), y1),
                            );
                            ui.painter().with_clip_rect(text_clip).text(
                                pos2(x0 + 6.0, cell_rect.center().y),
                                egui::Align2::LEFT_CENTER,
                                label_text,
                                FontId::proportional(TextSize::SM),
                                if is_focused || sort_dir.is_some() {
                                    p.accent
                                } else {
                                    p.text
                                },
                            );
                        } else {
                            // Parent subdocument group header: centered, bold
                            let text_clip = Rect::from_min_max(
                                pos2(x0 + 6.0, y0),
                                pos2((x1 - 6.0).max(x0 + 6.0), y1),
                            );
                            ui.painter().with_clip_rect(text_clip).text(
                                cell_rect.center(),
                                egui::Align2::CENTER_CENTER,
                                &cell.label,
                                crate::fonts::semibold(TextSize::SM),
                                p.text,
                            );
                        }
                    }

                    // Draw bottom filter row on every visible leaf column
                    let filter_y0 = hdr_rect.top() + max_levels as f32 * name_h;
                    let filter_y1 = hdr_rect.bottom();
                    for (idx, leaf) in leaves.iter().enumerate() {
                        let x0 = hdr_rect.left() + leaf.x;
                        let x1 = x0 + leaf.w;
                        let frect = Rect::from_min_max(pos2(x0, filter_y0), pos2(x1, filter_y1));
                        ui.painter().line_segment(
                            [pos2(x1, filter_y0), pos2(x1, filter_y1)],
                            Stroke::new(1.0, p.border),
                        );
                        render_leaf_filter(ui, frect, idx, leaf, state, p);
                    }
                }

                // Virtualized rows (or empty-filter message)
                if page_docs.is_empty() {
                    ui.add_space(32.0);
                    ui.horizontal(|ui| {
                        ui.add_space(24.0);
                        ui.label(
                            RichText::new("No documents match the active filters.")
                                .color(p.text_dim)
                                .size(TextSize::MD),
                        );
                    });
                    return;
                }

                // Keyboard navigation & Ctrl+C copy for the selected table cell
                if !leaves.is_empty() && !ui.ctx().egui_wants_keyboard_input() {
                    if let Some((sel_row, sel_col_key)) = state.selected_cell.clone() {
                        if sel_row < page_docs.len() {
                            if let Some(sel_col) =
                                leaves.iter().position(|l| l.path_key == sel_col_key)
                            {
                                let mut next_pos: Option<(usize, usize)> = None;
                                let mut copy_pressed = false;
                                let mut escape_pressed = false;
                                ui.input(|i| {
                                    for ev in &i.events {
                                        if matches!(ev, Event::Copy) {
                                            copy_pressed = true;
                                        }
                                    }
                                    if i.key_pressed(Key::Escape) {
                                        escape_pressed = true;
                                    } else if i.key_pressed(Key::ArrowUp) {
                                        next_pos = Some((sel_row.saturating_sub(1), sel_col));
                                    } else if i.key_pressed(Key::ArrowDown) {
                                        next_pos = Some((
                                            (sel_row + 1).min(page_docs.len() - 1),
                                            sel_col,
                                        ));
                                    } else if i.key_pressed(Key::ArrowLeft) {
                                        next_pos = Some((sel_row, sel_col.saturating_sub(1)));
                                    } else if i.key_pressed(Key::ArrowRight) {
                                        next_pos = Some((
                                            sel_row,
                                            (sel_col + 1).min(leaves.len() - 1),
                                        ));
                                    }
                                });
                                if copy_pressed {
                                    if let Some(v) = doc_field_path(
                                        &page_docs[sel_row],
                                        &leaves[sel_col].segments,
                                    ) {
                                        actions.push(MongoViewAction::CopyText(
                                            mongo_value_copy_text(v),
                                        ));
                                    }
                                }
                                if escape_pressed {
                                    state.selected_cell = None;
                                } else if let Some((nr, nc)) = next_pos {
                                    let key = leaves[nc].path_key.clone();
                                    state.selected_cell = Some((nr, key.clone()));
                                    state.focused_column = Some(key);
                                }
                            }
                        }
                    }
                }

                egui::ScrollArea::vertical()
                    .id_salt(ui.scope_id().with("mongo-table-vscroll"))
                    .auto_shrink([false, false])
                    .show_rows(ui, row_h, page_docs.len(), |ui, range| {
                        let mono = FontId::monospace(TextSize::SM);
                        for doc_idx in range {
                            let doc = &page_docs[doc_idx];
                            let (row_rect, row_resp) =
                                ui.allocate_exact_size(vec2(total_w, row_h), Sense::hover());
                            if ui.is_rect_visible(row_rect) {
                                let row_hovered = ui.rect_contains_pointer(row_rect);
                                let bg = if row_hovered {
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

                                for (c_idx, leaf) in leaves.iter().enumerate() {
                                    let x = row_rect.left() + leaf.x;
                                    if c_idx > 0 {
                                        ui.painter().line_segment(
                                            [pos2(x, row_rect.top()), pos2(x, row_rect.bottom())],
                                            Stroke::new(0.5, p.border),
                                        );
                                    }
                                    let cell_rect = Rect::from_min_max(
                                        pos2(x, row_rect.top()),
                                        pos2(x + leaf.w, row_rect.bottom()),
                                    );
                                    let cell_id = ui.scope_id().with((
                                        "mongo-table-cell",
                                        doc_idx,
                                        &leaf.path_key,
                                    ));
                                    let mut cell_resp = ui.interact(cell_rect, cell_id, Sense::click());
                                    let is_selected = state
                                        .selected_cell
                                        .as_ref()
                                        .is_some_and(|(r, k)| *r == doc_idx && k == &leaf.path_key);

                                    if is_selected {
                                        ui.painter().rect_filled(cell_rect, 0.0, p.selected);
                                        ui.painter().rect_stroke(
                                            cell_rect,
                                            0.0,
                                            Stroke::new(1.5, p.accent),
                                            StrokeKind::Inside,
                                        );
                                    }

                                    let val = doc_field_path(doc, &leaf.segments);
                                    let (text, color) = match val {
                                        Some(v) => (v.inline_summary(48), bson_colors(v, p).0),
                                        None => ("—".to_string(), p.text_dim),
                                    };
                                    let is_truncated =
                                        text.ends_with('…') || text.ends_with("...");
                                    let cell_clip = Rect::from_min_max(
                                        pos2(x + 6.0, row_rect.top()),
                                        pos2((x + leaf.w - 6.0).max(x + 6.0), row_rect.bottom()),
                                    );
                                    ui.painter().with_clip_rect(cell_clip).text(
                                        pos2(x + 6.0, row_rect.center().y),
                                        egui::Align2::LEFT_CENTER,
                                        &text,
                                        mono.clone(),
                                        color,
                                    );

                                    if cell_resp.clicked() || cell_resp.secondary_clicked() {
                                        state.selected_cell =
                                            Some((doc_idx, leaf.path_key.clone()));
                                        state.focused_column = Some(leaf.path_key.clone());
                                        cell_resp.request_focus();
                                    }
                                    if cell_resp.double_clicked() {
                                        actions.push(MongoViewAction::EditDocument(doc.clone()));
                                    }
                                    if is_truncated {
                                        if let Some(v) = val {
                                            let full = mongo_value_copy_text(v);
                                            let tip: String = full.chars().take(500).collect();
                                            cell_resp = cell_resp.on_hover_text(tip);
                                        }
                                    }

                                    cell_resp.context_menu(|ui| {
                                        if let Some(v) = val {
                                            if ui.button("Copy Value          Ctrl+C").clicked() {
                                                actions.push(MongoViewAction::CopyText(
                                                    mongo_value_copy_text(v),
                                                ));
                                                ui.close();
                                            }
                                        }
                                        if ui.button("Copy Column Name").clicked() {
                                            actions.push(MongoViewAction::CopyText(
                                                leaf.path_key.clone(),
                                            ));
                                            ui.close();
                                        }
                                        ui.separator();
                                        if ui.button("Copy Document JSON").clicked() {
                                            actions.push(MongoViewAction::CopyText(
                                                doc.to_shell_json(0),
                                            ));
                                            ui.close();
                                        }
                                        if ui.button("View / Edit Document…").clicked() {
                                            actions
                                                .push(MongoViewAction::EditDocument(doc.clone()));
                                            ui.close();
                                        }
                                    });
                                }
                            }
                            let _ = row_resp;
                        }
                    });
            });
        });
}

/// Full text representation used when copying a MongoDB value to the clipboard.
fn mongo_value_copy_text(val: &MongoValue) -> String {
    match val {
        MongoValue::String(s) => s.clone(),
        MongoValue::ObjectId(id) => id.clone(),
        MongoValue::DateTime(dt) => dt.clone(),
        MongoValue::Document(_) | MongoValue::Array(_) => val.to_shell_json(0),
        _ => val.inline_summary(usize::MAX),
    }
}

fn render_leaf_filter(
    ui: &mut Ui,
    rect: Rect,
    col_idx: usize,
    leaf: &LeafLayout,
    state: &mut MongoViewState,
    p: &Palette,
) {
    let base_id = ui.scope_id().with(("mongo-leaf-filter", &leaf.path_key, col_idx));
    let edit_id = base_id.with("edit");
    let text = state.column_filters.entry(leaf.path_key.clone()).or_default();
    let active = !text.trim().is_empty();
    let validation_err = if active {
        validate_filter(text, leaf.type_class).err()
    } else {
        None
    };
    let invalid = validation_err.is_some();

    let frame = Rect::from_min_max(
        pos2(rect.left() + 4.0, rect.top() + 3.0),
        pos2((rect.right() - 26.0).max(rect.left() + 24.0), rect.bottom() - 3.0),
    );
    let button = Rect::from_min_size(
        pos2(frame.right() + 2.0, frame.top()),
        vec2(20.0, frame.height()),
    );

    let focused = ui.memory(|m| m.has_focus(edit_id));
    let stroke = if invalid {
        Stroke::new(1.5, p.deleted)
    } else if active {
        Stroke::new(1.5, FILTER_ACTIVE)
    } else if focused {
        Stroke::new(1.0, p.accent)
    } else {
        Stroke::new(1.0, p.border)
    };
    let fill = if invalid { p.diff_removed_bg } else { p.bg };
    ui.painter()
        .rect(frame, Radius::SM, fill, stroke, StrokeKind::Inside);

    let mut inner = frame.shrink2(vec2(4.0, 0.0));
    if active {
        inner.max.x -= 16.0;
    }
    let edit_w = inner.width().max(8.0);
    let mut response = ui
        .scope_builder(
            egui::UiBuilder::new()
                .max_rect(inner)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
            |ui| {
                ui.spacing_mut().interact_size.y = 0.0;
                ui.add(
                    egui::TextEdit::singleline(text)
                        .id(edit_id)
                        .font(FontId::proportional(TextSize::SM))
                        .frame(egui::Frame::NONE)
                        .margin(egui::Margin::ZERO)
                        .desired_width(edit_w)
                        .hint_text("Filter")
                        .align(egui::Align2::LEFT_CENTER),
                )
            },
        )
        .inner;
    if let Some(err) = &validation_err {
        response = response.on_hover_text(err);
    }
    if response.changed() {
        state.page = 0;
    }

    if active {
        let clear = Rect::from_center_size(
            Pos2::new(frame.right() - 9.0, frame.center().y),
            vec2(14.0, 14.0),
        );
        let r = ui
            .interact(clear, base_id.with("clear"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        paint_icon(
            ui.painter(),
            clear,
            Icon::Close,
            if r.hovered() { p.text } else { p.text_dim },
        );
        if r.clicked() {
            text.clear();
            state.page = 0;
        }
    }

    let menu = ui
        .interact(button, base_id.with("menu"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text("Filter operators");
    if menu.hovered()
        || egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&menu))
    {
        ui.painter().rect_filled(button, Radius::SM, p.hover);
    }
    paint_icon(
        ui.painter(),
        button,
        Icon::ChevronDown,
        if invalid {
            p.deleted
        } else if active {
            FILTER_ACTIVE
        } else {
            p.text_dim
        },
    );
    if menu.clicked() {
        state.filter_menu_input.clear();
    }
    let value_input = &mut state.filter_menu_input;
    egui::Popup::menu(&menu)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            if let Some(expr) =
                widgets::filter_menu(ui, &leaf.path_key, leaf.type_class, value_input)
            {
                *text = expr;
                state.page = 0;
                ui.close();
            }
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
    state: &mut MongoViewState,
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

    let mut active_idx = 0usize;
    ui.horizontal(|ui| {
        if ui.button("Copy All JSON").clicked() {
            actions.push(MongoViewAction::CopyText(all_json.clone()));
        }
        ui.label(
            RichText::new(format!("{} documents on page", page_docs.len()))
                .size(TextSize::XS)
                .color(p.text_dim),
        );

        ui.separator();
        if ui
            .selectable_label(state.json_line_numbers, t!("mcp.ui.line_numbers").as_ref())
            .pointer()
            .clicked()
        {
            state.json_line_numbers = !state.json_line_numbers;
        }
        if ui
            .selectable_label(state.json_word_wrap, t!("mcp.ui.word_wrap").as_ref())
            .pointer()
            .clicked()
        {
            state.json_word_wrap = !state.json_word_wrap;
        }

        ui.separator();
        widgets::filter_text_edit(ui, &mut state.json_search, Some(150.0), |te| {
            te.hint_text(t!("mcp.ui.search_hint").as_ref())
        });
        if !state.json_search.trim().is_empty() {
            let lower_t = all_json.to_ascii_lowercase();
            let lower_q = state.json_search.trim().to_ascii_lowercase();
            let count = lower_t.match_indices(&lower_q).count();
            let cur = if count == 0 {
                0
            } else {
                active_idx = state.json_search_match_idx % count;
                active_idx + 1
            };
            ui.label(
                RichText::new(format!("{cur}/{count}"))
                    .monospace()
                    .size(TextSize::XS)
                    .color(if count == 0 { p.deleted } else { p.text_dim }),
            );
            if count > 0 {
                if widgets::icon_button_bordered(ui, Icon::ChevronUp, "Previous match", 20.0)
                    .clicked()
                {
                    state.json_search_match_idx =
                        (state.json_search_match_idx + count - 1) % count;
                    active_idx = state.json_search_match_idx % count;
                }
                if widgets::icon_button_bordered(ui, Icon::ChevronDown, "Next match", 20.0)
                    .clicked()
                {
                    state.json_search_match_idx = (state.json_search_match_idx + 1) % count;
                    active_idx = state.json_search_match_idx % count;
                }
            }
        }
    });

    ui.add_space(Space::XS);

    let code_h = ui.available_height().max(120.0);
    code_format::render_code_viewport(
        ui,
        *p,
        ui.scope_id().with("mongo-json-scroll"),
        &all_json,
        ContentKind::Json,
        p.text,
        state.json_line_numbers,
        state.json_word_wrap,
        &state.json_search,
        active_idx,
        code_h,
    );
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

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_docs() -> Vec<MongoValue> {
        vec![
            MongoValue::Document(vec![
                ("_id".into(), MongoValue::ObjectId("aaa".into())),
                ("count".into(), MongoValue::Int32(5)),
                (
                    "contractInfo".into(),
                    MongoValue::Document(vec![
                        ("contractInfoId".into(), MongoValue::ObjectId("c1".into())),
                        (
                            "customerInfo".into(),
                            MongoValue::Document(vec![
                                ("name".into(), MongoValue::String("Acme".into())),
                                ("tier".into(), MongoValue::Int32(2)),
                            ]),
                        ),
                    ]),
                ),
                ("emptyDoc".into(), MongoValue::Document(vec![])),
            ]),
            MongoValue::Document(vec![
                ("_id".into(), MongoValue::ObjectId("bbb".into())),
                ("count".into(), MongoValue::Int32(12)),
                (
                    "contractInfo".into(),
                    MongoValue::Document(vec![
                        ("contractInfoId".into(), MongoValue::ObjectId("c2".into())),
                        ("evervalid".into(), MongoValue::Boolean(true)),
                    ]),
                ),
            ]),
        ]
    }

    #[test]
    fn column_tree_respects_max_depth() {
        let docs = sample_docs();

        let d1 = build_column_tree(&docs, 1);
        let leaves1: Vec<&str> = iter_leaves(&d1).iter().map(|l| l.path_key.as_str()).collect();
        assert_eq!(leaves1, vec!["_id", "count", "contractInfo", "emptyDoc"]);

        let d2 = build_column_tree(&docs, 2);
        let leaves2: Vec<&str> = iter_leaves(&d2).iter().map(|l| l.path_key.as_str()).collect();
        assert_eq!(
            leaves2,
            vec![
                "_id",
                "count",
                "contractInfo.contractInfoId",
                "contractInfo.customerInfo",
                "contractInfo.evervalid",
                "emptyDoc",
            ]
        );
        assert_eq!(tree_max_depth(&d2), 2);

        let d3 = build_column_tree(&docs, 3);
        let leaves3: Vec<&str> = iter_leaves(&d3).iter().map(|l| l.path_key.as_str()).collect();
        assert_eq!(
            leaves3,
            vec![
                "_id",
                "count",
                "contractInfo.contractInfoId",
                "contractInfo.customerInfo.name",
                "contractInfo.customerInfo.tier",
                "contractInfo.evervalid",
                "emptyDoc",
            ]
        );
        assert_eq!(tree_max_depth(&d3), 3);
    }

    #[test]
    fn grouped_header_layout_spans_leaves_and_levels() {
        let docs = sample_docs();
        let tree = build_column_tree(&docs, 2);
        let max_levels = tree_max_depth(&tree);
        let widths = HashMap::new();
        let mut cursor_x = 0.0;
        let mut leaves = Vec::new();
        let mut cells = Vec::new();
        let total_w = layout_header_cells(
            &tree,
            0,
            max_levels,
            &widths,
            &mut cursor_x,
            &mut leaves,
            &mut cells,
        );
        assert_eq!(leaves.len(), 6);
        assert_eq!(total_w, 6.0 * 160.0);

        let id_cell = cells.iter().find(|c| c.path_key == "_id").unwrap();
        assert!(id_cell.is_leaf);
        assert_eq!(id_cell.row_span, 2);

        let ci_cell = cells.iter().find(|c| c.path_key == "contractInfo").unwrap();
        assert!(!ci_cell.is_leaf);
        assert_eq!(ci_cell.row_span, 1);
        assert_eq!(ci_cell.w, 3.0 * 160.0);
    }

    #[test]
    fn nested_leaf_filter_evaluates_correctly() {
        let docs = sample_docs();
        let tree = build_column_tree(&docs, 3);
        let tier_leaf = iter_leaves(&tree)
            .into_iter()
            .find(|l| l.path_key == "contractInfo.customerInfo.tier")
            .unwrap();
        assert_eq!(tier_leaf.type_class, TypeClass::Int);

        let expr = typed(parse_filter(">=2").unwrap(), tier_leaf.type_class);
        assert!(eval_cell(&expr, &mongo_to_cell(doc_field_path(&docs[0], &tier_leaf.segments))));
        assert!(!eval_cell(&expr, &mongo_to_cell(doc_field_path(&docs[1], &tier_leaf.segments))));
    }

    #[test]
    fn mongo_value_copy_text_preserves_full_unquoted_values() {
        let long = "68c176525586b68338a68b1234567890abcdef1234567890abcdef";
        assert_eq!(mongo_value_copy_text(&MongoValue::String(long.into())), long);
        assert_eq!(
            mongo_value_copy_text(&MongoValue::ObjectId("507f1f77bcf86cd799439011".into())),
            "507f1f77bcf86cd799439011"
        );
        assert_eq!(
            mongo_value_copy_text(&MongoValue::DateTime("2023-07-20T21:59:59Z".into())),
            "2023-07-20T21:59:59Z"
        );
        assert_eq!(mongo_value_copy_text(&MongoValue::Int64(42)), "42");
        assert_eq!(mongo_value_copy_text(&MongoValue::Boolean(true)), "true");
    }
}
