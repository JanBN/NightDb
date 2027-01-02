//! Table tab: data grid, form view, structure, DDL and the master-detail pane.
use egui::{Frame, Margin, RichText, Stroke, Ui, vec2};
use nightdb_core::export::{ExportFormat, export};
use nightdb_core::model::{CellValue, ColumnInfo, DbKind, TableInfo};

use crate::editor::code_view;
use crate::fonts::semibold;
use crate::grid::{Grid, GridEvent, GridModel, GridOptions, GridState, group, parse_input};
use crate::mongo_view::{MongoViewAction, show_mongo_results};
use crate::state::{ChangeDelta, DetailLink, Loading, MAX_DETAIL_KEYS, TableTab, TableView};
use crate::theme::{FILTER_ACTIVE, Palette, Radius, Space, TextSize};
use crate::widgets::{self, Icon};

/// Requests the app has to carry out.
pub enum TableAction {
    Reload { tab_id: u64 },
    LoadMore { tab_id: u64 },
    ReviewChanges { tab_id: u64 },
    FetchDdl,
    /// Open `table` filtered to `column = value`.
    OpenTable { schema: Option<String>, table: String, column: String, value: CellValue },
    OpenDetail { parent_id: u64, link: DetailLink },
    CloseDetail { parent_id: u64 },
    SyncDetail { parent_id: u64 },
    OpenQuery { sql: String },
    ToggleInspector,
    ShowInspector,
    Cancel,
    Toast { error: bool, text: String },
    Export { format: ExportFormat, tab_id: u64 },
    OpenMongoQueryBuilder,
    RunMongoExplain,
    CountMongoAll { collection: String },
    CopyText(String),
    EditMongoDoc {
        collection: String,
        read_only: bool,
        doc: nightdb_core::mongo::MongoValue,
        mode: crate::mongo_doc_dialog::MongoDocViewMode,
    },
    MongoViewPrefsChanged(crate::mongo_view::MongoViewMode, usize),
    AddColumn,
    RenameColumn(String),
    DropColumn(String),
    CreateIndex,
    DropIndex(String),
}

/// Tables that reference `table` or are referenced by it.
pub struct Relations {
    pub links: Vec<(DetailLink, bool)>,
}

impl Relations {
    pub fn of(table: &TableInfo, all: &[TableInfo]) -> Self {
        let mut links = Vec::new();
        for fk in &table.foreign_keys {
            links.push((
                DetailLink {
                    table_schema: fk.to_schema.clone(),
                    table: fk.to_table.clone(),
                    master_col: fk.from_column.clone(),
                    detail_col: fk.to_column.clone(),
                },
                false,
            ));
        }
        for t in all {
            for fk in &t.foreign_keys {
                if fk.to_table == table.name {
                    links.push((
                        DetailLink {
                            table_schema: t.schema.clone(),
                            table: t.name.clone(),
                            master_col: fk.to_column.clone(),
                            detail_col: fk.from_column.clone(),
                        },
                        true,
                    ));
                }
            }
        }
        Self { links }
    }
}

struct DetailHeader {
    parent_id: u64,
    link: Option<DetailLink>,
    capped: bool,
}

pub fn show(
    ui: &mut Ui,
    tab: &mut TableTab,
    show_panel: bool,
    panel_width: &mut f32,
    schema_tables: &[TableInfo],
    actions: &mut Vec<TableAction>,
) {
    show_level(
        ui,
        tab,
        show_panel,
        panel_width,
        schema_tables,
        None,
        actions,
    );
}

fn show_level(
    ui: &mut Ui,
    tab: &mut TableTab,
    show_panel: bool,
    panel_width: &mut f32,
    schema_tables: &[TableInfo],
    detail_header: Option<DetailHeader>,
    actions: &mut Vec<TableAction>,
) {
    let p = Palette::of(ui);
    if let Some(hdr) = &detail_header {
        toolbar_frame(p).show(ui, |ui| {
            ui.horizontal(|ui| {
                let (icon, _) = ui.allocate_exact_size(vec2(16.0, 24.0), egui::Sense::hover());
                widgets::paint_icon(ui.painter(), icon, Icon::Link, p.accent);
                ui.label(
                    RichText::new(tab.table.display_name())
                        .font(semibold(TextSize::MD))
                        .color(p.text),
                );
                if let Some(link) = &hdr.link {
                    ui.label(
                        RichText::new(format!("{} = {}", link.detail_col, link.master_col))
                            .size(TextSize::SM)
                            .color(p.text_dim),
                    );
                }
                if hdr.capped {
                    ui.label(
                        RichText::new(format!("first {MAX_DETAIL_KEYS} selected values only"))
                            .size(TextSize::SM)
                            .color(FILTER_ACTIVE),
                    );
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::icon_button(ui, Icon::Close, "Close detail").clicked() {
                        actions.push(TableAction::CloseDetail {
                            parent_id: hdr.parent_id,
                        });
                    }
                });
            });
        });
    }

    if tab.detail.is_none() {
        level_body(
            ui,
            tab,
            show_panel,
            panel_width,
            schema_tables,
            detail_header.is_some(),
            actions,
        );
        return;
    }

    let parent_id = tab.id;
    let link = tab.detail_link.clone();
    let capped = tab.detail_capped;
    egui::Panel::bottom(egui::Id::unique(("detail", tab.id)))
        .resizable(true)
        .default_size((ui.available_height() * 0.42).max(160.0))
        .min_size(130.0)
        .frame(Frame::new().fill(p.bg).stroke(Stroke::new(1.0, p.border)))
        .show(ui, |ui| {
            let Some(detail) = tab.detail.as_deref_mut() else {
                return;
            };
            show_level(
                ui,
                detail,
                show_panel,
                panel_width,
                schema_tables,
                Some(DetailHeader {
                    parent_id,
                    link,
                    capped,
                }),
                actions,
            );
        });
    egui::CentralPanel::default()
        .frame(Frame::new().fill(p.bg))
        .show(ui, |ui| {
            level_body(
                ui,
                tab,
                show_panel,
                panel_width,
                schema_tables,
                detail_header.is_some(),
                actions,
            );
        });
}

