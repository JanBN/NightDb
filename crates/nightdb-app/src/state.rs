//! Data owned by the application: sessions, tabs and background events.
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Instant;

use nightdb_core::changes::RowChange;
use nightdb_core::driver::{DbDriver, ScriptProgress, TransactionSession};
use nightdb_core::mcp::McpLogEntry;
use nightdb_core::mongo_debug::{
    DebugEvent, DebugPausedState, DebugVar, MongoDebugSessionHandle,
};
use nightdb_core::model::{
    CellValue, ColumnInfo, DatabaseSchema, DbKind, QueryResult, SortDir, SortSpec, TableInfo,
    TableQuery,
};
use nightdb_core::table_join::{AddedColumn, TableJoin, plan_joins};
use serde::{Deserialize, Serialize};

use crate::grid::{GridModel, GridState, Mark};
use crate::theme::TabColor;

/// Rows fetched per lazy-loading step.
pub const PAGE_SIZE: u64 = 1000;
/// Rows kept per result of a hand written query.
pub const MAX_QUERY_ROWS: usize = 200_000;

/// One connection to one database (empty name = the configured default).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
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
        database_sizes: std::collections::HashMap<String, u64>,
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
    MongoCountAll {
        tab: u64,
        generation: u64,
        result_index: Option<usize>,
        collection: String,
        result: Result<u64, String>,
    },
    Script {
        tab: u64,
        generation: u64,
        result: Result<Vec<QueryResult>, String>,
        /// Results of the statements that ran before `result` failed.
        partial: Vec<QueryResult>,
    },
    /// Console output or a finished statement of a script that is still running.
    ScriptOutput {
        tab: u64,
        generation: u64,
        progress: ScriptProgress,
    },
    TxStarted {
        tab: u64,
        generation: u64,
        tx: Arc<dyn TransactionSession>,
        result: Result<Vec<QueryResult>, String>,
    },
    TxFinished {
        tab: u64,
        commit: bool,
        result: Result<(), String>,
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
    /// Background catalog indexing discovered databases for a connection.
    CatalogDatabasesIndexed {
        conn_id: String,
        databases: Vec<String>,
    },
    CatalogDatabaseSizesIndexed {
        conn_id: String,
        sizes: std::collections::HashMap<String, u64>,
    },
    /// Background catalog indexing fetched schema for one database.
    CatalogIndexed {
        key: SessionKey,
        schema: DatabaseSchema,
    },
    /// Outcome of a background task, shown as a toast (`true` = error).
    Notice(bool, String),
    /// Progress update while copying MongoDB collections.
    MongoCopyProgress(nightdb_drivers::mongo::MongoCopyProgress),
    /// Result of copying one or more MongoDB collections.
    MongoCopied {
        target: SessionKey,
        report: Result<String, String>,
    },
    /// Result of updating a single MongoDB document via `replaceOne`.
    MongoDocUpdated(Result<String, String>),
    /// Event from an active MongoDB V8 JS debug session.
    MongoDebug {
        tab: u64,
        generation: u64,
        event: DebugEvent,
    },
    /// Download progress for the managed portable V8 (Node.js) runtime.
    V8DownloadProgress {
        downloaded: u64,
        total: Option<u64>,
        status: String,
    },
    /// Managed portable V8 (Node.js) runtime download finished.
    V8DownloadFinished(Result<std::path::PathBuf, String>),
    DumpProgress(nightdb_core::dump::DumpProgress),
    DumpFinished(Result<nightdb_core::dump::DumpSummary, String>, String),
    /// MCP server started listening on the given port.
    McpServerStarted(u16),
    /// MCP server failed to bind / start.
    McpServerFailed(String),
    /// An AI agent requested human approval for a query or server discovery.
    McpApprovalRequested(crate::mcp_server::PendingMcpRequest),
    /// A pending MCP approval request timed out or was cancelled.
    McpRequestExpired(u64),
    /// An approved/auto-approved MCP query started executing.
    McpExecutionStarted(crate::mcp_server::ActiveMcpExecution),
    /// An active MCP query finished executing.
    McpExecutionFinished(u64),
    /// A completed/rejected MCP call to append to the activity log.
    McpLogAdded(McpLogEntry),
    /// Result of an admin DDL/database operation.
    AdminSqlDone {
        key: SessionKey,
        description: String,
        refresh_server: bool,
        dropped_database: Option<String>,
        result: Result<String, String>,
    },
    /// Progress update while dropping one or more databases.
    DropDatabaseProgress {
        status: String,
        completed: usize,
        total: usize,
    },
    /// Result of dropping one or more databases.
    DatabasesDropped {
        conn_id: String,
        dropped: Vec<String>,
        errors: Vec<(String, String)>,
    },
    /// Database settings / properties query completed.
    DbSettingsLoaded {
        key: SessionKey,
        result: Result<Vec<QueryResult>, String>,
    },
    /// Database storage breakdown query completed.
    DbStorageLoaded {
        key: SessionKey,
        result: Result<Vec<QueryResult>, String>,
    },
    /// Database activity / process list query completed.
    DbActivityLoaded {
        key: SessionKey,
        result: Result<Vec<QueryResult>, String>,
    },
    /// Database maintenance action completed.
    DbMaintenanceDone {
        key: SessionKey,
        label: String,
        result: Result<Vec<QueryResult>, String>,
    },
}

