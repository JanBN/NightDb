//! SQL editor: syntax highlighting, line numbers, completion and search.
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};

use egui::text::{CCursor, CCursorRange, LayoutJob, TextFormat};
use egui::{Align2, Color32, CornerRadius, FontId, Frame, Id, Key, Margin, Modifiers, Pos2, Rect, RichText, Stroke, Ui, pos2, vec2};
use nightdb_core::driver::quote_ident;
use nightdb_core::model::{DatabaseSchema, DbKind};
use nightdb_core::mongo::mongo_complete;
use nightdb_core::mongo_debug::DebugVar;
use nightdb_core::sql::{KEYWORDS, TokenKind, tokenize};

use crate::editor_keys;
use crate::editor_find::{self, Find, occurrences, selection_needle};
use crate::mongo_doc_dialog::highlight_ranges;
use crate::fonts;
use crate::theme::{Palette, Radius, TextSize};

const MAX_SUGGESTIONS: usize = 30;
/// Highlighting is skipped for scripts too large to re-tokenize every frame.
const HIGHLIGHT_LIMIT: usize = 200_000;

pub fn highlight(text: &str, kind: DbKind, p: Palette) -> LayoutJob {
    let mut job = LayoutJob::default();
    let format = |color: Color32| TextFormat {
        font_id: fonts::editor(),
        color,
        line_height: Some(fonts::editor_line_height()),
        ..Default::default()
    };
    if text.len() > HIGHLIGHT_LIMIT {
        job.append(text, 0.0, format(p.text));
        return job;
    }
    if kind == DbKind::Mongo {
        highlight_mongo(text, p, &mut job);
        return job;
    }
    for (token, range) in tokenize(text, kind) {
        let color = match token {
            TokenKind::Keyword => p.accent,
            TokenKind::String => p.added,
            TokenKind::Number => p.modified,
            TokenKind::Comment => p.text_dim,
            TokenKind::QuotedIdent => p.conflict,
            TokenKind::Punct => p.text_dim,
            TokenKind::Ident | TokenKind::Space => p.text,
        };
        let mut f = format(color);
        f.italics = token == TokenKind::Comment;
        job.append(&text[range], 0.0, f);
    }
    job
}

fn is_mongo_keyword(ident: &str) -> bool {
    matches!(
        ident,
        "db" | "use"
            | "show"
            | "console"
            | "print"
            | "JSON"
            | "Math"
            | "Object"
            | "Array"
            | "true"
            | "false"
            | "null"
            | "undefined"
            | "ObjectId"
            | "ISODate"
            | "NumberLong"
            | "NumberInt"
            | "NumberDecimal"
            | "UUID"
            | "BinData"
            | "Timestamp"
            | "RegExp"
            | "let"
            | "const"
            | "var"
            | "function"
            | "for"
            | "while"
            | "if"
            | "else"
            | "try"
            | "catch"
            | "return"
            | "new"
    )
}

fn highlight_mongo(text: &str, p: Palette, job: &mut LayoutJob) {
    let format = |color: Color32, italics: bool| TextFormat {
        font_id: fonts::editor(),
        color,
        italics,
        line_height: Some(fonts::editor_line_height()),
        ..Default::default()
    };
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        let b = bytes[i];

        // Whitespace
        if b.is_ascii_whitespace() {
            let start = i;
            i += 1;
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            job.append(&text[start..i], 0.0, format(p.text, false));
            continue;
        }

        // Line comment: // ...
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            let start = i;
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            job.append(&text[start..i], 0.0, format(p.text_dim, true));
            continue;
        }

        // Block comment: /* ... */
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            job.append(&text[start..i], 0.0, format(p.text_dim, true));
            continue;
        }

        // String literal: '...', "...", or `...`
        if matches!(b, b'\'' | b'"' | b'`') {
            let quote = b;
            let start = i;
            i += 1;
            while i < len {
                if bytes[i] == b'\\' {
                    i += 1;
                    if i < len {
                        // Advance past the escaped UTF-8 char safely.
                        let ch_len = text[i..].chars().next().map_or(1, char::len_utf8);
                        i += ch_len;
                    }
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                let ch_len = text[i..].chars().next().map_or(1, char::len_utf8);
                i += ch_len;
            }
            job.append(&text[start..i], 0.0, format(p.added, false));
            continue;
        }

        // Number literal
        if b.is_ascii_digit()
            || (b == b'-' && i + 1 < len && bytes[i + 1].is_ascii_digit())
        {
            let start = i;
            if b == b'-' {
                i += 1;
            }
            if i + 1 < len && bytes[i] == b'0' && matches!(bytes[i + 1], b'x' | b'X') {
                i += 2;
                while i < len && bytes[i].is_ascii_hexdigit() {
                    i += 1;
                }
            } else {
                while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                    i += 1;
                }
                if i + 1 < len && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
                    i += 1;
                    while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                        i += 1;
                    }
                }
                if i < len && matches!(bytes[i], b'e' | b'E') {
                    let exp = i + 1;
                    let mut j = exp;
                    if j < len && matches!(bytes[j], b'+' | b'-') {
                        j += 1;
                    }
                    if j < len && bytes[j].is_ascii_digit() {
                        i = j + 1;
                        while i < len && bytes[i].is_ascii_digit() {
                            i += 1;
                        }
                    }
                }
            }
            job.append(&text[start..i], 0.0, format(p.modified, false));
            continue;
        }

        // MongoDB $-operator (e.g. $gt, $match, $set)
        if b == b'$' {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let color = if i > start + 1 { p.conflict } else { p.text_dim };
            job.append(&text[start..i], 0.0, format(color, false));
            continue;
        }

        // Identifier / keyword
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'$')
            {
                i += 1;
            }
            let ident = &text[start..i];
            let color = if is_mongo_keyword(ident) {
                p.accent
            } else {
                p.text
            };
            job.append(ident, 0.0, format(color, false));
            continue;
        }

        // Punctuation or multi-byte UTF-8 character
        let start = i;
        let ch_len = text[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
        let color = if b.is_ascii_punctuation() {
            p.text_dim
        } else {
            p.text
        };
        job.append(&text[start..i], 0.0, format(color, false));
    }
}

