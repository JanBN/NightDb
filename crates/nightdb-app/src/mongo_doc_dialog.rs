//! MongoDB Document Viewer / Editor dialog (`JSON | Tree` modes,
//! live Mongo Shell validation, BSON type-guarding, and `replaceOne` by `_id`).

use std::collections::HashSet;

use egui::{Align2, Color32, CornerRadius, FontId, Key, RichText, Sense, Stroke, Ui, pos2, vec2};
use nightdb_core::mongo::{
    MongoTypeWarning, MongoValue, check_mongo_doc_type_safety, parse_mongo_doc_literal,
};
use rust_i18n::t;

use crate::code_format::{self, ContentKind};
use crate::state::SessionKey;
use crate::theme::{Palette, Radius, Space, TextSize};
use crate::widgets::{self, Pointer as _};

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum MongoDocViewMode {
    #[default]
    Json,
    Tree,
}

pub struct MongoDocDialog {
    pub open: bool,
    pub key: Option<SessionKey>,
    pub collection: String,
    pub read_only: bool,
    pub view_mode: MongoDocViewMode,
    pub original: MongoValue,
    pub json_text: String,
    pub parsed_doc: Option<MongoValue>,
    pub parse_error: Option<String>,
    pub type_warnings: Vec<MongoTypeWarning>,
    pub expanded: HashSet<String>,
    pub editing_field: Option<(String, String)>,
    pub search: String,
    pub search_match_idx: usize,
    pub scroll_to_match: bool,
    pub focus_search: bool,
    pub line_numbers: bool,
    pub word_wrap: bool,
}

impl Default for MongoDocDialog {
    fn default() -> Self {
        Self {
            open: false,
            key: None,
            collection: String::new(),
            read_only: false,
            view_mode: MongoDocViewMode::Json,
            original: MongoValue::Null,
            json_text: String::new(),
            parsed_doc: None,
            parse_error: None,
            type_warnings: Vec::new(),
            expanded: HashSet::new(),
            editing_field: None,
            search: String::new(),
            search_match_idx: 0,
            scroll_to_match: false,
            focus_search: false,
            line_numbers: true,
            word_wrap: false,
        }
    }
}

impl MongoDocDialog {
    pub fn open_doc(
        &mut self,
        key: SessionKey,
        collection: String,
        read_only: bool,
        doc: MongoValue,
        initial_mode: MongoDocViewMode,
    ) {
        self.key = Some(key);
        self.collection = collection;
        self.read_only = read_only;
        self.view_mode = initial_mode;
        self.json_text = doc.to_shell_json(0);
        self.original = doc.clone();
        self.parsed_doc = Some(doc);
        self.parse_error = None;
        self.type_warnings.clear();
        self.expanded.clear();
        self.expanded.insert("$".to_string());
        self.editing_field = None;
        self.search.clear();
        self.search_match_idx = 0;
        self.scroll_to_match = false;
        self.focus_search = false;
        self.open = true;
    }
}

pub enum MongoDocAction {
    CopyJson(String),
    UpdateDoc {
        key: SessionKey,
        collection: String,
        id_value: MongoValue,
        new_doc: MongoValue,
    },
}