fn level_body(
    ui: &mut Ui,
    tab: &mut TableTab,
    show_panel: bool,
    panel_width: &mut f32,
    schema_tables: &[TableInfo],
    detail: bool,
    actions: &mut Vec<TableAction>,
) {
    let p = Palette::of(ui);
    if !show_panel {
        pane(ui, tab, detail, actions);
        return;
    }

    let relations = Relations::of(&tab.table, schema_tables);
    let resp = egui::Panel::left(egui::Id::unique(("table-panel", tab.id)))
        .exact_size(*panel_width)
        .resizable(false)
        .frame(
            Frame::new()
                .fill(p.panel_bg)
                .stroke(Stroke::new(1.0, p.border)),
        )
        .show(ui, |ui| {
            crate::table_panel::show(ui, tab, &relations, schema_tables, actions);
        });
    let rect = resp.response.rect;
    let resize_rect = egui::Rect::from_min_max(
        egui::pos2(rect.right() - 3.0, rect.top()),
        egui::pos2(rect.right() + 3.0, rect.bottom()),
    );
    let resize = ui.interact(
        resize_rect,
        ui.scope_id().with(("table-panel-resize", tab.id)),
        egui::Sense::drag(),
    );
    if resize.hovered() || resize.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        ui.painter()
            .vline(rect.right(), rect.y_range(), Stroke::new(2.0, p.accent));
    }
    if resize.dragged() {
        *panel_width = (*panel_width + resize.drag_delta().x).clamp(200.0, 480.0);
    }

    egui::CentralPanel::default()
        .frame(Frame::new().fill(p.bg))
        .show(ui, |ui| {
            pane(ui, tab, detail, actions);
        });
}

fn toolbar_frame(p: Palette) -> Frame {
    Frame::new()
        .fill(p.panel_bg)
        .inner_margin(Margin::symmetric(10, 6))
}

fn pane(
    ui: &mut Ui,
    tab: &mut TableTab,
    detail: bool,
    actions: &mut Vec<TableAction>,
) {
    let tab_id = tab.id;
    let p = Palette::of(ui);
    if !detail {
        toolbar_frame(p).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            toolbar(ui, tab, actions);
        });
        widgets::hline(ui);
    }

    if let Some(error) = tab.error.clone() {
        Frame::new()
            .fill(p.deleted.gamma_multiply(0.12))
            .inner_margin(Margin::symmetric(12, 6))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (icon, _) = ui.allocate_exact_size(vec2(16.0, 20.0), egui::Sense::hover());
                    widgets::paint_icon(ui.painter(), icon, Icon::Info, p.deleted);
                    ui.add(egui::Label::new(RichText::new(&error).color(p.deleted)).wrap());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if widgets::icon_button(ui, Icon::Close, "Dismiss").clicked() {
                            tab.error = None;
                        }
                    });
                });
            });
    }

    // Footer first, so that the content gets every remaining pixel.
    egui::Panel::bottom(egui::Id::unique(("table-footer", tab.id)))
        .exact_size(32.0)
        .frame(
            Frame::new()
                .fill(p.panel_bg)
                .inner_margin(Margin::symmetric(12, 6)),
        )
        .show(ui, |ui| footer(ui, tab, actions));
    egui::CentralPanel::default()
        .frame(Frame::new().fill(p.bg))
        .show(ui, |ui| match tab.view {
            TableView::Data => data(ui, tab, actions),
            TableView::Form => form(ui, tab, actions),
            TableView::Json => json_view(ui, tab),
            TableView::Structure => structure(ui, tab, actions),
            TableView::Ddl => ddl(ui, tab, actions),
        });
    let _ = tab_id;
}

