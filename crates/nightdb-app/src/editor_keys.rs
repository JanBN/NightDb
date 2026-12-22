//! IDE-style keys of the code editor: line operations, comments, indentation and bracket pairs.
//!
//! The edits are plain functions over the text and a selection; `handle` maps input events to
//! them before `TextEdit` sees the events.
use egui::text::{CCursor, CCursorRange};
use egui::{Event, Id, Key, Modifiers, Ui};
use nightdb_core::model::DbKind;

/// Character indices; `head` is where the caret blinks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sel {
    pub anchor: usize,
    pub head: usize,
}

impl Sel {
    fn caret(at: usize) -> Self {
        Self { anchor: at, head: at }
    }

    fn min(self) -> usize {
        self.anchor.min(self.head)
    }

    fn max(self) -> usize {
        self.anchor.max(self.head)
    }

    fn is_empty(self) -> bool {
        self.anchor == self.head
    }

    fn map(self, f: impl Fn(usize) -> usize) -> Self {
        Self {
            anchor: f(self.anchor),
            head: f(self.head),
        }
    }
}

fn byte_of(text: &str, chars: usize) -> usize {
    text.char_indices().nth(chars).map_or(text.len(), |(i, _)| i)
}

fn char_of(text: &str, byte: usize) -> usize {
    text[..byte].chars().count()
}

fn line_start(text: &str, byte: usize) -> usize {
    text[..byte].rfind('\n').map_or(0, |i| i + 1)
}

/// Byte offset of the newline ending the line, or the end of the text.
fn line_end(text: &str, byte: usize) -> usize {
    text[byte..].find('\n').map_or(text.len(), |i| byte + i)
}

/// Byte range of the whole lines the selection touches, without the last newline.
fn block(text: &str, sel: Sel) -> (usize, usize) {
    let from = byte_of(text, sel.min());
    let mut to = byte_of(text, sel.max());
    // A selection ending at column 0 does not include that line.
    if to > from && text[..to].ends_with('\n') {
        to -= 1;
    }
    (line_start(text, from), line_end(text, to))
}

