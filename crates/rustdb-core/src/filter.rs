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
    DateRange { start: String, end: String },
}

#[derive(Debug, Clone, PartialEq)]
pub enum SqlParam {
    Text(String),
    Int(i64),
    Float(f64),
    Bool(bool),
}

/// Parses a DbGate-style column filter string into a `FilterExpr` AST.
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

    let or_groups = split_top_level_commas(trimmed)?;
    let mut or_exprs = Vec::with_capacity(or_groups.len());

    for group in or_groups {
        let g = group.trim();
        if g.is_empty() {
            continue;
        }
        let and_expr = parse_and_group(g)?;
        or_exprs.push(and_expr);
    }

    match or_exprs.len() {
        0 => Ok(FilterExpr::MatchAll),
        1 => Ok(or_exprs.into_iter().next().unwrap()),
        _ => Ok(FilterExpr::Or(or_exprs)),
    }
}

fn split_top_level_commas(input: &str) -> Result<Vec<String>, FilterParseError> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut chars = input.chars().peekable();
    let mut quote: Option<char> = None;

    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            current.push(c);
            if c == '\\' {
                if let Some(next_c) = chars.next() {
                    current.push(next_c);
                }
            } else if c == q {
                quote = None;
            }
        } else if c == '\'' || c == '"' {
            quote = Some(c);
            current.push(c);
        } else if c == ',' {
            parts.push(std::mem::take(&mut current));
        } else {
            current.push(c);
        }
    }

    if quote.is_some() {
        return Err(FilterParseError::UnterminatedQuote);
    }
    parts.push(current);
    Ok(parts)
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

    fn starts_with_ci(&self, kw: &str) -> bool {
        let rest = &self.src[self.pos..];
        let Some(candidate) = rest.get(..kw.len()) else {
            return false;
        };
        if !candidate.eq_ignore_ascii_case(kw) {
            return false;
        }
        let after = &rest[kw.len()..];
        after.is_empty() || after.chars().next().is_some_and(|c| c.is_whitespace())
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

    fn read_value(&mut self) -> Result<String, FilterParseError> {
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
                    return Ok(out);
                } else {
                    out.push(c);
                }
            }
            return Err(FilterParseError::UnterminatedQuote);
        }

        let mut out = String::new();
        while let Some(&(idx, c)) = self.chars.peek() {
            if c.is_whitespace() {
                break;
            }
            out.push(c);
            self.pos = idx + c.len_utf8();
            self.chars.next();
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
                let time_len = time.find(char::is_whitespace).unwrap_or(time.len());
                out.push(' ');
                out.push_str(&time[..time_len]);
                let skip = rest.len() - time.len() + time_len;
                self.consume_bytes(skip);
            }
        }
        Ok(out)
    }
}

fn parse_and_group(group: &str) -> Result<FilterExpr, FilterParseError> {
    let mut scanner = Scanner::new(group);
    let mut exprs = Vec::new();

    while !scanner.is_eof() {
        exprs.push(parse_element(&mut scanner)?);
    }

    match exprs.len() {
        0 => Ok(FilterExpr::MatchAll),
        1 => Ok(exprs.into_iter().next().unwrap()),
        _ => Ok(FilterExpr::And(exprs)),
    }
}