fn toolbar(ui: &mut Ui, tab: &mut TableTab, actions: &mut Vec<TableAction>) {
    let p = Palette::of(ui);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(Space::XS, Space::XS);

        let ddl_label = if tab.target.kind == DbKind::Mongo {
            "Script"
        } else {
            "SQL"
        };
        let views = [
            (TableView::Data, "Data"),
            (TableView::Form, "Form"),
            (TableView::Json, "JSON"),
            (TableView::Structure, "Structure"),
            (TableView::Ddl, ddl_label),
        ];
        if let Some(view) = widgets::segmented(ui, tab.view, &views) {
            tab.view = view;
        }
        ui.add_space(Space::SM);

        if widgets::icon_text_button(ui, Icon::Refresh, "Refresh", false, None)
            .on_hover_text("F5")
            .clicked()
        {
            actions.push(TableAction::Reload { tab_id: tab.id });
        }
        if !matches!(tab.view, TableView::Data | TableView::Form) {
            return;
        }

        let editable = tab.read_only_reason().is_none();
        ui.add_enabled_ui(editable, |ui| {
            let add = widgets::icon_text_button(ui, Icon::Plus, "Row", false, None);
            let hint = tab.read_only_reason().unwrap_or("Add a new row");
            if add.on_hover_text(hint).on_disabled_hover_text(hint).clicked() {
                add_row(tab, None);
            }
        });
        ui.add_enabled_ui(editable && tab.grid.selection().is_some(), |ui| {
            if widgets::icon_button(ui, Icon::Trash, "Delete selected rows (Ctrl+Del)").clicked() {
                delete_selected(tab);
            }
        });

        if tab.has_changes() {
            let count = tab.change_count();
            let label = format!("Save {count} change{}", if count == 1 { "" } else { "s" });
            ui.add_enabled_ui(!tab.committing, |ui| {
                let review_hint = if tab.target.kind == DbKind::Mongo {
                    "Review the script and commit (Ctrl+S)"
                } else {
                    "Review the SQL and commit (Ctrl+S)"
                };
                if widgets::filled_button(ui, Some(Icon::Check), &label, p.success_fill)
                    .on_hover_text(review_hint)
                    .clicked()
                {
                    actions.push(TableAction::ReviewChanges { tab_id: tab.id });
                }
                if widgets::icon_text_button(ui, Icon::Discard, "Revert", false, None).clicked() {
                    tab.discard_changes();
                }
            });
        }
        if tab.can_undo() || tab.can_redo() {
            ui.add_enabled_ui(!tab.committing && tab.can_undo(), |ui| {
                if ui
                    .add(
                        egui::Button::new(RichText::new("Undo").size(TextSize::SM))
                            .min_size(vec2(0.0, 24.0)),
                    )
                    .on_hover_text("Undo (Ctrl+Z)")
                    .clicked()
                {
                    tab.undo();
                }
            });
            ui.add_enabled_ui(!tab.committing && tab.can_redo(), |ui| {
                if ui
                    .add(
                        egui::Button::new(RichText::new("Redo").size(TextSize::SM))
                            .min_size(vec2(0.0, 24.0)),
                    )
                    .on_hover_text("Redo (Ctrl+Y / Ctrl+Shift+Z)")
                    .clicked()
                {
                    tab.redo();
                }
            });
        }
        ui.add_space(Space::SM);

        if tab.has_filters()
            && widgets::icon_text_button(ui, Icon::Filter, "Clear", false, Some(FILTER_ACTIVE))
                .on_hover_text("Clear all filters")
                .clicked()
        {
            tab.filters.clear();
            tab.panel_filters.clear();
            tab.search.clear();
            apply_filters(tab, false, actions);
        }

        export_menu(ui, tab, actions);
        if widgets::icon_text_button(ui, Icon::Info, "Value", false, None)
            .on_hover_text("Cell inspector (F3)")
            .clicked()
        {
            actions.push(TableAction::ToggleInspector);
        }
    });
}

fn export_menu(ui: &mut Ui, tab: &TableTab, actions: &mut Vec<TableAction>) {
    let button = widgets::icon_text_button(ui, Icon::Download, "Export", false, None);
    egui::Popup::menu(&button).show(|ui| {
        ui.set_min_width(230.0);
        widgets::section_label(ui, "COPY LOADED ROWS");
        for format in ExportFormat::ALL {
            if ui.button(format.label()).clicked() {
                let cols = tab.grid.visible();
                ui.ctx().copy_text(export(
                    format,
                    tab.target.kind,
                    &tab.table.name,
                    &tab.columns,
                    &cols,
                    tab.rows.iter().map(Vec::as_slice),
                ));
                actions.push(TableAction::Toast {
                    error: false,
                    text: format!("Copied {} rows", group(tab.rows.len() as u64)),
                });
                ui.close();
            }
        }
        ui.separator();
        widgets::section_label(ui, "SAVE ALL MATCHING ROWS");
        for format in ExportFormat::ALL {
            if ui.button(format!("{} file…", format.label())).clicked() {
                actions.push(TableAction::Export {
                    format,
                    tab_id: tab.id,
                });
                ui.close();
            }
        }
    });
}

fn footer(ui: &mut Ui, tab: &mut TableTab, actions: &mut Vec<TableAction>) {
    let p = Palette::of(ui);
    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = Space::MD;
        let label_text = |text: String| RichText::new(text).size(TextSize::SM).color(p.text_dim);
        let loaded = group(tab.rows.len() as u64);
        let rows = match tab.total {
            Some(1) if tab.rows.len() == 1 => "1 row".into(),
            Some(total) if total == tab.rows.len() as u64 => format!("{loaded} rows"),
            Some(total) => format!("{loaded} of {} rows loaded", group(total)),
            None => format!("{loaded} rows loaded"),
        };
        ui.label(label_text(rows));
        if !matches!(tab.view, TableView::Data | TableView::Form) {
            return;
        }
        if tab.loading.is_some() || tab.committing {
            ui.add(egui::Spinner::new().size(13.0));
            let text = if tab.committing {
                "Saving…"
            } else if tab.loading == Some(Loading::Append) {
                "Loading more…"
            } else {
                "Loading…"
            };
            ui.label(label_text(text.into()));
            if !tab.committing && ui.small_button("Cancel").clicked() {
                actions.push(TableAction::Cancel);
            }
        } else {
            ui.label(label_text(format!(
                "{} ms",
                group(u64::try_from(tab.elapsed_ms).unwrap_or(u64::MAX))
            )));
            if !tab.exhausted
                && !tab.rows.is_empty()
                && ui.small_button("Load next 1 000").clicked()
            {
                actions.push(TableAction::LoadMore { tab_id: tab.id });
            }
        }
        if let Some(reason) = tab.read_only_reason() {
            ui.label(label_text("Read-only".into())).on_hover_text(reason);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let Some(stats) = tab.grid.selection_stats(tab) {
                ui.add(
                    egui::Label::new(RichText::new(stats).size(TextSize::SM).color(p.text))
                        .truncate(),
                );
            } else if !tab.sql.is_empty() {
                let sql = ui.add(
                    egui::Label::new(label_text(tab.sql.clone()))
                        .truncate()
                        .sense(egui::Sense::click()),
                );
                if sql.on_hover_text("Click to open this query in the editor").clicked() {
                    actions.push(TableAction::OpenQuery {
                        sql: tab.sql.clone(),
                    });
                }
            }
        });
    });
}

