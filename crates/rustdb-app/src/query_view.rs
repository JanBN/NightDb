//! SQL editor tab: editor on top, result grids and messages below.
use egui::{Frame, Margin, RichText, Stroke, Ui};
use rustdb_core::export::{ExportFormat, export};
use rustdb_core::filter::{eval_cell, parse_filter};
use rustdb_core::model::{CellValue, DatabaseSchema, SortDir, SortSpec};
use rustdb_core::sql::statement_at;

use crate::config::History;
use crate::editor::sql_editor;
use crate::grid::{Grid, GridEvent, GridModel, GridOptions, group};
use crate::state::{QueryTab, ResultSet};
use crate::theme::{Palette, Space, TextSize};
use crate::widgets::{self, Icon};

pub enum QueryAction {
    Run(String),
    Cancel,
    Open,
    Save { save_as: bool },
    ShowInspector,
}

/// The statement under the cursor, the selection, or the whole script.
pub fn sql_to_run(tab: &QueryTab, at_cursor: bool) -> String {
    let byte = |chars: usize| {
        tab.sql
            .char_indices()
            .nth(chars)
            .map_or(tab.sql.len(), |(i, _)| i)
    };
    match tab.selection {
        Some((a, b)) if a != b => tab.sql[byte(a)..byte(b)].to_string(),
        Some((a, _)) if at_cursor => statement_at(&tab.sql, tab.target.kind, byte(a))
            .map_or_else(String::new, |r| tab.sql[r].to_string()),
        _ => tab.sql.clone(),
    }
}

pub fn show(
    ui: &mut Ui,
    tab: &mut QueryTab,
    schema: &DatabaseSchema,
    history: &mut History,
    connection: &str,
    actions: &mut Vec<QueryAction>,
) {
    let p = Palette::of(ui);
    // Claimed before the editor sees the keys, so Enter does not insert a newline.
    let run_at_cursor = ui.input_mut(|i| {
        i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::Enter)
    });
    let run_all = ui.input_mut(|i| {
        i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter)
            || i.consume_key(egui::Modifiers::NONE, egui::Key::F5)
    });
    let save = ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S));
    if save {
        actions.push(QueryAction::Save { save_as: false });
    }
    if (run_all || run_at_cursor) && tab.running.is_none() {
        actions.push(QueryAction::Run(sql_to_run(tab, run_at_cursor)));
    }

    Frame::new()
        .fill(p.panel_bg)
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            toolbar(ui, tab, history, connection, actions);
        });
    widgets::hline(ui);

    let max = (ui.available_height() - 120.0).max(90.0);
    let editor = egui::Panel::top(egui::Id::unique(("editor", tab.id)))
        .resizable(true)
        .default_size(tab.editor_height.min(max))
        .size_range(80.0..=max)
        .frame(Frame::new().fill(p.bg).stroke(Stroke::new(1.0, p.border)))
        .show(ui, |ui| {
            let id = egui::Id::unique(("sql", tab.id));
            let out = sql_editor(
                ui,
                id,
                &mut tab.sql,
                &mut tab.completion,
                schema,
                tab.target.kind,
            );
            if out.selection.is_some() {
                tab.selection = out.selection;
            }
        });
    tab.editor_height = editor.response.rect.height();

    egui::CentralPanel::default()
        .frame(Frame::new().fill(p.bg))
        .show(ui, |ui| results(ui, tab, actions));
}

fn toolbar(
    ui: &mut Ui,
    tab: &mut QueryTab,
    history: &mut History,
    connection: &str,
    actions: &mut Vec<QueryAction>,
) {
    let p = Palette::of(ui);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = Space::XS;
        if tab.running.is_some() {
            if widgets::filled_button(ui, Some(Icon::Stop), "Stop", p.danger_fill).clicked() {
                actions.push(QueryAction::Cancel);
            }
        } else if widgets::primary_button(ui, Some(Icon::Play), "Run")
            .on_hover_text("Ctrl+Enter runs the selection or everything\nCtrl+Shift+Enter runs the statement at the cursor")
            .clicked()
        {
            actions.push(QueryAction::Run(sql_to_run(tab, false)));
        }
        if widgets::icon_text_button(ui, Icon::Play, "Current statement", false, None)
            .on_hover_text("Ctrl+Shift+Enter")
            .clicked()
            && tab.running.is_none()
        {
            actions.push(QueryAction::Run(sql_to_run(tab, true)));
        }
        ui.add_space(Space::SM);
        if widgets::icon_text_button(ui, Icon::Folder, "Open", false, None).clicked() {
            actions.push(QueryAction::Open);
        }
        if widgets::icon_text_button(ui, Icon::Save, "Save", false, None)
            .on_hover_text("Ctrl+S")
            .clicked()
        {
            actions.push(QueryAction::Save { save_as: false });
        }
        history_menu(ui, tab, history);
        ui.add_space(Space::SM);
        if let Some(started) = tab.running {
            ui.add(egui::Spinner::new().size(14.0));
            ui.label(
                RichText::new(format!("{:.1} s", started.elapsed().as_secs_f32()))
                    .size(TextSize::SM)
                    .color(p.text_dim),
            );
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(100));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                RichText::new(connection)
                    .size(TextSize::XS)
                    .color(p.text_dim),
            );
        });
    });
}