fn indent_of(line: &str) -> &str {
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

/// The selected lines including a trailing newline, as a line-wise copy puts them on the clipboard.
pub fn lines_text(text: &str, sel: Sel) -> String {
    let (start, end) = block(text, sel);
    format!("{}\n", &text[start..end])
}

pub fn delete_lines(text: &mut String, sel: Sel) -> Sel {
    let (start, end) = block(text, sel);
    let head = byte_of(text, sel.head);
    let column = text[line_start(text, head)..head].chars().count();
    let range = if end < text.len() {
        start..end + 1
    } else {
        start.saturating_sub(1)..end
    };
    let at = range.start;
    text.replace_range(range, "");
    // The caret stays in its column on the line that moved up.
    let at = line_start(text, at.min(text.len()));
    let length = text[at..line_end(text, at)].chars().count();
    Sel::caret(char_of(text, at) + column.min(length))
}

/// Copies the selected lines below (`down`) or above themselves.
pub fn duplicate_lines(text: &mut String, sel: Sel, down: bool) -> Sel {
    let (start, end) = block(text, sel);
    let copy = text[start..end].to_string();
    let shift = copy.chars().count() + 1;
    text.insert_str(end, &format!("\n{copy}"));
    if down { sel.map(|c| c + shift) } else { sel }
}

pub fn move_lines(text: &mut String, sel: Sel, down: bool) -> Option<Sel> {
    let (start, end) = block(text, sel);
    let lines = text[start..end].to_string();
    if down {
        if end == text.len() {
            return None;
        }
        let next_end = line_end(text, end + 1);
        let next = text[end + 1..next_end].to_string();
        let shift = next.chars().count() + 1;
        text.replace_range(start..next_end, &format!("{next}\n{lines}"));
        Some(sel.map(|c| c + shift))
    } else {
        if start == 0 {
            return None;
        }
        let prev_start = line_start(text, start - 1);
        let prev = text[prev_start..start - 1].to_string();
        let shift = prev.chars().count() + 1;
        text.replace_range(prev_start..end, &format!("{lines}\n{prev}"));
        Some(sel.map(|c| c - shift))
    }
}

/// Selects the current line with its newline; repeating extends by one line.
pub fn select_lines(text: &str, sel: Sel) -> Sel {
    let from = line_start(text, byte_of(text, sel.min()));
    let to = line_end(text, byte_of(text, sel.max()));
    Sel {
        anchor: char_of(text, from),
        head: char_of(text, (to + 1).min(text.len())),
    }
}

/// Inserts or removes `width` characters at the start of lines, keeping the selection on the text.
fn edit_line_starts(text: &mut String, sel: Sel, edits: &[(usize, usize, &str)]) -> Sel {
    let mut out = sel;
    // Back to front, so earlier offsets stay valid.
    for &(at, remove, insert) in edits.iter().rev() {
        let at_char = char_of(text, at);
        let removed = text[at..at + remove].chars().count();
        let added = insert.chars().count();
        text.replace_range(at..at + remove, insert);
        out = out.map(|c| {
            if c < at_char || (c == at_char && !sel.is_empty() && c == sel.min()) {
                c
            } else if c < at_char + removed {
                at_char + added
            } else {
                c + added - removed
            }
        });
    }
    out
}

fn block_lines(text: &str, sel: Sel) -> Vec<(usize, &str)> {
    let (start, end) = block(text, sel);
    let mut at = start;
    text[start..end]
        .split('\n')
        .map(|line| {
            let here = at;
            at += line.len() + 1;
            (here, line)
        })
        .collect()
}

pub fn indent(text: &mut String, sel: Sel) -> Sel {
    let owned = text.clone();
    let edits: Vec<_> = block_lines(&owned, sel)
        .into_iter()
        .filter(|(_, line)| !line.is_empty())
        .map(|(at, _)| (at, 0, "\t"))
        .collect();
    edit_line_starts(text, sel, &edits)
}

pub fn outdent(text: &mut String, sel: Sel) -> Sel {
    let owned = text.clone();
    let edits: Vec<_> = block_lines(&owned, sel)
        .into_iter()
        .filter_map(|(at, line)| {
            let width = if line.starts_with('\t') {
                1
            } else {
                line.bytes().take(4).take_while(|&b| b == b' ').count()
            };
            (width > 0).then_some((at, width, ""))
        })
        .collect();
    edit_line_starts(text, sel, &edits)
}

pub fn toggle_comment(text: &mut String, sel: Sel, kind: DbKind) -> Sel {
    let token = if kind == DbKind::Mongo { "//" } else { "--" };
    let owned = text.clone();
    let all = block_lines(&owned, sel);
    let single = all.len() == 1;
    let lines: Vec<_> = all
        .into_iter()
        .filter(|(_, line)| single || !line.trim().is_empty())
        .collect();
    let commented = lines
        .iter()
        .all(|(_, line)| line.trim_start().starts_with(token));
    let depth = lines
        .iter()
        .map(|(_, line)| indent_of(line).len())
        .min()
        .unwrap_or(0);
    let insert = format!("{token} ");
    let edits: Vec<_> = lines
        .iter()
        .map(|&(at, line)| {
            if commented {
                let skip = indent_of(line).len();
                let space = usize::from(line[skip + token.len()..].starts_with(' '));
                (at + skip, token.len() + space, "")
            } else {
                (at + depth, 0, insert.as_str())
            }
        })
        .collect();
    edit_line_starts(text, sel, &edits)
}

fn replace_selection(text: &mut String, sel: Sel, insert: &str, caret_offset: usize) -> Sel {
    let range = byte_of(text, sel.min())..byte_of(text, sel.max());
    text.replace_range(range, insert);
    Sel::caret(sel.min() + caret_offset)
}

/// Enter: keeps the indentation, adds a level after an opening bracket.
pub fn newline(text: &mut String, sel: Sel) -> Sel {
    let from = byte_of(text, sel.min());
    let to = byte_of(text, sel.max());
    let start = line_start(text, from);
    let base = indent_of(&text[start..from]).to_string();
    let before = text[..from].chars().next_back();
    let after = text[to..].chars().next();
    let opened = matches!(before, Some('(' | '[' | '{'));
    let mut insert = format!("\n{base}");
    if opened {
        insert.push('\t');
    }
    let offset = insert.chars().count();
    if opened && after == before.and_then(closer) {
        insert.push('\n');
        insert.push_str(&base);
    }
    replace_selection(text, sel, &insert, offset)
}

fn closer(open: char) -> Option<char> {
    match open {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        '\'' | '"' | '`' => Some(open),
        _ => None,
    }
}

/// A typed bracket or quote: wraps the selection, pairs it or steps over the existing closer.
/// `None` leaves the character to the text field.
pub fn type_char(text: &mut String, sel: Sel, typed: char) -> Option<Sel> {
    let from = byte_of(text, sel.min());
    let to = byte_of(text, sel.max());
    if !sel.is_empty() {
        let close = closer(typed)?;
        text.insert(to, close);
        text.insert(from, typed);
        return Some(sel.map(|c| c + 1));
    }
    let before = text[..from].chars().next_back();
    let after = text[from..].chars().next();
    if after == Some(typed) && matches!(typed, ')' | ']' | '}' | '\'' | '"' | '`') {
        return Some(Sel::caret(sel.head + 1));
    }
    let close = closer(typed)?;
    let free_after = after.is_none_or(|c| c.is_whitespace() || ")]},;.".contains(c));
    let is_quote = typed == close;
    // An apostrophe inside a word, or a quote closing a string, stays single.
    let after_word = before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == typed);
    if !free_after || (is_quote && after_word) {
        return None;
    }
    Some(replace_selection(text, sel, &format!("{typed}{close}"), 1))
}

