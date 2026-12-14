//! Persistent user settings (%APPDATA%\RustDB\settings.json) and Settings modal.
use crate::fonts::semibold;
use crate::theme::{Palette, Radius, Space, TextSize, ThemeMode, apply_palettes};
use crate::vscode_theme::{load_theme_by_id, themes_dir};
use crate::widgets::Pointer as _;
use egui::{Align2, Color32, FontId, Frame, Id, Key, Margin, RichText, Stroke, vec2};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub theme_mode: ThemeMode,
    pub light_theme_id: String,
    pub dark_theme_id: String,
    pub ui_scale: f32,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme_mode: ThemeMode::System,
            light_theme_id: "builtin:light".to_string(),
            dark_theme_id: "builtin:dark".to_string(),
            ui_scale: 1.0,
        }
    }
}

impl AppSettings {
    pub fn config_path() -> Option<PathBuf> {
        crate::config::config_dir().map(|d| d.join("settings.json"))
    }

    pub fn load() -> Self {
        let Some(path) = Self::config_path() else {
            return Self::default();
        };
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(path) = Self::config_path() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, json);
        }
    }

    pub fn set_theme_mode(&mut self, mode: ThemeMode) {
        self.theme_mode = mode;
        self.save();
    }

    pub fn set_dark_theme_id(&mut self, id: String) {
        self.dark_theme_id = id;
        self.save();
    }

    pub fn set_light_theme_id(&mut self, id: String) {
        self.light_theme_id = id;
        self.save();
    }

    pub fn set_ui_scale(&mut self, scale: f32) {
        self.ui_scale = scale.clamp(0.80, 1.50);
        self.save();
    }
}

#[derive(Default)]
pub struct SettingsModal {
    pub open: bool,
}

pub fn apply_current_theme(ctx: &egui::Context, settings: &AppSettings) {
    let dir = themes_dir().unwrap_or_default();
    let light = load_theme_by_id(&dir, &settings.light_theme_id)
        .or_else(|| load_theme_by_id(&dir, "builtin:light"))
        .expect("builtin:light theme must load");
    let dark = load_theme_by_id(&dir, &settings.dark_theme_id)
        .or_else(|| load_theme_by_id(&dir, "builtin:dark"))
        .expect("builtin:dark theme must load");
    apply_palettes(ctx, light.palette, dark.palette);
    ctx.set_theme(settings.theme_mode.to_preference());
    ctx.set_zoom_factor(settings.ui_scale.clamp(0.80, 1.50));
}

pub fn render_settings_modal(
    ctx: &egui::Context,
    modal: &mut SettingsModal,
    settings: &mut AppSettings,
    open_themes_store: &mut bool,
) {
    if !modal.open {
        return;
    }

    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
        modal.open = false;
        return;
    }

    let p = Palette::for_ctx(ctx);

    let rect = ctx.content_rect();
    egui::Area::new(Id::unique("settings-backdrop"))
        .order(egui::Order::Middle)
        .fixed_pos(rect.min)
        .show(ctx, |ui| {
            let r = ui.allocate_response(rect.size(), egui::Sense::click());
            ui.painter()
                .rect_filled(rect, 0.0, Color32::from_black_alpha(120));
            if r.clicked() {
                modal.open = false;
            }
        });

    let mut open = modal.open;
    egui::Window::new("Settings")
        .id(Id::unique("settings-window"))
        .order(egui::Order::Foreground)
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .fixed_size(vec2(520.0, 320.0))
        .show(ctx, |ui| {
            section_card(ui, &p, "APPEARANCE", |ui| {
                ui.horizontal(|ui| {
                    ui.label("Theme Mode");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        for mode in ThemeMode::ALL.into_iter().rev() {
                            let active = settings.theme_mode == mode;
                            if segmented_button(ui, &p, mode.label(), active).clicked() {
                                settings.set_theme_mode(mode);
                                apply_current_theme(ctx, settings);
                            }
                        }
                    });
                });
                ui.add_space(Space::XS);
                ui.horizontal(|ui| {
                    ui.label("Color Themes");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Open Themes & Open VSX Store…").pointer().clicked() {
                            *open_themes_store = true;
                            modal.open = false;
                        }
                    });
                });
                ui.add_space(Space::XS);
                ui.horizontal(|ui| {
                    ui.label("UI Scale");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let mut scale = settings.ui_scale;
                        if (scale - 1.0).abs() > 0.001 && ui.small_button("Reset").clicked() {
                            scale = 1.0;
                        }
                        if ui.small_button("+").on_hover_text("Zoom in").clicked() {
                            scale = (scale + 0.05).min(1.50);
                        }
                        let pct = (scale * 200.0).round() / 2.0;
                        let label = if pct.fract().abs() < 0.01 {
                            format!("{pct:.0}%")
                        } else {
                            format!("{pct:.1}%")
                        };
                        ui.label(RichText::new(label).monospace().color(p.text));
                        if ui.small_button("−").on_hover_text("Zoom out").clicked() {
                            scale = (scale - 0.05).max(0.80);
                        }
                        let slider = egui::Slider::new(&mut scale, 0.80..=1.50)
                            .step_by(0.005)
                            .show_value(false);
                        ui.add_sized(vec2(120.0, 18.0), slider);
                        if (scale - settings.ui_scale).abs() > 0.001 {
                            settings.set_ui_scale(scale);
                            apply_current_theme(ctx, settings);
                        }
                    });
                });
            });

            ui.add_space(Space::MD);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(concat!("RustDB v", env!("CARGO_PKG_VERSION")))
                        .font(FontId::proportional(TextSize::XS))
                        .color(p.text_dim),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Close").clicked() {
                        modal.open = false;
                    }
                });
            });
        });

    if !open {
        modal.open = false;
    }
}

fn section_card(
    ui: &mut egui::Ui,
    p: &Palette,
    title: &str,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    ui.label(
        RichText::new(title)
            .font(semibold(TextSize::XS))
            .color(p.text_dim),
    );
    ui.add_space(Space::XS);
    Frame::new()
        .fill(p.panel_bg)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(Radius::MD)
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add_contents(ui);
        });
}

fn segmented_button(
    ui: &mut egui::Ui,
    p: &Palette,
    label: &str,
    active: bool,
) -> egui::Response {
    let btn = egui::Button::new(
        RichText::new(label)
            .font(FontId::proportional(TextSize::SM))
            .color(if active { p.accent_text } else { p.text }),
    )
    .fill(if active { p.accent_fill } else { p.control })
    .stroke(Stroke::new(1.0, if active { p.accent } else { p.border }));
    ui.add(btn).pointer()
}
