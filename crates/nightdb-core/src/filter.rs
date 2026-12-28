use chrono::{Datelike, Duration, Local, NaiveDate, NaiveDateTime};
use thiserror::Error;

use crate::driver::quote_ident;
use crate::model::{CellValue, ColumnInfo, DbKind, TypeClass};

#[derive(Debug, Error)]
pub enum FilterParseError {
    #[error("Unexpected end of filter input")]
    UnexpectedEof,
    #[error("Unterminated quoted string")]
    UnterminatedQuote,
    #[error("Expected value after operator '{0}'")]
    ExpectedValue(String),
    #[error("Unmatched ')'")]
    UnexpectedCloseParen,
    #[error("Expected ')'")]
    ExpectedCloseParen,
    #[error("Expected 'AND' in BETWEEN expression")]
    ExpectedBetweenAnd,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FilterExpr {
    MatchAll,
    Or(Vec<FilterExpr>),
    And(Vec<FilterExpr>),
    Not(Box<FilterExpr>),
    IsNull,
    IsNotNull,
    IsEmpty,
    IsNotEmpty,
    BoolEq(bool),
    Eq(String),
    Ne(String),
    Lt(String),
    Le(String),
    Gt(String),
    Ge(String),
    Contains(String),
    StartsWith(String),
    EndsWith(String),
    Like(String),
    DateRange { start: String, end: String },
}

#[derive(Debug, Clone, PartialEq)]
pub enum SqlParam {
    Text(String),
    Int(i64),
    Float(f64),
    Bool(bool),
}

/// Parses a column filter string into a `FilterExpr` AST.
///
/// Examples:
/// - `john` -> contains "john"
/// - `^A, ^B` -> starts with "A" OR starts with "B"
/// - `>10 <100` -> > 10 AND < 100
/// - `NOT NULL ~test` -> IS NOT NULL AND NOT contains "test"
/// - `TODAY` / `LAST MONTH` -> date range for today / last month
pub fn parse_filter(input: &str) -> Result<FilterExpr, FilterParseError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(FilterExpr::MatchAll);
    }

    let mut scanner = Scanner::new(trimmed);
    let expr = parse_or(&mut scanner, 0)?;
    scanner.skip_ws();
    if !scanner.is_eof() {
        if scanner.peek_prefix(")") {
            return Err(FilterParseError::UnexpectedCloseParen);
        }
        return Err(FilterParseError::UnexpectedEof);
    }
    Ok(expr)
}

struct Scanner<'a> {
    chars: std::iter::Peekable<std::str::CharIndices<'a>>,
    src: &'a str,
    pos: usize,
}

impl<'a> Scanner<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            chars: src.char_indices().peekable(),
            src,
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while let Some(&(idx, c)) = self.chars.peek() {
            if c.is_whitespace() {
                self.pos = idx + c.len_utf8();
                self.chars.next();
            } else {
                break;
            }
        }
    }

    fn is_eof(&mut self) -> bool {
        self.skip_ws();
        self.chars.peek().is_none()
    }

    fn starts_with_kw(&self, kw: &str) -> bool {
        let rest = &self.src[self.pos..];
        let Some(candidate) = rest.get(..kw.len()) else {
            return false;
        };
        if !candidate.eq_ignore_ascii_case(kw) {
            return false;
        }
        let after = &rest[kw.len()..];
        after.is_empty()
            || after
                .chars()
                .next()
                .is_some_and(|c| c.is_whitespace() || matches!(c, '(' | ')' | ',' | '&' | '|'))
    }

    fn consume_bytes(&mut self, n: usize) {
        let target = self.pos + n;
        while let Some(&(idx, c)) = self.chars.peek() {
            if idx < target {
                self.pos = idx + c.len_utf8();
                self.chars.next();
            } else {
                break;
            }
        }
    }

    fn peek_prefix(&self, p: &str) -> bool {
        self.src[self.pos..].starts_with(p)
    }

    fn read_value(&mut self, paren_depth: usize) -> Result<(String, bool), FilterParseError> {
        self.skip_ws();
        let Some(&(_, first)) = self.chars.peek() else {
            return Err(FilterParseError::UnexpectedEof);
        };

        if first == '\'' || first == '"' {
            let quote = first;
            self.chars.next();
            self.pos += quote.len_utf8();
            let mut out = String::new();
            while let Some((idx, c)) = self.chars.next() {
                self.pos = idx + c.len_utf8();
                if c == '\\' {
                    if let Some((nidx, nc)) = self.chars.next() {
                        self.pos = nidx + nc.len_utf8();
                        match nc {
                            'n' => out.push('\n'),
                            'r' => out.push('\r'),
                            't' => out.push('\t'),
                            other => out.push(other),
                        }
                    } else {
                        return Err(FilterParseError::UnterminatedQuote);
                    }
                } else if c == quote {
                    return Ok((out, true));
                } else {
                    out.push(c);
                }
            }
            return Err(FilterParseError::UnterminatedQuote);
        }

        let mut out = String::new();
        while let Some(&(idx, c)) = self.chars.peek() {
            if c.is_whitespace()
                || c == ','
                || (paren_depth > 0 && c == ')')
                || self.src[idx..].starts_with("&&")
                || self.src[idx..].starts_with("||")
            {
                break;
            }
            out.push(c);
            self.pos = idx + c.len_utf8();
            self.chars.next();
        }
        if out.is_empty() {
            return Err(FilterParseError::UnexpectedEof);
        }
        if is_full_date(&out) {
            let rest = &self.src[self.pos..];
            let time = rest.trim_start();
            let t = time.as_bytes();
            if time.len() < rest.len()
                && t.len() >= 5
                && t[0].is_ascii_digit()
                && t[1].is_ascii_digit()
                && t[2] == b':'
                && t[3].is_ascii_digit()
                && t[4].is_ascii_digit()
            {
                let time_len = time
                    .find(|c: char| c.is_whitespace() || c == ',' || (paren_depth > 0 && c == ')'))
                    .unwrap_or(time.len());
                out.push(' ');
                out.push_str(&time[..time_len]);
                let skip = rest.len() - time.len() + time_len;
                self.consume_bytes(skip);
            }
        }
        Ok((out, false))
    }
}

fn at_or_boundary(scanner: &mut Scanner<'_>, paren_depth: usize) -> bool {
    scanner.is_eof()
        || scanner.peek_prefix(",")
        || scanner.peek_prefix("||")
        || scanner.starts_with_kw("OR")
        || (paren_depth > 0 && scanner.peek_prefix(")"))
}

fn parse_or(scanner: &mut Scanner<'_>, paren_depth: usize) -> Result<FilterExpr, FilterParseError> {
    let mut or_exprs = Vec::new();
    // Skip leading commas for backwards compatibility with split_top_level_commas.
    loop {
        scanner.skip_ws();
        if scanner.peek_prefix(",") {
            scanner.consume_bytes(1);
        } else {
            break;
        }
    }
    if scanner.is_eof() || (paren_depth > 0 && scanner.peek_prefix(")")) {
        return Ok(FilterExpr::MatchAll);
    }

    if scanner.peek_prefix("||") {
        return Err(FilterParseError::ExpectedValue("||".to_string()));
    }
    if scanner.starts_with_kw("OR") {
        return Err(FilterParseError::ExpectedValue("OR".to_string()));
    }

    or_exprs.push(parse_and(scanner, paren_depth)?);

    loop {
        scanner.skip_ws();
        if scanner.peek_prefix(",") {
            scanner.consume_bytes(1);
            loop {
                scanner.skip_ws();
                if scanner.peek_prefix(",") {
                    scanner.consume_bytes(1);
                } else {
                    break;
                }
            }
            if scanner.is_eof() || (paren_depth > 0 && scanner.peek_prefix(")")) {
                break;
            }
            if scanner.peek_prefix("||") {
                return Err(FilterParseError::ExpectedValue("||".to_string()));
            }
            if scanner.starts_with_kw("OR") {
                return Err(FilterParseError::ExpectedValue("OR".to_string()));
            }
            or_exprs.push(parse_and(scanner, paren_depth)?);
        } else if scanner.peek_prefix("||") {
            scanner.consume_bytes(2);
            if scanner.is_eof() {
                return Err(FilterParseError::UnexpectedEof);
            }
            if (paren_depth > 0 && scanner.peek_prefix(")"))
                || scanner.peek_prefix(",")
                || scanner.peek_prefix("||")
                || scanner.starts_with_kw("OR")
            {
                return Err(FilterParseError::ExpectedValue("||".to_string()));
            }
            or_exprs.push(parse_and(scanner, paren_depth)?);
        } else if scanner.starts_with_kw("OR") {
            scanner.consume_bytes(2);
            if scanner.is_eof()
                || (paren_depth > 0 && scanner.peek_prefix(")"))
                || scanner.peek_prefix(",")
                || scanner.peek_prefix("||")
                || scanner.starts_with_kw("OR")
            {
                return Err(FilterParseError::ExpectedValue("OR".to_string()));
            }
            or_exprs.push(parse_and(scanner, paren_depth)?);
        } else {
            break;
        }
    }

    match or_exprs.len() {
        0 => Ok(FilterExpr::MatchAll),
        1 => Ok(or_exprs.into_iter().next().unwrap()),
        _ => Ok(FilterExpr::Or(or_exprs)),
    }
}

