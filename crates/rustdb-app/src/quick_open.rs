//! Ctrl+P palette: jump to any table, view, routine or column of a connected database.
//! Matching and ranking are the explorer's, see `rustdb_core::search`.
use std::collections::HashMap;

use egui::{FontId, Key, Modifiers, RichText, Sense, pos2, vec2};
use rustdb_core::model::ConnectionConfig;
use rustdb_core::search::{ObjectKind, ObjectRef, SearchQuery, SearchScope, search_schema};

use crate::catalog::CatalogCache;
use crate::sidebar::{SYNTAX, SidebarAction, Sources, marked, search_sources};
use crate::state::{Session, SessionKey};
use crate::theme::{Palette, Radius, Space, TextSize};
use crate::widgets::{self, Icon};

/// Results listed; typing more narrows them down.
const LIMIT: usize = 200;
/// Matching columns listed per table.
const COLUMNS_PER_TABLE: usize = 5;

#[derive(Default)]
pub struct QuickOpen {
    query: String,
    selected: usize,
    cache: Option<Cache>,
}

/// Results are computed only when the query or a schema changes.
struct Cache {
    query: String,
    sources: Sources,
    entries: Vec<Entry>,
    /// How many there were before the list was cut to `LIMIT`.
    total: usize,
}

struct Entry {
    /// Index into `Cache::sources`.
    source: usize,
    object: ObjectRef,
    column: Option<usize>,
    kind: ObjectKind,
    score: i32,
    label: String,
    /// Matched characters of `label`.
    marks: Vec<usize>,
}

pub enum Pick {
    Close,
    Open(SidebarAction),
}

/// Ranked results. An empty query lists every table and view by name.
fn entries(sources: &Sources, query: &str) -> Vec<Entry> {
    let parsed = SearchQuery::parse(query);
    let mut out = Vec::new();
    for (source, (_, schema)) in sources.iter().enumerate() {
        if parsed.is_empty() {
            out.extend(schema.tables.iter().enumerate().map(|(i, table)| {
                let kind = if table.is_view {
                    ObjectKind::View
                } else {
                    ObjectKind::Table
                };
                Entry {
                    source,
                    object: ObjectRef::Table(i),
                    column: None,
                    kind,
                    score: 0,
                    label: table.display_name(),
                    marks: Vec::new(),
                }
            }));
            continue;
        }
        for hit in search_schema(schema, &parsed, SearchScope::default()) {
            let entry = |column, label, marks| Entry {
                source,
                object: hit.object,
                column,
                kind: hit.kind,
                score: hit.score,
                label,
                marks,
            };
            match hit.object {
                ObjectRef::Routine(i) => {
                    if let Some(routine) = schema.routines.get(i) {
                        out.push(entry(None, routine.name.clone(), hit.marks.clone()));
                    }
                }
                ObjectRef::Table(i) => {
                    let Some(table) = schema.tables.get(i) else {
                        continue;
                    };
                    let name = table.display_name();
                    // A table found through its columns only, or asked for as
                    // `table.column`, is listed as those columns.
                    let named = !hit.marks.is_empty() && !hit.column_first;
                    if named || hit.columns.is_empty() {
                        out.push(entry(None, name.clone(), hit.marks.clone()));
                    }
                    let offset = name.chars().count() + 1;
                    for found in hit.columns.iter().take(COLUMNS_PER_TABLE) {
                        let Some(column) = table.columns.get(found.column) else {
                            continue;
                        };
                        let mut marks = hit.marks.clone();
                        marks.extend(found.marks.iter().map(|m| m + offset));
                        let label = format!("{name}.{}", column.name);
                        out.push(entry(Some(found.column), label, marks));
                    }
                }
            }
        }
    }
    // Stable, so a table stays above its own columns and they keep their order.
    if parsed.is_empty() {
        out.sort_by(|a, b| a.label.cmp(&b.label));
    } else {
        out.sort_by_key(|e| std::cmp::Reverse(e.score));
    }
    out
}

impl QuickOpen {
    fn refresh(&mut self, sources: Sources) {
        let fresh = self.cache.as_ref().is_some_and(|c| {
            c.query == self.query
                && c.sources.len() == sources.len()
                && c.sources
                    .iter()
                    .zip(&sources)
                    .all(|(a, b)| a.0 == b.0 && std::sync::Arc::ptr_eq(&a.1, &b.1))
        });
        if fresh {
            return;
        }
        let mut entries = entries(&sources, &self.query);
        let total = entries.len();
        entries.truncate(LIMIT);
        self.cache = Some(Cache {
            query: self.query.clone(),
            sources,
            entries,
            total,
        });
    }
}

fn open(sources: &Sources, entry: &Entry) -> Option<SidebarAction> {
    let (key, schema) = sources.get(entry.source)?;
    Some(match entry.object {
        ObjectRef::Routine(i) => {
            SidebarAction::OpenRoutine(key.clone(), schema.routines.get(i)?.clone())
        }
        ObjectRef::Table(i) => {
            let table = schema.tables.get(i)?;
            match entry.column {
                Some(c) => {
                    let column = table.columns.get(c)?.name.clone();
                    SidebarAction::OpenColumn(key.clone(), table.clone(), column)
                }
                None => SidebarAction::OpenTable(key.clone(), table.clone()),
            }
        }
    })
}