/// Backspace between an empty pair removes both halves.
pub fn delete_pair(text: &mut String, sel: Sel) -> Option<Sel> {
    if !sel.is_empty() {
        return None;
    }
    let at = byte_of(text, sel.head);
    let before = text[..at].chars().next_back()?;
    let after = text[at..].chars().next()?;
    if closer(before) != Some(after) {
        return None;
    }
    text.replace_range(at - before.len_utf8()..at + after.len_utf8(), "");
    Some(Sel::caret(sel.head - 1))
}

/// Home goes to the first non-blank character, pressed again to column 0.
pub fn smart_home(text: &str, sel: Sel, extend: bool) -> Sel {
    let head = byte_of(text, sel.head);
    let start = line_start(text, head);
    let code = start + indent_of(&text[start..line_end(text, head)]).len();
    let target = char_of(text, if head == code { start } else { code });
    if extend {
        Sel {
            anchor: sel.anchor,
            head: target,
        }
    } else {
        Sel::caret(target)
    }
}

/// Byte ranges of the bracket next to the caret and of its partner, skipping strings and comments.
pub fn bracket_pair(text: &str, caret: usize, kind: DbKind) -> Option<[(usize, usize); 2]> {
    let at = byte_of(text, caret);
    let bytes = text.as_bytes();
    let line_comment: &[u8] = if kind == DbKind::Mongo { b"//" } else { b"--" };
    let mut open: Vec<(u8, usize)> = Vec::new();
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &bytes[i..];
        if rest.starts_with(line_comment) {
            i = line_end(text, i);
            continue;
        }
        if rest.starts_with(b"/*") {
            i = text[i + 2..].find("*/").map_or(bytes.len(), |e| i + e + 4);
            continue;
        }
        match bytes[i] {
            quote @ (b'\'' | b'"' | b'`') => {
                i += 1;
                while i < bytes.len() && bytes[i] != quote {
                    i += if kind == DbKind::Mongo && bytes[i] == b'\\' { 2 } else { 1 };
                }
            }
            b @ (b'(' | b'[' | b'{') => open.push((b, i)),
            b @ (b')' | b']' | b'}') => {
                let want = match b {
                    b')' => b'(',
                    b']' => b'[',
                    _ => b'{',
                };
                if open.last().is_some_and(|&(o, _)| o == want)
                    && let Some((_, start)) = open.pop()
                {
                    pairs.push((start, i));
                }
            }
            _ => {}
        }
        i += 1;
    }
    // The bracket before the caret wins over the one after it.
    [at.checked_sub(1), Some(at)]
        .into_iter()
        .flatten()
        .find_map(|pos| pairs.iter().find(|&&(a, b)| a == pos || b == pos))
        .map(|&(a, b)| [(a, a + 1), (b, b + 1)])
}