fn parse_and(scanner: &mut Scanner<'_>, paren_depth: usize) -> Result<FilterExpr, FilterParseError> {
    scanner.skip_ws();
    if scanner.peek_prefix("&&") {
        return Err(FilterParseError::ExpectedValue("&&".to_string()));
    }
    if scanner.starts_with_kw("AND") {
        return Err(FilterParseError::ExpectedValue("AND".to_string()));
    }

    let mut exprs = vec![parse_not(scanner, paren_depth)?];

    loop {
        if at_or_boundary(scanner, paren_depth) {
            break;
        }
        if scanner.peek_prefix("&&") {
            scanner.consume_bytes(2);
            if at_or_boundary(scanner, paren_depth)
                || scanner.peek_prefix("&&")
                || scanner.starts_with_kw("AND")
            {
                return Err(FilterParseError::ExpectedValue("&&".to_string()));
            }
        } else if scanner.starts_with_kw("AND") {
            scanner.consume_bytes(3);
            if at_or_boundary(scanner, paren_depth)
                || scanner.peek_prefix("&&")
                || scanner.starts_with_kw("AND")
            {
                return Err(FilterParseError::ExpectedValue("AND".to_string()));
            }
        }
        exprs.push(parse_not(scanner, paren_depth)?);
    }

    match exprs.len() {
        0 => Ok(FilterExpr::MatchAll),
        1 => Ok(exprs.into_iter().next().unwrap()),
        _ => Ok(FilterExpr::And(exprs)),
    }
}

fn parse_not(scanner: &mut Scanner<'_>, paren_depth: usize) -> Result<FilterExpr, FilterParseError> {
    scanner.skip_ws();

    if scanner.starts_with_kw("NOT") {
        scanner.consume_bytes(3);
        scanner.skip_ws();
        if scanner.starts_with_kw("NULL") {
            scanner.consume_bytes(4);
            return Ok(FilterExpr::IsNotNull);
        }
        if scanner.starts_with_kw("EMPTY") {
            scanner.consume_bytes(5);
            return Ok(FilterExpr::IsNotEmpty);
        }
        let inner = parse_not(scanner, paren_depth)
            .map_err(|_| FilterParseError::ExpectedValue("NOT".to_string()))?;
        return Ok(FilterExpr::Not(Box::new(inner)));
    }

    if scanner.peek_prefix("!")
        && !scanner.peek_prefix("!=")
        && !scanner.peek_prefix("!^")
        && !scanner.peek_prefix("!$")
    {
        scanner.consume_bytes(1);
        scanner.skip_ws();
        if scanner.starts_with_kw("NULL") {
            scanner.consume_bytes(4);
            return Ok(FilterExpr::IsNotNull);
        }
        if scanner.starts_with_kw("EMPTY") {
            scanner.consume_bytes(5);
            return Ok(FilterExpr::IsNotEmpty);
        }
        let inner = parse_not(scanner, paren_depth)
            .map_err(|_| FilterParseError::ExpectedValue("!".to_string()))?;
        return Ok(FilterExpr::Not(Box::new(inner)));
    }

    parse_primary(scanner, paren_depth)
}

fn parse_primary(
    scanner: &mut Scanner<'_>,
    paren_depth: usize,
) -> Result<FilterExpr, FilterParseError> {
    scanner.skip_ws();
    if scanner.is_eof() {
        return Err(FilterParseError::UnexpectedEof);
    }

    if scanner.peek_prefix("(") {
        scanner.consume_bytes(1);
        scanner.skip_ws();
        if scanner.peek_prefix(")") {
            return Err(FilterParseError::ExpectedValue("()".to_string()));
        }
        let inner = parse_or(scanner, paren_depth + 1)?;
        scanner.skip_ws();
        if !scanner.peek_prefix(")") {
            return Err(FilterParseError::ExpectedCloseParen);
        }
        scanner.consume_bytes(1);
        return Ok(inner);
    }

    if scanner.peek_prefix(")") {
        return Err(FilterParseError::UnexpectedCloseParen);
    }

    if scanner.starts_with_kw("IS") {
        scanner.consume_bytes(2);
        scanner.skip_ws();
        let negated = if scanner.starts_with_kw("NOT") {
            scanner.consume_bytes(3);
            scanner.skip_ws();
            true
        } else {
            false
        };
        if scanner.starts_with_kw("NULL") {
            scanner.consume_bytes(4);
            return Ok(if negated {
                FilterExpr::IsNotNull
            } else {
                FilterExpr::IsNull
            });
        }
        if scanner.starts_with_kw("EMPTY") {
            scanner.consume_bytes(5);
            return Ok(if negated {
                FilterExpr::IsNotEmpty
            } else {
                FilterExpr::IsEmpty
            });
        }
        if scanner.starts_with_kw("TRUE") {
            scanner.consume_bytes(4);
            let e = FilterExpr::BoolEq(true);
            return Ok(if negated { FilterExpr::Not(Box::new(e)) } else { e });
        }
        if scanner.starts_with_kw("FALSE") {
            scanner.consume_bytes(5);
            let e = FilterExpr::BoolEq(false);
            return Ok(if negated { FilterExpr::Not(Box::new(e)) } else { e });
        }
        return Err(FilterParseError::ExpectedValue("IS".to_string()));
    }

    if scanner.starts_with_kw("NULL") {
        scanner.consume_bytes(4);
        return Ok(FilterExpr::IsNull);
    }
    if scanner.starts_with_kw("EMPTY") {
        scanner.consume_bytes(5);
        return Ok(FilterExpr::IsEmpty);
    }
    if scanner.starts_with_kw("TRUE") {
        scanner.consume_bytes(4);
        return Ok(FilterExpr::BoolEq(true));
    }
    if scanner.starts_with_kw("FALSE") {
        scanner.consume_bytes(5);
        return Ok(FilterExpr::BoolEq(false));
    }

    if scanner.starts_with_kw("IN") {
        scanner.consume_bytes(2);
        scanner.skip_ws();
        if !scanner.peek_prefix("(") {
            return Err(FilterParseError::ExpectedValue("IN".to_string()));
        }
        scanner.consume_bytes(1);
        let mut items = Vec::new();
        loop {
            scanner.skip_ws();
            if scanner.peek_prefix(")") {
                scanner.consume_bytes(1);
                break;
            }
            if scanner.is_eof() {
                return Err(FilterParseError::ExpectedCloseParen);
            }
            let (val, _) = scanner
                .read_value(paren_depth + 1)
                .map_err(|_| FilterParseError::ExpectedValue("IN".to_string()))?;
            items.push(FilterExpr::Eq(val));
            scanner.skip_ws();
            if scanner.peek_prefix(",") {
                scanner.consume_bytes(1);
            } else if !scanner.peek_prefix(")") {
                if scanner.is_eof() {
                    return Err(FilterParseError::ExpectedCloseParen);
                }
            }
        }
        return match items.len() {
            0 => Err(FilterParseError::ExpectedValue("IN".to_string())),
            1 => Ok(items.into_iter().next().unwrap()),
            _ => Ok(FilterExpr::Or(items)),
        };
    }

    if scanner.starts_with_kw("BETWEEN") {
        scanner.consume_bytes(7);
        scanner.skip_ws();
        let low = if let Some((start, _)) = try_parse_relative_range(scanner) {
            FilterExpr::Ge(start)
        } else {
            let (v, _) = scanner
                .read_value(paren_depth)
                .map_err(|_| FilterParseError::ExpectedValue("BETWEEN".to_string()))?;
            FilterExpr::Ge(v)
        };
        scanner.skip_ws();
        if !scanner.starts_with_kw("AND") {
            return Err(FilterParseError::ExpectedBetweenAnd);
        }
        scanner.consume_bytes(3);
        scanner.skip_ws();
        let high = if let Some((_, end)) = try_parse_relative_range(scanner) {
            FilterExpr::Lt(end)
        } else {
            let (v, _) = scanner
                .read_value(paren_depth)
                .map_err(|_| FilterParseError::ExpectedValue("BETWEEN ... AND".to_string()))?;
            FilterExpr::Le(v)
        };
        return Ok(FilterExpr::And(vec![low, high]));
    }

    for (kw, len) in [("ILIKE", 5usize), ("LIKE", 4usize)] {
        if scanner.starts_with_kw(kw) {
            scanner.consume_bytes(len);
            let (pat, _) = scanner
                .read_value(paren_depth)
                .map_err(|_| FilterParseError::ExpectedValue(kw.to_string()))?;
            return Ok(FilterExpr::Like(pat));
        }
    }

    // Relative date keywords
    if let Some(range) = try_parse_relative_date(scanner) {
        return Ok(range);
    }

    // Multi-char prefix operators
    for (op, kind) in [
        ("!^", "not_starts"),
        ("!$", "not_ends"),
        ("!==", "ne"),
        ("!=", "ne"),
        ("<>", "ne"),
        ("<=", "le"),
        ("=<", "le"),
        (">=", "ge"),
        ("=>", "ge"),
        ("==", "eq"),
    ] {
        if scanner.peek_prefix(op) {
            scanner.consume_bytes(op.len());
            if matches!(kind, "eq" | "ne" | "le" | "ge") {
                scanner.skip_ws();
                if let Some((start, end)) = try_parse_relative_range(scanner) {
                    return Ok(match kind {
                        "eq" => FilterExpr::DateRange { start, end },
                        "ne" => FilterExpr::Not(Box::new(FilterExpr::DateRange { start, end })),
                        "le" => FilterExpr::Lt(end),
                        "ge" => FilterExpr::Ge(start),
                        _ => unreachable!(),
                    });
                }
            }
            let (val, _) = scanner
                .read_value(paren_depth)
                .map_err(|_| FilterParseError::ExpectedValue(op.to_string()))?;
            return Ok(match kind {
                "not_starts" => FilterExpr::Not(Box::new(FilterExpr::StartsWith(val))),
                "not_ends" => FilterExpr::Not(Box::new(FilterExpr::EndsWith(val))),
                "eq" => FilterExpr::Eq(val),
                "ne" => FilterExpr::Ne(val),
                "le" => FilterExpr::Le(val),
                "ge" => FilterExpr::Ge(val),
                _ => unreachable!(),
            });
        }
    }

    // Single-char prefix operators
    for (op, kind) in [
        ("=", "eq"),
        ("<", "lt"),
        (">", "gt"),
        ("^", "starts"),
        ("$", "ends"),
        ("+", "contains"),
        ("~", "not_contains"),
    ] {
        if scanner.peek_prefix(op) {
            scanner.consume_bytes(op.len());
            if matches!(kind, "eq" | "lt" | "gt") {
                scanner.skip_ws();
                if let Some((start, end)) = try_parse_relative_range(scanner) {
                    return Ok(match kind {
                        "eq" => FilterExpr::DateRange { start, end },
                        "lt" => FilterExpr::Lt(start),
                        "gt" => FilterExpr::Ge(end),
                        _ => unreachable!(),
                    });
                }
            }
            let (val, _) = scanner
                .read_value(paren_depth)
                .map_err(|_| FilterParseError::ExpectedValue(op.to_string()))?;
            return Ok(match kind {
                "eq" => FilterExpr::Eq(val),
                "lt" => FilterExpr::Lt(val),
                "gt" => FilterExpr::Gt(val),
                "starts" => FilterExpr::StartsWith(val),
                "ends" => FilterExpr::EndsWith(val),
                "contains" => FilterExpr::Contains(val),
                "not_contains" => FilterExpr::Not(Box::new(FilterExpr::Contains(val))),
                _ => unreachable!(),
            });
        }
    }

    // Bare value (quoted or unquoted), with optional `a..b` / `a..=b` range shorthand.
    let (val, quoted) = scanner.read_value(paren_depth)?;
    if !quoted && let Some((a, rest)) = val.split_once("..") {
        let b = rest.strip_prefix('=').unwrap_or(rest);
        if !a.is_empty() && !b.is_empty() && !b.starts_with('.') {
            return Ok(FilterExpr::And(vec![
                FilterExpr::Ge(a.to_string()),
                FilterExpr::Le(b.to_string()),
            ]));
        }
    }
    Ok(FilterExpr::Contains(val))
}