/// Read-only highlighted SQL (DDL and previews).
pub fn code_view(ui: &mut Ui, sql: &str, kind: DbKind) {
    let p = Palette::of(ui);
    let mut job = highlight(sql, kind, p);
    job.wrap.max_width = f32::INFINITY;
    ui.add(
        egui::Label::new(job)
            .selectable(true)
            .wrap_mode(egui::TextWrapMode::Extend),
    );
}

#[derive(Clone)]
struct Suggestion {
    insert: String,
    detail: Cow<'static, str>,
}

#[derive(Default)]
pub struct Completion {
    open: bool,
    selected: usize,
    /// Character range being replaced.
    replace: (usize, usize),
    items: Vec<Suggestion>,
}

fn byte_of(text: &str, chars: usize) -> usize {
    text.char_indices()
        .nth(chars)
        .map_or(text.len(), |(i, _)| i)
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Suggestions for the word ending at `cursor` (a character index).
fn suggest(
    sql: &str,
    cursor: usize,
    schema: &DatabaseSchema,
    kind: DbKind,
    explicit: bool,
) -> Option<((usize, usize), Vec<Suggestion>)> {
    if kind == DbKind::Mongo {
        return suggest_mongo(sql, cursor, schema);
    }
    let head = &sql[..byte_of(sql, cursor)];
    let prefix: String = head
        .chars()
        .rev()
        .take_while(|&c| is_word(c))
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let before = &head[..head.len() - prefix.len()];
    // `name.` narrows to the columns of that table or alias.
    let qualifier: Option<String> = before.strip_suffix('.').map(|b| {
        let word: Vec<char> = b
            .chars()
            .rev()
            .take_while(|&c| is_word(c) || matches!(c, '"' | '`' | '[' | ']'))
            .collect();
        word.into_iter()
            .rev()
            .collect::<String>()
            .trim_matches(['"', '`', '[', ']'])
            .to_string()
    });
    if prefix.is_empty() && qualifier.is_none() && !explicit {
        return None;
    }
    let low = prefix.to_lowercase();
    let quoted = |name: &str| {
        let plain = !name.is_empty()
            && name.chars().all(|c| is_word(c) && (kind != DbKind::Postgres || !c.is_uppercase()))
            && !nightdb_core::sql::is_keyword(name);
        if plain {
            name.to_string()
        } else {
            quote_ident(kind, name)
        }
    };

    let words: Vec<&str> = sql
        .split(|c: char| !is_word(c))
        .filter(|w| !w.is_empty())
        .collect();
    let referenced: Vec<&nightdb_core::model::TableInfo> = schema
        .tables
        .iter()
        .filter(|t| words.iter().any(|w| w.eq_ignore_ascii_case(&t.name)))
        .collect();

    let mut items: Vec<(u8, Suggestion)> = Vec::new();
    let mut add = |rank: u8, name: &str, insert: String, detail: &'static str| {
        let n = name.to_lowercase();
        let score = if n.starts_with(&low) {
            rank
        } else if !low.is_empty() && n.contains(&low) {
            rank + 10
        } else {
            return;
        };
        if n != low && !items.iter().any(|(_, s)| s.insert == insert) {
            items.push((
                score,
                Suggestion {
                    insert,
                    detail: Cow::Borrowed(detail),
                },
            ));
        }
    };

    if let Some(q) = &qualifier {
        // Resolve `alias.`: the word preceding the alias in the script is the table.
        let table = schema
            .tables
            .iter()
            .find(|t| t.name.eq_ignore_ascii_case(q))
            .or_else(|| {
                words.windows(2).find_map(|w| {
                    let (name, alias) = (w[0], w[1]);
                    alias
                        .eq_ignore_ascii_case(q)
                        .then(|| {
                            schema
                                .tables
                                .iter()
                                .find(|t| t.name.eq_ignore_ascii_case(name))
                        })
                        .flatten()
                })
            });
        match table {
            Some(t) => {
                for c in &t.columns {
                    add(0, &c.name, quoted(&c.name), "column");
                }
            }
            None => {
                for t in &schema.tables {
                    if t.schema.as_deref().is_some_and(|s| s.eq_ignore_ascii_case(q)) {
                        add(1, &t.name, quoted(&t.name), "table");
                    }
                }
            }
        }
    } else {
        for t in &referenced {
            for c in &t.columns {
                add(0, &c.name, quoted(&c.name), "column");
            }
        }
        for t in &schema.tables {
            add(
                1,
                &t.name,
                quoted(&t.name),
                if t.is_view { "view" } else { "table" },
            );
        }
        for k in KEYWORDS {
            // Follow the case the user is typing in.
            let insert = if prefix.chars().next().is_some_and(char::is_lowercase) {
                k.to_lowercase()
            } else {
                k.to_string()
            };
            add(2, k, insert, "keyword");
        }
    }
    items.sort_by(|a, b| (a.0, &a.1.insert).cmp(&(b.0, &b.1.insert)));
    items.truncate(MAX_SUGGESTIONS);
    if items.is_empty() {
        return None;
    }
    let start = cursor - prefix.chars().count();
    Some(((start, cursor), items.into_iter().map(|x| x.1).collect()))
}

