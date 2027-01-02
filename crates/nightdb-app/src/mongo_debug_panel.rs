//! V8 JS Debugger side panel for MongoDB queries:
//! Watch expressions, Scopes/Variables tree, Call Stack, and interactive Debug Console.

use std::collections::HashMap;

use egui::{Color32, CornerRadius, FontId, Frame, Margin, RichText, Stroke, Ui};
use nightdb_core::mongo_debug::DebugVar;

use crate::query_view::QueryAction;
use crate::state::MongoDebugState;
use crate::theme::{Palette, Radius, Space, TextSize};
use crate::widgets::{self, Icon, Pointer as _};

pub fn show(ui: &mut Ui, dbg: &mut MongoDebugState, tab_id: u64, actions: &mut Vec<QueryAction>) {
    let p = Palette::of(ui);
    let is_active = dbg.session.is_some();

    // Header
    ui.horizontal(|ui| {
        ui.label(RichText::new("JS Debugger").strong().size(TextSize::MD));
        if let Some(ref engine) = dbg.engine_name {
            Frame::new()
                .fill(p.bg)
                .stroke(Stroke::new(1.0, p.border))
                .corner_radius(CornerRadius::same(Radius::SM as u8))
                .inner_margin(Margin::symmetric(6, 2))
                .show(ui, |ui| {
                    ui.label(RichText::new(engine).size(TextSize::XS).color(p.text_dim));
                });
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::icon_button(ui, Icon::Close, "Hide debugger panel").clicked() {
                dbg.show_panel = false;
            }
        });
    });

    ui.add_space(Space::XS);

    // Status pill
    let (status_text, status_color) = if let Some(ref paused) = dbg.paused {
        (
            format!(
                "Paused at line {}:{} ({})",
                paused.line, paused.column, paused.reason
            ),
            p.modified,
        )
    } else if is_active {
        ("Running under V8 Inspector…".to_string(), p.accent)
    } else {
        (
            "Idle · Click Debug or press F9 to set breakpoints".to_string(),
            p.text_dim,
        )
    };
    let status_fill =
        Color32::from_rgba_unmultiplied(status_color.r(), status_color.g(), status_color.b(), 22);
    Frame::new()
        .fill(status_fill)
        .stroke(Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(
                status_color.r(),
                status_color.g(),
                status_color.b(),
                70,
            ),
        ))
        .corner_radius(CornerRadius::same(Radius::SM as u8))
        .inner_margin(Margin::symmetric(8, 5))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(status_text).size(TextSize::XS).color(status_color));
        });

    ui.add_space(Space::SM);

    egui::ScrollArea::both()
        .id_salt(("mongo_dbg_scroll", tab_id))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // 1. Watch Expressions
            section_card(ui, &p, ("dbg_watch", tab_id), "Watch", true, |ui| {
                ui.horizontal(|ui| {
                    let w = (ui.available_width() - 32.0).clamp(80.0, 320.0);
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut dbg.watch_input)
                            .hint_text("Add watch expression…")
                            .font(FontId::monospace(TextSize::XS))
                            .clip_text(true)
                            .desired_width(w),
                    );
                    let enter =
                        resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if (widgets::icon_button_bordered(ui, Icon::Plus, "Add watch", 22.0).clicked()
                        || enter)
                        && !dbg.watch_input.trim().is_empty()
                    {
                        let expr = dbg.watch_input.trim().to_string();
                        dbg.watch_input.clear();
                        actions.push(QueryAction::DebugAddWatch(expr));
                    }
                });

                ui.add_space(Space::XS);

                if dbg.watches.is_empty() {
                    ui.label(
                        RichText::new("No watch expressions")
                            .size(TextSize::XS)
                            .color(p.text_dim),
                    );
                } else {
                    let mut remove_idx = None;
                    for (idx, expr) in dbg.watches.iter().enumerate() {
                        let eval_res = dbg
                            .paused
                            .as_ref()
                            .and_then(|st| st.watches.get(idx))
                            .map(|w| &w.value);
                        ui.horizontal(|ui| {
                            let row_max_w = (ui.available_width() - 24.0).max(60.0);
                            ui.scope(|ui| {
                                ui.set_max_width(row_max_w);
                                match eval_res {
                                    Some(Ok(var)) => {
                                        let mut labeled = var.clone();
                                        labeled.name = expr.clone();
                                        match render_var_row(
                                            ui,
                                            &labeled,
                                            &dbg.expanded_objects,
                                            tab_id,
                                            ("watch", idx as u64),
                                        ) {
                                            Some(VarRowAction::Expand(oid)) => {
                                                actions.push(QueryAction::DebugExpandObject(oid));
                                            }
                                            Some(VarRowAction::CopyAsJson(v)) => {
                                                actions.push(QueryAction::DebugCopyAsJson(v));
                                            }
                                            None => {}
                                        }
                                    }
                                    Some(Err(err)) => {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(format!("{expr}: {err}"))
                                                    .monospace()
                                                    .size(TextSize::XS)
                                                    .color(p.danger_fill),
                                            )
                                            .truncate(),
                                        )
                                        .on_hover_text(format!("{expr}: {err}"));
                                    }
                                    None => {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(format!("{expr}: <not paused>"))
                                                    .monospace()
                                                    .size(TextSize::XS)
                                                    .color(p.text_dim),
                                            )
                                            .truncate(),
                                        )
                                        .on_hover_text(expr);
                                    }
                                }
                            });
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if widgets::icon_button(ui, Icon::Close, "Remove watch")
                                        .clicked()
                                    {
                                        remove_idx = Some(idx);
                                    }
                                },
                            );
                        });
                    }
                    if let Some(i) = remove_idx {
                        actions.push(QueryAction::DebugRemoveWatch(i));
                    }
                }
            });

            ui.add_space(Space::SM);

            // 2. Variables / Scopes
            section_card(ui, &p, ("dbg_vars", tab_id), "Variables", true, |ui| {
                let Some(ref paused) = dbg.paused else {
                    ui.label(
                        RichText::new("Not paused")
                            .size(TextSize::XS)
                            .color(p.text_dim),
                    );
                    return;
                };
                let Some(frame) = paused.frames.get(paused.selected_frame) else {
                    return;
                };
                if frame.scopes.is_empty() {
                    ui.label(
                        RichText::new("No local variables in this frame")
                            .size(TextSize::XS)
                            .color(p.text_dim),
                    );
                    return;
                }
                for (s_idx, scope) in frame.scopes.iter().enumerate() {
                    let title = match &scope.name {
                        Some(n) => format!("{}: {n}", scope.kind.label()),
                        None => scope.kind.label().to_string(),
                    };
                    egui::CollapsingHeader::new(
                        RichText::new(title).size(TextSize::XS).color(p.text_dim),
                    )
                    .id_salt(("dbg_scope", tab_id, paused.selected_frame, s_idx))
                    .default_open(s_idx == 0)
                    .show(ui, |ui| {
                        if scope.vars.is_empty() {
                            ui.label(
                                RichText::new("(empty)")
                                    .size(TextSize::XS)
                                    .color(p.text_dim),
                            );
                        } else {
                            for (v_idx, var) in scope.vars.iter().enumerate() {
                                match render_var_row(
                                    ui,
                                    var,
                                    &dbg.expanded_objects,
                                    tab_id,
                                    ("scope", (s_idx as u64) * 1000 + v_idx as u64),
                                ) {
                                    Some(VarRowAction::Expand(oid)) => {
                                        actions.push(QueryAction::DebugExpandObject(oid));
                                    }
                                    Some(VarRowAction::CopyAsJson(v)) => {
                                        actions.push(QueryAction::DebugCopyAsJson(v));
                                    }
                                    None => {}
                                }
                            }
                        }
                    });
                }
            });

            ui.add_space(Space::SM);

            // 3. Call Stack
            section_card(ui, &p, ("dbg_stack", tab_id), "Call Stack", true, |ui| {
                let Some(ref paused) = dbg.paused else {
                    ui.label(
                        RichText::new("Not paused")
                            .size(TextSize::XS)
                            .color(p.text_dim),
                    );
                    return;
                };
                for (idx, frame) in paused.frames.iter().enumerate() {
                    let selected = idx == paused.selected_frame;
                    let label = format!(
                        "{}  ({}:{})",
                        frame.function_name, frame.line, frame.column
                    );
                    let resp = ui.scope(|ui| {
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                        ui.selectable_label(
                            selected,
                            RichText::new(&label).monospace().size(TextSize::XS),
                        )
                        .pointer()
                        .on_hover_text(&label)
                    });
                    if resp.inner.clicked() {
                        actions.push(QueryAction::DebugSelectFrame(idx));
                    }
                }
            });

            ui.add_space(Space::SM);

            // 4. Debug Console
            section_card(ui, &p, ("dbg_console", tab_id), "Debug Console", true, |ui| {
                ui.horizontal(|ui| {
                    let w = (ui.available_width() - 52.0).clamp(80.0, 320.0);
                    let resp = ui.add_enabled(
                        dbg.paused.is_some(),
                        egui::TextEdit::singleline(&mut dbg.console_input)
                            .hint_text(if dbg.paused.is_some() {
                                "Evaluate JS in frame…"
                            } else {
                                "Pause to evaluate…"
                            })
                            .font(FontId::monospace(TextSize::XS))
                            .clip_text(true)
                            .desired_width(w),
                    );
                    let enter =
                        resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if (ui
                        .add_enabled(dbg.paused.is_some(), egui::Button::new("Eval"))
                        .clicked()
                        || enter)
                        && !dbg.console_input.trim().is_empty()
                    {
                        let expr = dbg.console_input.trim().to_string();
                        dbg.console_input.clear();
                        actions.push(QueryAction::DebugEval(expr));
                    }
                });
                if !dbg.console_history.is_empty() {
                    ui.add_space(Space::XS);
                }
                for (c_idx, (expr, res)) in dbg.console_history.iter().rev().take(30).enumerate() {
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("> {expr}"))
                                .monospace()
                                .size(TextSize::XS)
                                .color(p.text_dim),
                        )
                        .wrap(),
                    );
                    match res {
                        Ok(var) => {
                            match render_var_row(
                                ui,
                                var,
                                &dbg.expanded_objects,
                                tab_id,
                                ("console_eval", c_idx as u64),
                            ) {
                                Some(VarRowAction::Expand(oid)) => {
                                    actions.push(QueryAction::DebugExpandObject(oid));
                                }
                                Some(VarRowAction::CopyAsJson(v)) => {
                                    actions.push(QueryAction::DebugCopyAsJson(v));
                                }
                                None => {}
                            }
                        }
                        Err(e) => {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("  {e}"))
                                        .monospace()
                                        .size(TextSize::XS)
                                        .color(p.danger_fill),
                                )
                                .wrap(),
                            );
                        }
                    }
                }
            });
        });
}

