//! Code detection, beautification (JSON / MongoDB JS / SQL), and syntax highlighting.

use egui::text::{ByteIndex, LayoutJob, TextFormat};
use egui::{Color32, FontId, Frame, Label, Margin, RichText, ScrollArea, Stroke, Ui};
use nightdb_core::model::DbKind;
use nightdb_core::sql::{TokenKind, tokenize};

use crate::theme::{Palette, Radius, TextSize};

const HIGHLIGHT_LIMIT: usize = 200_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentKind {
    Json,
    Mongo,
    Sql(DbKind),
    Xml,
    Plain,
}

impl ContentKind {
    pub fn badge_label(self) -> Option<&'static str> {
        match self {
            Self::Json => Some("JSON"),
            Self::Mongo => Some("MONGO"),
            Self::Sql(_) => Some("SQL"),
            Self::Xml => Some("XML"),
            Self::Plain => None,
        }
    }
}

pub fn engine_to_db_kind(engine: &str) -> Option<DbKind> {
    let lower = engine.to_ascii_lowercase();
    if lower.contains("mongo") {
        Some(DbKind::Mongo)
    } else if lower.contains("mssql") || lower.contains("sql server") {
        Some(DbKind::Mssql)
    } else if lower.contains("postgres") || lower.contains("pg") {
        Some(DbKind::Postgres)
    } else if lower.contains("mysql") || lower.contains("maria") {
        Some(DbKind::Mysql)
    } else if lower.contains("sqlite") {
        Some(DbKind::Sqlite)
    } else {
        None
    }
}

pub fn detect_kind(text: &str, engine_hint: Option<&str>) -> ContentKind {
    let trimmed = text.trim();
    if (trimmed.starts_with('{') || trimmed.starts_with('['))
        && serde_json::from_str::<serde_json::Value>(trimmed).is_ok()
    {
        return ContentKind::Json;
    }

    if let Some(eng) = engine_hint
        && let Some(kind) = engine_to_db_kind(eng)
    {
        return match kind {
            DbKind::Mongo => ContentKind::Mongo,
            other => ContentKind::Sql(other),
        };
    }

    // Heuristic fallback when no engine hint is present
    if trimmed.contains("db.") || trimmed.contains("getSiblingDB(") || trimmed.contains("ISODate(") {
        return ContentKind::Mongo;
    }

    let upper_start: String = trimmed
        .chars()
        .take(24)
        .collect::<String>()
        .to_ascii_uppercase();
    if upper_start.starts_with("SELECT ")
        || upper_start.starts_with("WITH ")
        || upper_start.starts_with("INSERT ")
        || upper_start.starts_with("UPDATE ")
        || upper_start.starts_with("DELETE ")
        || upper_start.starts_with("CREATE ")
        || upper_start.starts_with("ALTER ")
        || upper_start.starts_with("EXEC ")
    {
        return ContentKind::Sql(DbKind::Postgres);
    }

    ContentKind::Plain
}

pub fn beautify(text: &str, kind: ContentKind) -> String {
    match kind {
        ContentKind::Json => pretty_json(text).unwrap_or_else(|| text.to_string()),
        ContentKind::Mongo => beautify_mongo_js(text),
        ContentKind::Sql(db_kind) => beautify_sql(text, db_kind),
        ContentKind::Xml => crate::preview::pretty_xml(text),
        ContentKind::Plain => text.to_string(),
    }
}

pub fn pretty_json(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if !(trimmed.starts_with('{') || trimmed.starts_with('[')) {
        return None;
    }
    let val = serde_json::from_str::<serde_json::Value>(trimmed).ok()?;
    serde_json::to_string_pretty(&val).ok()
}

