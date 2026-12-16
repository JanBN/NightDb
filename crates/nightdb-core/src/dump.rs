//! Database dump/restore options, progress reporting, and MySQL SQL literal formatting.
use std::fmt::Write as _;

use crate::model::CellValue;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DumpOutputMode {
    SingleSqlFile,
    FolderOfSqlFiles,
    ZipArchive,
}

impl DumpOutputMode {
    pub fn label(self) -> &'static str {
        match self {
            DumpOutputMode::SingleSqlFile => "Single .sql file",
            DumpOutputMode::FolderOfSqlFiles => "Folder of .sql files (one per DB)",
            DumpOutputMode::ZipArchive => "ZIP archive (.zip)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DumpContent {
    StructureAndData,
    StructureOnly,
    DataOnly,
}

impl DumpContent {
    pub fn label(self) -> &'static str {
        match self {
            DumpContent::StructureAndData => "Structure & Data",
            DumpContent::StructureOnly => "Structure only (DDL)",
            DumpContent::DataOnly => "Data only (INSERTs)",
        }
    }

    pub fn includes_structure(self) -> bool {
        matches!(self, DumpContent::StructureAndData | DumpContent::StructureOnly)
    }

    pub fn includes_data(self) -> bool {
        matches!(self, DumpContent::StructureAndData | DumpContent::DataOnly)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DumpOptions {
    pub output_mode: DumpOutputMode,
    pub content: DumpContent,
    pub include_tables: bool,
    pub include_views: bool,
    pub include_routines: bool,
    pub include_triggers: bool,
    pub include_events: bool,
    pub drop_table_if_exists: bool,
    pub create_database_if_not_exists: bool,
    pub use_database: bool,
    pub single_transaction: bool,
    pub disable_foreign_keys: bool,
    pub batch_rows: usize,
    pub max_packet_bytes: usize,
}

impl Default for DumpOptions {
    fn default() -> Self {
        Self {
            output_mode: DumpOutputMode::SingleSqlFile,
            content: DumpContent::StructureAndData,
            include_tables: true,
            include_views: true,
            include_routines: true,
            include_triggers: true,
            include_events: true,
            drop_table_if_exists: true,
            create_database_if_not_exists: true,
            use_database: true,
            single_transaction: true,
            disable_foreign_keys: true,
            batch_rows: 500,
            max_packet_bytes: 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DumpProgress {
    pub phase: String,
    pub database: String,
    pub db_index: usize,
    pub db_total: usize,
    pub object: String,
    pub object_index: usize,
    pub object_total: usize,
    pub rows_processed: u64,
    pub bytes_processed: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DumpSummary {
    pub is_import: bool,
    pub databases: usize,
    pub tables: usize,
    pub rows: u64,
    pub statements: u64,
    pub bytes: u64,
    pub path: String,
}

/// Format a `CellValue` as a MySQL dump SQL literal, escaping control bytes (`\0`, `\n`, `\r`, `\x1a`).
pub fn mysql_dump_literal(value: &CellValue, out: &mut String) {
    match value {
        CellValue::Null => out.push_str("NULL"),
        CellValue::Bool(b) => out.push(if *b { '1' } else { '0' }),
        CellValue::Int(i) => {
            let _ = write!(out, "{i}");
        }
        CellValue::Float(f) => {
            if f.is_finite() {
                let _ = write!(out, "{f}");
            } else {
                out.push_str("NULL");
            }
        }
        CellValue::Text(s) => {
            out.push('\'');
            for ch in s.chars() {
                match ch {
                    '\\' => out.push_str("\\\\"),
                    '\'' => out.push_str("\\'"),
                    '\0' => out.push_str("\\0"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\x1a' => out.push_str("\\Z"),
                    other => out.push(other),
                }
            }
            out.push('\'');
        }
        CellValue::Bytes(bytes) => {
            if bytes.is_empty() {
                out.push_str("X''");
            } else {
                out.push_str("X'");
                for b in bytes {
                    let _ = write!(out, "{b:02x}");
                }
                out.push('\'');
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_mysql_control_chars_and_bytes() {
        let mut s = String::new();
        mysql_dump_literal(&CellValue::Text("a'b\\c\0\n\r\x1a".into()), &mut s);
        assert_eq!(s, r"'a\'b\\c\0\n\r\Z'");

        s.clear();
        mysql_dump_literal(&CellValue::Bytes(vec![0xde, 0xad, 0xbe, 0xef]), &mut s);
        assert_eq!(s, "X'deadbeef'");

        s.clear();
        mysql_dump_literal(&CellValue::Bytes(vec![]), &mut s);
        assert_eq!(s, "X''");
    }
}