fn suggest_mongo(
    text: &str,
    cursor: usize,
    schema: &DatabaseSchema,
) -> Option<((usize, usize), Vec<Suggestion>)> {
    let collections: Vec<String> = schema.tables.iter().map(|t| t.name.clone()).collect();

    let mut seen_fields = BTreeSet::new();
    let mut fields: Vec<(String, String)> = Vec::new();
    let mut seen_indexes = BTreeSet::new();
    let mut indexes: Vec<String> = Vec::new();

    for table in &schema.tables {
        for col in &table.columns {
            if seen_fields.insert(col.name.clone()) {
                fields.push((col.name.clone(), col.data_type.clone()));
            }
        }
        for idx in &table.indexes {
            for col_name in &idx.columns {
                if seen_indexes.insert(col_name.clone()) {
                    indexes.push(col_name.clone());
                }
            }
        }
    }

    let (start, end, mongo_items) = mongo_complete(text, cursor, &collections, &fields, &indexes)?;
    let items = mongo_items
        .into_iter()
        .take(MAX_SUGGESTIONS)
        .map(|s| Suggestion {
            insert: s.insert_text,
            detail: Cow::Owned(s.detail),
        })
        .collect();
    Some(((start, end), items))
}

pub struct EditorDebugInfo<'a> {
    pub tab_id: u64,
    pub breakpoints: &'a BTreeSet<u32>,
    pub paused_line: Option<u32>,
    pub inline_vars: &'a [(String, String, String)],
    pub hover_vars: &'a [DebugVar],
    pub expanded_objects: &'a HashMap<String, Vec<DebugVar>>,
}

pub struct EditorOutput {
    /// Selected character range; both ends equal the cursor when nothing is selected.
    pub selection: Option<(usize, usize)>,
    /// 1-based line number whose breakpoint was toggled in the gutter (or via F9).
    pub toggled_breakpoint: Option<u32>,
    /// Object ID requested to expand from the interactive hover variable popup.
    pub debug_expand_object: Option<String>,
    /// Variable requested to copy as JSON from the interactive hover variable popup.
    pub debug_copy_json: Option<nightdb_core::mongo_debug::DebugVar>,
}

#[derive(Clone)]
struct HoverVarPopupState {
    var_name: String,
    anchor_pos: Pos2,
    last_popup_rect: Option<Rect>,
}

/// The editor fills `ui`; returns where the cursor is.
pub fn sql_editor(
    ui: &mut Ui,
    id: Id,
    sql: &mut String,
    completion: &mut Completion,
    schema: &DatabaseSchema,
    kind: DbKind,
) -> EditorOutput {
    sql_editor_with_debug(ui, id, sql, completion, schema, kind, None)
}