/// Formats compact MongoDB shell / JS scripts into readable multi-line statements
/// with indented `{ ... }` and `[ ... ]` blocks while preserving strings and comments.
pub fn beautify_mongo_js(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let bytes = trimmed.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len + len / 3);
    let mut indent: usize = 0;
    let mut i = 0;
    let mut paren_depth: usize = 0;
    // Stack tracking whether each open `{` or `[` was expanded onto multiple lines.
    let mut expanded_stack: Vec<bool> = Vec::new();

    let push_indent = |out: &mut String, level: usize| {
        for _ in 0..level {
            out.push_str("  ");
        }
    };

    let trim_trailing_spaces = |out: &mut String| {
        while out.ends_with(' ') || out.ends_with('\t') {
            out.pop();
        }
    };

    while i < len {
        let b = bytes[i];

        // String literals ('...', "...", `...`)
        if b == b'\'' || b == b'"' || b == b'`' {
            let quote = b;
            let start = i;
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push_str(&trimmed[start..i]);
            continue;
        }

        // Line comment
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            let start = i;
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            out.push_str(&trimmed[start..i]);
            continue;
        }

        // Block comment
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            out.push_str(&trimmed[start..i]);
            continue;
        }

        // Collapse whitespace runs
        if b.is_ascii_whitespace() {
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if !out.is_empty()
                && !out.ends_with('\n')
                && !out.ends_with(' ')
                && !out.ends_with('(')
                && !out.ends_with('.')
            {
                // Avoid space right before `,`, `;`, `)`, `]`, `:`
                let next = bytes.get(i).copied();
                if !matches!(next, Some(b',' | b';' | b')' | b']' | b':')) {
                    out.push(' ');
                }
            }
            continue;
        }

        match b {
            b'(' => {
                paren_depth += 1;
                out.push('(');
                i += 1;
            }
            b')' => {
                paren_depth = paren_depth.saturating_sub(1);
                trim_trailing_spaces(&mut out);
                out.push(')');
                i += 1;
            }
            b'{' | b'[' => {
                let close = if b == b'{' { b'}' } else { b']' };
                let expand = should_expand_block(trimmed, i, close);
                expanded_stack.push(expand);
                out.push(b as char);
                i += 1;
                // Skip immediate whitespace
                while i < len && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if expand && bytes.get(i).copied() != Some(close) {
                    indent += 1;
                    out.push('\n');
                    push_indent(&mut out, indent);
                } else if !expand && b == b'{' && bytes.get(i).copied() != Some(b'}') {
                    out.push(' ');
                }
            }
            b'}' | b']' => {
                let was_expanded = expanded_stack.pop().unwrap_or(false);
                if was_expanded {
                    indent = indent.saturating_sub(1);
                    trim_trailing_spaces(&mut out);
                    if !out.ends_with('\n') && !out.ends_with('{') && !out.ends_with('[') {
                        out.push('\n');
                        push_indent(&mut out, indent);
                    }
                } else if b == b'}' && !out.ends_with('{') && !out.ends_with(' ') {
                    out.push(' ');
                }
                out.push(b as char);
                i += 1;
            }
            b',' => {
                trim_trailing_spaces(&mut out);
                out.push(',');
                i += 1;
                while i < len && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if expanded_stack.last().copied().unwrap_or(false) {
                    out.push('\n');
                    push_indent(&mut out, indent);
                } else {
                    out.push(' ');
                }
            }
            b';' => {
                trim_trailing_spaces(&mut out);
                out.push(';');
                i += 1;
                while i < len && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if paren_depth == 0 && i < len {
                    out.push('\n');
                    push_indent(&mut out, indent);
                } else if i < len {
                    out.push(' ');
                }
            }
            b':' => {
                trim_trailing_spaces(&mut out);
                out.push(':');
                i += 1;
                while i < len && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                out.push(' ');
            }
            _ => {
                let ch = trimmed[i..].chars().next().unwrap();
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }

    out.trim_end().to_string()
}