fn date_range_pair(start: NaiveDate, end_exclusive: NaiveDate) -> (String, String) {
    (
        start.format("%Y-%m-%d").to_string(),
        end_exclusive.format("%Y-%m-%d").to_string(),
    )
}

fn month_start(year: i32, month: i32) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(year, month as u32, 1)
}

fn try_parse_relative_date(scanner: &mut Scanner<'_>) -> Option<FilterExpr> {
    let (start, end) = try_parse_relative_range(scanner)?;
    Some(FilterExpr::DateRange { start, end })
}

fn try_parse_relative_range(scanner: &mut Scanner<'_>) -> Option<(String, String)> {
    let today = Local::now().date_naive();
    let day = Duration::days(1);

    for (kw, shift) in [("TODAY", 0i64), ("YESTERDAY", -1), ("TOMORROW", 1)] {
        if scanner.starts_with_kw(kw) {
            scanner.consume_bytes(kw.len());
            let d = today + Duration::days(shift);
            return Some(date_range_pair(d, d + day));
        }
    }

    for (kw, offset) in [("LAST", -1i32), ("THIS", 0i32), ("NEXT", 1i32)] {
        if scanner.starts_with_kw(kw) {
            let saved = scanner.pos;
            scanner.consume_bytes(kw.len());
            scanner.skip_ws();
            if scanner.starts_with_kw("WEEK") {
                scanner.consume_bytes(4);
                let days_from_mon = today.weekday().num_days_from_monday() as i64;
                let mon = today - Duration::days(days_from_mon) + Duration::weeks(offset as i64);
                return Some(date_range_pair(mon, mon + Duration::weeks(1)));
            }
            if scanner.starts_with_kw("MONTH") {
                scanner.consume_bytes(5);
                let (y, m) = shift_month(today.year(), today.month() as i32, offset);
                let (ny, nm) = shift_month(y, m, 1);
                return Some(date_range_pair(month_start(y, m)?, month_start(ny, nm)?));
            }
            if scanner.starts_with_kw("YEAR") {
                scanner.consume_bytes(4);
                let y = today.year() + offset;
                return Some(date_range_pair(month_start(y, 1)?, month_start(y + 1, 1)?));
            }
            *scanner = Scanner::new(scanner.src);
            scanner.consume_bytes(saved);
        }
    }
    None
}

fn shift_month(year: i32, month: i32, delta: i32) -> (i32, i32) {
    let total = year * 12 + (month - 1) + delta;
    let y = total.div_euclid(12);
    let m = total.rem_euclid(12) + 1;
    (y, m)
}

fn is_full_date(s: &str) -> bool {
    s.len() == 10 && NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()
}

/// `[start, end)` covered by a partial or exact date such as `2025`, `2025-06` or `2025-06-01 10:30`.
fn partial_date(value: &str) -> Option<(String, String)> {
    let v = value.trim().replace('T', " ");
    let digits = |s: &str, n: usize| s.len() == n && s.bytes().all(|b| b.is_ascii_digit());
    let day = |d: NaiveDate| d.format("%Y-%m-%d").to_string();
    let stamp = |d: NaiveDateTime| d.format("%Y-%m-%d %H:%M:%S").to_string();
    if digits(&v, 4) {
        let y: i32 = v.parse().ok()?;
        return Some((day(month_start(y, 1)?), day(month_start(y + 1, 1)?)));
    }
    if v.len() == 7 && v.is_ascii() && v.as_bytes()[4] == b'-' && digits(&v[..4], 4) {
        let y: i32 = v[..4].parse().ok()?;
        let m: i32 = v[5..].parse().ok()?;
        let (ny, nm) = shift_month(y, m, 1);
        return Some((day(month_start(y, m)?), day(month_start(ny, nm)?)));
    }
    if let Ok(d) = NaiveDate::parse_from_str(&v, "%Y-%m-%d") {
        return Some((day(d), day(d.succ_opt()?)));
    }
    if let Ok(t) = NaiveDateTime::parse_from_str(&v, "%Y-%m-%d %H:%M") {
        return Some((stamp(t), stamp(t + Duration::minutes(1))));
    }
    if let Ok(t) = NaiveDateTime::parse_from_str(&v, "%Y-%m-%d %H:%M:%S") {
        return Some((stamp(t), stamp(t + Duration::seconds(1))));
    }
    None
}