/// Action deferred until an offline connection/database finishes connecting.
pub enum PendingAction {
    OpenTable {
        table: TableInfo,
        view: TableView,
        focus_column: Option<String>,
        new_tab: bool,
        preview: bool,
    },
    OpenRoutine(nightdb_core::model::RoutineInfo),
    NewQuery,
    NewQueryDesigner,
    DesignTable(TableInfo),
    OpenErDiagram,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TableView {
    Data,
    Form,
    Json,
    Structure,
    Ddl,
}

/// Reversible staged edit delta for undo/redo on a [`TableTab`].
#[derive(Debug, Clone, PartialEq)]
pub enum ChangeDelta {
    EditExisting {
        row: usize,
        col: usize,
        prev: Option<CellValue>,
        next: Option<CellValue>,
    },
    EditInserted {
        row: usize,
        col: usize,
        prev: Option<CellValue>,
        next: Option<CellValue>,
    },
    InsertRow {
        row: usize,
        values: Vec<Option<CellValue>>,
    },
    DeleteInserted {
        row: usize,
        values: Vec<Option<CellValue>>,
    },
    ToggleDeleted {
        row: usize,
        was_deleted: bool,
    },
    Batch(Vec<ChangeDelta>),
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
    pub preview: bool,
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
    pub undo_stack: Vec<ChangeDelta>,
    pub redo_stack: Vec<ChangeDelta>,
    pub committing: bool,

