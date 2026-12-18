//! SQL editor tab: editor on top, result grids and messages below.
use std::hash::{Hash, Hasher};

use egui::{Frame, Margin, RichText, Stroke, Ui};
use nightdb_core::export::{ExportFormat, export, export_mongo};
use nightdb_core::filter::{eval_cell, parse_filter, typed};
use nightdb_core::model::{CellValue, DatabaseSchema, DbKind, IndexInfo, SortDir, SortSpec};
use nightdb_core::mongo::{MongoValue, parse_mongo_value_literal};
use nightdb_core::sql::statement_at;
use rust_i18n::t;

use crate::code_format::{self, ContentKind};
use crate::config::History;
use crate::editor::{EditorDebugInfo, sql_editor, sql_editor_with_debug};
use crate::grid::{Grid, GridEvent, GridModel, GridOptions, group};
use crate::mongo_doc_dialog::{self, MongoDocViewMode};
use crate::mongo_view::{
    MongoViewAction, MongoViewState, collect_table_columns, doc_matches_search, show_mongo_results,
};
use crate::state::{QueryTab, ResultSet};
use crate::theme::{Palette, Space, TextSize};
use crate::widgets::{self, Icon, Pointer as _};

pub enum QueryAction {
    Run(String),
    Cancel,
    CommitTx,
    RollbackTx,
    Open,
    Save { save_as: bool },
    ShowInspector,
    OpenMongoQueryBuilder,
    RunMongoExplain(String),
    CountMongoAll {
        result_index: usize,
        collection: String,
    },
    CopyText(String),
    EditMongoDoc {
        collection: String,
        read_only: bool,
        doc: nightdb_core::mongo::MongoValue,
        mode: crate::mongo_doc_dialog::MongoDocViewMode,
    },
    MongoViewPrefsChanged(crate::mongo_view::MongoViewMode, usize),
    Debug(String),
    DebugContinue,
    DebugStepOver,
    DebugStepInto,
    DebugStepOut,
    DebugPause,
    DebugStop,
    DebugToggleBreakpoint(u32),
    DebugSelectFrame(usize),
    DebugEval(String),
    DebugAddWatch(String),
    DebugRemoveWatch(usize),
    DebugExpandObject(String),
    DebugCopyAsJson(nightdb_core::mongo_debug::DebugVar),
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
    let is_debugging = tab.mongo_debug.session.is_some();
    let is_paused = tab.mongo_debug.paused.is_some();
    if is_debugging {
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::F5)) {
            actions.push(QueryAction::DebugStop);
        } else if is_paused && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F5)) {
            actions.push(QueryAction::DebugContinue);
        } else if is_paused && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F10)) {
            actions.push(QueryAction::DebugStepOver);
        } else if is_paused && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::F11)) {
            actions.push(QueryAction::DebugStepOut);
        } else if is_paused && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F11)) {
            actions.push(QueryAction::DebugStepInto);
        }
    }

    // Claimed before the editor sees the keys, so Enter does not insert a newline.
    let run_at_cursor = ui.input_mut(|i| {
        i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::Enter)
    });
    let run_all = ui.input_mut(|i| {
        i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter)
            || (!is_debugging && i.consume_key(egui::Modifiers::NONE, egui::Key::F5))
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

    if tab.target.kind == DbKind::Mongo && tab.mongo_debug.show_panel {
        egui::Panel::right(egui::Id::unique(("mongo_dbg_panel_v2", tab.id)))
            .resizable(true)
            .default_size(300.0)
            .size_range(240.0..=460.0)
            .frame(
                Frame::new()
                    .fill(p.panel_bg)
                    .stroke(Stroke::new(1.0, p.border))
                    .inner_margin(Margin::same(10)),
            )
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width());
                ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                crate::mongo_debug_panel::show(ui, &mut tab.mongo_debug, tab.id, actions);
            });
    }

    let max = (ui.available_height() - 120.0).max(90.0);
    let editor = egui::Panel::top(egui::Id::unique(("editor", tab.id)))
        .resizable(true)
        .default_size(tab.editor_height.min(max))
        .size_range(80.0..=max)
        .frame(Frame::new().fill(p.bg).stroke(Stroke::new(1.0, p.border)))
        .show(ui, |ui| {
            let id = egui::Id::unique(("sql", tab.id));
            let out = if tab.target.kind == DbKind::Mongo {
                let paused_line = tab
                    .mongo_debug
                    .paused
                    .as_ref()
                    .and_then(|st| st.frames.get(st.selected_frame).map(|f| f.line).or(Some(st.line)));
                let mut inline_vars: Vec<(String, String, String)> = Vec::new();
                let mut hover_vars: Vec<nightdb_core::mongo_debug::DebugVar> = Vec::new();
                if let Some(ref st) = tab.mongo_debug.paused {
                    if let Some(frame) = st.frames.get(st.selected_frame) {
                        for scope in &frame.scopes {
                            for v in &scope.vars {
                                if !inline_vars.iter().any(|(n, _, _)| n == &v.name) {
                                    inline_vars.push((
                                        v.name.clone(),
                                        v.value.clone(),
                                        v.type_name.clone(),
                                    ));
                                    hover_vars.push(v.clone());
                                }
                            }
                        }
                    }
                    for w in &st.watches {
                        if let Ok(ref v) = w.value
                            && !inline_vars.iter().any(|(n, _, _)| n == &w.expression)
                        {
                            inline_vars.push((
                                w.expression.clone(),
                                v.value.clone(),
                                v.type_name.clone(),
                            ));
                            let mut hv = v.clone();
                            hv.name = w.expression.clone();
                            hover_vars.push(hv);
                        }
                    }
                }
                sql_editor_with_debug(
                    ui,
                    id,
                    &mut tab.sql,
                    &mut tab.completion,
                    schema,
                    tab.target.kind,
                    Some(EditorDebugInfo {
                        tab_id: tab.id,
                        breakpoints: &tab.mongo_debug.breakpoints,
                        paused_line,
                        inline_vars: &inline_vars,
                        hover_vars: &hover_vars,
                        expanded_objects: &tab.mongo_debug.expanded_objects,
                    }),
                )
            } else {
                sql_editor(
                    ui,
                    id,
                    &mut tab.sql,
                    &mut tab.completion,
                    schema,
                    tab.target.kind,
                )
            };
            if out.selection.is_some() {
                tab.selection = out.selection;
            }
            if let Some(bp_line) = out.toggled_breakpoint {
                actions.push(QueryAction::DebugToggleBreakpoint(bp_line));
            }
            if let Some(oid) = out.debug_expand_object {
                actions.push(QueryAction::DebugExpandObject(oid));
            }
            if let Some(var) = out.debug_copy_json {
                actions.push(QueryAction::DebugCopyAsJson(var));
            }
        });
    tab.editor_height = editor.response.rect.height();

    egui::CentralPanel::default()
        .frame(Frame::new().fill(p.bg))
        .show(ui, |ui| results(ui, tab, schema, actions));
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
            if tab.mongo_debug.session.is_none()
                && widgets::filled_button(ui, Some(Icon::Stop), "Stop", p.danger_fill).clicked()
            {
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
        if tab.target.kind.is_sql() {
            ui.add_space(Space::XS);
            let can_toggle = tab.tx_session.is_none() && tab.running.is_none() && !tab.tx_busy;
            ui.add_enabled(
                can_toggle,
                egui::Checkbox::new(&mut tab.use_transaction, "Use transaction"),
            )
            .on_hover_text(
                "Keep queries in an open transaction until you click Commit or Rollback.\nLeave unchecked for DDL like DROP DATABASE, CREATE DATABASE, or VACUUM.",
            );
            if tab.use_transaction {
                let has_tx = tab.tx_session.is_some();
                let can_finish = has_tx && tab.running.is_none() && !tab.tx_busy;
                if ui
                    .add_enabled_ui(can_finish, |ui| {
                        widgets::filled_button(ui, Some(Icon::Check), "Commit", p.success_fill)
                    })
                    .inner
                    .on_hover_text("Commit the active transaction")
                    .clicked()
                {
                    actions.push(QueryAction::CommitTx);
                }
                if ui
                    .add_enabled_ui(can_finish, |ui| {
                        widgets::filled_button(ui, Some(Icon::Close), "Rollback", p.danger_fill)
                    })
                    .inner
                    .on_hover_text("Rollback (revert) the active transaction")
                    .clicked()
                {
                    actions.push(QueryAction::RollbackTx);
                }
            }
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
        if tab.target.kind == DbKind::Mongo {
            ui.separator();
            if tab.mongo_debug.session.is_none() {
                if ui
                    .add_enabled_ui(tab.running.is_none(), |ui| {
                        widgets::icon_text_button(ui, Icon::Play, "Debug", false, None)
                    })
                    .inner
                    .on_hover_text("Debug MongoDB JS in V8 Inspector (F9 toggles breakpoint)")
                    .clicked()
                {
                    actions.push(QueryAction::Debug(sql_to_run(tab, false)));
                }
            } else {
                let is_paused = tab.mongo_debug.paused.is_some();
                if ui
                    .add_enabled_ui(is_paused, |ui| {
                        widgets::icon_text_button(ui, Icon::Play, "Continue", false, None)
                    })
                    .inner
                    .on_hover_text("Continue execution (F5)")
                    .clicked()
                {
                    actions.push(QueryAction::DebugContinue);
                }
                if ui
                    .add_enabled_ui(is_paused, |ui| {
                        widgets::icon_text_button(ui, Icon::ArrowDown, "Step Over", false, None)
                    })
                    .inner
                    .on_hover_text("Step Over (F10)")
                    .clicked()
                {
                    actions.push(QueryAction::DebugStepOver);
                }
                if ui
                    .add_enabled_ui(is_paused, |ui| {
                        widgets::icon_text_button(ui, Icon::ChevronRight, "Step Into", false, None)
                    })
                    .inner
                    .on_hover_text("Step Into (F11)")
                    .clicked()
                {
                    actions.push(QueryAction::DebugStepInto);
                }
                if ui
                    .add_enabled_ui(is_paused, |ui| {
                        widgets::icon_text_button(ui, Icon::ArrowUp, "Step Out", false, None)
                    })
                    .inner
                    .on_hover_text("Step Out (Shift+F11)")
                    .clicked()
                {
                    actions.push(QueryAction::DebugStepOut);
                }
                if !is_paused
                    && widgets::icon_text_button(ui, Icon::Minus, "Pause", false, None)
                        .on_hover_text("Pause execution")
                        .clicked()
                {
                    actions.push(QueryAction::DebugPause);
                }
                if widgets::filled_button(ui, Some(Icon::Stop), "Stop", p.danger_fill)
                    .on_hover_text("Stop Debugging (Shift+F5)")
                    .clicked()
                {
                    actions.push(QueryAction::DebugStop);
                }
            }
            if widgets::icon_text_button(
                ui,
                Icon::Terminal,
                "Debugger",
                tab.mongo_debug.show_panel,
                None,
            )
            .on_hover_text("Toggle JS Debugger panel (Watch, Variables, Call Stack, Console)")
            .clicked()
            {
                tab.mongo_debug.show_panel = !tab.mongo_debug.show_panel;
            }
            ui.separator();
            if widgets::icon_text_button(ui, Icon::Filter, "Query", false, None)
                .on_hover_text("Open MongoDB Visual Query Builder")
                .clicked()
            {
                actions.push(QueryAction::OpenMongoQueryBuilder);
            }
            if widgets::icon_text_button(ui, Icon::Info, "Explain", false, None)
                .on_hover_text("Run explain() on the current MongoDB query")
                .clicked()
                && tab.running.is_none()
            {
                actions.push(QueryAction::RunMongoExplain(sql_to_run(tab, false)));
            }
        }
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
        if ui.available_width() >= 48.0 {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(connection)
                            .size(TextSize::XS)
                            .color(p.text_dim),
                    )
                    .truncate(),
                )
                .on_hover_text(connection);
            });
        }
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
            widgets::clearable_text_edit(ui, &mut search, Some(f32::INFINITY), |te| {
                te.hint_text("Search history…")
            });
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
            let class = set.result.columns[col].class();
            Some((col, typed(parse_filter(text).ok()?, class)))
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

