//! Visual Query Builder modal dialog for MongoDB queries (NoSQLBooster-inspired).

use egui::{Color32, CornerRadius, Id, RichText, Stroke, Ui, pos2, vec2};
use rustdb_core::mongo::{
    MongoVqbGroup, MongoVqbNode, MongoVqbOp, MongoVqbRule, MongoVqbState, MongoVqbType,
};

use crate::theme::{Palette, Radius, Space, TextSize};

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
                    let label_w = 68.0;
                    let drop_w = if has_fields { 22.0 } else { 0.0 };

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
                        let input_w = (tree_inner_w - label_w - drop_w - 20.0).max(200.0);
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
                        let skip_limit_w = 216.0;
                        let sort_w = (tree_inner_w - label_w - drop_w - skip_limit_w - 28.0)
                            .max(160.0);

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
                        edit_opt_u64(ui, &mut dlg.state.skip, "0", 60.0);

                        ui.add_space(Space::XS);
                        ui.label(
                            RichText::new("Limit")
                                .size(TextSize::SM)
                                .strong()
                                .color(p.text),
                        );
                        edit_opt_u64(ui, &mut dlg.state.limit, "100", 60.0);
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
    let resp = ui.add(
        egui::TextEdit::singleline(&mut buf)
            .hint_text(hint)
            .desired_width(width),
    );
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
    let resp = ui.add(
        egui::TextEdit::singleline(target)
            .id(ac_id.with("edit"))
            .hint_text(hint)
            .desired_width(input_w),
    );

    let mut toggle_clicked = false;
    if !fields.is_empty()
        && ui
            .add_sized(vec2(20.0, 22.0), egui::Button::new("▾"))
            .on_hover_text("Show fields")
            .clicked()
    {
        toggle_clicked = true;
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

    let matches: Vec<&MongoVqbField> = fields
        .iter()
        .filter(|f| q_lower.is_empty() || f.name.to_ascii_lowercase().contains(&q_lower))
        .collect();

    if matches.is_empty() {
        return;
    }

    let idx = ac.selected.min(matches.len() - 1);
    ac.selected = idx;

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
        } else if up {
            ac.selected = (ac.selected + matches.len() - 1) % matches.len();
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
    let mut keep_open = resp.has_focus() || ac.force_open;
    let mut picked: Option<String> = None;

    let area_resp = egui::Area::new(ac_id.with("popup"))
        .order(egui::Order::Tooltip)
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
                            if is_sel {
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

    if ui.input(|i| i.pointer.any_pressed())
        && !resp.hovered()
        && !area_resp.response.hovered()
        && !toggle_clicked
    {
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
    let drop_w = if has_cands { 20.0 } else { 0.0 };
    let edit_w = (total_w - drop_w - if has_cands { 2.0 } else { 0.0 }).max(70.0);

    let resp = ui.add(
        egui::TextEdit::singleline(text)
            .id(ac_id.with("edit"))
            .hint_text(hint)
            .desired_width(edit_w),
    );

    let mut toggle_clicked = false;
    if has_cands
        && ui
            .add_sized(vec2(18.0, 22.0), egui::Button::new("▾"))
            .clicked()
    {
        toggle_clicked = true;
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
    let matches: Vec<&(String, Option<MongoVqbType>)> = if ac.force_open || q_lower.is_empty() {
        candidates.iter().collect()
    } else {
        candidates
            .iter()
            .filter(|(label, _)| label.to_ascii_lowercase().contains(&q_lower))
            .collect()
    };

    if matches.is_empty() {
        return None;
    }

    ac.selected = ac.selected.min(matches.len() - 1);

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
        } else if up {
            ac.selected = (ac.selected + matches.len() - 1) % matches.len();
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
    let mut keep_open = resp.has_focus() || ac.force_open;

    let area_resp = egui::Area::new(ac_id.with("popup"))
        .order(egui::Order::Tooltip)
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
                            if is_sel {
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

    if ui.input(|i| i.pointer.any_pressed())
        && !resp.hovered()
        && !area_resp.response.hovered()
        && !toggle_clicked
    {
        keep_open = false;
    }

    if !keep_open {
        ac.owner_id = None;
        ac.force_open = false;
    }

    None
}

/// Render a group recursively with NoSQLBooster-style pill toggles and tree connector lines.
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
        let child_max_w = (inner_w - child_indent).max(380.0);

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
        let actions_w = 56.0;
        let op_w = 118.0;
        let show_type = !rule.op.has_single_type();
        let type_w = if show_type { 82.0 } else { 0.0 };
        let show_val = rule.op.needs_value();
        let gaps = 32.0;
        let remaining = (max_w - actions_w - op_w - type_w - gaps).max(180.0);

        let (field_w, value_w) = if show_val {
            let fw = (remaining * 0.42).clamp(120.0, 220.0);
            let vw = (remaining - fw - 8.0).max(100.0);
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
