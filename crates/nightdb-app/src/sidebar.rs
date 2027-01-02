//! Object explorer: connections → databases → tables, views, routines, triggers.
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use egui::text::{CCursor, CCursorRange, LayoutJob, TextFormat};
use egui::{
    Align2, FontId, Key, Modifiers, Rect, RichText, Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};
use nightdb_core::model::{ConnectionConfig, DatabaseSchema, DbKind, RoutineInfo, RoutineKind, TableInfo};
use nightdb_core::search::{
    Hit, ObjectKind, ObjectRef, SearchQuery, SearchScope, fuzzy_match_query, search_schema,
};

use crate::catalog::CatalogCache;
use crate::fonts::semibold;
use crate::settings::{ConnectionGroupBy, ConnectionSortBy, ConnectionViewSettings};
use crate::state::{Session, SessionKey, SessionStatus};
use crate::theme::{FILTER_ACTIVE, Palette, Radius, Space, TabColor, TextSize};
use crate::widgets::{self, Icon, Pointer as _};

const ROW_H: f32 = 24.0;
const HEADER_H: f32 = 24.0;
const INDENT: f32 = 14.0;
/// Matching columns listed under a table before the rest is folded away.
const COLUMN_HITS: usize = 8;

pub enum SidebarAction {
    Connect(SessionKey),
    Disconnect(String),
    Refresh(SessionKey),
    IndexCatalog(String),
    NewConnection,
    EditConnection(String),
    DuplicateConnection(String),
    DeleteConnection(String),
    TogglePin(String),
    ToggleReadOnly(String),
    SetColor(String, u8),
    SetGroup(String, String),
    SetEnvironment(String, String),
    OpenOrganizer,
    PromptNewGroupFor(String),
    PromptNewGroup,
    PromptRenameGroup(String),
    NewConnectionInGroup(String),
    ToggleGroupPin(String),
    SetGroupColor(String, u8),
    SetGroupReadOnly(String, bool),
    DeleteGroup(String),
    ConnectGroup(String),
    DisconnectGroup(String),
    ConnectSubGroup(String, DbKind),
    DisconnectSubGroup(String, DbKind),
    ConnectIds(Vec<String>),
    DisconnectIds(Vec<String>),
    MoveConnection(String, i32),
    MoveConnectionToGroup { id: String, group: String },
    MoveConnectionRelative { id: String, target_id: String, after: bool },
    ReorderGroup { group: String, target_group: String, after: bool },
    MoveGroupDelta(String, i32),
    ReorderEngine { kind: DbKind, target_kind: DbKind, after: bool },
    ConnectAll,
    DisconnectAll,
    ExportConnections,
    ImportConnections,
    SettingsChanged,
    NewQuery(SessionKey),
    NewQueryDesigner(SessionKey),
    OpenErDiagram(SessionKey),
    DesignTable(SessionKey, TableInfo),
    AddToQueryDesigner(SessionKey, TableInfo),
    OpenTable(SessionKey, TableInfo),
    OpenTablePermanent(SessionKey, TableInfo),
    OpenTableNewTab(SessionKey, TableInfo),
    /// Open the table data with one column highlighted.
    OpenColumn(SessionKey, TableInfo, String),
    OpenStructure(SessionKey, TableInfo),
    OpenDdl(SessionKey, TableInfo),
    OpenRoutine(SessionKey, RoutineInfo),
    CopyCollections(SessionKey, Vec<String>, Vec<String>),
    CopyDatabase(SessionKey),
    ExportDatabases(Vec<SessionKey>),
    ImportDatabases(SessionKey),
    ImportIntoDatabase(SessionKey),
    PasteCollections(SessionKey),
    CreateMongoDatabase(SessionKey),
    CreateMongoCollection(SessionKey),
    RenameMongoDatabase(SessionKey),
    RenameMongoCollection(SessionKey, String),
    ClearMongoCollections(SessionKey, Vec<String>),
    DropMongoCollections(SessionKey, Vec<String>),
    DropMongoDatabase(Vec<SessionKey>),
    // SQL & cross-engine database / object management
    CreateDatabase(SessionKey),
    DatabaseSettings(SessionKey),
    RenameDatabase(SessionKey),
    DropDatabase(Vec<SessionKey>),
    OpenDbTools(SessionKey, crate::db_admin_dialog::DbToolsTab),
    CreateTable(SessionKey),
    RenameTable(SessionKey, TableInfo),
    DuplicateTable(SessionKey, TableInfo),
    BackupTable(SessionKey, TableInfo),
    BackupMongoCollection(SessionKey, String),
    TruncateTable(SessionKey, TableInfo),
    DropTable(SessionKey, TableInfo),
    DropTables(SessionKey, Vec<TableInfo>),
    DropRoutine(SessionKey, RoutineInfo),
    CreateIndex(SessionKey, TableInfo),
    GenerateSampleData(SessionKey, TableInfo),
    GenerateTableSql(SessionKey, TableInfo, SqlTemplateKind),
    ToggleObjectsSideBySide,
    HideConnectionsPanel,
    HideObjectsPanel,
    ShowConnectionsPanel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SqlTemplateKind {
    Select,
    Insert,
    Update,
    Delete,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Group {
    Tables,
    Views,
    Procedures,
    Functions,
    Triggers,
}

impl Group {
    const ALL: [Group; 5] = [
        Group::Tables,
        Group::Views,
        Group::Procedures,
        Group::Functions,
        Group::Triggers,
    ];

    fn label(self) -> &'static str {
        match self {
            Group::Tables => "Tables",
            Group::Views => "Views",
            Group::Procedures => "Procedures",
            Group::Functions => "Functions",
            Group::Triggers => "Triggers",
        }
    }
}

pub struct SidebarState {
    /// Search input for the bottom Objects pane (tables, views, columns, routines).
    pub search: String,
    /// Search input for the top Connections & Databases pane.
    pub conn_search: String,
    /// Connections and databases whose children are shown.
    expanded: HashSet<SessionKey>,
    /// Selected connection or database whose objects are shown in the bottom pane.
    pub selected_source: Option<SessionKey>,
    /// Fraction of sidebar height given to the top Connections pane.
    split_ratio: f32,
    /// Whether the top Connections pane is expanded.
    pub connections_open: bool,
    /// Whether the bottom Objects pane (tables, views, functions) is expanded.
    pub objects_open: bool,
    /// Groups collapsed or expanded against their default.
    toggled: HashSet<(SessionKey, Group)>,
    open_tables: HashSet<(SessionKey, String)>,
    pub focus_search: bool,
    scope: SearchScope,
    cache: Option<SearchCache>,
    /// Keyboard cursor: index among the openable search results.
    selected: usize,
    /// Groups collapsed while searching; forgotten when the query changes.
    search_collapsed: HashSet<(SessionKey, Group)>,
    /// Connections collapsed while searching in the Connections pane; forgotten when the query changes.
    conn_search_collapsed: HashSet<SessionKey>,
    /// Connection groups/subgroups collapsed while searching; forgotten when the query changes.
    conn_group_search_collapsed: HashSet<String>,
    last_conn_search: String,
    scroll_to_selected: bool,
    pub selected_tables: HashSet<(SessionKey, String)>,
    /// Where a Shift+click range of tables starts.
    pub last_table_anchor: Option<(SessionKey, String)>,
    pub selected_databases: HashSet<SessionKey>,
    pub last_database_anchor: Option<SessionKey>,
    pub sidebar_focused: bool,
    drag: Option<SidebarDrag>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum SidebarDrag {
    Connection(String),
    Group(String),
    Engine(DbKind),
}

#[derive(Clone, Debug)]
enum DropTarget {
    IntoGroup {
        group: String,
        rect: Rect,
    },
    ConnectionSlot {
        target_id: String,
        after: bool,
        line_y: f32,
        left: f32,
        right: f32,
    },
    GroupSlot {
        target_group: String,
        after: bool,
        line_y: f32,
        left: f32,
        right: f32,
    },
    EngineSlot {
        target_kind: DbKind,
        after: bool,
        line_y: f32,
        left: f32,
        right: f32,
    },
}

impl Default for SidebarState {
    fn default() -> Self {
        Self {
            search: String::new(),
            conn_search: String::new(),
            expanded: HashSet::new(),
            selected_source: None,
            split_ratio: 0.42,
            connections_open: true,
            objects_open: true,
            toggled: HashSet::new(),
            open_tables: HashSet::new(),
            focus_search: false,
            scope: SearchScope {
                columns: false,
                ..SearchScope::default()
            },
            cache: None,
            selected: 0,
            search_collapsed: HashSet::new(),
            conn_search_collapsed: HashSet::new(),
            conn_group_search_collapsed: HashSet::new(),
            last_conn_search: String::new(),
            scroll_to_selected: false,
            selected_tables: HashSet::new(),
            last_table_anchor: None,
            selected_databases: HashSet::new(),
            last_database_anchor: None,
            sidebar_focused: false,
            drag: None,
        }
    }
}

/// Results are computed only when the query, the scope or a schema changes.
struct SearchCache {
    query: String,
    scope: SearchScope,
    sources: Sources,
    hits: HashMap<SessionKey, Vec<Arc<Hit>>>,
}

impl SidebarState {
    pub fn expand(&mut self, key: SessionKey) {
        self.expanded.insert(key.clone());
        self.selected_source = Some(key);
    }

    pub fn expanded_keys(&self) -> Vec<SessionKey> {
        self.expanded.iter().cloned().collect()
    }

    pub fn set_expanded_keys(&mut self, keys: Vec<SessionKey>) {
        self.expanded = keys.into_iter().collect();
    }

    pub fn scope(&self) -> SearchScope {
        self.scope
    }

    pub fn set_scope(&mut self, scope: SearchScope) {
        self.scope = scope;
    }

    pub fn split_ratio(&self) -> f32 {
        self.split_ratio
    }

    pub fn set_split_ratio(&mut self, ratio: f32) {
        self.split_ratio = ratio.clamp(0.15, 0.85);
    }
}

/// One visible line of the tree; only rows on screen are painted.
enum Row {
    ConnGroup {
        name: String,
        dim: ConnectionGroupBy,
        kind: Option<DbKind>,
        count: usize,
        connected: usize,
        open: bool,
    },
    ConnSubGroup {
        path_key: String,
        parent_group: String,
        label: String,
        dim: ConnectionGroupBy,
        kind: Option<DbKind>,
        depth: usize,
        conn_ids: Vec<String>,
        count: usize,
        connected: usize,
        open: bool,
    },
    Connection(usize, usize, Vec<usize>),
    Database(SessionKey, usize, Vec<usize>),
    Status(SessionKey, usize),
    Group(SessionKey, Group, usize, bool, usize),
    Table(SessionKey, usize, usize, Option<Arc<Hit>>),
    /// Column of a table: session, table, column, depth.
    Column(SessionKey, usize, usize, usize, Option<Arc<Hit>>),
    /// Folded column matches: session, table, how many, depth.
    More(SessionKey, usize, usize, usize),
    Routine(SessionKey, usize, usize, Option<Arc<Hit>>),
    /// Matching line of a routine's source.
    Code(Arc<Hit>, usize),
}

impl Row {
    fn is_result(&self) -> bool {
        matches!(self, Row::Table(..) | Row::Column(..) | Row::Routine(..))
    }
}

fn table_key(t: &TableInfo) -> String {
    t.display_name()
}

#[allow(clippy::too_many_arguments)]
fn schema_for<'a>(
    key: &SessionKey,
    sessions: &'a HashMap<SessionKey, Session>,
    catalog: &'a CatalogCache,
) -> Option<&'a DatabaseSchema> {
    sessions
        .get(key)
        .filter(|s| matches!(s.status, SessionStatus::Ready))
        .map(|s| s.schema.as_ref())
        .or_else(|| catalog.schema_for(key).map(|s| s.as_ref()))
}

fn schema_rows(
    rows: &mut Vec<Row>,
    state: &SidebarState,
    key: &SessionKey,
    schema: &DatabaseSchema,
    depth: usize,
) {
    for group in Group::ALL {
        let routine_kind = match group {
            Group::Procedures => Some(RoutineKind::Procedure),
            Group::Functions => Some(RoutineKind::Function),
            Group::Triggers => Some(RoutineKind::Trigger),
            _ => None,
        };
        let items: Vec<usize> = match routine_kind {
            Some(kind) => (0..schema.routines.len())
                .filter(|&i| schema.routines[i].kind == kind)
                .collect(),
            None => (0..schema.tables.len())
                .filter(|&i| schema.tables[i].is_view == (group == Group::Views))
                .collect(),
        };
        if items.is_empty() {
            continue;
        }
        let open_by_default = matches!(group, Group::Tables | Group::Views);
        let open = open_by_default != state.toggled.contains(&(key.clone(), group));
        rows.push(Row::Group(key.clone(), group, items.len(), open, depth));
        if !open {
            continue;
        }
        for i in items {
            if routine_kind.is_some() {
                rows.push(Row::Routine(key.clone(), i, depth + 1, None));
                continue;
            }
            rows.push(Row::Table(key.clone(), i, depth + 1, None));
            let table = &schema.tables[i];
            if state.open_tables.contains(&(key.clone(), table_key(table))) {
                for c in 0..table.columns.len() {
                    rows.push(Row::Column(key.clone(), i, c, depth + 2, None));
                }
            }
        }
    }
}

pub type Sources = Vec<(SessionKey, Arc<DatabaseSchema>)>;

/// Loaded and cached schemas in tree order, plus how many connections and databases are not loaded.
pub fn search_sources(
    connections: &[ConnectionConfig],
    sessions: &HashMap<SessionKey, Session>,
    catalog: &CatalogCache,
) -> (Sources, usize, usize) {
    let mut sources = Vec::new();
    let (mut closed, mut unloaded) = (0, 0);
    let ready = |key: &SessionKey| {
        sessions
            .get(key)
            .filter(|s| matches!(s.status, SessionStatus::Ready))
    };
    for config in connections {
        let key = |database: &str| SessionKey {
            conn_id: config.id.clone(),
            database: database.to_string(),
        };
        let default = key("");
        if let Some(session) = ready(&default) {
            // The default session reads the configured database; list it only once.
            let duplicate = !config.database.is_empty()
                && !session.databases.is_empty()
                && (ready(&key(&config.database)).is_some()
                    || catalog.schema_for(&key(&config.database)).is_some());
            if !duplicate {
                sources.push((default, session.schema.clone()));
            }
            for database in &session.databases {
                let db_key = key(database);
                if let Some(s) = ready(&db_key) {
                    sources.push((db_key, s.schema.clone()));
                } else if let Some(s) = catalog.schema_for(&db_key) {
                    sources.push((db_key, s.clone()));
                } else if *database != config.database {
                    unloaded += 1;
                }
            }
        } else {
            let cached_dbs = catalog.databases_for(&config.id).unwrap_or(&[]);
            let mut any_cached = false;
            let duplicate = !config.database.is_empty()
                && cached_dbs.iter().any(|d| d == &config.database)
                && catalog.schema_for(&key(&config.database)).is_some();
            if !duplicate && let Some(s) = catalog.schema_for(&default) {
                sources.push((default, s.clone()));
                any_cached = true;
            }
            for database in cached_dbs {
                let db_key = key(database);
                if let Some(s) = catalog.schema_for(&db_key) {
                    sources.push((db_key, s.clone()));
                    any_cached = true;
                } else if *database != config.database {
                    unloaded += 1;
                }
            }
            if !any_cached && cached_dbs.is_empty() {
                closed += 1;
            }
        }
    }
    (sources, closed, unloaded)
}

impl SidebarState {
    /// Run the search again if anything it depends on has changed.
    /// Returns true when the query or scope did, so the cursor should move to the best hit.
    fn refresh_search(&mut self, sources: Sources) -> bool {
        let query = self.search.trim();
        let same_input = self
            .cache
            .as_ref()
            .is_some_and(|c| c.query == query && c.scope == self.scope);
        let same_data = self.cache.as_ref().is_some_and(|c| {
            c.sources.len() == sources.len()
                && c.sources
                    .iter()
                    .zip(&sources)
                    .all(|(a, b)| a.0 == b.0 && Arc::ptr_eq(&a.1, &b.1))
        });
        if same_input && same_data {
            return false;
        }
        let parsed = SearchQuery::parse(query);
        let hits = sources
            .iter()
            .map(|(key, schema)| {
                let hits = search_schema(schema, &parsed, self.scope);
                (key.clone(), hits.into_iter().map(Arc::new).collect())
            })
            .collect();
        self.cache = Some(SearchCache {
            query: query.to_string(),
            scope: self.scope,
            sources,
            hits,
        });
        !same_input
    }
}

fn group_of(kind: ObjectKind) -> Group {
    match kind {
        ObjectKind::Table => Group::Tables,
        ObjectKind::View => Group::Views,
        ObjectKind::Procedure => Group::Procedures,
        ObjectKind::Function => Group::Functions,
        ObjectKind::Trigger => Group::Triggers,
    }
}

/// The matching part of the selected source's object tree. Also returns the row of the best result.
fn search_rows(state: &SidebarState) -> (Vec<Row>, Option<usize>) {
    let mut rows = Vec::new();
    let mut best: Option<(i32, usize)> = None;
    let Some(cache) = &state.cache else {
        return (rows, None);
    };
    for (key, schema) in &cache.sources {
        let Some(hits) = cache.hits.get(key).filter(|h| !h.is_empty()) else {
            continue;
        };
        for group in Group::ALL {
            let members: Vec<&Arc<Hit>> =
                hits.iter().filter(|h| group_of(h.kind) == group).collect();
            if members.is_empty() {
                continue;
            }
            let open = !state.search_collapsed.contains(&(key.clone(), group));
            rows.push(Row::Group(key.clone(), group, members.len(), open, 0));
            if !open {
                continue;
            }
            for hit in members {
                let better = best.is_none_or(|(score, _)| hit.score > score);
                let first = rows.len();
                match hit.object {
                    ObjectRef::Routine(r) => {
                        rows.push(Row::Routine(key.clone(), r, 1, Some(hit.clone())));
                        if hit.code.is_some() {
                            rows.push(Row::Code(hit.clone(), 2));
                        }
                    }
                    ObjectRef::Table(t) => {
                        let Some(table) = schema.tables.get(t) else {
                            continue;
                        };
                        rows.push(Row::Table(key.clone(), t, 1, Some(hit.clone())));
                        let open = state
                            .open_tables
                            .contains(&(key.clone(), table_key(table)));
                        let columns: Vec<usize> = if open {
                            (0..table.columns.len()).collect()
                        } else {
                            hit.columns.iter().take(COLUMN_HITS).map(|c| c.column).collect()
                        };
                        for c in columns {
                            let hit = Some(hit.clone());
                            rows.push(Row::Column(key.clone(), t, c, 2, hit));
                        }
                        if !open && hit.columns.len() > COLUMN_HITS {
                            let rest = hit.columns.len() - COLUMN_HITS;
                            rows.push(Row::More(key.clone(), t, rest, 2));
                        }
                    }
                }
                if better {
                    // A table found only through its columns starts at the first of them.
                    let through_column = (hit.marks.is_empty() || hit.column_first)
                        && matches!(rows.get(first + 1), Some(Row::Column(..)));
                    best = Some((hit.score, first + usize::from(through_column)));
                }
            }
        }
    }
    (rows, best.map(|(_, row)| row))
}

/// "3 tables · 1 view · 4 columns"
fn summary(cache: &SearchCache) -> String {
    let mut counts = [0usize; 6];
    for hit in cache.hits.values().flatten() {
        counts[group_of(hit.kind) as usize] += 1;
        counts[5] += hit.columns.len();
    }
    ["table", "view", "procedure", "function", "trigger", "column"]
        .iter()
        .zip(counts)
        .filter(|(_, n)| *n > 0)
        .map(|(name, n)| plural(n, name))
        .collect::<Vec<_>>()
        .join(" · ")
}

fn plural(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

fn conn_search_id() -> egui::Id {
    egui::Id::unique("connections-search")
}

fn search_id() -> egui::Id {
    egui::Id::unique("explorer-search")
}

/// Reusable search field with icon, clear button, and optional focus trigger.
fn search_field(
    ui: &mut Ui,
    id: egui::Id,
    text: &mut String,
    hint: &str,
    focus: Option<&mut bool>,
) {
    let p = Palette::of(ui);
    let focused = ui.memory(|m| m.has_focus(id));
    let active = !text.trim().is_empty();
    let (rect, frame) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
    let stroke = if active {
        Stroke::new(1.5, FILTER_ACTIVE)
    } else if focused {
        Stroke::new(1.5, p.accent)
    } else {
        Stroke::new(1.0, p.border)
    };
    ui.painter()
        .rect(rect, Radius::MD, p.bg, stroke, StrokeKind::Inside);
    let icon = Rect::from_center_size(pos2(rect.left() + 15.0, rect.center().y), vec2(14.0, 14.0));
    let tint = if active {
        FILTER_ACTIVE
    } else if focused {
        p.accent
    } else {
        p.text_dim
    };
    widgets::paint_icon(ui.painter(), icon, Icon::Search, tint);

    let input = Rect::from_min_max(
        pos2(rect.left() + 28.0, rect.top() + 4.0),
        pos2(rect.right() - 28.0, rect.bottom() - 4.0),
    );
    let response = ui.put(
        input,
        egui::TextEdit::singleline(text)
            .id(id)
            .frame(egui::Frame::NONE)
            .hint_text(hint)
            .desired_width(input.width()),
    );
    if frame.clicked() {
        response.request_focus();
    }
    if !text.is_empty() {
        let clear = Rect::from_center_size(
            pos2(rect.right() - 15.0, rect.center().y),
            vec2(20.0, 20.0),
        );
        let button = ui.interact(clear, id.with("clear"), Sense::click());
        button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Clear search"));
        if button.hovered() {
            ui.painter().rect_filled(clear, Radius::SM, p.hover);
        }
        widgets::paint_icon(ui.painter(), clear, Icon::Close, p.text_dim);
        if button.on_hover_text("Clear (Esc)").pointer().clicked() {
            text.clear();
            response.request_focus();
        }
    }
    if let Some(focus) = focus
        && std::mem::take(focus)
    {
        response.request_focus();
        // Select what is there, so typing starts a new search.
        let mut edit = egui::text_edit::TextEditState::load(ui.ctx(), id).unwrap_or_default();
        edit.cursor.set_char_range(Some(CCursorRange::two(
            CCursor::new(0),
            CCursor::new(text.chars().count()),
        )));
        edit.store(ui.ctx(), id);
    }
    // Escape drops focus before the field sees it.
    if response.lost_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
        text.clear();
    }
}

