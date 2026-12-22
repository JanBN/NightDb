//! The settings dialog, laid out like the one of Total Commander: a tree of
//! pages on the left, the page on the right, OK / Cancel / Apply below.
//! Nothing is used before OK or Apply.

use egui::{
    Align, Align2, FontFamily, FontId, Frame, Id, Layout, RichText, Sense, Stroke, StrokeKind, Ui,
    pos2, vec2,
};
use nightdb_core::mcp::McpApprovalPolicy;

use crate::NightDbApp;
use crate::fonts::{self, Appearance, FontChoice, semibold};
use crate::mcp_view::McpUiAction;
use crate::settings::{AppSettings, ConnectionSortBy};
use crate::theme::{Palette, Radius, Space, TextSize, ThemeMode};
use crate::theme_store::InstalledThemeItem;
use crate::vscode_theme::ThemeKind;
use crate::widgets::Pointer as _;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Page {
    #[default]
    Layout,
    Display,
    Font,
    Color,
    Grid,
    Editor,
    Mongo,
    Connections,
    Mcp,
}

/// Pages in the order of the tree, with their depth in it.
const PAGES: [(Page, usize, &str); 9] = [
    (Page::Layout, 0, "Layout"),
    (Page::Display, 0, "Display"),
    (Page::Font, 1, "Font"),
    (Page::Color, 1, "Color"),
    (Page::Grid, 0, "Data grid"),
    (Page::Editor, 0, "Editor"),
    (Page::Mongo, 0, "MongoDB"),
    (Page::Connections, 0, "Connections"),
    (Page::Mcp, 0, "MCP server"),
];

/// What the dialog changes.
#[derive(Clone, PartialEq)]
struct Draft {
    settings: AppSettings,
    show_sidebar: bool,
    show_table_panel: bool,
    show_sql_log: bool,
    objects_side: bool,
    inspector: bool,
    mcp_port: String,
}

impl Draft {
    fn of(app: &NightDbApp) -> Self {
        Draft {
            settings: app.settings.clone(),
            show_sidebar: app.show_sidebar,
            show_table_panel: app.show_table_panel,
            show_sql_log: app.show_sql_log,
            objects_side: app.sidebar_objects_side,
            inspector: app.inspector.open,
            mcp_port: app.settings.mcp_port.to_string(),
        }
    }

    fn port(&self) -> Option<u16> {
        self.mcp_port.trim().parse().ok().filter(|p| *p >= 1024)
    }
}

#[derive(Default)]
pub struct SettingsModal {
    pub open: bool,
    pub open_organizer: bool,
    page: Page,
    draft: Option<Draft>,
    /// Draft as it was when opened or last applied; tells what was changed.
    base: Option<Draft>,
    /// Font choices the preview families are loaded for.
    previewed: Option<[FontChoice; 3]>,
}

impl SettingsModal {
    /// Keeps a zoom chosen with the wheel while the dialog is open.
    pub fn set_ui_scale(&mut self, scale: f32) {
        for draft in [&mut self.draft, &mut self.base].into_iter().flatten() {
            draft.settings.ui_scale = scale;
        }
    }
}

/// What a button on a page asks for besides applying the settings.
enum Then {
    Themes,
    Organizer,
}

/// A bordered box with a title, the building block of every page.
fn group(ui: &mut Ui, title: &str, content: impl FnOnce(&mut Ui)) {
    let p = Palette::of(ui);
    ui.label(
        RichText::new(title)
            .font(semibold(TextSize::SM))
            .color(p.text_dim),
    );
    Frame::new()
        .fill(p.panel_bg)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(Radius::MD)
        .inner_margin(10)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            content(ui);
        });
    ui.add_space(Space::MD);
}

fn hint(ui: &mut Ui, text: &str) {
    let p = Palette::of(ui);
    ui.label(RichText::new(text).size(TextSize::SM).color(p.text_dim));
}

