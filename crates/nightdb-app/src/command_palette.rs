//! VS Code-style Command Palette (`F1` / `Ctrl+Shift+P`).
use egui::{Align2, Color32, FontId, Frame, Key, Margin, Modifiers, RichText, Sense, Stroke, pos2, vec2};

use crate::sidebar::marked;
use crate::theme::{Palette, Radius, Space, TextSize};
use crate::widgets::{self, Icon};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandAction {
    SelectColorTheme,
    OpenThemeBrowser,
    ToggleThemeMode,
    OpenSettings,
    QuickOpen,
    NewQuery,
    NewConnection,
    NewQueryDesigner,
    ToggleExplorer,
    ToggleObjectsSideBySide,
    ToggleObjectsPanel,
    ToggleTablePanel,
    ToggleBothSidebars,
    ToggleSqlLog,
    ToggleInspector,
    FocusExplorerSearch,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    ReloadActiveTable,
    ReviewActiveChanges,
    CreateDatabase,
    DatabaseSettings,
    CreateTable,
    StorageBreakdown,
    ActivityMonitor,
    MaintenanceTools,
}

#[derive(Clone, Copy)]
pub struct CommandDef {
    pub action: CommandAction,
    pub label: &'static str,
    pub shortcut: &'static str,
    pub requires_active_table: bool,
}

const COMMANDS: &[CommandDef] = &[
    CommandDef {
        action: CommandAction::SelectColorTheme,
        label: "Preferences: Color Theme",
        shortcut: "Ctrl+K Ctrl+T",
        requires_active_table: false,
    },
    CommandDef {
        action: CommandAction::OpenThemeBrowser,
        label: "Preferences: Browse Color Themes (Marketplace)",
        shortcut: "",
        requires_active_table: false,
    },
    CommandDef {
        action: CommandAction::ToggleThemeMode,
        label: "Preferences: Cycle Light / Dark / System Theme",
        shortcut: "",
        requires_active_table: false,
    },
    CommandDef {
        action: CommandAction::OpenSettings,
        label: "Preferences: Open Settings",
        shortcut: "",
        requires_active_table: false,
    },
    CommandDef {
        action: CommandAction::QuickOpen,
        label: "Go to Table, View or Column…",
        shortcut: "Ctrl+P",
        requires_active_table: false,
    },
    CommandDef {
        action: CommandAction::NewQuery,
        label: "File: New SQL Query",
        shortcut: "Ctrl+T",
        requires_active_table: false,
    },
    CommandDef {
        action: CommandAction::NewConnection,
        label: "File: New Connection",
        shortcut: "Ctrl+N",
        requires_active_table: false,
    },
    CommandDef {
        action: CommandAction::NewQueryDesigner,
        label: "File: Visual Query Designer",
        shortcut: "",
        requires_active_table: false,
    },
    CommandDef {
        action: CommandAction::CreateDatabase,
        label: "Database: Create Database…",
        shortcut: "",
        requires_active_table: false,
    },
    CommandDef {
        action: CommandAction::DatabaseSettings,
        label: "Database: Settings & Properties…",
        shortcut: "",
        requires_active_table: false,
    },
    CommandDef {
        action: CommandAction::CreateTable,
        label: "Database: Create Table…",
        shortcut: "",
        requires_active_table: false,
    },
    CommandDef {
        action: CommandAction::StorageBreakdown,
        label: "Database: Storage & Table Sizes…",
        shortcut: "",
        requires_active_table: false,
    },
    CommandDef {
        action: CommandAction::ActivityMonitor,
        label: "Database: Activity Monitor / Process List…",
        shortcut: "",
        requires_active_table: false,
    },
    CommandDef {
        action: CommandAction::MaintenanceTools,
        label: "Database: Maintenance & Optimization…",
        shortcut: "",
        requires_active_table: false,
    },
    CommandDef {
        action: CommandAction::ToggleExplorer,
        label: "View: Toggle Explorer / Connections Sidebar",
        shortcut: "Ctrl+1",
        requires_active_table: false,
    },
    CommandDef {
        action: CommandAction::ToggleObjectsSideBySide,
        label: "View: Pin Tables/Objects to Side Panel 2",
        shortcut: "",
        requires_active_table: false,
    },
    CommandDef {
        action: CommandAction::ToggleObjectsPanel,
        label: "View: Toggle Tables/Objects Side Panel",
        shortcut: "Ctrl+3",
        requires_active_table: false,
    },
    CommandDef {
        action: CommandAction::ToggleTablePanel,
        label: "View: Toggle Table Panel",
        shortcut: "Ctrl+2",
        requires_active_table: false,
    },
    CommandDef {
        action: CommandAction::ToggleBothSidebars,
        label: "View: Toggle All Sidebars",
        shortcut: "Ctrl+B",
        requires_active_table: false,
    },
    CommandDef {
        action: CommandAction::ToggleSqlLog,
        label: "View: Toggle Query Log",
        shortcut: "",
        requires_active_table: false,
    },
    CommandDef {
        action: CommandAction::ToggleInspector,
        label: "View: Toggle Cell Inspector",
        shortcut: "F4",
        requires_active_table: false,
    },
    CommandDef {
        action: CommandAction::FocusExplorerSearch,
        label: "View: Focus Explorer Search",
        shortcut: "Ctrl+Shift+F",
        requires_active_table: false,
    },
    CommandDef {
        action: CommandAction::ZoomIn,
        label: "View: Zoom In",
        shortcut: "Ctrl+Wheel Up",
        requires_active_table: false,
    },
    CommandDef {
        action: CommandAction::ZoomOut,
        label: "View: Zoom Out",
        shortcut: "Ctrl+Wheel Down",
        requires_active_table: false,
    },
    CommandDef {
        action: CommandAction::ZoomReset,
        label: "View: Reset Zoom",
        shortcut: "",
        requires_active_table: false,
    },
    CommandDef {
        action: CommandAction::ReloadActiveTable,
        label: "Table: Reload Active Table",
        shortcut: "F5",
        requires_active_table: true,
    },
    CommandDef {
        action: CommandAction::ReviewActiveChanges,
        label: "Table: Review & Commit Changes",
        shortcut: "Ctrl+S",
        requires_active_table: true,
    },
];

