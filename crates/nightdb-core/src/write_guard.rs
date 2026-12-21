//! Single authoritative write-detection and read-only enforcement gate for SQL and MongoDB.

use crate::model::DbKind;
use crate::mongo::{MongoCommand, MongoValue, parse_mongo_script};
use crate::sql::{TokenKind, split_statements, tokenize};

/// Leading SQL keywords that mutate data, schema, permissions, or database state.
const SQL_WRITE_KEYWORDS: &[&str] = &[
    "INSERT",
    "UPDATE",
    "DELETE",
    "MERGE",
    "REPLACE",
    "UPSERT",
    "TRUNCATE",
    "CREATE",
    "ALTER",
    "DROP",
    "RENAME",
    "GRANT",
    "REVOKE",
    "DENY",
    "VACUUM",
    "REINDEX",
    "ATTACH",
    "DETACH",
    "CALL",
    "EXEC",
    "EXECUTE",
    "DO",
    "LOAD",
    "IMPORT",
    "BULK",
];

/// MongoDB shell methods / operators that mutate data, indexes, collections, or databases.
const MONGO_WRITE_TOKENS: &[&str] = &[
    ".insertone(",
    ".insertmany(",
    ".insert(",
    ".updateone(",
    ".updatemany(",
    ".update(",
    ".replaceone(",
    ".deleteone(",
    ".deletemany(",
    ".remove(",
    ".findoneandupdate(",
    ".findoneandreplace(",
    ".findoneanddelete(",
    ".findandmodify(",
    ".bulkwrite(",
    ".save(",
    ".drop(",
    ".dropdatabase(",
    ".createcollection(",
    ".createindex(",
    ".createindexes(",
    ".dropindex(",
    ".dropindexes(",
    ".reindex(",
    ".renamecollection(",
    ".runcommand(",
    ".admincommand(",
    "$out",
    "$merge",
];

/// Strip leading whitespace, `--` line comments, and `/* ... */` block comments from SQL.
fn strip_leading_sql_comments(mut s: &str) -> &str {
    loop {
        s = s.trim_start();
        if let Some(rest) = s.strip_prefix("--") {
            match rest.find('\n') {
                Some(idx) => s = &rest[idx + 1..],
                None => return "",
            }
        } else if let Some(rest) = s.strip_prefix("/*") {
            match rest.find("*/") {
                Some(idx) => s = &rest[idx + 2..],
                None => return "",
            }
        } else {
            return s;
        }
    }
}

/// Extract the first SQL keyword (uppercase) after stripping comments.
fn first_sql_keyword(stmt: &str) -> Option<String> {
    let clean = strip_leading_sql_comments(stmt);
    let end = clean
        .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .unwrap_or(clean.len());
    if end == 0 {
        None
    } else {
        Some(clean[..end].to_ascii_uppercase())
    }
}

/// Check whether a SQL script contains any mutating statement.
/// Returns `Some(operation_name)` on the first write statement found, or `None` if read-only.
pub fn is_sql_write_script(kind: DbKind, sql: &str) -> Option<&'static str> {
    for range in split_statements(sql, kind) {
        let stmt = &sql[range];
        let trimmed = strip_leading_sql_comments(stmt);
        if trimmed.is_empty() {
            continue;
        }
        let Some(kw) = first_sql_keyword(trimmed) else {
            continue;
        };

        if let Some(&matched) = SQL_WRITE_KEYWORDS.iter().find(|&&k| k == kw) {
            return Some(matched);
        }

        // `PRAGMA foo = bar` mutates SQLite settings; `PRAGMA table_info(...)` is read-only.
        if kw == "PRAGMA" && trimmed.contains('=') {
            return Some("PRAGMA");
        }

        // `COPY table FROM ...` writes into the table.
        if kw == "COPY" && trimmed.to_ascii_uppercase().contains(" FROM ") {
            return Some("COPY");
        }

        // `WITH cte AS (...) INSERT/UPDATE/DELETE/MERGE ...`
        if kw == "WITH" {
            let upper = trimmed.to_ascii_uppercase();
            for write_kw in ["INSERT", "UPDATE", "DELETE", "MERGE", "REPLACE"] {
                if contains_sql_word(&upper, write_kw) {
                    return Some(write_kw);
                }
            }
        }

        // `SELECT ... INTO new_table` (MSSQL/PostgreSQL table creation)
        if kw == "SELECT" {
            let upper = trimmed.to_ascii_uppercase();
            if contains_sql_word(&upper, "INTO") {
                return Some("SELECT INTO");
            }
        }
    }
    None
}