fn tree(ui: &mut Ui, page: &mut Page) {
    let p = Palette::of(ui);
    ui.spacing_mut().item_spacing.y = 1.0;
    for (entry, depth, label) in PAGES {
        let size = vec2(ui.available_width(), 26.0);
        let (row, resp) = ui.allocate_exact_size(size, Sense::click());
        let resp = resp.pointer();
        if *page == entry {
            ui.painter().rect_filled(row, Radius::SM, p.selected);
        } else if resp.hovered() {
            ui.painter().rect_filled(row, Radius::SM, p.hover);
        }
        ui.painter().text(
            row.left_center() + vec2(8.0 + depth as f32 * 16.0, 0.0),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(TextSize::MD),
            p.text,
        );
        if resp.clicked() {
            *page = entry;
        }
    }
}

fn layout_page(ui: &mut Ui, d: &mut Draft) {
    group(ui, "Screen layout", |ui| {
        ui.checkbox(&mut d.show_sidebar, "Show connections sidebar");
        ui.checkbox(&mut d.objects_side, "Show database objects in their own sidebar");
        ui.checkbox(&mut d.show_table_panel, "Show table panel");
        ui.checkbox(&mut d.show_sql_log, "Show SQL log");
        ui.checkbox(&mut d.inspector, "Show cell inspector (F3)");
    });
}

fn display_page(ui: &mut Ui, scale: &mut f32) {
    group(ui, "Zoom", |ui| {
        ui.horizontal(|ui| {
            let mut percent = *scale * 100.0;
            let field = egui::DragValue::new(&mut percent)
                .range(80.0..=150.0)
                .speed(0.5)
                .max_decimals(1)
                .suffix(" %");
            if ui.add(field).changed() {
                *scale = percent / 100.0;
            }
            if ui.button("−").clicked() {
                *scale = (*scale - 0.05).max(0.80);
            }
            if ui.button("+").clicked() {
                *scale = (*scale + 0.05).min(1.50);
            }
            if ui.button("Reset").clicked() {
                *scale = 1.0;
            }
        });
        hint(ui, "Ctrl + mouse wheel, Ctrl + plus / minus, Ctrl+0 resets");
    });
}

/// Family, size, weight and a sample of one of the three fonts.
fn font_group(ui: &mut Ui, title: &str, which: usize, f: &mut FontChoice, default: &str) {
    group(ui, title, |ui| {
        ui.horizontal(|ui| {
            let shown = if f.family.is_empty() {
                default.to_string()
            } else {
                f.family.clone()
            };
            egui::ComboBox::from_id_salt(("font", which))
                .width(240.0)
                .height(300.0)
                .selected_text(shown.as_str())
                .show_ui(ui, |ui| {
                    let label = format!("{default} (default)");
                    ui.selectable_value(&mut f.family, String::new(), label);
                    for family in fonts::installed() {
                        ui.selectable_value(&mut f.family, family.name.clone(), &family.name);
                    }
                });
            ui.add(
                egui::DragValue::new(&mut f.size)
                    .range(fonts::SIZE_MIN..=fonts::SIZE_MAX)
                    .speed(0.1)
                    .max_decimals(1)
                    .suffix(" pt"),
            );
            if ui.button("−").clicked() {
                f.size = (f.size - 0.5).max(fonts::SIZE_MIN);
            }
            if ui.button("+").clicked() {
                f.size = (f.size + 0.5).min(fonts::SIZE_MAX);
            }
            ui.add_enabled(
                fonts::has_bold(&shown),
                egui::Checkbox::new(&mut f.bold, "Bold"),
            );
        });
        let family = FontFamily::Name(fonts::PREVIEW[which].into());
        let sample = "SELECT * FROM orders  0O1lI  1 234 567  Ľščťžýáíé AaBbYyZz";
        let text = RichText::new(sample).font(FontId::new(f.size, family));
        ui.add(egui::Label::new(text).truncate());
    });
}

fn font_page(ui: &mut Ui, a: &mut Appearance) {
    font_group(
        ui,
        "Menus, buttons and dialogs",
        0,
        &mut a.ui_font,
        fonts::DEFAULT_UI_FAMILY,
    );
    font_group(
        ui,
        "SQL editor, scripts and JSON",
        1,
        &mut a.editor_font,
        fonts::DEFAULT_EDITOR_FAMILY,
    );
    font_group(
        ui,
        "Data grid",
        2,
        &mut a.grid_font,
        fonts::DEFAULT_UI_FAMILY,
    );
    if ui.button("Default fonts").clicked() {
        let d = Appearance::default();
        a.ui_font = d.ui_font;
        a.editor_font = d.editor_font;
        a.grid_font = d.grid_font;
    }
}