/// Send the typed filters to the server, unless staged changes would be lost.
pub(crate) fn apply_filters(tab: &mut TableTab, _detail: bool, actions: &mut Vec<TableAction>) {
    let changed = tab.search != tab.applied_search
        || tab
            .filters
            .iter()
            .filter(|(_, v)| !v.trim().is_empty())
            .count()
            != tab
                .applied_filters
                .iter()
                .filter(|(_, v)| !v.trim().is_empty())
                .count()
        || tab
            .filters
            .iter()
            .any(|(k, v)| v.trim() != tab.applied_filters.get(k).map_or("", |s| s.trim()));
    if changed {
        actions.push(TableAction::Reload { tab_id: tab.id });
    }
}

fn record_deltas(tab: &mut TableTab, mut deltas: Vec<ChangeDelta>) {
    match deltas.len() {
        0 => {}
        1 => tab.record_undo(deltas.pop().expect("len == 1")),
        _ => tab.record_undo(ChangeDelta::Batch(deltas)),
    }
}

pub fn add_row(tab: &mut TableTab, template: Option<usize>) {
    let row: Vec<Option<CellValue>> = tab
        .columns
        .iter()
        .enumerate()
        .map(|(col, column)| {
            // A copied row gets a fresh key from the database.
            template
                .filter(|_| !column.is_primary_key)
                .map(|r| tab.value(r, col).clone())
        })
        .collect();
    tab.inserted.insert(0, row.clone());
    tab.record_undo(ChangeDelta::InsertRow {
        row: 0,
        values: row,
    });
    tab.view = TableView::Data;
    tab.grid.reset_view();
    tab.grid.select(0, 0);
}

/// Stage deletion of display rows; new rows are simply dropped.
pub fn delete_rows(tab: &mut TableTab, mut rows: Vec<usize>) {
    rows.sort_unstable();
    rows.dedup();
    let new = tab.inserted.len();
    let existing: Vec<usize> = rows.iter().filter(|&&r| r >= new).map(|&r| r - new).collect();
    let mut deltas = Vec::new();
    // Deleting an already marked selection unmarks it.
    if !existing.is_empty() && existing.iter().all(|r| tab.deleted.contains(r)) {
        for r in &existing {
            if tab.deleted.remove(r) {
                deltas.push(ChangeDelta::ToggleDeleted {
                    row: *r,
                    was_deleted: true,
                });
            }
        }
    } else {
        for r in existing {
            if r < tab.rows.len() && tab.deleted.insert(r) {
                deltas.push(ChangeDelta::ToggleDeleted {
                    row: r,
                    was_deleted: false,
                });
            }
        }
    }
    for r in rows.into_iter().rev().filter(|&r| r < new) {
        let values = tab.inserted.remove(r);
        deltas.push(ChangeDelta::DeleteInserted { row: r, values });
    }
    record_deltas(tab, deltas);
}

pub fn delete_selected(tab: &mut TableTab) {
    if let Some(((a, b), _)) = tab.grid.selection() {
        let last = tab.row_count().saturating_sub(1);
        delete_rows(tab, (a..=b.min(last)).collect());
    }
}