fn parse_element(scanner: &mut Scanner<'_>) -> Result<FilterExpr, FilterParseError> {
    scanner.skip_ws();

    // Multi-word keywords first
    if scanner.starts_with_ci("NOT") {
        let saved_pos = scanner.pos;
        scanner.consume_bytes(3);
        scanner.skip_ws();
        if scanner.starts_with_ci("NULL") {
            scanner.consume_bytes(4);
            return Ok(FilterExpr::IsNotNull);
        }
        if scanner.starts_with_ci("EMPTY") {
            scanner.consume_bytes(5);
            return Ok(FilterExpr::IsNotEmpty);
        }
        // Rollback if NOT wasn't followed by NULL/EMPTY
        *scanner = Scanner::new(scanner.src);
        scanner.consume_bytes(saved_pos);
    }

    if scanner.starts_with_ci("NULL") {
        scanner.consume_bytes(4);
        return Ok(FilterExpr::IsNull);
    }
    if scanner.starts_with_ci("EMPTY") {
        scanner.consume_bytes(5);
        return Ok(FilterExpr::IsEmpty);
    }
    if scanner.starts_with_ci("TRUE") {
        scanner.consume_bytes(4);
        return Ok(FilterExpr::BoolEq(true));
    }
    if scanner.starts_with_ci("FALSE") {
        scanner.consume_bytes(5);
        return Ok(FilterExpr::BoolEq(false));
    }

    // Relative date keywords
    if let Some(range) = try_parse_relative_date(scanner) {
        return Ok(range);
    }

    // Two-char prefix operators
    for (op, kind) in [("!^", "not_starts"), ("!$", "not_ends"), ("!=", "ne"), ("<>", "ne"), ("<=", "le"), (">=", "ge")] {
        if scanner.peek_prefix(op) {
            scanner.consume_bytes(op.len());
            let val = scanner.read_value().map_err(|_| FilterParseError::ExpectedValue(op.to_string()))?;
            return Ok(match kind {
                "not_starts" => FilterExpr::Not(Box::new(FilterExpr::StartsWith(val))),
                "not_ends" => FilterExpr::Not(Box::new(FilterExpr::EndsWith(val))),
                "ne" => FilterExpr::Ne(val),
                "le" => FilterExpr::Le(val),
                "ge" => FilterExpr::Ge(val),
                _ => unreachable!(),
            });
        }
    }

    // Single-char prefix operators
    for (op, kind) in [("=", "eq"), ("<", "lt"), (">", "gt"), ("^", "starts"), ("$", "ends"), ("+", "contains"), ("~", "not_contains")] {
        if scanner.peek_prefix(op) {
            scanner.consume_bytes(op.len());
            let val = scanner.read_value().map_err(|_| FilterParseError::ExpectedValue(op.to_string()))?;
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

    // Bare value (quoted or unquoted)
    let val = scanner.read_value()?;
    Ok(FilterExpr::Contains(val))
}

fn date_range(start: NaiveDate, end_exclusive: NaiveDate) -> FilterExpr {
    FilterExpr::DateRange {
        start: start.format("%Y-%m-%d").to_string(),
        end: end_exclusive.format("%Y-%m-%d").to_string(),
    }
}

fn month_start(year: i32, month: i32) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(year, month as u32, 1)
}

fn try_parse_relative_date(scanner: &mut Scanner<'_>) -> Option<FilterExpr> {
    let today = Local::now().date_naive();
    let day = Duration::days(1);

    for (kw, shift) in [("TODAY", 0i64), ("YESTERDAY", -1), ("TOMORROW", 1)] {
        if scanner.starts_with_ci(kw) {
            scanner.consume_bytes(kw.len());
            let d = today + Duration::days(shift);
            return Some(date_range(d, d + day));
        }
    }

    for (kw, offset) in [("LAST", -1i32), ("THIS", 0i32), ("NEXT", 1i32)] {
        if scanner.starts_with_ci(kw) {
            let saved = scanner.pos;
            scanner.consume_bytes(kw.len());
            scanner.skip_ws();
            if scanner.starts_with_ci("WEEK") {
                scanner.consume_bytes(4);
                let days_from_mon = today.weekday().num_days_from_monday() as i64;
                let mon = today - Duration::days(days_from_mon) + Duration::weeks(offset as i64);
                return Some(date_range(mon, mon + Duration::weeks(1)));
            }
            if scanner.starts_with_ci("MONTH") {
                scanner.consume_bytes(5);
                let (y, m) = shift_month(today.year(), today.month() as i32, offset);
                let (ny, nm) = shift_month(y, m, 1);
                return Some(date_range(month_start(y, m)?, month_start(ny, nm)?));
            }
            if scanner.starts_with_ci("YEAR") {
                scanner.consume_bytes(4);
                let y = today.year() + offset;
                return Some(date_range(month_start(y, 1)?, month_start(y + 1, 1)?));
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

/// Reinterpret an expression for a column type: on date columns `2025-06` means the whole month.
pub fn typed(expr: FilterExpr, class: TypeClass) -> FilterExpr {
    if !class.is_temporal() {
        return expr;
    }
    match expr {
        FilterExpr::Or(items) => FilterExpr::Or(items.into_iter().map(|e| typed(e, class)).collect()),
        FilterExpr::And(items) => {
            FilterExpr::And(items.into_iter().map(|e| typed(e, class)).collect())
        }
        FilterExpr::Not(inner) => FilterExpr::Not(Box::new(typed(*inner, class))),
        FilterExpr::Eq(v) | FilterExpr::Contains(v) if partial_date(&v).is_some() => {
            let (start, end) = partial_date(&v).unwrap_or_default();
            FilterExpr::DateRange { start, end }
        }
        FilterExpr::Ne(v) if partial_date(&v).is_some() => {
            let (start, end) = partial_date(&v).unwrap_or_default();
            FilterExpr::Not(Box::new(FilterExpr::DateRange { start, end }))
        }
        FilterExpr::Lt(v) => FilterExpr::Lt(partial_date(&v).map_or(v, |r| r.0)),
        FilterExpr::Ge(v) => FilterExpr::Ge(partial_date(&v).map_or(v, |r| r.0)),
        FilterExpr::Gt(v) => match partial_date(&v) {
            Some(r) => FilterExpr::Ge(r.1),
            None => FilterExpr::Gt(v),
        },
        FilterExpr::Le(v) => match partial_date(&v) {
            Some(r) => FilterExpr::Lt(r.1),
            None => FilterExpr::Le(v),
        },
        other => other,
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
        where_parts.push(condition(&expr, col, class_of(col), kind, params));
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
                    condition(&expr, &c.name, c.class(), kind, params)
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
    condition(expr, column, TypeClass::Other, kind, params)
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
    column: &str,
    class: TypeClass,
    kind: DbKind,
    params: &mut Vec<SqlParam>,
) -> String {
    let col = quote_ident(kind, column);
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
        DbKind::Mongo => col.clone(),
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
                .map(|e| condition(e, column, class, kind, params))
                .collect();
            format!("({})", parts.join(" OR "))
        }
        FilterExpr::And(items) => {
            let parts: Vec<String> = items
                .iter()
                .map(|e| condition(e, column, class, kind, params))
                .collect();
            format!("({})", parts.join(" AND "))
        }
        FilterExpr::Not(inner) => {
            let inner_sql = condition(inner, column, class, kind, params);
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
        FilterExpr::DateRange { start, end } => {
            let p1 = push_param(SqlParam::Text(start.clone()), params);
            let p2 = push_param(SqlParam::Text(end.clone()), params);
            // SQLite stores dates as text; servers compare natively.
            let as_text = kind == DbKind::Sqlite || (kind == DbKind::Mssql && !class.is_temporal());
            let lhs = if as_text { &col_text } else { &col };
            format!("({lhs} >= {p1} AND {lhs} < {p2})")
        }
    }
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
    // SQL Server would convert the whole text column to a number and fail on the first word.
    let numbers = kind != DbKind::Mssql || class.is_numeric() || class == TypeClass::Bool;
    if !numbers {
        SqlParam::Text(raw.to_string())
    } else if let Ok(i) = raw.parse::<i64>() {
        SqlParam::Int(i)
    } else if let Ok(f) = raw.parse::<f64>() {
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
        FilterExpr::DateRange { start, end } => {
            if cell.is_null() {
                return false;
            }
            let s = cell.as_display_string().replace('T', " ");
            s.as_str() >= start.as_str() && s.as_str() < end.as_str()
        }
    }
}

fn compare_cell(cell: &CellValue, raw: &str, pred: fn(std::cmp::Ordering) -> bool) -> bool {
    if cell.is_null() {
        return false;
    }
    if let (Some(a), Ok(b)) = (cell.as_f64(), raw.trim().parse::<f64>()) {
        if let Some(ord) = a.partial_cmp(&b) {
            return pred(ord);
        }
    }
    let a_str = cell.as_display_string().to_lowercase();
    let b_str = raw.to_lowercase();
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
        assert_eq!(params, vec![text("2025-06-01"), text("2025-07-01")]);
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
}