/// Stores the state before a programmatic edit, so that Ctrl+Z can return to it.
pub fn push_undo(ctx: &egui::Context, editor: Id, range: CCursorRange, text: &str) {
    if let Some(mut state) = egui::TextEdit::load_state(ctx, editor) {
        let mut undoer = state.undoer();
        undoer.add_undo(&(range, text.to_owned()));
        state.set_undoer(undoer);
        state.store(ctx, editor);
    }
}

#[derive(Clone)]
struct LineClipboard(String);

/// What one event did.
enum Outcome {
    /// Not ours, the text field handles it.
    Pass,
    Done(Sel),
}

fn on_key(text: &mut String, sel: Sel, key: Key, m: Modifiers, kind: DbKind, completing: bool) -> Outcome {
    use Outcome::{Done, Pass};
    // Exact modifiers: AltGr arrives as Ctrl+Alt and types characters on many layouts.
    let plain = !m.command && !m.ctrl && !m.alt;
    let command = m.command && !m.alt;
    let alt = m.alt && !m.command && !m.ctrl;
    match key {
        Key::D if command && !m.shift => Done(duplicate_lines(text, sel, true)),
        Key::K if command && m.shift => Done(delete_lines(text, sel)),
        Key::L if command && !m.shift => Done(select_lines(text, sel)),
        // Shift+C is for layouts where "/" is out of reach with Ctrl.
        Key::Slash if command => Done(toggle_comment(text, sel, kind)),
        Key::C if command && m.shift => Done(toggle_comment(text, sel, kind)),
        Key::ArrowUp | Key::ArrowDown if alt => {
            let down = key == Key::ArrowDown;
            if m.shift {
                Done(duplicate_lines(text, sel, down))
            } else {
                Done(move_lines(text, sel, down).unwrap_or(sel))
            }
        }
        Key::Tab if plain && !completing => {
            let multiline = {
                let (start, end) = block(text, sel);
                !sel.is_empty() && text[start..end].contains('\n')
            };
            if m.shift {
                Done(outdent(text, sel))
            } else if multiline {
                Done(indent(text, sel))
            } else {
                Pass
            }
        }
        Key::Enter if plain && !m.shift && !completing => Done(newline(text, sel)),
        Key::Home if plain => Done(smart_home(text, sel, m.shift)),
        Key::Backspace if plain && !m.shift => delete_pair(text, sel).map_or(Pass, Done),
        _ => Pass,
    }
}