fn data(ui: &mut Ui, tab: &mut TableTab, actions: &mut Vec<TableAction>) {
    if tab.target.kind == DbKind::Mongo
        && let Some(mongo_res) = tab.mongo_result.as_ref()
        && mongo_res.mongo.is_some()
    {
        let mut mongo_actions = Vec::new();
        show_mongo_results(
            ui,
            mongo_res,
            &tab.table.indexes,
            &mut tab.mongo_view,
            &mut mongo_actions,
        );
        for ma in mongo_actions {
            match ma {
                MongoViewAction::OpenQueryBuilder => {
                    actions.push(TableAction::OpenMongoQueryBuilder);
                }
                MongoViewAction::RunExplain => {
                    actions.push(TableAction::RunMongoExplain);
                }
                MongoViewAction::CopyText(text) => {
                    actions.push(TableAction::CopyText(text));
                }
                MongoViewAction::Refresh => {
                    actions.push(TableAction::Reload { tab_id: tab.id });
                }
                MongoViewAction::CountAll(collection) => {
                    actions.push(TableAction::CountMongoAll { collection });
                }
                MongoViewAction::EditDocument(doc) => {
                    let coll = mongo_res
                        .mongo
                        .as_ref()
                        .and_then(|m| m.collection.clone())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| tab.table.name.clone());
                    let mode =
                        if tab.mongo_view.mode == crate::mongo_view::MongoViewMode::Tree {
                            crate::mongo_doc_dialog::MongoDocViewMode::Tree
                        } else {
                            crate::mongo_doc_dialog::MongoDocViewMode::Json
                        };
                    actions.push(TableAction::EditMongoDoc {
                        collection: coll,
                        read_only: tab.read_only_reason().is_some(),
                        doc,
                        mode,
                    });
                }
                MongoViewAction::ViewPrefsChanged(mode, ps) => {
                    actions.push(TableAction::MongoViewPrefsChanged(mode, ps));
                }
            }
        }
        return;
    }
    let p = Palette::of(ui);
    let editable = tab.read_only_reason().is_none();
    let keys = tab.table.key_columns();
    let fks: Vec<String> = tab
        .table
        .foreign_keys
        .iter()
        .map(|f| f.from_column.clone())
        .collect();
    let id = egui::Id::unique(("table-grid", tab.id));
    // The grid reads the tab while owning its state and filter texts.
    let mut grid = std::mem::take(&mut tab.grid);
    let mut filters = std::mem::take(&mut tab.filters);
    let sorts = tab.sorts.clone();
    let name = tab.table.name.clone();
    let kind = tab.target.kind;
    let area = ui.available_rect_before_wrap();
    let events = Grid {
        id,
        model: &*tab,
        state: &mut grid,
        filters: Some(&mut filters),
        options: GridOptions {
            editable,
            sorts: &sorts,
            key_columns: &keys,
            fk_columns: &fks,
            kind: Some(kind),
            table_name: &name,
            can_undo: tab.can_undo(),
            can_redo: tab.can_redo(),
        },
    }
    .show(ui);
    tab.grid = grid;
    tab.filters = filters;

    if tab.row_count() == 0 && tab.loading.is_none() {
        let text = if tab.has_filters() {
            "No rows match the filters"
        } else {
            "This table is empty"
        };
        ui.painter().text(
            area.center(),
            egui::Align2::CENTER_CENTER,
            text,
            egui::FontId::proportional(TextSize::MD),
            p.text_dim,
        );
    }

    let mut reload = false;
    for event in events {
        match event {
            GridEvent::Sort { col, additive } => {
                if let Some(name) = tab.columns.get(col).map(|c| c.name.clone()) {
                    tab.next_sort(&name, additive);
                    reload = true;
                }
            }
            GridEvent::SortSet { col, dir } => {
                if let Some(name) = tab.columns.get(col).map(|c| c.name.clone()) {
                    tab.set_sort(&name, dir, false);
                    reload = true;
                }
            }
            GridEvent::FilterSubmit => apply_filters(tab, false, actions),
            GridEvent::Edit { row, col, value } => {
                if editable {
                    if let Some(delta) = tab.set_value_recorded(row, col, value) {
                        tab.record_undo(delta);
                    }
                }
            }
            GridEvent::DeleteRows { rows } => delete_rows(tab, rows),
            GridEvent::DuplicateRow { row } => add_row(tab, Some(row)),
            GridEvent::RevertCells { cells } => {
                let new = tab.inserted.len();
                let mut deltas = Vec::new();
                for (row, col) in cells {
                    if let Some(r) = row.checked_sub(new) {
                        if let Some(prev) = tab.edits.remove(&(r, col)) {
                            deltas.push(ChangeDelta::EditExisting {
                                row: r,
                                col,
                                prev: Some(prev),
                                next: None,
                            });
                        }
                        if tab.deleted.remove(&r) {
                            deltas.push(ChangeDelta::ToggleDeleted {
                                row: r,
                                was_deleted: true,
                            });
                        }
                    }
                }
                record_deltas(tab, deltas);
            }
            GridEvent::FollowReference { row, col } => follow(tab, row, col, actions),
            GridEvent::OpenInspector => actions.push(TableAction::ShowInspector),
            GridEvent::SelectionChanged => {
                if tab.detail.is_some() {
                    actions.push(TableAction::SyncDetail { parent_id: tab.id });
                }
            }
            GridEvent::InsertRow => {
                if editable {
                    add_row(tab, None);
                }
            }
            GridEvent::InsertRowsWithValues { rows } => {
                if editable {
                    let mut deltas = Vec::new();
                    for pairs in rows {
                        let mut values = vec![None; tab.columns.len()];
                        for (col, val) in pairs {
                            if let Some(slot) = values.get_mut(col) {
                                *slot = Some(val);
                            }
                        }
                        let row_idx = tab.inserted.len();
                        tab.inserted.push(values.clone());
                        deltas.push(ChangeDelta::InsertRow {
                            row: row_idx,
                            values,
                        });
                    }
                    record_deltas(tab, deltas);
                }
            }
            GridEvent::Undo => {
                if editable {
                    tab.undo();
                }
            }
            GridEvent::Redo => {
                if editable {
                    tab.redo();
                }
            }
            GridEvent::Autofill {
                source: (sr0, sc0, sr1, sc1),
                target: (tr0, tc0, tr1, tc1),
            } => {
                if editable {
                    let src_h = sr1 - sr0 + 1;
                    let src_w = sc1 - sc0 + 1;
                    let mut deltas = Vec::new();
                    for r in tr0..=tr1 {
                        for c in tc0..=tc1 {
                            if (sr0..=sr1).contains(&r) && (sc0..=sc1).contains(&c) {
                                continue;
                            }
                            let src_r = sr0 + (r - tr0) % src_h;
                            let src_c = sc0 + (c - tc0) % src_w;
                            let val = tab.value(src_r, src_c).clone();
                            if let Some(delta) = tab.set_value_recorded(r, c, val) {
                                deltas.push(delta);
                            }
                        }
                    }
                    record_deltas(tab, deltas);
                }
            }
        }
    }
    if reload {
        actions.push(TableAction::Reload { tab_id: tab.id });
    }

    let near_end = tab.grid.last_visible_row + 250 >= tab.row_count();
    if near_end && !tab.exhausted && tab.loading.is_none() && tab.error.is_none() && !tab.rows.is_empty()
    {
        actions.push(TableAction::LoadMore { tab_id: tab.id });
    }
}