fn contains_sql_word(haystack_upper: &str, word: &str) -> bool {
    let bytes = haystack_upper.as_bytes();
    let wbytes = word.as_bytes();
    let mut i = 0;
    while let Some(pos) = haystack_upper[i..].find(word) {
        let abs = i + pos;
        let before_ok =
            abs == 0 || (!bytes[abs - 1].is_ascii_alphanumeric() && bytes[abs - 1] != b'_');
        let after = abs + wbytes.len();
        let after_ok = after >= bytes.len()
            || (!bytes[after].is_ascii_alphanumeric() && bytes[after] != b'_');
        if before_ok && after_ok {
            return true;
        }
        i = abs + 1;
    }
    false
}

/// Check whether a MongoDB shell script contains any mutating command, `$out`/`$merge`,
/// or arbitrary JS write method.
pub fn is_mongo_write_script(script: &str) -> Option<&'static str> {
    if let Ok(cmds) = parse_mongo_script(script) {
        for cmd in cmds {
        match cmd {
            MongoCommand::InsertOne { .. } => return Some("insertOne"),
            MongoCommand::InsertMany { .. } => return Some("insertMany"),
            MongoCommand::UpdateOne { .. } => return Some("updateOne"),
            MongoCommand::UpdateMany { .. } => return Some("updateMany"),
            MongoCommand::ReplaceOne { .. } => return Some("replaceOne"),
            MongoCommand::DeleteOne { .. } => return Some("deleteOne"),
            MongoCommand::DeleteMany { .. } => return Some("deleteMany"),
            MongoCommand::CreateIndex { .. } => return Some("createIndex"),
            MongoCommand::DropIndex { .. } => return Some("dropIndex"),
            MongoCommand::DropCollection { .. } => return Some("drop"),
            MongoCommand::Aggregate { pipeline, .. } => {
                for stage in &pipeline {
                    if let MongoValue::Document(entries) = stage {
                        for (k, _) in entries {
                            if k == "$out" {
                                return Some("$out");
                            }
                            if k == "$merge" {
                                return Some("$merge");
                            }
                        }
                    }
                }
            }
            MongoCommand::UseDb(_)
            | MongoCommand::ShowDbs
            | MongoCommand::ShowCollections
            | MongoCommand::Find { .. }
            | MongoCommand::FindOne { .. }
            | MongoCommand::CountDocuments { .. }
            | MongoCommand::EstimatedDocumentCount { .. }
            | MongoCommand::GetIndexes { .. } => {}
        }
    }
    }

    // Fail-safe scan for arbitrary JS / shell commands not covered by the fast-path parser.
    let compact: String = script
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_lowercase();
    for token in MONGO_WRITE_TOKENS {
        if compact.contains(token) {
            return Some("MongoDB write");
        }
    }
    None
}

/// Single entry point deciding whether a script is a write for the given `DbKind`.
pub fn check_script_write(kind: DbKind, script: &str) -> Option<&'static str> {
    match kind {
        DbKind::Mongo => is_mongo_write_script(script),
        DbKind::Sqlite | DbKind::Postgres | DbKind::Mysql | DbKind::Mssql => {
            is_sql_write_script(kind, script)
        }
    }
}

/// How sure we are about what a script does; used to decide whether a human has to approve it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptAccess {
    ReadOnly,
    /// Carries the name of the modifying operation.
    Write(String),
    /// No write was found, but it cannot be ruled out. Carries the construct that causes the doubt.
    Unknown(String),
}

/// Words that modify data or schema wherever they appear. T-SQL needs no `;` between
/// statements, so looking at the leading keyword alone is not enough.
const SQL_WRITE_WORDS: &[&str] = &[
    "INSERT", "UPDATE", "DELETE", "MERGE", "TRUNCATE", "CREATE", "ALTER", "DROP", "GRANT",
    "REVOKE", "DENY", "EXEC", "EXECUTE", "INTO",
];

/// Words with side effects (or hidden code) that are not plain data writes.
const SQL_DOUBTFUL_WORDS: &[&str] = &[
    "KILL", "SHUTDOWN", "BACKUP", "RESTORE", "DBCC", "RECONFIGURE", "OPENQUERY", "OPENROWSET",
    "SETVAL", "NEXTVAL", "DBLINK_EXEC", "PG_TERMINATE_BACKEND", "PG_CANCEL_BACKEND",
];

/// Leading keywords of statements that only read (or only touch local variables).
const SQL_READ_KEYWORDS: &[&str] = &[
    "SELECT", "WITH", "SHOW", "EXPLAIN", "DESCRIBE", "DESC", "DECLARE", "USE", "PRAGMA", "VALUES",
];