pub fn show(ctx: &egui::Context, dlg: &mut MongoDocDialog) -> Option<MongoDocAction> {
    if !dlg.open {
        return None;
    }

    let mut action: Option<MongoDocAction> = None;
    let mut open = dlg.open;
    let title = if dlg.collection.is_empty() {
        "Document".to_string()
    } else {
        format!("Document — {}", dlg.collection)
    };

    egui::Window::new(title)
        .id(egui::Id::unique("mongo_doc_editor_window"))
        .open(&mut open)
        .resizable(true)
        .collapsible(false)
        .default_size([680.0, 540.0])
        .min_size([440.0, 340.0])
        .show(ctx, |ui| {
            let p = Palette::of(ui);

            if ctx.input(|i| i.modifiers.command && i.key_pressed(Key::F)) {
                dlg.focus_search = true;
            }

            let search_query = dlg.search.trim().to_string();
            let json_matches = if dlg.view_mode == MongoDocViewMode::Json && !search_query.is_empty()
            {
                find_case_insensitive_matches(&dlg.json_text, &search_query)
            } else {
                Vec::new()
            };
            let match_count = match dlg.view_mode {
                MongoDocViewMode::Json => json_matches.len(),
                MongoDocViewMode::Tree => {
                    if search_query.is_empty() {
                        0
                    } else {
                        let doc_ref = dlg.parsed_doc.as_ref().unwrap_or(&dlg.original);
                        count_tree_matches(doc_ref, &search_query)
                    }
                }
            };
            if match_count == 0 {
                dlg.search_match_idx = 0;
            } else if dlg.search_match_idx >= match_count {
                dlg.search_match_idx = 0;
            }

            // Top bar: JSON | Tree switcher, _id summary, Search, Copy JSON, Reset
            egui::Panel::top("mongo_doc_top_bar")
                .frame(egui::Frame::NONE)
                .show_separator_line(false)
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for (mode, label) in [
                            (MongoDocViewMode::Json, "JSON"),
                            (MongoDocViewMode::Tree, "Tree"),
                        ] {
                            let active = dlg.view_mode == mode;
                            if ui.selectable_label(active, label).clicked() {
                                dlg.view_mode = mode;
                                dlg.editing_field = None;
                                dlg.search_match_idx = 0;
                            }
                        }

                        ui.separator();

                        let id_summary = extract_id(&dlg.original)
                            .map(|v| format!("_id: {}", v.inline_summary(42)))
                            .unwrap_or_else(|| "no _id".to_string());
                        ui.label(
                            RichText::new(id_summary)
                                .monospace()
                                .size(TextSize::XS)
                                .color(p.text_dim),
                        );

                        if dlg.view_mode == MongoDocViewMode::Json {
                            ui.separator();
                            if ui
                                .selectable_label(
                                    dlg.line_numbers,
                                    t!("mcp.ui.line_numbers").as_ref(),
                                )
                                .pointer()
                                .clicked()
                            {
                                dlg.line_numbers = !dlg.line_numbers;
                            }
                            if ui
                                .selectable_label(dlg.word_wrap, t!("mcp.ui.word_wrap").as_ref())
                                .pointer()
                                .clicked()
                            {
                                dlg.word_wrap = !dlg.word_wrap;
                            }
                            if !dlg.read_only
                                && ui
                                    .button("Beautify")
                                    .on_hover_text("Format JSON with indentation")
                                    .clicked()
                            {
                                if let Ok(doc) = parse_mongo_doc_literal(&dlg.json_text) {
                                    dlg.json_text = doc.to_shell_json(0);
                                    dlg.type_warnings =
                                        check_mongo_doc_type_safety(&dlg.original, &doc);
                                    dlg.parsed_doc = Some(doc);
                                    dlg.parse_error = None;
                                } else {
                                    dlg.json_text = code_format::beautify(
                                        &dlg.json_text,
                                        ContentKind::Mongo,
                                    );
                                }
                            }
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if !dlg.read_only
                                && ui
                                    .button("Reset")
                                    .on_hover_text("Revert all edits back to original document")
                                    .clicked()
                            {
                                dlg.json_text = dlg.original.to_shell_json(0);
                                dlg.parsed_doc = Some(dlg.original.clone());
                                dlg.parse_error = None;
                                dlg.type_warnings.clear();
                                dlg.editing_field = None;
                            }
                            if ui.button("Copy JSON").clicked() {
                                action = Some(MongoDocAction::CopyJson(dlg.json_text.clone()));
                            }

                            ui.separator();

                            // Search controls (right-to-left order: Clear, Next, Prev, Counter, Input)
                            show_search_controls(
                                ui,
                                &p,
                                egui::Id::unique("mongo_doc_search_input"),
                                &mut dlg.search,
                                &mut dlg.search_match_idx,
                                match_count,
                                &mut dlg.scroll_to_match,
                                &mut dlg.focus_search,
                            );
                        });
                    });

                    ui.separator();
                });

            // Bottom bar: Validation & Type-Guard banner + Footer (Update + Close).
            // Rendered in a bottom panel before CentralPanel so the body takes only the
            // remaining space and never creates a per-frame window height growth loop.
            egui::Panel::bottom("mongo_doc_bottom_bar")
                .frame(egui::Frame::NONE)
                .show_separator_line(false)
                .show(ui, |ui| {
                    if let Some(err) = &dlg.parse_error {
                        ui.add_space(Space::XS);
                        render_banner(ui, &p, p.conflict, format!("Syntax error: {err}"));
                    } else if !dlg.type_warnings.is_empty() {
                        ui.add_space(Space::XS);
                        if dlg.type_warnings.iter().any(|w| w.is_id_change) {
                            render_banner(
                                ui,
                                &p,
                                p.conflict,
                                "_id cannot be modified or removed when updating a document."
                                    .to_string(),
                            );
                        } else {
                            let first = &dlg.type_warnings[0];
                            let extra = dlg.type_warnings.len().saturating_sub(1);
                            let msg = if extra == 0 {
                                format!(
                                    "Type warning at `{}`: {} → {}",
                                    first.path, first.old_type, first.new_type
                                )
                            } else {
                                format!(
                                    "Type warning at `{}`: {} → {} (+{extra} more)",
                                    first.path, first.old_type, first.new_type
                                )
                            };
                            render_banner(ui, &p, p.modified, msg);
                        }
                    }

                    ui.add_space(Space::XS);
                    ui.separator();

                    ui.horizontal(|ui| {
                        if dlg.read_only {
                            ui.label(
                                RichText::new("Read-only view")
                                    .size(TextSize::XS)
                                    .color(p.text_dim),
                            );
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Close").clicked() {
                                dlg.open = false;
                            }

                            let orig_id = extract_id(&dlg.original).cloned();
                            let has_id_change = dlg.type_warnings.iter().any(|w| w.is_id_change);
                            let can_update = !dlg.read_only
                                && dlg.parsed_doc.is_some()
                                && dlg.parse_error.is_none()
                                && !has_id_change
                                && !dlg.collection.is_empty()
                                && dlg.key.is_some()
                                && orig_id.is_some();

                            let update_btn = ui.add_enabled(can_update, egui::Button::new("Update"));
                            if update_btn.clicked()
                                && let (Some(key), Some(id_value), Some(new_doc)) =
                                    (dlg.key.clone(), orig_id, dlg.parsed_doc.clone())
                            {
                                action = Some(MongoDocAction::UpdateDoc {
                                    key,
                                    collection: dlg.collection.clone(),
                                    id_value,
                                    new_doc,
                                });
                                dlg.open = false;
                            }
                        });
                    });
                });

            // Central body: JSON or Tree editor filling the remaining window space
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ui, |ui| match dlg.view_mode {
                    MongoDocViewMode::Json => show_json_editor(ui, dlg, &p, &json_matches),
                    MongoDocViewMode::Tree => show_tree_editor(ui, dlg, &p, &search_query),
                });
        });

    if !open {
        dlg.open = false;
    }
    action
}

fn render_banner(ui: &mut Ui, _p: &Palette, accent: Color32, msg: String) {
    let fill = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 28);
    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, accent))
        .corner_radius(CornerRadius::same(Radius::SM as u8))
        .inner_margin(egui::Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(msg).size(TextSize::XS).color(accent));
        });
}

#[allow(clippy::too_many_arguments)]
pub fn show_search_controls(
    ui: &mut Ui,
    p: &Palette,
    search_id: egui::Id,
    search: &mut String,
    match_idx: &mut usize,
    match_count: usize,
    scroll_to_match: &mut bool,
    focus_search: &mut bool,
) {
    if !search.is_empty() {
        if widgets::icon_button(ui, widgets::Icon::Close, "Clear search (Esc)").clicked() {
            search.clear();
            *match_idx = 0;
        }
        if ui
            .add_enabled_ui(match_count > 0, |ui| {
                widgets::icon_button_bordered(
                    ui,
                    widgets::Icon::ChevronDown,
                    "Next match (Enter)",
                    20.0,
                )
            })
            .inner
            .clicked()
        {
            *match_idx = (*match_idx + 1) % match_count;
            *scroll_to_match = true;
        }
        if ui
            .add_enabled_ui(match_count > 0, |ui| {
                widgets::icon_button_bordered(
                    ui,
                    widgets::Icon::ChevronUp,
                    "Previous match (Shift+Enter)",
                    20.0,
                )
            })
            .inner
            .clicked()
        {
            *match_idx = if *match_idx == 0 {
                match_count - 1
            } else {
                *match_idx - 1
            };
            *scroll_to_match = true;
        }
        let count_text = if match_count == 0 {
            "0/0".to_string()
        } else {
            format!("{}/{}", *match_idx + 1, match_count)
        };
        let count_color = if match_count == 0 {
            p.conflict
        } else {
            p.text_dim
        };
        ui.label(
            RichText::new(count_text)
                .monospace()
                .size(TextSize::XS)
                .color(count_color),
        );
    }

    let search_resp = widgets::filter_text_edit(ui, search, Some(140.0), |te| {
        te.id(search_id).hint_text("Search… (Ctrl+F)")
    });
    if *focus_search {
        search_resp.request_focus();
        *focus_search = false;
    }
    if search_resp.changed() {
        *match_idx = 0;
        *scroll_to_match = !search.trim().is_empty();
    }
    if search_resp.has_focus() {
        if ui.input(|i| i.key_pressed(Key::Enter)) && match_count > 0 {
            let shift = ui.input(|i| i.modifiers.shift);
            if shift {
                *match_idx = if *match_idx == 0 {
                    match_count - 1
                } else {
                    *match_idx - 1
                };
            } else {
                *match_idx = (*match_idx + 1) % match_count;
            }
            *scroll_to_match = true;
        } else if ui.input(|i| i.key_pressed(Key::Escape)) {
            if !search.is_empty() {
                search.clear();
                *match_idx = 0;
            } else {
                search_resp.surrender_focus();
            }
        }
    }
}

