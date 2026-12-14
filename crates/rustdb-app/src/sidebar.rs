//! Object explorer: connections → databases → tables, views, routines, triggers.
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use egui::text::{CCursor, CCursorRange, LayoutJob, TextFormat};
use egui::{
    Align2, FontId, Key, Modifiers, Rect, RichText, Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};
use rustdb_core::model::{ConnectionConfig, DatabaseSchema, RoutineInfo, RoutineKind, TableInfo};
use rustdb_core::search::{
    Hit, ObjectKind, ObjectRef, SearchQuery, SearchScope, fuzzy_match_query, search_schema,
};

use crate::catalog::CatalogCache;
use crate::fonts::semibold;
use crate::settings::{ConnectionGroupBy, ConnectionSortBy, ConnectionViewSettings};
use crate::state::{Session, SessionKey, SessionStatus};
use crate::theme::{Palette, Radius, Space, TabColor, TextSize};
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
    MoveConnection(String, i32),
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
    OpenTableNewTab(SessionKey, TableInfo),
    /// Open the table data with one column highlighted.
    OpenColumn(SessionKey, TableInfo, String),
    OpenStructure(SessionKey, TableInfo),
    OpenDdl(SessionKey, TableInfo),
    OpenRoutine(SessionKey, RoutineInfo),
    CopyCollections(SessionKey, Vec<String>),
    PasteCollections(SessionKey),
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
    scroll_to_selected: bool,
    pub selected_tables: HashSet<(SessionKey, String)>,
    sidebar_focused: bool,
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
            scope: SearchScope::default(),
            cache: None,
            selected: 0,
            search_collapsed: HashSet::new(),
            scroll_to_selected: false,
            selected_tables: HashSet::new(),
            sidebar_focused: false,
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
    let (rect, frame) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
    let stroke = if focused {
        Stroke::new(1.5, p.accent)
    } else {
        Stroke::new(1.0, p.border)
    };
    ui.painter()
        .rect(rect, Radius::MD, p.bg, stroke, StrokeKind::Inside);
    let icon = Rect::from_center_size(pos2(rect.left() + 15.0, rect.center().y), vec2(14.0, 14.0));
    let tint = if focused { p.accent } else { p.text_dim };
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
        let p = Palette::of(ui);
        let (rect, response) = ui.allocate_exact_size(
            vec2(ui.available_width(), ROW_H),
            Sense::click_and_drag(),
        );
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, true, label)
        });
        if let Some(c) = accent_color {
            let card = rect.shrink2(vec2(0.0, 1.0));
            let fill = if selected {
                c.gamma_multiply(0.18)
            } else if response.hovered() {
                c.gamma_multiply(0.13)
            } else {
                c.gamma_multiply(0.075)
            };
            let border = c.gamma_multiply(if selected { 0.42 } else { 0.22 });
            ui.painter().rect(
                card,
                Radius::SM,
                fill,
                Stroke::new(1.0, border),
                StrokeKind::Inside,
            );
            let pill = Rect::from_center_size(
                pos2(card.left() + 3.0, card.center().y),
                vec2(3.0, (card.height() - 8.0).max(8.0)),
            );
            ui.painter().rect_filled(pill, 1.5, c);
        } else if selected {
            ui.painter().rect_filled(rect, Radius::SM, p.selected);
        } else if response.hovered() {
            ui.painter().rect_filled(rect, Radius::SM, p.hover);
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
        let mut right = rect.right() - 6.0;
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

fn group_connections(
    indices: &[usize],
    connections: &[ConnectionConfig],
    sessions: &HashMap<SessionKey, Session>,
    view: &ConnectionViewSettings,
) -> Vec<(String, Vec<usize>)> {
    if view.group_by == ConnectionGroupBy::None {
        return vec![(String::new(), indices.to_vec())];
    }

    let mut map: HashMap<String, Vec<usize>> = HashMap::new();
    for &i in indices {
        let c = &connections[i];
        match view.group_by {
            ConnectionGroupBy::Group => {
                let name = if c.group.trim().is_empty() {
                    "Ungrouped".to_string()
                } else {
                    c.group.trim().to_string()
                };
                map.entry(name).or_default().push(i);
            }
            ConnectionGroupBy::Engine => {
                map.entry(c.kind.label().to_string()).or_default().push(i);
            }
            ConnectionGroupBy::Status => {
                let key = SessionKey {
                    conn_id: c.id.clone(),
                    database: String::new(),
                };
                map.entry(status_label(sessions.get(&key)).to_string())
                    .or_default()
                    .push(i);
            }
            ConnectionGroupBy::Color => {
                let label = TabColor::ALL
                    .get(c.color as usize)
                    .map_or("No colour", |tc| tc.label());
                map.entry(label.to_string()).or_default().push(i);
            }
            ConnectionGroupBy::Tag => {
                if c.tags.is_empty() {
                    map.entry("Untagged".to_string()).or_default().push(i);
                } else {
                    for t in &c.tags {
                        map.entry(t.clone()).or_default().push(i);
                    }
                }
            }
            ConnectionGroupBy::None => unreachable!(),
        }
    }

    let mut groups: Vec<(String, Vec<usize>)> = map.into_iter().collect();
    groups.sort_by(|(a, _), (b, _)| {
        let a_last = matches!(a.as_str(), "Ungrouped" | "Untagged" | "None");
        let b_last = matches!(b.as_str(), "Ungrouped" | "Untagged" | "None");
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
    if query.is_empty() {
        let grouped = group_connections(&ordered, connections, sessions, view);
        let has_headers = view.group_by != ConnectionGroupBy::None;
        let conn_depth = usize::from(has_headers);
        for (group_name, members) in grouped {
            if has_headers {
                let open = !view.collapsed_groups.contains(&group_name);
                let connected = members
                    .iter()
                    .filter(|&&i| is_connected(sessions, &connections[i].id))
                    .count();
                rows.push(Row::ConnGroup {
                    name: group_name,
                    count: members.len(),
                    connected,
                    open,
                });
                if !open {
                    continue;
                }
            }
            for i in members {
                let config = &connections[i];
                rows.push(Row::Connection(i, conn_depth, Vec::new()));
                let key = SessionKey {
                    conn_id: config.id.clone(),
                    database: String::new(),
                };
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
                    rows.push(Row::Database(db_key, conn_depth + 1, Vec::new()));
                }
            }
        }
        return (rows, false);
    }

    // Fuzzy search across connections AND their databases, ranked by best score.
    struct ConnMatch {
        index: usize,
        score: i32,
        marks: Vec<usize>,
        db_hits: Vec<(String, i32, Vec<usize>)>,
    }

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

    for m in matches {
        let config = &connections[m.index];
        let key = SessionKey {
            conn_id: config.id.clone(),
            database: String::new(),
        };
        rows.push(Row::Connection(m.index, 0, m.marks));
        if !m.db_hits.is_empty() {
            for (database, _, db_marks) in m.db_hits {
                let db_key = SessionKey {
                    conn_id: config.id.clone(),
                    database,
                };
                rows.push(Row::Database(db_key, 1, db_marks));
            }
        } else if state.expanded.contains(&key)
            && let Some(session) = sessions.get(&key)
        {
            for database in &session.databases {
                let db_key = SessionKey {
                    conn_id: config.id.clone(),
                    database: database.clone(),
                };
                rows.push(Row::Database(db_key, 1, Vec::new()));
            }
        }
    }
    (rows, true)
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
            selected_source.as_ref(),
            active,
            open_tables,
            actions,
        );
    });

    if ui.input(|i| i.pointer.any_pressed()) {
        state.sidebar_focused = ui
            .input(|i| i.pointer.interact_pos().is_some_and(|pos| sidebar_rect.contains(pos)));
    }
    if state.sidebar_focused && !ui.ctx().egui_wants_keyboard_input() {
        let is_mongo_conn = |conn_id: &str| {
            connections
                .iter()
                .find(|c| c.id == conn_id)
                .is_some_and(|c| c.kind == rustdb_core::model::DbKind::Mongo)
        };
        if !state.selected_tables.is_empty()
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::C))
            && let Some((first_key, _)) = state
                .selected_tables
                .iter()
                .find(|(k, _)| is_mongo_conn(&k.conn_id))
                .cloned()
        {
            let mut names: Vec<String> = state
                .selected_tables
                .iter()
                .filter(|(k, _)| k == &first_key)
                .map(|(_, name)| name.clone())
                .collect();
            names.sort();
            if !names.is_empty() {
                actions.push(SidebarAction::CopyCollections(first_key, names));
            }
        }
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::V)) {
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
                let hovered = ui.rect_contains_pointer(title_rect);
                if hovered {
                    ui.painter().rect_filled(title_rect, Radius::SM, p.hover);
                }
                let text_color = if hovered { p.text } else { p.text_dim };
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(title_rect)
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    |ui| {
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
                let resp = ui.interact(title_rect, id, Sense::click()).pointer();
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, title));
                toggled = resp.clicked();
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
    actions: &mut Vec<SidebarAction>,
) {
    let p = Palette::of(ui);
    if section_header(
        ui,
        "connections-header",
        "CONNECTIONS",
        state.connections_open,
        |ui| {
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
                actions.push(SidebarAction::SettingsChanged);
            }
            if widgets::icon_button(ui, Icon::ExpandAll, "Expand all groups").clicked() {
                view.collapsed_groups.clear();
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
                if ui.button("Import connections (JSON)…").clicked() {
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

            let group_tint = (view.group_by != ConnectionGroupBy::Group
                || view.connected_only
                || view.engine_filter.is_some())
                .then_some(p.accent);
            let group_btn = widgets::icon_button_tinted(
                ui,
                Icon::Folder,
                &format!("Group: {}", view.group_by.label()),
                group_tint,
            );
            egui::Popup::menu(&group_btn).show(|ui| {
                ui.set_min_width(185.0);
                ui.label(RichText::new("Group connections by").size(TextSize::XS).color(p.text_dim));
                for mode in ConnectionGroupBy::ALL {
                    if ui.selectable_label(view.group_by == mode, mode.label()).clicked() {
                        view.group_by = mode;
                        actions.push(SidebarAction::SettingsChanged);
                        ui.close();
                    }
                }
                ui.separator();
                if ui.checkbox(&mut view.connected_only, "Connected only").changed() {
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
                    rustdb_core::model::DbKind::Sqlite,
                    rustdb_core::model::DbKind::Postgres,
                    rustdb_core::model::DbKind::Mysql,
                    rustdb_core::model::DbKind::Mssql,
                    rustdb_core::model::DbKind::Mongo,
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

    if !state.connections_open {
        return;
    }

    search_field(
        ui,
        conn_search_id(),
        &mut state.conn_search,
        "Search connections, databases…",
        None,
    );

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
    selected_source: Option<&SessionKey>,
    active: Option<&(SessionKey, String)>,
    open_tables: &HashSet<(SessionKey, String)>,
    actions: &mut Vec<SidebarAction>,
) {
    let p = Palette::of(ui);
    if section_header(
        ui,
        "objects-header",
        "TABLES, VIEWS, FUNCTIONS",
        state.objects_open,
        |ui| {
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

    if !state.objects_open {
        return;
    }

    if let Some(key) = selected_source {
        let label = source_label(key, connections);
        if !label.is_empty() {
            let conn = connections.iter().find(|c| c.id == key.conn_id);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                if let Some(c) = conn {
                    let (icon_rect, _) =
                        ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
                    widgets::paint_engine_icon(ui.painter(), icon_rect, c.kind);
                    if let Some(rgb) = TabColor::ALL.get(c.color as usize).and_then(|tc| tc.rgb()) {
                        let (dot_rect, _) =
                            ui.allocate_exact_size(vec2(7.0, 14.0), Sense::hover());
                        ui.painter().circle_filled(dot_rect.center(), 3.0, rgb);
                    }
                }
                ui.label(RichText::new(label).size(TextSize::XS).color(p.accent));
            });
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
            if !matches!(session.status, SessionStatus::Ready) {
                let rows = vec![Row::Status(key.clone(), 0)];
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
                    &[],
                    false,
                );
                return;
            }
            (session.schema.clone(), false)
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
                        count,
                        connected,
                        open,
                    } => {
                        let meta = view.group_meta.get(name);
                        let group_color = meta
                            .and_then(|m| TabColor::ALL.get(m.color as usize))
                            .and_then(|c| c.rgb());
                        let is_pinned = meta.is_some_and(|m| m.pinned);
                        let (rect, response) =
                            ui.allocate_exact_size(vec2(ui.available_width(), ROW_H + 2.0), Sense::click());
                        response.widget_info(|| {
                            egui::WidgetInfo::labeled(egui::Role::Button, true, name)
                        });
                        let bg = if response.hovered() {
                            p.hover
                        } else if let Some(c) = group_color {
                            c.gamma_multiply(0.09)
                        } else {
                            p.control.gamma_multiply(0.28)
                        };
                        let border = group_color
                            .map(|c| c.gamma_multiply(0.25))
                            .unwrap_or(egui::Color32::TRANSPARENT);
                        let card = rect.shrink2(vec2(0.0, 1.0));
                        ui.painter()
                            .rect(card, Radius::MD, bg, Stroke::new(1.0, border), StrokeKind::Inside);
                        if let Some(c) = group_color {
                            let bar = Rect::from_center_size(
                                pos2(card.left() + 3.0, card.center().y),
                                vec2(3.0, (card.height() - 8.0).max(8.0)),
                            );
                            ui.painter().rect_filled(bar, 1.5, c);
                        }
                        let cy = card.center().y;
                        let mut x = card.left() + 6.0;
                        let chev = Rect::from_center_size(pos2(x + 6.0, cy), vec2(13.0, 13.0));
                        widgets::paint_icon(
                            ui.painter(),
                            chev,
                            if *open { Icon::ChevronDown } else { Icon::ChevronRight },
                            p.text_dim,
                        );
                        x += 16.0;
                        let folder_rect = Rect::from_center_size(pos2(x + 7.0, cy), vec2(14.0, 14.0));
                        widgets::paint_icon(
                            ui.painter(),
                            folder_rect,
                            Icon::Folder,
                            group_color.unwrap_or(p.text_dim),
                        );
                        x += 20.0;
                        if is_pinned {
                            let star = Rect::from_center_size(pos2(x + 4.0, cy), vec2(10.0, 10.0));
                            widgets::paint_icon(ui.painter(), star, Icon::StarFilled, p.modified);
                            x += 14.0;
                        }
                        let pill_text = if *connected > 0 {
                            format!("{connected}/{count}")
                        } else {
                            count.to_string()
                        };
                        let pill_galley = ui.painter().layout_no_wrap(
                            pill_text,
                            FontId::proportional(TextSize::XS),
                            if *connected > 0 { p.text } else { p.text_dim },
                        );
                        let dot_space = if *connected > 0 { 10.0 } else { 0.0 };
                        let pill_w = pill_galley.size().x + 12.0 + dot_space;
                        let pill_rect = Rect::from_center_size(
                            pos2(card.right() - 6.0 - pill_w / 2.0, cy),
                            vec2(pill_w, 16.0),
                        );
                        ui.painter().rect_filled(
                            pill_rect,
                            Radius::LG,
                            if *connected > 0 {
                                p.added.gamma_multiply(0.16)
                            } else {
                                p.bg.gamma_multiply(0.55)
                            },
                        );
                        let mut text_x = pill_rect.left() + 6.0;
                        if *connected > 0 {
                            ui.painter()
                                .circle_filled(pos2(text_x + 2.5, cy), 2.5, p.added);
                            text_x += dot_space;
                        }
                        ui.painter().galley(
                            pos2(text_x, cy - pill_galley.size().y / 2.0),
                            pill_galley,
                            p.text,
                        );
                        let label_right = pill_rect.left() - 6.0;
                        ui.painter()
                            .with_clip_rect(Rect::from_min_max(pos2(x, card.top()), pos2(label_right, card.bottom())))
                            .text(
                                pos2(x, cy),
                                Align2::LEFT_CENTER,
                                name,
                                semibold(TextSize::SM),
                                p.text,
                            );

                        if response.clicked() {
                            if !view.collapsed_groups.remove(name) {
                                view.collapsed_groups.insert(name.clone());
                            }
                            actions.push(SidebarAction::SettingsChanged);
                        }
                        let mut tip = format!("{name} ({connected}/{count} connected)");
                        if let Some(m) = meta
                            && !m.notes.trim().is_empty()
                        {
                            tip.push_str("\n\n");
                            tip.push_str(m.notes.trim());
                        }
                        let resp = response.on_hover_text(tip);
                        if view.group_by == ConnectionGroupBy::Group {
                            resp.context_menu(|ui| {
                                ui.set_min_width(205.0);
                                if ui.button("Connect all").clicked() {
                                    actions.push(SidebarAction::ConnectGroup(name.clone()));
                                    ui.close();
                                }
                                if ui.button("Disconnect all").clicked() {
                                    actions.push(SidebarAction::DisconnectGroup(name.clone()));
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
                            });
                        }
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
                        let open = searching || (state.expanded.contains(&key) && has_dbs);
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
                        let conn_color = TabColor::ALL
                            .get(config.color as usize)
                            .and_then(|c| c.rgb());
                        let line = Line::show_with_accent(
                            ui,
                            *depth,
                            chevron,
                            Some((Icon::Database, egui::Color32::TRANSPARENT)),
                            &config.name,
                            &trailing,
                            true,
                            is_selected,
                            marks,
                            conn_color,
                        );
                        let badge_x = line.rect.left() + 27.0 + (*depth as f32 * INDENT);
                        let badge = Rect::from_center_size(
                            pos2(badge_x, line.rect.center().y),
                            vec2(20.0, 16.0),
                        );
                        widgets::engine_badge(ui, badge, config.kind);
                        // Status dot on the badge corner.
                        if let Some(session) = session {
                            let color = match session.status {
                                SessionStatus::Ready => p.added,
                                SessionStatus::Connecting => p.modified,
                                SessionStatus::Failed(_) => p.deleted,
                            };
                            ui.painter().circle(
                                badge.right_bottom(),
                                3.0,
                                color,
                                egui::Stroke::new(1.0, p.panel_bg),
                            );
                        }
                        if config.pinned {
                            let star = Rect::from_center_size(
                                pos2(line.rect.left() + 7.0 + (*depth as f32 * INDENT), line.rect.top() + 6.0),
                                vec2(9.0, 9.0),
                            );
                            widgets::paint_icon(ui.painter(), star, Icon::StarFilled, p.modified);
                        }
                        if line.response.clicked() {
                            if has_dbs && !searching && line.chevron_clicked(*depth) {
                                toggle(&mut state.expanded, &key);
                            } else {
                                state.selected_source = Some(key.clone());
                                if session.is_none() {
                                    state.expanded.insert(key.clone());
                                    actions.push(SidebarAction::Connect(key.clone()));
                                } else if has_dbs && !searching {
                                    if is_selected {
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
                                    let is_mongo = config.kind == rustdb_core::model::DbKind::Mongo;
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
                                    && config.kind != rustdb_core::model::DbKind::Sqlite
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
                        let is_selected = state.selected_source.as_ref() == Some(key);
                        let is_connected_db = sessions.contains_key(key);
                        let is_cached_db = !is_connected_db && catalog.schema_for(key).is_some();
                        let trailing = if is_connected_db {
                            ""
                        } else if is_cached_db {
                            "cached"
                        } else {
                            "offline"
                        };
                        let line = Line::show(
                            ui,
                            *depth,
                            None,
                            Some((Icon::Database, if is_selected { p.accent } else { p.text_dim })),
                            &key.database,
                            trailing,
                            is_selected,
                            is_selected,
                            marks,
                        );
                        if line.response.double_clicked() {
                            state.selected_source = Some(key.clone());
                            if !is_connected_db {
                                actions.push(SidebarAction::Connect(key.clone()));
                            }
                        } else if line.response.clicked() {
                            state.selected_source = Some(key.clone());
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
                                .is_some_and(|c| c.kind == rustdb_core::model::DbKind::Mongo);
                            let db_query_lbl = if is_mongo_db { "New Mongo query" } else { "New SQL query" };
                            if ui.button(db_query_lbl).clicked() {
                                actions.push(SidebarAction::NewQuery(key.clone()));
                                ui.close();
                            }
                            if !is_mongo_db {
                                if ui.button("New query designer").clicked() {
                                    actions.push(SidebarAction::NewQueryDesigner(key.clone()));
                                    ui.close();
                                }
                                if ui.button("ER Diagram").clicked() {
                                    actions.push(SidebarAction::OpenErDiagram(key.clone()));
                                    ui.close();
                                }
                            }
                            if is_mongo_db
                                && ui.button("Paste Collection(s)").clicked()
                            {
                                actions.push(SidebarAction::PasteCollections(key.clone()));
                                ui.close();
                            }
                            if ui.button("Refresh").clicked() {
                                actions.push(SidebarAction::Refresh(key.clone()));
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
                        } else if line.response.clicked() {
                            if searching
                                && let Some(pos) = results.iter().position(|&i| i == index)
                            {
                                state.selected = pos;
                            }
                            let ctrl = ui.input(|i| i.modifiers.command || i.modifiers.ctrl);
                            if ctrl {
                                if !state.selected_tables.remove(&entry) {
                                    state.selected_tables.insert(entry.clone());
                                }
                            } else {
                                state.selected_tables.clear();
                                state.selected_tables.insert(entry.clone());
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
                                .is_some_and(|c| c.kind == rustdb_core::model::DbKind::Mongo);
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
                                let mut copy_names: Vec<String> = if state.selected_tables.contains(&entry) {
                                    state
                                        .selected_tables
                                        .iter()
                                        .filter(|(k, _)| k == key)
                                        .map(|(_, n)| n.clone())
                                        .collect()
                                } else {
                                    vec![table.name.clone()]
                                };
                                copy_names.sort();
                                pick(
                                    ui,
                                    "Copy Collection(s)",
                                    SidebarAction::CopyCollections(key.clone(), copy_names),
                                );
                                pick(
                                    ui,
                                    "Paste Collection(s)",
                                    SidebarAction::PasteCollections(key.clone()),
                                );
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
                    }
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustdb_core::model::DbKind;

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
                driver: Arc::new(rustdb_drivers::sqlite::SqliteDriver::new(":memory:")),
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
}