pub const SYNTAX: &str = "\
space = and · comma = or
foo   contains, or word initials (custrev → customer_revenue)
^foo  starts with     foo$  ends with     =foo  exact
\"a b\"  literal text     -foo  exclude
table.column   a column inside a table
c:  column names     type:  column type
t:  tables   v:  views   p:  procedures
f:  functions   tr:  triggers
Ctrl+Shift+F focus · ↑ ↓ choose · Enter open · Esc clear";

fn scope_chips(ui: &mut Ui, scope: &mut SearchScope) {
    let p = Palette::of(ui);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = Space::XS;
        let mut next = *scope;
        for (label, hint, on) in [
            ("Names", "Tables, views, routines and triggers", &mut next.names),
            ("Columns", "Column names", &mut next.columns),
            ("Code", "Source of routines and triggers", &mut next.code),
        ] {
            let selected = *on;
            let color = if selected { p.accent } else { p.text_dim };
            let galley = ui.painter().layout_no_wrap(
                label.to_string(),
                FontId::proportional(TextSize::XS),
                color,
            );
            let size = vec2(galley.size().x + 16.0, 20.0);
            let (rect, response) = ui.allocate_exact_size(size, Sense::click());
            response.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::CheckBox, true, selected, label)
            });
            let (fill, stroke) = if selected {
                (p.selected, p.accent.gamma_multiply(0.6))
            } else if response.hovered() {
                (p.hover, p.border)
            } else {
                (egui::Color32::TRANSPARENT, p.border)
            };
            ui.painter().rect(
                rect,
                Radius::LG,
                fill,
                Stroke::new(1.0, stroke),
                StrokeKind::Inside,
            );
            ui.painter()
                .galley(rect.center() - galley.size() / 2.0, galley, color);
            if response.on_hover_text(hint).pointer().clicked() {
                *on = !*on;
            }
        }
        // Searching nothing is never what was meant.
        if next.names || next.columns || next.code {
            *scope = next;
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            widgets::icon_button(ui, Icon::Info, "").on_hover_text(SYNTAX);
        });
    });
}

/// Label with the matched characters picked out.
pub fn marked(label: &str, marks: &[usize], font: FontId, p: &Palette) -> LayoutJob {
    let mut job = LayoutJob::default();
    let plain = TextFormat::simple(font.clone(), p.text);
    let mut hit = TextFormat::simple(semibold(font.size), p.accent);
    hit.background = p.accent.gamma_multiply(0.14);
    let mut run = String::new();
    let mut run_marked = false;
    for (i, c) in label.chars().enumerate() {
        let is_marked = marks.binary_search(&i).is_ok();
        if is_marked != run_marked && !run.is_empty() {
            let format = if run_marked { &hit } else { &plain };
            job.append(&std::mem::take(&mut run), 0.0, format.clone());
        }
        run_marked = is_marked;
        run.push(c);
    }
    job.append(&run, 0.0, if run_marked { hit } else { plain });
    job
}

/// What opening a result does.
fn open_row(
    row: &Row,
    sessions: &HashMap<SessionKey, Session>,
    catalog: &CatalogCache,
) -> Option<SidebarAction> {
    Some(match row {
        Row::Table(key, t, ..) => {
            SidebarAction::OpenTable(key.clone(), schema_for(key, sessions, catalog)?.tables.get(*t)?.clone())
        }
        Row::Column(key, t, c, ..) => {
            let table = schema_for(key, sessions, catalog)?.tables.get(*t)?;
            let column = table.columns.get(*c)?.name.clone();
            SidebarAction::OpenColumn(key.clone(), table.clone(), column)
        }
        Row::Routine(key, r, ..) => {
            SidebarAction::OpenRoutine(key.clone(), schema_for(key, sessions, catalog)?.routines.get(*r)?.clone())
        }
        _ => return None,
    })
}

struct Line {
    rect: Rect,
    response: egui::Response,
}

impl Line {
    /// Allocate one row and paint chevron, icon, label and trailing text.
    #[allow(clippy::too_many_arguments)]
    fn show(
        ui: &mut Ui,
        depth: usize,
        chevron: Option<bool>,
        icon: Option<(Icon, egui::Color32)>,
        label: &str,
        trailing: &str,
        strong: bool,
        selected: bool,
        marks: &[usize],
    ) -> Self {
        Self::show_with_accent(
            ui, depth, chevron, icon, label, trailing, strong, selected, marks, None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn show_with_accent(
        ui: &mut Ui,
        depth: usize,
        chevron: Option<bool>,
        icon: Option<(Icon, egui::Color32)>,
        label: &str,
        trailing: &str,
        strong: bool,
        selected: bool,
        marks: &[usize],
        accent_color: Option<egui::Color32>,
    ) -> Self {
        Self::show_with_accent_and_reserve(
            ui,
            depth,
            chevron,
            icon,
            label,
            trailing,
            strong,
            selected,
            marks,
            accent_color,
            0.0,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn show_with_accent_and_reserve(
        ui: &mut Ui,
        depth: usize,
        chevron: Option<bool>,
        icon: Option<(Icon, egui::Color32)>,
        label: &str,
        trailing: &str,
        strong: bool,
        selected: bool,
        marks: &[usize],
        accent_color: Option<egui::Color32>,
        right_reserve: f32,
    ) -> Self {
        let p = Palette::of(ui);
        let (rect, response) = ui.allocate_exact_size(
            vec2(ui.available_width(), ROW_H),
            Sense::click_and_drag(),
        );
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, true, label)
        });
        if selected {
            ui.painter().rect_filled(rect, Radius::SM, p.selected);
        } else if response.hovered() {
            ui.painter().rect_filled(rect, Radius::SM, p.hover);
        }
        // Subtle tree indent guides for nested rows.
        for d in 0..depth {
            let gx = rect.left() + 2.0 + d as f32 * INDENT + 7.0;
            ui.painter().line_segment(
                [pos2(gx, rect.top()), pos2(gx, rect.bottom())],
                Stroke::new(1.0, p.border.gamma_multiply(0.5)),
            );
        }
        // Optional user-chosen connection colour: crisp 2.5px bar at this row's indent level.
        if let Some(c) = accent_color {
            let bar = Rect::from_center_size(
                pos2(rect.left() + 1.5 + depth as f32 * INDENT, rect.center().y),
                vec2(2.5, (rect.height() - 8.0).max(10.0)),
            );
            ui.painter().rect_filled(bar, 1.25, c);
        }
        let mut x = rect.left() + 2.0 + depth as f32 * INDENT;
        let cy = rect.center().y;
        if let Some(open) = chevron {
            let r = Rect::from_center_size(pos2(x + 7.0, cy), vec2(14.0, 14.0));
            let icon = if open {
                Icon::ChevronDown
            } else {
                Icon::ChevronRight
            };
            widgets::paint_icon(ui.painter(), r, icon, p.text_dim);
        }
        x += 16.0;
        if let Some((icon, color)) = icon {
            let r = Rect::from_center_size(pos2(x + 7.0, cy), vec2(14.0, 14.0));
            widgets::paint_icon(ui.painter(), r, icon, color);
            x += 20.0;
        }
        let mut right = rect.right() - 6.0 - right_reserve;
        if !trailing.is_empty() {
            let galley = ui.painter().layout_no_wrap(
                trailing.to_string(),
                FontId::proportional(TextSize::XS),
                p.text_dim,
            );
            right -= galley.size().x;
            ui.painter()
                .galley(pos2(right, cy - galley.size().y / 2.0), galley, p.text_dim);
            right -= 6.0;
        }
        let font = if strong {
            semibold(TextSize::SM)
        } else {
            FontId::proportional(TextSize::SM)
        };
        let painter = ui
            .painter()
            .with_clip_rect(Rect::from_min_max(pos2(x, rect.top()), pos2(right, rect.bottom())));
        if marks.is_empty() {
            painter.text(pos2(x, cy), Align2::LEFT_CENTER, label, font, p.text);
        } else {
            let galley = painter.layout_job(marked(label, marks, font, &p));
            painter.galley(pos2(x, cy - galley.size().y / 2.0), galley, p.text);
        }
        Self { rect, response }
    }

    fn chevron_clicked(&self, depth: usize) -> bool {
        let edge = self.rect.left() + 2.0 + depth as f32 * INDENT + 17.0;
        self.response.clicked()
            && self
                .response
                .interact_pointer_pos()
                .is_some_and(|p| p.x <= edge)
    }
}

fn paint_spinner(ui: &Ui, center: egui::Pos2, radius: f32, color: egui::Color32) {
    let t = ui.input(|i| i.time) as f32;
    ui.ctx().request_repaint();
    ui.painter()
        .circle_stroke(center, radius, Stroke::new(1.4, color.gamma_multiply(0.22)));
    let start = t * 4.5;
    let sweep = std::f32::consts::TAU * 0.68;
    let steps = 14usize;
    let pts: Vec<egui::Pos2> = (0..=steps)
        .map(|s| {
            let a = start + sweep * (s as f32 / steps as f32);
            pos2(center.x + radius * a.cos(), center.y + radius * a.sin())
        })
        .collect();
    ui.painter()
        .add(egui::Shape::line(pts, Stroke::new(1.6, color)));
}

fn status_pill_layout(ui: &Ui, status: &SessionStatus, p: &Palette) -> (egui::Galley, f32, egui::Color32, egui::Color32) {
    let (text, dot_color, text_color) = match status {
        SessionStatus::Connecting => ("Connecting", p.accent, p.accent),
        SessionStatus::Ready => ("Online", p.added, p.text_dim),
        SessionStatus::Failed(_) => ("Failed", p.deleted, p.deleted),
    };
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), FontId::proportional(TextSize::XS), text_color);
    let icon_w = 10.0;
    let width = galley.size().x + icon_w + 4.0;
    (
        Arc::try_unwrap(galley).unwrap_or_else(|g| (*g).clone()),
        width,
        dot_color,
        text_color,
    )
}

fn status_pill_reserve(ui: &Ui, status: Option<&SessionStatus>, p: &Palette) -> f32 {
    let Some(s) = status else {
        return 0.0;
    };
    let (_, w, _, _) = status_pill_layout(ui, s, p);
    w + 6.0
}

fn paint_status_pill(ui: &Ui, row_rect: Rect, status: &SessionStatus, p: &Palette) {
    let (galley, total_w, dot_color, text_color) = status_pill_layout(ui, status, p);
    let cy = row_rect.center().y;
    let left = row_rect.right() - 6.0 - total_w;
    let icon_center = pos2(left + 4.0, cy);
    match status {
        SessionStatus::Connecting => {
            paint_spinner(ui, icon_center, 3.6, dot_color);
        }
        SessionStatus::Ready | SessionStatus::Failed(_) => {
            ui.painter().circle_filled(icon_center, 2.7, dot_color);
        }
    }
    let text_x = left + 11.0;
    ui.painter().galley(
        pos2(text_x, cy - galley.size().y / 2.0),
        Arc::new(galley),
        text_color,
    );
}

fn session_rank(session: Option<&Session>) -> u8 {
    match session.map(|s| &s.status) {
        Some(SessionStatus::Ready) => 0,
        Some(SessionStatus::Connecting) => 1,
        Some(SessionStatus::Failed(_)) => 2,
        None => 3,
    }
}

fn status_label(session: Option<&Session>) -> &'static str {
    match session.map(|s| &s.status) {
        Some(SessionStatus::Ready) => "Connected",
        Some(SessionStatus::Connecting) => "Connecting",
        Some(SessionStatus::Failed(_)) => "Failed",
        None => "Disconnected",
    }
}

fn is_connected(sessions: &HashMap<SessionKey, Session>, conn_id: &str) -> bool {
    let key = SessionKey {
        conn_id: conn_id.to_string(),
        database: String::new(),
    };
    sessions
        .get(&key)
        .is_some_and(|s| matches!(s.status, SessionStatus::Ready))
}

fn existing_groups(connections: &[ConnectionConfig]) -> Vec<String> {
    let mut groups: Vec<String> = connections
        .iter()
        .map(|c| c.group.trim())
        .filter(|g| !g.is_empty())
        .map(ToString::to_string)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    groups.sort_by_key(|g| g.to_ascii_lowercase());
    groups
}

fn sorted_connection_indices(
    connections: &[ConnectionConfig],
    sessions: &HashMap<SessionKey, Session>,
    view: &ConnectionViewSettings,
) -> Vec<usize> {
    let mut indices: Vec<usize> = (0..connections.len())
        .filter(|&i| {
            let c = &connections[i];
            if view.connected_only && !is_connected(sessions, &c.id) {
                return false;
            }
            if let Some(kind) = view.engine_filter
                && c.kind != kind
            {
                return false;
            }
            true
        })
        .collect();

    indices.sort_by(|&a, &b| {
        let ca = &connections[a];
        let cb = &connections[b];
        if view.pin_favorites && ca.pinned != cb.pinned {
            return cb.pinned.cmp(&ca.pinned);
        }
        let key_a = SessionKey {
            conn_id: ca.id.clone(),
            database: String::new(),
        };
        let key_b = SessionKey {
            conn_id: cb.id.clone(),
            database: String::new(),
        };
        let ord = match view.sort_by {
            ConnectionSortBy::Manual => ca.sort_order.cmp(&cb.sort_order).then(a.cmp(&b)),
            ConnectionSortBy::Name => ca
                .name
                .to_ascii_lowercase()
                .cmp(&cb.name.to_ascii_lowercase()),
            ConnectionSortBy::LastConnected => {
                // Most recent first by default when ascending; flip if descending.
                cb.last_connected_at
                    .unwrap_or(0)
                    .cmp(&ca.last_connected_at.unwrap_or(0))
            }
            ConnectionSortBy::MostUsed => cb.connect_count.cmp(&ca.connect_count),
            ConnectionSortBy::Engine => (ca.kind as u8).cmp(&(cb.kind as u8)),
            ConnectionSortBy::Status => {
                session_rank(sessions.get(&key_a)).cmp(&session_rank(sessions.get(&key_b)))
            }
            ConnectionSortBy::Color => ca.color.cmp(&cb.color),
            ConnectionSortBy::Host => ca
                .summary()
                .to_ascii_lowercase()
                .cmp(&cb.summary().to_ascii_lowercase()),
            ConnectionSortBy::Group => ca
                .group
                .to_ascii_lowercase()
                .cmp(&cb.group.to_ascii_lowercase()),
        };
        let ord = if view.sort_desc { ord.reverse() } else { ord };
        ord.then_with(|| {
            ca.name
                .to_ascii_lowercase()
                .cmp(&cb.name.to_ascii_lowercase())
        })
        .then(a.cmp(&b))
    });
    indices
}

pub(crate) fn engine_subgroup_key(group_name: &str, kind: DbKind) -> String {
    format!("{group_name}::{}", kind.label())
}

fn env_rank(name: &str) -> u8 {
    match name {
        "Prod" => 0,
        "Staging" => 1,
        "Test" => 2,
        "Dev" => 3,
        "Local" => 4,
        "Other" => 5,
        _ => 6,
    }
}

fn env_accent_color(env: &str, p: &Palette) -> Option<egui::Color32> {
    match env {
        "Prod" => Some(p.deleted),
        "Staging" => Some(p.modified),
        "Test" => Some(p.added),
        "Dev" => Some(p.accent),
        "Local" => Some(egui::Color32::from_rgb(78, 175, 165)),
        _ => None,
    }
}

pub(crate) fn ordered_group_names(
    connections: &[ConnectionConfig],
    sessions: &HashMap<SessionKey, Session>,
    view: &ConnectionViewSettings,
) -> Vec<String> {
    let indices = sorted_connection_indices(connections, sessions, view);
    let levels = view.effective_levels();
    let Some(&dim) = levels.first() else {
        return Vec::new();
    };
    group_connections_by(&indices, connections, sessions, view, dim)
        .into_iter()
        .map(|(name, _, _)| name)
        .filter(|n| !n.is_empty())
        .collect()
}

fn group_connections(
    indices: &[usize],
    connections: &[ConnectionConfig],
    sessions: &HashMap<SessionKey, Session>,
    view: &ConnectionViewSettings,
) -> Vec<(String, Vec<usize>)> {
    if view.group_by == ConnectionGroupBy::None {
        return vec![(String::new(), indices.to_vec())];
    }
    group_connections_by(indices, connections, sessions, view, view.group_by)
        .into_iter()
        .map(|(name, _, members)| (name, members))
        .collect()
}

fn group_connections_by(
    indices: &[usize],
    connections: &[ConnectionConfig],
    sessions: &HashMap<SessionKey, Session>,
    view: &ConnectionViewSettings,
    dim: ConnectionGroupBy,
) -> Vec<(String, Option<DbKind>, Vec<usize>)> {
    if dim == ConnectionGroupBy::None {
        return vec![(String::new(), None, indices.to_vec())];
    }

    let mut map: HashMap<String, (Option<DbKind>, Vec<usize>)> = HashMap::new();
    for &i in indices {
        let c = &connections[i];
        match dim {
            ConnectionGroupBy::Group => {
                let name = if c.group.trim().is_empty() {
                    "Ungrouped".to_string()
                } else {
                    c.group.trim().to_string()
                };
                map.entry(name).or_insert((None, Vec::new())).1.push(i);
            }
            ConnectionGroupBy::Environment => {
                let env = c.effective_environment().to_string();
                map.entry(env).or_insert((None, Vec::new())).1.push(i);
            }
            ConnectionGroupBy::Engine => {
                map.entry(c.kind.label().to_string())
                    .or_insert((Some(c.kind), Vec::new()))
                    .1
                    .push(i);
            }
            ConnectionGroupBy::Status => {
                let key = SessionKey {
                    conn_id: c.id.clone(),
                    database: String::new(),
                };
                map.entry(status_label(sessions.get(&key)).to_string())
                    .or_insert((None, Vec::new()))
                    .1
                    .push(i);
            }
            ConnectionGroupBy::Color => {
                let label = TabColor::ALL
                    .get(c.color as usize)
                    .map_or("No colour", |tc| tc.label());
                map.entry(label.to_string())
                    .or_insert((None, Vec::new()))
                    .1
                    .push(i);
            }
            ConnectionGroupBy::Tag => {
                if c.tags.is_empty() {
                    map.entry("Untagged".to_string())
                        .or_insert((None, Vec::new()))
                        .1
                        .push(i);
                } else {
                    for t in &c.tags {
                        map.entry(t.clone())
                            .or_insert((None, Vec::new()))
                            .1
                            .push(i);
                    }
                }
            }
            ConnectionGroupBy::None => unreachable!(),
        }
    }

    let mut groups: Vec<(String, Option<DbKind>, Vec<usize>)> = map
        .into_iter()
        .map(|(name, (kind, members))| (name, kind, members))
        .collect();

    groups.sort_by(|(a, ka, _), (b, kb, _)| {
        if dim == ConnectionGroupBy::Engine && !view.engine_order.is_empty() {
            let pos_a = ka.and_then(|k| view.engine_order.iter().position(|x| *x == k));
            let pos_b = kb.and_then(|k| view.engine_order.iter().position(|x| *x == k));
            match (pos_a, pos_b) {
                (Some(pa), Some(pb)) => return pa.cmp(&pb),
                (Some(_), None) => return std::cmp::Ordering::Less,
                (None, Some(_)) => return std::cmp::Ordering::Greater,
                (None, None) => {}
            }
        }
        if matches!(dim, ConnectionGroupBy::Group | ConnectionGroupBy::Environment)
            && !view.group_order.is_empty()
        {
            let pos_a = view.group_order.iter().position(|g| g == a);
            let pos_b = view.group_order.iter().position(|g| g == b);
            match (pos_a, pos_b) {
                (Some(pa), Some(pb)) => return pa.cmp(&pb),
                (Some(_), None) => return std::cmp::Ordering::Less,
                (None, Some(_)) => return std::cmp::Ordering::Greater,
                (None, None) => {}
            }
        }
        if dim == ConnectionGroupBy::Environment {
            return env_rank(a)
                .cmp(&env_rank(b))
                .then_with(|| a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase()));
        }
        let a_last = matches!(a.as_str(), "Ungrouped" | "Untagged" | "None" | "Other");
        let b_last = matches!(b.as_str(), "Ungrouped" | "Untagged" | "None" | "Other");
        let a_pin = view.group_meta.get(a).is_some_and(|m| m.pinned);
        let b_pin = view.group_meta.get(b).is_some_and(|m| m.pinned);
        a_last
            .cmp(&b_last)
            .then_with(|| b_pin.cmp(&a_pin))
            .then_with(|| a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase()))
    });
    groups
}