fn show_json_editor(
    ui: &mut Ui,
    dlg: &mut MongoDocDialog,
    p: &Palette,
    matches: &[(usize, usize)],
) {
    let changed = show_json_viewport(
        ui,
        "mongo_doc_json_scroll",
        &mut dlg.json_text,
        dlg.read_only,
        p,
        dlg.line_numbers,
        dlg.word_wrap,
        matches,
        dlg.search_match_idx,
        &mut dlg.scroll_to_match,
    );
    if changed {
        match parse_mongo_doc_literal(&dlg.json_text) {
            Ok(doc) => {
                dlg.type_warnings = check_mongo_doc_type_safety(&dlg.original, &doc);
                dlg.parsed_doc = Some(doc);
                dlg.parse_error = None;
            }
            Err(err) => {
                dlg.parse_error = Some(err);
                dlg.parsed_doc = None;
            }
        }
    }
}

/// Renders syntax-highlighted JSON/Mongo shell text inside a framed scrollable viewport
/// with optional line numbers, word wrap, and search match highlighting.
/// Returns `true` if `text` was modified (only when `read_only` is `false`).
#[allow(clippy::too_many_arguments)]
pub fn show_json_viewport(
    ui: &mut Ui,
    scroll_id: impl std::hash::Hash + std::fmt::Debug,
    text: &mut String,
    read_only: bool,
    p: &Palette,
    line_numbers: bool,
    word_wrap: bool,
    matches: &[(usize, usize)],
    active_idx: usize,
    scroll_to_match: &mut bool,
) -> bool {
    if read_only {
        show_readonly_json_viewport(
            ui,
            scroll_id,
            text,
            p,
            line_numbers,
            word_wrap,
            matches,
            active_idx,
            scroll_to_match,
        );
        return false;
    }

    let p_copy = *p;
    let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, wrap_width: f32| {
        let mut job = code_format::highlight_code(
            buf.as_str(),
            ContentKind::Json,
            p_copy,
            TextSize::SM,
            p_copy.text,
        );
        if !matches.is_empty() {
            highlight_search_in_layout_job(&mut job, matches, active_idx, &p_copy);
        }
        job.wrap.max_width = if word_wrap {
            wrap_width
        } else {
            f32::INFINITY
        };
        ui.fonts_mut(|f| f.layout_job(job))
    };

    let scroll_to = if *scroll_to_match && !matches.is_empty() {
        *scroll_to_match = false;
        matches.get(active_idx).copied()
    } else {
        *scroll_to_match = false;
        None
    };

    let line_count = text.split('\n').count().max(1);
    let gutter_w = if line_numbers {
        line_count.to_string().len().max(2) as f32 * 8.0 + 18.0
    } else {
        0.0
    };

    let mut changed = false;
    egui::Frame::new()
        .fill(p.bg)
        .corner_radius(CornerRadius::same(Radius::MD as u8))
        .inner_margin(egui::Margin::same(8))
        .stroke(Stroke::new(1.0, p.border))
        .show(ui, |ui| {
            let inner_h = ui.available_height().max(80.0);
            egui::ScrollArea::both()
                .id_salt(scroll_id)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        if line_numbers {
                            ui.add_space(gutter_w);
                        }
                        let output = {
                            let out = egui::TextEdit::multiline(text)
                                .code_editor()
                                .frame(egui::Frame::NONE)
                                .margin(egui::Margin::symmetric(4, 4))
                                .desired_width(f32::INFINITY)
                                .min_size(vec2(0.0, inner_h))
                                .layouter(&mut layouter)
                                .show(ui);
                            if out.response.changed() {
                                changed = true;
                            }
                            out
                        };

                        if line_numbers {
                            let left = output.text_clip_rect.left() - gutter_w;
                            let mut line = 1usize;
                            let mut new_line = true;
                            for row in &output.galley.rows {
                                if new_line {
                                    ui.painter().text(
                                        pos2(
                                            left + gutter_w - 8.0,
                                            output.galley_pos.y + row.rect().center().y,
                                        ),
                                        Align2::RIGHT_CENTER,
                                        line.to_string(),
                                        FontId::monospace(TextSize::SM),
                                        p.text_dim.gamma_multiply(0.65),
                                    );
                                    line += 1;
                                }
                                new_line = row.ends_with_newline;
                            }
                        }

                        if let Some((m_start, _)) = scroll_to
                            && m_start <= text.len()
                        {
                            let char_idx = text[..m_start].chars().count();
                            let cursor = egui::text::CCursor::new(char_idx);
                            let local_rect = output.galley.pos_from_cursor(cursor);
                            let target_rect = local_rect.translate(output.galley_pos.to_vec2());
                            ui.scroll_to_rect(target_rect.expand(12.0), Some(egui::Align::Center));
                        }
                    });
                });
        });
    changed
}

#[derive(Clone)]
struct VisualJsonLine {
    logical_line: Option<usize>,
    start: usize,
    end: usize,
}

#[derive(Clone)]
struct CachedVisualJsonLines {
    key: (usize, u64, usize),
    rows: std::sync::Arc<Vec<VisualJsonLine>>,
    logical_lines: usize,
}

fn hash_str_fast(s: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.len().hash(&mut h);
    let b = s.as_bytes();
    if b.len() <= 256 {
        b.hash(&mut h);
    } else {
        b[..128].hash(&mut h);
        b[b.len() - 128..].hash(&mut h);
    }
    h.finish()
}

fn build_visual_json_lines(text: &str, wrap_cols: usize) -> (Vec<VisualJsonLine>, usize) {
    let mut rows = Vec::new();
    let mut line_num = 1usize;
    let mut offset = 0usize;

    for raw_line in text.split('\n') {
        let line_len = raw_line.len();
        let line_str = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let clean_len = line_str.len();

        if wrap_cols == usize::MAX || clean_len == 0 {
            rows.push(VisualJsonLine {
                logical_line: Some(line_num),
                start: offset,
                end: offset + clean_len,
            });
        } else {
            let mut cur = 0usize;
            let mut first = true;
            while cur < clean_len {
                let mut end = cur;
                let mut chars = 0usize;
                for (ci, ch) in line_str[cur..].char_indices() {
                    if chars >= wrap_cols {
                        break;
                    }
                    end = cur + ci + ch.len_utf8();
                    chars += 1;
                }
                if end == cur {
                    end = clean_len;
                }
                rows.push(VisualJsonLine {
                    logical_line: first.then_some(line_num),
                    start: offset + cur,
                    end: offset + end,
                });
                first = false;
                cur = end;
            }
        }

        line_num += 1;
        offset += line_len + 1;
    }

    if rows.is_empty() {
        rows.push(VisualJsonLine {
            logical_line: Some(1),
            start: 0,
            end: 0,
        });
    }
    (rows, line_num.saturating_sub(1).max(1))
}