/// The editor fills `ui` with optional debugger breakpoint gutter and paused-line highlight.
pub fn sql_editor_with_debug(
    ui: &mut Ui,
    id: Id,
    sql: &mut String,
    completion: &mut Completion,
    schema: &DatabaseSchema,
    kind: DbKind,
    debug_info: Option<EditorDebugInfo<'_>>,
) -> EditorOutput {
    let p = Palette::of(ui);
    let focused = ui.memory(|m| m.has_focus(id));
    let mut accept = None;
    let mut explicit = false;
    // Before the completion keys, which would swallow Alt+arrows.
    let edited = focused && editor_keys::handle(ui, id, sql, kind, completion.open);
    if edited {
        completion.open = false;
    }
    if focused {
        if completion.open {
            let count = completion.items.len();
            ui.input_mut(|i| {
                if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                    completion.selected = (completion.selected + 1) % count.max(1);
                }
                if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                    completion.selected = (completion.selected + count - 1) % count.max(1);
                }
                if i.consume_key(Modifiers::NONE, Key::Tab) || i.consume_key(Modifiers::NONE, Key::Enter)
                {
                    accept = Some(completion.selected);
                }
                if i.consume_key(Modifiers::NONE, Key::Escape) {
                    completion.open = false;
                }
            });
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::Space)) {
            explicit = true;
        }
    }

    if let Some(index) = accept
        && let Some(item) = completion.items.get(index)
    {
        let (from, to) = completion.replace;
        let range = byte_of(sql, from)..byte_of(sql, to);
        if range.end <= sql.len() {
            sql.replace_range(range, &item.insert);
            let cursor = CCursor::new(from + item.insert.chars().count());
            if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
                state.cursor.set_char_range(Some(CCursorRange::one(cursor)));
                state.store(ui.ctx(), id);
            }
        }
        completion.open = false;
    }

    let find_id = id.with("find");
    let mut find: Find = ui.data_mut(|d| d.get_temp(find_id)).unwrap_or_default();
    // Ctrl+Shift+F belongs to the sidebar search.
    if focused || editor_find::input_has_focus(ui, id) {
        let pressed = |key| ui.input_mut(|i| !i.modifiers.shift && i.consume_key(Modifiers::COMMAND, key));
        let replace = pressed(Key::H);
        if pressed(Key::F) || replace {
            find.replacing = replace;
            find.show(ui, id, sql);
            completion.open = false;
        }
    }
    if find.open {
        let area = ui.available_rect_before_wrap();
        find.bar(ui, id, area, sql, focused);
    }

    // Mark what else reads the same as the selection.
    let needle: Option<String> = egui::TextEdit::load_state(ui.ctx(), id)
        .filter(|_| focused && fonts::highlight_occurrences())
        .and_then(|s| s.cursor.char_range())
        .and_then(|range| selection_needle(sql, range).map(str::to_string));

    let caret = egui::TextEdit::load_state(ui.ctx(), id)
        .filter(|_| focused)
        .and_then(|s| s.cursor.char_range())
        .map(|range| range.primary.index.0);
    let brackets = caret.and_then(|at| editor_keys::bracket_pair(sql, at, kind));

    let has_debug_gutter = debug_info.is_some();
    let line_count = sql.split('\n').count();
    // Breakpoints live in the gutter, so the debugger keeps it.
    let line_numbers = fonts::line_numbers();
    let digit_w = fonts::editor().size * 0.62;
    let gutter_w = if !line_numbers && !has_debug_gutter {
        0.0
    } else {
        line_count.to_string().len().max(2) as f32 * digit_w
            + if has_debug_gutter { 34.0 } else { 20.0 }
    };
    let mut layouter = |ui: &Ui, text: &dyn egui::TextBuffer, _wrap: f32| {
        let mut job = highlight(text.as_str(), kind, p);
        job.wrap.max_width = f32::INFINITY;
        let tint = |c: Color32, alpha: u8| Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), alpha);
        if let Some(pair) = &brackets {
            let mark = tint(p.accent, 75);
            highlight_ranges(&mut job, pair, 0, mark, mark);
        }
        if let Some(needle) = &needle {
            let ranges = occurrences(text.as_str(), needle, false);
            let weak = tint(p.text_dim, 55);
            highlight_ranges(&mut job, &ranges, 0, weak, weak);
        }
        if find.open {
            let ranges = occurrences(text.as_str(), &find.query, true);
            highlight_ranges(&mut job, &ranges, find.current, tint(p.modified, 140), tint(p.modified, 55));
        }
        ui.fonts_mut(|f| f.layout_job(job))
    };

    let mut selection = None;
    let mut toggled_breakpoint = None;
    let mut debug_expand_object = None;
    let mut debug_copy_json = None;
    let toggle_bp_key = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F9));
    let height = ui.available_height();
    egui::ScrollArea::both()
        .id_salt(id.with("scroll"))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.add_space(gutter_w);
                let output = egui::TextEdit::multiline(sql)
                    .id(id)
                    .code_editor()
                    .frame(egui::Frame::NONE)
                    .margin(egui::Margin::symmetric(4, 8))
                    .desired_width(f32::INFINITY)
                    .min_size(vec2(0.0, height))
                    .layouter(&mut layouter)
                    .show(ui);
                let galley = output.galley.clone();
                let origin = output.galley_pos;

                let left = output.text_clip_rect.left() - gutter_w;
                let mut line: u32 = 1;
                let mut new_line = true;
                for row in &galley.rows {
                    if new_line {
                        let row_y = origin.y + row.rect().center().y;
                        let row_top = origin.y + row.rect().top();
                        let row_bottom = origin.y + row.rect().bottom();

                        if let Some(ref dbg) = debug_info {
                            if dbg.paused_line == Some(line) {
                                let highlight_rect = egui::Rect::from_min_max(
                                    pos2(output.text_clip_rect.left(), row_top),
                                    pos2(output.text_clip_rect.right(), row_bottom),
                                );
                                ui.painter().rect_filled(
                                    highlight_rect,
                                    0.0,
                                    Color32::from_rgba_unmultiplied(235, 180, 40, 42),
                                );
                            }

                            let bp_rect = egui::Rect::from_min_max(
                                pos2(left, row_top),
                                pos2(left + gutter_w - 2.0, row_bottom),
                            );
                            let resp = ui.interact(
                                bp_rect,
                                id.with(("bp_gutter", line)),
                                egui::Sense::click(),
                            );
                            if resp.clicked() {
                                toggled_breakpoint = Some(line);
                            }
                            let dot_center = pos2(left + 10.0, row_y);
                            if dbg.breakpoints.contains(&line) {
                                ui.painter().circle_filled(
                                    dot_center,
                                    4.5,
                                    Color32::from_rgb(225, 68, 68),
                                );
                            } else if resp.hovered() {
                                ui.painter().circle_filled(
                                    dot_center,
                                    4.0,
                                    Color32::from_rgba_unmultiplied(225, 68, 68, 95),
                                );
                            }
                            if dbg.paused_line == Some(line) {
                                let arrow = vec![
                                    pos2(dot_center.x - 4.0, dot_center.y - 4.0),
                                    pos2(dot_center.x + 4.5, dot_center.y),
                                    pos2(dot_center.x - 4.0, dot_center.y + 4.0),
                                ];
                                ui.painter().add(egui::Shape::convex_polygon(
                                    arrow,
                                    Color32::from_rgb(245, 195, 50),
                                    egui::Stroke::NONE,
                                ));
                            }
                        }

                        if gutter_w > 0.0 {
                            ui.painter().text(
                                pos2(left + gutter_w - 10.0, row_y),
                                Align2::RIGHT_CENTER,
                                line.to_string(),
                                FontId::monospace(fonts::editor().size - 2.0),
                                p.text_dim,
                            );
                        }

                        // JetBrains-style inline gray variable values at end of executed lines.
                        if let Some(ref dbg) = debug_info
                            && let Some(paused) = dbg.paused_line
                            && line <= paused
                            && !dbg.inline_vars.is_empty()
                        {
                            let line_text = sql.split('\n').nth((line - 1) as usize).unwrap_or("");
                            let mut hints = Vec::new();
                            for (vname, vval, _) in dbg.inline_vars {
                                if contains_ident(line_text, vname) && hints.len() < 3 {
                                    let short_val = truncate_inline(vval, 44);
                                    hints.push(format!("{vname}: {short_val}"));
                                }
                            }
                            if !hints.is_empty() {
                                let hint_str = format!("  // {}", hints.join("  "));
                                let x_pos = (origin.x + row.rect().right() + 12.0)
                                    .max(output.text_clip_rect.left() + 40.0);
                                if x_pos < output.text_clip_rect.right() - 20.0 {
                                    let muted = Color32::from_rgba_unmultiplied(
                                        p.text_dim.r(),
                                        p.text_dim.g(),
                                        p.text_dim.b(),
                                        175,
                                    );
                                    ui.painter().text(
                                        pos2(x_pos, row_y),
                                        Align2::LEFT_CENTER,
                                        hint_str,
                                        FontId::monospace(TextSize::XS),
                                        muted,
                                    );
                                }
                            }
                        }

                        line += 1;
                    }
                    new_line = row.ends_with_newline;
                }

                // VS Code-style interactive hover popup over variables when paused in debugger.
                // Anchored under the variable and kept open while the pointer is inside the popup
                // so arrays/objects can be expanded and scrolled.
                let hover_state_id = id.with("dbg_hover_state");
                let mut hover_state: Option<HoverVarPopupState> =
                    ui.data_mut(|d| d.get_temp(hover_state_id));
                let esc_pressed = ui.input(|i| i.key_pressed(Key::Escape));

                if let Some(ref dbg) = debug_info
                    && dbg.paused_line.is_some()
                    && !dbg.hover_vars.is_empty()
                    && !esc_pressed
                {
                    let pointer = ui.ctx().pointer_hover_pos();
                    let in_popup = pointer.is_some_and(|pos| {
                        hover_state
                            .as_ref()
                            .and_then(|s| s.last_popup_rect)
                            .is_some_and(|r| r.expand(12.0).contains(pos))
                    });

                    if !in_popup {
                        if output.response.hovered()
                            && let Some(pos) = pointer
                        {
                            let rel = pos - origin;
                            let ccursor = galley.cursor_from_pos(rel);
                            let byte_idx = byte_of(sql, ccursor.index.0);
                            if let Some(ident) = ident_at(sql, byte_idx)
                                && dbg.hover_vars.iter().any(|v| v.name == ident)
                            {
                                let same = hover_state
                                    .as_ref()
                                    .is_some_and(|s| s.var_name == ident);
                                if !same {
                                    let caret = galley.pos_from_cursor(ccursor);
                                    let anchor = pos2(
                                        (origin.x + caret.left()).max(8.0),
                                        origin.y + caret.bottom() + 2.0,
                                    );
                                    hover_state = Some(HoverVarPopupState {
                                        var_name: ident.to_string(),
                                        anchor_pos: anchor,
                                        last_popup_rect: None,
                                    });
                                }
                            } else {
                                hover_state = None;
                            }
                        } else {
                            hover_state = None;
                        }
                    }

                    if let Some(ref mut st) = hover_state
                        && let Some(var) = dbg.hover_vars.iter().find(|v| v.name == st.var_name)
                    {
                        let area_resp = egui::Area::new(id.with("dbg_hover_var"))
                            .order(egui::Order::Foreground)
                            .fixed_pos(st.anchor_pos)
                            .constrain(true)
                            .show(ui.ctx(), |ui| {
                                Frame::new()
                                    .fill(p.panel_bg)
                                    .stroke(Stroke::new(1.0, p.border))
                                    .corner_radius(CornerRadius::same(Radius::MD as u8))
                                    .shadow(ui.style().visuals.popup_shadow)
                                    .inner_margin(Margin::same(8))
                                    .show(ui, |ui| {
                                        ui.set_max_width(460.0);
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new(&var.name)
                                                    .monospace()
                                                    .strong()
                                                    .size(TextSize::SM),
                                            );
                                            ui.label(
                                                RichText::new(format!("({})", var.type_name))
                                                    .size(TextSize::XS)
                                                    .color(p.text_dim),
                                            );
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if crate::widgets::icon_text_button(
                                                        ui,
                                                        crate::widgets::Icon::Copy,
                                                        "Copy as JSON",
                                                        false,
                                                        None,
                                                    )
                                                    .clicked()
                                                    {
                                                        debug_copy_json = Some(var.clone());
                                                    }
                                                },
                                            );
                                        });
                                        ui.separator();
                                        egui::ScrollArea::vertical()
                                            .id_salt(id.with("dbg_hover_scroll"))
                                            .max_height(260.0)
                                            .show(ui, |ui| {
                                                if var.expandable {
                                                    match crate::mongo_debug_panel::render_var_row(
                                                        ui,
                                                        var,
                                                        dbg.expanded_objects,
                                                        dbg.tab_id,
                                                        ("hover", 0),
                                                    ) {
                                                        Some(crate::mongo_debug_panel::VarRowAction::Expand(oid)) => {
                                                            debug_expand_object = Some(oid);
                                                        }
                                                        Some(crate::mongo_debug_panel::VarRowAction::CopyAsJson(v)) => {
                                                            debug_copy_json = Some(v);
                                                        }
                                                        None => {}
                                                    }
                                                } else {
                                                    ui.add(
                                                        egui::Label::new(
                                                            RichText::new(&var.value)
                                                                .monospace()
                                                                .size(TextSize::XS)
                                                                .color(p.accent),
                                                        )
                                                        .selectable(true)
                                                        .wrap(),
                                                    );
                                                }
                                            });
                                    });
                            });
                        st.last_popup_rect = Some(area_resp.response.rect);
                    } else {
                        hover_state = None;
                    }
                } else {
                    hover_state = None;
                }

                ui.data_mut(|d| {
                    if let Some(st) = hover_state {
                        d.insert_temp(hover_state_id, st);
                    } else {
                        d.remove::<HoverVarPopupState>(hover_state_id);
                    }
                });

                if find.open
                    && find.jump
                    && let Some(&(start, _)) = occurrences(sql, &find.query, true).get(find.current)
                {
                    let caret = galley.pos_from_cursor(CCursor::new(sql[..start].chars().count()));
                    ui.scroll_to_rect(caret.translate(origin.to_vec2()), Some(egui::Align::Center));
                }
                // Debugger: when the paused line moves, bring it into view (minimal scroll, so a
                // line that is already visible does not jump).
                if let Some(ref dbg) = debug_info
                    && let Some(paused) = dbg.paused_line
                {
                    let scroll_key = id.with("dbg_scrolled_line");
                    let last: Option<u32> = ui.data(|d| d.get_temp(scroll_key));
                    if last != Some(paused) {
                        ui.data_mut(|d| d.insert_temp(scroll_key, paused));
                        let line_start = sql
                            .split_inclusive('\n')
                            .take(paused.saturating_sub(1) as usize)
                            .map(str::len)
                            .sum::<usize>();
                        let caret = galley.pos_from_cursor(CCursor::new(sql[..line_start].chars().count()));
                        ui.scroll_to_rect(caret.translate(origin.to_vec2()), None);
                    }
                }
                // The marks were laid out from last frame's selection.
                let marked = output
                    .cursor_range
                    .filter(|_| output.response.has_focus())
                    .and_then(|range| selection_needle(sql, range));
                let caret_now = output
                    .cursor_range
                    .filter(|_| output.response.has_focus())
                    .map(|range| range.primary.index.0);
                if marked != needle.as_deref() || caret_now != caret {
                    ui.ctx().request_repaint();
                }

                let Some(range) = output.cursor_range else {
                    return;
                };
                if edited {
                    let caret = galley.pos_from_cursor(range.primary);
                    ui.scroll_to_rect(caret.translate(origin.to_vec2()), None);
                }
                let (a, b) = (range.primary.index.0, range.secondary.index.0);
                selection = Some((a.min(b), a.max(b)));
                if toggle_bp_key && has_debug_gutter {
                    let byte_pos = byte_of(sql, a);
                    let cur_line = sql[..byte_pos].bytes().filter(|&b| b == b'\n').count() as u32 + 1;
                    toggled_breakpoint = Some(cur_line);
                }

                let typed = ui.input(|i| {
                    i.events.iter().any(|e| {
                        matches!(e, egui::Event::Text(t) if t.chars().all(|c| is_word(c) || c == '.' || c == '$'))
                    }) || i.key_pressed(Key::Backspace) && completion.open
                });
                if (typed || explicit) && a == b && output.response.has_focus() {
                    match suggest(sql, a, schema, kind, explicit) {
                        Some((replace, items)) => {
                            completion.replace = replace;
                            completion.items = items;
                            completion.selected = 0;
                            completion.open = true;
                        }
                        None => completion.open = false,
                    }
                } else if completion.open && (a < completion.replace.0 || a != completion.replace.1) {
                    completion.open = false;
                }

                if completion.open && output.response.has_focus() {
                    let caret = galley.pos_from_cursor(range.primary);
                    let at = pos2(origin.x + caret.left(), origin.y + caret.bottom() + 4.0);
                    popup(ui, id, at, completion);
                }
            });
        });
    find.jump = false;
    ui.data_mut(|d| d.insert_temp(find_id, find));
    EditorOutput {
        selection,
        toggled_breakpoint,
        debug_expand_object,
        debug_copy_json,
    }
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