fn results(
    ui: &mut Ui,
    tab: &mut QueryTab,
    schema: &DatabaseSchema,
    actions: &mut Vec<QueryAction>,
) {
    let p = Palette::of(ui);
    if tab.results.is_empty() && tab.messages.is_empty() && tab.console_logs.is_empty() {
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
    let split_console = tab.target.kind == DbKind::Mongo;
    let console_tabs = if tab.console_logs.is_empty() {
        0
    } else if split_console {
        tab.console_logs.len()
    } else {
        1
    };
    let console_start = tab.results.len();
    let messages_idx = console_start + console_tabs;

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
    if console_tabs > 0 {
        if split_console {
            let total = tab.console_logs.len();
            for i in 0..total {
                let label = if total == 1 {
                    "Console".to_string()
                } else {
                    format!("Console {}", i + 1)
                };
                labels.push((console_start + i, label));
            }
        } else {
            labels.push((console_start, format!("Console · {}", tab.console_logs.len())));
        }
    }
    labels.push((messages_idx, "Messages".to_string()));
    tab.active_result = tab.active_result.min(messages_idx);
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
                        export_menu(ui, tab.target.kind, set, &tab.mongo_view);
                    }
                });
            });
        });
    widgets::hline(ui);

    let kind = tab.target.kind;
    let tab_id = tab.id;
    let index = tab.active_result;
    if index >= console_start && index < messages_idx {
        let entry_idx = split_console.then_some(index - console_start);
        show_console_pane(ui, tab, entry_idx, actions);
        return;
    }
    if index >= messages_idx {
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
        text.push_str(&format!(
            " · {} ms",
            group(u64::try_from(set.result.elapsed_ms).unwrap_or(u64::MAX))
        ));
        if set.result.truncated {
            text.push_str(" · result truncated");
        }
        text
    };
    let stats = set.grid.selection_stats(set);
    egui::Panel::bottom(egui::Id::unique(("query-footer", tab_id)))
        .exact_size(32.0)
        .frame(
            Frame::new()
                .fill(p.panel_bg)
                .inner_margin(Margin::symmetric(12, 6)),
        )
        .show(ui, |ui| {
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.label(
                    RichText::new(footer_text)
                        .size(TextSize::SM)
                        .color(p.text_dim),
                );
                if let Some(stats) = stats {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add(
                            egui::Label::new(RichText::new(stats).size(TextSize::SM).color(p.text))
                                .truncate(),
                        );
                    });
                }
            });
        });
    egui::CentralPanel::default()
        .frame(Frame::new().fill(p.bg))
        .show(ui, |ui| {
            if tab.results[index].result.mongo.is_some() {
                let empty: &[IndexInfo] = &[];
                let indexes = tab.results[index]
                    .result
                    .mongo
                    .as_ref()
                    .and_then(|m| m.collection.as_deref())
                    .and_then(|coll| schema.tables.iter().find(|t| t.name == coll))
                    .map(|t| t.indexes.as_slice())
                    .unwrap_or(empty);
                let mut mongo_actions = Vec::new();
                show_mongo_results(
                    ui,
                    &tab.results[index].result,
                    indexes,
                    &mut tab.mongo_view,
                    &mut mongo_actions,
                );
                for ma in mongo_actions {
                    match ma {
                        MongoViewAction::OpenQueryBuilder => {
                            actions.push(QueryAction::OpenMongoQueryBuilder);
                        }
                        MongoViewAction::RunExplain => {
                            actions.push(QueryAction::RunMongoExplain(sql_to_run(tab, false)));
                        }
                        MongoViewAction::CopyText(text) => {
                            actions.push(QueryAction::CopyText(text));
                        }
                        MongoViewAction::Refresh => {
                            if tab.running.is_none() {
                                actions.push(QueryAction::Run(sql_to_run(tab, false)));
                            }
                        }
                        MongoViewAction::CountAll(collection) => {
                            actions.push(QueryAction::CountMongoAll {
                                result_index: index,
                                collection,
                            });
                        }
                        MongoViewAction::EditDocument(doc) => {
                            let coll = tab.results[index]
                                .result
                                .mongo
                                .as_ref()
                                .and_then(|m| m.collection.clone())
                                .filter(|s| !s.is_empty())
                                .unwrap_or_else(|| tab.title.clone());
                            let read_only = tab.results[index]
                                .result
                                .mongo
                                .as_ref()
                                .is_none_or(|m| m.collection.as_deref().unwrap_or("").is_empty());
                            let mode = if tab.mongo_view.mode
                                == crate::mongo_view::MongoViewMode::Tree
                            {
                                crate::mongo_doc_dialog::MongoDocViewMode::Tree
                            } else {
                                crate::mongo_doc_dialog::MongoDocViewMode::Json
                            };
                            actions.push(QueryAction::EditMongoDoc {
                                collection: coll,
                                read_only,
                                doc,
                                mode,
                            });
                        }
                        MongoViewAction::ViewPrefsChanged(mode, ps) => {
                            actions.push(QueryAction::MongoViewPrefsChanged(mode, ps));
                        }
                    }
                }
                return;
            }
            let set = &mut tab.results[index];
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

fn export_menu(
    ui: &mut Ui,
    kind: nightdb_core::model::DbKind,
    set: &ResultSet,
    mongo_view: &MongoViewState,
) {
    let button = widgets::icon_text_button(ui, Icon::Download, "Export", false, None);
    egui::Popup::menu(&button).show(|ui| {
        ui.set_min_width(220.0);
        if let Some(mongo) = set.result.mongo.as_ref() {
            mongo_export_menu(ui, mongo, mongo_view);
            return;
        }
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

fn mongo_export_menu(
    ui: &mut Ui,
    mongo: &nightdb_core::mongo::MongoResult,
    mongo_view: &MongoViewState,
) {
    let total_docs = mongo.docs.len();
    let page_size = if mongo_view.page_size == 0 {
        total_docs.max(1)
    } else {
        mongo_view.page_size
    };
    let total_pages = total_docs.div_ceil(page_size).max(1);
    let page = mongo_view.page.min(total_pages - 1);
    let start = page * page_size;
    let end = (start + page_size).min(total_docs);

    let page_docs: Vec<&MongoValue> = mongo.docs[start..end]
        .iter()
        .filter(|d| doc_matches_search(d, &mongo_view.search))
        .collect();
    let all_docs: Vec<&MongoValue> = mongo
        .docs
        .iter()
        .filter(|d| doc_matches_search(d, &mongo_view.search))
        .collect();

    let visible_cols: Option<Vec<String>> = if mongo_view.hidden_columns.is_empty() {
        None
    } else {
        Some(
            collect_table_columns(&mongo.docs)
                .into_iter()
                .filter(|c| !mongo_view.hidden_columns.contains(c))
                .collect(),
        )
    };
    let collection = mongo
        .collection
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("result");

    let page_label = if page_docs.is_empty() {
        "COPY PAGE (0)".to_string()
    } else if all_docs.len() == page_docs.len() {
        format!("COPY ({})", page_docs.len())
    } else {
        format!("COPY PAGE ({}–{})", start + 1, end)
    };

    let render_page = |format| {
        export_mongo(
            format,
            collection,
            page_docs.iter().copied(),
            visible_cols.as_deref(),
        )
    };
    let render_all = |format| {
        export_mongo(
            format,
            collection,
            all_docs.iter().copied(),
            visible_cols.as_deref(),
        )
    };
    let save_with = |format: ExportFormat, content: String| {
        if let Some(path) = rfd::FileDialog::new()
            .set_file_name(format!("{collection}.{}", format.extension()))
            .save_file()
        {
            let _ = std::fs::write(path, content);
        }
    };

    widgets::section_label(ui, &page_label);
    for format in ExportFormat::ALL_MONGO {
        if ui.button(format.label()).clicked() {
            ui.ctx().copy_text(render_page(format));
            ui.close();
        }
    }

    if all_docs.len() > page_docs.len() {
        ui.separator();
        ui.menu_button(format!("Copy all ({})…", all_docs.len()), |ui| {
            for format in ExportFormat::ALL_MONGO {
                if ui.button(format.label()).clicked() {
                    ui.ctx().copy_text(render_all(format));
                    ui.close();
                }
            }
        });
        ui.separator();
        widgets::section_label(ui, "SAVE");
        ui.menu_button(format!("Save page ({})…", page_docs.len()), |ui| {
            for format in ExportFormat::ALL_MONGO {
                if ui.button(format!("{} file…", format.label())).clicked() {
                    save_with(format, render_page(format));
                    ui.close();
                }
            }
        });
        ui.menu_button(format!("Save all ({})…", all_docs.len()), |ui| {
            for format in ExportFormat::ALL_MONGO {
                if ui.button(format!("{} file…", format.label())).clicked() {
                    save_with(format, render_all(format));
                    ui.close();
                }
            }
        });
    } else {
        ui.separator();
        widgets::section_label(ui, "SAVE");
        for format in ExportFormat::ALL_MONGO {
            if ui.button(format!("{} file…", format.label())).clicked() {
                save_with(format, render_all(format));
                ui.close();
            }
        }
    }
}

fn format_console_entry(entry: &str, pretty: bool) -> String {
    if !pretty {
        return entry.to_string();
    }
    let trimmed = entry.trim();
    if (trimmed.starts_with('{') || trimmed.starts_with('['))
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed)
        && let Ok(formatted) = serde_json::to_string_pretty(&val)
    {
        return formatted;
    }
    if let Some(idx) = entry.find(['{', '[']) {
        let tail = entry[idx..].trim();
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(tail)
            && let Ok(formatted) = serde_json::to_string_pretty(&val)
        {
            return format!("{}{formatted}", &entry[..idx]);
        }
    }
    entry.to_string()
}

fn try_parse_console_mongo_value(entry: &str) -> Option<MongoValue> {
    let trimmed = entry.trim();
    if let Ok(val) = parse_mongo_value_literal(trimmed) {
        return Some(val);
    }
    if let Some(idx) = entry.find(['{', '[']) {
        let tail = entry[idx..].trim();
        if let Ok(val) = parse_mongo_value_literal(tail) {
            return Some(val);
        }
    }
    None
}

fn ensure_console_cache(tab: &mut QueryTab, entry_idx: Option<usize>) {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    if let Some(idx) = entry_idx {
        if let Some(line) = tab.console_logs.get(idx) {
            line.hash(&mut hasher);
        }
    } else {
        tab.console_logs.hash(&mut hasher);
    }
    let hash = hasher.finish();
    let key = (entry_idx, tab.console_pretty, hash);
    if tab.console_view.cached_key == Some(key) {
        return;
    }

    let prev_entry = tab.console_view.cached_key.map(|k| k.0);
    if prev_entry != Some(entry_idx) {
        tab.console_view.expanded.clear();
        tab.console_view.expanded.insert("$".to_string());
        tab.console_view.search_match_idx = 0;
    }

    tab.console_view.cached_text = if let Some(idx) = entry_idx {
        tab.console_logs
            .get(idx)
            .map(|line| format_console_entry(line, tab.console_pretty))
            .unwrap_or_default()
    } else {
        tab.console_logs
            .iter()
            .map(|line| format_console_entry(line, tab.console_pretty))
            .collect::<Vec<_>>()
            .join("\n\n")
    };

    tab.console_view.cached_doc = if let Some(idx) = entry_idx {
        tab.console_logs
            .get(idx)
            .and_then(|line| try_parse_console_mongo_value(line))
    } else if tab.console_logs.len() == 1 {
        try_parse_console_mongo_value(&tab.console_logs[0])
    } else if tab.console_logs.len() > 1 {
        Some(MongoValue::Array(
            tab.console_logs
                .iter()
                .map(|line| {
                    try_parse_console_mongo_value(line)
                        .unwrap_or_else(|| MongoValue::String(line.clone()))
                })
                .collect(),
        ))
    } else {
        None
    };

    tab.console_view.cached_key = Some(key);
}

fn show_console_pane(
    ui: &mut Ui,
    tab: &mut QueryTab,
    entry_idx: Option<usize>,
    actions: &mut Vec<QueryAction>,
) {
    let p = Palette::of(ui);
    ensure_console_cache(tab, entry_idx);

    let search_query = tab.console_view.search.trim().to_string();
    let json_matches = if tab.console_view.view_mode == MongoDocViewMode::Json
        && !search_query.is_empty()
    {
        mongo_doc_dialog::find_case_insensitive_matches(
            &tab.console_view.cached_text,
            &search_query,
        )
    } else {
        Vec::new()
    };
    let match_count = match tab.console_view.view_mode {
        MongoDocViewMode::Json => json_matches.len(),
        MongoDocViewMode::Tree => {
            if search_query.is_empty() {
                0
            } else {
                tab.console_view
                    .cached_doc
                    .as_ref()
                    .map_or(0, |doc| mongo_doc_dialog::count_tree_matches(doc, &search_query))
            }
        }
    };
    if match_count == 0 || tab.console_view.search_match_idx >= match_count {
        tab.console_view.search_match_idx = 0;
    }

    Frame::new()
        .fill(p.panel_bg)
        .inner_margin(Margin::symmetric(12, 4))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                for (mode, label) in [
                    (MongoDocViewMode::Json, "JSON"),
                    (MongoDocViewMode::Tree, "Tree"),
                ] {
                    let active = tab.console_view.view_mode == mode;
                    if ui.selectable_label(active, label).pointer().clicked() {
                        tab.console_view.view_mode = mode;
                        tab.console_view.search_match_idx = 0;
                    }
                }

                if tab.console_view.view_mode == MongoDocViewMode::Json {
                    ui.separator();
                    if ui
                        .selectable_label(
                            tab.console_view.line_numbers,
                            t!("mcp.ui.line_numbers").as_ref(),
                        )
                        .pointer()
                        .clicked()
                    {
                        tab.console_view.line_numbers = !tab.console_view.line_numbers;
                    }
                    if ui
                        .selectable_label(
                            tab.console_view.word_wrap,
                            t!("mcp.ui.word_wrap").as_ref(),
                        )
                        .pointer()
                        .clicked()
                    {
                        tab.console_view.word_wrap = !tab.console_view.word_wrap;
                    }
                    if ui
                        .button("Beautify")
                        .on_hover_text("Format JSON with indentation")
                        .clicked()
                    {
                        tab.console_pretty = true;
                        if let Some(doc) = &tab.console_view.cached_doc {
                            tab.console_view.cached_text = doc.to_shell_json(0);
                        } else {
                            tab.console_view.cached_text = code_format::beautify(
                                &tab.console_view.cached_text,
                                ContentKind::Mongo,
                            );
                        }
                    }
                }

                ui.separator();

                if let Some(idx) = entry_idx {
                    if ui.button("Copy JSON").clicked() {
                        actions.push(QueryAction::CopyText(
                            tab.console_view.cached_text.clone(),
                        ));
                    }
                    if tab.console_logs.len() > 1 && ui.button("Copy all").clicked() {
                        let all = tab
                            .console_logs
                            .iter()
                            .map(|line| format_console_entry(line, tab.console_pretty))
                            .collect::<Vec<_>>()
                            .join("\n");
                        actions.push(QueryAction::CopyText(all));
                    }
                    if ui.button("Clear").clicked() && idx < tab.console_logs.len() {
                        tab.console_logs.remove(idx);
                        tab.console_view.cached_key = None;
                        if tab.console_logs.is_empty() {
                            tab.active_result = tab.results.len();
                        } else {
                            let last_console = tab.results.len() + tab.console_logs.len() - 1;
                            tab.active_result = (tab.results.len() + idx).min(last_console);
                        }
                    }
                } else {
                    if ui.button("Copy all").clicked() {
                        let all = tab
                            .console_logs
                            .iter()
                            .map(|line| format_console_entry(line, tab.console_pretty))
                            .collect::<Vec<_>>()
                            .join("\n");
                        actions.push(QueryAction::CopyText(all));
                    }
                    if ui.button("Clear").clicked() {
                        tab.console_logs.clear();
                        tab.console_view.cached_key = None;
                        tab.active_result = tab.results.len();
                    }
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let status = if let Some(idx) = entry_idx {
                        if tab.console_logs.len() == 1 {
                            "1 entry".to_string()
                        } else {
                            format!("Entry {} of {}", idx + 1, tab.console_logs.len())
                        }
                    } else {
                        format!("{} entries", tab.console_logs.len())
                    };
                    ui.label(RichText::new(status).size(TextSize::XS).color(p.text_dim));

                    ui.separator();

                    let search_id = ui.make_persistent_id(("console_search_input", tab.id));
                    mongo_doc_dialog::show_search_controls(
                        ui,
                        &p,
                        search_id,
                        &mut tab.console_view.search,
                        &mut tab.console_view.search_match_idx,
                        match_count,
                        &mut tab.console_view.scroll_to_match,
                        &mut tab.console_view.focus_search,
                    );
                });
            });
        });
    widgets::hline(ui);

    Frame::new()
        .inner_margin(Margin::same(8))
        .show(ui, |ui| match tab.console_view.view_mode {
            MongoDocViewMode::Json => {
                mongo_doc_dialog::show_json_viewport(
                    ui,
                    ("console-json-scroll", tab.id, entry_idx),
                    &mut tab.console_view.cached_text,
                    true,
                    &p,
                    tab.console_view.line_numbers,
                    tab.console_view.word_wrap,
                    &json_matches,
                    tab.console_view.search_match_idx,
                    &mut tab.console_view.scroll_to_match,
                );
            }
            MongoDocViewMode::Tree => {
                if let Some(doc) = &tab.console_view.cached_doc {
                    mongo_doc_dialog::show_doc_tree_viewer(
                        ui,
                        ("console-tree-scroll", tab.id, entry_idx),
                        doc,
                        &mut tab.console_view.expanded,
                        &search_query,
                        tab.console_view.search_match_idx,
                        &mut tab.console_view.scroll_to_match,
                        &p,
                    );
                } else {
                    ui.centered_and_justified(|ui| {
                        ui.label(
                            RichText::new("Console output is not a JSON/BSON document or array.")
                                .size(TextSize::SM)
                                .color(p.text_dim),
                        );
                    });
                }
            }
        });
}
