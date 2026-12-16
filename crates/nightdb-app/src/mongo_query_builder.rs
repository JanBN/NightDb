//! Visual Query Builder modal dialog for MongoDB queries.

use egui::{Color32, CornerRadius, Id, RichText, Stroke, Ui, pos2, vec2};
use nightdb_core::mongo::{
    MongoVqbGroup, MongoVqbNode, MongoVqbOp, MongoVqbRule, MongoVqbState, MongoVqbType,
};

use crate::theme::{Palette, Radius, Space, TextSize};
use crate::widgets;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MongoVqbField {
    pub name: String,
    pub ty: MongoVqbType,
    pub sample_values: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct AutocompleteState {
    pub owner_id: Option<Id>,
    pub selected: usize,
    pub force_open: bool,
}

#[derive(Clone, Debug, Default)]
pub struct MongoQueryBuilderDialog {
    pub open: bool,
    pub collection: String,
    pub state: MongoVqbState,
    pub available_fields: Vec<MongoVqbField>,
    pub can_reload: bool,
    pub ac: AutocompleteState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VqbAction {
    RunScript(String),
    RunInNewTab(String),
    ApplyToEditor(String),
    ReloadFromEditor,
}

const ALL_OPS: [MongoVqbOp; 24] = [
    MongoVqbOp::Equal,
    MongoVqbOp::NotEqual,
    MongoVqbOp::Contains,
    MongoVqbOp::NotContains,
    MongoVqbOp::StartsWith,
    MongoVqbOp::NotStartsWith,
    MongoVqbOp::EndsWith,
    MongoVqbOp::NotEndsWith,
    MongoVqbOp::GreaterThan,
    MongoVqbOp::GreaterOrEqual,
    MongoVqbOp::LessThan,
    MongoVqbOp::LessOrEqual,
    MongoVqbOp::In,
    MongoVqbOp::NotIn,
    MongoVqbOp::IsEmpty,
    MongoVqbOp::IsNotEmpty,
    MongoVqbOp::IsNull,
    MongoVqbOp::NotNull,
    MongoVqbOp::Exists,
    MongoVqbOp::NotExists,
    MongoVqbOp::HasType,
    MongoVqbOp::TextSearch,
    MongoVqbOp::Regex,
    MongoVqbOp::Custom,
];

const ALL_TYPES: [MongoVqbType; 11] = [
    MongoVqbType::String,
    MongoVqbType::Int32,
    MongoVqbType::Int64,
    MongoVqbType::Double,
    MongoVqbType::Decimal128,
    MongoVqbType::Boolean,
    MongoVqbType::ObjectId,
    MongoVqbType::Date,
    MongoVqbType::Null,
    MongoVqbType::Json,
    MongoVqbType::Any,
];

const BSON_TYPE_NAMES: [&str; 12] = [
    "string",
    "int",
    "long",
    "double",
    "decimal",
    "bool",
    "date",
    "objectId",
    "array",
    "object",
    "null",
    "binData",
];

fn vqb_type_label(ty: MongoVqbType) -> &'static str {
    match ty {
        MongoVqbType::String => "String",
        MongoVqbType::Int32 => "Int32",
        MongoVqbType::Int64 => "Int64",
        MongoVqbType::Double => "Double",
        MongoVqbType::Decimal128 => "Decimal128",
        MongoVqbType::Boolean => "Boolean",
        MongoVqbType::ObjectId => "ObjectId",
        MongoVqbType::Date => "Date",
        MongoVqbType::Null => "Null",
        MongoVqbType::Json => "Json",
        MongoVqbType::Any => "Any",
    }
}

/// Render the MongoDB Visual Query Builder window and return any triggered action.
pub fn show(ctx: &egui::Context, dlg: &mut MongoQueryBuilderDialog) -> Option<VqbAction> {
    if !dlg.open {
        dlg.ac.owner_id = None;
        dlg.ac.force_open = false;
        return None;
    }

    if !dlg.collection.is_empty() {
        dlg.state.collection = dlg.collection.clone();
    }

    // Always start with at least 1 rule row in the root group.
    if dlg.state.root.rules.is_empty() {
        dlg.state.root.rules.push(MongoVqbNode::Rule(MongoVqbRule::default()));
    }

    let p = Palette::for_ctx(ctx);
    let mut open = dlg.open;
    let mut close_now = false;
    let mut action: Option<VqbAction> = None;

    let title = if dlg.collection.is_empty() {
        "Visual Query Builder".to_string()
    } else {
        format!("Visual Query Builder - {}", dlg.collection)
    };

    egui::Window::new(title)
        .id(Id::unique("mongo-vqb-dialog"))
        .open(&mut open)
        .resizable(true)
        .collapsible(false)
        .default_size(vec2(820.0, 480.0))
        .min_size(vec2(660.0, 340.0))
        .max_size(vec2(1280.0, 860.0))
        .show(ctx, |ui| {
            // Capture bounded content width once per frame so inner widgets never cause feedback growth.
            let content_w = ui.available_width().max(620.0);
            ui.set_max_width(content_w);

            // 1. Filter Tree Container
            let tree_inner_w = (content_w - Space::SM * 2.0 - 2.0).max(560.0);
            egui::Frame::new()
                .fill(p.panel_bg)
                .stroke(Stroke::new(1.0, p.border))
                .corner_radius(CornerRadius::same(Radius::MD as u8))
                .inner_margin(egui::Margin::same(Space::SM as i8))
                .show(ui, |ui| {
                    ui.set_width(tree_inner_w);
                    egui::ScrollArea::vertical()
                        .id_salt("mongo-vqb-rules-scroll")
                        .max_height(260.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            let scroll_w = (tree_inner_w - 14.0).max(540.0);
                            show_group(
                                ui,
                                &mut dlg.state.root,
                                true,
                                "root",
                                scroll_w,
                                &dlg.available_fields,
                                &mut dlg.ac,
                                &p,
                            );
                        });
                });

            ui.add_space(Space::SM);

            // 2. Projection / Sort / Skip / Limit Container
            egui::Frame::new()
                .fill(p.panel_bg)
                .stroke(Stroke::new(1.0, p.border))
                .corner_radius(CornerRadius::same(Radius::MD as u8))
                .inner_margin(egui::Margin::same(Space::SM as i8))
                .show(ui, |ui| {
                    ui.set_width(tree_inner_w);
                    let has_fields = !dlg.available_fields.is_empty();
                    let spacing = ui.spacing().item_spacing.x;
                    let label_w = 68.0;
                    let drop_w = if has_fields { 22.0 + spacing } else { 0.0 };

                    // Row 1: Projection (full width, with type-ahead autocomplete)
                    ui.horizontal(|ui| {
                        ui.add_sized(
                            vec2(label_w, 24.0),
                            egui::Label::new(
                                RichText::new("Projection")
                                    .size(TextSize::SM)
                                    .strong()
                                    .color(p.text),
                            ),
                        );
                        let input_w = (tree_inner_w - label_w - drop_w - spacing - 12.0).max(160.0);
                        show_field_spec_autocomplete(
                            ui,
                            Id::unique("mongo-vqb-proj-ac"),
                            &mut dlg.state.projection,
                            "field1, -field2   (Enter: Include, Shift+Enter: Exclude)",
                            input_w,
                            &dlg.available_fields,
                            false,
                            &mut dlg.ac,
                            &p,
                        );
                    });

                    ui.add_space(Space::XS);

                    // Row 2: Sort + Skip + Limit
                    ui.horizontal(|ui| {
                        ui.add_sized(
                            vec2(label_w, 24.0),
                            egui::Label::new(
                                RichText::new("Sort")
                                    .size(TextSize::SM)
                                    .strong()
                                    .color(p.text),
                            ),
                        );
                        let skip_limit_w = 224.0 + spacing * 4.0;
                        let sort_w = (tree_inner_w - label_w - drop_w - skip_limit_w - spacing * 2.0 - 12.0)
                            .max(120.0);

                        show_field_spec_autocomplete(
                            ui,
                            Id::unique("mongo-vqb-sort-ac"),
                            &mut dlg.state.sort,
                            "field1, -field2   (Enter: ASC, Shift+Enter: DESC)",
                            sort_w,
                            &dlg.available_fields,
                            true,
                            &mut dlg.ac,
                            &p,
                        );

                        ui.add_space(Space::SM);
                        ui.label(
                            RichText::new("Skip")
                                .size(TextSize::SM)
                                .strong()
                                .color(p.text),
                        );
                        edit_opt_u64(ui, &mut dlg.state.skip, "0", 52.0);

                        ui.add_space(Space::XS);
                        ui.label(
                            RichText::new("Limit")
                                .size(TextSize::SM)
                                .strong()
                                .color(p.text),
                        );
                        edit_opt_u64(ui, &mut dlg.state.limit, "100", 52.0);
                    });
                });

            ui.add_space(Space::SM);

            // 3. Footer Toolbar
            ui.horizontal(|ui| {
                ui.checkbox(&mut dlg.state.use_fluent_api, "Use Fluent API");

                ui.add_space(Space::SM);

                if ui
                    .add_enabled(dlg.can_reload, egui::Button::new("Reload"))
                    .on_hover_text("Reload query from the active editor")
                    .clicked()
                {
                    action = Some(VqbAction::ReloadFromEditor);
                }

                if ui
                    .button("Clear")
                    .on_hover_text("Clear all conditions and options")
                    .clicked()
                {
                    dlg.state.root = MongoVqbGroup {
                        not: false,
                        is_or: false,
                        rules: vec![MongoVqbNode::Rule(MongoVqbRule::default())],
                    };
                    dlg.state.projection.clear();
                    dlg.state.sort.clear();
                    dlg.state.skip = None;
                    dlg.state.limit = None;
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Cancel").clicked() {
                        close_now = true;
                    }

                    let preview_script = dlg.state.to_mongo_script();
                    let ok_btn = egui::Button::new(
                        RichText::new("OK and Run").color(p.accent_text).strong(),
                    )
                    .fill(p.accent_fill)
                    .corner_radius(CornerRadius::same(Radius::SM as u8));

                    if ui
                        .add(ok_btn)
                        .on_hover_ui(|ui| {
                            ui.label(
                                RichText::new("Generated Query Preview")
                                    .size(TextSize::XS)
                                    .color(p.text_dim),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&preview_script)
                                        .monospace()
                                        .size(TextSize::XS)
                                        .color(p.text),
                                )
                                .wrap(),
                            );
                        })
                        .clicked()
                    {
                        action = Some(VqbAction::RunScript(preview_script.clone()));
                        close_now = true;
                    }

                    if ui
                        .button("New Tab")
                        .on_hover_text("Run generated query in a new query tab")
                        .clicked()
                    {
                        action = Some(VqbAction::RunInNewTab(preview_script.clone()));
                        close_now = true;
                    }

                    if ui
                        .button("Apply")
                        .on_hover_text("Insert generated query into editor without running")
                        .clicked()
                    {
                        action = Some(VqbAction::ApplyToEditor(preview_script));
                        close_now = true;
                    }
                });
            });
        });

    dlg.open = open && !close_now;
    action
}