pub struct CommandPalette {
    pub query: String,
    pub selected: usize,
    pub just_opened: bool,
}

impl Default for CommandPalette {
    fn default() -> Self {
        Self {
            query: String::new(),
            selected: 0,
            just_opened: true,
        }
    }
}

pub enum PaletteResult {
    Close,
    Run(CommandAction),
}

struct MatchedCommand {
    def: &'static CommandDef,
    score: i32,
    marks: Vec<usize>,
}

/// Case-insensitive fuzzy subsequence match returning `(score, char_indices)`.
pub(crate) fn fuzzy_match(text: &str, query: &str) -> Option<(i32, Vec<usize>)> {
    let q = query.trim().strip_prefix('>').unwrap_or(query.trim()).trim();
    if q.is_empty() {
        return Some((0, Vec::new()));
    }
    let text_chars: Vec<char> = text.chars().collect();
    let text_lower: Vec<char> = text_chars.iter().flat_map(|c| c.to_lowercase()).collect();
    let query_lower: Vec<char> = q.chars().flat_map(|c| c.to_lowercase()).collect();

    // Fast path: contiguous substring match gets a large bonus.
    let text_str_lower: String = text_lower.iter().collect();
    let query_str_lower: String = query_lower.iter().collect();
    if let Some(byte_pos) = text_str_lower.find(&query_str_lower) {
        let start = text_str_lower[..byte_pos].chars().count();
        let marks: Vec<usize> = (start..start + query_lower.len()).collect();
        let boundary_bonus = if start == 0
            || matches!(
                text_chars.get(start.wrapping_sub(1)),
                Some(' ' | ':' | '/' | '-' | '_' | '(')
            ) {
            50
        } else {
            0
        };
        return Some((200 + boundary_bonus - start as i32, marks));
    }

    // Fallback: ordered subsequence match.
    let mut marks = Vec::with_capacity(query_lower.len());
    let mut qi = 0;
    let mut score = 0i32;
    let mut prev_match: Option<usize> = None;
    for (ti, &tc) in text_lower.iter().enumerate() {
        if qi < query_lower.len() && tc == query_lower[qi] {
            marks.push(ti);
            score += 10;
            if prev_match == Some(ti.wrapping_sub(1)) {
                score += 15;
            }
            if ti == 0
                || matches!(
                    text_chars.get(ti.wrapping_sub(1)),
                    Some(' ' | ':' | '/' | '-' | '_' | '(')
                )
            {
                score += 12;
            }
            prev_match = Some(ti);
            qi += 1;
        }
    }
    if qi == query_lower.len() {
        Some((score, marks))
    } else {
        None
    }
}