fn color_page(ui: &mut Ui, s: &mut AppSettings, themes: &[InstalledThemeItem], then: &mut Option<Then>) {
    group(ui, "Colors", |ui| {
        ui.horizontal(|ui| {
            for mode in ThemeMode::ALL {
                ui.radio_value(&mut s.theme_mode, mode, mode.label());
            }
        });
        egui::Grid::new("settings-themes")
            .num_columns(2)
            .show(ui, |ui| {
                for (kind, label) in [
                    (ThemeKind::Light, "Light theme"),
                    (ThemeKind::Dark, "Dark theme"),
                ] {
                    ui.label(label);
                    let id = if kind == ThemeKind::Dark {
                        &mut s.dark_theme_id
                    } else {
                        &mut s.light_theme_id
                    };
                    let name = themes
                        .iter()
                        .find(|t| t.id == *id)
                        .map_or(id.clone(), |t| t.name.clone());
                    egui::ComboBox::from_id_salt(("theme", label))
                        .width(300.0)
                        .height(300.0)
                        .selected_text(name)
                        .show_ui(ui, |ui| {
                            for t in themes.iter().filter(|t| t.kind == kind) {
                                ui.selectable_value(id, t.id.clone(), &t.name);
                            }
                        });
                    ui.end_row();
                }
            });
        if ui.button("Browse and install colour themes…").clicked() {
            *then = Some(Then::Themes);
        }
    });
}

fn grid_page(ui: &mut Ui, a: &mut Appearance) {
    group(ui, "Rows", |ui| {
        ui.horizontal(|ui| {
            ui.label("Row height");
            ui.add(
                egui::DragValue::new(&mut a.row_height)
                    .range(fonts::ROW_MIN..=fonts::ROW_MAX)
                    .speed(0.2)
                    .max_decimals(0)
                    .suffix(" px"),
            );
            for (label, height) in [("Compact", 22.0), ("Normal", 26.0), ("Comfortable", 32.0)] {
                ui.selectable_value(&mut a.row_height, height, label);
            }
        });
        ui.checkbox(&mut a.striped_rows, "Shade every other row");
        hint(ui, "A large grid font makes the rows taller by itself.");
    });
}

fn editor_page(ui: &mut Ui, a: &mut Appearance) {
    group(ui, "SQL and script editor", |ui| {
        ui.horizontal(|ui| {
            ui.label("Line spacing");
            ui.add(
                egui::DragValue::new(&mut a.line_spacing)
                    .range(1.1..=2.2)
                    .speed(0.01)
                    .fixed_decimals(2),
            );
        });
        ui.checkbox(&mut a.line_numbers, "Show line numbers");
        ui.checkbox(
            &mut a.highlight_occurrences,
            "Highlight other occurrences of the selection",
        );
        hint(ui, "The editor font is on the Display › Font page.");
    });
}

fn mongo_page(ui: &mut Ui, s: &mut AppSettings) {
    group(ui, "Newly opened collections", |ui| {
        ui.horizontal(|ui| {
            ui.label("View");
            for (value, label) in [("tree", "Tree"), ("table", "Table"), ("json", "JSON")] {
                ui.radio_value(&mut s.mongo_view_mode, value.to_string(), label);
            }
        });
        ui.horizontal(|ui| {
            ui.label("Documents per page");
            for (value, label) in [(50, "50"), (100, "100"), (500, "500"), (0, "All")] {
                ui.radio_value(&mut s.mongo_page_size, value, label);
            }
        });
    });
}