fn edit_opt_u64(ui: &mut Ui, value: &mut Option<u64>, hint: &str, width: f32) {
    let mut buf = value.map(|v| v.to_string()).unwrap_or_default();
    let resp = widgets::clearable_text_edit(ui, &mut buf, Some(width), |te| te.hint_text(hint));
    if resp.changed() {
        buf.retain(|c| c.is_ascii_digit());
        *value = if buf.is_empty() {
            None
        } else {
            buf.parse::<u64>().ok()
        };
    }
}

/// Type-ahead autocomplete for `Projection` / `Sort` (`field1, -field2`).
#[allow(clippy::too_many_arguments)]
fn show_field_spec_autocomplete(
    ui: &mut Ui,
    ac_id: Id,
    target: &mut String,
    hint: &str,
    input_w: f32,
    fields: &[MongoVqbField],
    is_sort: bool,
    ac: &mut AutocompleteState,
    p: &Palette,
) {
    let resp = widgets::clearable_text_edit(ui, target, Some(input_w), |te| {
        te.id(ac_id.with("edit")).hint_text(hint)
    });

    let mut toggle_clicked = false;
    let mut toggle_rect = resp.rect;
    if !fields.is_empty() {
        let btn_resp =
            crate::widgets::icon_button_bordered(ui, crate::widgets::Icon::ChevronDown, "Show fields", 20.0);
        toggle_rect = btn_resp.rect;
        if btn_resp.clicked() {
            toggle_clicked = true;
        }
    }

    if resp.changed() || resp.gained_focus() {
        if !fields.is_empty() {
            ac.owner_id = Some(ac_id);
            ac.selected = 0;
            ac.force_open = false;
        }
    }
    if toggle_clicked {
        if ac.owner_id == Some(ac_id) {
            ac.owner_id = None;
            ac.force_open = false;
        } else {
            ac.owner_id = Some(ac_id);
            ac.selected = 0;
            ac.force_open = true;
        }
    }

    if ac.owner_id != Some(ac_id) || fields.is_empty() {
        return;
    }

    // Extract partial token after the last comma
    let last_token = target.rsplit(',').next().unwrap_or("").trim();
    let query = last_token.strip_prefix('-').unwrap_or(last_token);
    let q_lower = query.to_ascii_lowercase();

    let mut matches: Vec<&MongoVqbField> = fields
        .iter()
        .filter(|f| q_lower.is_empty() || f.name.to_ascii_lowercase().contains(&q_lower))
        .collect();
    if !q_lower.is_empty() {
        matches.sort_by_key(|f| !f.name.to_ascii_lowercase().starts_with(&q_lower));
    }

    if matches.is_empty() {
        return;
    }

    let idx = ac.selected.min(matches.len() - 1);
    ac.selected = idx;

    let mut scroll_to_selected = resp.changed() || resp.gained_focus() || toggle_clicked;

    // Keyboard navigation while TextEdit has focus
    if resp.has_focus() {
        let (down, up, enter, shift, esc) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::ArrowDown),
                i.key_pressed(egui::Key::ArrowUp),
                i.key_pressed(egui::Key::Enter),
                i.modifiers.shift,
                i.key_pressed(egui::Key::Escape),
            )
        });
        if esc {
            ac.owner_id = None;
            ac.force_open = false;
            return;
        }
        if down {
            ac.selected = (ac.selected + 1) % matches.len();
            scroll_to_selected = true;
        } else if up {
            ac.selected = (ac.selected + matches.len() - 1) % matches.len();
            scroll_to_selected = true;
        } else if enter {
            let f = matches[ac.selected];
            let token = if shift {
                format!("-{}", f.name)
            } else {
                f.name.clone()
            };
            replace_last_field_token(target, &token);
            ac.owner_id = None;
            ac.force_open = false;
            return;
        }
    }

    let pos_label = if is_sort { "ASC" } else { "+" };
    let neg_label = if is_sort { "DESC" } else { "-" };

    let popup_pos = pos2(resp.rect.left(), resp.rect.bottom() + 2.0);
    let popup_w = (input_w + 24.0).clamp(240.0, 380.0);
    let mut picked: Option<String> = None;

    let area_resp = egui::Area::new(ac_id.with("popup"))
        .order(egui::Order::Foreground)
        .fixed_pos(popup_pos)
        .constrain(true)
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(popup_w);
                egui::ScrollArea::vertical()
                    .id_salt(ac_id.with("scroll"))
                    .max_height(180.0)
                    .show(ui, |ui| {
                        for (i, f) in matches.iter().enumerate() {
                            let is_sel = i == ac.selected;
                            let row_resp = ui.horizontal(|ui| {
                                let label = if is_sel {
                                    RichText::new(&f.name).strong().color(p.accent)
                                } else {
                                    RichText::new(&f.name).color(p.text)
                                };
                                if ui.selectable_label(is_sel, label).clicked() {
                                    picked = Some(f.name.clone());
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui.small_button(neg_label).clicked() {
                                            picked = Some(format!("-{}", f.name));
                                        }
                                        if ui.small_button(pos_label).clicked() {
                                            picked = Some(f.name.clone());
                                        }
                                    },
                                );
                            });
                            if is_sel && scroll_to_selected {
                                ui.scroll_to_rect(row_resp.response.rect, None);
                            }
                        }
                    });
                ui.label(
                    RichText::new(if is_sort {
                        "Enter: ASC · Shift+Enter: DESC · Esc: close"
                    } else {
                        "Enter: Include · Shift+Enter: Exclude · Esc: close"
                    })
                    .size(TextSize::XS)
                    .color(p.text_dim),
                );
            });
        });

    if let Some(tok) = picked {
        replace_last_field_token(target, &tok);
        ac.owner_id = None;
        ac.force_open = false;
        return;
    }

    let (any_pressed, any_down, pointer_pos) = ui.ctx().input(|i| {
        (
            i.pointer.any_pressed(),
            i.pointer.any_down(),
            i.pointer.interact_pos(),
        )
    });
    let in_popup = pointer_pos.is_some_and(|pos| area_resp.response.rect.contains(pos));
    let in_trigger = pointer_pos
        .is_some_and(|pos| resp.rect.contains(pos) || toggle_rect.contains(pos));

    let mut keep_open = resp.has_focus() || ac.force_open || in_popup;
    if any_pressed && !in_popup && !in_trigger && !toggle_clicked {
        keep_open = false;
    }
    if resp.lost_focus() && !in_popup && !ac.force_open && !any_down {
        keep_open = false;
    }

    if !keep_open {
        ac.owner_id = None;
        ac.force_open = false;
    }
}