/// Virtualized read-only JSON/Mongo viewer: only syntax-highlights and lays out the
/// visible viewport rows, so even 500+ document arrays render and switch instantaneously.
#[allow(clippy::too_many_arguments)]
fn show_readonly_json_viewport(
    ui: &mut Ui,
    scroll_id: impl std::hash::Hash + std::fmt::Debug,
    text: &str,
    p: &Palette,
    line_numbers: bool,
    word_wrap: bool,
    matches: &[(usize, usize)],
    active_idx: usize,
    scroll_to_match: &mut bool,
) {
    let mono_font = FontId::monospace(TextSize::SM);
    let line_h = (TextSize::SM * 1.48).ceil();
    let char_w = ui
        .fonts_mut(|f| f.glyph_width(&mono_font, '0'))
        .max(6.0);

    egui::Frame::new()
        .fill(p.bg)
        .corner_radius(CornerRadius::same(Radius::MD as u8))
        .inner_margin(egui::Margin::same(8))
        .stroke(Stroke::new(1.0, p.border))
        .show(ui, |ui| {
            let avail_w = ui.available_width();
            let avail_h = ui.available_height().max(80.0);

            let est_gutter = if line_numbers { 56.0 } else { 0.0 };
            let wrap_cols = if word_wrap {
                ((avail_w - est_gutter - 24.0) / char_w).floor().max(24.0) as usize
            } else {
                usize::MAX
            };

            let cache_id = ui.make_persistent_id(&scroll_id).with("ro_json_vlines");
            let text_hash = hash_str_fast(text);
            let cache_key = (text.len(), text_hash, wrap_cols);

            let cached: CachedVisualJsonLines =
                if let Some(prev) = ui.data_mut(|d| d.get_temp::<CachedVisualJsonLines>(cache_id))
                    && prev.key == cache_key
                {
                    prev
                } else {
                    let (rows, logical_lines) = build_visual_json_lines(text, wrap_cols);
                    let built = CachedVisualJsonLines {
                        key: cache_key,
                        rows: std::sync::Arc::new(rows),
                        logical_lines,
                    };
                    ui.data_mut(|d| d.insert_temp(cache_id, built.clone()));
                    built
                };

            let gutter_w = if line_numbers {
                cached.logical_lines.to_string().len().max(2) as f32 * char_w + 16.0
            } else {
                0.0
            };

            let mut scroll_area = if word_wrap {
                egui::ScrollArea::vertical()
            } else {
                egui::ScrollArea::both()
            }
            .id_salt(scroll_id)
            .auto_shrink([false, false]);

            if *scroll_to_match && !matches.is_empty() {
                *scroll_to_match = false;
                if let Some(&(m_start, _)) = matches.get(active_idx) {
                    let target_row = cached
                        .rows
                        .partition_point(|r| r.end <= m_start)
                        .min(cached.rows.len().saturating_sub(1));
                    let offset = (target_row as f32 * line_h - avail_h * 0.4).max(0.0);
                    scroll_area = scroll_area.vertical_scroll_offset(offset);
                }
            } else {
                *scroll_to_match = false;
            }

            scroll_area.show_rows(ui, line_h, cached.rows.len(), |ui, range| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for row_idx in range {
                    let vl = &cached.rows[row_idx];
                    let line_str = &text[vl.start..vl.end];

                    let mut job = code_format::highlight_code(
                        line_str,
                        ContentKind::Json,
                        *p,
                        TextSize::SM,
                        p.text,
                    );
                    if !matches.is_empty() {
                        let first_m = matches.partition_point(|m| m.1 <= vl.start);
                        let mut local_matches = Vec::new();
                        let mut local_active = usize::MAX;
                        for (offset_i, &(ms, me)) in matches[first_m..].iter().enumerate() {
                            if ms >= vl.end {
                                break;
                            }
                            let ls = ms.saturating_sub(vl.start);
                            let le = me.min(vl.end).saturating_sub(vl.start);
                            if le > ls {
                                if first_m + offset_i == active_idx {
                                    local_active = local_matches.len();
                                }
                                local_matches.push((ls, le));
                            }
                        }
                        if !local_matches.is_empty() {
                            highlight_search_in_layout_job(
                                &mut job,
                                &local_matches,
                                local_active,
                                p,
                            );
                        }
                    }
                    job.wrap.max_width = f32::INFINITY;

                    ui.horizontal(|ui| {
                        if line_numbers {
                            let (g_rect, _) =
                                ui.allocate_exact_size(vec2(gutter_w, line_h), egui::Sense::hover());
                            if let Some(ln) = vl.logical_line
                                && ui.is_rect_visible(g_rect)
                            {
                                ui.painter().text(
                                    pos2(g_rect.right() - 10.0, g_rect.center().y),
                                    Align2::RIGHT_CENTER,
                                    ln.to_string(),
                                    mono_font.clone(),
                                    p.text_dim.gamma_multiply(0.65),
                                );
                            }
                        }
                        ui.add(egui::Label::new(job).selectable(true).extend());
                    });
                }
            });
        });
}

#[derive(Clone)]
enum PathSeg {
    Field(String),
    Index(usize),
}

#[derive(Clone)]
struct DocTreeRow {
    path_id: String,
    segments: Vec<PathSeg>,
    depth: usize,
    key_label: String,
    has_children: bool,
    is_expanded: bool,
    is_editable_scalar: bool,
    is_match: bool,
    match_ordinal: Option<usize>,
    value_text: String,
    edit_seed: String,
    type_name: &'static str,
    value_color: Color32,
}

fn show_tree_editor(ui: &mut Ui, dlg: &mut MongoDocDialog, p: &Palette, search_query: &str) {
    let can_edit = !dlg.read_only && dlg.parsed_doc.is_some();
    let doc_ref = dlg.parsed_doc.as_ref().unwrap_or(&dlg.original);
    if let Some((segments, new_str)) = show_doc_tree_viewer_inner(
        ui,
        "mongo_doc_tree_scroll",
        doc_ref,
        &mut dlg.expanded,
        search_query,
        dlg.search_match_idx,
        &mut dlg.scroll_to_match,
        p,
        can_edit,
        Some(&mut dlg.editing_field),
    ) && let Some(doc) = dlg.parsed_doc.as_mut()
    {
        update_at_path(doc, &segments, &new_str);
        dlg.json_text = doc.to_shell_json(0);
        dlg.type_warnings = check_mongo_doc_type_safety(&dlg.original, doc);
        dlg.parse_error = None;
    }
}

