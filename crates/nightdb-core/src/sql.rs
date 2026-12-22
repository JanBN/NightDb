//! Lightweight SQL lexer: statement splitting and token classes for highlighting.
use std::ops::Range;

use crate::model::DbKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    Keyword,
    Ident,
    QuotedIdent,
    String,
    Number,
    Comment,
    Punct,
    Space,
}

pub const KEYWORDS: &[&str] = &[
    "ADD", "ALL", "ALTER", "ANALYZE", "AND", "ANY", "AS", "ASC", "AUTOINCREMENT", "BEGIN",
    "BETWEEN", "BY", "CASCADE", "CASE", "CAST", "CHECK", "COLLATE", "COLUMN", "COMMIT",
    "CONSTRAINT", "CREATE", "CROSS", "CURRENT_DATE", "CURRENT_TIME", "CURRENT_TIMESTAMP",
    "DATABASE", "DECLARE", "DEFAULT", "DELETE", "DESC", "DISTINCT", "DROP", "ELSE", "END",
    "ESCAPE", "EXCEPT", "EXEC", "EXISTS", "EXPLAIN", "FALSE", "FOR", "FOREIGN", "FROM", "FULL",
    "FUNCTION", "GRANT", "GROUP", "HAVING", "IF", "ILIKE", "IN", "INDEX", "INNER", "INSERT",
    "INTERSECT", "INTO", "IS", "JOIN", "KEY", "LATERAL", "LEFT", "LIKE", "LIMIT", "MATERIALIZED",
    "NATURAL", "NOT", "NULL", "OFFSET", "ON", "OR", "ORDER", "OUTER", "OVER", "PARTITION",
    "PRAGMA", "PRIMARY", "PROCEDURE", "RECURSIVE", "REFERENCES", "RENAME", "REPLACE",
    "RETURNING", "RETURNS", "REVOKE", "RIGHT", "ROLLBACK", "ROW", "ROWS", "SCHEMA", "SELECT",
    "SET", "SHOW", "TABLE", "TEMP", "THEN", "TO", "TOP", "TRANSACTION", "TRIGGER", "TRUE",
    "TRUNCATE", "UNION", "UNIQUE", "UPDATE", "USING", "VACUUM", "VALUES", "VIEW", "WHEN",
    "WHERE", "WINDOW", "WITH",
];

pub fn is_keyword(word: &str) -> bool {
    if word.len() > 20 || !word.is_ascii() {
        return false;
    }
    let upper = word.to_ascii_uppercase();
    KEYWORDS.binary_search(&upper.as_str()).is_ok()
}