fn replace_last_field_token(target: &mut String, token: &str) {
    let base_name = token.strip_prefix('-').unwrap_or(token);
    let mut parts: Vec<&str> = target.split(',').collect();
    if !parts.is_empty() {
        parts.pop();
    }
    let mut items: Vec<String> = parts
        .into_iter()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .filter(|s| s.strip_prefix('-').unwrap_or(s) != base_name)
        .map(ToString::to_string)
        .collect();
    items.push(token.to_string());
    *target = format!("{}, ", items.join(", "));
}

/// Type-ahead autocomplete for a rule's `Field` or `Value` input.
#[allow(clippy::too_many_arguments)]
fn show_inline_autocomplete(
    ui: &mut Ui,
    ac_id: Id,
    text: &mut String,
    hint: &str,
    total_w: f32,
    candidates: &[(String, Option<MongoVqbType>)],
    ac: &mut AutocompleteState,
    p: &Palette,
) -> Option<(String, Option<MongoVqbType>)> {
    let has_cands = !candidates.is_empty();
    let spacing = ui.spacing().item_spacing.x;
    let drop_w = if has_cands { 18.0 + spacing } else { 0.0 };
    let edit_w = (total_w - drop_w - 8.0).max(70.0);

    let resp = widgets::clearable_text_edit(ui, text, Some(edit_w), |te| {
        te.id(ac_id.with("edit")).hint_text(hint)
    });

    let mut toggle_clicked = false;
    let mut toggle_rect = resp.rect;
    if has_cands {
        let btn_resp =
            crate::widgets::icon_button_bordered(ui, crate::widgets::Icon::ChevronDown, "Show fields", 20.0);
        toggle_rect = btn_resp.rect;
        if btn_resp.clicked() {
            toggle_clicked = true;
        }
    }

    if resp.changed() || resp.gained_focus() {
        if has_cands {
            ac.owner_id = Some(ac_id);
            ac.selected = 0;
            ac.force_open = false;
        }
    }
    if toggle_clicked {
        if ac.owner_id == Some(ac_id) {
            ac.owner_id = None;
            ac.force_open = false;
        } else {
            ac.owner_id = Some(ac_id);
            ac.selected = 0;
            ac.force_open = true;
        }
    }

    if ac.owner_id != Some(ac_id) || !has_cands {
        return None;
    }

    let q_lower = text.trim().to_ascii_lowercase();
    let mut matches: Vec<&(String, Option<MongoVqbType>)> = if ac.force_open || q_lower.is_empty()
    {
        candidates.iter().collect()
    } else {
        candidates
            .iter()
            .filter(|(label, _)| label.to_ascii_lowercase().contains(&q_lower))
            .collect()
    };
    if !ac.force_open && !q_lower.is_empty() {
        matches.sort_by_key(|(label, _)| !label.to_ascii_lowercase().starts_with(&q_lower));
    }

    if matches.is_empty() {
        return None;
    }

    ac.selected = ac.selected.min(matches.len() - 1);

    let mut scroll_to_selected = resp.changed() || resp.gained_focus() || toggle_clicked;

    if resp.has_focus() {
        let (down, up, enter, esc) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::ArrowDown),
                i.key_pressed(egui::Key::ArrowUp),
                i.key_pressed(egui::Key::Enter),
                i.key_pressed(egui::Key::Escape),
            )
        });
        if esc {
            ac.owner_id = None;
            ac.force_open = false;
            return None;
        }
        if down {
            ac.selected = (ac.selected + 1) % matches.len();
            scroll_to_selected = true;
        } else if up {
            ac.selected = (ac.selected + matches.len() - 1) % matches.len();
            scroll_to_selected = true;
        } else if enter {
            let chosen = matches[ac.selected].clone();
            ac.owner_id = None;
            ac.force_open = false;
            return Some(chosen);
        }
    }

    let popup_pos = pos2(resp.rect.left(), resp.rect.bottom() + 2.0);
    let popup_w = total_w.max(210.0);
    let mut picked: Option<(String, Option<MongoVqbType>)> = None;

    let area_resp = egui::Area::new(ac_id.with("popup"))
        .order(egui::Order::Foreground)
        .fixed_pos(popup_pos)
        .constrain(true)
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(popup_w);
                egui::ScrollArea::vertical()
                    .id_salt(ac_id.with("scroll"))
                    .max_height(180.0)
                    .show(ui, |ui| {
                        for (i, (label, ty)) in matches.iter().enumerate() {
                            let is_sel = i == ac.selected;
                            let row_resp = ui.horizontal(|ui| {
                                let r = ui.selectable_label(is_sel, label);
                                if let Some(t) = ty {
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.label(
                                                RichText::new(vqb_type_label(*t))
                                                    .size(TextSize::XS)
                                                    .color(p.text_dim),
                                            );
                                        },
                                    );
                                }
                                r.clicked()
                            });
                            if is_sel && scroll_to_selected {
                                ui.scroll_to_rect(row_resp.response.rect, None);
                            }
                            if row_resp.inner {
                                picked = Some((label.clone(), *ty));
                            }
                        }
                    });
            });
        });

    if picked.is_some() {
        ac.owner_id = None;
        ac.force_open = false;
        return picked;
    }

    let (any_pressed, any_down, pointer_pos) = ui.ctx().input(|i| {
        (
            i.pointer.any_pressed(),
            i.pointer.any_down(),
            i.pointer.interact_pos(),
        )
    });
    let in_popup = pointer_pos.is_some_and(|pos| area_resp.response.rect.contains(pos));
    let in_trigger = pointer_pos
        .is_some_and(|pos| resp.rect.contains(pos) || toggle_rect.contains(pos));

    let mut keep_open = resp.has_focus() || ac.force_open || in_popup;
    if any_pressed && !in_popup && !in_trigger && !toggle_clicked {
        keep_open = false;
    }
    if resp.lost_focus() && !in_popup && !ac.force_open && !any_down {
        keep_open = false;
    }

    if !keep_open {
        ac.owner_id = None;
        ac.force_open = false;
    }

    None
}