fn follow(tab: &TableTab, row: usize, col: usize, actions: &mut Vec<TableAction>) {
    let Some(column) = tab.columns.get(col) else {
        return;
    };
    if let Some(fk) = tab
        .table
        .foreign_keys
        .iter()
        .find(|f| f.from_column == column.name)
    {
        actions.push(TableAction::OpenTable {
            schema: fk.to_schema.clone(),
            table: fk.to_table.clone(),
            column: fk.to_column.clone(),
            value: tab.value(row, col).clone(),
        });
    }
}

/// One record at a time, fields listed vertically.
fn form(ui: &mut Ui, tab: &mut TableTab, actions: &mut Vec<TableAction>) {
    let p = Palette::of(ui);
    let count = tab.row_count();
    if count == 0 {
        ui.centered_and_justified(|ui| {
            ui.label(RichText::new("No rows").color(p.text_dim));
        });
        return;
    }
    let row = tab.grid.selected_cell().map_or(0, |c| c.0).min(count - 1);
    let mut go = None;
    Frame::new()
        .inner_margin(Margin::symmetric(12, 6))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                if widgets::icon_button(ui, Icon::ChevronLeft, "Previous record").clicked() {
                    go = Some(row.saturating_sub(1));
                }
                ui.label(
                    RichText::new(format!(
                        "Record {} of {}",
                        tab.row_label(row),
                        group(tab.total.unwrap_or(count as u64))
                    ))
                    .font(semibold(TextSize::SM)),
                );
                if widgets::icon_button(ui, Icon::ChevronRight, "Next record").clicked() {
                    go = Some((row + 1).min(count - 1));
                }
            });
        });
    if let Some(row) = go {
        tab.grid.select(row, 0);
        if row + 50 >= count && !tab.exhausted && tab.loading.is_none() {
            actions.push(TableAction::LoadMore { tab_id: tab.id });
        }
    }
    widgets::hline(ui);

    let editable = tab.read_only_reason().is_none();
    let id = egui::Id::unique(("form", tab.id));
    let mut edit = None;
    egui::ScrollArea::both()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            Frame::new()
                .inner_margin(Margin::symmetric(8, 6))
                .show(ui, |ui| form_table(ui, tab, row, id, editable, &mut edit));
        });
    if let Some((col, value)) = edit {
        if let Some(delta) = tab.set_value_recorded(row, col, value) {
            tab.record_undo(delta);
        }
    }
}

const FORM_ROW: f32 = 24.0;
const FORM_PAD: f32 = 8.0;
const FORM_KEY: f32 = 18.0;