fn connections_page(ui: &mut Ui, s: &mut AppSettings, then: &mut Option<Then>) {
    let view = &mut s.connection_view;
    group(ui, "Connections sidebar", |ui| {
        ui.horizontal(|ui| {
            ui.label("Sort by");
            egui::ComboBox::from_id_salt("settings-sort")
                .width(180.0)
                .selected_text(view.sort_by.label())
                .show_ui(ui, |ui| {
                    for mode in ConnectionSortBy::ALL {
                        ui.selectable_value(&mut view.sort_by, mode, mode.label());
                    }
                });
            ui.checkbox(&mut view.sort_desc, "Descending");
        });
        ui.checkbox(&mut view.pin_favorites, "Pin favorites to top");
        ui.checkbox(&mut view.connected_only, "Show connected only");
        ui.checkbox(&mut view.show_database_sizes, "Show database sizes");
        ui.checkbox(
            &mut view.inline_ungrouped,
            "Show ungrouped connections without an \"Ungrouped\" folder",
        );
    });
    group(ui, "Grouping", |ui| {
        let levels = view.effective_levels();
        let summary = if levels.is_empty() {
            "Flat list".to_string()
        } else {
            let names: Vec<_> = levels.iter().map(|l| l.short_label()).collect();
            names.join(" → ")
        };
        ui.horizontal(|ui| {
            ui.label(summary);
            if ui.button("Organize & Group…").clicked() {
                *then = Some(Then::Organizer);
            }
        });
    });
}

fn mcp_page(ui: &mut Ui, d: &mut Draft) {
    group(ui, "Approval policy", |ui| {
        for policy in McpApprovalPolicy::ALL {
            ui.radio_value(&mut d.settings.mcp_policy, policy, policy.label());
        }
    });
    group(ui, "Server", |ui| {
        ui.horizontal(|ui| {
            ui.label("HTTP / SSE port");
            ui.add(egui::TextEdit::singleline(&mut d.mcp_port).desired_width(80.0));
        });
        if d.port().is_none() {
            let p = Palette::of(ui);
            ui.colored_label(p.deleted, "Use a number from 1024 to 65535.");
        }
    });
}

impl NightDbApp {
    /// Puts into use what differs from `base`; untouched values stay as they are.
    fn apply_settings(&mut self, ctx: &egui::Context, draft: &Draft, base: &Draft) {
        macro_rules! take {
            ($($target:expr, $($field:ident).+;)*) => {$(
                if draft.$($field).+ != base.$($field).+ {
                    $target = draft.$($field).+.clone();
                }
            )*};
        }
        take!(
            self.settings.theme_mode, settings.theme_mode;
            self.settings.light_theme_id, settings.light_theme_id;
            self.settings.dark_theme_id, settings.dark_theme_id;
            self.settings.ui_scale, settings.ui_scale;
            self.settings.look, settings.look;
            self.settings.mongo_view_mode, settings.mongo_view_mode;
            self.settings.mongo_page_size, settings.mongo_page_size;
            self.settings.connection_view.sort_by, settings.connection_view.sort_by;
            self.settings.connection_view.sort_desc, settings.connection_view.sort_desc;
            self.settings.connection_view.pin_favorites, settings.connection_view.pin_favorites;
            self.settings.connection_view.connected_only, settings.connection_view.connected_only;
            self.settings.connection_view.show_database_sizes, settings.connection_view.show_database_sizes;
            self.settings.connection_view.inline_ungrouped, settings.connection_view.inline_ungrouped;
            self.show_sidebar, show_sidebar;
            self.show_table_panel, show_table_panel;
            self.show_sql_log, show_sql_log;
            self.sidebar_objects_side, objects_side;
            self.inspector.open, inspector;
        );
        if draft.objects_side && !base.objects_side {
            self.show_objects_sidebar = true;
        }
        if draft.settings.look != base.settings.look {
            fonts::apply(ctx, &self.settings.look);
        }
        self.settings.save();
        self.apply_theme(ctx);

        let mut mcp = Vec::new();
        if draft.settings.mcp_policy != base.settings.mcp_policy {
            mcp.push(McpUiAction::SetPolicy(draft.settings.mcp_policy));
        }
        if let Some(port) = draft.port()
            && port != base.settings.mcp_port
        {
            mcp.push(McpUiAction::SetPort(port));
        }
        self.handle_mcp_actions(mcp);
        ctx.request_repaint();
    }

    pub fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.settings_modal.open {
            self.settings_modal.draft = None;
            return;
        }
        if self.settings_modal.draft.is_none() {
            self.theme_browser.refresh_installed();
            let draft = Draft::of(self);
            self.settings_modal.base = Some(draft.clone());
            self.settings_modal.draft = Some(draft);
            self.settings_modal.previewed = None;
        }
        let (Some(mut draft), Some(base)) = (
            self.settings_modal.draft.take(),
            self.settings_modal.base.clone(),
        ) else {
            return;
        };
        let mut page = self.settings_modal.page;