fn connection_tooltip(config: &ConnectionConfig, session: Option<&Session>) -> String {
    let mut lines = vec![format!("{} ({})", config.name, config.kind.label())];
    lines.push(config.summary());
    if !config.group.trim().is_empty() {
        lines.push(format!("Group: {}", config.group.trim()));
    }
    if !config.tags.is_empty() {
        lines.push(format!("Tags: {}", config.tags.join(", ")));
    }
    if config.read_only {
        lines.push("Read-only mode enabled".to_string());
    }
    if let Some(ts) = config.last_connected_at
        && let Some(dt) = chrono::DateTime::from_timestamp(ts, 0)
    {
        let local: chrono::DateTime<chrono::Local> = dt.into();
        lines.push(format!(
            "Last connected: {} ({}×)",
            local.format("%Y-%m-%d %H:%M"),
            config.connect_count
        ));
    }
    if !config.notes.trim().is_empty() {
        lines.push(String::new());
        lines.push(config.notes.trim().to_string());
    }
    if let Some(s) = session
        && let SessionStatus::Failed(err) = &s.status
    {
        lines.push(String::new());
        lines.push(format!("Error: {err}"));
    }
    lines.join("\n")
}

fn color_swatch_menu(ui: &mut Ui, current: u8, p: &Palette) -> Option<u8> {
    let mut chosen = None;
    for (idx, tc) in TabColor::ALL.iter().enumerate() {
        let selected = current as usize == idx;
        let (rect, resp) = ui.allocate_exact_size(vec2(145.0, 22.0), Sense::click());
        if selected {
            ui.painter().rect_filled(rect, Radius::SM, p.selected);
        } else if resp.hovered() {
            ui.painter().rect_filled(rect, Radius::SM, p.hover);
        }
        let dot_center = pos2(rect.left() + 12.0, rect.center().y);
        let fill = tc.rgb().unwrap_or(p.control);
        ui.painter().circle_filled(dot_center, 5.5, fill);
        if selected {
            ui.painter()
                .circle_stroke(dot_center, 7.5, Stroke::new(1.5, p.accent));
        }
        ui.painter().text(
            pos2(rect.left() + 26.0, rect.center().y),
            Align2::LEFT_CENTER,
            tc.label(),
            FontId::proportional(TextSize::SM),
            p.text,
        );
        if resp.pointer().clicked() {
            chosen = Some(idx as u8);
            ui.close();
        }
    }
    chosen
}

/// Resolve which connection/database is currently selected for the bottom Objects pane.
/// If nothing is selected yet (or the selected connection was deleted), auto-select the
/// first ready session (or first connection).
fn resolve_selected_source(
    state: &mut SidebarState,
    connections: &[ConnectionConfig],
    sessions: &HashMap<SessionKey, Session>,
) -> Option<SessionKey> {
    if let Some(sel) = &state.selected_source
        && connections.iter().any(|c| c.id == sel.conn_id)
    {
        return Some(sel.clone());
    }
    let auto = connections
        .iter()
        .find_map(|c| {
            let def = SessionKey {
                conn_id: c.id.clone(),
                database: String::new(),
            };
            if let Some(s) = sessions.get(&def)
                && matches!(s.status, SessionStatus::Ready)
            {
                if !c.database.is_empty() && s.databases.contains(&c.database) {
                    let db_key = SessionKey {
                        conn_id: c.id.clone(),
                        database: c.database.clone(),
                    };
                    if sessions.contains_key(&db_key) {
                        return Some(db_key);
                    }
                }
                return Some(def);
            }
            None
        });
    state.selected_source = auto.clone();
    auto
}

/// Human-readable label for the selected source (shown in the Objects pane header).
fn source_label(
    key: &SessionKey,
    connections: &[ConnectionConfig],
) -> String {
    let conn_name = connections
        .iter()
        .find(|c| c.id == key.conn_id)
        .map_or("", |c| c.name.as_str());
    if key.database.is_empty() {
        conn_name.to_string()
    } else if conn_name.is_empty() {
        key.database.clone()
    } else {
        format!("{conn_name} · {}", key.database)
    }
}

/// Build rows for the top `CONNECTIONS` pane, supporting VS Code-style fuzzy search
/// across connection names, metadata, AND database names.
fn build_connection_rows(
    state: &SidebarState,
    connections: &[ConnectionConfig],
    sessions: &HashMap<SessionKey, Session>,
    catalog: &CatalogCache,
    view: &ConnectionViewSettings,
) -> (Vec<Row>, bool) {
    let mut rows = Vec::new();
    let ordered = sorted_connection_indices(connections, sessions, view);
    if ordered.is_empty() {
        return (rows, false);
    }

    let query = state.conn_search.trim();
    struct ConnMatch {
        index: usize,
        score: i32,
        marks: Vec<usize>,
        db_hits: Vec<(String, i32, Vec<usize>)>,
    }

    let (members, match_by_index, searching) = if query.is_empty() {
        (ordered, None, false)
    } else {
        // Fuzzy search across connections AND their databases, ranked by best score.
        let mut matches = Vec::new();
        for &i in &ordered {
            let config = &connections[i];
            let name_hit = fuzzy_match_query(&config.name, query);
            let meta_hit = name_hit.as_ref().map(|h| h.0).or_else(|| {
                let fields = [
                    config.group.as_str(),
                    config.kind.label(),
                    config.kind.short_label(),
                    config.database.as_str(),
                ];
                let mut best = fields
                    .iter()
                    .filter(|f| !f.is_empty())
                    .filter_map(|f| fuzzy_match_query(f, query).map(|(s, _)| s - 50))
                    .max();
                if best.is_none() {
                    best = fuzzy_match_query(&config.summary(), query).map(|(s, _)| s - 60);
                }
                if best.is_none() {
                    best = config
                        .tags
                        .iter()
                        .filter_map(|t| fuzzy_match_query(t, query).map(|(s, _)| s - 50))
                        .max();
                }
                best
            });

            let key = SessionKey {
                conn_id: config.id.clone(),
                database: String::new(),
            };
            let mut db_hits: Vec<(String, i32, Vec<usize>)> = Vec::new();
            let dbs = sessions
                .get(&key)
                .filter(|s| !s.databases.is_empty())
                .map(|s| s.databases.as_slice())
                .or_else(|| catalog.databases_for(&config.id));
            if let Some(databases) = dbs {
                for database in databases {
                    if let Some((s, m)) = fuzzy_match_query(database, query) {
                        db_hits.push((database.clone(), s, m));
                    }
                }
            }
            db_hits.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

            let best_db_score = db_hits.first().map(|d| d.1);
            let best_score = match (meta_hit, best_db_score) {
                (Some(a), Some(b)) => a.max(b),
                (Some(a), None) => a,
                (None, Some(b)) => b,
                (None, None) => continue,
            };

            matches.push(ConnMatch {
                index: i,
                score: best_score,
                marks: name_hit.map_or_else(Vec::new, |(_, m)| m),
                db_hits,
            });
        }

        matches.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| connections[a.index].name.cmp(&connections[b.index].name))
        });

        let matched_indices: Vec<usize> = matches.iter().map(|m| m.index).collect();
        let map: HashMap<usize, ConnMatch> = matches.into_iter().map(|m| (m.index, m)).collect();
        (matched_indices, Some(map), true)
    };

    let levels = view.effective_levels();
    #[allow(clippy::too_many_arguments)]
    fn push_level_rows(
        rows: &mut Vec<Row>,
        levels: &[ConnectionGroupBy],
        level_idx: usize,
        parent_path: &str,
        parent_label: &str,
        members: &[usize],
        depth: usize,
        state: &SidebarState,
        connections: &[ConnectionConfig],
        sessions: &HashMap<SessionKey, Session>,
        catalog: &CatalogCache,
        view: &ConnectionViewSettings,
        match_by_index: Option<&HashMap<usize, ConnMatch>>,
        searching: bool,
    ) {
        if level_idx >= levels.len() {
            for &i in members {
                let config = &connections[i];
                let key = SessionKey {
                    conn_id: config.id.clone(),
                    database: String::new(),
                };
                if let Some(m) = match_by_index.and_then(|map| map.get(&i)) {
                    rows.push(Row::Connection(i, depth, m.marks.clone()));
                    if state.conn_search_collapsed.contains(&key) {
                        continue;
                    }
                    if !m.db_hits.is_empty() {
                        for (database, _, db_marks) in &m.db_hits {
                            let db_key = SessionKey {
                                conn_id: config.id.clone(),
                                database: database.clone(),
                            };
                            rows.push(Row::Database(db_key, depth + 1, db_marks.clone()));
                        }
                    } else if state.expanded.contains(&key)
                        && let Some(session) = sessions.get(&key)
                    {
                        for database in &session.databases {
                            let db_key = SessionKey {
                                conn_id: config.id.clone(),
                                database: database.clone(),
                            };
                            rows.push(Row::Database(db_key, depth + 1, Vec::new()));
                        }
                    }
                } else {
                    rows.push(Row::Connection(i, depth, Vec::new()));
                    let dbs = sessions
                        .get(&key)
                        .filter(|s| !s.databases.is_empty())
                        .map(|s| s.databases.as_slice())
                        .or_else(|| catalog.databases_for(&config.id));
                    let Some(databases) = dbs else {
                        continue;
                    };
                    if !state.expanded.contains(&key) || databases.is_empty() {
                        continue;
                    }
                    for database in databases {
                        let db_key = SessionKey {
                            conn_id: config.id.clone(),
                            database: database.clone(),
                        };
                        rows.push(Row::Database(db_key, depth + 1, Vec::new()));
                    }
                }
            }
            return;
        }

        let dim = levels[level_idx];
        for (label, kind, sub_members) in
            group_connections_by(members, connections, sessions, view, dim)
        {
            let path_key = if parent_path.is_empty() {
                label.clone()
            } else {
                format!("{parent_path}::{label}")
            };
            if view.inline_ungrouped && dim == ConnectionGroupBy::Group && label == "Ungrouped" {
                push_level_rows(
                    rows,
                    levels,
                    level_idx + 1,
                    &path_key,
                    &label,
                    &sub_members,
                    depth,
                    state,
                    connections,
                    sessions,
                    catalog,
                    view,
                    match_by_index,
                    searching,
                );
                continue;
            }
            let open = if searching {
                !state.conn_group_search_collapsed.contains(&path_key)
            } else {
                !view.collapsed_groups.contains(&path_key)
            };
            let connected = sub_members
                .iter()
                .filter(|&&i| is_connected(sessions, &connections[i].id))
                .count();
            if level_idx == 0 {
                rows.push(Row::ConnGroup {
                    name: label.clone(),
                    dim,
                    kind,
                    count: sub_members.len(),
                    connected,
                    open,
                });
            } else {
                let conn_ids = sub_members
                    .iter()
                    .map(|&i| connections[i].id.clone())
                    .collect();
                rows.push(Row::ConnSubGroup {
                    path_key: path_key.clone(),
                    parent_group: parent_label.to_string(),
                    label: label.clone(),
                    dim,
                    kind,
                    depth,
                    conn_ids,
                    count: sub_members.len(),
                    connected,
                    open,
                });
            }
            if open {
                push_level_rows(
                    rows,
                    levels,
                    level_idx + 1,
                    &path_key,
                    &label,
                    &sub_members,
                    depth + 1,
                    state,
                    connections,
                    sessions,
                    catalog,
                    view,
                    match_by_index,
                    searching,
                );
            }
        }
    }

    push_level_rows(
        &mut rows,
        &levels,
        0,
        "",
        "",
        &members,
        0,
        state,
        connections,
        sessions,
        catalog,
        view,
        match_by_index.as_ref(),
        searching,
    );
    (rows, searching)
}

#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut Ui,
    state: &mut SidebarState,
    connections: &[ConnectionConfig],
    sessions: &HashMap<SessionKey, Session>,
    catalog: &CatalogCache,
    view: &mut ConnectionViewSettings,
    active: Option<&(SessionKey, String)>,
    open_tables: &HashSet<(SessionKey, String)>,
    actions: &mut Vec<SidebarAction>,
) {
    let p = Palette::of(ui);
    let sidebar_rect = ui.available_rect_before_wrap();
    let total_h = ui.available_height();
    let splitter_h = 6.0;
    let spacing_y = ui.spacing().item_spacing.y;
    let min_top = 110.0;
    let min_bottom = 120.0;
    let usable_h = (total_h - splitter_h).max(min_top + min_bottom);
    let top_h = match (state.connections_open, state.objects_open) {
        (true, true) => {
            (usable_h * state.split_ratio).clamp(min_top, (usable_h - min_bottom).max(min_top))
        }
        (true, false) => (total_h - splitter_h - HEADER_H - spacing_y * 2.0).max(HEADER_H),
        (false, _) => HEADER_H,
    };

    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), top_h),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.push_id("connections-pane", |ui| {
                show_connections_pane(
                    ui,
                    state,
                    connections,
                    sessions,
                    catalog,
                    view,
                    active,
                    open_tables,
                    false,
                    actions,
                );
            });
        },
    );

    if !state.connections_open && !state.objects_open {
        let gap = (total_h - HEADER_H * 2.0 - splitter_h - spacing_y * 3.0).max(0.0);
        if gap > 0.0 {
            ui.add_space(gap);
        }
    }

    if state.connections_open && state.objects_open {
        let (split_rect, split_resp) =
            ui.allocate_exact_size(vec2(ui.available_width(), splitter_h), Sense::drag());
        if split_resp.hovered() || split_resp.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
        }
        let line_color = if split_resp.hovered() || split_resp.dragged() {
            p.accent
        } else {
            p.border
        };
        ui.painter().hline(
            split_rect.x_range(),
            split_rect.center().y,
            Stroke::new(1.0, line_color),
        );
        if split_resp.dragged() && usable_h > 0.0 {
            state.split_ratio = ((top_h + split_resp.drag_delta().y) / usable_h).clamp(0.18, 0.80);
        }
    } else {
        let (split_rect, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), splitter_h), Sense::hover());
        ui.painter().hline(
            split_rect.x_range(),
            split_rect.center().y,
            Stroke::new(1.0, p.border),
        );
    }

    let selected_source = resolve_selected_source(state, connections, sessions);
    ui.push_id("objects-pane", |ui| {
        show_objects_pane(
            ui,
            state,
            connections,
            sessions,
            catalog,
            view,
            selected_source.as_ref(),
            active,
            open_tables,
            false,
            true,
            actions,
        );
    });

    if ui.input(|i| i.pointer.any_pressed()) {
        state.sidebar_focused = ui
            .input(|i| i.pointer.interact_pos().is_some_and(|pos| sidebar_rect.contains(pos)));
    }
    handle_keyboard(ui, state, connections, sessions, catalog, selected_source.as_ref(), actions);
}

#[allow(clippy::too_many_arguments)]
pub fn show_connections_panel(
    ui: &mut Ui,
    state: &mut SidebarState,
    connections: &[ConnectionConfig],
    sessions: &HashMap<SessionKey, Session>,
    catalog: &CatalogCache,
    view: &mut ConnectionViewSettings,
    active: Option<&(SessionKey, String)>,
    open_tables: &HashSet<(SessionKey, String)>,
    actions: &mut Vec<SidebarAction>,
) -> Rect {
    let rect = ui.available_rect_before_wrap();
    ui.push_id("connections-pane-side", |ui| {
        show_connections_pane(
            ui,
            state,
            connections,
            sessions,
            catalog,
            view,
            active,
            open_tables,
            true,
            actions,
        );
    });
    rect
}

#[allow(clippy::too_many_arguments)]
pub fn show_objects_panel(
    ui: &mut Ui,
    state: &mut SidebarState,
    connections: &[ConnectionConfig],
    sessions: &HashMap<SessionKey, Session>,
    catalog: &CatalogCache,
    view: &mut ConnectionViewSettings,
    active: Option<&(SessionKey, String)>,
    open_tables: &HashSet<(SessionKey, String)>,
    connections_visible: bool,
    actions: &mut Vec<SidebarAction>,
) -> Rect {
    let rect = ui.available_rect_before_wrap();
    let selected_source = resolve_selected_source(state, connections, sessions);
    ui.push_id("objects-pane-side", |ui| {
        show_objects_pane(
            ui,
            state,
            connections,
            sessions,
            catalog,
            view,
            selected_source.as_ref(),
            active,
            open_tables,
            true,
            connections_visible,
            actions,
        );
    });
    rect
}

pub fn update_focus_for_rects(ui: &Ui, state: &mut SidebarState, rects: &[Rect]) {
    if ui.input(|i| i.pointer.any_pressed()) {
        state.sidebar_focused = ui.input(|i| {
            i.pointer
                .interact_pos()
                .is_some_and(|pos| rects.iter().any(|r| r.contains(pos)))
        });
    }
}

pub fn handle_keyboard(
    ui: &mut Ui,
    state: &mut SidebarState,
    connections: &[ConnectionConfig],
    sessions: &HashMap<SessionKey, Session>,
    catalog: &CatalogCache,
    selected_source: Option<&SessionKey>,
    actions: &mut Vec<SidebarAction>,
) {
    let selected_source = selected_source.cloned().or_else(|| resolve_selected_source(state, connections, sessions));
    if state.sidebar_focused && !ui.ctx().egui_wants_keyboard_input() {
        let is_mongo_conn = |conn_id: &str| {
            connections
                .iter()
                .find(|c| c.id == conn_id)
                .is_some_and(|c| c.kind == nightdb_core::model::DbKind::Mongo)
        };
        if let Some(key) = selected_source.as_ref()
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F5))
        {
            actions.push(SidebarAction::Refresh(key.clone()));
        }
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::ALT, egui::Key::C)) {
            if !state.selected_tables.is_empty() {
                let mut names: Vec<String> = state
                    .selected_tables
                    .iter()
                    .map(|(_, n)| n.clone())
                    .collect();
                names.sort();
                if !names.is_empty() {
                    ui.ctx().copy_text(names.join("\n"));
                }
            } else if let Some(key) = &selected_source {
                if !key.database.is_empty() {
                    ui.ctx().copy_text(key.database.clone());
                } else if let Some(c) = connections.iter().find(|c| c.id == key.conn_id) {
                    ui.ctx().copy_text(c.name.clone());
                }
            }
        }
        // The window backend reports Ctrl+C / Ctrl+V as `Copy` / `Paste` events,
        // never as key presses.
        let copy = ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Copy)));
        if copy {
            let queued = actions.len();
            if !state.selected_tables.is_empty()
                && let Some((first_key, _)) = state
                    .selected_tables
                    .iter()
                    .find(|(k, _)| is_mongo_conn(&k.conn_id))
                    .cloned()
            {
                let schema = schema_for(&first_key, sessions, catalog);
                let mut colls = Vec::new();
                let mut views = Vec::new();
                for (k, n) in &state.selected_tables {
                    if k != &first_key {
                        continue;
                    }
                    let is_view = schema
                        .and_then(|s| s.tables.iter().find(|t| t.name == *n))
                        .is_some_and(|t| t.is_view);
                    if is_view {
                        views.push(n.clone());
                    } else {
                        colls.push(n.clone());
                    }
                }
                colls.sort();
                views.sort();
                if !colls.is_empty() || !views.is_empty() {
                    actions.push(SidebarAction::CopyCollections(first_key, colls, views));
                }
            } else if let Some(key) = selected_source
                .as_ref()
                .filter(|k| !k.database.is_empty() && is_mongo_conn(&k.conn_id))
            {
                actions.push(SidebarAction::CopyDatabase(key.clone()));
            }
            // Keep the grid behind the tree from overwriting the clipboard.
            if actions.len() > queued {
                ui.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Copy)));
            }
        }
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Delete)) {
            if !state.selected_tables.is_empty() {
                if let Some((first_key, _)) = state
                    .selected_tables
                    .iter()
                    .find(|(k, _)| is_mongo_conn(&k.conn_id))
                    .cloned()
                {
                    let mut names: Vec<String> = state
                        .selected_tables
                        .iter()
                        .filter(|(k, _)| k == &first_key)
                        .map(|(_, n)| n.clone())
                        .collect();
                    names.sort();
                    if !names.is_empty() {
                        actions.push(SidebarAction::DropMongoCollections(first_key, names));
                    }
                }
            } else if let Some(key) = selected_source
                .as_ref()
                .filter(|k| !k.database.is_empty())
            {
                let db_kind = connections
                    .iter()
                    .find(|c| c.id == key.conn_id)
                    .map(|c| c.kind);
                let mut drop_keys: Vec<SessionKey> = if state.selected_databases.contains(key) {
                    state
                        .selected_databases
                        .iter()
                        .filter(|k| k.conn_id == key.conn_id && !k.database.is_empty())
                        .cloned()
                        .collect()
                } else {
                    vec![key.clone()]
                };
                drop_keys.sort_by(|a, b| a.database.cmp(&b.database));
                match db_kind {
                    Some(DbKind::Mongo) => {
                        actions.push(SidebarAction::DropMongoDatabase(drop_keys));
                    }
                    Some(DbKind::Postgres | DbKind::Mysql | DbKind::Mssql) => {
                        actions.push(SidebarAction::DropDatabase(drop_keys));
                    }
                    _ => {}
                }
            }
        }
        if state.search.trim().is_empty()
            && let Some(key) = selected_source.as_ref()
            && let Some(schema) = schema_for(key, sessions, catalog)
            && !schema.tables.is_empty()
        {
            let down = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown));
            let up = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowUp));
            let enter = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
            if down || up {
                let current_idx = state
                    .selected_tables
                    .iter()
                    .find(|(k, _)| k == key)
                    .and_then(|(_, n)| schema.tables.iter().position(|t| t.name == *n));
                let next_idx = match (current_idx, down, up) {
                    (Some(i), true, _) => (i + 1).min(schema.tables.len() - 1),
                    (Some(i), false, true) => i.saturating_sub(1),
                    (None, true, _) => 0,
                    (None, false, true) => schema.tables.len() - 1,
                    _ => 0,
                };
                let next_name = schema.tables[next_idx].name.clone();
                state.selected_tables.clear();
                state.selected_tables.insert((key.clone(), next_name));
            } else if enter
                && let Some((_, name)) = state.selected_tables.iter().find(|(k, _)| k == key)
                && let Some(table) = schema.tables.iter().find(|t| t.name == *name)
            {
                actions.push(SidebarAction::OpenTable(key.clone(), table.clone()));
            }
        }
        let is_paste = |e: &egui::Event| {
            matches!(e, egui::Event::Paste(_) | egui::Event::PasteImage(_))
        };
        if ui.input(|i| i.events.iter().any(is_paste)) {
            let target = selected_source
                .filter(|k| is_mongo_conn(&k.conn_id))
                .or_else(|| {
                    state
                        .selected_tables
                        .iter()
                        .find(|(k, _)| is_mongo_conn(&k.conn_id))
                        .map(|(k, _)| k.clone())
                });
            if let Some(key) = target {
                actions.push(SidebarAction::PasteCollections(key));
                ui.input_mut(|i| i.events.retain(|e| !is_paste(e)));
            }
        }
    }
}