/// JavaScript constructs that can call a write method without naming it literally.
const MONGO_DYNAMIC_TOKENS: &[&str] = &[
    "](", "db[", "eval(", "function(", ".call(", ".apply(", ".bind(", "globalthis", "reflect.",
    ".mapreduce(",
];

/// Classify every statement of a script as read-only, writing, or undecidable.
pub fn classify_script(kind: DbKind, script: &str) -> ScriptAccess {
    if let Some(op) = check_script_write(kind, script) {
        return ScriptAccess::Write(op.to_string());
    }
    if kind == DbKind::Mongo {
        classify_mongo(script)
    } else {
        classify_sql(kind, script)
    }
}

fn classify_mongo(script: &str) -> ScriptAccess {
    let compact: String = script
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_lowercase();
    if let Some(token) = MONGO_DYNAMIC_TOKENS.iter().find(|t| compact.contains(*t)) {
        return ScriptAccess::Unknown((*token).to_string());
    }
    // A write method taken as a value (`const f = db.a.deleteOne; f({})`).
    for method in MONGO_WRITE_TOKENS.iter().filter_map(|t| t.strip_suffix('(')) {
        let referenced = compact.match_indices(method).any(|(at, _)| {
            compact[at + method.len()..]
                .chars()
                .next()
                .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_')
        });
        if referenced {
            return ScriptAccess::Unknown(method.to_string());
        }
    }
    ScriptAccess::ReadOnly
}

fn classify_sql(kind: DbKind, sql: &str) -> ScriptAccess {
    let mut doubt: Option<String> = None;
    let mut previous = String::new();
    for (token, range) in tokenize(sql, kind) {
        let text = &sql[range];
        match token {
            TokenKind::Space => continue,
            // MySQL runs `/*! ... */`, and reads `--x` as two minus signs.
            TokenKind::Comment if kind == DbKind::Mysql => {
                let runs = text.starts_with("/*!")
                    || text
                        .strip_prefix("--")
                        .is_some_and(|rest| rest.starts_with(|c: char| !c.is_whitespace()));
                if runs {
                    doubt.get_or_insert_with(|| text.chars().take(3).collect());
                }
                continue;
            }
            TokenKind::Comment => continue,
            // PostgreSQL `E'\''` strings can hide code from the tokenizer.
            TokenKind::String
                if kind == DbKind::Postgres && previous == "E" && text.contains('\\') =>
            {
                doubt.get_or_insert_with(|| "E'...'".to_string());
            }
            TokenKind::Keyword | TokenKind::Ident => {
                let word = text.to_ascii_uppercase();
                if SQL_WRITE_WORDS.contains(&word.as_str()) && previous != "SHOW" {
                    return ScriptAccess::Write(word);
                }
                if SQL_DOUBTFUL_WORDS.contains(&word.as_str())
                    || word.starts_with("SP_")
                    || word.starts_with("XP_")
                {
                    doubt.get_or_insert_with(|| word.clone());
                }
                previous = word;
                continue;
            }
            _ => {}
        }
        previous.clear();
    }

    let mut statements = 0;
    for range in split_statements(sql, kind) {
        let stmt = strip_leading_sql_comments(&sql[range])
            .trim_start_matches(|c: char| c == '(' || c.is_whitespace());
        if stmt.is_empty() {
            continue;
        }
        statements += 1;
        let keyword = first_sql_keyword(stmt).unwrap_or_default();
        let reads = SQL_READ_KEYWORDS.contains(&keyword.as_str())
            || (keyword == "SET" && {
                let rest = stmt[3..].trim_start().to_ascii_uppercase();
                rest.starts_with('@') || rest.starts_with("NOCOUNT")
            });
        if !reads {
            let what = if keyword.is_empty() {
                stmt.chars().take(20).collect()
            } else {
                keyword
            };
            doubt.get_or_insert(what);
        }
    }

    match doubt {
        Some(what) => ScriptAccess::Unknown(what),
        None if statements == 0 => ScriptAccess::Unknown(String::new()),
        None => ScriptAccess::ReadOnly,
    }
}

/// Enforce read-only mode on a SQL or MongoDB script.
pub fn ensure_writable_script(
    read_only: bool,
    conn_name: &str,
    kind: DbKind,
    script: &str,
) -> Result<(), String> {
    if !read_only {
        return Ok(());
    }
    if let Some(op) = check_script_write(kind, script) {
        return Err(format!(
            "Connection `{conn_name}` is Read-Only — `{op}` operation is blocked."
        ));
    }
    Ok(())
}