/// Applies the editor keys of this frame. Call before the `TextEdit` with the same `id`.
/// Returns true when the text or the selection changed.
pub fn handle(ui: &Ui, id: Id, text: &mut String, kind: DbKind, completing: bool) -> bool {
    let Some(mut range) =
        egui::TextEdit::load_state(ui.ctx(), id).and_then(|s| s.cursor.char_range())
    else {
        return false;
    };
    let clip_id = id.with("line_clipboard");
    let mut events = ui.input(|i| i.events.clone());
    let mut handled = Vec::new();
    for (index, event) in events.iter().enumerate() {
        let sel = Sel {
            anchor: range.secondary.index.0,
            head: range.primary.index.0,
        };
        let before = text.clone();
        let outcome = match event {
            Event::Copy | Event::Cut if sel.is_empty() => {
                let line = lines_text(text, sel);
                ui.copy_text(line.clone());
                ui.data_mut(|d| d.insert_temp(clip_id, LineClipboard(line)));
                if matches!(event, Event::Cut) {
                    Outcome::Done(delete_lines(text, sel))
                } else {
                    Outcome::Done(sel)
                }
            }
            // A copy of a selection replaces the remembered line.
            Event::Copy | Event::Cut => {
                ui.data_mut(|d| d.remove::<LineClipboard>(clip_id));
                break;
            }
            Event::Paste(pasted)
                if sel.is_empty()
                    && ui
                        .data_mut(|d| d.get_temp::<LineClipboard>(clip_id))
                        .is_some_and(|c| c.0 == *pasted) =>
            {
                let start = line_start(text, byte_of(text, sel.head));
                text.insert_str(start, pasted);
                Outcome::Done(Sel::caret(sel.head + pasted.chars().count()))
            }
            Event::Text(typed) => {
                let mut chars = typed.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) => type_char(text, sel, c).map_or(Outcome::Pass, Outcome::Done),
                    _ => Outcome::Pass,
                }
            }
            Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => on_key(text, sel, *key, *modifiers, kind, completing),
            _ => continue,
        };
        match outcome {
            Outcome::Done(next) => {
                if *text != before {
                    push_undo(ui.ctx(), id, range, &before);
                }
                range = CCursorRange::two(CCursor::new(next.anchor), CCursor::new(next.head));
                if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
                    state.cursor.set_char_range(Some(range));
                    state.store(ui.ctx(), id);
                }
                handled.push(index);
            }
            // Whatever follows must stay in order behind an event the text field handles.
            Outcome::Pass => break,
        }
    }
    if handled.is_empty() {
        return false;
    }
    for &index in handled.iter().rev() {
        events.remove(index);
    }
    ui.input_mut(|i| i.events = events);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `|` marks the caret, `^` the anchor of a selection.
    fn parse(marked: &str) -> (String, Sel) {
        let mut text = String::new();
        let (mut anchor, mut head) = (None, 0);
        for c in marked.chars() {
            match c {
                '|' => head = text.chars().count(),
                '^' => anchor = Some(text.chars().count()),
                c => text.push(c),
            }
        }
        (
            text,
            Sel {
                anchor: anchor.unwrap_or(head),
                head,
            },
        )
    }

    fn check(before: &str, after: &str, edit: impl FnOnce(&mut String, Sel) -> Sel) {
        let (mut text, sel) = parse(before);
        let sel = edit(&mut text, sel);
        assert_eq!((text, sel), parse(after), "from {before:?}");
    }

    #[test]
    fn deletes_lines_keeping_the_column() {
        check("ab\ncd|\nef", "ab\nef|", delete_lines);
        check("ab\nc|d", "a|b", delete_lines);
        check("on|ly", "|", delete_lines);
        check("^aa\nbb\n|cc", "|cc", delete_lines);
        assert_eq!(lines_text("čaj\nx", Sel::caret(1)), "čaj\n");
    }

    #[test]
    fn duplicates_moves_and_selects_lines() {
        check("a|b\ncd", "ab\na|b\ncd", |t, s| duplicate_lines(t, s, true));
        check("a|b", "a|b\nab", |t, s| duplicate_lines(t, s, false));
        check("č|\nbb\ncc", "bb\nč|\ncc", |t, s| move_lines(t, s, true).unwrap());
        check("aa\nb|b", "b|b\naa", |t, s| move_lines(t, s, false).unwrap());
        assert_eq!(move_lines(&mut "a".to_string(), Sel::caret(0), true), None);
        check("a|a\nbb", "^aa\n|bb", |t, s| select_lines(t, s));
    }

    #[test]
    fn indents_and_comments_blocks() {
        check("^a\nb|\nc", "^\ta\n\tb|\nc", indent);
        check("\ta|\n", "a|\n", outdent);
        check("  x|", "x|", outdent);
        check("sel|ect 1", "-- sel|ect 1", |t, s| toggle_comment(t, s, DbKind::Sqlite));
        check("-- sel|ect 1", "sel|ect 1", |t, s| toggle_comment(t, s, DbKind::Sqlite));
        check("\t^a\n\t\tb|", "\t^// a\n\t// \tb|", |t, s| {
            toggle_comment(t, s, DbKind::Mongo)
        });
        check("^//a\n//b|", "^a\nb|", |t, s| toggle_comment(t, s, DbKind::Mongo));
    }

    #[test]
    fn enter_and_brackets() {
        check("\ta|", "\ta\n\t|", newline);
        check("find({|})", "find({\n\t|\n})", newline);
        check("f|", "f(|)", |t, s| type_char(t, s, '(').unwrap());
        check("f(|)", "f()|", |t, s| type_char(t, s, ')').unwrap());
        check("^ab|", "\"^ab|\"", |t, s| type_char(t, s, '"').unwrap());
        assert_eq!(type_char(&mut "don".to_string(), Sel::caret(3), '\''), None);
        assert_eq!(type_char(&mut "x".to_string(), Sel::caret(0), '('), None);
        check("a(|)", "a|", |t, s| delete_pair(t, s).unwrap());
        check("\tab|", "\t|ab", |t, s| smart_home(t, s, false));
        check("\t|ab", "|\tab", |t, s| smart_home(t, s, false));
    }

    #[test]
    fn matches_brackets_outside_strings() {
        let pair = |t: &str, c| bracket_pair(t, c, DbKind::Sqlite);
        assert_eq!(pair("f(')', 1)", 9), Some([(1, 2), (8, 9)]));
        assert_eq!(pair("(a) -- )", 0), Some([(0, 1), (2, 3)]));
        assert_eq!(pair("-- (\n)", 6), None);
    }
}

