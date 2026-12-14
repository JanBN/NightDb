//! SQL editor: syntax highlighting, line numbers and completion.
use egui::text::{CCursor, CCursorRange, LayoutJob, TextFormat};
use egui::{Align2, Color32, FontId, Id, Key, Modifiers, RichText, Ui, pos2, vec2};
use rustdb_core::driver::quote_ident;
use rustdb_core::model::{DatabaseSchema, DbKind};
use rustdb_core::sql::{KEYWORDS, TokenKind, tokenize};

use crate::theme::{Palette, Radius, TextSize};

const MAX_SUGGESTIONS: usize = 12;
/// Highlighting is skipped for scripts too large to re-tokenize every frame.
const HIGHLIGHT_LIMIT: usize = 200_000;

fn font() -> FontId {
    FontId::monospace(TextSize::MD)
}

pub fn highlight(text: &str, kind: DbKind, p: Palette) -> LayoutJob {
    let mut job = LayoutJob::default();
    let format = |color: Color32| TextFormat {
        font_id: font(),
        color,
        line_height: Some(TextSize::MD * 1.55),
        ..Default::default()
    };
    if text.len() > HIGHLIGHT_LIMIT {
        job.append(text, 0.0, format(p.text));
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
    detail: &'static str,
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
            && !rustdb_core::sql::is_keyword(name);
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
    let referenced: Vec<&rustdb_core::model::TableInfo> = schema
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
            items.push((score, Suggestion { insert, detail }));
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

pub struct EditorOutput {
    /// Selected character range; both ends equal the cursor when nothing is selected.
    pub selection: Option<(usize, usize)>,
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
    let p = Palette::of(ui);
    let focused = ui.memory(|m| m.has_focus(id));
    let mut accept = None;
    let mut explicit = false;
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

    let line_count = sql.split('\n').count();
    let gutter_w = line_count.to_string().len().max(2) as f32 * 8.0 + 20.0;
    let mut layouter = |ui: &Ui, text: &dyn egui::TextBuffer, _wrap: f32| {
        let mut job = highlight(text.as_str(), kind, p);
        job.wrap.max_width = f32::INFINITY;
        ui.fonts_mut(|f| f.layout_job(job))
    };

    let mut selection = None;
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
                let mut line = 1;
                let mut new_line = true;
                for row in &galley.rows {
                    if new_line {
                        ui.painter().text(
                            pos2(left + gutter_w - 10.0, origin.y + row.rect().center().y),
                            Align2::RIGHT_CENTER,
                            line.to_string(),
                            FontId::monospace(TextSize::XS),
                            p.text_dim,
                        );
                        line += 1;
                    }
                    new_line = row.ends_with_newline;
                }

                let Some(range) = output.cursor_range else {
                    return;
                };
                let (a, b) = (range.primary.index.0, range.secondary.index.0);
                selection = Some((a.min(b), a.max(b)));

                let typed = ui.input(|i| {
                    i.events.iter().any(|e| {
                        matches!(e, egui::Event::Text(t) if t.chars().all(|c| is_word(c) || c == '.'))
                    }) || i.key_pressed(Key::Backspace) && completion.open
                });
                if (typed || explicit) && a == b {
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
    EditorOutput { selection }
}

fn popup(ui: &mut Ui, id: Id, at: egui::Pos2, completion: &mut Completion) {
    let p = Palette::of(ui);
    egui::Area::new(id.with("completion"))
        .order(egui::Order::Tooltip)
        .fixed_pos(at)
        .constrain(true)
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(280.0);
                ui.spacing_mut().item_spacing.y = 1.0;
                for (i, item) in completion.items.iter().enumerate() {
                    let (rect, _) = ui.allocate_exact_size(vec2(280.0, 22.0), egui::Sense::hover());
                    if i == completion.selected {
                        ui.painter().rect_filled(rect, Radius::SM, p.selected);
                    }
                    ui.painter().text(
                        pos2(rect.left() + 8.0, rect.center().y),
                        Align2::LEFT_CENTER,
                        &item.insert,
                        font(),
                        p.text,
                    );
                    ui.painter().text(
                        pos2(rect.right() - 8.0, rect.center().y),
                        Align2::RIGHT_CENTER,
                        item.detail,
                        FontId::proportional(TextSize::XS),
                        p.text_dim,
                    );
                }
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
    use rustdb_core::model::{ColumnInfo, TableInfo};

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
}