    pub ddl: Option<Result<String, String>>,
    pub structure_grids: [GridState; 3],
    pub detail_link: Option<DetailLink>,
    pub detail: Option<Box<TableTab>>,
    /// More than `MAX_DETAIL_KEYS` master values are selected; the detail shows only the first.
    pub detail_capped: bool,
    pub panel: crate::table_panel::TablePanel,
    pub mongo_result: Option<QueryResult>,
    pub mongo_view: crate::mongo_view::MongoViewState,
    /// Foreign-key columns whose referenced columns are shown in the columns tree.
    pub expanded_refs: BTreeSet<String>,
    /// Related columns the user checked, as `fk.column` paths.
    pub ref_added: Vec<String>,
    pub ref_joins: Vec<TableJoin>,
    pub ref_columns: Vec<AddedColumn>,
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
            preview: false,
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
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            committing: false,
            ddl: None,
            structure_grids: Default::default(),
            detail_link: None,
            detail: None,
            detail_capped: false,
            panel: Default::default(),
            mongo_result: None,
            mongo_view: Default::default(),
            expanded_refs: BTreeSet::new(),
            ref_added: Vec::new(),
            ref_joins: Vec::new(),
            ref_columns: Vec::new(),
        }
    }

    /// Columns shown in the grid: the table, then the related columns that were added.
    pub fn display_columns(&self) -> Vec<ColumnInfo> {
        let mut columns = self.table.columns.clone();
        columns.extend(self.ref_columns.iter().map(AddedColumn::info));
        columns
    }

    pub fn is_base_column(&self, name: &str) -> bool {
        self.table.columns.iter().any(|c| c.name == name)
    }

    /// Rebuild joins after the checked related columns change.
    pub fn set_ref_added(&mut self, added: Vec<String>, schema: &[TableInfo]) {
        self.ref_added = added;
        let (joins, columns) = plan_joins(&self.table, schema, &self.ref_added);
        self.ref_joins = joins;
        self.ref_columns = columns;
        self.ref_added = self.ref_columns.iter().map(|c| c.name.clone()).collect();
    }

    pub fn has_changes(&self) -> bool {
        !self.edits.is_empty() || !self.deleted.is_empty() || !self.inserted.is_empty()
    }

    pub fn has_any_changes(&self) -> bool {
        self.has_changes() || self.detail.as_ref().is_some_and(|d| d.has_any_changes())
    }

    pub fn total_change_count(&self) -> usize {
        self.change_count() + self.detail.as_ref().map_or(0, |d| d.total_change_count())
    }

    pub fn discard_all_changes(&mut self) {
        self.discard_changes();
        if let Some(d) = &mut self.detail {
            d.discard_all_changes();
        }
    }

    pub fn find_mut(&mut self, id: u64) -> Option<&mut TableTab> {
        if self.id == id {
            return Some(self);
        }
        self.detail.as_deref_mut().and_then(|d| d.find_mut(id))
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
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.grid.stop_editing();
    }

    pub fn record_undo(&mut self, delta: ChangeDelta) {
        self.undo_stack.push(delta);
        self.redo_stack.clear();
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn undo(&mut self) -> bool {
        let Some(delta) = self.undo_stack.pop() else {
            return false;
        };
        self.revert_delta(&delta);
        self.redo_stack.push(delta);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(delta) = self.redo_stack.pop() else {
            return false;
        };
        self.apply_delta(&delta);
        self.undo_stack.push(delta);
        true
    }

    fn revert_delta(&mut self, delta: &ChangeDelta) {
        match delta {
            ChangeDelta::EditExisting { row, col, prev, .. } => match prev {
                Some(v) => {
                    self.edits.insert((*row, *col), v.clone());
                }
                None => {
                    self.edits.remove(&(*row, *col));
                }
            },
            ChangeDelta::EditInserted { row, col, prev, .. } => {
                if let Some(cell) = self.inserted.get_mut(*row).and_then(|r| r.get_mut(*col)) {
                    *cell = prev.clone();
                }
            }
            ChangeDelta::InsertRow { row, .. } => {
                if *row < self.inserted.len() {
                    self.inserted.remove(*row);
                }
            }
            ChangeDelta::DeleteInserted { row, values } => {
                let idx = (*row).min(self.inserted.len());
                self.inserted.insert(idx, values.clone());
            }
            ChangeDelta::ToggleDeleted { row, was_deleted } => {
                if *was_deleted {
                    self.deleted.insert(*row);
                } else {
                    self.deleted.remove(row);
                }
            }
            ChangeDelta::Batch(deltas) => {
                for d in deltas.iter().rev() {
                    self.revert_delta(d);
                }
            }
        }
    }

    fn apply_delta(&mut self, delta: &ChangeDelta) {
        match delta {
            ChangeDelta::EditExisting { row, col, next, .. } => match next {
                Some(v) => {
                    self.edits.insert((*row, *col), v.clone());
                }
                None => {
                    self.edits.remove(&(*row, *col));
                }
            },
            ChangeDelta::EditInserted { row, col, next, .. } => {
                if let Some(cell) = self.inserted.get_mut(*row).and_then(|r| r.get_mut(*col)) {
                    *cell = next.clone();
                }
            }
            ChangeDelta::InsertRow { row, values } => {
                let idx = (*row).min(self.inserted.len());
                self.inserted.insert(idx, values.clone());
            }
            ChangeDelta::DeleteInserted { row, .. } => {
                if *row < self.inserted.len() {
                    self.inserted.remove(*row);
                }
            }
            ChangeDelta::ToggleDeleted { row, was_deleted } => {
                if *was_deleted {
                    self.deleted.remove(row);
                } else {
                    self.deleted.insert(*row);
                }
            }
            ChangeDelta::Batch(deltas) => {
                for d in deltas {
                    self.apply_delta(d);
                }
            }
        }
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
            joins: self.ref_joins.clone(),
            added: self.ref_columns.clone(),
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
                && self.is_base_column(&column.name)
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
                .filter_map(|(v, c)| {
                    self.is_base_column(&c.name)
                        .then(|| Some((c.name.clone(), v.clone()?)))
                        .flatten()
                })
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
        self.set_value_recorded(row, col, value);
    }

    /// Sets a display cell value and returns a [`ChangeDelta`] if the staged state changed.
    pub fn set_value_recorded(&mut self, row: usize, col: usize, value: CellValue) -> Option<ChangeDelta> {
        if self
            .columns
            .get(col)
            .is_some_and(|c| !self.is_base_column(&c.name))
        {
            return None;
        }
        match row.checked_sub(self.inserted.len()) {
            None => {
                let cell = self.inserted.get_mut(row).and_then(|r| r.get_mut(col))?;
                let prev = cell.clone();
                let next = Some(value);
                if prev == next {
                    return None;
                }
                *cell = next.clone();
                Some(ChangeDelta::EditInserted {
                    row,
                    col,
                    prev,
                    next,
                })
            }
            Some(r) => {
                let original = self.rows.get(r).and_then(|x| x.get(col))?;
                let prev = self.edits.get(&(r, col)).cloned();
                let next = if *original == value { None } else { Some(value) };
                if prev == next {
                    return None;
                }
                match &next {
                    Some(v) => {
                        self.edits.insert((r, col), v.clone());
                    }
                    None => {
                        self.edits.remove(&(r, col));
                    }
                }
                Some(ChangeDelta::EditExisting {
                    row: r,
                    col,
                    prev,
                    next,
                })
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

    fn editable_column(&self, col: usize) -> bool {
        self.columns
            .get(col)
            .is_some_and(|c| self.is_base_column(&c.name))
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

#[derive(Default)]
pub struct MongoDebugState {
    pub breakpoints: BTreeSet<u32>,
    pub session: Option<MongoDebugSessionHandle>,
    pub paused: Option<DebugPausedState>,
    pub watches: Vec<String>,
    pub watch_input: String,
    pub console_input: String,
    pub console_history: Vec<(String, Result<DebugVar, String>)>,
    pub expanded_objects: HashMap<String, Vec<DebugVar>>,
    pub next_req_id: u64,
    pub show_panel: bool,
    pub engine_name: Option<String>,
}

impl MongoDebugState {
    pub fn alloc_req_id(&mut self) -> u64 {
        self.next_req_id += 1;
        self.next_req_id
    }
}

pub struct QueryTab {
    pub id: u64,
    pub target: Target,
    pub title: String,
    pub sql: String,
    pub file: Option<std::path::PathBuf>,
    pub pinned: bool,
    pub preview: bool,
    pub color: TabColor,
    pub results: Vec<ResultSet>,
    /// Selected result; `results.len()` shows Console (if non-empty) or Messages.
    pub active_result: usize,
    pub messages: Vec<(bool, String)>,
    pub console_logs: Vec<String>,
    pub console_pretty: bool,
    pub console_view: ConsoleViewState,
    pub running: Option<Instant>,
    pub generation: u64,
    pub editor_height: f32,
    pub completion: crate::editor::Completion,
    /// Selected character range and cursor of the editor.
    pub selection: Option<(usize, usize)>,
    pub use_transaction: bool,
    pub tx_session: Option<Arc<dyn TransactionSession>>,
    pub tx_busy: bool,
    pub mongo_view: crate::mongo_view::MongoViewState,
    pub mongo_debug: MongoDebugState,
}

#[derive(Clone, Debug)]
pub struct ConsoleViewState {
    pub view_mode: crate::mongo_doc_dialog::MongoDocViewMode,
    pub line_numbers: bool,
    pub word_wrap: bool,
    pub search: String,
    pub search_match_idx: usize,
    pub scroll_to_match: bool,
    pub focus_search: bool,
    pub expanded: std::collections::HashSet<String>,
    pub cached_key: Option<(Option<usize>, bool, u64)>,
    pub cached_text: String,
    pub cached_doc: Option<nightdb_core::mongo::MongoValue>,
}

impl Default for ConsoleViewState {
    fn default() -> Self {
        let mut expanded = std::collections::HashSet::new();
        expanded.insert("$".to_string());
        Self {
            view_mode: crate::mongo_doc_dialog::MongoDocViewMode::Json,
            line_numbers: true,
            word_wrap: true,
            search: String::new(),
            search_match_idx: 0,
            scroll_to_match: false,
            focus_search: false,
            expanded,
            cached_key: None,
            cached_text: String::new(),
            cached_doc: None,
        }
    }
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
            preview: false,
            color: TabColor::None,
            results: Vec::new(),
            active_result: 0,
            messages: Vec::new(),
            console_logs: Vec::new(),
            console_pretty: true,
            console_view: ConsoleViewState::default(),
            running: None,
            generation: 0,
            editor_height: 220.0,
            completion: Default::default(),
            selection: None,
            use_transaction: false,
            tx_session: None,
            tx_busy: false,
            mongo_view: Default::default(),
            mongo_debug: Default::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum DesignerSubTab {
    #[default]
    Columns,
    Sql,
    Results,
}

#[derive(Debug, Clone)]
pub struct DesignerDragColumn {
    pub designer_id: String,
    pub column_name: String,
}

pub struct QueryDesignerTab {
    pub id: u64,
    pub target: Target,
    pub title: String,
    pub pinned: bool,
    pub preview: bool,
    pub color: TabColor,
    pub designer: nightdb_core::query_designer::QueryDesignerState,
    pub sub_tab: DesignerSubTab,
    pub column_filter: String,
    pub canvas_pan: egui::Vec2,
    pub zoom: f32,
    pub split_ratio: f32,
    pub show_add_table_popup: bool,
    pub add_table_search: String,
    pub editing_alias_table: Option<String>,
    pub alias_draft: String,
    pub editing_reference: Option<String>,
    pub drag_column: Option<DesignerDragColumn>,
    pub results: Vec<ResultSet>,
    pub active_result: usize,
    pub messages: Vec<(bool, String)>,
    pub running: Option<Instant>,
    pub generation: u64,
}

impl QueryDesignerTab {
    pub fn new(id: u64, target: Target, title: String) -> Self {
        Self {
            id,
            target,
            title,
            pinned: false,
            preview: false,
            color: TabColor::None,
            designer: nightdb_core::query_designer::QueryDesignerState::default(),
            sub_tab: DesignerSubTab::Columns,
            column_filter: String::new(),
            canvas_pan: egui::Vec2::ZERO,
            zoom: 1.0,
            split_ratio: 0.54,
            show_add_table_popup: false,
            add_table_search: String::new(),
            editing_alias_table: None,
            alias_draft: String::new(),
            editing_reference: None,
            drag_column: None,
            results: Vec::new(),
            active_result: 0,
            messages: Vec::new(),
            running: None,
            generation: 0,
        }
    }

    pub fn generated_sql(&self) -> String {
        nightdb_core::query_designer::generate_sql(&self.designer, self.target.kind)
    }
}

pub struct ErDiagramTab {
    pub id: u64,
    pub target: Target,
    pub title: String,
    pub pinned: bool,
    pub preview: bool,
    pub color: TabColor,
    pub diagram: nightdb_core::er_diagram::ErDiagram,
    pub canvas_pan: egui::Vec2,
    pub zoom: f32,
    pub fit_pending: bool,
}

impl ErDiagramTab {
    pub fn new(
        id: u64,
        target: Target,
        title: String,
        schema: &DatabaseSchema,
    ) -> Self {
        Self {
            id,
            target,
            title,
            pinned: false,
            preview: false,
            color: TabColor::None,
            diagram: nightdb_core::er_diagram::ErDiagram::from_schema(schema, None),
            canvas_pan: egui::Vec2::ZERO,
            zoom: 1.0,
            fit_pending: true,
        }
    }
}

pub struct McpTab {
    pub id: u64,
    pub title: String,
    pub pinned: bool,
    pub preview: bool,
    pub color: TabColor,
}

pub enum WorkspaceTab {
    Table(Box<TableTab>),
    Query(Box<QueryTab>),
    QueryDesigner(Box<QueryDesignerTab>),
    ErDiagram(Box<ErDiagramTab>),
    Mcp(Box<McpTab>),
}

impl WorkspaceTab {
    pub fn id(&self) -> u64 {
        match self {
            WorkspaceTab::Table(t) => t.id,
            WorkspaceTab::Query(q) => q.id,
            WorkspaceTab::QueryDesigner(d) => d.id,
            WorkspaceTab::ErDiagram(e) => e.id,
            WorkspaceTab::Mcp(m) => m.id,
        }
    }

    pub fn session_key(&self) -> Option<&SessionKey> {
        match self {
            WorkspaceTab::Table(t) => Some(&t.target.key),
            WorkspaceTab::Query(q) => Some(&q.target.key),
            WorkspaceTab::QueryDesigner(d) => Some(&d.target.key),
            WorkspaceTab::ErDiagram(e) => Some(&e.target.key),
            WorkspaceTab::Mcp(_) => None,
        }
    }

    pub fn title(&self) -> String {
        match self {
            WorkspaceTab::Table(t) => t.table.name.clone(),
            WorkspaceTab::Query(q) => q.title.clone(),
            WorkspaceTab::QueryDesigner(d) => d.title.clone(),
            WorkspaceTab::ErDiagram(e) => e.title.clone(),
            WorkspaceTab::Mcp(m) => m.title.clone(),
        }
    }

    pub fn target(&self) -> Option<&Target> {
        match self {
            WorkspaceTab::Table(t) => Some(&t.target),
            WorkspaceTab::Query(q) => Some(&q.target),
            WorkspaceTab::QueryDesigner(d) => Some(&d.target),
            WorkspaceTab::ErDiagram(e) => Some(&e.target),
            WorkspaceTab::Mcp(_) => None,
        }
    }

    pub fn pinned(&self) -> bool {
        match self {
            WorkspaceTab::Table(t) => t.pinned,
            WorkspaceTab::Query(q) => q.pinned,
            WorkspaceTab::QueryDesigner(d) => d.pinned,
            WorkspaceTab::ErDiagram(e) => e.pinned,
            WorkspaceTab::Mcp(m) => m.pinned,
        }
    }

    pub fn set_pinned(&mut self, pinned: bool) {
        match self {
            WorkspaceTab::Table(t) => {
                t.pinned = pinned;
                if pinned {
                    t.preview = false;
                }
            }
            WorkspaceTab::Query(q) => {
                q.pinned = pinned;
                if pinned {
                    q.preview = false;
                }
            }
            WorkspaceTab::QueryDesigner(d) => {
                d.pinned = pinned;
                if pinned {
                    d.preview = false;
                }
            }
            WorkspaceTab::ErDiagram(e) => {
                e.pinned = pinned;
                if pinned {
                    e.preview = false;
                }
            }
            WorkspaceTab::Mcp(m) => {
                m.pinned = pinned;
                if pinned {
                    m.preview = false;
                }
            }
        }
    }

    pub fn preview(&self) -> bool {
        match self {
            WorkspaceTab::Table(t) => t.preview,
            WorkspaceTab::Query(q) => q.preview,
            WorkspaceTab::QueryDesigner(d) => d.preview,
            WorkspaceTab::ErDiagram(e) => e.preview,
            WorkspaceTab::Mcp(m) => m.preview,
        }
    }

    pub fn set_preview(&mut self, preview: bool) {
        match self {
            WorkspaceTab::Table(t) => t.preview = preview && !t.pinned,
            WorkspaceTab::Query(q) => q.preview = preview && !q.pinned,
            WorkspaceTab::QueryDesigner(d) => d.preview = preview && !d.pinned,
            WorkspaceTab::ErDiagram(e) => e.preview = preview && !e.pinned,
            WorkspaceTab::Mcp(m) => m.preview = preview && !m.pinned,
        }
    }

    pub fn color(&self) -> TabColor {
        match self {
            WorkspaceTab::Table(t) => t.color,
            WorkspaceTab::Query(q) => q.color,
            WorkspaceTab::QueryDesigner(d) => d.color,
            WorkspaceTab::ErDiagram(e) => e.color,
            WorkspaceTab::Mcp(m) => m.color,
        }
    }

    pub fn set_color(&mut self, color: TabColor) {
        match self {
            WorkspaceTab::Table(t) => t.color = color,
            WorkspaceTab::Query(q) => q.color = color,
            WorkspaceTab::QueryDesigner(d) => d.color = color,
            WorkspaceTab::ErDiagram(e) => e.color = color,
            WorkspaceTab::Mcp(m) => m.color = color,
        }
    }

    pub fn pending_edits_count(&self) -> usize {
        match self {
            WorkspaceTab::Table(t) => t.total_change_count(),
            WorkspaceTab::Query(_)
            | WorkspaceTab::QueryDesigner(_)
            | WorkspaceTab::ErDiagram(_)
            | WorkspaceTab::Mcp(_) => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nightdb_drivers::sqlite::SqliteDriver;

    fn sample_tab() -> TableTab {
        let mut id_col = ColumnInfo::named("id", "INTEGER");
        id_col.is_primary_key = true;
        let name_col = ColumnInfo::named("name", "TEXT");
        let table = TableInfo {
            schema: None,
            name: "users".into(),
            is_view: false,
            columns: vec![id_col, name_col],
            foreign_keys: Vec::new(),
            indexes: Vec::new(),
        };
        let target = Target {
            key: SessionKey {
                conn_id: "c1".into(),
                database: String::new(),
            },
            driver: Arc::new(SqliteDriver::new(":memory:")),
            kind: DbKind::Sqlite,
            read_only: false,
        };
        let mut tab = TableTab::new(1, target, table);
        tab.rows = vec![
            vec![CellValue::Int(1), CellValue::Text("Alice".into())],
            vec![CellValue::Int(2), CellValue::Text("Bob".into())],
        ];
        tab
    }

    #[test]
    fn undo_redo_existing_cell_edit() {
        let mut tab = sample_tab();
        assert!(!tab.can_undo());
        assert!(!tab.can_redo());
        assert!(!tab.undo());
        assert!(!tab.redo());

        // No-op edit returns None.
        assert!(tab.set_value_recorded(0, 1, CellValue::Text("Alice".into())).is_none());

        let d1 = tab
            .set_value_recorded(0, 1, CellValue::Text("Alicia".into()))
            .expect("first edit delta");
        tab.record_undo(d1);
        assert_eq!(tab.value(0, 1), &CellValue::Text("Alicia".into()));
        assert!(tab.can_undo());
        assert!(!tab.can_redo());

        let d2 = tab
            .set_value_recorded(0, 1, CellValue::Text("Alice".into()))
            .expect("revert-to-original delta");
        tab.record_undo(d2);
        assert_eq!(tab.value(0, 1), &CellValue::Text("Alice".into()));
        assert!(!tab.has_changes());

        assert!(tab.undo());
        assert_eq!(tab.value(0, 1), &CellValue::Text("Alicia".into()));
        assert!(tab.can_redo());

        assert!(tab.undo());
        assert_eq!(tab.value(0, 1), &CellValue::Text("Alice".into()));
        assert!(!tab.can_undo());

        assert!(tab.redo());
        assert_eq!(tab.value(0, 1), &CellValue::Text("Alicia".into()));

        // New edit clears redo stack.
        let d3 = tab
            .set_value_recorded(0, 1, CellValue::Text("Eve".into()))
            .expect("new edit");
        tab.record_undo(d3);
        assert!(!tab.can_redo());
        assert_eq!(tab.value(0, 1), &CellValue::Text("Eve".into()));
    }

    #[test]
    fn undo_redo_inserted_row_and_delete_inserted() {
        let mut tab = sample_tab();
        let new_row = vec![None, Some(CellValue::Text("Charlie".into()))];
        tab.inserted.insert(0, new_row.clone());
        tab.record_undo(ChangeDelta::InsertRow {
            row: 0,
            values: new_row,
        });
        assert_eq!(tab.inserted.len(), 1);
        assert_eq!(tab.value(0, 1), &CellValue::Text("Charlie".into()));

        let edit_inserted = tab
            .set_value_recorded(0, 1, CellValue::Text("Chuck".into()))
            .expect("edit inserted");
        tab.record_undo(edit_inserted);
        assert_eq!(tab.value(0, 1), &CellValue::Text("Chuck".into()));

        let removed = tab.inserted.remove(0);
        tab.record_undo(ChangeDelta::DeleteInserted {
            row: 0,
            values: removed,
        });
        assert!(tab.inserted.is_empty());

        // Undo delete -> restored with "Chuck"
        assert!(tab.undo());
        assert_eq!(tab.inserted.len(), 1);
        assert_eq!(tab.value(0, 1), &CellValue::Text("Chuck".into()));

        // Undo edit -> "Charlie"
        assert!(tab.undo());
        assert_eq!(tab.value(0, 1), &CellValue::Text("Charlie".into()));

        // Undo insert -> empty
        assert!(tab.undo());
        assert!(tab.inserted.is_empty());

        // Redo all 3
        assert!(tab.redo());
        assert_eq!(tab.value(0, 1), &CellValue::Text("Charlie".into()));
        assert!(tab.redo());
        assert_eq!(tab.value(0, 1), &CellValue::Text("Chuck".into()));
        assert!(tab.redo());
        assert!(tab.inserted.is_empty());
    }

    #[test]
    fn undo_redo_toggle_deleted_row() {
        let mut tab = sample_tab();
        tab.deleted.insert(1);
        tab.record_undo(ChangeDelta::ToggleDeleted {
            row: 1,
            was_deleted: false,
        });
        assert!(tab.deleted.contains(&1));

        assert!(tab.undo());
        assert!(!tab.deleted.contains(&1));

        assert!(tab.redo());
        assert!(tab.deleted.contains(&1));

        // Now undelete row 1
        tab.deleted.remove(&1);
        tab.record_undo(ChangeDelta::ToggleDeleted {
            row: 1,
            was_deleted: true,
        });
        assert!(!tab.deleted.contains(&1));

        assert!(tab.undo());
        assert!(tab.deleted.contains(&1));
        assert!(tab.redo());
        assert!(!tab.deleted.contains(&1));
    }

    #[test]
    fn undo_redo_batch() {
        let mut tab = sample_tab();
        let row_vals = vec![None, Some(CellValue::Text("New".into()))];
        tab.inserted.insert(0, row_vals.clone());
        let d_insert = ChangeDelta::InsertRow {
            row: 0,
            values: row_vals,
        };
        // Display row 1 is now existing row 0 ("Alice")
        let d_edit = tab
            .set_value_recorded(1, 1, CellValue::Text("Alice2".into()))
            .expect("edit existing");
        tab.deleted.insert(1);
        let d_del = ChangeDelta::ToggleDeleted {
            row: 1,
            was_deleted: false,
        };
        tab.record_undo(ChangeDelta::Batch(vec![d_insert, d_edit, d_del]));

        assert_eq!(tab.inserted.len(), 1);
        assert_eq!(tab.value(1, 1), &CellValue::Text("Alice2".into()));
        assert!(tab.deleted.contains(&1));

        assert!(tab.undo());
        assert!(tab.inserted.is_empty());
        assert_eq!(tab.value(0, 1), &CellValue::Text("Alice".into()));
        assert!(!tab.deleted.contains(&1));
        assert!(!tab.has_changes());

        assert!(tab.redo());
        assert_eq!(tab.inserted.len(), 1);
        assert_eq!(tab.value(1, 1), &CellValue::Text("Alice2".into()));
        assert!(tab.deleted.contains(&1));
    }

    #[test]
    fn discard_changes_clears_undo_and_redo() {
        let mut tab = sample_tab();
        let d1 = tab
            .set_value_recorded(0, 1, CellValue::Text("X".into()))
            .unwrap();
        tab.record_undo(d1);
        let d2 = tab
            .set_value_recorded(0, 1, CellValue::Text("Y".into()))
            .unwrap();
        tab.record_undo(d2);
        assert!(tab.undo());
        assert!(tab.can_undo());
        assert!(tab.can_redo());

        tab.discard_changes();
        assert!(!tab.can_undo());
        assert!(!tab.can_redo());
        assert!(!tab.has_changes());
        assert_eq!(tab.value(0, 1), &CellValue::Text("Alice".into()));
    }
}
