//! Data owned by the application: sessions, tabs and background events.
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Instant;

use rustdb_core::changes::RowChange;
use rustdb_core::driver::DbDriver;
use rustdb_core::model::{
    CellValue, ColumnInfo, DatabaseSchema, DbKind, QueryResult, SortDir, SortSpec, TableInfo,
    TableQuery,
};

use crate::grid::{GridModel, GridState, Mark};
use crate::theme::TabColor;

/// Rows fetched per lazy-loading step.
pub const PAGE_SIZE: u64 = 1000;
/// Rows kept per result of a hand written query.
pub const MAX_QUERY_ROWS: usize = 200_000;

/// One connection to one database (empty name = the configured default).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SessionKey {
    pub conn_id: String,
    pub database: String,
}

pub enum SessionStatus {
    Connecting,
    Ready,
    Failed(String),
}

pub struct Session {
    pub status: SessionStatus,
    pub driver: Arc<dyn DbDriver>,
    pub schema: Arc<DatabaseSchema>,
    /// Databases on the server, listed by the default session of a connection.
    pub databases: Vec<String>,
}

/// What a tab needs to talk to its database.
#[derive(Clone)]
pub struct Target {
    pub key: SessionKey,
    pub driver: Arc<dyn DbDriver>,
    pub kind: DbKind,
    pub read_only: bool,
}

pub struct SqlLogEntry {
    pub time: String,
    pub sql: String,
    pub elapsed_ms: u128,
    pub status: String,
    pub is_error: bool,
}

