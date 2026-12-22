//! Search inside the code editor, and the ranges it and the selection highlight mark.
use egui::text::{CCursor, CCursorRange};
use egui::{FontId, Id, Key, Modifiers, Rect, RichText, Stroke, Ui, pos2};

use crate::theme::{Palette, Radius, TextSize};
use crate::widgets::{self, Icon};

/// Longer selections are not worth marking elsewhere.
const MAX_NEEDLE_CHARS: usize = 200;
const BAR_WIDTH: f32 = 340.0;

#[derive(Clone, Default)]
pub struct Find {
    pub open: bool,
    pub query: String,
    /// Index of the active match.
    pub current: usize,
    /// Set when the editor should scroll to the active match.
    pub jump: bool,
    /// Whether the replace row is shown (Ctrl+H).
    pub replacing: bool,
    replacement: String,
    /// Byte offset the search started from.
    anchor: usize,
    focus: bool,
}

fn input_id(editor: Id) -> Id {
    editor.with("find_input")
}

pub fn input_has_focus(ui: &Ui, editor: Id) -> bool {
    ui.memory(|m| m.has_focus(input_id(editor)))
}

/// Byte ranges of the non-overlapping occurrences of `needle` in `text`.
pub fn occurrences(text: &str, needle: &str, ignore_case: bool) -> Vec<(usize, usize)> {
    if needle.is_empty() {
        return Vec::new();
    }
    if !ignore_case {
        return text
            .match_indices(needle)
            .map(|(start, hit)| (start, start + hit.len()))
            .collect();
    }
    // Compared char by char: lowercasing a whole string can shift byte offsets.
    let lower = |c: char| c.to_lowercase().next().unwrap_or(c);
    let needle: Vec<char> = needle.chars().map(lower).collect();
    let mut found = Vec::new();
    let mut taken = 0;
    for (start, _) in text.char_indices() {
        if start < taken {
            continue;
        }
        let mut rest = text[start..].chars();
        let mut len = 0;
        let hit = needle.iter().all(|&n| {
            rest.next().is_some_and(|c| {
                len += c.len_utf8();
                lower(c) == n
            })
        });
        if hit {
            taken = start + len;
            found.push((start, taken));
        }
    }
    found
}

/// The selected text, if it is something worth marking elsewhere.
pub fn selection_needle(text: &str, range: CCursorRange) -> Option<&str> {
    let (a, b) = (range.primary.index.0, range.secondary.index.0);
    let (from, to) = (a.min(b), a.max(b));
    if from == to || to - from > MAX_NEEDLE_CHARS {
        return None;
    }
    let byte = |chars: usize| {
        text.char_indices()
            .nth(chars)
            .map_or(text.len(), |(i, _)| i)
    };
    let selected = &text[byte(from)..byte(to)];
    (!selected.trim().is_empty() && !selected.contains('\n')).then_some(selected)
}

impl Find {
    /// Opens the bar (or returns to it), searching for the selection if there is one.
    pub fn show(&mut self, ui: &Ui, editor: Id, text: &str) {
        let range = egui::TextEdit::load_state(ui.ctx(), editor).and_then(|s| s.cursor.char_range());
        if let Some(range) = range {
            let at = range.primary.index.0.min(range.secondary.index.0);
            self.anchor = text.char_indices().nth(at).map_or(text.len(), |(i, _)| i);
            if let Some(needle) = selection_needle(text, range) {
                self.query = needle.to_string();
            }
        }
        self.open = true;
        self.focus = true;
        self.seek(text);
    }

    /// Activates the first match at or after the anchor, wrapping to the top.
    fn seek(&mut self, text: &str) {
        self.current = occurrences(text, &self.query, true)
            .iter()
            .position(|&(start, _)| start >= self.anchor)
            .unwrap_or(0);
        self.jump = true;
    }