/// Render a group recursively with pill toggles and tree connector lines.
#[allow(clippy::too_many_arguments)]
fn show_group(
    ui: &mut Ui,
    group: &mut MongoVqbGroup,
    is_root: bool,
    id_prefix: &str,
    max_w: f32,
    available_fields: &[MongoVqbField],
    ac: &mut AutocompleteState,
    p: &Palette,
) -> bool {
    let mut remove_self = false;
    let inner_w = if is_root {
        max_w
    } else {
        (max_w - Space::SM * 2.0 - 2.0).max(420.0)
    };

    let frame = if is_root {
        egui::Frame::NONE
    } else {
        egui::Frame::new()
            .fill(p.bg)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(Radius::SM as u8))
            .inner_margin(egui::Margin::same(Space::SM as i8))
    };

    frame.show(ui, |ui| {
        ui.set_width(inner_w);

        // Group header: [Not] [And] [Or]  ...  [+ Rule] [+ Group] [x]
        let header_resp = ui.horizontal(|ui| {
            let not_text = if group.not { "☑ Not" } else { "☐ Not" };
            let not_btn = egui::Button::new(
                RichText::new(not_text)
                    .size(TextSize::SM)
                    .color(if group.not { p.accent_text } else { p.text }),
            )
            .fill(if group.not { p.accent_fill } else { p.control })
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(Radius::SM as u8));
            if ui.add(not_btn).clicked() {
                group.not = !group.not;
            }

            ui.add_space(Space::XS);

            let and_active = !group.is_or;
            let and_btn = egui::Button::new(
                RichText::new("And")
                    .size(TextSize::SM)
                    .strong()
                    .color(if and_active { p.accent_text } else { p.text }),
            )
            .fill(if and_active { p.accent_fill } else { p.control })
            .stroke(Stroke::new(1.0, if and_active { p.accent_fill } else { p.border }))
            .corner_radius(CornerRadius::same(Radius::LG as u8));
            if ui.add(and_btn).clicked() {
                group.is_or = false;
            }

            let or_active = group.is_or;
            let or_btn = egui::Button::new(
                RichText::new("Or")
                    .size(TextSize::SM)
                    .strong()
                    .color(if or_active { p.accent_text } else { p.text }),
            )
            .fill(if or_active { p.accent_fill } else { p.control })
            .stroke(Stroke::new(1.0, if or_active { p.accent_fill } else { p.border }))
            .corner_radius(CornerRadius::same(Radius::LG as u8));
            if ui.add(or_btn).clicked() {
                group.is_or = true;
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !is_root
                    && ui
                        .button(RichText::new("×").color(p.deleted).strong())
                        .on_hover_text("Delete this group")
                        .clicked()
                {
                    remove_self = true;
                }

                let grp_btn = egui::Button::new(
                    RichText::new("+ Group").size(TextSize::SM).color(p.text),
                )
                .fill(Color32::TRANSPARENT);
                if ui.add(grp_btn).on_hover_text("Add nested group").clicked() {
                    group.rules.push(MongoVqbNode::Group(MongoVqbGroup {
                        not: false,
                        is_or: false,
                        rules: vec![MongoVqbNode::Rule(MongoVqbRule::default())],
                    }));
                }

                let rule_btn = egui::Button::new(
                    RichText::new("+ Rule").size(TextSize::SM).color(p.added),
                )
                .fill(Color32::TRANSPARENT);
                if ui.add(rule_btn).on_hover_text("Add condition rule").clicked() {
                    group.rules.push(MongoVqbNode::Rule(MongoVqbRule::default()));
                }
            });
        });

        let header_rect = header_resp.response.rect;
        let trunk_x = header_rect.left() + 14.0;
        let trunk_top_y = header_rect.bottom();
        let child_indent = 28.0;
        let child_max_w = (inner_w - child_indent - ui.spacing().item_spacing.x).max(380.0);

        if !group.rules.is_empty() {
            ui.add_space(Space::XS);
            let mut remove_idx: Option<usize> = None;
            let mut clone_idx: Option<usize> = None;
            let mut child_anchor_ys: Vec<f32> = Vec::with_capacity(group.rules.len());
            let branch_end_x = trunk_x + 14.0;

            for idx in 0..group.rules.len() {
                let child_id = format!("{id_prefix}.{idx}");
                let child_resp = ui.horizontal(|ui| {
                    ui.add_space(child_indent);
                    ui.vertical(|ui| {
                        ui.set_width(child_max_w);
                        match &mut group.rules[idx] {
                            MongoVqbNode::Rule(rule) => {
                                let (del, cln) = show_rule_row(
                                    ui,
                                    rule,
                                    &child_id,
                                    child_max_w,
                                    available_fields,
                                    ac,
                                    p,
                                );
                                if del {
                                    remove_idx = Some(idx);
                                }
                                if cln {
                                    clone_idx = Some(idx);
                                }
                            }
                            MongoVqbNode::Group(sub) => {
                                if show_group(
                                    ui,
                                    sub,
                                    false,
                                    &child_id,
                                    child_max_w,
                                    available_fields,
                                    ac,
                                    p,
                                ) {
                                    remove_idx = Some(idx);
                                }
                            }
                        }
                    });
                });

                let row_rect = child_resp.response.rect;
                let anchor_y = if matches!(group.rules[idx], MongoVqbNode::Rule(_)) {
                    row_rect.center().y
                } else {
                    row_rect.top() + 14.0
                };
                child_anchor_ys.push(anchor_y);
                ui.add_space(Space::XS);
            }

            if let Some(&last_y) = child_anchor_ys.last() {
                let line_stroke = Stroke::new(1.0, p.border);
                let painter = ui.painter();
                painter.line_segment(
                    [pos2(trunk_x, trunk_top_y), pos2(trunk_x, last_y)],
                    line_stroke,
                );
                for y in child_anchor_ys {
                    painter.line_segment(
                        [pos2(trunk_x, y), pos2(branch_end_x, y)],
                        line_stroke,
                    );
                }
            }

            if let Some(idx) = remove_idx {
                group.rules.remove(idx);
            } else if let Some(idx) = clone_idx
                && let Some(cloned) = group.rules.get(idx).cloned()
            {
                group.rules.insert(idx + 1, cloned);
            }
        }
    });

    remove_self
}