/// Reinterpret an expression for a column type: on date columns `2025-06` means the whole month,
/// on numeric columns a bare number like `6` means `= 6`, and on boolean columns `1`/`0`/`true`/`false`
/// map to `BoolEq`.
pub fn typed(expr: FilterExpr, class: TypeClass) -> FilterExpr {
    if !class.is_temporal() && !class.is_numeric() && class != TypeClass::Bool {
        return expr;
    }
    match expr {
        FilterExpr::Or(items) => FilterExpr::Or(items.into_iter().map(|e| typed(e, class)).collect()),
        FilterExpr::And(items) => {
            FilterExpr::And(items.into_iter().map(|e| typed(e, class)).collect())
        }
        FilterExpr::Not(inner) => FilterExpr::Not(Box::new(typed(*inner, class))),
        FilterExpr::Contains(v) if class.is_numeric() && is_valid_number(&v) => FilterExpr::Eq(v),
        FilterExpr::Contains(ref v) | FilterExpr::Eq(ref v) if class == TypeClass::Bool => {
            match parse_bool_token(v) {
                Some(b) => FilterExpr::BoolEq(b),
                None => expr,
            }
        }
        FilterExpr::Ne(ref v) if class == TypeClass::Bool => match parse_bool_token(v) {
            Some(b) => FilterExpr::Not(Box::new(FilterExpr::BoolEq(b))),
            None => expr,
        },
        FilterExpr::Eq(v) | FilterExpr::Contains(v)
            if class.is_temporal() && partial_date(&v).is_some() =>
        {
            let (start, end) = partial_date(&v).unwrap_or_default();
            FilterExpr::DateRange { start, end }
        }
        FilterExpr::Ne(v) if class.is_temporal() && partial_date(&v).is_some() => {
            let (start, end) = partial_date(&v).unwrap_or_default();
            FilterExpr::Not(Box::new(FilterExpr::DateRange { start, end }))
        }
        FilterExpr::Lt(v) if class.is_temporal() => {
            FilterExpr::Lt(partial_date(&v).map_or(v, |r| r.0))
        }
        FilterExpr::Ge(v) if class.is_temporal() => {
            FilterExpr::Ge(partial_date(&v).map_or(v, |r| r.0))
        }
        FilterExpr::Gt(v) if class.is_temporal() => match partial_date(&v) {
            Some(r) => FilterExpr::Ge(r.1),
            None => FilterExpr::Gt(v),
        },
        FilterExpr::Le(v) if class.is_temporal() => match partial_date(&v) {
            Some(r) => FilterExpr::Lt(r.1),
            None => FilterExpr::Le(v),
        },
        other => other,
    }
}

fn is_valid_number(v: &str) -> bool {
    v.trim().parse::<f64>().is_ok_and(f64::is_finite)
}