/// Collapsible sidebar section header: right-aligned action icons are laid out
/// first so they never overlap the left-side chevron and truncated title.
/// Returns `true` when the title area was clicked.
fn section_header(
    ui: &mut Ui,
    id_salt: &str,
    title: &str,
    open: bool,
    collapsible: bool,
    add_actions: impl FnOnce(&mut Ui),
) -> bool {
    let p = Palette::of(ui);
    let width = ui.available_width();
    let mut toggled = false;
    ui.allocate_ui_with_layout(
        vec2(width, HEADER_H),
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            add_actions(ui);
            let title_rect = ui.available_rect_before_wrap();
            if title_rect.width() > 4.0 {
                let id = ui.make_persistent_id(id_salt);
                let hovered = collapsible && ui.rect_contains_pointer(title_rect);
                if hovered {
                    ui.painter().rect_filled(title_rect, Radius::SM, p.hover);
                }
                let text_color = if hovered { p.text } else { p.text_dim };
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(title_rect)
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    |ui| {
                        if collapsible {
                            let (chev_rect, _) =
                                ui.allocate_exact_size(vec2(14.0, HEADER_H), Sense::hover());
                            let icon = if open {
                                Icon::ChevronDown
                            } else {
                                Icon::ChevronRight
                            };
                            widgets::paint_icon(
                                ui.painter(),
                                Rect::from_center_size(chev_rect.center(), vec2(12.0, 12.0)),
                                icon,
                                text_color,
                            );
                        } else {
                            ui.add_space(4.0);
                        }
                        ui.add(
                            egui::Label::new(
                                RichText::new(title)
                                    .font(semibold(TextSize::XS))
                                    .color(text_color),
                            )
                            .truncate()
                            .selectable(false),
                        );
                    },
                );
                if collapsible {
                    let resp = ui.interact(title_rect, id, Sense::click()).pointer();
                    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, title));
                    toggled = resp.clicked();
                }
            }
        },
    );
    toggled
}

#[allow(clippy::too_many_arguments)]
fn show_connections_pane(
    ui: &mut Ui,
    state: &mut SidebarState,
    connections: &[ConnectionConfig],
    sessions: &HashMap<SessionKey, Session>,
    catalog: &CatalogCache,
    view: &mut ConnectionViewSettings,
    active: Option<&(SessionKey, String)>,
    open_tables: &HashSet<(SessionKey, String)>,
    docked_side: bool,
    actions: &mut Vec<SidebarAction>,
) {
    let p = Palette::of(ui);
    if section_header(
        ui,
        "connections-header",
        "CONNECTIONS",
        state.connections_open || docked_side,
        !docked_side,
        |ui| {
            if docked_side && widgets::icon_button(ui, Icon::Close, "Hide Connections panel").clicked() {
                actions.push(SidebarAction::HideConnectionsPanel);
            }
            if widgets::icon_button(ui, Icon::Plus, "New connection").clicked() {
                actions.push(SidebarAction::NewConnection);
            }
            if widgets::icon_button(ui, Icon::CollapseAll, "Collapse all").clicked() {
                let indices = sorted_connection_indices(connections, sessions, view);
                for (name, _) in group_connections(&indices, connections, sessions, view) {
                    if !name.is_empty() {
                        view.collapsed_groups.insert(name);
                    }
                }
                state.expanded.clear();
                if !state.conn_search.trim().is_empty() {
                    for (name, _) in group_connections(&indices, connections, sessions, view) {
                        if !name.is_empty() {
                            state.conn_group_search_collapsed.insert(name);
                        }
                    }
                    for c in connections {
                        state.conn_search_collapsed.insert(SessionKey {
                            conn_id: c.id.clone(),
                            database: String::new(),
                        });
                    }
                }
                actions.push(SidebarAction::SettingsChanged);
            }
            if widgets::icon_button(ui, Icon::ExpandAll, "Expand all groups").clicked() {
                view.collapsed_groups.clear();
                state.conn_search_collapsed.clear();
                state.conn_group_search_collapsed.clear();
                actions.push(SidebarAction::SettingsChanged);
            }
            let more_btn = widgets::icon_button(ui, Icon::More, "Connection actions…");
            egui::Popup::menu(&more_btn).show(|ui| {
                ui.set_min_width(195.0);
                if ui.button("New connection…").clicked() {
                    actions.push(SidebarAction::NewConnection);
                    ui.close();
                }
                if ui.button("New group…").clicked() {
                    actions.push(SidebarAction::PromptNewGroup);
                    ui.close();
                }
                ui.separator();
                if ui.button("Connect all").clicked() {
                    actions.push(SidebarAction::ConnectAll);
                    ui.close();
                }
                if ui.button("Disconnect all").clicked() {
                    actions.push(SidebarAction::DisconnectAll);
                    ui.close();
                }
                ui.separator();
                if ui.button("Expand all groups").clicked() {
                    view.collapsed_groups.clear();
                    actions.push(SidebarAction::SettingsChanged);
                    ui.close();
                }
                if ui.button("Collapse all groups").clicked() {
                    let indices = sorted_connection_indices(connections, sessions, view);
                    for (name, _) in group_connections(&indices, connections, sessions, view) {
                        if !name.is_empty() {
                            view.collapsed_groups.insert(name);
                        }
                    }
                    actions.push(SidebarAction::SettingsChanged);
                    ui.close();
                }
                ui.separator();
                if ui.button("Export connections (JSON)…").clicked() {
                    actions.push(SidebarAction::ExportConnections);
                    ui.close();
                }
                if ui.button("Import connections…").clicked() {
                    actions.push(SidebarAction::ImportConnections);
                    ui.close();
                }
            });

            let sort_tint = (view.sort_by != ConnectionSortBy::Manual || view.sort_desc)
                .then_some(p.accent);
            let sort_btn = widgets::icon_button_tinted(
                ui,
                Icon::Sort,
                &format!("Sort: {}", view.sort_by.label()),
                sort_tint,
            );
            egui::Popup::menu(&sort_btn).show(|ui| {
                ui.set_min_width(175.0);
                ui.label(RichText::new("Sort connections by").size(TextSize::XS).color(p.text_dim));
                for mode in ConnectionSortBy::ALL {
                    if ui.selectable_label(view.sort_by == mode, mode.label()).clicked() {
                        view.sort_by = mode;
                        actions.push(SidebarAction::SettingsChanged);
                        ui.close();
                    }
                }
                ui.separator();
                if ui.checkbox(&mut view.sort_desc, "Descending").changed() {
                    actions.push(SidebarAction::SettingsChanged);
                }
                if ui.checkbox(&mut view.pin_favorites, "Pin favorites to top").changed() {
                    actions.push(SidebarAction::SettingsChanged);
                }
            });

            let levels = view.effective_levels();
            let levels_summary = if levels.is_empty() {
                "Flat".to_string()
            } else {
                levels
                    .iter()
                    .map(|l| l.short_label())
                    .collect::<Vec<_>>()
                    .join(" → ")
            };
            let group_tint = (levels.as_slice() != [ConnectionGroupBy::Group]
                || view.connected_only
                || view.engine_filter.is_some())
            .then_some(p.accent);
            let group_btn = widgets::icon_button_tinted(
                ui,
                Icon::Folder,
                &format!("Group: {levels_summary}"),
                group_tint,
            );
            egui::Popup::menu(&group_btn).show(|ui| {
                ui.set_min_width(215.0);
                if ui
                    .button(RichText::new("Organize & Group…").strong().color(p.accent))
                    .clicked()
                {
                    actions.push(SidebarAction::OpenOrganizer);
                    ui.close();
                }
                ui.separator();
                ui.label(RichText::new("Group connections by").size(TextSize::XS).color(p.text_dim));
                for mode in ConnectionGroupBy::ALL {
                    let active = if mode == ConnectionGroupBy::None {
                        levels.is_empty()
                    } else {
                        levels.first().copied() == Some(mode)
                    };
                    if ui.selectable_label(active, mode.label()).clicked() {
                        if mode == ConnectionGroupBy::None {
                            view.set_levels(Vec::new());
                        } else if view.subgroup_by_engine && mode != ConnectionGroupBy::Engine {
                            view.set_levels(vec![mode, ConnectionGroupBy::Engine]);
                        } else {
                            view.set_levels(vec![mode]);
                        }
                        actions.push(SidebarAction::SettingsChanged);
                        ui.close();
                    }
                }
                if let Some(&first) = levels.first()
                    && first != ConnectionGroupBy::Engine
                {
                    ui.separator();
                    let mut sub_engine = levels.get(1).copied() == Some(ConnectionGroupBy::Engine);
                    if ui
                        .checkbox(&mut sub_engine, "Sub-group by engine")
                        .on_hover_text(
                            "Nest connections by engine (SQL Server, MongoDB, SQLite, …) inside each group",
                        )
                        .changed()
                    {
                        if sub_engine {
                            view.set_levels(vec![first, ConnectionGroupBy::Engine]);
                        } else {
                            view.set_levels(vec![first]);
                        }
                        actions.push(SidebarAction::SettingsChanged);
                    }
                }
                if levels.contains(&ConnectionGroupBy::Group)
                    && ui
                        .checkbox(&mut view.inline_ungrouped, "Ungrouped at root (no folder)")
                        .on_hover_text(
                            "Show connections without a group directly under CONNECTIONS instead of an \"Ungrouped\" folder",
                        )
                        .changed()
                {
                    actions.push(SidebarAction::SettingsChanged);
                }
                ui.separator();
                if ui.checkbox(&mut view.connected_only, "Connected only").changed() {
                    actions.push(SidebarAction::SettingsChanged);
                }
                if ui
                    .checkbox(&mut view.show_database_sizes, "Show database sizes")
                    .changed()
                {
                    actions.push(SidebarAction::SettingsChanged);
                }
                ui.separator();
                ui.label(RichText::new("Filter by engine").size(TextSize::XS).color(p.text_dim));
                if ui.selectable_label(view.engine_filter.is_none(), "All engines").clicked() {
                    view.engine_filter = None;
                    actions.push(SidebarAction::SettingsChanged);
                    ui.close();
                }
                for kind in [
                    nightdb_core::model::DbKind::Sqlite,
                    nightdb_core::model::DbKind::Postgres,
                    nightdb_core::model::DbKind::Mysql,
                    nightdb_core::model::DbKind::Mssql,
                    nightdb_core::model::DbKind::Mongo,
                ] {
                    let active = view.engine_filter == Some(kind);
                    let (rect, resp) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::click());
                    if active {
                        ui.painter().rect_filled(rect, Radius::SM, p.selected);
                    } else if resp.hovered() {
                        ui.painter().rect_filled(rect, Radius::SM, p.hover);
                    }
                    let icon_rect = Rect::from_center_size(
                        pos2(rect.left() + 12.0, rect.center().y),
                        vec2(13.0, 13.0),
                    );
                    widgets::paint_engine_icon(ui.painter(), icon_rect, kind);
                    ui.painter().text(
                        pos2(rect.left() + 24.0, rect.center().y),
                        Align2::LEFT_CENTER,
                        kind.label(),
                        FontId::proportional(TextSize::SM),
                        if active { p.accent } else { p.text },
                    );
                    if resp.clicked() {
                        view.engine_filter = Some(kind);
                        actions.push(SidebarAction::SettingsChanged);
                        ui.close();
                    }
                }
            });
        },
    ) {
        state.connections_open = !state.connections_open;
    }

    if !docked_side && !state.connections_open {
        return;
    }

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let search_w = (ui.available_width() - 32.0).max(80.0);
        ui.allocate_ui_with_layout(
            egui::vec2(search_w, 28.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                search_field(
                    ui,
                    conn_search_id(),
                    &mut state.conn_search,
                    "Search connections, databases…",
                    None,
                );
            },
        );
        if widgets::icon_button(ui, Icon::Download, "Import connections…").clicked() {
            actions.push(SidebarAction::ImportConnections);
        }
    });
    if state.conn_search != state.last_conn_search {
        state.last_conn_search = state.conn_search.clone();
        state.conn_search_collapsed.clear();
        state.conn_group_search_collapsed.clear();
    }

    if view.connected_only || view.engine_filter.is_some() {
        ui.add_space(Space::XS);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = Space::XS;
            if view.connected_only
                && ui
                    .small_button(RichText::new("Connected ×").size(TextSize::XS).color(p.accent))
                    .clicked()
            {
                view.connected_only = false;
                actions.push(SidebarAction::SettingsChanged);
            }
            if let Some(kind) = view.engine_filter
                && ui
                    .small_button(
                        RichText::new(format!("{} ×", kind.short_label()))
                            .size(TextSize::XS)
                            .color(p.accent),
                    )
                    .clicked()
            {
                view.engine_filter = None;
                actions.push(SidebarAction::SettingsChanged);
            }
        });
    }
    ui.add_space(Space::XS);

    if connections.is_empty() {
        ui.label(RichText::new("No connections yet").color(p.text_dim));
        ui.add_space(Space::XS);
        if ui.button("Import connections…").pointer().clicked() {
            actions.push(SidebarAction::ImportConnections);
        }
        return;
    }

    let (rows, searching) = build_connection_rows(state, connections, sessions, catalog, view);
    if rows.is_empty() {
        let msg = if searching {
            "No matching connections or databases"
        } else {
            "No connections match filter"
        };
        ui.label(RichText::new(msg).size(TextSize::XS).color(p.text_dim));
        return;
    }

    render_rows(
        ui,
        state,
        connections,
        sessions,
        catalog,
        view,
        active,
        open_tables,
        actions,
        &rows,
        &[],
        searching,
    );
}

#[allow(clippy::too_many_arguments)]
fn show_objects_pane(
    ui: &mut Ui,
    state: &mut SidebarState,
    connections: &[ConnectionConfig],
    sessions: &HashMap<SessionKey, Session>,
    catalog: &CatalogCache,
    view: &ConnectionViewSettings,
    selected_source: Option<&SessionKey>,
    active: Option<&(SessionKey, String)>,
    open_tables: &HashSet<(SessionKey, String)>,
    docked_side: bool,
    connections_visible: bool,
    actions: &mut Vec<SidebarAction>,
) {
    let p = Palette::of(ui);
    if section_header(
        ui,
        "objects-header",
        "TABLES, VIEWS, FUNCTIONS",
        state.objects_open || docked_side,
        !docked_side,
        |ui| {
            if docked_side {
                if widgets::icon_button(ui, Icon::Close, "Hide Tables/Objects panel").clicked() {
                    actions.push(SidebarAction::HideObjectsPanel);
                }
                if widgets::icon_button(ui, Icon::DockBelow, "Dock below Connections").clicked() {
                    actions.push(SidebarAction::ToggleObjectsSideBySide);
                }
            } else if widgets::icon_button(ui, Icon::DockSide, "Pin to side panel 2").clicked() {
                actions.push(SidebarAction::ToggleObjectsSideBySide);
            }
            if let Some(key) = selected_source {
                if widgets::icon_button(ui, Icon::Refresh, "Refresh objects").clicked() {
                    actions.push(SidebarAction::Refresh(key.clone()));
                }
            }
            if widgets::icon_button(ui, Icon::CollapseAll, "Collapse all objects").clicked() {
                state.open_tables.clear();
                for group in Group::ALL {
                    if let Some(key) = selected_source {
                        if matches!(group, Group::Tables | Group::Views) {
                            state.toggled.insert((key.clone(), group));
                        } else {
                            state.toggled.remove(&(key.clone(), group));
                        }
                    }
                }
            }
        },
    ) {
        state.objects_open = !state.objects_open;
    }

    if !docked_side && !state.objects_open {
        return;
    }

    if let Some(key) = selected_source {
        let label = source_label(key, connections);
        if !label.is_empty() {
            let conn = connections.iter().find(|c| c.id == key.conn_id);
            let row_resp = ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                if let Some(c) = conn {
                    let eff_col =
                        crate::theme::effective_connection_color(c, &view.group_meta);
                    let (icon_rect, _) =
                        ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
                    widgets::paint_engine_icon_with_color(
                        ui.painter(),
                        icon_rect,
                        c.kind,
                        eff_col.unwrap_or(p.text_dim),
                    );
                    if let Some(rgb) = eff_col {
                        let (dot_rect, _) =
                            ui.allocate_exact_size(vec2(7.0, 14.0), Sense::hover());
                        ui.painter().circle_filled(dot_rect.center(), 3.0, rgb);
                    }
                }
                ui.label(RichText::new(label).size(TextSize::XS).color(p.accent));
            });
            if docked_side && !connections_visible {
                let click_resp = ui
                    .interact(
                        row_resp.response.rect,
                        ui.make_persistent_id("objects-source-pill"),
                        Sense::click(),
                    )
                    .pointer()
                    .on_hover_text("Click to show Connections panel");
                if click_resp.hovered() {
                    ui.painter().rect_filled(
                        row_resp.response.rect.expand2(vec2(4.0, 1.0)),
                        Radius::SM,
                        p.hover,
                    );
                }
                if click_resp.clicked() {
                    actions.push(SidebarAction::ShowConnectionsPanel);
                }
            }
        }
    }

    // Result keys are taken before the field sees them, so Enter keeps the focus there.
    let typing = ui.memory(|m| m.has_focus(search_id())) && !state.search.trim().is_empty();
    let (up, down, enter) = if typing {
        ui.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::ArrowUp),
                i.consume_key(Modifiers::NONE, Key::ArrowDown),
                i.consume_key(Modifiers::NONE, Key::Enter),
            )
        })
    } else {
        Default::default()
    };
    let mut focus = state.focus_search;
    search_field(
        ui,
        search_id(),
        &mut state.search,
        "Search tables, views, columns…",
        Some(&mut focus),
    );
    state.focus_search = focus;
    ui.add_space(Space::XS);
    scope_chips(ui, &mut state.scope);
    ui.add_space(Space::XS);

    let Some(key) = selected_source else {
        ui.label(
            RichText::new("Select a connection or database above")
                .size(TextSize::XS)
                .color(p.text_dim),
        );
        return;
    };

    let (active_schema, is_cached) = match sessions.get(key) {
        Some(session) => {
            match &session.status {
                SessionStatus::Ready => (session.schema.clone(), false),
                SessionStatus::Connecting => {
                    egui::Frame::new()
                        .fill(p.accent.gamma_multiply(0.08))
                        .stroke(Stroke::new(1.0, p.accent.gamma_multiply(0.30)))
                        .corner_radius(Radius::MD)
                        .inner_margin(egui::Margin::same(10))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.horizontal(|ui| {
                                let (spin_rect, _) = ui.allocate_exact_size(
                                    vec2(16.0, 16.0),
                                    Sense::hover(),
                                );
                                paint_spinner(ui, spin_rect.center(), 6.0, p.accent);
                                ui.add_space(4.0);
                                ui.vertical(|ui| {
                                    ui.label(
                                        RichText::new("Connecting to server…")
                                            .font(semibold(TextSize::SM))
                                            .color(p.text),
                                    );
                                    ui.label(
                                        RichText::new("Establishing session and loading schema")
                                            .size(TextSize::XS)
                                            .color(p.text_dim),
                                    );
                                });
                            });
                        });
                    return;
                }
                SessionStatus::Failed(err) => {
                    egui::Frame::new()
                        .fill(p.deleted.gamma_multiply(0.08))
                        .stroke(Stroke::new(1.0, p.deleted.gamma_multiply(0.35)))
                        .corner_radius(Radius::MD)
                        .inner_margin(egui::Margin::same(10))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new("Connection Failed")
                                        .font(semibold(TextSize::SM))
                                        .color(p.deleted),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui.small_button("Retry").pointer().clicked() {
                                            actions.push(SidebarAction::Connect(key.clone()));
                                        }
                                        if ui.small_button("Copy").pointer().clicked() {
                                            ui.ctx().copy_text(err.clone());
                                        }
                                    },
                                );
                            });
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(err)
                                    .size(TextSize::XS)
                                    .color(p.text),
                            );
                        });
                    return;
                }
            }
        }
        None => match catalog.schema_for(key) {
            Some(cached) => (cached.clone(), true),
            None => {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Not connected.")
                            .size(TextSize::XS)
                            .color(p.text_dim),
                    );
                    if ui.small_button("Connect").clicked() {
                        actions.push(SidebarAction::Connect(key.clone()));
                    }
                });
                return;
            }
        },
    };

    if is_cached {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Cached (offline)")
                    .size(TextSize::XS)
                    .color(p.text_dim),
            );
            if ui.small_button("Connect").clicked() {
                actions.push(SidebarAction::Connect(key.clone()));
            }
        });
    }

    let searching = !SearchQuery::parse(&state.search).is_empty();
    let mut rows = Vec::new();
    let mut results = Vec::new();
    if searching {
        let sources = vec![(key.clone(), active_schema.clone())];
        let fresh = state.refresh_search(sources);
        if fresh {
            state.search_collapsed.clear();
        }
        let (found, best) = search_rows(state);
        rows = found;
        results = (0..rows.len()).filter(|&i| rows[i].is_result()).collect();
        if fresh {
            state.selected = best
                .and_then(|row| results.iter().position(|&i| i == row))
                .unwrap_or(0);
        }
        if down {
            state.selected += 1;
        }
        if up {
            state.selected = state.selected.saturating_sub(1);
        }
        state.scroll_to_selected |= fresh || up || down;
        state.selected = state.selected.min(results.len().saturating_sub(1));

        if rows.is_empty() {
            ui.add_space(Space::MD);
            ui.vertical_centered(|ui| {
                let (icon, _) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::hover());
                widgets::paint_icon(ui.painter(), icon, Icon::Search, p.text_dim);
                ui.label(RichText::new("No matches").font(semibold(TextSize::MD)).color(p.text));
                let hint = if !state.scope.columns {
                    "Try fewer words, or also search Columns."
                } else if !state.scope.code {
                    "Try fewer words, or also search Code."
                } else {
                    "Try fewer or shorter words."
                };
                ui.label(RichText::new(hint).size(TextSize::XS).color(p.text_dim));
                ui.add_space(Space::XS);
                if ui.button("Clear search").clicked() {
                    state.search.clear();
                    state.focus_search = true;
                }
            });
            return;
        }
        if let Some(cache) = &state.cache {
            let text = summary(cache);
            if !text.is_empty() {
                ui.label(RichText::new(text).size(TextSize::XS).color(p.text_dim));
            }
        }
    } else {
        state.cache = None;
        schema_rows(&mut rows, state, key, &active_schema, 0);
        if rows.is_empty() {
            ui.label(
                RichText::new("No tables, views or routines found")
                    .size(TextSize::XS)
                    .color(p.text_dim),
            );
            return;
        }
    }

    if enter
        && let Some(index) = results.get(state.selected).copied()
    {
        actions.extend(open_row(&rows[index], sessions, catalog));
    }

    let mut dummy_view = ConnectionViewSettings::default();
    render_rows(
        ui,
        state,
        connections,
        sessions,
        catalog,
        &mut dummy_view,
        active,
        open_tables,
        actions,
        &rows,
        &results,
        searching,
    );
}