/// Render a single rule row with bounded widths (no right_to_left feedback growth).
#[allow(clippy::too_many_arguments)]
fn show_rule_row(
    ui: &mut Ui,
    rule: &mut MongoVqbRule,
    id_prefix: &str,
    max_w: f32,
    available_fields: &[MongoVqbField],
    ac: &mut AutocompleteState,
    p: &Palette,
) -> (bool, bool) {
    let mut remove = false;
    let mut clone = false;

    ui.horizontal(|ui| {
        let spacing = ui.spacing().item_spacing.x;
        let actions_w = 56.0;
        let op_w = 118.0;
        let show_type = !rule.op.has_single_type();
        let type_w = if show_type { 82.0 } else { 0.0 };
        let show_val = rule.op.needs_value();
        let gap_count = 4.0 + if show_type { 1.0 } else { 0.0 };
        let gaps = spacing * gap_count + 8.0;
        let remaining = (max_w - actions_w - op_w - type_w - gaps).max(180.0);

        let (field_w, value_w) = if show_val {
            let fw = (remaining * 0.42).clamp(110.0, 220.0);
            let vw = (remaining - fw - spacing).max(90.0);
            (fw, vw)
        } else {
            (remaining.clamp(140.0, 280.0), 0.0)
        };

        // 1. Field input with type-ahead autocomplete (hidden for TextSearch)
        if rule.op.needs_field() {
            let field_cands: Vec<(String, Option<MongoVqbType>)> = available_fields
                .iter()
                .map(|f| (f.name.clone(), Some(f.ty)))
                .collect();
            if let Some((chosen_field, chosen_ty)) = show_inline_autocomplete(
                ui,
                Id::unique((id_prefix, "field-ac")),
                &mut rule.field,
                "Field",
                field_w,
                &field_cands,
                ac,
                p,
            ) {
                rule.field = chosen_field;
                if let Some(ty) = chosen_ty
                    && !rule.op.is_string_only()
                {
                    rule.value_type = ty;
                }
            }
        } else {
            ui.add_sized(
                vec2(field_w, 22.0),
                egui::Label::new(
                    RichText::new("$text")
                        .size(TextSize::SM)
                        .color(p.text_dim)
                        .italics(),
                ),
            );
        }

        // 2. Operator ComboBox
        let prev_op = rule.op;
        egui::ComboBox::from_id_salt((id_prefix, "op"))
            .width(op_w)
            .selected_text(rule.op.label())
            .show_ui(ui, |ui| {
                for op in ALL_OPS {
                    ui.selectable_value(&mut rule.op, op, op.label());
                }
            });
        if rule.op != prev_op && rule.op.is_string_only() {
            rule.value_type = MongoVqbType::String;
        }

        // 3. Type ComboBox
        if show_type {
            egui::ComboBox::from_id_salt((id_prefix, "type"))
                .width(type_w)
                .selected_text(vqb_type_label(rule.value_type))
                .show_ui(ui, |ui| {
                    for ty in ALL_TYPES {
                        ui.selectable_value(&mut rule.value_type, ty, vqb_type_label(ty));
                    }
                });
        }

        // 4. Type-aware Value editor with sample-value autocomplete
        if show_val {
            if rule.op == MongoVqbOp::HasType {
                if rule.value.trim().is_empty() {
                    rule.value = "string".to_string();
                }
                egui::ComboBox::from_id_salt((id_prefix, "bson-type-val"))
                    .width(value_w)
                    .selected_text(rule.value.as_str())
                    .show_ui(ui, |ui| {
                        for bty in BSON_TYPE_NAMES {
                            if ui.selectable_label(rule.value == bty, bty).clicked() {
                                rule.value = bty.to_string();
                            }
                        }
                    });
            } else {
                let is_bool = rule.value_type == MongoVqbType::Boolean
                    && !matches!(rule.op, MongoVqbOp::In | MongoVqbOp::NotIn);
                if is_bool {
                    let current = if rule.value.eq_ignore_ascii_case("true") || rule.value == "1" {
                        "true"
                    } else {
                        "false"
                    };
                    if rule.value != "true" && rule.value != "false" {
                        rule.value = current.to_string();
                    }
                    egui::ComboBox::from_id_salt((id_prefix, "bool-val"))
                        .width(value_w)
                        .selected_text(current)
                        .show_ui(ui, |ui| {
                            if ui.selectable_label(current == "true", "true").clicked() {
                                rule.value = "true".to_string();
                            }
                            if ui.selectable_label(current == "false", "false").clicked() {
                                rule.value = "false".to_string();
                            }
                        });
                } else {
                    let hint = match rule.op {
                        MongoVqbOp::In | MongoVqbOp::NotIn => "val1, val2, ...",
                        MongoVqbOp::TextSearch => "search terms",
                        MongoVqbOp::Custom => "{ $elemMatch: { ... } }",
                        _ => match rule.value_type {
                            MongoVqbType::Date => "YYYY-MM-DDTHH:MM:SSZ",
                            MongoVqbType::ObjectId => "24-char ObjectId hex",
                            MongoVqbType::Json | MongoVqbType::Any => "{ ... } or literal",
                            _ => "value",
                        },
                    };
                    let val_cands: Vec<(String, Option<MongoVqbType>)> = available_fields
                        .iter()
                        .find(|f| f.name == rule.field)
                        .map(|f| {
                            f.sample_values
                                .iter()
                                .map(|v| (v.clone(), None))
                                .collect()
                        })
                        .unwrap_or_default();

                    let valid = matches!(
                        rule.op,
                        MongoVqbOp::In | MongoVqbOp::NotIn | MongoVqbOp::Custom | MongoVqbOp::Regex
                    ) || rule.value_type.is_valid_value(&rule.value);

                    let prev_visuals = ui.visuals().widgets.inactive.bg_stroke;
                    if !valid {
                        ui.visuals_mut().widgets.inactive.bg_stroke =
                            Stroke::new(1.5, p.deleted);
                    }
                    if let Some((chosen_val, _)) = show_inline_autocomplete(
                        ui,
                        Id::unique((id_prefix, "val-ac")),
                        &mut rule.value,
                        hint,
                        value_w,
                        &val_cands,
                        ac,
                        p,
                    ) {
                        rule.value = chosen_val;
                    }
                    if !valid {
                        ui.visuals_mut().widgets.inactive.bg_stroke = prev_visuals;
                    }
                }
            }
        } else {
            // Keep action buttons aligned when value is hidden
            ui.add_space(value_w.max(0.0));
        }

        // 5. Clone & Delete buttons (placed left-to-right to avoid right_to_left window growth)
        if ui
            .button(RichText::new("⧉").color(p.text_dim))
            .on_hover_text("Clone this rule")
            .clicked()
        {
            clone = true;
        }
        if ui
            .button(RichText::new("×").color(p.deleted).strong())
            .on_hover_text("Delete this rule")
            .clicked()
        {
            remove = true;
        }
    });

    (remove, clone)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable as _;

    fn sample_dialog() -> MongoQueryBuilderDialog {
        MongoQueryBuilderDialog {
            open: true,
            collection: "dustbinCollectionPlanStates".to_string(),
            state: MongoVqbState::default(),
            available_fields: vec![
                MongoVqbField {
                    name: "_id".to_string(),
                    ty: MongoVqbType::ObjectId,
                    sample_values: vec!["6b0d926c8884".to_string()],
                },
                MongoVqbField {
                    name: "collectionPlace".to_string(),
                    ty: MongoVqbType::Json,
                    sample_values: vec![],
                },
                MongoVqbField {
                    name: "collectionPlace.collectionPlaceId".to_string(),
                    ty: MongoVqbType::ObjectId,
                    sample_values: vec!["6b0d926c8884".to_string()],
                },
                MongoVqbField {
                    name: "collectionPlace.name".to_string(),
                    ty: MongoVqbType::String,
                    sample_values: vec!["Main".to_string()],
                },
                MongoVqbField {
                    name: "collectionPlanShortcut".to_string(),
                    ty: MongoVqbType::String,
                    sample_values: vec!["plan1".to_string()],
                },
            ],
            can_reload: false,
            ac: AutocompleteState::default(),
        }
    }

    fn make_harness() -> Harness<'static, (bool, MongoQueryBuilderDialog)> {
        Harness::builder()
            .with_size(egui::vec2(1440.0, 900.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, (inited, dlg): &mut (bool, MongoQueryBuilderDialog)| {
                    if !*inited {
                        crate::fonts::install(ui.ctx());
                        *inited = true;
                    }
                    show(ui.ctx(), dlg);
                },
                (false, sample_dialog()),
            )
    }

    #[test]
    fn vqb_dialog_does_not_grow_over_frames() {
        let mut h = make_harness();

        for _ in 0..5 {
            h.step();
        }
        let w_initial = h
            .ctx
            .memory(|m| m.area_rect(Id::unique("mongo-vqb-dialog")))
            .expect("vqb window rect")
            .width();

        for _ in 0..20 {
            h.step();
        }
        let w_after = h
            .ctx
            .memory(|m| m.area_rect(Id::unique("mongo-vqb-dialog")))
            .expect("vqb window rect")
            .width();

        assert!(
            (w_after - w_initial).abs() < 1.0,
            "VQB window grew from {w_initial} to {w_after}"
        );
    }

    #[test]
    fn vqb_field_autocomplete_click_selects_item() {
        let mut h = make_harness();

        for _ in 0..3 {
            h.step();
        }

        // Click the Field dropdown toggle button "▾" (first one is rule 0 field)
        let toggle = h.get_all_by_label("Show fields").next().expect("field toggle");
        toggle.click();
        for _ in 0..3 {
            h.step();
        }

        // Click "collectionPlace" in the popup
        let item = h.get_by_label("collectionPlace");
        item.click();
        for _ in 0..3 {
            h.step();
        }

        let rule = match &h.state().1.state.root.rules[0] {
            MongoVqbNode::Rule(r) => r,
            _ => panic!("expected rule"),
        };
        assert_eq!(
            rule.field, "collectionPlace",
            "clicking autocomplete item should populate rule.field"
        );
    }

    #[test]
    fn vqb_field_typing_then_click_selects_item() {
        let mut h = make_harness();
        for _ in 0..3 {
            h.step();
        }

        // Focus Field TextEdit (first TextInput) and type "colle" (force_open == false)
        let field_edit = h
            .get_all_by_role(Role::TextInput)
            .next()
            .expect("field text input");
        field_edit.click();
        field_edit.type_text("colle");
        for _ in 0..3 {
            h.step();
        }

        // Click "collectionPlace" in the popup
        let item = h.get_by_label("collectionPlace");
        item.click();
        for _ in 0..3 {
            h.step();
        }

        let rule = match &h.state().1.state.root.rules[0] {
            MongoVqbNode::Rule(r) => r,
            _ => panic!("expected rule"),
        };
        assert_eq!(rule.field, "collectionPlace");
    }

    #[test]
    fn vqb_operator_and_type_comboboxes_select_values() {
        let mut h = make_harness();
        for _ in 0..3 {
            h.step();
        }

        // Change Operator from "equal" to "greater than" (first ComboBox)
        let op_combo = h
            .get_all_by_role(Role::ComboBox)
            .next()
            .expect("op combobox");
        op_combo.click();
        for _ in 0..3 {
            h.step();
        }
        h.get_by_label("not equal").click();
        for _ in 0..3 {
            h.step();
        }

        // Change Type from "String" to "Int32" (second ComboBox)
        let type_combo = h
            .get_all_by_role(Role::ComboBox)
            .nth(1)
            .expect("type combobox");
        type_combo.click();
        for _ in 0..3 {
            h.step();
        }
        h.get_by_label("Int32").click();
        for _ in 0..3 {
            h.step();
        }

        let rule = match &h.state().1.state.root.rules[0] {
            MongoVqbNode::Rule(r) => r,
            _ => panic!("expected rule"),
        };
        assert_eq!(rule.op, MongoVqbOp::NotEqual);
        assert_eq!(rule.value_type, MongoVqbType::Int32);
    }

    #[test]
    fn vqb_projection_autocomplete_click_selects_item() {
        let mut h = make_harness();
        for _ in 0..3 {
            h.step();
        }

        // Click the Projection "▾" button (3rd "▾": rule field, rule value? no, value has 0 or 1, proj, sort)
        let toggles: Vec<_> = h.get_all_by_label("Show fields").collect();
        // rule 0 has field "▾" (index 0), projection has "▾" (index 1), sort has "▾" (index 2)
        toggles[1].click();
        for _ in 0..3 {
            h.step();
        }

        h.get_by_label("collectionPlace").click();
        for _ in 0..3 {
            h.step();
        }

        assert!(
            h.state().1.state.projection.contains("collectionPlace"),
            "projection was: {:?}",
            h.state().1.state.projection
        );
    }

    #[test]
    fn vqb_nested_group_does_not_grow_over_frames() {
        let mut h = make_harness();
        for _ in 0..3 {
            h.step();
        }

        h.get_by_label("+ Group").click();
        for _ in 0..5 {
            h.step();
        }

        let w_initial = h
            .ctx
            .memory(|m| m.area_rect(Id::unique("mongo-vqb-dialog")))
            .expect("vqb window rect")
            .width();

        for _ in 0..20 {
            h.step();
        }
        let w_after = h
            .ctx
            .memory(|m| m.area_rect(Id::unique("mongo-vqb-dialog")))
            .expect("vqb window rect")
            .width();

        assert!(
            (w_after - w_initial).abs() < 1.0,
            "VQB window with nested group grew from {w_initial} to {w_after}"
        );
    }

    #[test]
    fn vqb_dot_notation_suggests_and_selects_subdocument_field() {
        let mut h = make_harness();
        for _ in 0..3 {
            h.step();
        }

        let field_edit = h
            .get_all_by_role(Role::TextInput)
            .next()
            .expect("field text input");
        field_edit.click();
        field_edit.type_text("collectionPlace.");
        for _ in 0..3 {
            h.step();
        }

        h.get_by_label("collectionPlace.collectionPlaceId").click();
        for _ in 0..3 {
            h.step();
        }

        let rule = match &h.state().1.state.root.rules[0] {
            MongoVqbNode::Rule(r) => r,
            _ => panic!("expected rule"),
        };
        assert_eq!(rule.field, "collectionPlace.collectionPlaceId");
        assert_eq!(rule.value_type, MongoVqbType::ObjectId);
    }

    #[test]
    fn vqb_projection_autocomplete_preserves_scroll_position() {
        let mut h = make_harness();
        for i in 0..20 {
            h.state_mut().1.available_fields.push(MongoVqbField {
                name: format!("extraField_{i:02}"),
                ty: MongoVqbType::String,
                sample_values: vec![],
            });
        }
        for _ in 0..3 {
            h.step();
        }

        let toggles: Vec<_> = h.get_all_by_label("Show fields").collect();
        toggles[1].click();
        for _ in 0..3 {
            h.step();
        }

        let ac_id = h
            .state()
            .1
            .ac
            .owner_id
            .expect("projection autocomplete should be open");
        let popup_rect = h
            .ctx
            .memory(|m| m.area_rect(ac_id.with("popup")))
            .expect("popup area rect");

        // Hover over the popup, scroll down, and step several frames to ensure it does not snap back.
        h.input_mut()
            .events
            .push(egui::Event::PointerMoved(popup_rect.center()));
        h.step();
        h.input_mut().events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -600.0),
            modifiers: egui::Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
        });
        for _ in 0..10 {
            h.step();
        }

        let last_item_rect = h.get_by_label("extraField_19").rect();
        assert!(
            popup_rect.contains(last_item_rect.center()),
            "expected last item {last_item_rect:?} to stay scrolled into popup {popup_rect:?}"
        );
    }
}