/// Decides whether a `{ ... }` or `[ ... ]` block should be expanded onto multiple lines.
fn should_expand_block(text: &str, open_idx: usize, close_byte: u8) -> bool {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let open_byte = bytes[open_idx];
    let mut depth = 0usize;
    let mut i = open_idx;
    let mut top_commas = 0usize;
    let mut has_nested_container = false;

    while i < len {
        let b = bytes[i];
        if b == b'\'' || b == b'"' || b == b'`' {
            let q = b;
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if bytes[i] == q {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if b == open_byte {
            depth += 1;
        } else if b == close_byte {
            depth -= 1;
            if depth == 0 {
                let span = i - open_idx;
                return has_nested_container || top_commas >= 2 || span > 56;
            }
        } else if (b == b'{' || b == b'[') && depth == 1 {
            has_nested_container = true;
        } else if b == b',' && depth == 1 {
            top_commas += 1;
        }
        if i - open_idx > 120 {
            return true;
        }
        i += 1;
    }
    true
}

/// Formats SQL into readable lines with clause breaks and indentation.
pub fn beautify_sql(text: &str, kind: DbKind) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let tokens: Vec<(TokenKind, &str)> = tokenize(trimmed, kind)
        .into_iter()
        .map(|(tk, r)| (tk, &trimmed[r]))
        .collect();

    let mut out = String::with_capacity(trimmed.len() + 64);
    let mut paren_depth: usize = 0;
    let mut prev_non_space = "";
    let mut idx = 0;

    while idx < tokens.len() {
        let (tk, lex) = tokens[idx];
        if tk == TokenKind::Space {
            idx += 1;
            continue;
        }

        if tk == TokenKind::Punct {
            if lex == "(" {
                paren_depth += 1;
                if !out.is_empty() && !out.ends_with('(') && !out.ends_with('\n') && !out.ends_with(' ') {
                    let prev_u = prev_non_space.to_ascii_uppercase();
                    if matches!(prev_u.as_str(), "IN" | "VALUES" | "EXISTS" | "AND" | "OR" | "ON") {
                        out.push(' ');
                    }
                }
                out.push('(');
            } else if lex == ")" {
                paren_depth = paren_depth.saturating_sub(1);
                while out.ends_with(' ') {
                    out.pop();
                }
                out.push(')');
            } else if lex == "," {
                while out.ends_with(' ') {
                    out.pop();
                }
                out.push(',');
                if paren_depth == 0 {
                    out.push_str("\n  ");
                } else {
                    out.push(' ');
                }
            } else if lex == ";" {
                while out.ends_with(' ') {
                    out.pop();
                }
                out.push(';');
                if idx + 1 < tokens.len() {
                    out.push('\n');
                }
            } else if lex == "." {
                while out.ends_with(' ') {
                    out.pop();
                }
                out.push('.');
            } else {
                if !out.is_empty() && !out.ends_with('\n') && !out.ends_with(' ') && !out.ends_with('(') {
                    out.push(' ');
                }
                out.push_str(lex);
            }
            prev_non_space = lex;
            idx += 1;
            continue;
        }

        if tk == TokenKind::Keyword && paren_depth == 0 {
            let upper = lex.to_ascii_uppercase();
            let is_major = matches!(
                upper.as_str(),
                "SELECT"
                    | "FROM"
                    | "WHERE"
                    | "JOIN"
                    | "INNER"
                    | "LEFT"
                    | "RIGHT"
                    | "FULL"
                    | "CROSS"
                    | "GROUP"
                    | "HAVING"
                    | "ORDER"
                    | "LIMIT"
                    | "OFFSET"
                    | "UNION"
                    | "INSERT"
                    | "VALUES"
                    | "UPDATE"
                    | "SET"
                    | "DELETE"
                    | "WITH"
            );
            let is_sub_clause = matches!(upper.as_str(), "AND" | "OR" | "ON");
            let prev_upper = prev_non_space.to_ascii_uppercase();
            let part_of_prev_join = upper == "JOIN"
                && matches!(
                    prev_upper.as_str(),
                    "INNER" | "LEFT" | "RIGHT" | "FULL" | "CROSS" | "OUTER"
                );
            let part_of_by = upper == "BY" && matches!(prev_upper.as_str(), "GROUP" | "ORDER");

            if !out.is_empty() && !out.ends_with('\n') {
                if is_major && !part_of_prev_join && !part_of_by {
                    while out.ends_with(' ') {
                        out.pop();
                    }
                    out.push('\n');
                } else if is_sub_clause {
                    while out.ends_with(' ') {
                        out.pop();
                    }
                    out.push_str("\n  ");
                } else if !out.ends_with(' ') && !out.ends_with('(') && !out.ends_with('.') {
                    out.push(' ');
                }
            }
            out.push_str(&upper);
            prev_non_space = lex;
            idx += 1;
            continue;
        }

        if !out.is_empty()
            && !out.ends_with('\n')
            && !out.ends_with(' ')
            && !out.ends_with('(')
            && !out.ends_with('.')
        {
            out.push(' ');
        }
        out.push_str(lex);
        prev_non_space = lex;
        idx += 1;
    }

    out.trim_end().to_string()
}

pub fn highlight_code(
    text: &str,
    kind: ContentKind,
    p: Palette,
    font_size: f32,
    base_color: Color32,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    let mk_fmt = |color: Color32, italics: bool| TextFormat {
        font_id: FontId::monospace(font_size),
        color,
        italics,
        line_height: Some(font_size * 1.48),
        ..Default::default()
    };

    if text.len() > HIGHLIGHT_LIMIT {
        job.append(text, 0.0, mk_fmt(base_color, false));
        return job;
    }

    match kind {
        ContentKind::Json => highlight_json(text, p, font_size, &mut job),
        ContentKind::Mongo => highlight_mongo_js(text, p, font_size, &mut job),
        ContentKind::Sql(db_kind) => {
            for (token, range) in tokenize(text, db_kind) {
                let color = match token {
                    TokenKind::Keyword => p.accent,
                    TokenKind::String => p.added,
                    TokenKind::Number => p.modified,
                    TokenKind::Comment => p.text_dim,
                    TokenKind::QuotedIdent => p.conflict,
                    TokenKind::Punct => p.text_dim,
                    TokenKind::Ident | TokenKind::Space => base_color,
                };
                job.append(&text[range], 0.0, mk_fmt(color, token == TokenKind::Comment));
            }
        }
        ContentKind::Xml => highlight_xml(text, p, font_size, &mut job),
        ContentKind::Plain => {
            job.append(text, 0.0, mk_fmt(base_color, false));
        }
    }

    job
}

fn highlight_json(text: &str, p: Palette, font_size: f32, job: &mut LayoutJob) {
    let fmt = |color: Color32| TextFormat {
        font_id: FontId::monospace(font_size),
        color,
        line_height: Some(font_size * 1.48),
        ..Default::default()
    };

    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            let start = i;
            i += 1;
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            job.append(&text[start..i], 0.0, fmt(p.text));
            continue;
        }

        // String literal: distinguish object key ("key":) from string value
        if b == b'"' {
            let start = i;
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            let mut lookahead = i;
            while lookahead < len && bytes[lookahead].is_ascii_whitespace() {
                lookahead += 1;
            }
            let is_key = lookahead < len && bytes[lookahead] == b':';
            let color = if is_key { p.accent } else { p.added };
            job.append(&text[start..i], 0.0, fmt(color));
            continue;
        }

        // Numbers
        if b.is_ascii_digit() || (b == b'-' && i + 1 < len && bytes[i + 1].is_ascii_digit()) {
            let start = i;
            i += 1;
            while i < len
                && (bytes[i].is_ascii_digit()
                    || matches!(bytes[i], b'.' | b'e' | b'E' | b'+' | b'-'))
            {
                i += 1;
            }
            job.append(&text[start..i], 0.0, fmt(p.modified));
            continue;
        }

        // true / false / null and Mongo shell constructors (ObjectId, ISODate, ...)
        if b.is_ascii_alphabetic() {
            let start = i;
            i += 1;
            while i < len && bytes[i].is_ascii_alphanumeric() {
                i += 1;
            }
            let word = &text[start..i];
            let color = if matches!(
                word,
                "true"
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
                    | "RegExp"
                    | "Timestamp"
            ) {
                p.conflict
            } else {
                p.text
            };
            job.append(word, 0.0, fmt(color));
            continue;
        }

        // Punctuation
        if matches!(b, b'{' | b'}' | b'[' | b']' | b'(' | b')' | b':' | b',') {
            let start = i;
            i += 1;
            job.append(&text[start..i], 0.0, fmt(p.text_dim));
            continue;
        }

        let ch = text[i..].chars().next().unwrap();
        let next = i + ch.len_utf8();
        job.append(&text[i..next], 0.0, fmt(p.text));
        i = next;
    }
}