/// One record as a dense two-column table: column name and type, then its value.
fn form_table(
    ui: &mut Ui,
    tab: &TableTab,
    row: usize,
    id: egui::Id,
    editable: bool,
    edit: &mut Option<(usize, CellValue)>,
) {
    let p = Palette::of(ui);
    let line = Stroke::new(1.0, p.border);
    let value_font = egui::FontId::proportional(TextSize::SM);
    let width_of = |text: String, font: egui::FontId| {
        ui.painter().layout_no_wrap(text, font, p.text).size().x
    };

    let labels: Vec<_> = tab
        .columns
        .iter()
        .map(|column| {
            let font = if column.nullable {
                egui::FontId::proportional(TextSize::SM)
            } else {
                semibold(TextSize::SM)
            };
            let name = ui.painter().layout_no_wrap(column.name.clone(), font, p.text);
            let data_type = ui.painter().layout_no_wrap(
                column.data_type.to_lowercase(),
                egui::FontId::proportional(TextSize::SM),
                p.text_dim,
            );
            (name, data_type)
        })
        .collect();
    let name_w = labels
        .iter()
        .map(|(n, t)| n.size().x + t.size().x)
        .fold(0.0, f32::max)
        + FORM_KEY
        + FORM_PAD * 3.0;
    let widest = (0..tab.columns.len())
        .map(|col| {
            let text: String = tab.value(row, col).as_display_string().chars().take(120).collect();
            width_of(text, value_font.clone())
        })
        .fold(0.0, f32::max);
    let value_w = (widest + FORM_PAD * 4.0)
        .min(720.0)
        .min(ui.available_width() - name_w)
        .max(320.0);

    ui.spacing_mut().item_spacing.y = 0.0;
    for (col, (column, (name, data_type))) in tab.columns.iter().zip(labels).enumerate() {
        let value = tab.value(row, col);
        let field_id = id.with((row, col));
        // While focused, the typed text lives in egui memory.
        let mut text: String = ui
            .data(|d| d.get_temp(field_id))
            .unwrap_or_else(|| match value {
                CellValue::Null => String::new(),
                other => other.as_display_string(),
            });
        let long = text.len() > 80 || text.contains('\n');
        let height = if long {
            let galley = ui.painter().layout(
                text.clone(),
                value_font.clone(),
                p.text,
                value_w - FORM_PAD * 2.0,
            );
            (galley.size().y + 8.0).clamp(FORM_ROW, 200.0)
        } else {
            FORM_ROW
        };

        let (rect, label) =
            ui.allocate_exact_size(vec2(name_w + value_w, height), egui::Sense::click());
        let split = rect.left() + name_w;
        let name_rect = egui::Rect::from_min_max(rect.min, egui::pos2(split, rect.bottom()));
        let value_rect = egui::Rect::from_min_max(egui::pos2(split, rect.top()), rect.max);
        let painter = ui.painter();
        painter.rect_filled(name_rect, 0.0, p.panel_bg);
        if col == 0 {
            painter.hline(rect.x_range(), rect.top(), line);
        }
        painter.hline(rect.x_range(), rect.bottom(), line);
        for x in [rect.left(), split, rect.right()] {
            painter.vline(x, rect.y_range(), line);
        }
        let mid = rect.top() + FORM_ROW * 0.5;
        if column.is_primary_key {
            let icon = egui::Rect::from_center_size(
                egui::pos2(rect.left() + FORM_PAD + 6.0, mid),
                vec2(14.0, 14.0),
            );
            widgets::paint_icon(painter, icon, Icon::Key, p.modified);
        }
        let x = rect.left() + FORM_PAD + FORM_KEY;
        let type_x = x + name.size().x + FORM_PAD;
        painter.galley(egui::pos2(x, mid - name.size().y * 0.5), name, p.text);
        painter.galley(
            egui::pos2(type_x, mid - data_type.size().y * 0.5),
            data_type,
            p.text_dim,
        );

        let class = column.class();
        let color = if class.is_numeric()
            || matches!(value, CellValue::Bool(_))
            || value.is_numeric()
            || column.data_type.to_lowercase().contains("date")
            || column.data_type.to_lowercase().contains("time")
        {
            p.added
        } else {
            p.text
        };
        let hint = if value.is_null() {
            RichText::new("(NULL)").italics().color(p.text_dim)
        } else {
            RichText::new("")
        };
        let inner = value_rect.shrink2(vec2(FORM_PAD, 1.0));
        let field = if long {
            egui::TextEdit::multiline(&mut text).desired_rows(1)
        } else {
            egui::TextEdit::singleline(&mut text).align(egui::Align2::LEFT_CENTER)
        }
        .id(field_id)
        .font(value_font.clone())
        .text_color(color)
        .hint_text(hint)
        .interactive(editable)
        .frame(egui::Frame::NONE)
        .margin(Margin::ZERO)
        .desired_width(inner.width());
        let response = ui
            .new_child(egui::UiBuilder::new().max_rect(inner))
            .add_sized(inner.size(), field);
        if response.has_focus() {
            ui.painter().rect_stroke(
                value_rect,
                0.0,
                Stroke::new(1.5, p.accent),
                egui::StrokeKind::Inside,
            );
        }
        if response.has_focus() || response.changed() {
            ui.data_mut(|d| d.insert_temp(field_id, text.clone()));
        }
        if response.lost_focus() {
            ui.data_mut(|d| d.remove::<String>(field_id));
            let unchanged = match value {
                CellValue::Null => text.is_empty(),
                other => other.as_display_string() == text,
            };
            if !unchanged {
                *edit = Some((col, parse_input(&text, column.class())));
            }
        }
        let menu = |ui: &mut Ui| {
            if ui.button("Copy value").clicked() {
                ui.ctx().copy_text(value.as_display_string());
                ui.close();
            }
            if ui.button("Copy name").clicked() {
                ui.ctx().copy_text(column.name.clone());
                ui.close();
            }
            if editable && column.nullable && ui.button("Set NULL").clicked() {
                ui.data_mut(|d| d.remove::<String>(field_id));
                *edit = Some((col, CellValue::Null));
                ui.close();
            }
        };
        label.context_menu(menu);
    }
}

fn json_view(ui: &mut Ui, tab: &mut TableTab) {
    let p = Palette::of(ui);
    let row_count = tab.row_count();
    if row_count == 0 {
        ui.centered_and_justified(|ui| {
            ui.label(RichText::new("No rows").color(p.text_dim));
        });
        return;
    }
    let cols: Vec<usize> = (0..tab.columns.len()).collect();
    let materialized: Vec<Vec<CellValue>> = (0..row_count)
        .map(|r| cols.iter().map(|&c| tab.value(r, c).clone()).collect())
        .collect();
    let json = export(
        ExportFormat::Json,
        tab.target.kind,
        &tab.table.name,
        &tab.columns,
        &cols,
        materialized.iter().map(Vec::as_slice),
    );
    Frame::new()
        .inner_margin(Margin::symmetric(12, 6))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                if widgets::icon_text_button(ui, Icon::Copy, "Copy JSON", false, None).clicked() {
                    ui.ctx().copy_text(json.clone());
                }
                ui.label(
                    RichText::new(format!(
                        "{} row{}",
                        group(row_count as u64),
                        if row_count == 1 { "" } else { "s" }
                    ))
                    .size(TextSize::SM)
                    .color(p.text_dim),
                );
            });
        });
    widgets::hline(ui);
    Frame::new()
        .inner_margin(Margin::symmetric(16, 8))
        .show(ui, |ui| {
            egui::ScrollArea::both()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(&json)
                                .font(egui::FontId::monospace(TextSize::SM))
                                .color(p.text),
                        )
                        .selectable(true),
                    );
                });
        });
}

/// In-memory table shown with the same grid as data.
struct Sheet {
    columns: Vec<ColumnInfo>,
    rows: Vec<Vec<CellValue>>,
}

impl GridModel for Sheet {
    fn columns(&self) -> &[ColumnInfo] {
        &self.columns
    }

    fn row_count(&self) -> usize {
        self.rows.len()
    }

    fn cell(&self, row: usize, col: usize) -> &CellValue {
        &self.rows[row][col]
    }
}

fn sheet(columns: &[&str], rows: Vec<Vec<String>>) -> Sheet {
    Sheet {
        columns: columns
            .iter()
            .map(|c| ColumnInfo::named(*c, ""))
            .collect(),
        rows: rows
            .into_iter()
            .map(|r| r.into_iter().map(CellValue::Text).collect())
            .collect(),
    }
}