fn filter_commands(query: &str, has_active_table: bool) -> Vec<MatchedCommand> {
    let mut out: Vec<MatchedCommand> = COMMANDS
        .iter()
        .filter(|c| !c.requires_active_table || has_active_table)
        .filter_map(|def| {
            fuzzy_match(def.label, query).map(|(score, marks)| MatchedCommand { def, score, marks })
        })
        .collect();
    if !query.trim().strip_prefix('>').unwrap_or(query.trim()).trim().is_empty() {
        out.sort_by(|a, b| b.score.cmp(&a.score));
    }
    out
}

pub fn show(
    ctx: &egui::Context,
    state: &mut CommandPalette,
    has_active_table: bool,
) -> Option<PaletteResult> {
    let matches = filter_commands(&state.query, has_active_table);
    let count = matches.len();

    let (esc, up, down, enter) = ctx.input_mut(|i| {
        (
            i.consume_key(Modifiers::NONE, Key::Escape),
            i.consume_key(Modifiers::NONE, Key::ArrowUp),
            i.consume_key(Modifiers::NONE, Key::ArrowDown),
            i.consume_key(Modifiers::NONE, Key::Enter),
        )
    });
    if esc {
        return Some(PaletteResult::Close);
    }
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
        state.selected = state.selected.min(count - 1);
    } else {
        state.selected = 0;
    }

    let screen = ctx.content_rect();
    let mut result = None;

    // Transparent click-outside catcher behind the palette.
    egui::Area::new(egui::Id::unique("command-palette-backdrop"))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let r = ui.allocate_response(screen.size(), Sense::click());
            if r.clicked() {
                result = Some(PaletteResult::Close);
            }
        });

    let width = 560.0_f32.min((screen.width() - 32.0).max(280.0));
    egui::Area::new(egui::Id::unique("command-palette-popup"))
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

                    let input = ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(">")
                                .font(FontId::monospace(TextSize::MD))
                                .color(p.accent),
                        );
                        widgets::clearable_text_edit(
                            ui,
                            &mut state.query,
                            Some(f32::INFINITY),
                            |te| te.hint_text("Type the name of a command to run…"),
                        )
                    }).inner;

                    if state.just_opened {
                        input.request_focus();
                        state.just_opened = false;
                    } else if !input.has_focus() {
                        input.request_focus();
                    }
                    if input.changed() {
                        state.selected = 0;
                    }

                    ui.add_space(2.0);
                    if matches.is_empty() {
                        ui.horizontal(|ui| {
                            ui.add_space(Space::SM);
                            ui.label(
                                RichText::new("No matching commands")
                                    .size(TextSize::SM)
                                    .color(p.text_dim),
                            );
                        });
                        return;
                    }

                    egui::ScrollArea::vertical()
                        .max_height(340.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            for (i, item) in matches.iter().enumerate() {
                                let (rect, response) = ui.allocate_exact_size(
                                    vec2(ui.available_width(), 26.0),
                                    Sense::click(),
                                );
                                response.widget_info(|| {
                                    egui::WidgetInfo::labeled(
                                        egui::Role::Button,
                                        true,
                                        item.def.label,
                                    )
                                });
                                if i == state.selected {
                                    ui.painter().rect_filled(rect, Radius::MD, p.selected);
                                    if up || down || input.changed() {
                                        ui.scroll_to_rect(rect, None);
                                    }
                                } else if response.hovered() {
                                    ui.painter().rect_filled(rect, Radius::MD, p.hover);
                                }

                                let shortcut_w = if item.def.shortcut.is_empty() {
                                    0.0
                                } else {
                                    let galley = ui.painter().layout_no_wrap(
                                        item.def.shortcut.to_owned(),
                                        FontId::proportional(TextSize::XS),
                                        p.text_dim,
                                    );
                                    let pill_w = galley.size().x + 12.0;
                                    let pill_rect = egui::Rect::from_center_size(
                                        pos2(rect.right() - 8.0 - pill_w / 2.0, rect.center().y),
                                        vec2(pill_w, 18.0),
                                    );
                                    ui.painter().rect(
                                        pill_rect,
                                        Radius::SM,
                                        p.bg,
                                        Stroke::new(1.0, p.border),
                                        egui::StrokeKind::Inside,
                                    );
                                    ui.painter().galley(
                                        pos2(
                                            pill_rect.center().x - galley.size().x / 2.0,
                                            pill_rect.center().y - galley.size().y / 2.0,
                                        ),
                                        galley,
                                        p.text_dim,
                                    );
                                    pill_w + 14.0
                                };

                                let icon_rect = egui::Rect::from_center_size(
                                    pos2(rect.left() + 13.0, rect.center().y),
                                    vec2(12.0, 12.0),
                                );
                                let icon = match item.def.action {
                                    CommandAction::SelectColorTheme
                                    | CommandAction::OpenThemeBrowser
                                    | CommandAction::ToggleThemeMode => Icon::Theme,
                                    CommandAction::OpenSettings => Icon::Settings,
                                    CommandAction::QuickOpen => Icon::Search,
                                    CommandAction::NewQuery | CommandAction::NewQueryDesigner => {
                                        Icon::Sql
                                    }
                                    CommandAction::NewConnection => Icon::Plus,
                                    CommandAction::ToggleSqlLog => Icon::Terminal,
                                    CommandAction::ToggleInspector => Icon::Info,
                                    _ => Icon::ChevronRight,
                                };
                                widgets::paint_icon(
                                    ui.painter(),
                                    icon_rect,
                                    icon,
                                    if i == state.selected { p.accent } else { p.text_dim },
                                );

                                let painter = ui.painter().with_clip_rect(egui::Rect::from_min_max(
                                    rect.min,
                                    pos2(rect.right() - shortcut_w - Space::XS, rect.bottom()),
                                ));
                                let label_job = marked(
                                    item.def.label,
                                    &item.marks,
                                    FontId::proportional(TextSize::MD),
                                    &p,
                                );
                                let galley = painter.layout_job(label_job);
                                painter.galley(
                                    pos2(rect.left() + 28.0, rect.center().y - galley.size().y / 2.0),
                                    galley,
                                    p.text,
                                );

                                if response.clicked() || (enter && i == state.selected) {
                                    result = Some(PaletteResult::Run(item.def.action));
                                }
                            }
                        });

                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "{} command{}",
                                matches.len(),
                                if matches.len() == 1 { "" } else { "s" }
                            ))
                            .size(TextSize::XS)
                            .color(p.text_dim),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new("↑ ↓ choose · Enter run · Esc close")
                                    .size(TextSize::XS)
                                    .color(p.text_dim),
                            );
                        });
                    });
                });
        });

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_match_finds_color_theme_command() {
        let matches = filter_commands("color theme", false);
        assert!(!matches.is_empty());
        assert_eq!(matches[0].def.action, CommandAction::SelectColorTheme);
    }

    #[test]
    fn table_commands_hidden_without_active_table() {
        let without = filter_commands("Reload Active", false);
        assert!(without.is_empty());
        let with = filter_commands("Reload Active", true);
        assert_eq!(with.len(), 1);
        assert_eq!(with[0].def.action, CommandAction::ReloadActiveTable);
    }
}