/// Enforce read-only mode on a direct UI/driver write operation (drop, rename, commit, etc.).
pub fn ensure_writable_operation(
    read_only: bool,
    conn_name: &str,
    operation: &str,
) -> Result<(), String> {
    if read_only {
        Err(format!(
            "Connection `{conn_name}` is Read-Only — `{operation}` is blocked."
        ))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_read_only_allows_select_and_blocks_writes() {
        assert_eq!(
            is_sql_write_script(DbKind::Postgres, "-- comment\nSELECT * FROM users"),
            None
        );
        assert_eq!(
            is_sql_write_script(
                DbKind::Postgres,
                "WITH cte AS (SELECT 1) SELECT * FROM cte"
            ),
            None
        );
        assert_eq!(
            is_sql_write_script(DbKind::Sqlite, "PRAGMA table_info(users)"),
            None
        );

        assert_eq!(
            is_sql_write_script(DbKind::Postgres, "-- select?\nINSERT INTO users VALUES (1)"),
            Some("INSERT")
        );
        assert_eq!(
            is_sql_write_script(DbKind::Postgres, "SELECT 1; DELETE FROM users"),
            Some("DELETE")
        );
        assert_eq!(
            is_sql_write_script(
                DbKind::Postgres,
                "WITH cte AS (SELECT 1) DELETE FROM users"
            ),
            Some("DELETE")
        );
        assert_eq!(
            is_sql_write_script(DbKind::Mssql, "SELECT * INTO backup FROM users"),
            Some("SELECT INTO")
        );
        assert_eq!(
            is_sql_write_script(DbKind::Sqlite, "PRAGMA foreign_keys = ON"),
            Some("PRAGMA")
        );
        assert_eq!(
            is_sql_write_script(DbKind::Mysql, "DROP TABLE users"),
            Some("DROP")
        );
    }

    #[test]
    fn classify_checks_every_statement() {
        let read = |kind, sql| assert_eq!(classify_script(kind, sql), ScriptAccess::ReadOnly, "{sql}");
        let write = |kind, sql| {
            assert!(matches!(classify_script(kind, sql), ScriptAccess::Write(_)), "{sql}")
        };
        let unknown = |kind, sql| {
            assert!(matches!(classify_script(kind, sql), ScriptAccess::Unknown(_)), "{sql}")
        };

        read(DbKind::Mssql, "SELECT 1; SELECT COUNT(*) FROM (SELECT a FROM t) d;");
        read(DbKind::Mssql, "DECLARE @a int; SET @a = 1; SELECT @a\nGO\nSELECT 2");
        read(DbKind::Mssql, "SELECT [Update], 'delete' FROM t -- drop");
        read(DbKind::Mysql, "SHOW CREATE TABLE t; SELECT REPLACE(a, 'x', 'y') FROM t");
        read(DbKind::Mongo, "db.a.find({}); db.b.countDocuments({})");

        write(DbKind::Mssql, "SELECT 1; DELETE FROM t");
        write(DbKind::Mssql, "SELECT 1 DELETE FROM t");
        write(DbKind::Mssql, "IF 1 = 1 DROP TABLE t");
        write(DbKind::Mongo, "db.a.find({}); db.a.drop()");

        unknown(DbKind::Mssql, "SELECT 1; sp_who");
        unknown(DbKind::Mssql, "SELECT 1; my_procedure");
        unknown(DbKind::Mysql, "SELECT 1 /*! , SLEEP(1) */");
        unknown(DbKind::Mysql, "SET GLOBAL max_connections = 1");
        unknown(DbKind::Mongo, "db.a['delete' + 'One']({})");
        unknown(DbKind::Mongo, "const f = db.a.deleteOne; f({})");
    }

    #[test]
    fn mongo_read_only_allows_queries_and_blocks_writes() {
        assert_eq!(
            is_mongo_write_script("db.users.find({ active: true }).limit(10)"),
            None
        );
        assert_eq!(
            is_mongo_write_script("db.users.aggregate([{ $match: { a: 1 } }])"),
            None
        );

        assert!(is_mongo_write_script("db.users.insertOne({ a: 1 })").is_some());
        assert!(is_mongo_write_script("db.users.updateMany({}, { $set: { a: 2 } })").is_some());
        assert!(is_mongo_write_script("db.users.deleteOne({ _id: 1 })").is_some());
        assert!(is_mongo_write_script("db.users.drop()").is_some());
        assert!(
            is_mongo_write_script("db.users.aggregate([{ $match: {} }, { $out: 'copy' }])")
                .is_some()
        );
        assert!(is_mongo_write_script("db.runCommand({ drop: 'users' })").is_some());
    }
}