fn history_menu(ui: &mut Ui, tab: &mut QueryTab, history: &mut History) {
    let button = widgets::icon_text_button(ui, Icon::History, "History", false, None);
    egui::Popup::menu(&button)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            let p = Palette::of(ui);
            ui.set_width(520.0);
            let id = egui::Id::unique(("history-search", tab.id));
            let mut search: String = ui.data(|d| d.get_temp(id)).unwrap_or_default();
            ui.add(
                egui::TextEdit::singleline(&mut search)
                    .hint_text("Search history…")
                    .desired_width(f32::INFINITY),
            );
            ui.data_mut(|d| d.insert_temp(id, search.clone()));
            let low = search.to_lowercase();
            egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                let mut any = false;
                for entry in history
                    .entries
                    .iter()
                    .rev()
                    .filter(|e| e.sql.to_lowercase().contains(&low))
                    .take(100)
                {
                    any = true;
                    let first: String = entry
                        .sql
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .chars()
                        .take(90)
                        .collect();
                    ui.label(
                        RichText::new(format!("{} · {}", entry.time, entry.connection))
                            .size(TextSize::XS)
                            .color(p.text_dim),
                    );
                    let item = egui::Button::new(RichText::new(first).monospace())
                        .frame_when_inactive(false);
                    if ui.add(item).on_hover_text(&entry.sql).clicked() {
                        if !tab.sql.trim().is_empty() {
                            tab.sql.push_str("\n\n");
                        }
                        tab.sql.push_str(&entry.sql);
                        ui.close();
                    }
                }
                if !any {
                    ui.label(RichText::new("Nothing here yet").color(p.text_dim));
                }
            });
            ui.separator();
            if ui.button("Clear history").clicked() {
                history.clear();
                ui.close();
            }
        });
}

/// Recompute which rows of a result are shown, and in what order.
fn apply_view(set: &mut ResultSet) {
    let filters: Vec<_> = set
        .filters
        .iter()
        .filter_map(|(name, text)| {
            let col = set.result.columns.iter().position(|c| &c.name == name)?;
            Some((col, parse_filter(text).ok()?))
        })
        .collect();
    let rows = &set.result.rows;
    let mut view: Vec<usize> = (0..rows.len())
        .filter(|&r| {
            filters
                .iter()
                .all(|(c, f)| rows[r].get(*c).is_some_and(|v| eval_cell(f, v)))
        })
        .collect();
    let sorts: Vec<(usize, SortDir)> = set
        .sorts
        .iter()
        .filter_map(|s| {
            Some((
                set.result.columns.iter().position(|c| c.name == s.column)?,
                s.dir,
            ))
        })
        .collect();
    if !sorts.is_empty() {
        view.sort_by(|&a, &b| {
            sorts
                .iter()
                .map(|&(c, dir)| {
                    let order = compare(&rows[a][c], &rows[b][c]);
                    if dir == SortDir::Desc {
                        order.reverse()
                    } else {
                        order
                    }
                })
                .find(|o| o.is_ne())
                .unwrap_or(std::cmp::Ordering::Equal)
        });
    }
    set.view = view;
}

/// NULL first, then numbers, then text ignoring case.
fn compare(a: &CellValue, b: &CellValue) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (a.is_null(), b.is_null()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        _ => match (a.as_f64(), b.as_f64()) {
            (Some(x), Some(y)) => x.total_cmp(&y),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            _ => {
                let lower = |v: &CellValue| v.as_display_string().to_lowercase();
                lower(a).cmp(&lower(b))
            }
        },
    }
}

fn set_sort(set: &mut ResultSet, column: String, dir: Option<SortDir>, additive: bool) {
    if !additive {
        set.sorts.retain(|s| s.column == column);
    }
    match (set.sorts.iter().position(|s| s.column == column), dir) {
        (Some(i), Some(dir)) => set.sorts[i].dir = dir,
        (Some(i), None) => {
            set.sorts.remove(i);
        }
        (None, Some(dir)) => set.sorts.push(SortSpec { column, dir }),
        (None, None) => {}
    }
}

