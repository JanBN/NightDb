//! Object explorer: connections → databases → tables, views, routines, triggers.
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use egui::text::{CCursor, CCursorRange, LayoutJob, TextFormat};
use egui::{
    Align2, FontId, Key, Modifiers, Rect, RichText, Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};
use rustdb_core::model::{ConnectionConfig, DatabaseSchema, RoutineInfo, RoutineKind, TableInfo};
use rustdb_core::search::{Hit, ObjectKind, ObjectRef, SearchQuery, SearchScope, search_schema};

use crate::fonts::semibold;
use crate::state::{Session, SessionKey, SessionStatus};
use crate::theme::{Palette, Radius, Space, TabColor, TextSize};
use crate::widgets::{self, Icon, Pointer as _};

const ROW_H: f32 = 24.0;
const INDENT: f32 = 14.0;
/// Matching columns listed under a table before the rest is folded away.
const COLUMN_HITS: usize = 8;

pub enum SidebarAction {
    Connect(SessionKey),
    Disconnect(String),
    Refresh(SessionKey),
    NewConnection,
    EditConnection(String),
    DuplicateConnection(String),
    DeleteConnection(String),
    NewQuery(SessionKey),
    OpenTable(SessionKey, TableInfo),
    /// Open the table data with one column highlighted.
    OpenColumn(SessionKey, TableInfo, String),
    OpenStructure(SessionKey, TableInfo),
    OpenDdl(SessionKey, TableInfo),
    OpenRoutine(SessionKey, RoutineInfo),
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

#[derive(Default)]
pub struct SidebarState {
    pub search: String,
    /// Connections and databases whose children are shown.
    expanded: HashSet<SessionKey>,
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
        self.expanded.insert(key);
    }
}