fn parse_bool_token(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

/// Validates filter syntax and value compatibility against a column's `TypeClass`.
pub fn validate_filter(input: &str, class: TypeClass) -> Result<(), String> {
    let expr = parse_filter(input).map_err(|e| e.to_string())?;
    validate_expr(&expr, class)
}

fn validate_expr(expr: &FilterExpr, class: TypeClass) -> Result<(), String> {
    match expr {
        FilterExpr::MatchAll
        | FilterExpr::IsNull
        | FilterExpr::IsNotNull
        | FilterExpr::IsEmpty
        | FilterExpr::IsNotEmpty
        | FilterExpr::BoolEq(_)
        | FilterExpr::DateRange { .. } => Ok(()),
        FilterExpr::Or(items) | FilterExpr::And(items) => {
            for item in items {
                validate_expr(item, class)?;
            }
            Ok(())
        }
        FilterExpr::Not(inner) => validate_expr(inner, class),
        FilterExpr::Eq(v)
        | FilterExpr::Ne(v)
        | FilterExpr::Lt(v)
        | FilterExpr::Le(v)
        | FilterExpr::Gt(v)
        | FilterExpr::Ge(v) => {
            if class.is_temporal()
                && partial_date(v).is_none()
                && normalize_mssql_temporal(v).is_none()
            {
                return Err(format!("Invalid date/time value: '{v}'"));
            }
            if class.is_numeric() && !is_valid_number(v) {
                return Err(format!("Invalid number: '{v}'"));
            }
            if class == TypeClass::Bool
                && matches!(expr, FilterExpr::Eq(_) | FilterExpr::Ne(_))
                && parse_bool_token(v).is_none()
            {
                return Err(format!("Invalid boolean: '{v}'"));
            }
            Ok(())
        }
        FilterExpr::Contains(v) => {
            if class.is_temporal()
                && partial_date(v).is_none()
                && normalize_mssql_temporal(v).is_none()
            {
                return Err(format!("Invalid date/time value: '{v}'"));
            }
            if class.is_numeric() && !is_valid_number(v) {
                return Err(format!("Invalid number: '{v}'"));
            }
            if class == TypeClass::Bool && parse_bool_token(v).is_none() {
                return Err(format!("Invalid boolean: '{v}'"));
            }
            Ok(())
        }
        FilterExpr::StartsWith(_) | FilterExpr::EndsWith(_) | FilterExpr::Like(_) => Ok(()),
    }
}

/// Compiles all per-column filters and optional multi-column `search_text` into a SQL `WHERE ...` clause (or empty string).
pub fn compile_table_where(
    filters: &[(String, String)],
    search_text: Option<&str>,
    columns: &[ColumnInfo],
    kind: DbKind,
    params: &mut Vec<SqlParam>,
) -> Result<String, FilterParseError> {
    compile_table_where_with(filters, search_text, columns, kind, params, |name| {
        quote_ident(kind, name)
    })
}

/// Same as [`compile_table_where`], but `col_sql` supplies the SQL expression of a column.
pub fn compile_table_where_with(
    filters: &[(String, String)],
    search_text: Option<&str>,
    columns: &[ColumnInfo],
    kind: DbKind,
    params: &mut Vec<SqlParam>,
    col_sql: impl Fn(&str) -> String,
) -> Result<String, FilterParseError> {
    let class_of = |name: &str| {
        columns
            .iter()
            .find(|c| c.name == name)
            .map_or(TypeClass::Other, |c| c.class())
    };
    // Stable order keeps the generated SQL identical between runs.
    let mut filters: Vec<&(String, String)> = filters.iter().collect();
    filters.sort();

    let mut where_parts = Vec::new();
    for (col, raw) in filters {
        if raw.trim().is_empty() {
            continue;
        }
        let expr = typed(parse_filter(raw)?, class_of(col));
        where_parts.push(condition(&expr, &col_sql(col), class_of(col), kind, params));
    }

    if let Some(search) = search_text {
        let s = search.trim();
        if !s.is_empty() {
            let expr = parse_filter(s)?;
            let or_parts: Vec<String> = columns
                .iter()
                .filter(|c| c.class() != TypeClass::Binary)
                .map(|c| {
                    let expr = typed(expr.clone(), c.class());
                    condition(&expr, &col_sql(&c.name), c.class(), kind, params)
                })
                .collect();
            if !or_parts.is_empty() {
                where_parts.push(format!("({})", or_parts.join(" OR ")));
            }
        }
    }

    if where_parts.is_empty() {
        Ok(String::new())
    } else {
        Ok(format!(" WHERE {}", where_parts.join(" AND ")))
    }
}

/// Compiles a `FilterExpr` into a parameterized SQL condition for the given column and dialect.
pub fn to_sql_where(
    expr: &FilterExpr,
    column: &str,
    kind: DbKind,
    params: &mut Vec<SqlParam>,
) -> String {
    condition(expr, &quote_ident(kind, column), TypeClass::Other, kind, params)
}

/// Placeholder of the n-th parameter (1-based).
fn placeholder(kind: DbKind, n: usize) -> String {
    match kind {
        DbKind::Sqlite | DbKind::Mysql => "?".to_string(),
        DbKind::Postgres | DbKind::Mongo => format!("${n}"),
        DbKind::Mssql => format!("@P{n}"),
    }
}

/// `to_sql_where` with the column type, which SQL Server needs: unlike the other engines it
/// fails on a comparison between text and a number or boolean it cannot convert.
fn condition(
    expr: &FilterExpr,
    col: &str,
    class: TypeClass,
    kind: DbKind,
    params: &mut Vec<SqlParam>,
) -> String {
    let col = col.to_string();
    let col_text = match kind {
        DbKind::Sqlite => format!("CAST({col} AS TEXT)"),
        DbKind::Postgres => format!("CAST({col} AS TEXT)"),
        DbKind::Mysql => format!("CAST({col} AS CHAR)"),
        // Style 121 is ISO 8601; the default for `datetime` would be `Jan  1 2025 12:00AM`.
        DbKind::Mssql if class.is_temporal() || class == TypeClass::Time => {
            format!("CONVERT(NVARCHAR(50), {col}, 121)")
        }
        // `sql_variant` cannot be converted to a MAX type.
        DbKind::Mssql if class == TypeClass::Other => format!("CAST({col} AS NVARCHAR(4000))"),
        DbKind::Mssql => format!("CAST({col} AS NVARCHAR(MAX))"),
        DbKind::Mongo => col.to_string(),
    };

    let push_param = |p: SqlParam, params: &mut Vec<SqlParam>| -> String {
        params.push(p);
        placeholder(kind, params.len())
    };

    let like_op = match kind {
        DbKind::Postgres => "ILIKE",
        DbKind::Sqlite | DbKind::Mysql | DbKind::Mssql | DbKind::Mongo => "LIKE",
    };

    // PostgreSQL and MySQL escape LIKE with a backslash by default, SQLite and SQL Server do not.
    let escape = match kind {
        DbKind::Sqlite | DbKind::Mssql => " ESCAPE '\\'",
        _ => "",
    };
    let like = |v: &str| match kind {
        // `[...]` is a character class in SQL Server.
        DbKind::Mssql => escape_like(v).replace('[', "\\["),
        _ => escape_like(v),
    };

    match expr {
        FilterExpr::MatchAll => "1=1".to_string(),
        // A flat `IN`: a long `OR` chain exceeds SQLite's expression depth of 1000.
        FilterExpr::Or(items)
            if items.len() > 1 && items.iter().all(|e| matches!(e, FilterExpr::Eq(_))) =>
        {
            let (mut texts, mut values) = (Vec::new(), Vec::new());
            for item in items {
                if let FilterExpr::Eq(raw) = item {
                    match cmp_param(raw, class, kind) {
                        p @ SqlParam::Text(_) => texts.push(p),
                        p => values.push(p),
                    }
                }
            }
            let mut parts = Vec::new();
            for (lhs, group) in [(&col, values), (&col_text, texts)] {
                if group.is_empty() {
                    continue;
                }
                let list: Vec<String> = group.into_iter().map(|p| push_param(p, params)).collect();
                parts.push(format!("{lhs} IN ({})", list.join(", ")));
            }
            format!("({})", parts.join(" OR "))
        }
        FilterExpr::Or(items) => {
            let parts: Vec<String> = items
                .iter()
                .map(|e| condition(e, &col, class, kind, params))
                .collect();
            format!("({})", parts.join(" OR "))
        }
        FilterExpr::And(items) => {
            let parts: Vec<String> = items
                .iter()
                .map(|e| condition(e, &col, class, kind, params))
                .collect();
            format!("({})", parts.join(" AND "))
        }
        FilterExpr::Not(inner) => {
            let inner_sql = condition(inner, &col, class, kind, params);
            format!("(NOT {inner_sql})")
        }
        FilterExpr::IsNull => format!("{col} IS NULL"),
        FilterExpr::IsNotNull => format!("{col} IS NOT NULL"),
        FilterExpr::IsEmpty => format!("({col} IS NULL OR {col_text} = '')"),
        FilterExpr::IsNotEmpty => format!("({col} IS NOT NULL AND {col_text} <> '')"),
        FilterExpr::BoolEq(b)
            if kind == DbKind::Mssql && class != TypeClass::Bool && !class.is_numeric() =>
        {
            let word = push_param(SqlParam::Text(b.to_string()), params);
            let digit = push_param(SqlParam::Text(u8::from(*b).to_string()), params);
            format!("({col_text} = {word} OR {col_text} = {digit})")
        }
        FilterExpr::BoolEq(b) => {
            let ph = push_param(SqlParam::Bool(*b), params);
            format!("{col} = {ph}")
        }
        FilterExpr::Eq(v) => compile_cmp(&col, &col_text, "=", v, class, kind, params),
        FilterExpr::Ne(v) => compile_cmp(&col, &col_text, "<>", v, class, kind, params),
        FilterExpr::Lt(v) => compile_cmp(&col, &col_text, "<", v, class, kind, params),
        FilterExpr::Le(v) => compile_cmp(&col, &col_text, "<=", v, class, kind, params),
        FilterExpr::Gt(v) => compile_cmp(&col, &col_text, ">", v, class, kind, params),
        FilterExpr::Ge(v) => compile_cmp(&col, &col_text, ">=", v, class, kind, params),
        FilterExpr::Contains(v) => {
            let ph = push_param(SqlParam::Text(format!("%{}%", like(v))), params);
            format!("{col_text} {like_op} {ph}{escape}")
        }
        FilterExpr::StartsWith(v) => {
            let ph = push_param(SqlParam::Text(format!("{}%", like(v))), params);
            format!("{col_text} {like_op} {ph}{escape}")
        }
        FilterExpr::EndsWith(v) => {
            let ph = push_param(SqlParam::Text(format!("%{}", like(v))), params);
            format!("{col_text} {like_op} {ph}{escape}")
        }
        FilterExpr::Like(pat) => {
            let ph = push_param(SqlParam::Text(pat.clone()), params);
            format!("{col_text} {like_op} {ph}{escape}")
        }
        FilterExpr::DateRange { start, end } => {
            // SQLite stores dates as text; servers compare natively.
            let as_text = kind == DbKind::Sqlite || (kind == DbKind::Mssql && !class.is_temporal());
            let (start_val, end_val) = if kind == DbKind::Mssql && class.is_temporal() {
                (
                    normalize_mssql_temporal(start).unwrap_or_else(|| start.clone()),
                    normalize_mssql_temporal(end).unwrap_or_else(|| end.clone()),
                )
            } else {
                (start.clone(), end.clone())
            };
            let p1 = push_param(SqlParam::Text(start_val), params);
            let p2 = push_param(SqlParam::Text(end_val), params);
            let lhs = if as_text { &col_text } else { &col };
            format!("({lhs} >= {p1} AND {lhs} < {p2})")
        }
    }
}

/// Formats an ISO date/datetime as `YYYY-MM-DDTHH:MM:SS[.f]` so SQL Server parses it
/// independently of the connection's `DATEFORMAT` / `LANGUAGE` setting.
pub(crate) fn normalize_mssql_temporal(raw: &str) -> Option<String> {
    let v = raw.trim();
    if NaiveDate::parse_from_str(v, "%Y-%m-%d").is_ok() {
        return Some(format!("{v}T00:00:00"));
    }
    let spaced = v.replace('T', " ");
    if NaiveDateTime::parse_from_str(&spaced, "%Y-%m-%d %H:%M").is_ok() {
        return Some(format!("{}T{}:00", &spaced[..10], &spaced[11..16]));
    }
    if NaiveDateTime::parse_from_str(&spaced, "%Y-%m-%d %H:%M:%S%.f").is_ok() {
        return Some(spaced.replacen(' ', "T", 1));
    }
    None
}

fn compile_cmp(
    col: &str,
    col_text: &str,
    op: &str,
    raw: &str,
    class: TypeClass,
    kind: DbKind,
    params: &mut Vec<SqlParam>,
) -> String {
    if class.is_temporal()
        && kind != DbKind::Sqlite
        && let Some(iso) = normalize_mssql_temporal(raw)
    {
        let value = if kind == DbKind::Mssql {
            iso
        } else {
            raw.trim().to_string()
        };
        params.push(SqlParam::Text(value));
        let ph = placeholder(kind, params.len());
        return format!("{col} {op} {ph}");
    }
    let param = cmp_param(raw, class, kind);
    let use_text = matches!(param, SqlParam::Text(_));
    params.push(param);
    let ph = placeholder(kind, params.len());
    if use_text {
        format!("{col_text} {op} {ph}")
    } else {
        format!("{col} {op} {ph}")
    }
}

/// The parameter a compared value is sent as; `Text` also means the column is cast to text.
fn cmp_param(raw: &str, class: TypeClass, kind: DbKind) -> SqlParam {
    let trimmed = raw.trim();
    // Only bind numbers for numeric/bool columns (or untyped `Other` outside SQL Server, which
    // would otherwise coerce the whole text column to a number and fail on the first word).
    let numbers = class.is_numeric()
        || class == TypeClass::Bool
        || (class == TypeClass::Other && kind != DbKind::Mssql);
    if !numbers {
        SqlParam::Text(raw.to_string())
    } else if let Ok(i) = trimmed.parse::<i64>() {
        SqlParam::Int(i)
    } else if let Ok(f) = trimmed.parse::<f64>()
        && f.is_finite()
    {
        SqlParam::Float(f)
    } else {
        SqlParam::Text(raw.to_string())
    }
}

fn escape_like(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// Evaluates a `FilterExpr` in-memory against a single `CellValue`.
pub fn eval_cell(expr: &FilterExpr, cell: &CellValue) -> bool {
    match expr {
        FilterExpr::MatchAll => true,
        FilterExpr::Or(items) => items.iter().any(|e| eval_cell(e, cell)),
        FilterExpr::And(items) => items.iter().all(|e| eval_cell(e, cell)),
        FilterExpr::Not(inner) => !eval_cell(inner, cell),
        FilterExpr::IsNull => cell.is_null(),
        FilterExpr::IsNotNull => !cell.is_null(),
        FilterExpr::IsEmpty => match cell {
            CellValue::Null => true,
            CellValue::Text(s) => s.is_empty(),
            _ => false,
        },
        FilterExpr::IsNotEmpty => match cell {
            CellValue::Null => false,
            CellValue::Text(s) => !s.is_empty(),
            _ => true,
        },
        FilterExpr::BoolEq(target) => match cell {
            CellValue::Bool(b) => b == target,
            CellValue::Int(i) => (*i != 0) == *target,
            CellValue::Text(s) => {
                let low = s.trim().to_ascii_lowercase();
                if *target {
                    low == "true" || low == "1"
                } else {
                    low == "false" || low == "0"
                }
            }
            _ => false,
        },
        FilterExpr::Eq(v) => compare_cell(cell, v, |o| o == std::cmp::Ordering::Equal),
        FilterExpr::Ne(v) => compare_cell(cell, v, |o| o != std::cmp::Ordering::Equal),
        FilterExpr::Lt(v) => compare_cell(cell, v, |o| o == std::cmp::Ordering::Less),
        FilterExpr::Le(v) => compare_cell(cell, v, |o| o != std::cmp::Ordering::Greater),
        FilterExpr::Gt(v) => compare_cell(cell, v, |o| o == std::cmp::Ordering::Greater),
        FilterExpr::Ge(v) => compare_cell(cell, v, |o| o != std::cmp::Ordering::Less),
        FilterExpr::Contains(v) => {
            if cell.is_null() {
                return false;
            }
            cell.as_display_string()
                .to_lowercase()
                .contains(&v.to_lowercase())
        }
        FilterExpr::StartsWith(v) => {
            if cell.is_null() {
                return false;
            }
            cell.as_display_string()
                .to_lowercase()
                .starts_with(&v.to_lowercase())
        }
        FilterExpr::EndsWith(v) => {
            if cell.is_null() {
                return false;
            }
            cell.as_display_string()
                .to_lowercase()
                .ends_with(&v.to_lowercase())
        }
        FilterExpr::Like(pat) => {
            if cell.is_null() {
                return false;
            }
            like_match(&cell.as_display_string(), pat)
        }
        FilterExpr::DateRange { start, end } => {
            if cell.is_null() {
                return false;
            }
            let s = cell.as_display_string().replace('T', " ");
            s.as_str() >= start.as_str() && s.as_str() < end.as_str()
        }
    }
}

fn like_match(text: &str, pattern: &str) -> bool {
    let t: Vec<char> = text.to_lowercase().chars().collect();
    #[derive(Clone, Copy)]
    enum Token {
        AnySeq,
        AnyOne,
        Char(char),
    }
    let mut pat = Vec::new();
    let lower = pattern.to_lowercase();
    let mut chars = lower.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                if let Some(esc) = chars.next() {
                    pat.push(Token::Char(esc));
                } else {
                    pat.push(Token::Char('\\'));
                }
            }
            '%' => {
                if !matches!(pat.last(), Some(Token::AnySeq)) {
                    pat.push(Token::AnySeq);
                }
            }
            '_' => pat.push(Token::AnyOne),
            other => pat.push(Token::Char(other)),
        }
    }

    let mut dp = vec![false; pat.len() + 1];
    dp[0] = true;
    for (j, tok) in pat.iter().enumerate() {
        if matches!(tok, Token::AnySeq) {
            dp[j + 1] = dp[j];
        }
    }
    for &tc in &t {
        let mut next = vec![false; pat.len() + 1];
        for (j, tok) in pat.iter().enumerate() {
            next[j + 1] = match tok {
                Token::AnySeq => next[j] || dp[j + 1],
                Token::AnyOne => dp[j],
                Token::Char(pc) => dp[j] && tc == *pc,
            };
        }
        dp = next;
    }
    dp[pat.len()]
}