fn results(ui: &mut Ui, tab: &mut QueryTab, actions: &mut Vec<QueryAction>) {
    let p = Palette::of(ui);
    if tab.results.is_empty() && tab.messages.is_empty() {
        ui.centered_and_justified(|ui| {
            ui.label(
                RichText::new(if tab.running.is_some() {
                    "Running…"
                } else {
                    "Press Ctrl+Enter to run the query"
                })
                .color(p.text_dim),
            );
        });
        return;
    }
    let mut labels: Vec<(usize, String)> = tab
        .results
        .iter()
        .enumerate()
        .map(|(i, r)| {
            (
                i,
                format!("Result {} · {}", i + 1, group(r.result.rows.len() as u64)),
            )
        })
        .collect();
    labels.push((tab.results.len(), "Messages".to_string()));
    tab.active_result = tab.active_result.min(tab.results.len());
    Frame::new()
        .fill(p.panel_bg)
        .inner_margin(Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let items: Vec<(usize, &str)> =
                    labels.iter().map(|(i, s)| (*i, s.as_str())).collect();
                egui::ScrollArea::horizontal()
                    .id_salt("result-tabs")
                    .max_width((ui.available_width() - 110.0).max(60.0))
                    .show(ui, |ui| {
                        if let Some(i) = widgets::segmented(ui, tab.active_result, &items) {
                            tab.active_result = i;
                        }
                    });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(set) = tab.results.get(tab.active_result) {
                        export_menu(ui, tab.target.kind, set);
                    }
                });
            });
        });
    widgets::hline(ui);

    let kind = tab.target.kind;
    let tab_id = tab.id;
    let index = tab.active_result;
    if index >= tab.results.len() {
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                Frame::new()
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        for (error, text) in &tab.messages {
                            let color = if *error { p.deleted } else { p.text };
                            ui.add(
                                egui::Label::new(RichText::new(text).monospace().color(color))
                                    .selectable(true)
                                    .wrap(),
                            );
                        }
                    });
            });
        return;
    }
    let set = &mut tab.results[index];

    let footer_text = {
        let shown = set.view.len();
        let all = set.result.rows.len();
        let mut text = if shown == all {
            format!("{} rows", group(all as u64))
        } else {
            format!("{} of {} rows", group(shown as u64), group(all as u64))
        };
        text.push_str(&format!(" · {} ms", set.result.elapsed_ms));
        if set.result.truncated {
            text.push_str(" · result truncated");
        }
        text
    };
    let stats = set.grid.selection_stats(set);
    egui::Panel::bottom(egui::Id::unique(("query-footer", tab_id)))
        .exact_size(24.0)
        .frame(
            Frame::new()
                .fill(p.panel_bg)
                .inner_margin(Margin::symmetric(10, 3)),
        )
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(footer_text)
                        .size(TextSize::XS)
                        .color(p.text_dim),
                );
                if let Some(stats) = stats {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(stats).size(TextSize::XS));
                    });
                }
            });
        });
    egui::CentralPanel::default()
        .frame(Frame::new().fill(p.bg))
        .show(ui, |ui| {
            let mut grid = std::mem::take(&mut set.grid);
            let mut filters = std::mem::take(&mut set.filters);
            let sorts = set.sorts.clone();
            let events = Grid {
                id: egui::Id::unique(("result-grid", tab_id, index)),
                model: &*set,
                state: &mut grid,
                filters: Some(&mut filters),
                options: GridOptions {
                    sorts: &sorts,
                    kind: Some(kind),
                    table_name: "result",
                    ..Default::default()
                },
            }
            .show(ui);
            set.grid = grid;
            set.filters = filters;
            let mut changed = false;
            for event in events {
                let name = |set: &ResultSet, col: usize| {
                    set.columns().get(col).map(|c| c.name.clone())
                };
                match event {
                    GridEvent::Sort { col, additive } => {
                        if let Some(column) = name(set, col) {
                            let next = match set.sorts.iter().find(|s| s.column == column) {
                                None => Some(SortDir::Asc),
                                Some(s) if s.dir == SortDir::Asc => Some(SortDir::Desc),
                                Some(_) => None,
                            };
                            set_sort(set, column, next, additive);
                            changed = true;
                        }
                    }
                    GridEvent::SortSet { col, dir } => {
                        if let Some(column) = name(set, col) {
                            set_sort(set, column, dir, false);
                            changed = true;
                        }
                    }
                    GridEvent::FilterSubmit => changed = true,
                    GridEvent::OpenInspector => actions.push(QueryAction::ShowInspector),
                    _ => {}
                }
            }
            if changed {
                apply_view(set);
                set.grid.reset_view();
            }
        });
}

fn export_menu(ui: &mut Ui, kind: rustdb_core::model::DbKind, set: &ResultSet) {
    let button = widgets::icon_text_button(ui, Icon::Download, "Export", false, None);
    egui::Popup::menu(&button).show(|ui| {
        ui.set_min_width(200.0);
        let render = |format| {
            export(
                format,
                kind,
                "result",
                &set.result.columns,
                &set.grid.visible(),
                set.view.iter().map(|&r| set.result.rows[r].as_slice()),
            )
        };
        widgets::section_label(ui, "COPY");
        for format in ExportFormat::ALL {
            if ui.button(format.label()).clicked() {
                ui.ctx().copy_text(render(format));
                ui.close();
            }
        }
        ui.separator();
        widgets::section_label(ui, "SAVE");
        for format in ExportFormat::ALL {
            if ui.button(format!("{} file…", format.label())).clicked() {
                if let Some(path) = rfd::FileDialog::new()
                    .set_file_name(format!("result.{}", format.extension()))
                    .save_file()
                {
                    let _ = std::fs::write(path, render(format));
                }
                ui.close();
            }
        }
    });
}