/// Renders a read-only `Key | Value | Type` tree view for any `MongoValue` (document or array).
#[allow(clippy::too_many_arguments)]
pub fn show_doc_tree_viewer(
    ui: &mut Ui,
    scroll_id: impl std::hash::Hash + std::fmt::Debug,
    doc: &MongoValue,
    expanded: &mut HashSet<String>,
    search_query: &str,
    search_match_idx: usize,
    scroll_to_match: &mut bool,
    p: &Palette,
) {
    show_doc_tree_viewer_inner(
        ui,
        scroll_id,
        doc,
        expanded,
        search_query,
        search_match_idx,
        scroll_to_match,
        p,
        false,
        None,
    );
}

#[derive(Clone)]
struct CachedTreeRows {
    key: (usize, u64, String, u32),
    rows: std::sync::Arc<Vec<DocTreeRow>>,
}

fn hash_expanded(expanded: &HashSet<String>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut acc = expanded.len() as u64;
    for s in expanded {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        s.hash(&mut h);
        acc ^= h.finish().rotate_left(7);
    }
    acc
}

#[allow(clippy::too_many_arguments)]
fn show_doc_tree_viewer_inner(
    ui: &mut Ui,
    scroll_id: impl std::hash::Hash + std::fmt::Debug,
    doc_ref: &MongoValue,
    expanded: &mut HashSet<String>,
    search_query: &str,
    search_match_idx: usize,
    scroll_to_match: &mut bool,
    p: &Palette,
    can_edit: bool,
    mut editing_field: Option<&mut Option<(String, String)>>,
) -> Option<(Vec<PathSeg>, String)> {
    let rows: std::sync::Arc<Vec<DocTreeRow>> = if !can_edit {
        let tree_cache_id = ui.make_persistent_id(&scroll_id).with("ro_tree_rows");
        let doc_ptr = doc_ref as *const MongoValue as usize;
        let exp_hash = hash_expanded(expanded);
        let theme_sig = (p.bg.r() as u32) << 16 | (p.accent.g() as u32) << 8 | (p.text.b() as u32);
        let key = (doc_ptr, exp_hash, search_query.to_string(), theme_sig);
        if let Some(prev) = ui.data_mut(|d| d.get_temp::<CachedTreeRows>(tree_cache_id))
            && prev.key == key
        {
            prev.rows
        } else {
            let root_label = match doc_ref {
                MongoValue::Array(items) => format!("Array ({})", items.len()),
                _ => "Document".to_string(),
            };
            let mut built = Vec::new();
            let mut match_counter = 0usize;
            flatten_doc_node(
                doc_ref,
                "$",
                Vec::new(),
                0,
                root_label,
                expanded,
                search_query,
                &mut match_counter,
                p,
                &mut built,
            );
            let arc = std::sync::Arc::new(built);
            ui.data_mut(|d| {
                d.insert_temp(
                    tree_cache_id,
                    CachedTreeRows {
                        key,
                        rows: arc.clone(),
                    },
                )
            });
            arc
        }
    } else {
        let root_label = match doc_ref {
            MongoValue::Array(items) => format!("Array ({})", items.len()),
            _ => "Document".to_string(),
        };
        let mut built = Vec::new();
        let mut match_counter = 0usize;
        flatten_doc_node(
            doc_ref,
            "$",
            Vec::new(),
            0,
            root_label,
            expanded,
            search_query,
            &mut match_counter,
            p,
            &mut built,
        );
        std::sync::Arc::new(built)
    };

    let total_w = ui.available_width().max(420.0);
    let key_w = (total_w * 0.34).clamp(130.0, 280.0);
    let type_w = 88.0;
    let val_w = (total_w - key_w - type_w).max(120.0);
    let row_h = 24.0;

    // Header
    let (hdr_rect, _) = ui.allocate_exact_size(vec2(total_w, row_h), Sense::hover());
    if ui.is_rect_visible(hdr_rect) {
        ui.painter().rect_filled(hdr_rect, 0.0, p.panel_bg);
        ui.painter().line_segment(
            [hdr_rect.left_bottom(), hdr_rect.right_bottom()],
            Stroke::new(1.0, p.border),
        );
        let hdr_font = FontId::proportional(TextSize::SM);
        ui.painter().text(
            egui::pos2(hdr_rect.left() + Space::SM, hdr_rect.center().y),
            egui::Align2::LEFT_CENTER,
            "Key",
            hdr_font.clone(),
            p.text,
        );
        ui.painter().text(
            egui::pos2(hdr_rect.left() + key_w + Space::SM, hdr_rect.center().y),
            egui::Align2::LEFT_CENTER,
            "Value",
            hdr_font.clone(),
            p.text,
        );
        ui.painter().text(
            egui::pos2(
                hdr_rect.left() + key_w + val_w + Space::SM,
                hdr_rect.center().y,
            ),
            egui::Align2::LEFT_CENTER,
            "Type",
            hdr_font,
            p.text,
        );
    }

    let mut toggle_path: Option<String> = None;
    let mut commit_edit: Option<(Vec<PathSeg>, String)> = None;
    let mut cancel_edit = false;
    let mut start_edit: Option<(String, String)> = None;

    let mut scroll_area = egui::ScrollArea::vertical()
        .id_salt(scroll_id)
        .auto_shrink([false, false]);
    if *scroll_to_match && !search_query.is_empty() {
        *scroll_to_match = false;
        if let Some(target_idx) = rows
            .iter()
            .position(|r| r.match_ordinal == Some(search_match_idx))
        {
            let avail_h = ui.available_height();
            let offset = (target_idx as f32 * row_h - avail_h * 0.4).max(0.0);
            scroll_area = scroll_area.vertical_scroll_offset(offset);
        }
    } else {
        *scroll_to_match = false;
    }

    scroll_area.show_rows(ui, row_h, rows.len(), |ui, range| {
            let mono = FontId::monospace(TextSize::SM);
            for idx in range {
                let row = &rows[idx];
                let is_editing = editing_field
                    .as_deref()
                    .and_then(|o| o.as_ref())
                    .is_some_and(|(p_id, _)| p_id == &row.path_id);

                let (rect, resp) = ui.allocate_exact_size(vec2(total_w, row_h), Sense::click());
                if ui.is_rect_visible(rect) {
                    let bg = if row.match_ordinal == Some(search_match_idx) {
                        Color32::from_rgba_unmultiplied(p.accent.r(), p.accent.g(), p.accent.b(), 68)
                    } else if row.is_match {
                        Color32::from_rgba_unmultiplied(p.accent.r(), p.accent.g(), p.accent.b(), 28)
                    } else if resp.hovered() {
                        p.hover
                    } else if idx % 2 == 1 {
                        p.row_alt
                    } else {
                        p.bg
                    };
                    ui.painter().rect_filled(rect, 0.0, bg);
                    ui.painter().line_segment(
                        [rect.left_bottom(), rect.right_bottom()],
                        Stroke::new(0.5, p.border),
                    );

                    // Key column
                    let indent = row.depth as f32 * 16.0;
                    let key_x = rect.left() + Space::XS + indent;
                    if row.has_children {
                        let tri = if row.is_expanded { "▼" } else { "▶" };
                        ui.painter().text(
                            egui::pos2(key_x, rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            tri,
                            FontId::proportional(9.0),
                            p.text_dim,
                        );
                    }
                    let key_clip = egui::Rect::from_min_max(
                        egui::pos2(key_x + 14.0, rect.top()),
                        egui::pos2(rect.left() + key_w - 4.0, rect.bottom()),
                    );
                    ui.painter().with_clip_rect(key_clip).text(
                        egui::pos2(key_x + 14.0, rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        &row.key_label,
                        mono.clone(),
                        p.text,
                    );

                    // Value column
                    let val_rect = egui::Rect::from_min_max(
                        egui::pos2(rect.left() + key_w + Space::SM, rect.top() + 2.0),
                        egui::pos2(rect.left() + key_w + val_w - 4.0, rect.bottom() - 2.0),
                    );
                    if is_editing {
                        if let Some(Some((_, edit_buf))) = editing_field.as_deref_mut() {
                            let edit_id = ui.make_persistent_id(("mongo_doc_tree_edit", &row.path_id));
                            let te_resp = ui.put(
                                val_rect,
                                egui::TextEdit::singleline(edit_buf)
                                    .id(edit_id)
                                    .font(mono.clone()),
                            );
                            if !te_resp.has_focus() && ui.input(|i| !i.key_pressed(Key::Escape)) {
                                te_resp.request_focus();
                            }
                            if ui.input(|i| i.key_pressed(Key::Escape)) {
                                cancel_edit = true;
                            } else if te_resp.lost_focus()
                                || ui.input(|i| i.key_pressed(Key::Enter))
                            {
                                commit_edit = Some((row.segments.clone(), edit_buf.clone()));
                            }
                        }
                    } else {
                        ui.painter().with_clip_rect(val_rect).text(
                            egui::pos2(val_rect.left(), rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            &row.value_text,
                            mono.clone(),
                            row.value_color,
                        );
                    }

                    // Type column
                    ui.painter().text(
                        egui::pos2(rect.left() + key_w + val_w + Space::SM, rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        row.type_name,
                        FontId::proportional(TextSize::XS),
                        p.text_dim,
                    );
                }

                if resp.clicked() && row.has_children {
                    if let Some(pos) = resp.interact_pointer_pos() {
                        let indent = row.depth as f32 * 16.0;
                        let tri_max_x = rect.left() + Space::XS + indent + 18.0;
                        if pos.x <= tri_max_x {
                            toggle_path = Some(row.path_id.clone());
                        }
                    }
                }
                if resp.double_clicked() {
                    if row.has_children {
                        toggle_path = Some(row.path_id.clone());
                    } else if can_edit && row.is_editable_scalar && row.path_id != "$._id" {
                        start_edit = Some((row.path_id.clone(), row.edit_seed.clone()));
                    }
                }
            }
        });

    if let Some(path) = toggle_path {
        if !expanded.remove(&path) {
            expanded.insert(path);
        }
    }
    if cancel_edit {
        if let Some(ef) = editing_field {
            *ef = None;
        }
    } else if let Some(pair) = commit_edit {
        if let Some(ef) = editing_field {
            *ef = None;
        }
        return Some(pair);
    } else if let Some(pair) = start_edit {
        if let Some(ef) = editing_field {
            *ef = Some(pair);
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn flatten_doc_node(
    val: &MongoValue,
    path_id: &str,
    segments: Vec<PathSeg>,
    depth: usize,
    key_label: String,
    expanded: &HashSet<String>,
    search_query: &str,
    match_counter: &mut usize,
    p: &Palette,
    out: &mut Vec<DocTreeRow>,
) {
    let value_text = val.inline_summary(96);
    let direct_match = !search_query.is_empty()
        && (contains_case_insensitive(&key_label, search_query)
            || contains_case_insensitive(&value_text, search_query));
    let child_matches = !search_query.is_empty() && subtree_matches(val, search_query);
    if !search_query.is_empty() && !direct_match && !child_matches {
        return;
    }

    let has_children = matches!(
        val,
        MongoValue::Document(f) if !f.is_empty()
    ) || matches!(val, MongoValue::Array(a) if !a.is_empty());
    let is_expanded = expanded.contains(path_id) || child_matches;
    let is_editable_scalar = matches!(
        val,
        MongoValue::String(_)
            | MongoValue::Int32(_)
            | MongoValue::Int64(_)
            | MongoValue::Double(_)
            | MongoValue::Decimal128(_)
            | MongoValue::Boolean(_)
            | MongoValue::DateTime(_)
            | MongoValue::ObjectId(_)
            | MongoValue::Null
            | MongoValue::Undefined
    );

    let match_ordinal = if direct_match {
        let ord = *match_counter;
        *match_counter += 1;
        Some(ord)
    } else {
        None
    };

    out.push(DocTreeRow {
        path_id: path_id.to_string(),
        segments: segments.clone(),
        depth,
        key_label,
        has_children,
        is_expanded,
        is_editable_scalar,
        is_match: direct_match,
        match_ordinal,
        value_text,
        edit_seed: scalar_edit_string(val),
        type_name: val.type_name(),
        value_color: bson_value_color(val, p),
    });

    if !is_expanded {
        return;
    }

    match val {
        MongoValue::Document(fields) => {
            for (k, v) in fields {
                let mut child_segs = segments.clone();
                child_segs.push(PathSeg::Field(k.clone()));
                let child_path = format!("{path_id}.{k}");
                flatten_doc_node(
                    v,
                    &child_path,
                    child_segs,
                    depth + 1,
                    k.clone(),
                    expanded,
                    search_query,
                    match_counter,
                    p,
                    out,
                );
            }
        }
        MongoValue::Array(items) => {
            for (idx, v) in items.iter().enumerate() {
                let mut child_segs = segments.clone();
                child_segs.push(PathSeg::Index(idx));
                let child_path = format!("{path_id}[{idx}]");
                flatten_doc_node(
                    v,
                    &child_path,
                    child_segs,
                    depth + 1,
                    format!("[{idx}]"),
                    expanded,
                    search_query,
                    match_counter,
                    p,
                    out,
                );
            }
        }
        _ => {}
    }
}

fn scalar_edit_string(val: &MongoValue) -> String {
    match val {
        MongoValue::String(s)
        | MongoValue::ObjectId(s)
        | MongoValue::DateTime(s)
        | MongoValue::Decimal128(s) => s.clone(),
        MongoValue::Int32(i) => i.to_string(),
        MongoValue::Int64(i) => i.to_string(),
        MongoValue::Double(f) => f.to_string(),
        MongoValue::Boolean(b) => if *b { "true" } else { "false" }.to_string(),
        MongoValue::Null => "null".to_string(),
        MongoValue::Undefined => "undefined".to_string(),
        _ => String::new(),
    }
}

fn parse_scalar_preserving_type(orig: &MongoValue, input: &str) -> MongoValue {
    match orig {
        MongoValue::Int32(_) => input
            .trim()
            .parse::<i32>()
            .map(MongoValue::Int32)
            .unwrap_or_else(|_| MongoValue::String(input.to_string())),
        MongoValue::Int64(_) => input
            .trim()
            .parse::<i64>()
            .map(MongoValue::Int64)
            .unwrap_or_else(|_| MongoValue::String(input.to_string())),
        MongoValue::Double(_) => input
            .trim()
            .parse::<f64>()
            .map(MongoValue::Double)
            .unwrap_or_else(|_| MongoValue::String(input.to_string())),
        MongoValue::Decimal128(_) => MongoValue::Decimal128(input.trim().to_string()),
        MongoValue::Boolean(_) => match input.trim().to_ascii_lowercase().as_str() {
            "true" => MongoValue::Boolean(true),
            "false" => MongoValue::Boolean(false),
            _ => MongoValue::String(input.to_string()),
        },
        MongoValue::DateTime(_) => MongoValue::DateTime(input.trim().to_string()),
        MongoValue::ObjectId(_) => MongoValue::ObjectId(input.trim().to_string()),
        MongoValue::String(_) => MongoValue::String(input.to_string()),
        MongoValue::Null | MongoValue::Undefined => match input.trim() {
            "null" => MongoValue::Null,
            "undefined" => MongoValue::Undefined,
            "true" => MongoValue::Boolean(true),
            "false" => MongoValue::Boolean(false),
            other => {
                if let Ok(i) = other.parse::<i32>() {
                    MongoValue::Int32(i)
                } else if let Ok(f) = other.parse::<f64>() {
                    MongoValue::Double(f)
                } else {
                    MongoValue::String(input.to_string())
                }
            }
        },
        other => other.clone(),
    }
}

fn update_at_path(root: &mut MongoValue, segments: &[PathSeg], new_str: &str) {
    let mut cur = root;
    for seg in segments {
        match (cur, seg) {
            (MongoValue::Document(fields), PathSeg::Field(k)) => {
                let Some((_, v)) = fields.iter_mut().find(|(fk, _)| fk == k) else {
                    return;
                };
                cur = v;
            }
            (MongoValue::Array(items), PathSeg::Index(i)) => {
                let Some(v) = items.get_mut(*i) else {
                    return;
                };
                cur = v;
            }
            _ => return,
        }
    }
    *cur = parse_scalar_preserving_type(cur, new_str);
}

fn extract_id(doc: &MongoValue) -> Option<&MongoValue> {
    match doc {
        MongoValue::Document(fields) => fields.iter().find(|(k, _)| k == "_id").map(|(_, v)| v),
        _ => None,
    }
}

fn bson_value_color(val: &MongoValue, p: &Palette) -> Color32 {
    let dark = p.bg.r() < 128;
    match val {
        MongoValue::String(_) => {
            if dark {
                Color32::from_rgb(152, 195, 121)
            } else {
                Color32::from_rgb(26, 127, 55)
            }
        }
        MongoValue::ObjectId(_) => {
            if dark {
                Color32::from_rgb(229, 192, 123)
            } else {
                Color32::from_rgb(168, 107, 0)
            }
        }
        MongoValue::Int32(_)
        | MongoValue::Int64(_)
        | MongoValue::Double(_)
        | MongoValue::Decimal128(_) => {
            if dark {
                Color32::from_rgb(97, 175, 239)
            } else {
                Color32::from_rgb(37, 99, 235)
            }
        }
        MongoValue::Boolean(_) => {
            if dark {
                Color32::from_rgb(198, 120, 221)
            } else {
                Color32::from_rgb(130, 80, 223)
            }
        }
        MongoValue::Null | MongoValue::Undefined => p.text_dim,
        MongoValue::DateTime(_) => {
            if dark {
                Color32::from_rgb(86, 182, 194)
            } else {
                Color32::from_rgb(14, 116, 144)
            }
        }
        MongoValue::Binary { .. } | MongoValue::Regex { .. } => p.modified,
        MongoValue::Array(_) | MongoValue::Document(_) => p.text_dim,
    }
}

pub fn find_case_insensitive_matches(haystack: &str, needle: &str) -> Vec<(usize, usize)> {
    if needle.is_empty() || haystack.is_empty() {
        return Vec::new();
    }
    if needle.is_ascii() && haystack.is_ascii() {
        let h_lower = haystack.to_ascii_lowercase();
        let n_lower = needle.to_ascii_lowercase();
        let mut out = Vec::new();
        let mut start = 0;
        while let Some(pos) = h_lower[start..].find(&n_lower) {
            let abs = start + pos;
            let end = abs + n_lower.len();
            out.push((abs, end));
            start = end;
        }
        return out;
    }

    let needle_chars: Vec<char> = needle.chars().flat_map(|c| c.to_lowercase()).collect();
    if needle_chars.is_empty() {
        return Vec::new();
    }

    let h_chars: Vec<(usize, char)> = haystack
        .char_indices()
        .flat_map(|(b_idx, ch)| ch.to_lowercase().map(move |lc| (b_idx, lc)))
        .collect();

    let mut out = Vec::new();
    let mut i = 0;
    while i + needle_chars.len() <= h_chars.len() {
        if h_chars[i..i + needle_chars.len()]
            .iter()
            .zip(needle_chars.iter())
            .all(|((_, hc), nc)| hc == nc)
        {
            let start_byte = h_chars[i].0;
            let end_byte = if i + needle_chars.len() < h_chars.len() {
                h_chars[i + needle_chars.len()].0
            } else {
                haystack.len()
            };
            if end_byte > start_byte {
                out.push((start_byte, end_byte));
            }
            i += needle_chars.len();
        } else {
            i += 1;
        }
    }
    out
}

fn contains_case_insensitive(haystack: &str, needle: &str) -> bool {
    !find_case_insensitive_matches(haystack, needle).is_empty()
}

fn subtree_matches(val: &MongoValue, query: &str) -> bool {
    match val {
        MongoValue::Document(fields) => fields.iter().any(|(k, v)| {
            contains_case_insensitive(k, query)
                || contains_case_insensitive(&v.inline_summary(96), query)
                || subtree_matches(v, query)
        }),
        MongoValue::Array(items) => items.iter().enumerate().any(|(idx, v)| {
            contains_case_insensitive(&format!("[{idx}]"), query)
                || contains_case_insensitive(&v.inline_summary(96), query)
                || subtree_matches(v, query)
        }),
        _ => false,
    }
}

pub fn count_tree_matches(val: &MongoValue, query: &str) -> usize {
    fn walk(val: &MongoValue, key_label: &str, query: &str, count: &mut usize) {
        let value_text = val.inline_summary(96);
        if contains_case_insensitive(key_label, query)
            || contains_case_insensitive(&value_text, query)
        {
            *count += 1;
        }
        match val {
            MongoValue::Document(fields) => {
                for (k, v) in fields {
                    walk(v, k, query, count);
                }
            }
            MongoValue::Array(items) => {
                for (idx, v) in items.iter().enumerate() {
                    walk(v, &format!("[{idx}]"), query, count);
                }
            }
            _ => {}
        }
    }
    let mut count = 0;
    walk(val, "Document", query, &mut count);
    count
}

fn highlight_search_in_layout_job(
    job: &mut egui::text::LayoutJob,
    matches: &[(usize, usize)],
    active_idx: usize,
    p: &Palette,
) {
    let active_bg = Color32::from_rgba_unmultiplied(p.accent.r(), p.accent.g(), p.accent.b(), 120);
    let inactive_bg = Color32::from_rgba_unmultiplied(p.accent.r(), p.accent.g(), p.accent.b(), 45);
    highlight_ranges(job, matches, active_idx, active_bg, inactive_bg);
}

/// Gives the sorted, non-overlapping byte ranges of `job` a background.
pub(crate) fn highlight_ranges(
    job: &mut egui::text::LayoutJob,
    matches: &[(usize, usize)],
    active_idx: usize,
    active_bg: Color32,
    inactive_bg: Color32,
) {
    let mut new_sections = Vec::with_capacity(job.sections.len() + matches.len() * 2);
    let mut m_idx = 0usize;

    for sec in &job.sections {
        let mut cur: usize = sec.byte_range.start.into();
        let sec_end: usize = sec.byte_range.end.into();

        while m_idx < matches.len() && matches[m_idx].1 <= cur {
            m_idx += 1;
        }

        let mut scan_m = m_idx;
        while cur < sec_end {
            while scan_m < matches.len() && matches[scan_m].1 <= cur {
                scan_m += 1;
            }
            if scan_m >= matches.len() || matches[scan_m].0 >= sec_end {
                let mut tail = sec.clone();
                tail.byte_range = egui::text::ByteIndex(cur)..egui::text::ByteIndex(sec_end);
                new_sections.push(tail);
                break;
            }
            let (m_start, m_end) = matches[scan_m];
            if m_start > cur {
                let mut pre = sec.clone();
                pre.byte_range = egui::text::ByteIndex(cur)..egui::text::ByteIndex(m_start);
                new_sections.push(pre);
                cur = m_start;
            }
            let hit_end = m_end.min(sec_end);
            if hit_end > cur {
                let mut hit = sec.clone();
                hit.byte_range = egui::text::ByteIndex(cur)..egui::text::ByteIndex(hit_end);
                hit.format.background = if scan_m == active_idx {
                    active_bg
                } else {
                    inactive_bg
                };
                new_sections.push(hit);
                cur = hit_end;
            }
            if cur >= m_end {
                scan_m += 1;
            }
        }
    }

    job.sections = new_sections;
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;

    fn sample_doc() -> MongoValue {
        MongoValue::Document(vec![
            (
                "_id".to_string(),
                MongoValue::ObjectId("507f1f77bcf86cd799439011".to_string()),
            ),
            ("name".to_string(), MongoValue::String("Alice".to_string())),
            ("age".to_string(), MongoValue::Int32(30)),
            (
                "tags".to_string(),
                MongoValue::Array(vec![
                    MongoValue::String("admin".to_string()),
                    MongoValue::String("ops".to_string()),
                ]),
            ),
        ])
    }

    fn make_harness(mode: MongoDocViewMode, with_error: bool) -> Harness<'static, (bool, MongoDocDialog)> {
        let mut dlg = MongoDocDialog::default();
        let key = SessionKey {
            conn_id: "c1".to_string(),
            database: "testdb".to_string(),
        };
        dlg.open_doc(key, "users".to_string(), false, sample_doc(), mode);
        if with_error {
            dlg.parse_error = Some("Unexpected token".to_string());
        }
        Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, (inited, dlg): &mut (bool, MongoDocDialog)| {
                    if !*inited {
                        crate::fonts::install(ui.ctx());
                        *inited = true;
                    }
                    show(ui.ctx(), dlg);
                },
                (false, dlg),
            )
    }

    fn assert_window_size_stable(mode: MongoDocViewMode, with_error: bool) {
        let mut h = make_harness(mode, with_error);
        for _ in 0..5 {
            h.step();
        }
        let initial = h
            .ctx
            .memory(|m| m.area_rect(egui::Id::unique("mongo_doc_editor_window")))
            .expect("mongo doc dialog rect");

        for _ in 0..30 {
            h.step();
        }
        let after = h
            .ctx
            .memory(|m| m.area_rect(egui::Id::unique("mongo_doc_editor_window")))
            .expect("mongo doc dialog rect");

        assert!(
            (after.width() - initial.width()).abs() < 1.0,
            "MongoDocDialog width grew from {} to {} (mode={mode:?}, with_error={with_error})",
            initial.width(),
            after.width()
        );
        assert!(
            (after.height() - initial.height()).abs() < 1.0,
            "MongoDocDialog height grew from {} to {} (mode={mode:?}, with_error={with_error})",
            initial.height(),
            after.height()
        );
    }

    #[test]
    fn doc_dialog_does_not_grow_over_frames_in_json_mode() {
        assert_window_size_stable(MongoDocViewMode::Json, false);
        assert_window_size_stable(MongoDocViewMode::Json, true);
    }

    #[test]
    fn doc_dialog_does_not_grow_over_frames_in_tree_mode() {
        assert_window_size_stable(MongoDocViewMode::Tree, false);
    }

    #[test]
    fn search_matches_case_insensitive_and_utf8() {
        let text = r#"{"name": "Gemerská Hôrka", "city": "GEMERSKÁ HÔRKA"}"#;
        let hits = find_case_insensitive_matches(text, "hôrka");
        assert_eq!(hits.len(), 2);
        assert_eq!(&text[hits[0].0..hits[0].1], "Hôrka");
        assert_eq!(&text[hits[1].0..hits[1].1], "HÔRKA");
    }

    #[test]
    fn doc_dialog_search_stable_in_json_and_tree_modes() {
        for mode in [MongoDocViewMode::Json, MongoDocViewMode::Tree] {
            let mut h = make_harness(mode, false);
            h.state_mut().1.search = "admin".to_string();
            h.state_mut().1.scroll_to_match = true;
            for _ in 0..10 {
                h.step();
            }
            let rect = h
                .ctx
                .memory(|m| m.area_rect(egui::Id::unique("mongo_doc_editor_window")))
                .expect("mongo doc dialog rect");
            assert!(rect.width() >= 440.0 && rect.height() >= 340.0);
        }
    }
}