fn section_card(
    ui: &mut Ui,
    p: &Palette,
    id_salt: (&str, u64),
    title: &str,
    default_open: bool,
    body: impl FnOnce(&mut Ui),
) {
    Frame::new()
        .fill(p.bg)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(Radius::MD as u8))
        .inner_margin(Margin::same(8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::CollapsingHeader::new(RichText::new(title).strong().size(TextSize::SM))
                .id_salt(id_salt)
                .default_open(default_open)
                .show(ui, body);
        });
}

fn debug_var_color(var: &DebugVar, p: &Palette) -> Color32 {
    match var.type_name.as_str() {
        "string" => p.added,
        "number" | "bigint" => p.modified,
        "boolean" | "undefined" | "null" => p.conflict,
        _ => p.accent,
    }
}

/// Action emitted from a variable row in the debugger UI.
pub enum VarRowAction {
    Expand(String),
    CopyAsJson(DebugVar),
}

/// Renders an expandable `DebugVar` row (used in both the Debugger side panel and the
/// editor hover variable popup).
pub fn render_var_row(
    ui: &mut Ui,
    var: &DebugVar,
    expanded_objects: &HashMap<String, Vec<DebugVar>>,
    tab_id: u64,
    salt: (&str, u64),
) -> Option<VarRowAction> {
    let p = Palette::of(ui);
    let mut action: Option<VarRowAction> = None;

    if var.expandable && let Some(ref oid) = var.object_id {
        let header_text = if var.name.is_empty() {
            var.value.clone()
        } else {
            format!("{}: {}", var.name, var.value)
        };
        let id = ui.make_persistent_id(("dbg_var_obj", tab_id, salt.0, salt.1, oid));
        let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(
            ui.ctx(),
            id,
            false,
        );
        let header_res = ui.horizontal(|ui| {
            let toggle_resp =
                state.show_toggle_button(ui, egui::collapsing_header::paint_default_icon);
            let label_max_w = (ui.available_width() - 22.0).max(40.0);
            let label_resp = ui
                .scope(|ui| {
                    ui.set_max_width(label_max_w);
                    ui.add(
                        egui::Label::new(
                            RichText::new(&header_text)
                                .monospace()
                                .size(TextSize::XS),
                        )
                        .truncate()
                        .sense(egui::Sense::click()),
                    )
                    .pointer()
                    .on_hover_text(&header_text)
                })
                .inner;
            if label_resp.clicked() {
                state.toggle(ui);
            }
            label_resp.context_menu(|ui| {
                if !var.name.is_empty() && ui.button("Copy name").clicked() {
                    ui.ctx().copy_text(var.name.clone());
                    ui.close();
                }
                if ui.button("Copy as JSON").clicked() {
                    action = Some(VarRowAction::CopyAsJson(var.clone()));
                    ui.close();
                }
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::icon_button_sized(ui, Icon::Copy, "Copy as JSON", 16.0).clicked() {
                    action = Some(VarRowAction::CopyAsJson(var.clone()));
                }
            });
            toggle_resp.union(label_resp)
        });
        let header_resp = header_res.inner;
        state.show_body_indented(&header_resp, ui, |ui| {
            if let Some(children) = expanded_objects.get(oid) {
                if children.is_empty() {
                    ui.label(
                        RichText::new("(no own properties)")
                            .size(TextSize::XS)
                            .color(p.text_dim),
                    );
                } else {
                    for (c_idx, child) in children.iter().enumerate() {
                        if let Some(child_action) = render_var_row(
                            ui,
                            child,
                            expanded_objects,
                            tab_id,
                            ("child", salt.1.wrapping_mul(131).wrapping_add(c_idx as u64)),
                        ) {
                            action = Some(child_action);
                        }
                    }
                }
            } else {
                ui.label(
                    RichText::new("Loading…")
                        .size(TextSize::XS)
                        .color(p.text_dim),
                );
            }
        });
        if header_resp.clicked() && !expanded_objects.contains_key(oid) && action.is_none() {
            action = Some(VarRowAction::Expand(oid.clone()));
        }
    } else {
        let mut job = egui::text::LayoutJob::default();
        if !var.name.is_empty() {
            job.append(
                &format!("{}: ", var.name),
                0.0,
                egui::TextFormat {
                    font_id: FontId::monospace(TextSize::XS),
                    color: p.text,
                    ..Default::default()
                },
            );
        }
        job.append(
            &var.value,
            0.0,
            egui::TextFormat {
                font_id: FontId::monospace(TextSize::XS),
                color: debug_var_color(var, &p),
                ..Default::default()
            },
        );
        job.append(
            &format!(" ({})", var.type_name),
            0.0,
            egui::TextFormat {
                font_id: FontId::proportional(TextSize::XS),
                color: p.text_dim,
                ..Default::default()
            },
        );
        let hover = if var.name.is_empty() {
            format!("{} ({})", var.value, var.type_name)
        } else {
            format!("{}: {} ({})", var.name, var.value, var.type_name)
        };
        ui.horizontal(|ui| {
            let label_max_w = (ui.available_width() - 22.0).max(40.0);
            let resp = ui
                .scope(|ui| {
                    ui.set_max_width(label_max_w);
                    ui.add(
                        egui::Label::new(job)
                            .truncate()
                            .sense(egui::Sense::click()),
                    )
                    .on_hover_text(hover)
                })
                .inner;
            resp.context_menu(|ui| {
                if !var.name.is_empty() && ui.button("Copy name").clicked() {
                    ui.ctx().copy_text(var.name.clone());
                    ui.close();
                }
                if ui.button("Copy as JSON").clicked() {
                    action = Some(VarRowAction::CopyAsJson(var.clone()));
                    ui.close();
                }
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::icon_button_sized(ui, Icon::Copy, "Copy as JSON", 16.0).clicked() {
                    action = Some(VarRowAction::CopyAsJson(var.clone()));
                }
            });
        });
    }

    action
}