fn compare_cell(cell: &CellValue, raw: &str, pred: fn(std::cmp::Ordering) -> bool) -> bool {
    if cell.is_null() {
        return false;
    }
    if let (CellValue::Int(a), Ok(b)) = (cell, raw.trim().parse::<i64>()) {
        return pred(a.cmp(&b));
    }
    if let (Some(a), Ok(b)) = (cell.as_f64(), raw.trim().parse::<f64>()) {
        if let Some(ord) = a.partial_cmp(&b) {
            return pred(ord);
        }
    }
    let mut a_str = cell.as_display_string().to_lowercase();
    let mut b_str = raw.to_lowercase();
    if partial_date(raw).is_some() || normalize_mssql_temporal(raw).is_some() {
        a_str = a_str.replace('t', " ");
        b_str = b_str.replace('t', " ");
    }
    pred(a_str.cmp(&b_str))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_bare_and_quoted() {
        assert_eq!(parse_filter("john").unwrap(), FilterExpr::Contains("john".into()));
        assert_eq!(
            parse_filter("\"hello world\"").unwrap(),
            FilterExpr::Contains("hello world".into())
        );
    }

    #[test]
    fn test_equality_list_compiles_to_in() {
        let mut params = Vec::new();
        let expr = parse_filter("=1,=2,=abc").unwrap();
        let sql = to_sql_where(&expr, "id", DbKind::Sqlite, &mut params);
        assert_eq!(sql, r#"("id" IN (?, ?) OR CAST("id" AS TEXT) IN (?))"#);
        assert_eq!(params.len(), 3);
    }

    #[test]
    fn test_parse_or_and_combinators() {
        let expr = parse_filter("^A ^B, =42").unwrap();
        assert_eq!(
            expr,
            FilterExpr::Or(vec![
                FilterExpr::And(vec![
                    FilterExpr::StartsWith("A".into()),
                    FilterExpr::StartsWith("B".into()),
                ]),
                FilterExpr::Eq("42".into()),
            ])
        );
    }

    #[test]
    fn test_parse_null_empty_negation() {
        assert_eq!(parse_filter("NULL").unwrap(), FilterExpr::IsNull);
        assert_eq!(parse_filter("NOT NULL").unwrap(), FilterExpr::IsNotNull);
        assert_eq!(parse_filter("EMPTY").unwrap(), FilterExpr::IsEmpty);
        assert_eq!(parse_filter("NOT EMPTY").unwrap(), FilterExpr::IsNotEmpty);
        assert_eq!(
            parse_filter("~spam").unwrap(),
            FilterExpr::Not(Box::new(FilterExpr::Contains("spam".into())))
        );
    }

    #[test]
    fn test_eval_cell_numeric_range() {
        let expr = parse_filter(">=10 <100").unwrap();
        assert!(eval_cell(&expr, &CellValue::Int(10)));
        assert!(eval_cell(&expr, &CellValue::Int(55)));
        assert!(!eval_cell(&expr, &CellValue::Int(100)));
        assert!(!eval_cell(&expr, &CellValue::Null));
    }

    #[test]
    fn test_sql_compilation_sqlite_and_postgres() {
        let expr = parse_filter("^Al, =99").unwrap();
        let mut params = Vec::new();
        let sql_pg = to_sql_where(&expr, "name", DbKind::Postgres, &mut params);
        assert_eq!(sql_pg, "(CAST(\"name\" AS TEXT) ILIKE $1 OR \"name\" = $2)");
        assert_eq!(params, vec![SqlParam::Text("Al%".into()), SqlParam::Int(99)]);

        let mut params2 = Vec::new();
        let sql_sq = to_sql_where(&expr, "name", DbKind::Sqlite, &mut params2);
        assert_eq!(
            sql_sq,
            "(CAST(\"name\" AS TEXT) LIKE ? ESCAPE '\\' OR \"name\" = ?)"
        );
    }

    #[test]
    fn sql_server_dialect() {
        let columns = [
            ColumnInfo::named("id", "int"),
            ColumnInfo::named("name", "nvarchar(50)"),
            ColumnInfo::named("at", "datetime"),
        ];
        let compile = |column: &str, raw: &str| {
            let mut params = Vec::new();
            let filters = [(column.to_string(), raw.to_string())];
            let sql = compile_table_where(&filters, None, &columns, DbKind::Mssql, &mut params)
                .unwrap();
            (sql, params)
        };
        let text = |s: &str| SqlParam::Text(s.to_string());

        let (sql, params) = compile("name", "^a[1]_");
        assert_eq!(sql, " WHERE CAST([name] AS NVARCHAR(MAX)) LIKE @P1 ESCAPE '\\'");
        assert_eq!(params, vec![text("a\\[1]\\_%")]);

        // Numbers are bound as numbers only against numeric columns.
        let (sql, params) = compile("id", ">5");
        assert_eq!((sql.as_str(), params), (" WHERE [id] > @P1", vec![SqlParam::Int(5)]));
        let (sql, params) = compile("name", "=007");
        assert_eq!(sql, " WHERE CAST([name] AS NVARCHAR(MAX)) = @P1");
        assert_eq!(params, vec![text("007")]);

        let (sql, _) = compile("name", "TRUE");
        assert_eq!(
            sql,
            " WHERE (CAST([name] AS NVARCHAR(MAX)) = @P1 OR CAST([name] AS NVARCHAR(MAX)) = @P2)"
        );

        let (sql, params) = compile("at", "2025-06");
        assert_eq!(sql, " WHERE ([at] >= @P1 AND [at] < @P2)");
        assert_eq!(
            params,
            vec![text("2025-06-01T00:00:00"), text("2025-07-01T00:00:00")]
        );
        let (sql, params) = compile("at", "TODAY");
        assert_eq!(sql, " WHERE ([at] >= @P1 AND [at] < @P2)");
        assert_eq!(params.len(), 2);
        assert!(matches!(&params[0], SqlParam::Text(s) if s.ends_with("T00:00:00")));
        assert!(matches!(&params[1], SqlParam::Text(s) if s.ends_with("T00:00:00")));

        let (sql, params) = compile("at", "<2025-01-01");
        assert_eq!(sql, " WHERE [at] < @P1");
        assert_eq!(params, vec![text("2025-01-01T00:00:00")]);

        let (sql, params) = compile("at", ">=TODAY");
        assert_eq!(sql, " WHERE [at] >= @P1");
        assert!(matches!(&params[0], SqlParam::Text(s) if s.ends_with("T00:00:00")));

        let (sql, _) = compile("at", "~x");
        assert_eq!(sql, " WHERE (NOT CONVERT(NVARCHAR(50), [at], 121) LIKE @P1 ESCAPE '\\')");
    }

    #[test]
    fn multibyte_input_does_not_panic() {
        for input in ["ačč", "Žofia", "čaj ťava, ~ľad", "NOĽ", "ĽAST WEEK"] {
            assert!(parse_filter(input).is_ok(), "{input}");
        }
    }

    #[test]
    fn partial_dates_cover_their_whole_period() {
        let month = typed(parse_filter("2025-06").unwrap(), TypeClass::Date);
        assert!(eval_cell(&month, &CellValue::Text("2025-06-01".into())));
        assert!(eval_cell(&month, &CellValue::Text("2025-06-30 23:59:59".into())));
        assert!(!eval_cell(&month, &CellValue::Text("2025-07-01".into())));
        let after = typed(parse_filter(">2025").unwrap(), TypeClass::DateTime);
        assert!(!eval_cell(&after, &CellValue::Text("2025-12-31 10:00:00".into())));
        assert!(eval_cell(&after, &CellValue::Text("2026-01-01 00:00:00".into())));
        assert_eq!(
            parse_filter(">=2025-06-01 10:30").unwrap(),
            FilterExpr::Ge("2025-06-01 10:30".into())
        );
    }

    #[test]
    fn spaced_operators_and_logical_symbols_and_validation() {
        assert_eq!(parse_filter("> 2026").unwrap(), FilterExpr::Gt("2026".into()));
        assert_eq!(
            parse_filter(">2026 && < 2027").unwrap(),
            FilterExpr::And(vec![
                FilterExpr::Gt("2026".into()),
                FilterExpr::Lt("2027".into()),
            ])
        );
        assert_eq!(
            parse_filter(">=2026&&<2027").unwrap(),
            FilterExpr::And(vec![
                FilterExpr::Ge("2026".into()),
                FilterExpr::Lt("2027".into()),
            ])
        );
        assert_eq!(
            parse_filter("2025 || 2026").unwrap(),
            FilterExpr::Or(vec![
                FilterExpr::Contains("2025".into()),
                FilterExpr::Contains("2026".into()),
            ])
        );
        assert!(validate_filter("> 2026", TypeClass::DateTime).is_ok());
        assert!(validate_filter(">=2026 && < 2027", TypeClass::DateTime).is_ok());
        assert!(validate_filter("TODAY", TypeClass::DateTime).is_ok());
        assert!(validate_filter("> 2026a", TypeClass::DateTime).is_err());
        assert!(validate_filter("2026a", TypeClass::DateTime).is_err());
        assert!(validate_filter(">2026 &&", TypeClass::DateTime).is_err());
        assert!(validate_filter("> 12a", TypeClass::Int).is_err());
        assert!(validate_filter("> 12", TypeClass::Int).is_ok());
    }

    #[test]
    fn numeric_columns_filter_by_exact_value_not_substring() {
        // Bare number on int/float/decimal means equality, so "6" matches 6 and NOT 16 or 60.
        for class in [TypeClass::Int, TypeClass::Float, TypeClass::Decimal] {
            let expr = typed(parse_filter("6").unwrap(), class);
            assert_eq!(expr, FilterExpr::Eq("6".into()));
            assert!(eval_cell(&expr, &CellValue::Int(6)));
            assert!(!eval_cell(&expr, &CellValue::Int(16)));
            assert!(!eval_cell(&expr, &CellValue::Int(60)));
        }

        // Text columns still use substring matching for bare values.
        let text_expr = typed(parse_filter("6").unwrap(), TypeClass::Text);
        assert_eq!(text_expr, FilterExpr::Contains("6".into()));
        assert!(eval_cell(&text_expr, &CellValue::Text("16".into())));

        // SQL compilation uses `=` and `IN` with typed numeric params instead of `LIKE '%6%'`.
        let cols = [
            ColumnInfo::named("Hour", "int"),
            ColumnInfo::named("Label", "text"),
        ];
        let mut params = Vec::new();
        let sql = compile_table_where(
            &[("Hour".into(), "6".into())],
            None,
            &cols,
            DbKind::Sqlite,
            &mut params,
        )
        .unwrap();
        assert_eq!(sql, r#" WHERE "Hour" = ?"#);
        assert_eq!(params, vec![SqlParam::Int(6)]);

        let mut list_params = Vec::new();
        let list_sql = compile_table_where(
            &[("Hour".into(), "6, 16".into())],
            None,
            &cols,
            DbKind::Mssql,
            &mut list_params,
        )
        .unwrap();
        assert_eq!(list_sql, " WHERE ([Hour] IN (@P1, @P2))");
        assert_eq!(list_params, vec![SqlParam::Int(6), SqlParam::Int(16)]);

        // Validation rejects non-numeric bare values on numeric columns.
        assert!(validate_filter("6", TypeClass::Int).is_ok());
        assert!(validate_filter("6, 16", TypeClass::Int).is_ok());
        assert!(validate_filter("abc", TypeClass::Int).is_err());

        // Global search text with non-numeric input does not fail on numeric columns.
        let mut search_params = Vec::new();
        let search_sql = compile_table_where(
            &[],
            Some("abc"),
            &cols,
            DbKind::Sqlite,
            &mut search_params,
        )
        .unwrap();
        assert!(search_sql.contains(r#"CAST("Hour" AS TEXT) LIKE ?"#));

        // Exact 64-bit integer comparison avoids f64 precision loss.
        let big = typed(parse_filter("9007199254740993").unwrap(), TypeClass::Int);
        assert!(eval_cell(&big, &CellValue::Int(9007199254740993)));
        assert!(!eval_cell(&big, &CellValue::Int(9007199254740992)));
    }

    #[test]
    fn bool_text_and_datetime_type_classes() {
        // Bool: 1/0 and true/false work both in-memory and in SQL.
        let b1 = typed(parse_filter("1").unwrap(), TypeClass::Bool);
        assert_eq!(b1, FilterExpr::BoolEq(true));
        assert!(eval_cell(&b1, &CellValue::Bool(true)));
        assert!(!eval_cell(&b1, &CellValue::Bool(false)));
        assert!(eval_cell(&b1, &CellValue::Int(1)));

        let b0 = typed(parse_filter("0").unwrap(), TypeClass::Bool);
        assert_eq!(b0, FilterExpr::BoolEq(false));
        assert!(eval_cell(&b0, &CellValue::Bool(false)));

        assert!(validate_filter("1", TypeClass::Bool).is_ok());
        assert!(validate_filter("true", TypeClass::Bool).is_ok());
        assert!(validate_filter("abc", TypeClass::Bool).is_err());

        let bool_cols = [ColumnInfo::named("active", "boolean")];
        let mut params = Vec::new();
        let sql = compile_table_where(
            &[("active".into(), "1".into())],
            None,
            &bool_cols,
            DbKind::Postgres,
            &mut params,
        )
        .unwrap();
        assert_eq!(sql, r#" WHERE "active" = $1"#);
        assert_eq!(params, vec![SqlParam::Bool(true)]);

        // Text: =007 / =123 keeps Text parameter even on Postgres and SQLite.
        let text_cols = [ColumnInfo::named("code", "varchar(20)")];
        let mut tparams = Vec::new();
        let tsql = compile_table_where(
            &[("code".into(), "=007".into())],
            None,
            &text_cols,
            DbKind::Postgres,
            &mut tparams,
        )
        .unwrap();
        assert_eq!(tsql, r#" WHERE CAST("code" AS TEXT) = $1"#);
        assert_eq!(tparams, vec![SqlParam::Text("007".into())]);

        // DateTime: ISO 'T' separator compares accurately against space-separated bounds.
        let lt_dt = typed(parse_filter("<2026-01-01 01:00").unwrap(), TypeClass::DateTime);
        assert!(eval_cell(&lt_dt, &CellValue::Text("2026-01-01T00:30:00".into())));
        assert!(!eval_cell(&lt_dt, &CellValue::Text("2026-01-01T02:00:00".into())));
    }

    #[test]
    fn comprehensive_comparisons_logical_keywords_and_grouping() {
        // All comparison variants with and without spaces
        for (raw, expected) in [
            ("< 50", FilterExpr::Lt("50".into())),
            ("<= 50", FilterExpr::Le("50".into())),
            ("=< 50", FilterExpr::Le("50".into())),
            ("> 50", FilterExpr::Gt("50".into())),
            (">= 50", FilterExpr::Ge("50".into())),
            ("=> 50", FilterExpr::Ge("50".into())),
            ("= 50", FilterExpr::Eq("50".into())),
            ("== 50", FilterExpr::Eq("50".into())),
            ("!= 50", FilterExpr::Ne("50".into())),
            ("!== 50", FilterExpr::Ne("50".into())),
            ("<> 50", FilterExpr::Ne("50".into())),
            ("< -50.5", FilterExpr::Lt("-50.5".into())),
        ] {
            assert_eq!(parse_filter(raw).unwrap(), expected, "{raw}");
            assert!(validate_filter(raw, TypeClass::Float).is_ok(), "{raw}");
        }

        // Logical keywords AND / OR / NOT / ! and precedence
        let expr = parse_filter("> 10 AND < 50 OR = 100").unwrap();
        assert_eq!(
            expr,
            FilterExpr::Or(vec![
                FilterExpr::And(vec![FilterExpr::Gt("10".into()), FilterExpr::Lt("50".into())]),
                FilterExpr::Eq("100".into()),
            ])
        );
        assert!(validate_filter("> 10 AND < 50 OR = 100", TypeClass::Float).is_ok());
        assert!(eval_cell(&expr, &CellValue::Float(25.5)));
        assert!(eval_cell(&expr, &CellValue::Float(100.0)));
        assert!(!eval_cell(&expr, &CellValue::Float(50.0)));

        // Parentheses grouping
        let grouped = parse_filter("(=1 OR =2) AND NOT NULL").unwrap();
        assert!(validate_filter("(=1 OR =2) AND NOT NULL", TypeClass::Int).is_ok());
        assert!(eval_cell(&grouped, &CellValue::Int(2)));
        assert!(!eval_cell(&grouped, &CellValue::Null));

        let negated_group = parse_filter("NOT (=1, =2)").unwrap();
        assert!(eval_cell(&negated_group, &CellValue::Int(3)));
        assert!(!eval_cell(&negated_group, &CellValue::Int(1)));

        let bang_group = parse_filter("!(>10 <20)").unwrap();
        assert!(eval_cell(&bang_group, &CellValue::Int(5)));
        assert!(!eval_cell(&bang_group, &CellValue::Int(15)));

        // BETWEEN and .. range shorthand
        let between = parse_filter("BETWEEN 10 AND 50").unwrap();
        assert!(validate_filter("BETWEEN 10 AND 50", TypeClass::Float).is_ok());
        assert!(eval_cell(&between, &CellValue::Float(10.0)));
        assert!(eval_cell(&between, &CellValue::Float(50.0)));
        assert!(!eval_cell(&between, &CellValue::Float(50.1)));

        let not_between = parse_filter("NOT BETWEEN 10 AND 50").unwrap();
        assert!(!eval_cell(&not_between, &CellValue::Float(25.0)));
        assert!(eval_cell(&not_between, &CellValue::Float(51.0)));

        let range_dots = parse_filter("10..50").unwrap();
        assert_eq!(range_dots, between);
        assert_eq!(parse_filter("10..=50").unwrap(), between);
        // Ellipsis stays a bare text filter
        assert_eq!(parse_filter("...").unwrap(), FilterExpr::Contains("...".into()));

        // IN / NOT IN
        let in_expr = parse_filter("IN (1, 2, 3)").unwrap();
        assert!(validate_filter("IN (1, 2, 3)", TypeClass::Int).is_ok());
        assert!(eval_cell(&in_expr, &CellValue::Int(2)));
        assert!(!eval_cell(&in_expr, &CellValue::Int(4)));

        let cols = [ColumnInfo::named("id", "int")];
        let mut params = Vec::new();
        let sql = compile_table_where(&[("id".into(), "IN (1, 2, 3)".into())], None, &cols, DbKind::Mssql, &mut params).unwrap();
        assert_eq!(sql, " WHERE ([id] IN (@P1, @P2, @P3))");
        assert_eq!(params, vec![SqlParam::Int(1), SqlParam::Int(2), SqlParam::Int(3)]);

        let not_in = parse_filter("NOT IN ('a', 'b')").unwrap();
        assert!(eval_cell(&not_in, &CellValue::Text("c".into())));
        assert!(!eval_cell(&not_in, &CellValue::Text("a".into())));

        // IS NULL / IS NOT NULL / IS EMPTY / IS NOT EMPTY / IS TRUE / !NULL
        assert_eq!(parse_filter("IS NULL").unwrap(), FilterExpr::IsNull);
        assert_eq!(parse_filter("IS NOT NULL").unwrap(), FilterExpr::IsNotNull);
        assert_eq!(parse_filter("!NULL").unwrap(), FilterExpr::IsNotNull);
        assert_eq!(parse_filter("IS EMPTY").unwrap(), FilterExpr::IsEmpty);
        assert_eq!(parse_filter("IS NOT EMPTY").unwrap(), FilterExpr::IsNotEmpty);
        assert_eq!(parse_filter("!EMPTY").unwrap(), FilterExpr::IsNotEmpty);
        assert_eq!(parse_filter("IS TRUE").unwrap(), FilterExpr::BoolEq(true));
        assert_eq!(parse_filter("IS NOT FALSE").unwrap(), FilterExpr::Not(Box::new(FilterExpr::BoolEq(false))));

        // LIKE / NOT LIKE
        let like_expr = parse_filter("LIKE 'a%b_c'").unwrap();
        assert!(eval_cell(&like_expr, &CellValue::Text("AxxxB1C".into())));
        assert!(!eval_cell(&like_expr, &CellValue::Text("AxxxBC".into())));
        let not_like = parse_filter("NOT ILIKE '%spam%'").unwrap();
        assert!(eval_cell(&not_like, &CellValue::Text("hello".into())));
        assert!(!eval_cell(&not_like, &CellValue::Text("SPAMMER".into())));

        // Keyword boundaries don't break normal words
        for word in ["notice", "android", "organic", "island", "true.txt", "\"AND\""] {
            assert!(matches!(parse_filter(word).unwrap(), FilterExpr::Contains(_)), "{word}");
        }

        // Trimmed numeric params in SQL
        let fcols = [ColumnInfo::named("MetersMoved", "float")];
        let mut fparams = Vec::new();
        let fsql = compile_table_where(&[("MetersMoved".into(), "< 50".into())], None, &fcols, DbKind::Mssql, &mut fparams).unwrap();
        assert_eq!(fsql, " WHERE [MetersMoved] < @P1");
        assert_eq!(fparams, vec![SqlParam::Int(50)]);

        // Error cases
        for bad in ["(>10", "(10))", ")", "IN ()", "BETWEEN 10", ">10 OR", "AND >10"] {
            assert!(parse_filter(bad).is_err(), "expected error for: {bad}");
        }
        assert!(validate_filter("10)", TypeClass::Int).is_err());
    }
}