#[cfg(test)]
mod ui_tests {
    use super::*;
    use egui_kittest::Harness;

    #[test]
    fn keys_reach_the_editor_and_undo_works() {
        let editor = Id::new("editor");
        let mut completion = crate::editor::Completion::default();
        let mut fonts = false;
        let mut h = Harness::builder()
            .with_size(egui::vec2(500.0, 200.0))
            .with_accessibility_check(false)
            .wgpu()
            .build_ui_state(
                move |ui, sql: &mut String| {
                    if !std::mem::replace(&mut fonts, true) {
                        crate::fonts::install(ui.ctx());
                        return;
                    }
                    crate::editor::sql_editor(
                        ui,
                        editor,
                        sql,
                        &mut completion,
                        &nightdb_core::model::DatabaseSchema::default(),
                        DbKind::Sqlite,
                    );
                },
                "one\ntwo\nthree".to_string(),
            );
        h.run();
        h.ctx.memory_mut(|m| m.request_focus(editor));
        h.run();
        let mut state = egui::TextEdit::load_state(&h.ctx, editor).unwrap_or_default();
        state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(5))));
        state.store(&h.ctx, editor);
        h.run();

        // Ctrl+X reaches egui as a Cut event.
        h.event(Event::Cut);
        h.run();
        assert_eq!(h.state(), "one\nthree");
        h.event(Event::Paste("two\n".into()));
        h.run();
        assert_eq!(h.state(), "one\ntwo\nthree");
        h.key_press_modifiers(Modifiers::COMMAND, Key::D);
        h.run();
        assert_eq!(h.state(), "one\ntwo\nthree\nthree");
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
        assert_eq!(h.state(), "one\ntwo\nthree");
        h.key_press_modifiers(Modifiers::ALT, Key::ArrowUp);
        h.run();
        assert_eq!(h.state(), "one\nthree\ntwo");
    }
}