fn highlight_xml(text: &str, p: Palette, font_size: f32, job: &mut LayoutJob) {
    let mut add = |part: &str, color: Color32| {
        if !part.is_empty() {
            let format = TextFormat {
                font_id: FontId::monospace(font_size),
                color,
                line_height: Some(font_size * 1.48),
                ..Default::default()
            };
            job.append(part, 0.0, format);
        }
    };
    let mut rest = text;
    let mut in_tag = false;
    while let Some(first) = rest.chars().next() {
        let until = |end: &str| rest.find(end).map_or(rest.len(), |i| i + end.len());
        let (len, color) = if rest.starts_with("<!--") {
            (until("-->"), p.text_dim)
        } else if first == '<' {
            // The bracket and the element name.
            in_tag = true;
            let name = rest[1..].find(|c: char| c.is_whitespace() || c == '>');
            (name.map_or(rest.len(), |i| i + 1), p.accent)
        } else if !in_tag {
            (rest.find('<').unwrap_or(rest.len()), p.text)
        } else if first == '>' {
            in_tag = false;
            (1, p.accent)
        } else if first == '"' || first == '\'' {
            let close = rest[1..].find(first).map_or(rest.len(), |i| i + 2);
            (close, p.added)
        } else if first.is_whitespace() || first == '=' || first == '/' {
            (first.len_utf8(), p.text_dim)
        } else {
            let end = rest.find(|c: char| c.is_whitespace() || matches!(c, '=' | '>' | '/'));
            (end.unwrap_or(rest.len()), p.conflict)
        };
        let (part, tail) = rest.split_at(len);
        add(part, color);
        rest = tail;
    }
}