/// One visible line of the tree; only rows on screen are painted.
enum Row {
    Connection(usize),
    Database(SessionKey),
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
    Note(String),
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
fn schema_rows(
    rows: &mut Vec<Row>,
    state: &SidebarState,
    key: &SessionKey,
    session: &Session,
    depth: usize,
) {
    match &session.status {
        SessionStatus::Ready => {}
        _ => {
            rows.push(Row::Status(key.clone(), depth));
            return;
        }
    }
    let schema = &session.schema;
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

/// Loaded schemas in tree order, plus how many connections and databases are not loaded.
pub fn search_sources(
    connections: &[ConnectionConfig],
    sessions: &HashMap<SessionKey, Session>,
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
        let Some(session) = ready(&default) else {
            closed += 1;
            continue;
        };
        // The default session reads the configured database; list it only once.
        let duplicate = !config.database.is_empty()
            && !session.databases.is_empty()
            && ready(&key(&config.database)).is_some();
        if !duplicate {
            sources.push((default, session.schema.clone()));
        }
        for database in &session.databases {
            match ready(&key(database)) {
                Some(s) => sources.push((key(database), s.schema.clone())),
                None if *database != config.database => unloaded += 1,
                None => {}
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

/// The matching part of the tree. Also returns the row of the best result.
fn search_rows(state: &SidebarState, connections: &[ConnectionConfig]) -> (Vec<Row>, Option<usize>) {
    let mut rows = Vec::new();
    let mut best: Option<(i32, usize)> = None;
    let Some(cache) = &state.cache else {
        return (rows, None);
    };
    for (i, config) in connections.iter().enumerate() {
        let mut header = false;
        for (key, schema) in &cache.sources {
            if key.conn_id != config.id {
                continue;
            }
            let Some(hits) = cache.hits.get(key).filter(|h| !h.is_empty()) else {
                continue;
            };
            if !std::mem::replace(&mut header, true) {
                rows.push(Row::Connection(i));
            }
            let mut depth = 1;
            if !key.database.is_empty() {
                rows.push(Row::Database(key.clone()));
                depth = 2;
            }
            for group in Group::ALL {
                let members: Vec<&Arc<Hit>> =
                    hits.iter().filter(|h| group_of(h.kind) == group).collect();
                if members.is_empty() {
                    continue;
                }
                let open = !state.search_collapsed.contains(&(key.clone(), group));
                rows.push(Row::Group(key.clone(), group, members.len(), open, depth));
                if !open {
                    continue;
                }
                for hit in members {
                    let better = best.is_none_or(|(score, _)| hit.score > score);
                    let first = rows.len();
                    match hit.object {
                        ObjectRef::Routine(r) => {
                            rows.push(Row::Routine(key.clone(), r, depth + 1, Some(hit.clone())));
                            if hit.code.is_some() {
                                rows.push(Row::Code(hit.clone(), depth + 2));
                            }
                        }
                        ObjectRef::Table(t) => {
                            let Some(table) = schema.tables.get(t) else {
                                continue;
                            };
                            rows.push(Row::Table(key.clone(), t, depth + 1, Some(hit.clone())));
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
                                rows.push(Row::Column(key.clone(), t, c, depth + 2, hit));
                            }
                            if !open && hit.columns.len() > COLUMN_HITS {
                                let rest = hit.columns.len() - COLUMN_HITS;
                                rows.push(Row::More(key.clone(), t, rest, depth + 2));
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

fn search_id() -> egui::Id {
    egui::Id::unique("explorer-search")
}

/// The search field with its icon and clear button.
fn search_box(ui: &mut Ui, state: &mut SidebarState) {
    let p = Palette::of(ui);
    let id = search_id();
    let focused = ui.memory(|m| m.has_focus(id));
    let (rect, frame) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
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
        pos2(rect.left() + 28.0, rect.top() + 5.0),
        pos2(rect.right() - 28.0, rect.bottom() - 5.0),
    );
    let response = ui.put(
        input,
        egui::TextEdit::singleline(&mut state.search)
            .id(id)
            .frame(egui::Frame::NONE)
            .hint_text("Search objects, columns…")
            .desired_width(input.width()),
    );
    if frame.clicked() {
        response.request_focus();
    }
    if !state.search.is_empty() {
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
            state.search.clear();
            response.request_focus();
        }
    }
    if std::mem::take(&mut state.focus_search) {
        response.request_focus();
        // Select what is there, so typing starts a new search.
        let mut edit = egui::text_edit::TextEditState::load(ui.ctx(), id).unwrap_or_default();
        edit.cursor.set_char_range(Some(CCursorRange::two(
            CCursor::new(0),
            CCursor::new(state.search.chars().count()),
        )));
        edit.store(ui.ctx(), id);
    }
    // Escape drops focus before the field sees it.
    if response.lost_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
        state.search.clear();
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
fn open_row(row: &Row, sessions: &HashMap<SessionKey, Session>) -> Option<SidebarAction> {
    let schema = |key: &SessionKey| sessions.get(key).map(|s| &s.schema);
    Some(match row {
        Row::Table(key, t, ..) => {
            SidebarAction::OpenTable(key.clone(), schema(key)?.tables.get(*t)?.clone())
        }
        Row::Column(key, t, c, ..) => {
            let table = schema(key)?.tables.get(*t)?;
            let column = table.columns.get(*c)?.name.clone();
            SidebarAction::OpenColumn(key.clone(), table.clone(), column)
        }
        Row::Routine(key, r, ..) => {
            SidebarAction::OpenRoutine(key.clone(), schema(key)?.routines.get(*r)?.clone())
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
        let p = Palette::of(ui);
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, true, label)
        });
        if selected {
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

#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut Ui,
    state: &mut SidebarState,
    connections: &[ConnectionConfig],
    sessions: &HashMap<SessionKey, Session>,
    active: Option<&(SessionKey, String)>,
    actions: &mut Vec<SidebarAction>,
) {
    let p = Palette::of(ui);
    ui.horizontal(|ui| {
        widgets::section_label(ui, "EXPLORER");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::icon_button(ui, Icon::Plus, "New connection").clicked() {
                actions.push(SidebarAction::NewConnection);
            }
        });
    });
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
    search_box(ui, state);
    ui.add_space(Space::XS);
    scope_chips(ui, &mut state.scope);
    ui.add_space(Space::XS);

    if connections.is_empty() {
        ui.label(RichText::new("No connections yet").color(p.text_dim));
        return;
    }

    let searching = !SearchQuery::parse(&state.search).is_empty();
    let mut rows = Vec::new();
    let mut results = Vec::new();
    if searching {
        let (sources, closed, unloaded) = search_sources(connections, sessions);
        let fresh = state.refresh_search(sources);
        if fresh {
            state.search_collapsed.clear();
        }
        let (found, best) = search_rows(state, connections);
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

        let mut skipped = Vec::new();
        if closed > 0 {
            skipped.push(plural(closed, "connection"));
        }
        if unloaded > 0 {
            skipped.push(plural(unloaded, "database"));
        }
        let skipped = (!skipped.is_empty())
            .then(|| format!("Not loaded, not searched: {}", skipped.join(", ")));

        if rows.is_empty() {
            ui.add_space(Space::LG);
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
                if let Some(text) = skipped {
                    ui.label(RichText::new(text).size(TextSize::XS).color(p.text_dim));
                }
                ui.add_space(Space::XS);
                if ui.button("Clear search").clicked() {
                    state.search.clear();
                    state.focus_search = true;
                }
            });
            return;
        }
        if let Some(cache) = &state.cache {
            ui.label(RichText::new(summary(cache)).size(TextSize::XS).color(p.text_dim));
        }
        if let Some(text) = skipped {
            rows.push(Row::Note(text));
        }
    } else {
        state.cache = None;
        for (i, config) in connections.iter().enumerate() {
            rows.push(Row::Connection(i));
            let key = SessionKey {
                conn_id: config.id.clone(),
                database: String::new(),
            };
            let Some(session) = sessions.get(&key) else {
                continue;
            };
            if !state.expanded.contains(&key) {
                continue;
            }
            if session.databases.is_empty() {
                schema_rows(&mut rows, state, &key, session, 1);
                continue;
            }
            for database in &session.databases {
                let key = SessionKey {
                    conn_id: config.id.clone(),
                    database: database.clone(),
                };
                rows.push(Row::Database(key.clone()));
                if state.expanded.contains(&key)
                    && let Some(s) = sessions.get(&key)
                {
                    schema_rows(&mut rows, state, &key, s, 2);
                }
            }
        }
    }
    let cursor = results.get(state.selected).copied();
    let scroll_to = std::mem::take(&mut state.scroll_to_selected)
        .then_some(cursor)
        .flatten();
    // Enter opens the result under the cursor even when it is scrolled out of view.
    if enter && let Some(index) = cursor {
        actions.extend(open_row(&rows[index], sessions));
    }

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
                    Row::Connection(i) => {
                        let config = &connections[*i];
                        let key = SessionKey {
                            conn_id: config.id.clone(),
                            database: String::new(),
                        };
                        let session = sessions.get(&key);
                        let open = searching || (state.expanded.contains(&key) && session.is_some());
                        let line = Line::show(
                            ui,
                            0,
                            Some(open),
                            Some((Icon::Database, egui::Color32::TRANSPARENT)),
                            &config.name,
                            if config.read_only { "read-only" } else { "" },
                            true,
                            false,
                            &[],
                        );
                        let badge = Rect::from_center_size(
                            pos2(line.rect.left() + 27.0, line.rect.center().y),
                            vec2(20.0, 15.0),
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
                        if let Some(c) = TabColor::ALL.get(config.color as usize).and_then(|c| c.rgb())
                        {
                            let bar = Rect::from_min_size(line.rect.min, vec2(2.0, ROW_H));
                            ui.painter().rect_filled(bar, 1.0, c);
                        }
                        if line.response.clicked() && !searching {
                            if session.is_none() {
                                state.expanded.insert(key.clone());
                                actions.push(SidebarAction::Connect(key.clone()));
                            } else {
                                toggle(&mut state.expanded, &key);
                            }
                        }
                        line.response
                            .on_hover_text(config.summary())
                            .context_menu(|ui| {
                                ui.set_min_width(180.0);
                                let mut pick = |ui: &mut Ui, text: &str, action: SidebarAction| {
                                    if ui.button(text).clicked() {
                                        actions.push(action);
                                        ui.close();
                                    }
                                };
                                if session.is_none() {
                                    pick(ui, "Connect", SidebarAction::Connect(key.clone()));
                                } else {
                                    pick(ui, "New SQL query", SidebarAction::NewQuery(key.clone()));
                                    pick(ui, "Refresh", SidebarAction::Refresh(key.clone()));
                                    pick(
                                        ui,
                                        "Disconnect",
                                        SidebarAction::Disconnect(config.id.clone()),
                                    );
                                }
                                ui.separator();
                                pick(ui, "Edit…", SidebarAction::EditConnection(config.id.clone()));
                                pick(
                                    ui,
                                    "Duplicate",
                                    SidebarAction::DuplicateConnection(config.id.clone()),
                                );
                                pick(
                                    ui,
                                    "Delete",
                                    SidebarAction::DeleteConnection(config.id.clone()),
                                );
                            });
                    }
                    Row::Database(key) => {
                        let open = searching || state.expanded.contains(key);
                        let line = Line::show(
                            ui,
                            1,
                            Some(open),
                            Some((Icon::Database, p.text_dim)),
                            &key.database,
                            "",
                            false,
                            false,
                            &[],
                        );
                        if line.response.clicked() && !searching {
                            toggle(&mut state.expanded, key);
                            if !open && !sessions.contains_key(key) {
                                actions.push(SidebarAction::Connect(key.clone()));
                            }
                        }
                        line.response.context_menu(|ui| {
                            if ui.button("New SQL query").clicked() {
                                actions.push(SidebarAction::NewQuery(key.clone()));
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
                        let Some(table) = sessions.get(key).and_then(|s| s.schema.tables.get(*i))
                        else {
                            continue;
                        };
                        let name = table.display_name();
                        let entry = (key.clone(), name.clone());
                        let open = state.open_tables.contains(&entry);
                        let selected = if searching {
                            current
                        } else {
                            active.is_some_and(|(k, n)| k == key && n == &name)
                        };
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
                                state.open_tables.insert(entry);
                            }
                        } else if line.response.clicked() {
                            actions.push(SidebarAction::OpenTable(key.clone(), table.clone()));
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
                            pick(
                                ui,
                                "Open structure",
                                SidebarAction::OpenStructure(key.clone(), table.clone()),
                            );
                            pick(
                                ui,
                                "Show CREATE SQL",
                                SidebarAction::OpenDdl(key.clone(), table.clone()),
                            );
                            pick(ui, "New SQL query", SidebarAction::NewQuery(key.clone()));
                            ui.separator();
                            if ui.button("Copy name").clicked() {
                                ui.ctx().copy_text(name.clone());
                                ui.close();
                            }
                        });
                    }
                    Row::Column(key, t, c, depth, hit) => {
                        let Some(table) = sessions.get(key).and_then(|s| s.schema.tables.get(*t))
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
                                actions.extend(open_row(row, sessions));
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
                                sessions.get(key).and_then(|s| s.schema.tables.get(*t))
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
                    Row::Note(text) => {
                        let (rect, response) = ui.allocate_exact_size(
                            vec2(ui.available_width(), ROW_H),
                            Sense::hover(),
                        );
                        ui.painter().with_clip_rect(rect).text(
                            pos2(rect.left() + 4.0, rect.center().y),
                            Align2::LEFT_CENTER,
                            text,
                            FontId::proportional(TextSize::XS),
                            p.text_dim,
                        );
                        response.on_hover_text(text);
                    }
                    Row::Routine(key, i, depth, hit) => {
                        let Some(routine) =
                            sessions.get(key).and_then(|s| s.schema.routines.get(*i))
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
                            actions.extend(open_row(row, sessions));
                        }
                    }
                }
            }
        });
}
