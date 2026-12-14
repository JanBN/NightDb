//! Single authoritative write-detection and read-only enforcement gate for SQL and MongoDB.

use crate::model::DbKind;
use crate::mongo::{MongoCommand, MongoValue, parse_mongo_script};
use crate::sql::split_statements;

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