pub enum AppEvent {
    SessionReady {
        key: SessionKey,
        driver: Arc<dyn DbDriver>,
        schema: DatabaseSchema,
        databases: Vec<String>,
    },
    SessionFailed {
        key: SessionKey,
        error: String,
    },
    Page {
        tab: u64,
        generation: u64,
        result: Result<QueryResult, String>,
    },
    Count {
        tab: u64,
        generation: u64,
        total: u64,
    },
    Script {
        tab: u64,
        generation: u64,
        result: Result<Vec<QueryResult>, String>,
    },
    Applied {
        tab: u64,
        result: Result<u64, String>,
    },
    Ddl {
        tab: u64,
        result: Result<String, String>,
    },
    Tested(Result<String, String>),
    /// Outcome of a background task, shown as a toast (`true` = error).
    Notice(bool, String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TableView {
    Data,
    Form,
    Structure,
    Ddl,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Loading {
    Reset,
    Append,
}

/// Relationship shown in the detail pane below a table.
#[derive(Debug, Clone, PartialEq)]
pub struct DetailLink {
    pub table_schema: Option<String>,
    pub table: String,
    pub master_col: String,
    pub detail_col: String,
}

pub struct TableTab {
    pub id: u64,
    pub target: Target,
    pub table: TableInfo,
    pub view: TableView,
    pub pinned: bool,
    pub color: TabColor,

    /// Filter boxes as typed, and as last sent to the server.
    pub filters: HashMap<String, String>,
    pub applied_filters: HashMap<String, String>,
    pub search: String,
    pub applied_search: String,
    /// Columns added to the filters sidebar by hand.
    pub panel_filters: Vec<String>,
    pub sorts: Vec<SortSpec>,
    pub applied_sorts: Vec<SortSpec>,

    pub columns: Vec<ColumnInfo>,
    pub rows: Vec<Vec<CellValue>>,
    pub total: Option<u64>,
    pub loading: Option<Loading>,
    pub generation: u64,
    pub exhausted: bool,
    pub error: Option<String>,
    pub elapsed_ms: u128,
    pub sql: String,

    pub grid: GridState,
    /// Staged changes. `edits` and `deleted` index into `rows`.
    pub edits: BTreeMap<(usize, usize), CellValue>,
    pub deleted: BTreeSet<usize>,
    /// New rows, shown above the loaded ones; `None` leaves the column to its default.
    pub inserted: Vec<Vec<Option<CellValue>>>,
    pub committing: bool,

    pub ddl: Option<Result<String, String>>,
    pub structure_grids: [GridState; 3],
    pub detail_link: Option<DetailLink>,
    pub detail: Option<Box<TableTab>>,
    /// More than `MAX_DETAIL_KEYS` master values are selected; the detail shows only the first.
    pub detail_capped: bool,
}

/// Most master values one detail filter takes (SQL Server allows 2100 parameters).
pub const MAX_DETAIL_KEYS: usize = 1000;

static NULL: CellValue = CellValue::Null;

impl TableTab {
    pub fn new(id: u64, target: Target, table: TableInfo) -> Self {
        Self {
            id,
            target,
            columns: table.columns.clone(),
            table,
            view: TableView::Data,
            pinned: false,
            color: TabColor::None,
            filters: HashMap::new(),
            applied_filters: HashMap::new(),
            search: String::new(),
            applied_search: String::new(),
            panel_filters: Vec::new(),
            sorts: Vec::new(),
            applied_sorts: Vec::new(),
            rows: Vec::new(),
            total: None,
            loading: None,
            generation: 0,
            exhausted: false,
            error: None,
            elapsed_ms: 0,
            sql: String::new(),
            grid: GridState::default(),
            edits: BTreeMap::new(),
            deleted: BTreeSet::new(),
            inserted: Vec::new(),
            committing: false,
            ddl: None,
            structure_grids: Default::default(),
            detail_link: None,
            detail: None,
            detail_capped: false,
        }
    }

    pub fn has_changes(&self) -> bool {
        !self.edits.is_empty() || !self.deleted.is_empty() || !self.inserted.is_empty()
    }

    pub fn change_count(&self) -> usize {
        let edited_rows: BTreeSet<usize> = self.edits.keys().map(|k| k.0).collect();
        edited_rows.difference(&self.deleted).count() + self.deleted.len() + self.inserted.len()
    }

    /// Why this table cannot be edited, if it cannot.
    pub fn read_only_reason(&self) -> Option<&'static str> {
        if self.target.read_only {
            Some("This connection is marked read-only")
        } else if self.table.is_view {
            Some("Views are read-only")
        } else if self.table.key_columns().is_empty() {
            Some("No primary key or unique index, so rows cannot be identified")
        } else {
            None
        }
    }

    pub fn discard_changes(&mut self) {
        self.edits.clear();
        self.deleted.clear();
        self.inserted.clear();
        self.grid.stop_editing();
    }

    pub fn query(&self, offset: u64) -> TableQuery {
        let non_empty = |v: &&String| !v.trim().is_empty();
        TableQuery {
            schema: self.table.schema.clone(),
            table: self.table.name.clone(),
            columns: self.table.columns.clone(),
            filters: self
                .applied_filters
                .iter()
                .filter(|(_, v)| non_empty(v))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            search_text: Some(self.applied_search.clone()).filter(|s| !s.trim().is_empty()),
            sorts: self.sorts.clone(),
            key_columns: self.table.key_columns(),
            limit: PAGE_SIZE,
            offset,
        }
    }

    pub fn has_filters(&self) -> bool {
        !self.applied_search.trim().is_empty()
            || self.applied_filters.values().any(|v| !v.trim().is_empty())
    }

    /// Row changes to send to the server.
    pub fn changes(&self) -> Vec<RowChange> {
        let keys = self.table.key_columns();
        let index = |name: &str| self.columns.iter().position(|c| c.name == name);
        let key_of = |row: usize| -> Vec<(String, CellValue)> {
            keys.iter()
                .filter_map(|k| Some((k.clone(), self.rows.get(row)?.get(index(k)?)?.clone())))
                .collect()
        };
        let mut out = Vec::new();
        for &row in &self.deleted {
            out.push(RowChange::Delete { key: key_of(row) });
        }
        let mut updates: BTreeMap<usize, Vec<(String, CellValue)>> = BTreeMap::new();
        for (&(row, col), value) in &self.edits {
            if !self.deleted.contains(&row)
                && let Some(column) = self.columns.get(col)
            {
                updates
                    .entry(row)
                    .or_default()
                    .push((column.name.clone(), value.clone()));
            }
        }
        out.extend(updates.into_iter().map(|(row, set)| RowChange::Update {
            key: key_of(row),
            set,
        }));
        out.extend(self.inserted.iter().map(|row| RowChange::Insert {
            values: row
                .iter()
                .zip(&self.columns)
                .filter_map(|(v, c)| Some((c.name.clone(), v.clone()?)))
                .collect(),
        }));
        out
    }

    /// Value of a display row, including staged changes.
    pub fn value(&self, row: usize, col: usize) -> &CellValue {
        match row.checked_sub(self.inserted.len()) {
            None => self.inserted[row].get(col).and_then(Option::as_ref),
            Some(r) => self
                .edits
                .get(&(r, col))
                .or_else(|| self.rows.get(r).and_then(|x| x.get(col))),
        }
        .unwrap_or(&NULL)
    }

    pub fn set_value(&mut self, row: usize, col: usize, value: CellValue) {
        match row.checked_sub(self.inserted.len()) {
            None => {
                if let Some(cell) = self.inserted[row].get_mut(col) {
                    *cell = Some(value);
                }
            }
            Some(r) => {
                let Some(original) = self.rows.get(r).and_then(|x| x.get(col)) else {
                    return;
                };
                if *original == value {
                    self.edits.remove(&(r, col));
                } else {
                    self.edits.insert((r, col), value);
                }
            }
        }
    }

    pub fn next_sort(&mut self, column: &str, additive: bool) {
        let current = self.sorts.iter().position(|s| s.column == column);
        let next = match current.map(|i| self.sorts[i].dir) {
            None => Some(SortDir::Asc),
            Some(SortDir::Asc) => Some(SortDir::Desc),
            Some(SortDir::Desc) => None,
        };
        if !additive {
            self.sorts.clear();
        }
        self.set_sort(column, next, additive);
    }

    pub fn set_sort(&mut self, column: &str, dir: Option<SortDir>, additive: bool) {
        if !additive {
            self.sorts.retain(|s| s.column == column);
        }
        match (self.sorts.iter().position(|s| s.column == column), dir) {
            (Some(i), Some(dir)) => self.sorts[i].dir = dir,
            (Some(i), None) => {
                self.sorts.remove(i);
            }
            (None, Some(dir)) => self.sorts.push(SortSpec {
                column: column.to_string(),
                dir,
            }),
            (None, None) => {}
        }
    }
}

impl GridModel for TableTab {
    fn columns(&self) -> &[ColumnInfo] {
        &self.columns
    }

    fn row_count(&self) -> usize {
        self.inserted.len() + self.rows.len()
    }

    fn cell(&self, row: usize, col: usize) -> &CellValue {
        self.value(row, col)
    }

    fn mark(&self, row: usize, col: usize) -> Mark {
        match row.checked_sub(self.inserted.len()) {
            None => Mark::Inserted,
            Some(r) if self.deleted.contains(&r) => Mark::Deleted,
            Some(r) if self.edits.contains_key(&(r, col)) => Mark::Modified,
            Some(_) => Mark::None,
        }
    }

    fn row_label(&self, row: usize) -> String {
        match row.checked_sub(self.inserted.len()) {
            None => "+".into(),
            Some(r) => (r + 1).to_string(),
        }
    }
}

/// One result grid of a query tab, filtered and sorted in memory.
pub struct ResultSet {
    pub result: QueryResult,
    pub grid: GridState,
    pub filters: HashMap<String, String>,
    pub sorts: Vec<SortSpec>,
    /// Row indices after filtering and sorting.
    pub view: Vec<usize>,
}

impl ResultSet {
    pub fn new(result: QueryResult) -> Self {
        let view = (0..result.rows.len()).collect();
        Self {
            result,
            grid: GridState::default(),
            filters: HashMap::new(),
            sorts: Vec::new(),
            view,
        }
    }
}

impl GridModel for ResultSet {
    fn columns(&self) -> &[ColumnInfo] {
        &self.result.columns
    }

    fn row_count(&self) -> usize {
        self.view.len()
    }

    fn cell(&self, row: usize, col: usize) -> &CellValue {
        self.view
            .get(row)
            .and_then(|&r| self.result.rows[r].get(col))
            .unwrap_or(&NULL)
    }
}

pub struct QueryTab {
    pub id: u64,
    pub target: Target,
    pub title: String,
    pub sql: String,
    pub file: Option<std::path::PathBuf>,
    pub pinned: bool,
    pub color: TabColor,
    pub results: Vec<ResultSet>,
    /// Selected result; `results.len()` shows the messages.
    pub active_result: usize,
    pub messages: Vec<(bool, String)>,
    pub running: Option<Instant>,
    pub generation: u64,
    pub editor_height: f32,
    pub completion: crate::editor::Completion,
    /// Selected character range and cursor of the editor.
    pub selection: Option<(usize, usize)>,
}

impl QueryTab {
    pub fn new(id: u64, target: Target, title: String, sql: String) -> Self {
        Self {
            id,
            target,
            title,
            sql,
            file: None,
            pinned: false,
            color: TabColor::None,
            results: Vec::new(),
            active_result: 0,
            messages: Vec::new(),
            running: None,
            generation: 0,
            editor_height: 220.0,
            completion: Default::default(),
            selection: None,
        }
    }
}

pub enum WorkspaceTab {
    Table(Box<TableTab>),
    Query(Box<QueryTab>),
}

impl WorkspaceTab {
    pub fn id(&self) -> u64 {
        match self {
            WorkspaceTab::Table(t) => t.id,
            WorkspaceTab::Query(q) => q.id,
        }
    }

    pub fn title(&self) -> String {
        match self {
            WorkspaceTab::Table(t) => t.table.name.clone(),
            WorkspaceTab::Query(q) => q.title.clone(),
        }
    }

    pub fn target(&self) -> &Target {
        match self {
            WorkspaceTab::Table(t) => &t.target,
            WorkspaceTab::Query(q) => &q.target,
        }
    }

    pub fn pinned(&self) -> bool {
        match self {
            WorkspaceTab::Table(t) => t.pinned,
            WorkspaceTab::Query(q) => q.pinned,
        }
    }

    pub fn set_pinned(&mut self, pinned: bool) {
        match self {
            WorkspaceTab::Table(t) => t.pinned = pinned,
            WorkspaceTab::Query(q) => q.pinned = pinned,
        }
    }

    pub fn color(&self) -> TabColor {
        match self {
            WorkspaceTab::Table(t) => t.color,
            WorkspaceTab::Query(q) => q.color,
        }
    }

    pub fn set_color(&mut self, color: TabColor) {
        match self {
            WorkspaceTab::Table(t) => t.color = color,
            WorkspaceTab::Query(q) => q.color = color,
        }
    }

    pub fn pending_edits_count(&self) -> usize {
        match self {
            WorkspaceTab::Table(t) => {
                t.change_count() + t.detail.as_ref().map_or(0, |d| d.change_count())
            }
            WorkspaceTab::Query(_) => 0,
        }
    }
}