fn highlight_mongo_js(text: &str, p: Palette, font_size: f32, job: &mut LayoutJob) {
    let fmt = |color: Color32, italics: bool| TextFormat {
        font_id: FontId::monospace(font_size),
        color,
        italics,
        line_height: Some(font_size * 1.48),
        ..Default::default()
    };

    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            let start = i;
            i += 1;
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            job.append(&text[start..i], 0.0, fmt(p.text, false));
            continue;
        }

        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            let start = i;
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            job.append(&text[start..i], 0.0, fmt(p.text_dim, true));
            continue;
        }

        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            job.append(&text[start..i], 0.0, fmt(p.text_dim, true));
            continue;
        }

        if b == b'\'' || b == b'"' || b == b'`' {
            let q = b;
            let start = i;
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if bytes[i] == q {
                    i += 1;
                    break;
                }
                i += 1;
            }
            job.append(&text[start..i], 0.0, fmt(p.added, false));
            continue;
        }

        if b.is_ascii_digit() {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'.' || bytes[i] == b'_') {
                i += 1;
            }
            job.append(&text[start..i], 0.0, fmt(p.modified, false));
            continue;
        }

        if b.is_ascii_alphabetic() || b == b'_' || b == b'$' {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'$') {
                i += 1;
            }
            let ident = &text[start..i];
            let mut look = i;
            while look < len && bytes[look].is_ascii_whitespace() {
                look += 1;
            }
            let is_prop_key = look < len && bytes[look] == b':';
            let is_kw = matches!(
                ident,
                "db" | "var"
                    | "let"
                    | "const"
                    | "function"
                    | "return"
                    | "true"
                    | "false"
                    | "null"
                    | "undefined"
                    | "new"
                    | "if"
                    | "else"
                    | "for"
                    | "while"
                    | "try"
                    | "catch"
                    | "ObjectId"
                    | "ISODate"
                    | "NumberLong"
                    | "NumberInt"
                    | "NumberDecimal"
                    | "UUID"
            );
            let color = if ident.starts_with('$') || is_kw {
                p.conflict
            } else if is_prop_key || (look < len && bytes[look] == b'(') {
                p.accent
            } else {
                p.text
            };
            job.append(ident, 0.0, fmt(color, false));
            continue;
        }

        if matches!(b, b'{' | b'}' | b'[' | b']' | b'(' | b')' | b':' | b',' | b';' | b'.') {
            let start = i;
            i += 1;
            job.append(&text[start..i], 0.0, fmt(p.text_dim, false));
            continue;
        }

        let ch = text[i..].chars().next().unwrap();
        let next = i + ch.len_utf8();
        job.append(&text[i..next], 0.0, fmt(p.text, false));
        i = next;
    }
}

/// Finds case-insensitive matches of `query` in `text` and highlights them inside `job`.
pub fn apply_search_highlights(
    job: &mut LayoutJob,
    text: &str,
    query: &str,
    active_idx: usize,
    p: Palette,
) -> Vec<(usize, usize)> {
    let q = query.trim();
    if q.is_empty() {
        return Vec::new();
    }
    let lower_text = text.to_ascii_lowercase();
    let lower_q = q.to_ascii_lowercase();
    let mut matches = Vec::new();
    let mut start = 0usize;
    while let Some(pos) = lower_text[start..].find(&lower_q) {
        let abs = start + pos;
        let end = abs + lower_q.len();
        if text.is_char_boundary(abs) && text.is_char_boundary(end) {
            matches.push((abs, end));
        }
        start = abs + lower_q.len().max(1);
    }
    if matches.is_empty() {
        return matches;
    }

    let active_bg = Color32::from_rgba_unmultiplied(p.accent.r(), p.accent.g(), p.accent.b(), 130);
    let inactive_bg = Color32::from_rgba_unmultiplied(p.accent.r(), p.accent.g(), p.accent.b(), 50);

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
                tail.byte_range = ByteIndex(cur)..ByteIndex(sec_end);
                new_sections.push(tail);
                break;
            }
            let (m_start, m_end) = matches[scan_m];
            if m_start > cur {
                let mut pre = sec.clone();
                pre.byte_range = ByteIndex(cur)..ByteIndex(m_start);
                new_sections.push(pre);
                cur = m_start;
            }
            let hit_end = m_end.min(sec_end);
            if hit_end > cur {
                let mut hit = sec.clone();
                hit.byte_range = ByteIndex(cur)..ByteIndex(hit_end);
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
    matches
}