fn structure(ui: &mut Ui, tab: &mut TableTab, actions: &mut Vec<TableAction>) {
    let p = Palette::of(ui);
    if !tab.target.read_only && tab.target.kind != DbKind::Mongo && !tab.table.is_view {
        let sel_col = tab
            .structure_grids[0]
            .cursor_row()
            .and_then(|r| tab.table.columns.get(r))
            .map(|c| c.name.clone());
        let sel_idx = tab
            .structure_grids[1]
            .cursor_row()
            .and_then(|r| tab.table.indexes.get(r))
            .filter(|i| !i.primary)
            .map(|i| i.name.clone());
        Frame::new()
            .fill(p.panel_bg)
            .inner_margin(Margin::symmetric(12, 6))
            .stroke(Stroke::new(1.0, p.border))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if widgets::icon_text_button(ui, Icon::Plus, "Add Column", false, None).clicked() {
                        actions.push(TableAction::AddColumn);
                    }
                    if widgets::icon_text_button(ui, Icon::Plus, "Create Index", false, None).clicked() {
                        actions.push(TableAction::CreateIndex);
                    }
                    if let Some(col_name) = sel_col {
                        ui.separator();
                        if ui.button(format!("Rename `{col_name}`…")).clicked() {
                            actions.push(TableAction::RenameColumn(col_name.clone()));
                        }
                        if ui.button(format!("Drop `{col_name}`")).clicked() {
                            actions.push(TableAction::DropColumn(col_name));
                        }
                    }
                    if let Some(idx_name) = sel_idx {
                        ui.separator();
                        if ui.button(format!("Drop Index `{idx_name}`")).clicked() {
                            actions.push(TableAction::DropIndex(idx_name));
                        }
                    }
                });
            });
    }
    let table = &tab.table;
    let yes = |b: bool| if b { "yes" } else { "" }.to_string();
    let columns = sheet(
        &["Column", "Type", "Nullable", "Primary key", "Default"],
        table
            .columns
            .iter()
            .map(|c| {
                vec![
                    c.name.clone(),
                    c.data_type.clone(),
                    yes(c.nullable),
                    yes(c.is_primary_key),
                    c.default_value.clone().unwrap_or_default(),
                ]
            })
            .collect(),
    );
    let indexes = sheet(
        &["Index", "Columns", "Unique", "Primary"],
        table
            .indexes
            .iter()
            .map(|i| {
                vec![
                    i.name.clone(),
                    i.columns.join(", "),
                    yes(i.unique),
                    yes(i.primary),
                ]
            })
            .collect(),
    );
    let keys = sheet(
        &["Column", "References table", "References column"],
        table
            .foreign_keys
            .iter()
            .map(|f| {
                vec![
                    f.from_column.clone(),
                    f.to_table.clone(),
                    f.to_column.clone(),
                ]
            })
            .collect(),
    );
    let sections: [(&str, &Sheet); 3] = [
        ("Columns", &columns),
        ("Indexes", &indexes),
        ("Foreign keys", &keys),
    ];
    let total = ui.available_height();
    // Small sections take what they need, the column list gets the rest.
    let need = |s: &Sheet| (s.rows.len() as f32 + 1.0) * crate::fonts::row_height() + 24.0;
    let lower = need(&indexes).min(total * 0.25) + need(&keys).min(total * 0.25);
    let heights = [
        (total - lower - 90.0).max(120.0),
        need(&indexes).min(total * 0.25),
        need(&keys).min(total * 0.25),
    ];
    let tab_id = tab.id;
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (i, (title, data)) in sections.into_iter().enumerate() {
                Frame::new()
                    .inner_margin(Margin::symmetric(12, 6))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(format!("{title} ({})", data.rows.len()))
                                .font(semibold(TextSize::SM))
                                .color(p.text),
                        );
                    });
                if data.rows.is_empty() {
                    continue;
                }
                let state: &mut GridState = &mut tab.structure_grids[i];
                ui.allocate_ui(vec2(ui.available_width(), heights[i]), |ui| {
                    ui.set_min_size(vec2(ui.available_width(), heights[i]));
                    Grid {
                        id: egui::Id::unique(("structure", tab_id, i)),
                        model: data,
                        state,
                        filters: None,
                        options: GridOptions::default(),
                    }
                    .show(ui);
                });
            }
        });
}

fn ddl(ui: &mut Ui, tab: &mut TableTab, actions: &mut Vec<TableAction>) {
    let p = Palette::of(ui);
    match &tab.ddl {
        None => {
            actions.push(TableAction::FetchDdl);
            ui.centered_and_justified(|ui| {
                ui.add(egui::Spinner::new());
            });
        }
        Some(Err(error)) => {
            ui.label(RichText::new(error).color(p.deleted));
        }
        Some(Ok(sql)) => {
            Frame::new()
                .inner_margin(Margin::symmetric(12, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if widgets::icon_text_button(ui, Icon::Copy, "Copy", false, None).clicked() {
                            ui.ctx().copy_text(sql.clone());
                        }
                        if widgets::icon_text_button(ui, Icon::Sql, "Open in editor", false, None)
                            .clicked()
                        {
                            actions.push(TableAction::OpenQuery { sql: sql.clone() });
                        }
                    });
                });
            Frame::new()
                .stroke(Stroke::new(0.0, p.border))
                .corner_radius(Radius::MD)
                .inner_margin(Margin::symmetric(16, 4))
                .show(ui, |ui| {
                    egui::ScrollArea::both()
                        .auto_shrink([false, false])
                        .show(ui, |ui| code_view(ui, sql, tab.target.kind));
                });
        }
    }
}