fn ident_at(text: &str, byte_idx: usize) -> Option<&str> {
    let bytes = text.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let idx = byte_idx.min(bytes.len().saturating_sub(1));
    if !is_ident_char(bytes[idx]) {
        return None;
    }
    let mut start = idx;
    while start > 0 && is_ident_char(bytes[start - 1]) {
        start -= 1;
    }
    let mut end = idx + 1;
    while end < bytes.len() && is_ident_char(bytes[end]) {
        end += 1;
    }
    let s = &text[start..end];
    if s.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        None
    } else {
        Some(s)
    }
}

fn contains_ident(line: &str, ident: &str) -> bool {
    if ident.is_empty() || !line.contains(ident) {
        return false;
    }
    let bytes = line.as_bytes();
    let mut pos = 0;
    while let Some(found) = line[pos..].find(ident) {
        let start = pos + found;
        let end = start + ident.len();
        let left_ok = start == 0 || !is_ident_char(bytes[start - 1]);
        let right_ok = end == bytes.len() || !is_ident_char(bytes[end]);
        if left_ok && right_ok {
            return true;
        }
        pos = start + 1;
    }
    false
}

fn truncate_inline(s: &str, max_chars: usize) -> String {
    let mut count = 0;
    let mut end = s.len();
    for (i, _) in s.char_indices() {
        if count == max_chars {
            end = i;
            break;
        }
        count += 1;
    }
    if end < s.len() {
        format!("{}…", &s[..end])
    } else {
        s.to_string()
    }
}