/// Split `sql` into contiguous tokens covering the whole input.
pub fn tokenize(sql: &str, kind: DbKind) -> Vec<(TokenKind, Range<usize>)> {
    let b = sql.as_bytes();
    let n = b.len();
    let mut out = Vec::new();
    let mut i = 0;
    let find = |from: usize, pat: &str| sql[from..].find(pat).map(|p| from + p + pat.len());
    while i < n {
        let start = i;
        let c = b[i];
        let next = b.get(i + 1).copied().unwrap_or(0);
        let token = if c.is_ascii_whitespace() {
            while i < n && b[i].is_ascii_whitespace() {
                i += 1;
            }
            TokenKind::Space
        } else if (c == b'-' && next == b'-') || (c == b'#' && kind == DbKind::Mysql) {
            i = sql[i..].find('\n').map_or(n, |p| i + p);
            TokenKind::Comment
        } else if c == b'/' && next == b'*' {
            // PostgreSQL and SQL Server nest block comments, the others end at the first `*/`.
            if matches!(kind, DbKind::Postgres | DbKind::Mssql) {
                let mut depth = 1usize;
                i += 2;
                while i < n && depth > 0 {
                    if b[i] == b'*' && b.get(i + 1) == Some(&b'/') {
                        depth -= 1;
                        i += 2;
                    } else if b[i] == b'/' && b.get(i + 1) == Some(&b'*') {
                        depth += 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
            } else {
                i = find(i + 2, "*/").unwrap_or(n);
            }
            TokenKind::Comment
        } else if c == b'\'' || c == b'"' || c == b'`' || (c == b'[' && matches!(kind, DbKind::Sqlite | DbKind::Mssql)) {
            let close = if c == b'[' { b']' } else { c };
            i += 1;
            while i < n {
                if b[i] == b'\\' && kind == DbKind::Mysql && c != b'`' {
                    i += 2;
                    continue;
                }
                if b[i] == close {
                    if b.get(i + 1) == Some(&close) {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            i = i.min(n);
            if c == b'\'' || (c == b'"' && kind == DbKind::Mysql) {
                TokenKind::String
            } else {
                TokenKind::QuotedIdent
            }
        } else if c == b'$' && kind == DbKind::Postgres && dollar_tag(&sql[i..]).is_some() {
            let tag = dollar_tag(&sql[i..]).unwrap_or("$$");
            i = find(i + tag.len(), tag).unwrap_or(n);
            TokenKind::String
        } else if c.is_ascii_digit() {
            while i < n && (b[i].is_ascii_alphanumeric() || b[i] == b'.') {
                i += 1;
            }
            TokenKind::Number
        } else if c.is_ascii_alphabetic() || c == b'_' || c >= 0x80 {
            while i < n && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] >= 0x80) {
                i += 1;
            }
            if is_keyword(&sql[start..i]) {
                TokenKind::Keyword
            } else {
                TokenKind::Ident
            }
        } else {
            i += 1;
            TokenKind::Punct
        };
        out.push((token, start..i));
    }
    out
}

fn dollar_tag(s: &str) -> Option<&str> {
    let rest = &s[1..];
    let end = rest.find('$')?;
    if rest[..end]
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        Some(&s[..end + 2])
    } else {
        None
    }
}

/// SQL Server batches: the parts of a script separated by `GO` lines, each with the number
/// of times to run it (`GO 3`). `GO` is a client command, the server never sees it.
pub fn split_batches(sql: &str) -> Vec<(Range<usize>, u32)> {
    let tokens = tokenize(sql, DbKind::Mssql);
    let mut out = Vec::new();
    let mut start = 0;
    let mut has_code = false;
    let mut line_is_blank = true;
    let mut i = 0;
    while i < tokens.len() {
        let (token, range) = &tokens[i];
        let text = &sql[range.clone()];
        if *token == TokenKind::Space {
            line_is_blank |= text.contains('\n');
        } else if line_is_blank && text.eq_ignore_ascii_case("go") {
            // Only a count and a comment may follow on the same line.
            let mut count = 1;
            let mut next = i + 1;
            let mut alone = true;
            while let Some((token, range)) = tokens.get(next) {
                let text = &sql[range.clone()];
                if text.contains('\n') {
                    break;
                }
                match token {
                    TokenKind::Number => count = text.parse().unwrap_or(1),
                    TokenKind::Space | TokenKind::Comment => {}
                    _ => alone = false,
                }
                next += 1;
            }
            if alone {
                if has_code {
                    out.push((start..range.start, count));
                }
                start = tokens.get(next).map_or(sql.len(), |t| t.1.start);
                has_code = false;
                i = next;
                continue;
            }
            has_code = true;
            line_is_blank = false;
        } else if *token != TokenKind::Comment {
            has_code = true;
            line_is_blank = false;
        }
        i += 1;
    }
    if has_code {
        out.push((start..sql.len(), 1));
    }
    out
}

/// Byte ranges of the individual statements (without the terminating `;`).
/// `CREATE TRIGGER/PROCEDURE/FUNCTION ... BEGIN ... END` bodies stay in one piece.
pub fn split_statements(sql: &str, kind: DbKind) -> Vec<Range<usize>> {
    if kind == DbKind::Mysql {
        return split_mysql_statements(sql);
    }
    if kind != DbKind::Mssql {
        return split_on_semicolons(sql, kind);
    }
    split_batches(sql)
        .into_iter()
        .flat_map(|(batch, _)| {
            split_on_semicolons(&sql[batch.clone()], kind)
                .into_iter()
                .map(move |r| r.start + batch.start..r.end + batch.start)
        })
        .collect()
}

fn split_mysql_statements(sql: &str) -> Vec<Range<usize>> {
    if !sql.to_ascii_uppercase().contains("DELIMITER") {
        return split_on_semicolons(sql, DbKind::Mysql);
    }
    let mut out = Vec::new();
    let mut delim = ";".to_string();
    let mut chunk_start = 0usize;
    let mut pos = 0usize;
    for line in sql.split_inclusive('\n') {
        let line_end = pos + line.len();
        let trimmed = line.trim();
        if trimmed.len() >= 10
            && trimmed[..9].eq_ignore_ascii_case("DELIMITER")
            && trimmed.as_bytes()[9].is_ascii_whitespace()
        {
            let new_delim = trimmed[9..].trim();
            if !new_delim.is_empty() {
                if pos > chunk_start {
                    split_mysql_chunk(&sql[chunk_start..pos], chunk_start, &delim, &mut out);
                }
                delim = new_delim.to_string();
                chunk_start = line_end;
            }
        }
        pos = line_end;
    }
    if chunk_start < sql.len() {
        split_mysql_chunk(&sql[chunk_start..], chunk_start, &delim, &mut out);
    }
    out
}

fn split_mysql_chunk(chunk: &str, base: usize, delim: &str, out: &mut Vec<Range<usize>>) {
    if delim == ";" {
        for r in split_on_semicolons(chunk, DbKind::Mysql) {
            out.push(r.start + base..r.end + base);
        }
        return;
    }
    let tokens = tokenize(chunk, DbKind::Mysql);
    let mut first: Option<usize> = None;
    let mut last = 0usize;
    let mut i = 0usize;
    let d_bytes = delim.as_bytes();
    while i < tokens.len() {
        let (tok, ref range) = tokens[i];
        if matches!(tok, TokenKind::Space | TokenKind::Comment) {
            i += 1;
            continue;
        }
        if first.is_some() && chunk[range.start..].as_bytes().starts_with(d_bytes) {
            let delim_end = range.start + d_bytes.len();
            if let Some(start) = first.take()
                && last > start
            {
                out.push(start + base..last + base);
            }
            while i < tokens.len() && tokens[i].1.end <= delim_end {
                i += 1;
            }
            continue;
        }
        if first.is_none() {
            first = Some(range.start);
        }
        last = range.end;
        i += 1;
    }
    if let Some(start) = first
        && last > start
    {
        out.push(start + base..last + base);
    }
}

fn split_on_semicolons(sql: &str, kind: DbKind) -> Vec<Range<usize>> {
    let mssql = kind == DbKind::Mssql;
    let tokens = tokenize(sql, kind);
    let mut out = Vec::new();
    let mut first: Option<usize> = None;
    let mut last = 0;
    let mut words = 0usize;
    let mut is_create = false;
    let mut is_routine = false;
    let mut depth = 0i32;
    let mut prev_end = false;
    let mut prev_begin = false;
    for (token, range) in tokens {
        match token {
            TokenKind::Space | TokenKind::Comment => continue,
            // A T-SQL routine body reaches to the end of its batch.
            TokenKind::Punct
                if &sql[range.clone()] == ";" && depth <= 0 && !(mssql && is_routine) =>
            {
                if let Some(start) = first.take() {
                    out.push(start..last);
                }
                words = 0;
                is_create = false;
                is_routine = false;
                depth = 0;
                prev_end = false;
                prev_begin = false;
                continue;
            }
            _ => {}
        }
        if matches!(token, TokenKind::Keyword | TokenKind::Ident) {
            let w = sql[range.clone()].to_ascii_uppercase();
            if words == 0 {
                is_create = w == "CREATE" || (mssql && w == "ALTER");
            } else if is_create
                && words < 8
                && (matches!(w.as_str(), "TRIGGER" | "PROCEDURE" | "FUNCTION")
                    || (mssql && w == "PROC"))
            {
                is_routine = true;
            }
            words += 1;
            // `BEGIN TRAN` starts no block.
            if prev_begin && matches!(w.as_str(), "TRAN" | "TRANSACTION" | "DISTRIBUTED") {
                depth -= 1;
            }
            prev_begin = mssql && w == "BEGIN";
            // T-SQL blocks appear in plain scripts too.
            if is_routine || mssql {
                match w.as_str() {
                    "BEGIN" => depth += 1,
                    "CASE" if !prev_end => depth += 1,
                    "END" => depth -= 1,
                    // `END IF` / `END LOOP` close blocks that were never counted.
                    "IF" | "LOOP" | "WHILE" | "REPEAT" if prev_end => depth += 1,
                    _ => {}
                }
            }
            prev_end = w == "END";
        } else {
            prev_end = false;
        }
        first.get_or_insert(range.start);
        last = range.end;
    }
    if let Some(start) = first {
        out.push(start..last);
    }
    out
}

/// The statement containing (or preceding) the cursor byte offset.
fn unquote_ident(raw: &str, kind: DbKind) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 {
        if trimmed.starts_with('"') && trimmed.ends_with('"') {
            return trimmed[1..trimmed.len() - 1].replace("\"\"", "\"");
        }
        if trimmed.starts_with('`') && trimmed.ends_with('`') {
            return trimmed[1..trimmed.len() - 1].replace("``", "`");
        }
        if matches!(kind, DbKind::Sqlite | DbKind::Mssql)
            && trimmed.starts_with('[')
            && trimmed.ends_with(']')
        {
            return trimmed[1..trimmed.len() - 1].replace("]]", "]");
        }
    }
    trimmed.to_string()
}

/// Extracts target database names from `DROP DATABASE [IF EXISTS] <name>` statements.
pub fn extract_drop_database_names(sql: &str, kind: DbKind) -> Vec<String> {
    let mut names = Vec::new();
    for range in split_statements(sql, kind) {
        let stmt = &sql[range];
        let tokens: Vec<(TokenKind, &str)> = tokenize(stmt, kind)
            .into_iter()
            .filter(|(k, _)| !matches!(k, TokenKind::Space | TokenKind::Comment))
            .map(|(k, r)| (k, &stmt[r]))
            .collect();
        if tokens.len() < 3 {
            continue;
        }
        if !tokens[0].1.eq_ignore_ascii_case("DROP")
            || !tokens[1].1.eq_ignore_ascii_case("DATABASE")
        {
            continue;
        }
        let mut idx = 2;
        if idx + 1 < tokens.len()
            && tokens[idx].1.eq_ignore_ascii_case("IF")
            && tokens[idx + 1].1.eq_ignore_ascii_case("EXISTS")
        {
            idx += 2;
        }
        if let Some((tok_kind, raw)) = tokens.get(idx)
            && matches!(tok_kind, TokenKind::Ident | TokenKind::QuotedIdent | TokenKind::Keyword)
        {
            let name = unquote_ident(raw, kind);
            if !name.is_empty() && !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
}

pub fn statement_at(sql: &str, kind: DbKind, cursor: usize) -> Option<Range<usize>> {
    let statements = split_statements(sql, kind);
    statements
        .iter()
        .rev()
        .find(|r| r.start <= cursor)
        .or_else(|| statements.first())
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(sql: &str, kind: DbKind) -> Vec<&str> {
        split_statements(sql, kind).into_iter().map(|r| &sql[r]).collect()
    }

    #[test]
    fn keywords_are_sorted() {
        let mut sorted = KEYWORDS.to_vec();
        sorted.sort_unstable();
        assert_eq!(sorted, KEYWORDS);
    }

    #[test]
    fn splits_around_strings_and_comments() {
        assert_eq!(
            parts("select ';' ; -- ;\n select 2;", DbKind::Sqlite),
            vec!["select ';'", "select 2"]
        );
        assert_eq!(
            parts("select $a$;$a$; select 1", DbKind::Postgres),
            vec!["select $a$;$a$", "select 1"]
        );
    }

    #[test]
    fn keeps_trigger_body_together() {
        let sql = "CREATE TRIGGER t AFTER INSERT ON a BEGIN UPDATE b SET x = CASE WHEN 1 THEN 2 END; END; SELECT 1";
        assert_eq!(parts(sql, DbKind::Sqlite).len(), 2);
    }

    #[test]
    fn sql_server_go_blocks_and_brackets() {
        let sql = "select [a;b] from t; select 2\nGO\ncreate proc p as select 1; select 2\n go 3 -- x\nselect 'GO\nGO'";
        let batches: Vec<(&str, u32)> = split_batches(sql)
            .into_iter()
            .map(|(r, n)| (sql[r].trim(), n))
            .collect();
        assert_eq!(
            batches,
            vec![
                ("select [a;b] from t; select 2", 1),
                ("create proc p as select 1; select 2", 3),
                ("select 'GO\nGO'", 1),
            ]
        );
        assert_eq!(
            parts(sql, DbKind::Mssql),
            vec![
                "select [a;b] from t",
                "select 2",
                "create proc p as select 1; select 2",
                "select 'GO\nGO'",
            ]
        );
        assert_eq!(
            parts("begin tran; update t set a = 1; commit", DbKind::Mssql).len(),
            3
        );
        assert_eq!(
            parts("if 1 = 1 begin select 1; select 2; end; select 3", DbKind::Mssql).len(),
            2
        );
        assert!(split_batches("-- nothing\nGO\n").is_empty());
    }

    #[test]
    fn finds_statement_at_cursor() {
        let sql = "select 1;\nselect 2;";
        let r = statement_at(sql, DbKind::Sqlite, 12).unwrap();
        assert_eq!(&sql[r], "select 2");
    }

    #[test]
    fn mysql_delimiter_blocks() {
        let sql = "CREATE TABLE a (id INT);\nDELIMITER $$\nCREATE PROCEDURE p() BEGIN SELECT 1; SELECT '$$'; END$$\nDELIMITER ;\nSELECT 2;";
        let stmts = parts(sql, DbKind::Mysql);
        assert_eq!(stmts.len(), 3);
        assert_eq!(stmts[0], "CREATE TABLE a (id INT)");
        assert!(stmts[1].starts_with("CREATE PROCEDURE p()"));
        assert!(stmts[1].ends_with("END"));
        assert_eq!(stmts[2], "SELECT 2");
    }

    #[test]
    fn extracts_drop_database_names() {
        let sql = "DROP DATABASE IF EXISTS \"Bcd8_App_0\";\nDROP DATABASE IF EXISTS \"Bcd8_Identity\";\nDROP DATABASE my_db;";
        let names = extract_drop_database_names(sql, DbKind::Postgres);
        assert_eq!(names, vec!["Bcd8_App_0", "Bcd8_Identity", "my_db"]);
    }
}
