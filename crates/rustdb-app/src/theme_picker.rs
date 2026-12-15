//! VS Code-style Select Color Theme quick pick (`Ctrl+K Ctrl+T` / `Ctrl+K T`).
use egui::{Align2, Color32, FontId, Frame, Key, Margin, Modifiers, RichText, Sense, Stroke, pos2, vec2};

use crate::command_palette::fuzzy_match;
use crate::sidebar::marked;
use crate::theme::{Palette, Radius, Space, TextSize};
use crate::theme_store::InstalledThemeItem;
use crate::vscode_theme::ThemeKind;
use crate::widgets::{self, Icon};

pub struct ThemePicker {
    pub query: String,
    pub selected: usize,
    pub active_id: String,
    pub previewed_id: Option<String>,
    pub just_opened: bool,
}

impl ThemePicker {
    pub fn open(installed: &[InstalledThemeItem], active_id: String) -> Self {
        let items = ordered_filtered_indices(installed, "");
        let selected = items
            .iter()
            .position(|m| installed[m.index].id == active_id)
            .unwrap_or(0);
        Self {
            query: String::new(),
            selected,
            active_id: active_id.clone(),
            previewed_id: Some(active_id),
            just_opened: true,
        }
    }
}

pub enum ThemePickerAction {
    Preview(usize),
    Confirm(usize),
    Cancel,
    OpenMarketplace,
}

struct MatchedTheme {
    index: usize,
    kind: ThemeKind,
    score: i32,
    marks: Vec<usize>,
}

fn ordered_filtered_indices(installed: &[InstalledThemeItem], query: &str) -> Vec<MatchedTheme> {
    let mut light = Vec::new();
    let mut dark = Vec::new();

    for (index, item) in installed.iter().enumerate() {
        let Some((score, marks)) = fuzzy_match(&item.name, query) else {
            continue;
        };
        let entry = MatchedTheme {
            index,
            kind: item.kind,
            score,
            marks,
        };
        match item.kind {
            ThemeKind::Light => light.push(entry),
            ThemeKind::Dark => dark.push(entry),
        }
    }

    let sort_group = |group: &mut Vec<MatchedTheme>| {
        if query.trim().is_empty() {
            group.sort_by(|a, b| {
                installed[a.index]
                    .name
                    .to_lowercase()
                    .cmp(&installed[b.index].name.to_lowercase())
            });
        } else {
            group.sort_by(|a, b| {
                b.score.cmp(&a.score).then_with(|| {
                    installed[a.index]
                        .name
                        .to_lowercase()
                        .cmp(&installed[b.index].name.to_lowercase())
                })
            });
        }
    };

    sort_group(&mut light);
    sort_group(&mut dark);

    light.extend(dark);
    light
}