        // The samples need their fonts loaded as soon as the choice changes.
        let look = &draft.settings.look;
        let choices = [
            look.ui_font.clone(),
            look.editor_font.clone(),
            look.grid_font.clone(),
        ];
        if self.settings_modal.previewed.as_ref() != Some(&choices) {
            fonts::set_fonts(ctx, &self.settings.look, look);
            self.settings_modal.previewed = Some(choices);
            // New families exist only from the next frame on.
            self.settings_modal.draft = Some(draft);
            ctx.request_repaint();
            return;
        }

        let p = Palette::for_ctx(ctx);
        let screen = ctx.content_rect().size();
        let width = (screen.x - 80.0).clamp(420.0, 780.0);
        let height = (screen.y - 170.0).clamp(200.0, 480.0);
        let changed = draft != base;
        let (mut ok, mut cancel, mut apply) = (false, false, false);
        let mut then = None;
        let themes = &self.theme_browser.installed;

        let modal = egui::Modal::new(Id::unique("settings-window")).show(ctx, |ui| {
            ui.set_width(width);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Settings").font(semibold(TextSize::LG)));
                ui.label(
                    RichText::new(concat!("NightDB v", env!("CARGO_PKG_VERSION")))
                        .size(TextSize::XS)
                        .color(p.text_dim),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    cancel |= ui.button("×").clicked();
                });
            });
            ui.separator();

            let (area, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
            let left = egui::Rect::from_min_size(area.min, vec2(170.0, height));
            let right = egui::Rect::from_min_max(pos2(left.max.x + 12.0, area.min.y), area.max);
            ui.painter().rect_stroke(
                left,
                Radius::MD,
                Stroke::new(1.0, p.border),
                StrokeKind::Inside,
            );
            ui.scope_builder(egui::UiBuilder::new().max_rect(left.shrink(4.0)), |ui| {
                tree(ui, &mut page);
            });
            ui.scope_builder(egui::UiBuilder::new().max_rect(right), |ui| {
                egui::ScrollArea::vertical()
                    .id_salt(("settings-page", page as u8))
                    .auto_shrink([false, false])
                    .show(ui, |ui| match page {
                        Page::Layout => layout_page(ui, &mut draft),
                        Page::Display => display_page(ui, &mut draft.settings.ui_scale),
                        Page::Font => font_page(ui, &mut draft.settings.look),
                        Page::Color => color_page(ui, &mut draft.settings, themes, &mut then),
                        Page::Grid => grid_page(ui, &mut draft.settings.look),
                        Page::Editor => editor_page(ui, &mut draft.settings.look),
                        Page::Mongo => mongo_page(ui, &mut draft.settings),
                        Page::Connections => {
                            connections_page(ui, &mut draft.settings, &mut then)
                        }
                        Page::Mcp => mcp_page(ui, &mut draft),
                    });
            });

            ui.separator();
            // A right to left layout would otherwise take all the height left.
            let row = vec2(width, 30.0);
            ui.allocate_ui_with_layout(row, Layout::right_to_left(Align::Center), |ui| {
                let button = |text: &str| egui::Button::new(text).min_size(vec2(100.0, 28.0));
                apply = ui.add_enabled(changed, button("Apply")).clicked();
                cancel |= ui.add(button("Cancel")).clicked();
                ok = ui
                    .add(button("OK").stroke(Stroke::new(1.5, p.accent)))
                    .clicked();
            });
        });
        // Esc closes; a click beside the dialog must not lose the changes.
        let escaped = modal.should_close() && !modal.backdrop_response.clicked();
        self.settings_modal.page = page;

        if ok || then.is_some() {
            self.apply_settings(ctx, &draft, &base);
            self.settings_modal.open = false;
            match then {
                Some(Then::Themes) => self.theme_browser.open = true,
                Some(Then::Organizer) => self.settings_modal.open_organizer = true,
                None => {}
            }
        } else if cancel || escaped {
            self.settings_modal.open = false;
            // Drops the preview fonts.
            fonts::set_fonts(ctx, &self.settings.look, &self.settings.look);
        } else if apply {
            self.apply_settings(ctx, &draft, &base);
            // Opened again from the applied values on the next frame.
        } else {
            self.settings_modal.draft = Some(draft);
        }
    }
}