pub fn show(
    ctx: &egui::Context,
    state: &mut QuickOpen,
    connections: &[ConnectionConfig],
    sessions: &HashMap<SessionKey, Session>,
    catalog: &CatalogCache,
) -> Option<Pick> {
    state.refresh(search_sources(connections, sessions, catalog).0);
    let count = state.cache.as_ref().map_or(0, |c| c.entries.len());
    let (up, down, enter) = ctx.input_mut(|i| {
        (
            i.consume_key(Modifiers::NONE, Key::ArrowUp),
            i.consume_key(Modifiers::NONE, Key::ArrowDown),
            i.consume_key(Modifiers::NONE, Key::Enter),
        )
    });
    if down {
        state.selected += 1;
    }
    if up {
        state.selected = state.selected.saturating_sub(1);
    }
    state.selected = state.selected.min(count.saturating_sub(1));

    let mut pick = None;
    let modal = egui::Modal::new(egui::Id::unique("quick-open")).show(ctx, |ui| {
        let p = Palette::of(ui);
        ui.set_width(560.0);
        let input = ui.add(
            egui::TextEdit::singleline(&mut state.query)
                .hint_text("Type a table, view, routine or column name…")
                .desired_width(f32::INFINITY),
        );
        input.request_focus();
        if input.changed() {
            state.selected = 0;
        }
        let Some(cache) = &state.cache else {
            return;
        };
        if cache.entries.is_empty() {
            ui.label(RichText::new("Nothing found in connected databases").color(p.text_dim));
            return;
        }
        egui::ScrollArea::vertical()
            .max_height(360.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for (i, entry) in cache.entries.iter().enumerate() {
                    let (rect, response) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, true, &entry.label)
                    });
                    if i == state.selected {
                        ui.painter().rect_filled(rect, Radius::MD, p.selected);
                        if up || down || input.changed() {
                            ui.scroll_to_rect(rect, None);
                        }
                    } else if response.hovered() {
                        ui.painter().rect_filled(rect, Radius::MD, p.hover);
                    }
                    let Some((key, schema)) = cache.sources.get(entry.source) else {
                        continue;
                    };
                    let column = match (entry.object, entry.column) {
                        (ObjectRef::Table(t), Some(c)) => {
                            schema.tables.get(t).and_then(|t| t.columns.get(c))
                        }
                        _ => None,
                    };
                    let (glyph, color) = match (column, entry.kind) {
                        (Some(c), _) if c.is_primary_key => (Icon::Key, p.modified),
                        (Some(_), _) => (Icon::Columns, p.text_dim),
                        (None, ObjectKind::Table) => (Icon::Table, p.accent),
                        (None, ObjectKind::View) => (Icon::View, p.conflict),
                        (None, ObjectKind::Trigger) => (Icon::Trigger, p.modified),
                        (None, _) => (Icon::Function, p.added),
                    };
                    let icon = egui::Rect::from_center_size(
                        pos2(rect.left() + 14.0, rect.center().y),
                        vec2(14.0, 14.0),
                    );
                    widgets::paint_icon(ui.painter(), icon, glyph, color);

                    let conn = connections.iter().find(|c| c.id == key.conn_id);
                    let mut context = conn.map_or(String::new(), |c| c.name.clone());
                    if !key.database.is_empty() {
                        context = format!("{context} / {}", key.database);
                    }
                    if let Some(column) = column {
                        context = format!("{}  ·  {context}", column.data_type.to_lowercase());
                    }
                    if !sessions.contains_key(key) {
                        context = format!("{context}  ·  cached");
                    }
                    let context = ui.painter().layout_no_wrap(
                        context,
                        FontId::proportional(TextSize::XS),
                        p.text_dim,
                    );
                    let right = rect.right() - 8.0 - context.size().x;
                    ui.painter().galley(
                        pos2(right, rect.center().y - context.size().y / 2.0),
                        context,
                        p.text_dim,
                    );
                    let text_right_limit = if let Some(c) = conn {
                        let eng_rect = egui::Rect::from_center_size(
                            pos2(right - 12.0, rect.center().y),
                            vec2(12.0, 12.0),
                        );
                        widgets::paint_engine_icon(ui.painter(), eng_rect, c.kind);
                        right - 22.0
                    } else {
                        right
                    };

                    // A long name must not run under the context on the right.
                    let painter = ui.painter().with_clip_rect(egui::Rect::from_min_max(
                        rect.min,
                        pos2(text_right_limit - Space::SM, rect.bottom()),
                    ));
                    let name = painter.layout_job(marked(
                        &entry.label,
                        &entry.marks,
                        FontId::proportional(TextSize::MD),
                        &p,
                    ));
                    painter.galley(
                        pos2(rect.left() + 30.0, rect.center().y - name.size().y / 2.0),
                        name,
                        p.text,
                    );
                    if response.clicked() || (enter && i == state.selected) {
                        pick = open(&cache.sources, entry).map(Pick::Open);
                    }
                }
            });
        ui.horizontal(|ui| {
            let shown = cache.entries.len();
            let found = if cache.total > shown {
                format!("{shown} of {} results", cache.total)
            } else {
                format!("{shown} result{}", if shown == 1 { "" } else { "s" })
            };
            ui.label(RichText::new(found).size(TextSize::XS).color(p.text_dim));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    RichText::new("↑ ↓ choose · Enter open · Esc close · syntax ⓘ")
                        .size(TextSize::XS)
                        .color(p.text_dim),
                )
                .on_hover_text(SYNTAX);
            });
        });
    });
    if pick.is_none() && modal.should_close() {
        pick = Some(Pick::Close);
    }
    pick
}