pub fn show(
    ctx: &egui::Context,
    state: &mut ThemePicker,
    installed: &[InstalledThemeItem],
) -> Option<ThemePickerAction> {
    let matches = ordered_filtered_indices(installed, &state.query);
    let count = matches.len();

    let (esc, up, down, page_up, page_down, enter) = ctx.input_mut(|i| {
        (
            i.consume_key(Modifiers::NONE, Key::Escape),
            i.consume_key(Modifiers::NONE, Key::ArrowUp),
            i.consume_key(Modifiers::NONE, Key::ArrowDown),
            i.consume_key(Modifiers::NONE, Key::PageUp),
            i.consume_key(Modifiers::NONE, Key::PageDown),
            i.consume_key(Modifiers::NONE, Key::Enter),
        )
    });

    if esc {
        return Some(ThemePickerAction::Cancel);
    }

    let prev_selected = state.selected;
    if count > 0 {
        if down {
            state.selected = (state.selected + 1) % count;
        }
        if up {
            state.selected = if state.selected == 0 {
                count - 1
            } else {
                state.selected - 1
            };
        }
        if page_down {
            state.selected = (state.selected + 8).min(count - 1);
        }
        if page_up {
            state.selected = state.selected.saturating_sub(8);
        }
        state.selected = state.selected.min(count - 1);
    } else {
        state.selected = 0;
    }

    let screen = ctx.content_rect();
    let mut action = None;

    // Click outside cancels and reverts live preview.
    egui::Area::new(egui::Id::unique("theme-picker-backdrop"))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let r = ui.allocate_response(screen.size(), Sense::click());
            if r.clicked() {
                action = Some(ThemePickerAction::Cancel);
            }
        });

    let width = 560.0_f32.min((screen.width() - 32.0).max(280.0));
    let mut query_changed = false;
    let moved_by_key = up || down || page_up || page_down || state.selected != prev_selected;

    egui::Area::new(egui::Id::unique("theme-picker-popup"))
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_TOP, vec2(0.0, 38.0))
        .show(ctx, |ui| {
            let p = Palette::of(ui);
            Frame::new()
                .fill(p.raised)
                .stroke(Stroke::new(1.0, p.border))
                .corner_radius(Radius::LG)
                .inner_margin(Margin::same(8))
                .shadow(egui::Shadow {
                    offset: [0, 8],
                    blur: 24,
                    spread: 0,
                    color: Color32::from_black_alpha(110),
                })
                .show(ui, |ui| {
                    ui.set_width(width);
                    ui.spacing_mut().item_spacing.y = Space::XS;

                    let input = ui
                        .horizontal(|ui| {
                            let te = widgets::clearable_text_edit(
                                ui,
                                &mut state.query,
                                Some((ui.available_width() - 30.0).max(120.0)),
                                |te| te.hint_text("Select Color Theme (Up/Down to preview)"),
                            );
                            if widgets::icon_button(ui, Icon::Settings, "Browse Color Themes")
                                .clicked()
                            {
                                action = Some(ThemePickerAction::OpenMarketplace);
                            }
                            te
                        })
                        .inner;

                    if state.just_opened {
                        input.request_focus();
                        state.just_opened = false;
                    } else if !input.has_focus() {
                        input.request_focus();
                    }
                    if input.changed() {
                        state.selected = 0;
                        query_changed = true;
                    }

                    ui.add_space(2.0);
                    if matches.is_empty() {
                        ui.horizontal(|ui| {
                            ui.add_space(Space::SM);
                            ui.label(
                                RichText::new("No matching themes")
                                    .size(TextSize::SM)
                                    .color(p.text_dim),
                            );
                        });
                        return;
                    }

                    let first_dark_pos = matches.iter().position(|m| m.kind == ThemeKind::Dark);
                    let first_light_pos = matches.iter().position(|m| m.kind == ThemeKind::Light);

                    egui::ScrollArea::vertical()
                        .max_height(380.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            for (i, m) in matches.iter().enumerate() {
                                if first_dark_pos == Some(i) && first_light_pos.is_some() {
                                    let sep_y = ui.cursor().top() + 2.0;
                                    ui.add_space(5.0);
                                    ui.painter().line_segment(
                                        [
                                            pos2(ui.available_rect_before_wrap().left(), sep_y),
                                            pos2(ui.available_rect_before_wrap().right(), sep_y),
                                        ],
                                        Stroke::new(1.0, p.border),
                                    );
                                }

                                let item = &installed[m.index];
                                let (rect, response) = ui.allocate_exact_size(
                                    vec2(ui.available_width(), 26.0),
                                    Sense::click(),
                                );
                                response.widget_info(|| {
                                    egui::WidgetInfo::labeled(
                                        egui::Role::Button,
                                        true,
                                        &item.name,
                                    )
                                });

                                let is_selected = i == state.selected;
                                if is_selected {
                                    ui.painter().rect_filled(rect, Radius::MD, p.selected);
                                    if moved_by_key || query_changed || state.just_opened {
                                        ui.scroll_to_rect(rect, None);
                                    }
                                } else if response.hovered() {
                                    ui.painter().rect_filled(rect, Radius::MD, p.hover);
                                }

                                // Group label on the right of the first row of each group (VS Code style).
                                let group_label = if first_light_pos == Some(i) {
                                    Some("light themes")
                                } else if first_dark_pos == Some(i) {
                                    Some("dark themes")
                                } else {
                                    None
                                };
                                let mut right_limit = rect.right() - 8.0;
                                if let Some(lbl) = group_label {
                                    let galley = ui.painter().layout_no_wrap(
                                        lbl.to_owned(),
                                        FontId::proportional(TextSize::XS),
                                        p.text_dim,
                                    );
                                    let x = right_limit - galley.size().x;
                                    ui.painter().galley(
                                        pos2(x, rect.center().y - galley.size().y / 2.0),
                                        galley,
                                        p.text_dim,
                                    );
                                    right_limit = x - Space::SM;
                                }

                                // Active checkmark on the left for the currently saved theme.
                                if item.id == state.active_id {
                                    let check_rect = egui::Rect::from_center_size(
                                        pos2(rect.left() + 12.0, rect.center().y),
                                        vec2(12.0, 12.0),
                                    );
                                    widgets::paint_icon(
                                        ui.painter(),
                                        check_rect,
                                        Icon::Check,
                                        p.accent,
                                    );
                                }

                                let painter = ui.painter().with_clip_rect(egui::Rect::from_min_max(
                                    rect.min,
                                    pos2(right_limit, rect.bottom()),
                                ));
                                let label_job = marked(
                                    &item.name,
                                    &m.marks,
                                    FontId::proportional(TextSize::MD),
                                    &p,
                                );
                                let galley = painter.layout_job(label_job);
                                painter.galley(
                                    pos2(rect.left() + 26.0, rect.center().y - galley.size().y / 2.0),
                                    galley,
                                    p.text,
                                );

                                if response.clicked() || (enter && is_selected) {
                                    action = Some(ThemePickerAction::Confirm(m.index));
                                }
                            }
                        });

                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "{} theme{}",
                                matches.len(),
                                if matches.len() == 1 { "" } else { "s" }
                            ))
                            .size(TextSize::XS)
                            .color(p.text_dim),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new("↑ ↓ preview · Enter select · Esc cancel")
                                    .size(TextSize::XS)
                                    .color(p.text_dim),
                            );
                        });
                    });
                });
        });

    // Trigger live preview when selection changes via keyboard or filter.
    if action.is_none()
        && let Some(m) = matches.get(state.selected)
    {
        let target_id = &installed[m.index].id;
        if state.previewed_id.as_deref() != Some(target_id.as_str()) {
            state.previewed_id = Some(target_id.clone());
            action = Some(ThemePickerAction::Preview(m.index));
        }
    }

    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{DARK, LIGHT};
    use crate::vscode_theme::ThemeSource;
    use syntect::highlighting::Theme as SyntectTheme;

    fn sample_themes() -> Vec<InstalledThemeItem> {
        vec![
            InstalledThemeItem {
                id: "builtin:dark".into(),
                name: "NightGit Dark".into(),
                kind: ThemeKind::Dark,
                source: ThemeSource::Builtin,
                pack_dir_name: None,
                palette: DARK,
                syntect_theme: SyntectTheme::default(),
            },
            InstalledThemeItem {
                id: "builtin:light".into(),
                name: "NightGit Light".into(),
                kind: ThemeKind::Light,
                source: ThemeSource::Builtin,
                pack_dir_name: None,
                palette: LIGHT,
                syntect_theme: SyntectTheme::default(),
            },
            InstalledThemeItem {
                id: "vsx:dracula".into(),
                name: "Dracula".into(),
                kind: ThemeKind::Dark,
                source: ThemeSource::Local,
                pack_dir_name: None,
                palette: DARK,
                syntect_theme: SyntectTheme::default(),
            },
        ]
    }

    #[test]
    fn groups_light_before_dark_alphabetically() {
        let installed = sample_themes();
        let ordered = ordered_filtered_indices(&installed, "");
        let names: Vec<&str> = ordered.iter().map(|m| installed[m.index].name.as_str()).collect();
        assert_eq!(names, vec!["NightGit Light", "Dracula", "NightGit Dark"]);
    }

    #[test]
    fn open_selects_active_theme() {
        let installed = sample_themes();
        let picker = ThemePicker::open(&installed, "vsx:dracula".into());
        assert_eq!(picker.selected, 1);
    }
}