#[allow(clippy::too_many_arguments)]
fn render_rows(
    ui: &mut Ui,
    state: &mut SidebarState,
    connections: &[ConnectionConfig],
    sessions: &HashMap<SessionKey, Session>,
    catalog: &CatalogCache,
    view: &mut ConnectionViewSettings,
    active: Option<&(SessionKey, String)>,
    open_tables: &HashSet<(SessionKey, String)>,
    actions: &mut Vec<SidebarAction>,
    rows: &[Row],
    results: &[usize],
    searching: bool,
) {
    let p = Palette::of(ui);
    let cursor = results.get(state.selected).copied();
    let scroll_to = std::mem::take(&mut state.scroll_to_selected)
        .then_some(cursor)
        .flatten();

    let toggle = |set: &mut HashSet<SessionKey>, key: &SessionKey| {
        if !set.remove(key) {
            set.insert(key.clone());
        }
    };
    if ui.input(|i| i.key_pressed(Key::Escape)) {
        state.drag = None;
    }
    let pointer_pos = ui.input(|i| i.pointer.interact_pos());
    let mut drop_target: Option<DropTarget> = None;

    ui.spacing_mut().item_spacing.y = 0.0;
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show_rows(ui, ROW_H, rows.len(), |ui, range| {
            if let Some(index) = scroll_to {
                let area = ui.max_rect();
                let top = area.top() + (index as f32 - range.start as f32) * ROW_H;
                ui.scroll_to_rect(
                    Rect::from_min_size(pos2(area.left(), top), vec2(1.0, ROW_H)),
                    None,
                );
            }
            for (index, row) in range.clone().zip(&rows[range]) {
                let current = cursor == Some(index);
                match row {
                    Row::ConnGroup {
                        name,
                        dim,
                        kind,
                        count,
                        connected,
                        open,
                    } => {
                        let meta = view.group_meta.get(name);
                        let group_color = meta
                            .and_then(|m| TabColor::ALL.get(m.color as usize))
                            .and_then(|c| c.rgb())
                            .or_else(|| {
                                (*dim == ConnectionGroupBy::Environment)
                                    .then(|| env_accent_color(name, &p))
                                    .flatten()
                            })
                            .or_else(|| {
                                (*dim == ConnectionGroupBy::Group)
                                    .then(|| crate::theme::env_tab_color(name).and_then(|tc| tc.rgb()))
                                    .flatten()
                            });
                        let is_pinned = meta.is_some_and(|m| m.pinned);
                        let (rect, response) = ui.allocate_exact_size(
                            vec2(ui.available_width(), ROW_H + 2.0),
                            Sense::click_and_drag(),
                        );
                        if response.drag_started() {
                            match dim {
                                ConnectionGroupBy::Group | ConnectionGroupBy::Environment => {
                                    state.drag = Some(SidebarDrag::Group(name.clone()));
                                }
                                ConnectionGroupBy::Engine => {
                                    if let Some(k) = kind {
                                        state.drag = Some(SidebarDrag::Engine(*k));
                                    }
                                }
                                _ => {}
                            }
                        }
                        if let Some(pos) = pointer_pos
                            && rect.contains(pos)
                        {
                            match &state.drag {
                                Some(SidebarDrag::Connection(_))
                                    if *dim == ConnectionGroupBy::Group =>
                                {
                                    drop_target = Some(DropTarget::IntoGroup {
                                        group: if name == "Ungrouped" {
                                            String::new()
                                        } else {
                                            name.clone()
                                        },
                                        rect,
                                    });
                                }
                                Some(SidebarDrag::Group(drag_g))
                                    if drag_g != name
                                        && matches!(
                                            dim,
                                            ConnectionGroupBy::Group
                                                | ConnectionGroupBy::Environment
                                        ) =>
                                {
                                    let after = pos.y > rect.center().y;
                                    drop_target = Some(DropTarget::GroupSlot {
                                        target_group: name.clone(),
                                        after,
                                        line_y: if after { rect.bottom() } else { rect.top() },
                                        left: rect.left() + 4.0,
                                        right: rect.right() - 4.0,
                                    });
                                }
                                Some(SidebarDrag::Engine(drag_k))
                                    if *dim == ConnectionGroupBy::Engine
                                        && kind.is_some_and(|k| k != *drag_k) =>
                                {
                                    if let Some(k) = kind {
                                        let after = pos.y > rect.center().y;
                                        drop_target = Some(DropTarget::EngineSlot {
                                            target_kind: *k,
                                            after,
                                            line_y: if after { rect.bottom() } else { rect.top() },
                                            left: rect.left() + 4.0,
                                            right: rect.right() - 4.0,
                                        });
                                    }
                                }
                                _ => {}
                            }
                        }
                        response.widget_info(|| {
                            egui::WidgetInfo::labeled(egui::Role::Button, true, name)
                        });
                        if response.hovered() {
                            ui.painter().rect_filled(rect, Radius::SM, p.hover);
                        }
                        if let Some(c) = group_color {
                            let bar = Rect::from_center_size(
                                pos2(rect.left() + 1.5, rect.center().y),
                                vec2(2.5, (rect.height() - 8.0).max(10.0)),
                            );
                            ui.painter().rect_filled(bar, 1.25, c);
                        }
                        let cy = rect.center().y;
                        let mut x = rect.left() + 2.0;
                        let chev = Rect::from_center_size(pos2(x + 7.0, cy), vec2(14.0, 14.0));
                        widgets::paint_icon(
                            ui.painter(),
                            chev,
                            if *open { Icon::ChevronDown } else { Icon::ChevronRight },
                            p.text_dim,
                        );
                        x += 16.0;
                        let folder_rect = Rect::from_center_size(pos2(x + 7.0, cy), vec2(14.0, 14.0));
                        if let Some(k) = kind {
                            widgets::paint_engine_icon(ui.painter(), folder_rect, *k);
                        } else {
                            widgets::paint_icon(
                                ui.painter(),
                                folder_rect,
                                Icon::Folder,
                                group_color.unwrap_or(p.text_dim),
                            );
                        }
                        x += 20.0;
                        if is_pinned {
                            let star = Rect::from_center_size(pos2(x + 4.0, cy), vec2(10.0, 10.0));
                            widgets::paint_icon(ui.painter(), star, Icon::StarFilled, p.modified);
                            x += 14.0;
                        }
                        let count_text = if *connected > 0 {
                            format!("{connected}/{count}")
                        } else {
                            count.to_string()
                        };
                        let count_galley = ui.painter().layout_no_wrap(
                            count_text,
                            FontId::proportional(TextSize::XS),
                            p.text_dim,
                        );
                        let dot_space = if *connected > 0 { 9.0 } else { 0.0 };
                        let count_w = count_galley.size().x + dot_space;
                        let mut text_x = rect.right() - 6.0 - count_w;
                        if *connected > 0 {
                            ui.painter()
                                .circle_filled(pos2(text_x + 2.5, cy), 2.5, p.added);
                            text_x += dot_space;
                        }
                        ui.painter().galley(
                            pos2(text_x, cy - count_galley.size().y / 2.0),
                            count_galley,
                            p.text_dim,
                        );
                        let label_right = rect.right() - 6.0 - count_w - 6.0;
                        ui.painter()
                            .with_clip_rect(Rect::from_min_max(pos2(x, rect.top()), pos2(label_right, rect.bottom())))
                            .text(
                                pos2(x, cy),
                                Align2::LEFT_CENTER,
                                name,
                                semibold(TextSize::SM),
                                p.text,
                            );

                        if response.clicked() {
                            if searching {
                                if !state.conn_group_search_collapsed.remove(name) {
                                    state.conn_group_search_collapsed.insert(name.clone());
                                }
                            } else {
                                if !view.collapsed_groups.remove(name) {
                                    view.collapsed_groups.insert(name.clone());
                                }
                                actions.push(SidebarAction::SettingsChanged);
                            }
                        }
                        let mut tip = format!("{name} ({connected}/{count} connected)");
                        if let Some(m) = meta
                            && !m.notes.trim().is_empty()
                        {
                            tip.push_str("\n\n");
                            tip.push_str(m.notes.trim());
                        }
                        let resp = response.on_hover_text(tip);
                        resp.context_menu(|ui| {
                            ui.set_min_width(205.0);
                            if ui.button("Copy name").clicked() {
                                ui.ctx().copy_text(name.clone());
                                ui.close();
                            }
                            if view.group_by == ConnectionGroupBy::Group {
                                ui.separator();
                                if ui.button("Connect all").clicked() {
                                    actions.push(SidebarAction::ConnectGroup(name.clone()));
                                    ui.close();
                                }
                                if ui.button("Disconnect all").clicked() {
                                    actions.push(SidebarAction::DisconnectGroup(name.clone()));
                                    ui.close();
                                }
                                ui.separator();
                                if ui.button("Move group up").clicked() {
                                    actions.push(SidebarAction::MoveGroupDelta(name.clone(), -1));
                                    ui.close();
                                }
                                if ui.button("Move group down").clicked() {
                                    actions.push(SidebarAction::MoveGroupDelta(name.clone(), 1));
                                    ui.close();
                                }
                                if name != "Ungrouped" {
                                    if ui.button("New connection in group…").clicked() {
                                        actions.push(SidebarAction::NewConnectionInGroup(name.clone()));
                                        ui.close();
                                    }
                                    ui.separator();
                                    if ui
                                        .button(if is_pinned {
                                            "Unpin group"
                                        } else {
                                            "Pin group to top"
                                        })
                                        .clicked()
                                    {
                                        actions.push(SidebarAction::ToggleGroupPin(name.clone()));
                                        ui.close();
                                    }
                                    let current_color = meta.map_or(0, |m| m.color);
                                    ui.menu_button("Set colour", |ui| {
                                        if let Some(idx) = color_swatch_menu(ui, current_color, &p) {
                                            actions.push(SidebarAction::SetGroupColor(
                                                name.clone(),
                                                idx,
                                            ));
                                        }
                                    });
                                    ui.menu_button("Safety", |ui| {
                                        if ui.button("Set all read-only").clicked() {
                                            actions.push(SidebarAction::SetGroupReadOnly(
                                                name.clone(),
                                                true,
                                            ));
                                            ui.close();
                                        }
                                        if ui.button("Set all writable").clicked() {
                                            actions.push(SidebarAction::SetGroupReadOnly(
                                                name.clone(),
                                                false,
                                            ));
                                            ui.close();
                                        }
                                    });
                                    ui.separator();
                                    if ui.button("Edit group…").clicked() {
                                        actions.push(SidebarAction::PromptRenameGroup(name.clone()));
                                        ui.close();
                                    }
                                    if ui.button("Delete group (ungroup)").clicked() {
                                        actions.push(SidebarAction::DeleteGroup(name.clone()));
                                        ui.close();
                                    }
                                }
                            }
                        });
                    }
                    Row::ConnSubGroup {
                        path_key,
                        parent_group,
                        label,
                        dim,
                        kind,
                        depth,
                        conn_ids,
                        count,
                        connected,
                        open,
                    } => {
                        let indent_px = (*depth as f32) * INDENT;
                        let accent = (*dim == ConnectionGroupBy::Environment)
                            .then(|| env_accent_color(label, &p))
                            .flatten()
                            .unwrap_or(p.text_dim);
                        let (rect, response) = ui.allocate_exact_size(
                            vec2(ui.available_width(), ROW_H),
                            Sense::click_and_drag(),
                        );
                        response.widget_info(|| {
                            egui::WidgetInfo::labeled(egui::Role::Button, true, label)
                        });
                        if *dim == ConnectionGroupBy::Engine
                            && let Some(k) = kind
                            && response.drag_started()
                        {
                            state.drag = Some(SidebarDrag::Engine(*k));
                        }
                        if let Some(pos) = pointer_pos
                            && rect.contains(pos)
                        {
                            match &state.drag {
                                Some(SidebarDrag::Connection(_))
                                    if view.effective_levels().first().copied()
                                        == Some(ConnectionGroupBy::Group) =>
                                {
                                    drop_target = Some(DropTarget::IntoGroup {
                                        group: if parent_group == "Ungrouped" {
                                            String::new()
                                        } else {
                                            parent_group.clone()
                                        },
                                        rect,
                                    });
                                }
                                Some(SidebarDrag::Engine(drag_k))
                                    if *dim == ConnectionGroupBy::Engine
                                        && kind.is_some_and(|k| k != *drag_k) =>
                                {
                                    if let Some(k) = kind {
                                        let after = pos.y > rect.center().y;
                                        drop_target = Some(DropTarget::EngineSlot {
                                            target_kind: *k,
                                            after,
                                            line_y: if after { rect.bottom() } else { rect.top() },
                                            left: rect.left() + indent_px + 4.0,
                                            right: rect.right() - 4.0,
                                        });
                                    }
                                }
                                _ => {}
                            }
                        }

                        if response.hovered() {
                            ui.painter().rect_filled(rect, Radius::SM, p.hover);
                        }
                        for d in 0..*depth {
                            let gx = rect.left() + 2.0 + d as f32 * INDENT + 7.0;
                            ui.painter().line_segment(
                                [pos2(gx, rect.top()), pos2(gx, rect.bottom())],
                                Stroke::new(1.0, p.border.gamma_multiply(0.5)),
                            );
                        }

                        let cy = rect.center().y;
                        let mut x = rect.left() + 2.0 + indent_px;
                        let chev = Rect::from_center_size(pos2(x + 7.0, cy), vec2(14.0, 14.0));
                        widgets::paint_icon(
                            ui.painter(),
                            chev,
                            if *open { Icon::ChevronDown } else { Icon::ChevronRight },
                            p.text_dim,
                        );
                        x += 16.0;
                        let icon_rect = Rect::from_center_size(pos2(x + 7.0, cy), vec2(14.0, 14.0));
                        if let Some(k) = kind {
                            widgets::paint_engine_icon(ui.painter(), icon_rect, *k);
                        } else {
                            widgets::paint_icon(ui.painter(), icon_rect, Icon::Folder, accent);
                        }
                        x += 20.0;

                        let count_text = if *connected > 0 {
                            format!("{connected}/{count}")
                        } else {
                            count.to_string()
                        };
                        let count_galley = ui.painter().layout_no_wrap(
                            count_text,
                            FontId::proportional(TextSize::XS),
                            p.text_dim,
                        );
                        let dot_space = if *connected > 0 { 9.0 } else { 0.0 };
                        let count_w = count_galley.size().x + dot_space;
                        let mut text_x = rect.right() - 6.0 - count_w;
                        if *connected > 0 {
                            ui.painter()
                                .circle_filled(pos2(text_x + 2.5, cy), 2.5, p.added);
                            text_x += dot_space;
                        }
                        ui.painter().galley(
                            pos2(text_x, cy - count_galley.size().y / 2.0),
                            count_galley,
                            p.text_dim,
                        );
                        let label_right = rect.right() - 6.0 - count_w - 6.0;
                        ui.painter()
                            .with_clip_rect(Rect::from_min_max(
                                pos2(x, rect.top()),
                                pos2(label_right, rect.bottom()),
                            ))
                            .text(
                                pos2(x, cy),
                                Align2::LEFT_CENTER,
                                label,
                                semibold(TextSize::XS),
                                p.text_dim,
                            );

                        if response.clicked() {
                            if searching {
                                if !state.conn_group_search_collapsed.remove(path_key) {
                                    state.conn_group_search_collapsed.insert(path_key.clone());
                                }
                            } else {
                                if !view.collapsed_groups.remove(path_key) {
                                    view.collapsed_groups.insert(path_key.clone());
                                }
                                actions.push(SidebarAction::SettingsChanged);
                            }
                        }
                        let tip = format!("{parent_group} · {label} ({connected}/{count} connected)");
                        response.on_hover_text(tip).context_menu(|ui| {
                            ui.set_min_width(185.0);
                            if ui.button("Connect all").clicked() {
                                actions.push(SidebarAction::ConnectIds(conn_ids.clone()));
                                ui.close();
                            }
                            if ui.button("Disconnect all").clicked() {
                                actions.push(SidebarAction::DisconnectIds(conn_ids.clone()));
                                ui.close();
                            }
                            ui.separator();
                            if ui.button("Copy name").clicked() {
                                ui.ctx().copy_text(label.clone());
                                ui.close();
                            }
                        });
                    }
                    Row::Connection(i, depth, marks) => {
                        let config = &connections[*i];
                        let key = SessionKey {
                            conn_id: config.id.clone(),
                            database: String::new(),
                        };
                        let session = sessions.get(&key);
                        let has_dbs = session.is_some_and(|s| !s.databases.is_empty())
                            || catalog.databases_for(&config.id).is_some_and(|d| !d.is_empty());
                        let has_visible_dbs = matches!(
                            rows.get(index + 1),
                            Some(Row::Database(db_key, _, _)) if db_key.conn_id == config.id
                        );
                        let open = if searching {
                            has_visible_dbs
                        } else {
                            state.expanded.contains(&key) && has_dbs
                        };
                        let chevron = (session.is_none() || has_dbs).then_some(open);
                        let is_selected = state.selected_source.as_ref() == Some(&key);
                        let mut trailing_parts = Vec::new();
                        if config.read_only {
                            trailing_parts.push("RO".to_string());
                        }
                        if !config.tags.is_empty() && view.group_by != ConnectionGroupBy::Tag {
                            trailing_parts.push(config.tags[0].clone());
                        }
                        let trailing = trailing_parts.join(" · ");
                        let conn_color = crate::theme::effective_connection_color(
                            config,
                            &view.group_meta,
                        );
                        let status_ref = session.map(|s| &s.status);
                        let reserve = status_pill_reserve(ui, status_ref, &p);
                        let line = Line::show_with_accent_and_reserve(
                            ui,
                            *depth,
                            chevron,
                            Some((Icon::Database, egui::Color32::TRANSPARENT)),
                            &config.name,
                            &trailing,
                            true,
                            is_selected,
                            marks,
                            None,
                            reserve,
                        );
                        let badge_x = line.rect.left() + 27.0 + (*depth as f32 * INDENT);
                        let badge = Rect::from_center_size(
                            pos2(badge_x, line.rect.center().y),
                            vec2(20.0, 16.0),
                        );
                        widgets::engine_badge_with_color(ui, badge, config.kind, conn_color);
                        if let Some(status) = status_ref {
                            paint_status_pill(ui, line.rect, status, &p);
                        }
                        if config.pinned {
                            let star = Rect::from_center_size(
                                pos2(line.rect.left() + 7.0 + (*depth as f32 * INDENT), line.rect.top() + 6.0),
                                vec2(9.0, 9.0),
                            );
                            widgets::paint_icon(ui.painter(), star, Icon::StarFilled, p.modified);
                        }
                        if line.response.drag_started() {
                            state.drag = Some(SidebarDrag::Connection(config.id.clone()));
                        }
                        if let Some(pos) = pointer_pos
                            && line.rect.contains(pos)
                            && let Some(SidebarDrag::Connection(drag_id)) = &state.drag
                            && drag_id != &config.id
                        {
                            let after = pos.y > line.rect.center().y;
                            drop_target = Some(DropTarget::ConnectionSlot {
                                target_id: config.id.clone(),
                                after,
                                line_y: if after {
                                    line.rect.bottom()
                                } else {
                                    line.rect.top()
                                },
                                left: line.rect.left() + 4.0 + (*depth as f32 * INDENT),
                                right: line.rect.right() - 4.0,
                            });
                        }
                        if line.response.clicked() {
                            if has_dbs && line.chevron_clicked(*depth) {
                                if searching {
                                    if !state.conn_search_collapsed.remove(&key) {
                                        if has_visible_dbs {
                                            state.conn_search_collapsed.insert(key.clone());
                                        } else {
                                            state.expanded.insert(key.clone());
                                        }
                                    }
                                } else {
                                    toggle(&mut state.expanded, &key);
                                }
                            } else {
                                state.selected_source = Some(key.clone());
                                state.selected_tables.clear();
                                if session.is_none() {
                                    state.expanded.insert(key.clone());
                                    state.conn_search_collapsed.remove(&key);
                                    actions.push(SidebarAction::Connect(key.clone()));
                                } else if has_dbs {
                                    if searching {
                                        if is_selected {
                                            if !state.conn_search_collapsed.remove(&key) {
                                                if has_visible_dbs {
                                                    state.conn_search_collapsed.insert(key.clone());
                                                } else {
                                                    state.expanded.insert(key.clone());
                                                }
                                            }
                                        } else {
                                            state.conn_search_collapsed.remove(&key);
                                            state.expanded.insert(key.clone());
                                        }
                                    } else if is_selected {
                                        toggle(&mut state.expanded, &key);
                                    } else {
                                        state.expanded.insert(key.clone());
                                    }
                                }
                            }
                        }
                        let groups = existing_groups(connections);
                        line.response
                            .on_hover_text(connection_tooltip(config, session))
                            .context_menu(|ui| {
                                ui.set_min_width(200.0);
                                let mut picked = None;
                                if session.is_none() {
                                    if ui.button("Connect").clicked() {
                                        picked = Some(SidebarAction::Connect(key.clone()));
                                    }
                                } else {
                                    let is_mongo = config.kind == nightdb_core::model::DbKind::Mongo;
                                    let query_lbl = if is_mongo { "New Mongo query" } else { "New SQL query" };
                                    if ui.button(query_lbl).clicked() {
                                        picked = Some(SidebarAction::NewQuery(key.clone()));
                                    }
                                    if !is_mongo {
                                        if ui.button("New query designer").clicked() {
                                            picked = Some(SidebarAction::NewQueryDesigner(key.clone()));
                                        }
                                        if ui.button("ER Diagram").clicked() {
                                            picked = Some(SidebarAction::OpenErDiagram(key.clone()));
                                        }
                                    }
                                    if is_mongo {
                                        if ui.button("Create Database…").clicked() {
                                            picked = Some(SidebarAction::CreateMongoDatabase(key.clone()));
                                        }
                                        if ui.button("Paste Database").clicked() {
                                            picked = Some(SidebarAction::PasteCollections(key.clone()));
                                        }
                                    } else {
                                        if matches!(
                                            config.kind,
                                            DbKind::Postgres | DbKind::Mysql | DbKind::Mssql
                                        ) && ui.button("Create Database…").clicked()
                                        {
                                            picked = Some(SidebarAction::CreateDatabase(key.clone()));
                                        }
                                        if config.kind == DbKind::Sqlite {
                                            if ui.button("Create Table…").clicked() {
                                                picked = Some(SidebarAction::CreateTable(key.clone()));
                                            }
                                            if ui.button("Database Settings…").clicked() {
                                                picked = Some(SidebarAction::DatabaseSettings(key.clone()));
                                            }
                                        }
                                        if ui.button("Storage & Maintenance…").clicked() {
                                            picked = Some(SidebarAction::OpenDbTools(
                                                key.clone(),
                                                crate::db_admin_dialog::DbToolsTab::Storage,
                                            ));
                                        }
                                        if config.kind != DbKind::Sqlite
                                            && ui.button("Activity Monitor…").clicked()
                                        {
                                            picked = Some(SidebarAction::OpenDbTools(
                                                key.clone(),
                                                crate::db_admin_dialog::DbToolsTab::Activity,
                                            ));
                                        }
                                        if config.kind == DbKind::Mysql {
                                            if ui.button("Import Database(s) from SQL / ZIP…").clicked() {
                                                picked = Some(SidebarAction::ImportDatabases(key.clone()));
                                            }
                                        }
                                    }
                                    if ui.button("Refresh").clicked() {
                                        picked = Some(SidebarAction::Refresh(key.clone()));
                                    }
                                    if ui.button("Index all databases").clicked() {
                                        picked = Some(SidebarAction::IndexCatalog(config.id.clone()));
                                    }
                                    if ui.button("Disconnect").clicked() {
                                        picked = Some(SidebarAction::Disconnect(config.id.clone()));
                                    }
                                }
                                if session.is_none()
                                    && config.kind != nightdb_core::model::DbKind::Sqlite
                                    && ui.button("Index all databases").clicked()
                                {
                                    picked = Some(SidebarAction::IndexCatalog(config.id.clone()));
                                }
                                ui.separator();
                                if ui
                                    .button(if config.pinned {
                                        "Unpin favorite"
                                    } else {
                                        "Pin to top"
                                    })
                                    .clicked()
                                {
                                    picked = Some(SidebarAction::TogglePin(config.id.clone()));
                                }
                                ui.menu_button("Move to group", |ui| {
                                    ui.set_min_width(160.0);
                                    for g in &groups {
                                        let active = config.group.trim() == g;
                                        if ui.selectable_label(active, g).clicked() {
                                            picked = Some(SidebarAction::SetGroup(
                                                config.id.clone(),
                                                g.clone(),
                                            ));
                                            ui.close();
                                        }
                                    }
                                    if !groups.is_empty() {
                                        ui.separator();
                                    }
                                    if ui.button("New group…").clicked() {
                                        picked = Some(SidebarAction::PromptNewGroupFor(
                                            config.id.clone(),
                                        ));
                                        ui.close();
                                    }
                                    if !config.group.trim().is_empty()
                                        && ui.button("Remove from group").clicked()
                                    {
                                        picked = Some(SidebarAction::SetGroup(
                                            config.id.clone(),
                                            String::new(),
                                        ));
                                        ui.close();
                                    }
                                });
                                ui.menu_button("Set environment", |ui| {
                                    ui.set_min_width(150.0);
                                    let is_auto = config.environment.trim().is_empty();
                                    if ui
                                        .selectable_label(
                                            is_auto,
                                            format!("Auto ({})", config.detect_environment()),
                                        )
                                        .clicked()
                                    {
                                        picked = Some(SidebarAction::SetEnvironment(
                                            config.id.clone(),
                                            String::new(),
                                        ));
                                        ui.close();
                                    }
                                    ui.separator();
                                    for env in ["Prod", "Staging", "Test", "Dev", "Local", "Other"]
                                    {
                                        let active = config.environment.trim() == env;
                                        if ui.selectable_label(active, env).clicked() {
                                            picked = Some(SidebarAction::SetEnvironment(
                                                config.id.clone(),
                                                env.to_string(),
                                            ));
                                            ui.close();
                                        }
                                    }
                                });
                                ui.menu_button("Set colour", |ui| {
                                    if let Some(idx) = color_swatch_menu(ui, config.color, &p) {
                                        picked = Some(SidebarAction::SetColor(
                                            config.id.clone(),
                                            idx,
                                        ));
                                    }
                                });
                                if ui
                                    .button(if config.read_only {
                                        "Disable read-only"
                                    } else {
                                        "Enable read-only"
                                    })
                                    .clicked()
                                {
                                    picked = Some(SidebarAction::ToggleReadOnly(config.id.clone()));
                                }
                                if view.sort_by == ConnectionSortBy::Manual {
                                    ui.separator();
                                    if ui.button("Move up").clicked() {
                                        picked = Some(SidebarAction::MoveConnection(
                                            config.id.clone(),
                                            -1,
                                        ));
                                    }
                                    if ui.button("Move down").clicked() {
                                        picked = Some(SidebarAction::MoveConnection(
                                            config.id.clone(),
                                            1,
                                        ));
                                    }
                                }
                                ui.separator();
                                if ui.button("Copy name").clicked() {
                                    ui.ctx().copy_text(config.name.clone());
                                    ui.close();
                                }
                                if ui.button("Copy URI").clicked() {
                                    ui.ctx().copy_text(config.connection_uri());
                                    ui.close();
                                }
                                if ui.button("Edit…").clicked() {
                                    picked = Some(SidebarAction::EditConnection(config.id.clone()));
                                }
                                if ui.button("Duplicate").clicked() {
                                    picked =
                                        Some(SidebarAction::DuplicateConnection(config.id.clone()));
                                }
                                if ui.button("Delete").clicked() {
                                    picked =
                                        Some(SidebarAction::DeleteConnection(config.id.clone()));
                                }
                                if let Some(action) = picked {
                                    actions.push(action);
                                    ui.close();
                                }
                            });
                    }
                    Row::Database(key, depth, marks) => {
                        let is_selected = state.selected_source.as_ref() == Some(key)
                            || state.selected_databases.contains(key);
                        let db_session = sessions.get(key);
                        let is_connected_db = db_session.is_some();
                        let is_cached_db = !is_connected_db && catalog.schema_for(key).is_some();
                        let db_status = db_session.and_then(|s| match s.status {
                            SessionStatus::Connecting | SessionStatus::Failed(_) => Some(&s.status),
                            SessionStatus::Ready => None,
                        });
                        let db_size = view
                            .show_database_sizes
                            .then(|| catalog.database_size_for(key))
                            .flatten();
                        let size_text = db_size.map(crate::db_admin_dialog::format_bytes_compact);
                        let trailing = if db_status.is_some() {
                            String::new()
                        } else if is_connected_db {
                            size_text.unwrap_or_default()
                        } else if is_cached_db {
                            match size_text {
                                Some(sz) => format!("{sz} · cached"),
                                None => "cached".to_string(),
                            }
                        } else {
                            match size_text {
                                Some(sz) => format!("{sz} · offline"),
                                None => "offline".to_string(),
                            }
                        };
                        let reserve = status_pill_reserve(ui, db_status, &p);
                        let line = Line::show_with_accent_and_reserve(
                            ui,
                            *depth,
                            None,
                            Some((Icon::Database, if is_selected { p.accent } else { p.text_dim })),
                            &key.database,
                            &trailing,
                            is_selected,
                            is_selected,
                            marks,
                            None,
                            reserve,
                        );
                        if db_status.is_none()
                            && let Some(bytes) = db_size
                            && bytes > 0
                        {
                            let max_bytes = catalog
                                .database_sizes
                                .iter()
                                .filter(|(k, _)| k.conn_id == key.conn_id)
                                .map(|(_, &v)| v)
                                .max()
                                .unwrap_or(bytes);
                            if max_bytes > 0 {
                                let ratio = (bytes as f32 / max_bytes as f32).clamp(0.0, 1.0);
                                let bar_w = (ratio * 52.0).max(2.0);
                                let bar_right = line.rect.right() - 4.0 - reserve;
                                let bar_rect = Rect::from_min_max(
                                    pos2(bar_right - bar_w, line.rect.bottom() - 3.0),
                                    pos2(bar_right, line.rect.bottom() - 1.5),
                                );
                                ui.painter().rect_filled(
                                    bar_rect,
                                    1.0,
                                    p.accent.gamma_multiply(0.55),
                                );
                            }
                        }
                        if let Some(status) = db_status {
                            paint_status_pill(ui, line.rect, status, &p);
                        }
                        if line.response.double_clicked() {
                            state.selected_source = Some(key.clone());
                            state.selected_tables.clear();
                            if !is_connected_db {
                                actions.push(SidebarAction::Connect(key.clone()));
                            }
                        } else if line.response.clicked() {
                            let mods = ui.input(|i| i.modifiers);
                            if mods.ctrl || mods.command {
                                if state.selected_databases.is_empty()
                                    && let Some(prev) = state.selected_source.clone()
                                    && !prev.database.is_empty()
                                    && prev.conn_id == key.conn_id
                                {
                                    state.selected_databases.insert(prev);
                                }
                                if !state.selected_databases.insert(key.clone()) {
                                    state.selected_databases.remove(key);
                                }
                                state.last_database_anchor = Some(key.clone());
                            } else if mods.shift
                                && let Some(anchor) = state.last_database_anchor.clone()
                                && anchor.conn_id == key.conn_id
                            {
                                state.selected_databases.clear();
                                let db_keys: Vec<SessionKey> = rows
                                    .iter()
                                    .filter_map(|r| match r {
                                        Row::Database(k, _, _) if k.conn_id == key.conn_id => {
                                            Some(k.clone())
                                        }
                                        _ => None,
                                    })
                                    .collect();
                                if let (Some(a), Some(b)) = (
                                    db_keys.iter().position(|k| k == &anchor),
                                    db_keys.iter().position(|k| k == key),
                                ) {
                                    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                                    for k in &db_keys[lo..=hi] {
                                        state.selected_databases.insert(k.clone());
                                    }
                                } else {
                                    state.selected_databases.insert(key.clone());
                                }
                            } else {
                                state.selected_databases.clear();
                                state.selected_databases.insert(key.clone());
                                state.last_database_anchor = Some(key.clone());
                            }
                            state.selected_source = Some(key.clone());
                            state.selected_tables.clear();
                            // Single click shows cached schema offline; if uncached and server is connected, connect.
                            let server_key = SessionKey {
                                conn_id: key.conn_id.clone(),
                                database: String::new(),
                            };
                            if !is_connected_db && !is_cached_db && sessions.contains_key(&server_key) {
                                actions.push(SidebarAction::Connect(key.clone()));
                            }
                        }
                        line.response.context_menu(|ui| {
                            if !is_connected_db && ui.button("Connect").clicked() {
                                actions.push(SidebarAction::Connect(key.clone()));
                                ui.close();
                            }
                            let is_mongo_db = connections
                                .iter()
                                .find(|c| c.id == key.conn_id)
                                .is_some_and(|c| c.kind == nightdb_core::model::DbKind::Mongo);
                            let db_query_lbl = if is_mongo_db { "New Mongo query" } else { "New SQL query" };
                            if ui.button(db_query_lbl).clicked() {
                                actions.push(SidebarAction::NewQuery(key.clone()));
                                ui.close();
                            }
                            if !is_mongo_db {
                                if ui.button("Create Table…").clicked() {
                                    actions.push(SidebarAction::CreateTable(key.clone()));
                                    ui.close();
                                }
                                if ui.button("New query designer").clicked() {
                                    actions.push(SidebarAction::NewQueryDesigner(key.clone()));
                                    ui.close();
                                }
                                if ui.button("ER Diagram").clicked() {
                                    actions.push(SidebarAction::OpenErDiagram(key.clone()));
                                    ui.close();
                                }
                                ui.separator();
                                if ui.button("Database Settings…").clicked() {
                                    actions.push(SidebarAction::DatabaseSettings(key.clone()));
                                    ui.close();
                                }
                                if ui.button("Storage & Maintenance…").clicked() {
                                    actions.push(SidebarAction::OpenDbTools(
                                        key.clone(),
                                        crate::db_admin_dialog::DbToolsTab::Storage,
                                    ));
                                    ui.close();
                                }
                                let db_kind = connections
                                    .iter()
                                    .find(|c| c.id == key.conn_id)
                                    .map(|c| c.kind);
                                let mut selected_db_keys: Vec<SessionKey> =
                                    if state.selected_databases.contains(key) {
                                        state
                                            .selected_databases
                                            .iter()
                                            .filter(|k| {
                                                k.conn_id == key.conn_id && !k.database.is_empty()
                                            })
                                            .cloned()
                                            .collect()
                                    } else {
                                        Vec::new()
                                    };
                                if selected_db_keys.is_empty() {
                                    selected_db_keys.push(key.clone());
                                } else {
                                    selected_db_keys.sort_by(|a, b| a.database.cmp(&b.database));
                                }
                                if db_kind != Some(DbKind::Sqlite)
                                    && ui.button("Activity Monitor…").clicked()
                                {
                                    actions.push(SidebarAction::OpenDbTools(
                                        key.clone(),
                                        crate::db_admin_dialog::DbToolsTab::Activity,
                                    ));
                                    ui.close();
                                }
                                if matches!(db_kind, Some(DbKind::Postgres | DbKind::Mssql))
                                    && ui.button("Rename Database…").clicked()
                                {
                                    actions.push(SidebarAction::RenameDatabase(key.clone()));
                                    ui.close();
                                }
                                let drop_lbl = if selected_db_keys.len() > 1 {
                                    format!("Drop {} Databases…", selected_db_keys.len())
                                } else {
                                    "Drop Database…".to_string()
                                };
                                if matches!(
                                    db_kind,
                                    Some(DbKind::Postgres | DbKind::Mysql | DbKind::Mssql)
                                ) && ui.button(drop_lbl).clicked()
                                {
                                    actions.push(SidebarAction::DropDatabase(
                                        selected_db_keys.clone(),
                                    ));
                                    ui.close();
                                }
                                let is_mysql_db = db_kind == Some(DbKind::Mysql);
                                if is_mysql_db {
                                    ui.separator();
                                    let export_lbl = if selected_db_keys.len() > 1 {
                                        format!("Export {} Databases…", selected_db_keys.len())
                                    } else {
                                        "Export Database…".to_string()
                                    };
                                    if ui.button(export_lbl).clicked() {
                                        actions.push(SidebarAction::ExportDatabases(
                                            selected_db_keys.clone(),
                                        ));
                                        ui.close();
                                    }
                                    if ui.button(format!("Import SQL into `{}`…", key.database)).clicked() {
                                        actions.push(SidebarAction::ImportIntoDatabase(key.clone()));
                                        ui.close();
                                    }
                                }
                            }
                            if is_mongo_db {
                                let mut selected_db_keys: Vec<SessionKey> =
                                    if state.selected_databases.contains(key) {
                                        state
                                            .selected_databases
                                            .iter()
                                            .filter(|k| {
                                                k.conn_id == key.conn_id && !k.database.is_empty()
                                            })
                                            .cloned()
                                            .collect()
                                    } else {
                                        Vec::new()
                                    };
                                if selected_db_keys.is_empty() {
                                    selected_db_keys.push(key.clone());
                                } else {
                                    selected_db_keys.sort_by(|a, b| a.database.cmp(&b.database));
                                }
                                if ui.button("Create Collection…").clicked() {
                                    actions.push(SidebarAction::CreateMongoCollection(key.clone()));
                                    ui.close();
                                }
                                if ui.button("Copy Database").clicked() {
                                    actions.push(SidebarAction::CopyDatabase(key.clone()));
                                    ui.close();
                                }
                                if ui.button("Paste Collection(s)").clicked() {
                                    actions.push(SidebarAction::PasteCollections(key.clone()));
                                    ui.close();
                                }
                                if ui.button("Rename Database…").clicked() {
                                    actions.push(SidebarAction::RenameMongoDatabase(key.clone()));
                                    ui.close();
                                }
                                let drop_lbl = if selected_db_keys.len() > 1 {
                                    format!("Drop {} Databases", selected_db_keys.len())
                                } else {
                                    "Drop Database".to_string()
                                };
                                if ui.button(drop_lbl).clicked() {
                                    actions.push(SidebarAction::DropMongoDatabase(selected_db_keys));
                                    ui.close();
                                }
                            }
                            if ui.button("Refresh").clicked() {
                                actions.push(SidebarAction::Refresh(key.clone()));
                                ui.close();
                            }
                            ui.separator();
                            if ui.button("Copy name").clicked() {
                                ui.ctx().copy_text(key.database.clone());
                                ui.close();
                            }
                        });
                    }
                    Row::Status(key, depth) => {
                        let (text, failed) = match sessions.get(key).map(|s| &s.status) {
                            Some(SessionStatus::Failed(e)) => (e.clone(), true),
                            _ => ("Connecting…".to_string(), false),
                        };
                        let line = Line::show(
                            ui,
                            *depth,
                            None,
                            Some((
                                if failed { Icon::Refresh } else { Icon::History },
                                if failed { p.deleted } else { p.text_dim },
                            )),
                            &text,
                            "",
                            false,
                            false,
                            &[],
                        );
                        if failed {
                            let response = line.response.on_hover_text(format!("{text}\n\nClick to retry"));
                            if response.clicked() {
                                actions.push(SidebarAction::Connect(key.clone()));
                            }
                        }
                    }
                    Row::Group(key, group, count, open, depth) => {
                        let line = Line::show(
                            ui,
                            *depth,
                            Some(*open),
                            None,
                            group.label(),
                            &count.to_string(),
                            true,
                            false,
                            &[],
                        );
                        if line.response.clicked() {
                            let entry = (key.clone(), *group);
                            let set = if searching {
                                &mut state.search_collapsed
                            } else {
                                &mut state.toggled
                            };
                            if !set.remove(&entry) {
                                set.insert(entry);
                            }
                        }
                    }
                    Row::Table(key, i, depth, hit) => {
                        let Some(table) =
                            schema_for(key, sessions, catalog).and_then(|s| s.tables.get(*i))
                        else {
                            continue;
                        };
                        let name = table.display_name();
                        let entry = (key.clone(), name.clone());
                        let open = state.open_tables.contains(&entry);
                        let search_cursor =
                            searching && current && ui.memory(|m| m.has_focus(search_id()));
                        let selected = state.selected_tables.contains(&entry)
                            || active.is_some_and(|(k, n)| k == key && n == &name)
                            || search_cursor;
                        let icon = if table.is_view {
                            (Icon::View, p.conflict)
                        } else {
                            (Icon::Table, p.accent)
                        };
                        let line = Line::show(
                            ui,
                            *depth,
                            Some(open),
                            Some(icon),
                            &name,
                            "",
                            false,
                            selected,
                            hit.as_ref().map_or(&[][..], |h| &h.marks),
                        );
                        if line.chevron_clicked(*depth) {
                            if !state.open_tables.remove(&entry) {
                                state.open_tables.insert(entry.clone());
                            }
                        } else if line.response.double_clicked() {
                            let ctrl = ui.input(|i| i.modifiers.command || i.modifiers.ctrl);
                            if !ctrl {
                                state.selected_source = Some(key.clone());
                                state.selected_tables.clear();
                                state.selected_tables.insert(entry.clone());
                                state.last_table_anchor = Some(entry.clone());
                                actions.push(SidebarAction::OpenTablePermanent(
                                    key.clone(),
                                    table.clone(),
                                ));
                            }
                        } else if line.response.clicked() {
                            if searching
                                && let Some(pos) = results.iter().position(|&i| i == index)
                            {
                                state.selected = pos;
                            }
                            let mods = ui.input(|i| i.modifiers);
                            let ctrl = mods.command || mods.ctrl;
                            state.selected_source = Some(key.clone());
                            // The open table is highlighted too, so it takes part in
                            // a multi-selection that starts next to it.
                            let open_entry = active
                                .filter(|(k, _)| *k == *key)
                                .map(|(k, n)| (k.clone(), n.clone()));
                            if mods.shift {
                                let anchor = state
                                    .last_table_anchor
                                    .clone()
                                    .filter(|(k, _)| k == key)
                                    .or(open_entry)
                                    .unwrap_or_else(|| entry.clone());
                                let names: Vec<String> = rows
                                    .iter()
                                    .filter_map(|r| match r {
                                        Row::Table(k, t, ..) if k == key => {
                                            schema_for(k, sessions, catalog)
                                                .and_then(|s| s.tables.get(*t))
                                                .map(|t| t.display_name())
                                        }
                                        _ => None,
                                    })
                                    .collect();
                                if !ctrl {
                                    state.selected_tables.clear();
                                }
                                match (
                                    names.iter().position(|n| *n == anchor.1),
                                    names.iter().position(|n| *n == name),
                                ) {
                                    (Some(a), Some(b)) => {
                                        for n in &names[a.min(b)..=a.max(b)] {
                                            state.selected_tables.insert((key.clone(), n.clone()));
                                        }
                                        state.last_table_anchor = Some(anchor);
                                    }
                                    _ => {
                                        state.selected_tables.insert(entry.clone());
                                        state.last_table_anchor = Some(entry.clone());
                                    }
                                }
                            } else if ctrl {
                                if !state.selected_tables.iter().any(|(k, _)| k == key)
                                    && let Some(open_entry) = open_entry
                                {
                                    state.selected_tables.insert(open_entry);
                                }
                                if !state.selected_tables.remove(&entry) {
                                    state.selected_tables.insert(entry.clone());
                                }
                                state.last_table_anchor = Some(entry.clone());
                            } else {
                                state.selected_tables.clear();
                                state.selected_tables.insert(entry.clone());
                                state.last_table_anchor = Some(entry.clone());
                                actions.push(SidebarAction::OpenTable(key.clone(), table.clone()));
                            }
                        } else if line.response.dragged() {
                            let moved_enough = ui.input(|i| {
                                match (i.pointer.press_origin(), i.pointer.interact_pos()) {
                                    (Some(orig), Some(cur)) => orig.distance(cur) > 6.0,
                                    _ => false,
                                }
                            });
                            if moved_enough {
                                egui::DragAndDrop::set_payload(
                                    ui.ctx(),
                                    (key.clone(), table.clone()),
                                );
                                if let Some(pos) = ui.ctx().pointer_interact_pos() {
                                    egui::Area::new(egui::Id::unique("sidebar_table_drag_ghost"))
                                        .fixed_pos(pos + vec2(12.0, 12.0))
                                        .order(egui::Order::Tooltip)
                                        .interactable(false)
                                        .show(ui.ctx(), |ui| {
                                            let p = Palette::of(ui);
                                            egui::Frame::new()
                                                .fill(p.panel_bg)
                                                .stroke(egui::Stroke::new(1.0, p.accent))
                                                .corner_radius(egui::CornerRadius::same(4))
                                                .inner_margin(egui::Margin::symmetric(8, 4))
                                                .show(ui, |ui| {
                                                    ui.label(
                                                        RichText::new(format!("+ {name}"))
                                                            .size(TextSize::SM)
                                                            .color(p.text),
                                                    );
                                                });
                                        });
                                }
                            }
                        }
                        line.response.context_menu(|ui| {
                            ui.set_min_width(180.0);
                            let mut pick = |ui: &mut Ui, text: &str, action: SidebarAction| {
                                if ui.button(text).clicked() {
                                    actions.push(action);
                                    ui.close();
                                }
                            };
                            pick(ui, "Open data", SidebarAction::OpenTable(key.clone(), table.clone()));
                            if open_tables.contains(&entry) {
                                pick(
                                    ui,
                                    "Open in new tab",
                                    SidebarAction::OpenTableNewTab(key.clone(), table.clone()),
                                );
                            }
                            pick(
                                ui,
                                "Open structure",
                                SidebarAction::OpenStructure(key.clone(), table.clone()),
                            );
                            let is_mongo_coll = connections
                                .iter()
                                .find(|c| c.id == key.conn_id)
                                .is_some_and(|c| c.kind == nightdb_core::model::DbKind::Mongo);
                            pick(
                                ui,
                                if is_mongo_coll {
                                    "Show collection script"
                                } else {
                                    "Show CREATE SQL"
                                },
                                SidebarAction::OpenDdl(key.clone(), table.clone()),
                            );
                            pick(
                                ui,
                                if is_mongo_coll { "New Mongo query" } else { "New SQL query" },
                                SidebarAction::NewQuery(key.clone()),
                            );
                            if !is_mongo_coll {
                                ui.separator();
                                pick(
                                    ui,
                                    "Add to query designer",
                                    SidebarAction::AddToQueryDesigner(key.clone(), table.clone()),
                                );
                                pick(
                                    ui,
                                    "Design query (new tab)",
                                    SidebarAction::DesignTable(key.clone(), table.clone()),
                                );
                            }
                            ui.separator();
                            if is_mongo_coll
                            {
                                let schema = schema_for(key, sessions, catalog);
                                let mut all_selected: Vec<String> = if state.selected_tables.contains(&entry) {
                                    state
                                        .selected_tables
                                        .iter()
                                        .filter(|(k, _)| k == key)
                                        .map(|(_, n)| n.clone())
                                        .collect()
                                } else {
                                    vec![table.name.clone()]
                                };
                                all_selected.sort();
                                let mut copy_colls = Vec::new();
                                let mut copy_views = Vec::new();
                                for n in &all_selected {
                                    let is_v = schema
                                        .and_then(|s| s.tables.iter().find(|t| t.name == *n))
                                        .is_some_and(|t| t.is_view);
                                    if is_v {
                                        copy_views.push(n.clone());
                                    } else {
                                        copy_colls.push(n.clone());
                                    }
                                }
                                pick(
                                    ui,
                                    if copy_colls.is_empty() && !copy_views.is_empty() {
                                        "Copy View(s)"
                                    } else {
                                        "Copy Collection(s)"
                                    },
                                    SidebarAction::CopyCollections(
                                        key.clone(),
                                        copy_colls.clone(),
                                        copy_views.clone(),
                                    ),
                                );
                                pick(
                                    ui,
                                    "Paste Collection(s)",
                                    SidebarAction::PasteCollections(key.clone()),
                                );
                                if all_selected.len() == 1 && !table.is_view {
                                    pick(
                                        ui,
                                        "Backup Collection…",
                                        SidebarAction::BackupMongoCollection(
                                            key.clone(),
                                            table.name.clone(),
                                        ),
                                    );
                                    pick(
                                        ui,
                                        "Rename Collection…",
                                        SidebarAction::RenameMongoCollection(
                                            key.clone(),
                                            table.name.clone(),
                                        ),
                                    );
                                }
                                if !copy_colls.is_empty() {
                                    pick(
                                        ui,
                                        if copy_colls.len() > 1 {
                                            "Clear Collections"
                                        } else {
                                            "Clear Collection"
                                        },
                                        SidebarAction::ClearMongoCollections(
                                            key.clone(),
                                            copy_colls,
                                        ),
                                    );
                                }
                                pick(
                                    ui,
                                    if table.is_view && copy_views.len() == all_selected.len() {
                                        if all_selected.len() > 1 { "Drop Views" } else { "Drop View" }
                                    } else if all_selected.len() > 1 {
                                        "Drop Collections"
                                    } else {
                                        "Drop Collection"
                                    },
                                    SidebarAction::DropMongoCollections(
                                        key.clone(),
                                        all_selected,
                                    ),
                                );
                                ui.separator();
                            } else {
                                ui.menu_button("Generate SQL", |ui| {
                                    ui.set_min_width(150.0);
                                    pick(
                                        ui,
                                        "SELECT …",
                                        SidebarAction::GenerateTableSql(
                                            key.clone(),
                                            table.clone(),
                                            SqlTemplateKind::Select,
                                        ),
                                    );
                                    if !table.is_view {
                                        pick(
                                            ui,
                                            "INSERT …",
                                            SidebarAction::GenerateTableSql(
                                                key.clone(),
                                                table.clone(),
                                                SqlTemplateKind::Insert,
                                            ),
                                        );
                                        pick(
                                            ui,
                                            "UPDATE …",
                                            SidebarAction::GenerateTableSql(
                                                key.clone(),
                                                table.clone(),
                                                SqlTemplateKind::Update,
                                            ),
                                        );
                                        pick(
                                            ui,
                                            "DELETE …",
                                            SidebarAction::GenerateTableSql(
                                                key.clone(),
                                                table.clone(),
                                                SqlTemplateKind::Delete,
                                            ),
                                        );
                                    }
                                });
                                if !table.is_view {
                                    pick(
                                        ui,
                                        "Generate Sample Rows…",
                                        SidebarAction::GenerateSampleData(key.clone(), table.clone()),
                                    );
                                    pick(
                                        ui,
                                        "Create Index…",
                                        SidebarAction::CreateIndex(key.clone(), table.clone()),
                                    );
                                    pick(
                                        ui,
                                        "Duplicate Table…",
                                        SidebarAction::DuplicateTable(key.clone(), table.clone()),
                                    );
                                    pick(
                                        ui,
                                        "Backup Table…",
                                        SidebarAction::BackupTable(key.clone(), table.clone()),
                                    );
                                }
                                pick(
                                    ui,
                                    if table.is_view { "Rename View…" } else { "Rename Table…" },
                                    SidebarAction::RenameTable(key.clone(), table.clone()),
                                );
                                if !table.is_view {
                                    pick(
                                        ui,
                                        "Truncate Table…",
                                        SidebarAction::TruncateTable(key.clone(), table.clone()),
                                    );
                                }
                                let selected: Vec<TableInfo> =
                                    if state.selected_tables.contains(&entry) {
                                        schema_for(key, sessions, catalog)
                                            .map(|s| {
                                                s.tables
                                                    .iter()
                                                    .filter(|t| {
                                                        state.selected_tables.contains(&(
                                                            key.clone(),
                                                            t.display_name(),
                                                        ))
                                                    })
                                                    .cloned()
                                                    .collect()
                                            })
                                            .unwrap_or_default()
                                    } else {
                                        Vec::new()
                                    };
                                if selected.len() > 1 {
                                    let views = selected.iter().filter(|t| t.is_view).count();
                                    let noun = if views == 0 {
                                        "Tables"
                                    } else if views == selected.len() {
                                        "Views"
                                    } else {
                                        "Objects"
                                    };
                                    let label = format!("Drop {} {noun}…", selected.len());
                                    pick(ui, &label, SidebarAction::DropTables(key.clone(), selected));
                                } else {
                                    pick(
                                        ui,
                                        if table.is_view { "Drop View…" } else { "Drop Table…" },
                                        SidebarAction::DropTable(key.clone(), table.clone()),
                                    );
                                }
                                ui.separator();
                            }
                            if ui.button("Copy name").clicked() {
                                ui.ctx().copy_text(name.clone());
                                ui.close();
                            }
                        });
                    }
                    Row::Column(key, t, c, depth, hit) => {
                        let Some(table) =
                            schema_for(key, sessions, catalog).and_then(|s| s.tables.get(*t))
                        else {
                            continue;
                        };
                        let Some(column) = table.columns.get(*c) else {
                            continue;
                        };
                        let foreign = table
                            .foreign_keys
                            .iter()
                            .any(|f| f.from_column == column.name);
                        let icon = if column.is_primary_key {
                            (Icon::Key, p.modified)
                        } else if foreign {
                            (Icon::Link, p.accent)
                        } else {
                            (Icon::Columns, p.text_dim)
                        };
                        let found = hit
                            .as_ref()
                            .and_then(|h| h.columns.iter().find(|x| x.column == *c));
                        let data_type = column.data_type.to_lowercase();
                        let line = Line::show(
                            ui,
                            *depth,
                            None,
                            Some(icon),
                            &column.name,
                            &data_type,
                            false,
                            current,
                            found.map_or(&[][..], |f| &f.marks),
                        );
                        // A match by type has no letters in the name to light up.
                        if found.is_some_and(|f| f.type_matched) {
                            let dot = pos2(line.rect.right() - 2.0, line.rect.center().y);
                            ui.painter().circle_filled(dot, 2.0, p.accent);
                        }
                        if searching {
                            if line.response.clicked() {
                                if let Some(pos) = results.iter().position(|&i| i == index) {
                                    state.selected = pos;
                                }
                                actions.extend(open_row(row, sessions, catalog));
                            }
                        } else if line.response.double_clicked() {
                            ui.ctx().copy_text(column.name.clone());
                        }
                        line.response.context_menu(|ui| {
                            ui.set_min_width(160.0);
                            if ui.button("Copy name").clicked() {
                                ui.ctx().copy_text(column.name.clone());
                                ui.close();
                            }
                        });
                    }
                    Row::More(key, t, rest, depth) => {
                        let line = Line::show(
                            ui,
                            *depth,
                            None,
                            None,
                            &format!("+{rest} more matching columns"),
                            "",
                            false,
                            false,
                            &[],
                        );
                        if line.response.pointer().clicked()
                            && let Some(table) =
                                schema_for(key, sessions, catalog).and_then(|s| s.tables.get(*t))
                        {
                            state.open_tables.insert((key.clone(), table_key(table)));
                        }
                    }
                    Row::Code(hit, depth) => {
                        let (rect, _) = ui.allocate_exact_size(
                            vec2(ui.available_width(), ROW_H),
                            Sense::hover(),
                        );
                        let x = rect.left() + 18.0 + *depth as f32 * INDENT;
                        ui.painter()
                            .with_clip_rect(Rect::from_min_max(pos2(x, rect.top()), rect.max))
                            .text(
                                pos2(x, rect.center().y),
                                Align2::LEFT_CENTER,
                                hit.code.as_deref().unwrap_or(""),
                                FontId::monospace(TextSize::XS),
                                p.text_dim,
                            );
                    }
                    Row::Routine(key, i, depth, hit) => {
                        let Some(routine) =
                            schema_for(key, sessions, catalog).and_then(|s| s.routines.get(*i))
                        else {
                            continue;
                        };
                        let icon = if routine.kind == RoutineKind::Trigger {
                            (Icon::Trigger, p.modified)
                        } else {
                            (Icon::Function, p.added)
                        };
                        let line = Line::show(
                            ui,
                            *depth,
                            None,
                            Some(icon),
                            &routine.name,
                            routine.table.as_deref().unwrap_or(""),
                            false,
                            current,
                            hit.as_ref().map_or(&[][..], |h| &h.marks),
                        );
                        if line.response.clicked() {
                            if searching
                                && let Some(pos) = results.iter().position(|&i| i == index)
                            {
                                state.selected = pos;
                            }
                            actions.extend(open_row(row, sessions, catalog));
                        }
                        line.response.context_menu(|ui| {
                            ui.set_min_width(160.0);
                            if ui.button("Open definition").clicked() {
                                actions.push(SidebarAction::OpenRoutine(key.clone(), routine.clone()));
                                ui.close();
                            }
                            let drop_lbl = match routine.kind {
                                RoutineKind::Procedure => "Drop Procedure…",
                                RoutineKind::Function => "Drop Function…",
                                RoutineKind::Trigger => "Drop Trigger…",
                            };
                            if ui.button(drop_lbl).clicked() {
                                actions.push(SidebarAction::DropRoutine(key.clone(), routine.clone()));
                                ui.close();
                            }
                            ui.separator();
                            if ui.button("Copy name").clicked() {
                                ui.ctx().copy_text(routine.name.clone());
                                ui.close();
                            }
                        });
                    }
                }
            }
        });

    if let Some(drag) = state.drag.clone() {
        match &drop_target {
            Some(DropTarget::IntoGroup { rect, .. }) => {
                ui.painter().rect_stroke(
                    rect.shrink2(vec2(1.0, 1.0)),
                    Radius::MD,
                    Stroke::new(1.5, p.accent),
                    StrokeKind::Inside,
                );
            }
            Some(
                DropTarget::ConnectionSlot {
                    line_y,
                    left,
                    right,
                    ..
                }
                | DropTarget::GroupSlot {
                    line_y,
                    left,
                    right,
                    ..
                }
                | DropTarget::EngineSlot {
                    line_y,
                    left,
                    right,
                    ..
                },
            ) => {
                ui.painter().line_segment(
                    [pos2(*left, *line_y), pos2(*right, *line_y)],
                    Stroke::new(2.0, p.accent),
                );
                ui.painter().circle_filled(pos2(*left, *line_y), 3.0, p.accent);
            }
            None => {}
        }

        if let Some(pos) = pointer_pos {
            let label = match &drag {
                SidebarDrag::Connection(id) => connections
                    .iter()
                    .find(|c| c.id == *id)
                    .map(|c| format!("{} · {}", c.kind.short_label(), c.name))
                    .unwrap_or_else(|| "Connection".to_string()),
                SidebarDrag::Group(g) => format!("Group: {g}"),
                SidebarDrag::Engine(k) => k.label().to_string(),
            };
            egui::Area::new(ui.scope_id().with("sidebar_drag_ghost"))
                .order(egui::Order::Tooltip)
                .interactable(false)
                .fixed_pos(pos + vec2(12.0, 12.0))
                .show(ui.ctx(), |ui| {
                    egui::Frame::NONE
                        .fill(p.panel_bg)
                        .stroke(Stroke::new(1.0, p.accent))
                        .corner_radius(Radius::SM)
                        .inner_margin(egui::Margin::symmetric(8, 4))
                        .show(ui, |ui| {
                            ui.label(RichText::new(label).size(TextSize::XS).color(p.text));
                        });
                });
        }

        if !ui.input(|i| i.pointer.primary_down()) {
            state.drag = None;
            if let Some(target) = drop_target {
                match (drag, target) {
                    (SidebarDrag::Connection(id), DropTarget::IntoGroup { group, .. }) => {
                        actions.push(SidebarAction::MoveConnectionToGroup { id, group });
                    }
                    (
                        SidebarDrag::Connection(id),
                        DropTarget::ConnectionSlot {
                            target_id, after, ..
                        },
                    ) => {
                        actions.push(SidebarAction::MoveConnectionRelative {
                            id,
                            target_id,
                            after,
                        });
                    }
                    (
                        SidebarDrag::Group(group),
                        DropTarget::GroupSlot {
                            target_group,
                            after,
                            ..
                        },
                    ) => {
                        actions.push(SidebarAction::ReorderGroup {
                            group,
                            target_group,
                            after,
                        });
                    }
                    (
                        SidebarDrag::Engine(kind),
                        DropTarget::EngineSlot {
                            target_kind, after, ..
                        },
                    ) => {
                        actions.push(SidebarAction::ReorderEngine {
                            kind,
                            target_kind,
                            after,
                        });
                    }
                    _ => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nightdb_core::model::DbKind;

    fn sample_conns() -> Vec<ConnectionConfig> {
        let mut a = ConnectionConfig::new_sqlite("Zebra", "/z.db");
        a.id = "1".into();
        a.group = "Prod".into();
        a.connect_count = 2;
        a.last_connected_at = Some(100);
        a.set_tags_csv("core, read");

        let mut b = ConnectionConfig::new_sqlite("Alpha", "/a.db");
        b.id = "2".into();
        b.kind = DbKind::Postgres;
        b.pinned = true;
        b.connect_count = 10;
        b.last_connected_at = Some(500);

        let mut c = ConnectionConfig::new_sqlite("Beta", "/b.db");
        c.id = "3".into();
        c.group = "Staging".into();
        c.kind = DbKind::Mysql;
        c.connect_count = 5;
        c.last_connected_at = Some(300);

        vec![a, b, c]
    }

    #[test]
    fn ctrl_c_and_ctrl_v_copy_and_paste_mongo_collections() {
        let connections = vec![ConnectionConfig {
            id: "m".into(),
            kind: DbKind::Mongo,
            ..Default::default()
        }];
        let key = SessionKey {
            conn_id: "m".into(),
            database: "db".into(),
        };
        let mut state = SidebarState::default();
        state.sidebar_focused = true;
        state.selected_source = Some(key.clone());
        state.selected_tables.insert((key.clone(), "users".into()));

        let mut press = |event: egui::Event| {
            let mut actions = Vec::new();
            let input = egui::RawInput {
                events: vec![event],
                ..Default::default()
            };
            let mut output = egui::Context::default().run_ui(input, |ui| {
                handle_keyboard(
                    ui,
                    &mut state,
                    &connections,
                    &HashMap::new(),
                    &CatalogCache::default(),
                    None,
                    &mut actions,
                );
            });
            output.textures_delta.clear();
            actions
        };

        assert!(matches!(
            press(egui::Event::Copy).as_slice(),
            [SidebarAction::CopyCollections(_, names, _)] if names == &["users"]
        ));
        assert!(matches!(
            press(egui::Event::Paste("users".into())).as_slice(),
            [SidebarAction::PasteCollections(k)] if k == &key
        ));
    }

    #[test]
    fn sorts_by_pinned_name_most_used_and_last_connected() {
        let conns = sample_conns();
        let sessions = HashMap::new();
        let mut view = ConnectionViewSettings {
            pin_favorites: true,
            sort_by: ConnectionSortBy::Name,
            ..Default::default()
        };
        // Alpha is pinned, then Beta, then Zebra.
        let idx = sorted_connection_indices(&conns, &sessions, &view);
        assert_eq!(idx, vec![1, 2, 0]);

        view.pin_favorites = false;
        view.sort_by = ConnectionSortBy::MostUsed;
        let idx = sorted_connection_indices(&conns, &sessions, &view);
        assert_eq!(idx, vec![1, 2, 0]);

        view.sort_by = ConnectionSortBy::LastConnected;
        view.sort_desc = true; // oldest first when flipped
        let idx = sorted_connection_indices(&conns, &sessions, &view);
        assert_eq!(idx, vec![0, 2, 1]);
    }

    #[test]
    fn groups_by_folder_engine_and_tag() {
        let conns = sample_conns();
        let sessions = HashMap::new();
        let mut view = ConnectionViewSettings::default();
        let idx = sorted_connection_indices(&conns, &sessions, &view);

        let by_group = group_connections(&idx, &conns, &sessions, &view);
        let names: Vec<&str> = by_group.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, vec!["Prod", "Staging", "Ungrouped"]);

        view.group_by = ConnectionGroupBy::Engine;
        let by_engine = group_connections(&idx, &conns, &sessions, &view);
        assert_eq!(by_engine.len(), 3);

        view.group_by = ConnectionGroupBy::Tag;
        let by_tag = group_connections(&idx, &conns, &sessions, &view);
        let tag_names: Vec<&str> = by_tag.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(tag_names, vec!["core", "read", "Untagged"]);
    }

    #[test]
    fn connection_search_matches_databases_with_fuzzy_marks() {
        let mut mssql = ConnectionConfig::new_sqlite("LOCALHOST", "");
        mssql.id = "ms1".into();
        mssql.kind = DbKind::Mssql;
        let sqlite = ConnectionConfig::new_sqlite("Demo shop", "/demo.db");
        let conns = vec![sqlite, mssql];

        let mut sessions = HashMap::new();
        sessions.insert(
            SessionKey {
                conn_id: "ms1".into(),
                database: String::new(),
            },
            Session {
                status: SessionStatus::Ready,
                driver: Arc::new(nightdb_drivers::sqlite::SqliteDriver::new(":memory:")),
                schema: Arc::new(DatabaseSchema::default()),
                databases: vec![
                    "L11_SVN".into(),
                    "PD3_K2_Dustbins_import".into(),
                    "PD3_K2_Transport_import".into(),
                ],
            },
        );

        let mut state = SidebarState::default();
        state.conn_search = "pd3imp".into();
        let view = ConnectionViewSettings::default();
        let (rows, searching) =
            build_connection_rows(&state, &conns, &sessions, &CatalogCache::default(), &view);
        assert!(searching);
        // Should surface LOCALHOST and its matching databases, not Demo shop.
        assert!(rows.iter().any(|r| matches!(r, Row::Connection(1, _, _))));
        assert!(!rows.iter().any(|r| matches!(r, Row::Connection(0, _, _))));
        let dbs: Vec<(&str, &[usize])> = rows
            .iter()
            .filter_map(|r| match r {
                Row::Database(k, _, m) => Some((k.database.as_str(), m.as_slice())),
                _ => None,
            })
            .collect();
        assert_eq!(dbs.len(), 2);
        assert_eq!(dbs[0].0, "PD3_K2_Dustbins_import");
        assert!(!dbs[0].1.is_empty());
    }

    #[test]
    fn connection_search_can_collapse_connections() {
        let mut c1 = ConnectionConfig::new_sqlite("TMB STAGING", "");
        c1.id = "c1".into();
        c1.kind = DbKind::Mssql;
        let mut c2 = ConnectionConfig::new_sqlite("TMOBILE TEST", "");
        c2.id = "c2".into();
        c2.kind = DbKind::Mongo;
        let conns = vec![c1, c2];

        let mut sessions = HashMap::new();
        for (id, dbs) in [
            ("c1", vec!["AVECZ_STAGING", "AVECZ_STAGING_PD3"]),
            ("c2", vec!["avecz-pd-video", "avecz-pd-addresses"]),
        ] {
            sessions.insert(
                SessionKey {
                    conn_id: id.into(),
                    database: String::new(),
                },
                Session {
                    status: SessionStatus::Ready,
                    driver: Arc::new(nightdb_drivers::sqlite::SqliteDriver::new(":memory:")),
                    schema: Arc::new(DatabaseSchema::default()),
                    databases: dbs.into_iter().map(String::from).collect(),
                },
            );
        }

        let mut state = SidebarState::default();
        state.conn_search = "avecz".into();
        let view = ConnectionViewSettings::default();

        // Collapse c1 while keeping c2 expanded.
        state.conn_search_collapsed.insert(SessionKey {
            conn_id: "c1".into(),
            database: String::new(),
        });
        let (rows, searching) =
            build_connection_rows(&state, &conns, &sessions, &CatalogCache::default(), &view);
        assert!(searching);
        // Both connection rows are still visible.
        assert!(rows.iter().any(|r| matches!(r, Row::Connection(0, _, _))));
        assert!(rows.iter().any(|r| matches!(r, Row::Connection(1, _, _))));
        // Only c2's databases are shown; c1's databases are collapsed.
        let dbs: Vec<&str> = rows
            .iter()
            .filter_map(|r| match r {
                Row::Database(k, _, _) => Some(k.conn_id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(dbs, vec!["c2", "c2"]);
    }

    #[test]
    fn offline_catalog_search_finds_disconnected_databases_and_tables() {
        let mut mssql = ConnectionConfig::new_sqlite("LOCALHOST", "");
        mssql.id = "ms1".into();
        mssql.kind = DbKind::Mssql;
        let conns = vec![mssql];

        let sessions = HashMap::new();
        let mut catalog = CatalogCache::default();
        catalog
            .databases
            .insert("ms1".into(), vec!["master".into(), "PD3".into()]);
        let pd3_key = SessionKey {
            conn_id: "ms1".into(),
            database: "PD3".into(),
        };
        catalog.schemas.insert(
            pd3_key.clone(),
            Arc::new(DatabaseSchema {
                tables: vec![TableInfo {
                    schema: Some("dbo".into()),
                    name: "orders".into(),
                    ..Default::default()
                }],
                routines: Vec::new(),
            }),
        );

        let mut state = SidebarState::default();
        state.conn_search = "PD3".into();
        let view = ConnectionViewSettings::default();
        let (rows, searching) =
            build_connection_rows(&state, &conns, &sessions, &catalog, &view);
        assert!(searching);
        assert!(rows.iter().any(|r| matches!(r, Row::Connection(0, _, _))));
        assert!(rows.iter().any(|r| matches!(r, Row::Database(k, _, _) if k.database == "PD3")));

        let (sources, _, _) = search_sources(&conns, &sessions, &catalog);
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].0, pd3_key);
        assert_eq!(sources[0].1.tables[0].name, "orders");
    }

    #[test]
    fn subgroups_by_engine_and_respects_custom_orders() {
        let mut c1 = ConnectionConfig::new_sqlite("LocalDB", "/a.db");
        c1.id = "c1".into();
        c1.group = "Prod".into();
        let mut c2 = ConnectionConfig::new_sqlite("MongoMain", "");
        c2.id = "c2".into();
        c2.kind = DbKind::Mongo;
        c2.group = "Prod".into();
        let mut c3 = ConnectionConfig::new_sqlite("SqlSrv", "");
        c3.id = "c3".into();
        c3.kind = DbKind::Mssql;
        c3.group = String::new(); // Ungrouped

        let conns = vec![c1, c2, c3];
        let sessions = HashMap::new();
        let catalog = CatalogCache::default();
        let state = SidebarState::default();
        let mut view = ConnectionViewSettings {
            subgroup_by_engine: true,
            group_order: vec!["Ungrouped".into(), "Prod".into()],
            engine_order: vec![DbKind::Sqlite, DbKind::Mongo, DbKind::Mssql],
            ..Default::default()
        };

        let (rows, searching) =
            build_connection_rows(&state, &conns, &sessions, &catalog, &view);
        assert!(!searching);

        // Expect: Ungrouped -> MSSQL subgroup -> c3, then Prod -> SQLite subgroup -> c1, Mongo subgroup -> c2.
        let summary: Vec<String> = rows
            .iter()
            .filter_map(|r| match r {
                Row::ConnGroup { name, .. } => Some(format!("G:{name}")),
                Row::ConnSubGroup {
                    parent_group, kind, ..
                } => Some(format!(
                    "S:{parent_group}:{}",
                    kind.expect("engine").short_label()
                )),
                Row::Connection(i, depth, _) => Some(format!("C:{}:{depth}", conns[*i].id)),
                _ => None,
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                "G:Ungrouped",
                "S:Ungrouped:MSSQL",
                "C:c3:2",
                "G:Prod",
                "S:Prod:SQLite",
                "C:c1:2",
                "S:Prod:Mongo",
                "C:c2:2",
            ]
        );

        // Collapsing Prod::SQLite hides c1 while keeping c2 visible.
        view.collapsed_groups
            .insert(engine_subgroup_key("Prod", DbKind::Sqlite));
        let (rows_collapsed, _) =
            build_connection_rows(&state, &conns, &sessions, &catalog, &view);
        assert!(!rows_collapsed
            .iter()
            .any(|r| matches!(r, Row::Connection(0, _, _))));
        assert!(rows_collapsed
            .iter()
            .any(|r| matches!(r, Row::Connection(1, _, _))));
    }

    #[test]
    fn multi_level_environment_and_engine_hierarchy() {
        let mut prod = ConnectionConfig::new_sqlite("OLO - OSTRA", "");
        prod.id = "p1".into();
        prod.kind = DbKind::Mssql;

        let mut stg = ConnectionConfig::new_sqlite("TMB - STAGING", "");
        stg.id = "s1".into();
        stg.kind = DbKind::Mssql;

        let mut test_mg = ConnectionConfig::new_sqlite("MONGO - TMOBILE - TEST", "");
        test_mg.id = "t1".into();
        test_mg.kind = DbKind::Mongo;

        let mut local = ConnectionConfig::new_sqlite("LOCALHOST", "");
        local.id = "l1".into();
        local.kind = DbKind::Mssql;

        let conns = vec![test_mg, local, stg, prod];
        let sessions = HashMap::new();
        let catalog = CatalogCache::default();
        let state = SidebarState::default();

        // Environment -> Engine
        let mut view = ConnectionViewSettings::default();
        view.set_levels(vec![ConnectionGroupBy::Environment, ConnectionGroupBy::Engine]);
        let (rows, _) = build_connection_rows(&state, &conns, &sessions, &catalog, &view);
        let top: Vec<&str> = rows
            .iter()
            .filter_map(|r| match r {
                Row::ConnGroup { name, .. } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(top, vec!["Prod", "Staging", "Test", "Local"]);

        // Flip to Engine -> Environment
        view.set_levels(vec![ConnectionGroupBy::Engine, ConnectionGroupBy::Environment]);
        let (rows2, _) = build_connection_rows(&state, &conns, &sessions, &catalog, &view);
        let summary2: Vec<String> = rows2
            .iter()
            .filter_map(|r| match r {
                Row::ConnGroup { name, .. } => Some(format!("G:{name}")),
                Row::ConnSubGroup {
                    parent_group,
                    label,
                    ..
                } => Some(format!("S:{parent_group}:{label}")),
                _ => None,
            })
            .collect();
        assert_eq!(
            summary2,
            vec![
                "G:Microsoft SQL Server",
                "S:Microsoft SQL Server:Prod",
                "S:Microsoft SQL Server:Staging",
                "S:Microsoft SQL Server:Local",
                "G:MongoDB",
                "S:MongoDB:Test",
            ]
        );
    }

    #[test]
    fn inline_ungrouped_renders_without_ungrouped_folder() {
        let mut grouped = ConnectionConfig::new_sqlite("InGroup", "");
        grouped.id = "g1".into();
        grouped.group = "bordel".into();

        let mut ungrouped_sqlite = ConnectionConfig::new_sqlite("BGG", "");
        ungrouped_sqlite.id = "u1".into();
        ungrouped_sqlite.group = String::new();

        let mut ungrouped_mssql = ConnectionConfig::new_sqlite("SqlSrv", "");
        ungrouped_mssql.id = "u2".into();
        ungrouped_mssql.kind = DbKind::Mssql;
        ungrouped_mssql.group = String::new();

        let conns = vec![grouped, ungrouped_sqlite, ungrouped_mssql];
        let sessions = HashMap::new();
        let catalog = CatalogCache::default();
        let state = SidebarState::default();

        // Group only: ungrouped connections appear at depth 0, no "Ungrouped" folder.
        let mut view = ConnectionViewSettings {
            inline_ungrouped: true,
            ..Default::default()
        };
        let (rows, _) = build_connection_rows(&state, &conns, &sessions, &catalog, &view);
        let summary: Vec<String> = rows
            .iter()
            .filter_map(|r| match r {
                Row::ConnGroup { name, .. } => Some(format!("G:{name}")),
                Row::Connection(i, depth, _) => Some(format!("C:{}:{depth}", conns[*i].id)),
                _ => None,
            })
            .collect();
        assert_eq!(summary, vec!["G:bordel", "C:g1:1", "C:u1:0", "C:u2:0"]);

        // Group -> Engine: ungrouped engine subgroups appear at depth 0, their connections at depth 1.
        view.set_levels(vec![ConnectionGroupBy::Group, ConnectionGroupBy::Engine]);
        let (rows2, _) = build_connection_rows(&state, &conns, &sessions, &catalog, &view);
        let summary2: Vec<String> = rows2
            .iter()
            .filter_map(|r| match r {
                Row::ConnGroup { name, .. } => Some(format!("G:{name}")),
                Row::ConnSubGroup {
                    parent_group,
                    kind,
                    depth,
                    ..
                } => Some(format!(
                    "S:{parent_group}:{}:{depth}",
                    kind.expect("engine").short_label()
                )),
                Row::Connection(i, depth, _) => Some(format!("C:{}:{depth}", conns[*i].id)),
                _ => None,
            })
            .collect();
        assert_eq!(
            summary2,
            vec![
                "G:bordel",
                "S:bordel:SQLite:1",
                "C:g1:2",
                "S:Ungrouped:MSSQL:0",
                "C:u2:1",
                "S:Ungrouped:SQLite:0",
                "C:u1:1",
            ]
        );
    }

    #[test]
    fn connection_search_preserves_grouping_and_subgroups() {
        let mut c1 = ConnectionConfig::new_sqlite("East Prod SQLite", "");
        c1.id = "c1".into();
        c1.group = "Prod".into();
        let mut c2 = ConnectionConfig::new_sqlite("East Prod MSSQL", "");
        c2.id = "c2".into();
        c2.kind = DbKind::Mssql;
        c2.group = "Prod".into();
        let mut c3 = ConnectionConfig::new_sqlite("East Staging", "");
        c3.id = "c3".into();
        c3.group = "Staging".into();
        let mut c4 = ConnectionConfig::new_sqlite("Other Unmatched", "");
        c4.id = "c4".into();
        c4.group = "Archive".into();
        let conns = vec![c1, c2, c3, c4];

        let sessions = HashMap::new();
        let catalog = CatalogCache::default();
        let mut state = SidebarState::default();
        state.conn_search = "east".into();

        let mut view = ConnectionViewSettings::default();
        view.set_levels(vec![ConnectionGroupBy::Group, ConnectionGroupBy::Engine]);
        // Even if "Prod" was collapsed before searching, search auto-expands matching groups.
        view.collapsed_groups.insert("Prod".into());

        let (rows, searching) = build_connection_rows(&state, &conns, &sessions, &catalog, &view);
        assert!(searching);

        let summary: Vec<String> = rows
            .iter()
            .filter_map(|r| match r {
                Row::ConnGroup { name, .. } => Some(format!("G:{name}")),
                Row::ConnSubGroup {
                    parent_group,
                    kind,
                    depth,
                    ..
                } => Some(format!(
                    "S:{parent_group}:{}:{depth}",
                    kind.expect("engine").short_label()
                )),
                Row::Connection(i, depth, marks) => {
                    assert!(!marks.is_empty());
                    Some(format!("C:{}:{depth}", conns[*i].id))
                }
                _ => None,
            })
            .collect();

        assert_eq!(
            summary,
            vec![
                "G:Prod",
                "S:Prod:MSSQL:1",
                "C:c2:2",
                "S:Prod:SQLite:1",
                "C:c1:2",
                "G:Staging",
                "S:Staging:SQLite:1",
                "C:c3:2",
            ]
        );

        // Collapsing a group during search hides its children without touching view.collapsed_groups.
        state.conn_group_search_collapsed.insert("Prod".into());
        let (rows_collapsed, _) = build_connection_rows(&state, &conns, &sessions, &catalog, &view);
        assert!(!rows_collapsed
            .iter()
            .any(|r| matches!(r, Row::Connection(i, _, _) if conns[*i].group == "Prod")));
        assert!(rows_collapsed
            .iter()
            .any(|r| matches!(r, Row::ConnGroup { name, open: false, .. } if name == "Prod")));
    }

    #[test]
    fn connection_search_flat_when_grouping_is_none() {
        let mut c1 = ConnectionConfig::new_sqlite("East One", "");
        c1.id = "c1".into();
        c1.group = "Prod".into();
        let mut c2 = ConnectionConfig::new_sqlite("East Two", "");
        c2.id = "c2".into();
        c2.group = "Staging".into();
        let conns = vec![c1, c2];

        let mut state = SidebarState::default();
        state.conn_search = "east".into();
        let mut view = ConnectionViewSettings::default();
        view.set_levels(vec![]);

        let (rows, searching) = build_connection_rows(
            &state,
            &conns,
            &HashMap::new(),
            &CatalogCache::default(),
            &view,
        );
        assert!(searching);
        assert!(!rows.iter().any(|r| matches!(r, Row::ConnGroup { .. })));
        assert_eq!(
            rows.iter()
                .filter(|r| matches!(r, Row::Connection(_, 0, _)))
                .count(),
            2
        );
    }
}