    fn close(&mut self, ui: &Ui, editor: Id, text: &str) {
        self.open = false;
        // The cursor lands behind the match but selects nothing: Run would execute a selection.
        if let Some(&(_, end)) = occurrences(text, &self.query, true).get(self.current)
            && let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), editor)
        {
            let cursor = CCursor::new(text[..end].chars().count());
            state.cursor.set_char_range(Some(CCursorRange::one(cursor)));
            state.store(ui.ctx(), editor);
        }
        ui.memory_mut(|m| m.request_focus(editor));
    }

    /// Replaces the active match, or all of them, as one undo step.
    fn replace(&mut self, ui: &Ui, editor: Id, text: &mut String, all: bool) {
        let mut hits = occurrences(text, &self.query, true);
        if !all {
            hits = hits.into_iter().skip(self.current).take(1).collect();
        }
        let Some(&(first, _)) = hits.first() else {
            return;
        };
        let range = egui::TextEdit::load_state(ui.ctx(), editor)
            .and_then(|s| s.cursor.char_range())
            .unwrap_or_default();
        crate::editor_keys::push_undo(ui.ctx(), editor, range, text);
        for &(start, end) in hits.iter().rev() {
            text.replace_range(start..end, &self.replacement);
        }
        // Continue behind the inserted text, which may contain the query again.
        let at = first + self.replacement.len();
        if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), editor) {
            let cursor = CCursor::new(text[..at].chars().count());
            state.cursor.set_char_range(Some(CCursorRange::one(cursor)));
            state.store(ui.ctx(), editor);
        }
        self.anchor = at;
        self.seek(text);
    }

    /// Draws the bar in the top right corner of `area` and handles its keys.
    pub fn bar(&mut self, ui: &mut Ui, editor: Id, area: Rect, text: &mut String, editor_focused: bool) {
        let p = Palette::of(ui);
        let width = BAR_WIDTH.min(area.width() - 16.0).max(200.0);
        let at = pos2(
            (area.right() - width - 16.0).max(area.left() + 8.0),
            area.top() + 6.0,
        );
        let mut step: Option<isize> = None;
        let mut close = false;
        let mut replace: Option<bool> = None;

        egui::Area::new(editor.with("find_bar"))
            .order(egui::Order::Foreground)
            .fixed_pos(at)
            .show(ui.ctx(), |ui| {
                egui::Frame::new()
                    .fill(p.raised)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(Radius::MD)
                    .inner_margin(egui::Margin::symmetric(8, 5))
                    .show(ui, |ui| {
                        ui.set_width(width - 16.0);
                        ui.horizontal(|ui| {
                            let input = input_id(editor);
                            let resp = widgets::clearable_text_edit(
                                ui,
                                &mut self.query,
                                Some((width - 160.0).max(80.0)),
                                |te| te.id(input).hint_text("Find in editor…"),
                            );
                            if std::mem::take(&mut self.focus) {
                                resp.request_focus();
                                // Select everything so that typing replaces the old query.
                                let mut state =
                                    egui::TextEdit::load_state(ui.ctx(), input).unwrap_or_default();
                                state.cursor.set_char_range(Some(CCursorRange::two(
                                    CCursor::new(0),
                                    CCursor::new(self.query.chars().count()),
                                )));
                                state.store(ui.ctx(), input);
                            }
                            if resp.changed() {
                                self.seek(text);
                            }

                            // Shift variants first: an unmodified shortcut matches them too.
                            let typing = resp.has_focus() || resp.lost_focus();
                            if typing || editor_focused {
                                ui.input_mut(|i| {
                                    if i.consume_key(Modifiers::NONE, Key::Escape) {
                                        close = true;
                                    } else if i.consume_key(Modifiers::SHIFT, Key::F3)
                                        || (typing && i.consume_key(Modifiers::SHIFT, Key::Enter))
                                    {
                                        step = Some(-1);
                                    } else if i.consume_key(Modifiers::NONE, Key::F3)
                                        || (typing && i.consume_key(Modifiers::NONE, Key::Enter))
                                    {
                                        step = Some(1);
                                    }
                                });
                                // Enter takes the focus away from a single-line field.
                                if typing && step.is_some() {
                                    resp.request_focus();
                                }
                            }

                            let count = occurrences(text, &self.query, true).len();
                            if !self.query.is_empty() {
                                let label = if count == 0 {
                                    "No results".to_string()
                                } else {
                                    format!("{}/{count}", self.current.min(count - 1) + 1)
                                };
                                ui.label(
                                    RichText::new(label)
                                        .font(FontId::proportional(TextSize::XS))
                                        .color(p.text_dim),
                                );
                            }
                            if widgets::icon_button_bordered(ui, Icon::ChevronUp, "Previous (Shift+F3)", 20.0)
                                .clicked()
                            {
                                step = Some(-1);
                            }
                            if widgets::icon_button_bordered(ui, Icon::ChevronDown, "Next (F3)", 20.0)
                                .clicked()
                            {
                                step = Some(1);
                            }
                            if widgets::icon_button(ui, Icon::Close, "Close (Esc)").clicked() {
                                close = true;
                            }
                        });
                        if self.replacing {
                            ui.horizontal(|ui| {
                                let resp = widgets::clearable_text_edit(
                                    ui,
                                    &mut self.replacement,
                                    Some((width - 160.0).max(80.0)),
                                    |te| te.id(editor.with("replace_input")).hint_text("Replace with…"),
                                );
                                if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                                    replace = Some(false);
                                    resp.request_focus();
                                }
                                if ui.button("Replace").clicked() {
                                    replace = Some(false);
                                }
                                if ui.button("All").clicked() {
                                    replace = Some(true);
                                }
                            });
                        }
                    });
            });

        if let Some(all) = replace {
            self.replace(ui, editor, text, all);
        }
        let count = occurrences(text, &self.query, true).len();
        self.current = self.current.min(count.saturating_sub(1));
        if close {
            self.close(ui, editor, text);
        } else if let Some(dir) = step
            && count > 0
        {
            self.current = (self.current as isize + dir).rem_euclid(count as isize) as usize;
            self.jump = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_search_steps_through_matches_and_closes() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;
        use nightdb_core::model::{DatabaseSchema, DbKind};

        let editor = Id::new("editor");
        let sql = "db.a.find({ id: \"662b\" });\n// 662B\n662b".to_string();
        let mut completion = crate::editor::Completion::default();
        let mut fonts = false;
        let mut harness = Harness::builder()
            .with_size(egui::vec2(700.0, 200.0))
            .with_accessibility_check(false)
            .wgpu()
            .build_ui_state(
                move |ui, sql: &mut String| {
                    // Fonts installed now are usable from the next frame.
                    if !std::mem::replace(&mut fonts, true) {
                        crate::fonts::install(ui.ctx());
                        return;
                    }
                    crate::editor::sql_editor(
                        ui,
                        editor,
                        sql,
                        &mut completion,
                        &DatabaseSchema::default(),
                        DbKind::Mongo,
                    );
                },
                sql,
            );
        let find = |h: &Harness<'_, String>| {
            h.ctx
                .data_mut(|d| d.get_temp::<Find>(editor.with("find")))
                .unwrap_or_default()
        };
        let cursor = |h: &Harness<'_, String>| {
            let state = egui::TextEdit::load_state(&h.ctx, editor).unwrap();
            let range = state.cursor.char_range().unwrap();
            (range.secondary.index.0, range.primary.index.0)
        };

        harness.run();
        // Select the first "662b".
        harness.ctx.memory_mut(|m| m.request_focus(editor));
        harness.run();
        let mut state = egui::TextEdit::load_state(&harness.ctx, editor).unwrap_or_default();
        state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(17), CCursor::new(21))));
        state.store(&harness.ctx, editor);
        harness.run();
        if let Ok(path) = std::env::var("EDITOR_SHOT") {
            harness.render().unwrap().save(format!("{path}_selection.png")).unwrap();
        }

        harness.key_press_modifiers(Modifiers::COMMAND, Key::F);
        harness.run();
        assert!(find(&harness).open);
        assert_eq!(find(&harness).query, "662b");
        assert_eq!(find(&harness).current, 0);
        harness.get_by_label("1/3");

        harness.key_press(Key::Enter);
        harness.run();
        assert_eq!(find(&harness).current, 1);
        // The field keeps the focus, so Enter can be pressed again.
        harness.key_press(Key::Enter);
        harness.run();
        assert_eq!(find(&harness).current, 2);
        harness.key_press_modifiers(Modifiers::SHIFT, Key::Enter);
        harness.run();
        assert_eq!(find(&harness).current, 1);
        if let Ok(path) = std::env::var("EDITOR_SHOT") {
            harness.render().unwrap().save(format!("{path}_find.png")).unwrap();
        }

        harness.key_press(Key::Escape);
        harness.run();
        assert!(!find(&harness).open);
        assert!(harness.ctx.memory(|m| m.has_focus(editor)));
        let (a, b) = cursor(&harness);
        assert_eq!(a, b, "closing must not leave a selection that Run would execute");
    }

    #[test]
    fn finds_every_occurrence() {
        assert_eq!(occurrences("ab AB ab", "ab", false), vec![(0, 2), (6, 8)]);
        assert_eq!(occurrences("ab AB ab", "ab", true), vec![(0, 2), (3, 5), (6, 8)]);
        assert_eq!(occurrences("aaaa", "aa", true), vec![(0, 2), (2, 4)]);
        assert_eq!(occurrences("x Čip čip", "ČIP", true), vec![(2, 6), (7, 11)]);
        assert!(occurrences("abc", "", true).is_empty());
    }

    #[test]
    fn marks_only_a_meaningful_selection() {
        let range = |a, b| CCursorRange::two(CCursor::new(a), CCursor::new(b));
        let text = "čaj = čaj;\nx";
        assert_eq!(selection_needle(text, range(9, 6)), Some("čaj"));
        assert_eq!(selection_needle(text, range(2, 2)), None);
        assert_eq!(selection_needle(text, range(3, 4)), None);
        assert_eq!(selection_needle(text, range(6, 12)), None);
    }
}