/// Renders syntax-highlighted code inside a framed scrollable viewport with optional
/// line numbers, word wrap, and search match highlighting.
#[allow(clippy::too_many_arguments)]
pub fn render_code_viewport(
    ui: &mut Ui,
    p: Palette,
    scroll_id: impl std::hash::Hash + std::fmt::Debug,
    text: &str,
    kind: ContentKind,
    base_color: Color32,
    line_numbers: bool,
    word_wrap: bool,
    search_query: &str,
    active_match_idx: usize,
    height: f32,
) {
    let mut job = highlight_code(text, kind, p, TextSize::SM, base_color);
    let _matches = apply_search_highlights(&mut job, text, search_query, active_match_idx, p);

    Frame::new()
        .fill(p.bg)
        .corner_radius(Radius::MD)
        .inner_margin(Margin::same(12))
        .stroke(Stroke::new(1.0, p.border))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.set_min_height((height - 24.0).max(80.0));
            ScrollArea::both()
                .id_salt(scroll_id)
                .max_height((height - 24.0).max(80.0))
                .show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        if line_numbers {
                            let line_count = text.lines().count().max(1);
                            let gutter: String = (1..=line_count)
                                .map(|n| format!("{n:>4}"))
                                .collect::<Vec<_>>()
                                .join("\n");
                            ui.add(
                                Label::new(
                                    RichText::new(gutter)
                                        .monospace()
                                        .size(TextSize::SM)
                                        .color(p.text_dim.gamma_multiply(0.65)),
                                )
                                .selectable(false),
                            );
                            ui.add_space(10.0);
                        }
                        if word_wrap {
                            ui.add(Label::new(job).wrap());
                        } else {
                            ui.add(Label::new(job).extend());
                        }
                    });
                });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_and_formats_json() {
        let raw = r#"[{"_id":{"day":"2026-12-13","district":"Nedostupná místa"},"count":42}]"#;
        let kind = detect_kind(raw, None);
        assert_eq!(kind, ContentKind::Json);
        let pretty = beautify(raw, kind);
        assert!(pretty.contains('\n'));
        assert!(pretty.contains("\"district\": \"Nedostupná místa\""));
    }

    #[test]
    fn formats_compact_mongo_pipeline() {
        let raw = "var dbx = db.getSiblingDB('tst-waste-dustbins-planning'); var rows = dbx.dustbinCollectionPlanStates.aggregate([{ $match: { updatedAt: { $gte: ISODate('2026-12-13T00:00:00Z'), $lt: ISODate('2026-12-17T00:00:00Z') } } }, { $project: { updatedAt: 1, validFrom: 1, validTo: 1, district: { $arrayElemAt: ['$collectionPlans.districtVehicleCrew.name', 0] } } }]);";
        let kind = detect_kind(raw, Some("Mongo/tst-waste-dustbins-planning"));
        assert_eq!(kind, ContentKind::Mongo);
        let pretty = beautify(raw, kind);
        assert!(pretty.contains("getSiblingDB('tst-waste-dustbins-planning');\nvar rows"));
        assert!(pretty.contains("$match:"));
        assert!(pretty.contains("$project:"));
        assert!(pretty.lines().count() >= 8);
    }

    #[test]
    fn formats_sql_clauses() {
        let raw = "SELECT c.ID_COLLECTION, c.CollectionNumber, COUNT(ct.ID_CONTAINER) AS cnt FROM dbo.Collections c LEFT JOIN dbo.Containers ct ON ct.ID_COLLECTION = c.ID_COLLECTION WHERE c.Active = 1 AND c.Deleted = 0 GROUP BY c.ID_COLLECTION, c.CollectionNumber ORDER BY cnt DESC;";
        let kind = detect_kind(raw, Some("MSSQL/TST"));
        assert_eq!(kind, ContentKind::Sql(DbKind::Mssql));
        let pretty = beautify(raw, kind);
        assert!(pretty.contains("\nFROM "));
        assert!(pretty.contains("\nLEFT JOIN "));
        assert!(pretty.contains("\nWHERE "));
        assert!(pretty.contains("\n  AND "));
        assert!(pretty.contains("\nGROUP BY "));
    }
}