fn popup(ui: &mut Ui, id: Id, at: egui::Pos2, completion: &mut Completion) {
    let p = Palette::of(ui);
    egui::Area::new(id.with("completion"))
        .order(egui::Order::Tooltip)
        .fixed_pos(at)
        .constrain(true)
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(400.0);
                ui.spacing_mut().item_spacing.y = 1.0;
                egui::ScrollArea::vertical()
                    .id_salt(id.with("completion-scroll"))
                    .max_height(260.0)
                    .show(ui, |ui| {
                        for (i, item) in completion.items.iter().enumerate() {
                            let (rect, _) =
                                ui.allocate_exact_size(vec2(392.0, 22.0), egui::Sense::hover());
                            if i == completion.selected {
                                ui.painter().rect_filled(rect, Radius::SM, p.selected);
                                ui.scroll_to_rect(rect, None);
                            }
                            ui.painter().text(
                                pos2(rect.left() + 8.0, rect.center().y),
                                Align2::LEFT_CENTER,
                                &item.insert,
                                fonts::editor(),
                                p.text,
                            );
                            ui.painter().text(
                                pos2(rect.right() - 8.0, rect.center().y),
                                Align2::RIGHT_CENTER,
                                item.detail.as_ref(),
                                FontId::proportional(TextSize::XS),
                                p.text_dim,
                            );
                        }
                    });
                ui.label(
                    RichText::new("Tab / Enter to insert · Esc to close")
                        .size(TextSize::XS)
                        .color(p.text_dim),
                );
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use nightdb_core::model::{ColumnInfo, IndexInfo, TableInfo};

    #[test]
    fn suggests_columns_after_alias() {
        let schema = DatabaseSchema {
            tables: vec![TableInfo {
                name: "orders".into(),
                columns: vec![ColumnInfo::named("amount", "REAL")],
                ..Default::default()
            }],
            routines: Vec::new(),
        };
        let sql = "select o.am from orders o";
        let (range, items) = suggest(sql, 11, &schema, DbKind::Sqlite, false).expect("some");
        assert_eq!(range, (9, 11));
        assert_eq!(items[0].insert, "amount");
    }

    #[test]
    fn suggests_mongo_collections_fields_and_operators() {
        let schema = DatabaseSchema {
            tables: vec![TableInfo {
                name: "users".into(),
                columns: vec![
                    ColumnInfo::named("_id", "ObjectId"),
                    ColumnInfo::named("email", "String"),
                    ColumnInfo::named("age", "Int32"),
                ],
                indexes: vec![IndexInfo {
                    name: "idx_age".into(),
                    columns: vec!["age".into()],
                    unique: false,
                    primary: false,
                }],
                ..Default::default()
            }],
            routines: Vec::new(),
        };

        let (_, colls) = suggest("db.us", 5, &schema, DbKind::Mongo, false).expect("collections");
        assert!(colls.iter().any(|s| s.insert == "users" && s.detail == "Collection"));

        let (_, fields) =
            suggest("db.users.find({ ag", 18, &schema, DbKind::Mongo, false).expect("fields");
        assert!(
            fields
                .iter()
                .any(|s| s.insert == "age" && s.detail == "Int32 (indexed)")
        );

        let (_, ops) = suggest("db.users.find({ age: { $g", 25, &schema, DbKind::Mongo, false)
            .expect("operators");
        assert!(ops.iter().any(|s| s.insert == "$gte"));
    }

    #[test]
    fn highlights_mongo_tokens_completely() {
        let ctx = egui::Context::default();
        let p = Palette::for_ctx(&ctx);
        let script = "// query\ndb.users.find({ age: { $gte: 18 }, name: 'Ada', id: ObjectId(\"abc\"), ok: true }); /* done */";
        let job = highlight(script, DbKind::Mongo, p);
        assert_eq!(job.text, script);
        assert!(job.sections.iter().any(|s| s.format.color == p.accent));
        assert!(job.sections.iter().any(|s| s.format.color == p.conflict));
        assert!(job.sections.iter().any(|s| s.format.color == p.added));
        assert!(job.sections.iter().any(|s| s.format.color == p.modified));
        assert!(job.sections.iter().any(|s| s.format.italics && s.format.color == p.text_dim));
    }
}
