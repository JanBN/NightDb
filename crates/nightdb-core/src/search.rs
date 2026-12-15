//! Object search over a loaded schema: tables, views, routines, triggers and their columns.
//!
//! Syntax (mirrors the column filter boxes):
//! - space = AND, comma = OR
//! - `foo` contains (also matches word initials: `custrev` finds `customer_revenue`)
//! - `^foo` starts with, `foo$` ends with, `=foo` exact, `"foo bar"` literal text
//! - `-foo` / `!foo` excludes names containing `foo`
//! - `t:` tables, `v:` views, `p:` procedures, `f:` functions, `tr:` triggers,
//!   `c:` column names only, `type:` column data type
//! - `table.column` looks for a column inside a table
//!
//! Matching ignores case and diacritics. All positions are character indices.

use crate::model::{DatabaseSchema, RoutineKind, TableInfo};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchScope {
    /// Names of tables, views, routines and triggers.
    pub names: bool,
    pub columns: bool,
    /// Source code of routines and triggers.
    pub code: bool,
}

impl Default for SearchScope {
    fn default() -> Self {
        Self {
            names: true,
            columns: true,
            code: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectKind {
    Table,
    View,
    Procedure,
    Function,
    Trigger,
}

impl From<RoutineKind> for ObjectKind {
    fn from(kind: RoutineKind) -> Self {
        match kind {
            RoutineKind::Procedure => ObjectKind::Procedure,
            RoutineKind::Function => ObjectKind::Function,
            RoutineKind::Trigger => ObjectKind::Trigger,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Anchor {
    Fuzzy,
    Literal,
    Prefix,
    Suffix,
    Exact,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    Any,
    Column,
    Type,
}

#[derive(Debug, Clone)]
struct Term {
    text: Vec<char>,
    anchor: Anchor,
    field: Field,
    negated: bool,
}

#[derive(Debug, Clone, Default)]
struct Group {
    terms: Vec<Term>,
    /// Empty = every kind.
    kinds: Vec<ObjectKind>,
}

/// A parsed search box. Groups are alternatives (OR); terms inside one must all match.
#[derive(Debug, Clone, Default)]
pub struct SearchQuery {
    groups: Vec<Group>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnHit {
    pub column: usize,
    /// Matched characters of the column name.
    pub marks: Vec<usize>,
    /// The data type is what matched.
    pub type_matched: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectRef {
    /// Index into `DatabaseSchema::tables`.
    Table(usize),
    /// Index into `DatabaseSchema::routines`.
    Routine(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub object: ObjectRef,
    pub kind: ObjectKind,
    /// Higher is better.
    pub score: i32,
    /// Matched characters of the object's display name.
    pub marks: Vec<usize>,
    pub columns: Vec<ColumnHit>,
    /// A column was asked for as `table.column`, so it is what to open.
    pub column_first: bool,
    /// First matching line of the routine source.
    pub code: Option<String>,
}

/// Lower case without diacritics, one output character per input character.
fn fold_char(c: char) -> char {
    let c = c.to_lowercase().next().unwrap_or(c);
    match c {
        'á' | 'ä' | 'à' | 'â' | 'ã' | 'å' | 'ą' => 'a',
        'č' | 'ć' | 'ç' => 'c',
        'ď' | 'đ' => 'd',
        'é' | 'ě' | 'è' | 'ê' | 'ë' | 'ę' => 'e',
        'í' | 'ì' | 'î' | 'ï' => 'i',
        'ĺ' | 'ľ' | 'ł' => 'l',
        'ň' | 'ń' | 'ñ' => 'n',
        'ó' | 'ö' | 'ô' | 'ò' | 'õ' | 'ő' | 'ø' => 'o',
        'ř' | 'ŕ' => 'r',
        'š' | 'ś' | 'ş' => 's',
        'ť' | 'ţ' => 't',
        'ú' | 'ů' | 'ü' | 'ù' | 'û' | 'ű' => 'u',
        'ý' | 'ÿ' => 'y',
        'ž' | 'ź' | 'ż' => 'z',
        other => other,
    }
}

fn fold(text: &str) -> Vec<char> {
    text.chars().map(fold_char).collect()
}

/// Splits on spaces and commas; quotes keep both inside a token.
/// Returns OR groups of (token, was quoted).
fn tokenize(input: &str) -> Vec<Vec<(String, bool)>> {
    let mut groups = vec![Vec::new()];
    let mut token = String::new();
    let mut quoted = false;
    let mut chars = input.chars();
    let flush = |token: &mut String, quoted: &mut bool, groups: &mut Vec<Vec<(String, bool)>>| {
        if !token.is_empty()
            && let Some(group) = groups.last_mut()
        {
            group.push((std::mem::take(token), *quoted));
        }
        *quoted = false;
    };
    while let Some(c) = chars.next() {
        match c {
            '"' | '\'' => {
                quoted = true;
                while let Some(inner) = chars.next() {
                    match inner {
                        '\\' => token.extend(chars.next()),
                        x if x == c => break,
                        x => token.push(x),
                    }
                }
            }
            ',' => {
                flush(&mut token, &mut quoted, &mut groups);
                groups.push(Vec::new());
            }
            c if c.is_whitespace() => flush(&mut token, &mut quoted, &mut groups),
            c => token.push(c),
        }
    }
    flush(&mut token, &mut quoted, &mut groups);
    groups
}

impl SearchQuery {
    pub fn parse(input: &str) -> Self {
        let groups = tokenize(input)
            .into_iter()
            .filter_map(|tokens| {
                let mut group = Group::default();
                for (token, quoted) in tokens {
                    parse_term(&token, quoted, &mut group);
                }
                (!group.terms.is_empty() || !group.kinds.is_empty()).then_some(group)
            })
            .collect();
        Self { groups }
    }

    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }
}

fn parse_term(token: &str, quoted: bool, group: &mut Group) {
    let mut rest = token;
    let mut negated = false;
    if let Some(r) = rest.strip_prefix(['-', '!']) {
        negated = true;
        rest = r;
    }
    let mut field = Field::Any;
    if let Some((prefix, value)) = rest.split_once(':') {
        let kind = match prefix.to_ascii_lowercase().as_str() {
            "t" | "table" => Some(ObjectKind::Table),
            "v" | "view" => Some(ObjectKind::View),
            "p" | "proc" => Some(ObjectKind::Procedure),
            "f" | "fn" => Some(ObjectKind::Function),
            "tr" | "trigger" => Some(ObjectKind::Trigger),
            _ => None,
        };
        match prefix.to_ascii_lowercase().as_str() {
            "c" | "col" | "column" => {
                field = Field::Column;
                rest = value;
            }
            "type" => {
                field = Field::Type;
                rest = value;
            }
            _ => {
                if let Some(kind) = kind {
                    group.kinds.push(kind);
                    rest = value;
                }
            }
        }
    }
    let mut anchor = if quoted {
        Anchor::Literal
    } else {
        Anchor::Fuzzy
    };
    if let Some(r) = rest.strip_prefix('=') {
        anchor = Anchor::Exact;
        rest = r;
    } else if let Some(r) = rest.strip_prefix('^') {
        anchor = Anchor::Prefix;
        rest = r;
    } else if let Some(r) = rest.strip_suffix('$') {
        anchor = Anchor::Suffix;
        rest = r;
    }
    if !rest.is_empty() {
        group.terms.push(Term {
            text: fold(rest),
            anchor,
            field,
            negated,
        });
    }
}

struct Match {
    score: i32,
    marks: Vec<usize>,
}

/// Is `i` the first character of a word (`order_items`, `orderItems`, `dbo.orders`)?
fn word_start(original: &[char], i: usize) -> bool {
    if i == 0 {
        return true;
    }
    let (prev, c) = (original[i - 1], original[i]);
    !prev.is_alphanumeric()
        || (prev.is_lowercase() && c.is_uppercase())
        || (prev.is_alphabetic() && c.is_numeric())
}

fn find(haystack: &[char], needle: &[char], from: usize) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    (from..=haystack.len() - needle.len()).find(|&i| haystack[i..i + needle.len()] == *needle)
}

/// Subsequence match where every run of characters starts at a word start.
fn initials(
    original: &[char],
    folded: &[char],
    needle: &[char],
    from: usize,
    marks: &mut Vec<usize>,
    dead: &mut std::collections::HashSet<(usize, usize)>,
) -> bool {
    let done = marks.len();
    if done == needle.len() {
        return true;
    }
    if dead.contains(&(done, from)) {
        return false;
    }
    let previous = marks.last().copied();
    for i in from..folded.len() {
        let continues = previous.is_some_and(|p| p + 1 == i);
        if folded[i] != needle[done] || !(continues || word_start(original, i)) {
            continue;
        }
        marks.push(i);
        if initials(original, folded, needle, i + 1, marks, dead) {
            return true;
        }
        marks.pop();
    }
    dead.insert((done, from));
    false
}

/// VS Code Ctrl+P style fuzzy subsequence match with word-boundary and contiguous-run scoring.
fn fuzzy_subsequence(original: &[char], folded: &[char], needle: &[char]) -> Option<Match> {
    let m = needle.len();
    let n = folded.len();
    if m == 0 || m > n || n > 512 {
        return None;
    }
    const NEG_INF: i32 = i32::MIN / 4;
    let mut prev = vec![NEG_INF; n];
    let mut back = vec![vec![usize::MAX; n]; m];

    for i in 0..n {
        if folded[i] == needle[0] {
            let bonus = if i == 0 {
                16
            } else if word_start(original, i) {
                12
            } else {
                -(i as i32).min(12)
            };
            prev[i] = bonus;
        }
    }

    for k in 1..m {
        let mut curr = vec![NEG_INF; n];
        let mut best_gap: Option<(i32, usize)> = None;
        for i in k..n {
            if i >= 2 && prev[i - 2] > NEG_INF {
                let cand = prev[i - 2] + (i - 2) as i32 + 1;
                if best_gap.is_none_or(|(s, _)| cand > s) {
                    best_gap = Some((cand, i - 2));
                }
            }
            if folded[i] != needle[k] {
                continue;
            }
            let boundary = if word_start(original, i) { 10 } else { 0 };
            let mut best_score = NEG_INF;
            let mut best_prev = usize::MAX;
            if prev[i - 1] > NEG_INF {
                best_score = prev[i - 1] + 14 + boundary;
                best_prev = i - 1;
            }
            if let Some((gap_base, j)) = best_gap {
                let score = gap_base - (i as i32) + boundary;
                if score > best_score {
                    best_score = score;
                    best_prev = j;
                }
            }
            curr[i] = best_score;
            back[k][i] = best_prev;
        }
        prev = curr;
    }

    let (end_idx, raw_score) = prev
        .iter()
        .enumerate()
        .filter(|&(_, &s)| s > NEG_INF)
        .max_by_key(|&(_, &s)| s)?;

    let mut marks = vec![0usize; m];
    let mut cur = end_idx;
    for k in (0..m).rev() {
        marks[k] = cur;
        cur = back[k][cur];
    }

    let length = n.min(99) as i32;
    // Keep general fuzzy matches below word-initials (250 - length) and substring (400 - length).
    let normalized = (150 + (*raw_score).clamp(-100, 90) - length).max(1);
    Some(Match {
        score: normalized,
        marks,
    })
}

fn match_text(text: &str, term: &Term) -> Option<Match> {
    let original: Vec<char> = text.chars().collect();
    let folded = fold(text);
    let needle = &term.text;
    let n = needle.len();
    // Shorter names are closer to what was typed.
    let length = folded.len().min(99) as i32;
    let run = |start: usize, score: i32| {
        Some(Match {
            score: score - length,
            marks: (start..start + n).collect(),
        })
    };
    if folded == *needle {
        return run(0, 1000);
    }
    match term.anchor {
        Anchor::Exact => None,
        Anchor::Prefix => folded.starts_with(needle).then(|| run(0, 800)).flatten(),
        Anchor::Suffix => folded
            .ends_with(needle)
            .then(|| run(folded.len() - n, 600))
            .flatten(),
        Anchor::Fuzzy | Anchor::Literal => {
            if folded.starts_with(needle) {
                return run(0, 800);
            }
            let mut first = None;
            let mut from = 0;
            while let Some(i) = find(&folded, needle, from) {
                if word_start(&original, i) {
                    return run(i, 600);
                }
                first.get_or_insert(i);
                from = i + 1;
            }
            if let Some(i) = first {
                return run(i, 400);
            }
            if term.anchor == Anchor::Literal || n < 2 {
                return None;
            }
            let mut marks = Vec::with_capacity(n);
            if initials(&original, &folded, needle, 0, &mut marks, &mut Default::default()) {
                return Some(Match {
                    score: 250 - length,
                    marks,
                });
            }
            fuzzy_subsequence(&original, &folded, needle)
        }
    }
}

/// Match a single string against a query using VS Code Ctrl+P style fuzzy matching
/// (supports space = AND, comma = OR, `-term` = exclude, `^`/`$`/`=` anchors, quotes).
/// Returns `(score, matched_char_indices)` on match.
pub fn fuzzy_match_query(text: &str, query: &str) -> Option<(i32, Vec<usize>)> {
    let parsed = SearchQuery::parse(query);
    if parsed.is_empty() {
        return None;
    }
    let mut best: Option<(i32, Vec<usize>)> = None;
    for group in &parsed.groups {
        let mut total = 0i32;
        let mut marks = Vec::new();
        let mut ok = true;
        for term in &group.terms {
            let m = match_text(text, term);
            if term.negated {
                if m.is_some() {
                    ok = false;
                    break;
                }
            } else if let Some(m) = m {
                total += m.score;
                marks.extend(m.marks);
            } else {
                ok = false;
                break;
            }
        }
        if ok {
            marks.sort_unstable();
            marks.dedup();
            if best.as_ref().is_none_or(|(s, _)| total > *s) {
                best = Some((total, marks));
            }
        }
    }
    best
}

/// What one term found in one table.
#[derive(Default)]
struct TermHit {
    score: i32,
    marks: Vec<usize>,
    columns: Vec<ColumnHit>,
    column_first: bool,
}

fn match_columns(table: &TableInfo, term: &Term) -> Vec<(i32, ColumnHit)> {
    table
        .columns
        .iter()
        .enumerate()
        .filter_map(|(column, info)| {
            if term.field == Field::Type {
                return match_text(&info.data_type, term).map(|m| {
                    let hit = ColumnHit {
                        column,
                        marks: Vec::new(),
                        type_matched: true,
                    };
                    (m.score, hit)
                });
            }
            match_text(&info.name, term).map(|m| {
                let hit = ColumnHit {
                    column,
                    marks: m.marks,
                    type_matched: false,
                };
                (m.score, hit)
            })
        })
        .collect()
}

/// Columns rank below an equally good match of the table name itself.
const COLUMN_PENALTY: i32 = 250;

fn table_term(table: &TableInfo, name: &str, term: &Term, scope: SearchScope) -> Option<TermHit> {
    let mut hit = TermHit::default();
    let mut found = false;
    if term.field == Field::Any && scope.names {
        if let Some(m) = match_text(name, term) {
            hit.score = m.score;
            hit.marks = m.marks;
            found = true;
        }
    }
    // Asking for `c:` or `type:` searches columns whatever the toggle says.
    if term.field != Field::Any || scope.columns {
        for (score, column) in match_columns(table, term) {
            let score = score - COLUMN_PENALTY;
            hit.score = if found { hit.score.max(score) } else { score };
            found = true;
            hit.columns.push(column);
        }
    }
    // `orders.amount`: the part before the last dot names the table.
    if !found && term.field == Field::Any && scope.columns {
        let dot = term.text.iter().rposition(|&c| c == '.')?;
        let part = |text: &[char]| Term {
            text: text.to_vec(),
            anchor: term.anchor,
            field: Field::Any,
            negated: false,
        };
        let (left, right) = (&term.text[..dot], &term.text[dot + 1..]);
        let owner = match_text(name, &part(left))?;
        hit.marks = owner.marks;
        hit.score = owner.score - COLUMN_PENALTY;
        if right.is_empty() {
            hit.columns = (0..table.columns.len())
                .map(|column| ColumnHit {
                    column,
                    marks: Vec::new(),
                    type_matched: false,
                })
                .collect();
        } else {
            hit.columns = match_columns(table, &part(right))
                .into_iter()
                .map(|(_, c)| c)
                .collect();
        }
        found = !hit.columns.is_empty();
        hit.column_first = found && !right.is_empty();
    }
    found.then_some(hit)
}

fn merge_column(columns: &mut Vec<ColumnHit>, new: ColumnHit) {
    match columns.iter_mut().find(|c| c.column == new.column) {
        Some(old) => {
            old.marks.extend(new.marks);
            old.marks.sort_unstable();
            old.marks.dedup();
            old.type_matched |= new.type_matched;
        }
        None => columns.push(new),
    }
}

/// Positive terms must all match somewhere; a negated one rejects by name.
fn combine(
    group: &Group,
    name: &str,
    kind: ObjectKind,
    mut find: impl FnMut(&Term) -> Option<TermHit>,
) -> Option<TermHit> {
    if !group.kinds.is_empty() && !group.kinds.contains(&kind) {
        return None;
    }
    let mut total = TermHit::default();
    let mut count = 0;
    for term in &group.terms {
        if term.negated {
            let term = Term {
                anchor: literal(term.anchor),
                ..term.clone()
            };
            // `-c:x` / `-type:x` reject by column, everything else by name.
            let rejected = match term.field {
                Field::Any => match_text(name, &term).is_some(),
                Field::Column | Field::Type => find(&term).is_some(),
            };
            if rejected {
                return None;
            }
            continue;
        }
        let hit = find(term)?;
        count += 1;
        total.score += hit.score;
        total.marks.extend(hit.marks);
        total.column_first |= hit.column_first;
        for column in hit.columns {
            merge_column(&mut total.columns, column);
        }
    }
    total.score /= count.max(1);
    total.marks.sort_unstable();
    total.marks.dedup();
    total.columns.sort_by_key(|c| c.column);
    Some(total)
}

/// Excluding by word initials would reject far more than was asked for.
fn literal(anchor: Anchor) -> Anchor {
    if anchor == Anchor::Fuzzy {
        Anchor::Literal
    } else {
        anchor
    }
}

/// Every object of `schema` matching the query, best first.
pub fn search_schema(schema: &DatabaseSchema, query: &SearchQuery, scope: SearchScope) -> Vec<Hit> {
    let mut hits: Vec<(Hit, String)> = Vec::new();
    for (i, table) in schema.tables.iter().enumerate() {
        let kind = if table.is_view {
            ObjectKind::View
        } else {
            ObjectKind::Table
        };
        let name = table.display_name();
        let best = query
            .groups
            .iter()
            .filter_map(|g| combine(g, &name, kind, |t| table_term(table, &name, t, scope)))
            .max_by_key(|h| h.score);
        if let Some(found) = best {
            let hit = Hit {
                object: ObjectRef::Table(i),
                kind,
                score: found.score,
                marks: found.marks,
                columns: found.columns,
                column_first: found.column_first,
                code: None,
            };
            hits.push((hit, name));
        }
    }
    for (i, routine) in schema.routines.iter().enumerate() {
        let kind = ObjectKind::from(routine.kind);
        let mut code = None;
        let best = query
            .groups
            .iter()
            .filter_map(|g| {
                combine(g, &routine.name, kind, |term| {
                    if term.field != Field::Any {
                        return None;
                    }
                    if scope.names
                        && let Some(m) = match_text(&routine.name, term)
                    {
                        return Some(TermHit {
                            score: m.score,
                            marks: m.marks,
                            ..Default::default()
                        });
                    }
                    if scope.code {
                        let line = routine
                            .definition
                            .lines()
                            .find(|l| find(&fold(l), &term.text, 0).is_some())?;
                        code.get_or_insert_with(|| line.trim().to_string());
                        return Some(TermHit {
                            score: 100,
                            ..Default::default()
                        });
                    }
                    None
                })
            })
            .max_by_key(|h| h.score);
        if let Some(found) = best {
            let hit = Hit {
                object: ObjectRef::Routine(i),
                kind,
                score: found.score,
                marks: found.marks,
                columns: Vec::new(),
                column_first: false,
                code,
            };
            hits.push((hit, routine.name.clone()));
        }
    }
    hits.sort_by(|a, b| b.0.score.cmp(&a.0.score).then_with(|| a.1.cmp(&b.1)));
    hits.into_iter().map(|(hit, _)| hit).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ColumnInfo, RoutineInfo};

    fn table(name: &str, columns: &[(&str, &str)]) -> TableInfo {
        TableInfo {
            name: name.into(),
            columns: columns
                .iter()
                .map(|(n, t)| ColumnInfo::named(*n, *t))
                .collect(),
            ..Default::default()
        }
    }

    fn schema() -> DatabaseSchema {
        let mut revenue = table("customer_revenue", &[("name", "text"), ("total", "real")]);
        revenue.is_view = true;
        DatabaseSchema {
            tables: vec![
                table("customers", &[("id", "integer"), ("e_mail", "text")]),
                table(
                    "orders",
                    &[("id", "integer"), ("customer_id", "integer"), ("amount", "real")],
                ),
                table("OrderItems", &[("Množství", "integer")]),
                revenue,
            ],
            routines: vec![RoutineInfo {
                schema: None,
                name: "trg_audit".into(),
                kind: RoutineKind::Trigger,
                table: Some("orders".into()),
                definition: "CREATE TRIGGER trg_audit\nINSERT INTO audit_log VALUES (1);".into(),
            }],
        }
    }

    fn run(input: &str, scope: SearchScope) -> Vec<Hit> {
        search_schema(&schema(), &SearchQuery::parse(input), scope)
    }

    fn names(input: &str) -> Vec<String> {
        let schema = schema();
        run(input, SearchScope::default())
            .iter()
            .map(|h| match h.object {
                ObjectRef::Table(i) => schema.tables[i].name.clone(),
                ObjectRef::Routine(i) => schema.routines[i].name.clone(),
            })
            .collect()
    }

    #[test]
    fn name_matches_rank_above_column_matches() {
        assert_eq!(names("customer"), ["customers", "customer_revenue", "orders"]);
    }

    #[test]
    fn exact_and_prefix_beat_substring() {
        assert_eq!(names("orders")[0], "orders");
        assert_eq!(names("ord")[..2], ["orders", "OrderItems"]);
    }

    #[test]
    fn columns_are_found_and_marked() {
        let hits = run("amount", SearchScope::default());
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].columns[0].column, 2);
        assert_eq!(hits[0].columns[0].marks, [0, 1, 2, 3, 4, 5]);
        let scope = SearchScope {
            columns: false,
            ..Default::default()
        };
        assert!(run("amount", scope).is_empty());
    }

    #[test]
    fn fuzzy_subsequence_matches_and_ranks_below_word_initials() {
        assert_eq!(names("custrev"), ["customer_revenue"]);
        assert_eq!(names("oi")[0], "OrderItems");
        // Scattered subsequence matches like VS Code Ctrl+P
        assert!(names("cmr").contains(&"customers".to_string()));
        assert!(names("cmr").contains(&"customer_revenue".to_string()));
        assert!(names("xyz").is_empty());
    }

    #[test]
    fn fuzzy_match_query_handles_database_and_connection_names() {
        let (s1, m1) = fuzzy_match_query("PD3_K2_Dustbins_import", "pd3imp").unwrap();
        assert_eq!(m1, [0, 1, 2, 16, 17, 18]);
        let (s2, _) = fuzzy_match_query("PD3_K2_Dustbins_import", "pd3_k2").unwrap();
        assert!(s2 > s1);
        assert!(fuzzy_match_query("PD3_Dustbins_CollectionGeneration", "dsbn").is_some());
        let (_, ex_marks) = fuzzy_match_query("KOSIT-PROFIT-IMPORT-EXPORT", "ex").unwrap();
        assert_eq!(ex_marks, [20, 21]);
        assert!(fuzzy_match_query("PD3_K2_Dustbins_import", "pd3 -import").is_none());
        assert!(fuzzy_match_query("PD3_K2_Dustbins_import", "l11, k2").is_some());
    }

    #[test]
    fn diacritics_and_case_are_ignored() {
        assert_eq!(names("mnozstvi"), ["OrderItems"]);
    }

    #[test]
    fn space_is_and_comma_is_or_minus_excludes() {
        assert_eq!(names("orders amount"), ["orders"]);
        assert_eq!(names("amount, mnozstvi").len(), 2);
        assert_eq!(names("customer -revenue"), ["customers", "orders"]);
    }

    #[test]
    fn anchors_and_quotes() {
        assert_eq!(names("^cust -c:cust"), ["customers", "customer_revenue"]);
        assert_eq!(names("=orders"), ["orders"]);
        assert_eq!(names("revenue$"), ["customer_revenue"]);
        assert!(names("\"custrev\"").is_empty());
    }

    #[test]
    fn prefixes_narrow_kind_and_field() {
        assert_eq!(names("v:cust"), ["customer_revenue"]);
        assert_eq!(names("tr:"), ["trg_audit"]);
        assert_eq!(names("c:customer"), ["orders"]);
        let real = run("type:real", SearchScope::default());
        assert_eq!(real.len(), 2);
        assert!(real.iter().all(|h| h.columns.iter().all(|c| c.type_matched)));
    }

    #[test]
    fn dotted_term_searches_inside_a_table() {
        let hits = run("ord.cust", SearchScope::default());
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].object, ObjectRef::Table(1));
        assert_eq!(hits[0].columns.len(), 1);
        assert_eq!(hits[0].columns[0].column, 1);
        assert!(hits[0].column_first);
        assert!(!run("ord.", SearchScope::default())[0].column_first);
    }

    #[test]
    fn routine_code_is_searched_only_when_asked() {
        assert!(names("audit_log").is_empty());
        let scope = SearchScope {
            code: true,
            ..Default::default()
        };
        let hits = run("audit_log", scope);
        assert_eq!(hits[0].code.as_deref(), Some("INSERT INTO audit_log VALUES (1);"));
    }

    #[test]
    fn blank_input_is_an_empty_query() {
        assert!(SearchQuery::parse("  ,  ").is_empty());
        assert!(SearchQuery::parse("c:").is_empty());
    }
}
