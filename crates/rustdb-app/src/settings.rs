//! Persistent user settings (%APPDATA%\RustDB\settings.json) and Settings modal.
use crate::fonts::semibold;
use crate::theme::{Palette, Radius, Space, TextSize, ThemeMode, apply_palettes};
use crate::vscode_theme::{load_theme_by_id, themes_dir};
use crate::widgets::Pointer as _;
use egui::{Align2, Color32, FontId, Frame, Id, Key, Margin, RichText, Stroke, vec2};
use rustdb_core::model::{ConnectionConfig, DbKind};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConnectionGroupBy {
    #[default]
    Group,
    Environment,
    Engine,
    Status,
    Color,
    Tag,
    None,
}

impl ConnectionGroupBy {
    pub const ALL: [ConnectionGroupBy; 7] = [
        ConnectionGroupBy::Group,
        ConnectionGroupBy::Environment,
        ConnectionGroupBy::Engine,
        ConnectionGroupBy::Status,
        ConnectionGroupBy::Color,
        ConnectionGroupBy::Tag,
        ConnectionGroupBy::None,
    ];

    /// Dimensions that can be stacked as hierarchy levels.
    pub const DIMENSIONS: [ConnectionGroupBy; 6] = [
        ConnectionGroupBy::Environment,
        ConnectionGroupBy::Group,
        ConnectionGroupBy::Engine,
        ConnectionGroupBy::Status,
        ConnectionGroupBy::Color,
        ConnectionGroupBy::Tag,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ConnectionGroupBy::Group => "Group (folders)",
            ConnectionGroupBy::Environment => "Environment (Prod / Staging / Test)",
            ConnectionGroupBy::Engine => "Engine (SQL Server / Mongo / …)",
            ConnectionGroupBy::Status => "Status",
            ConnectionGroupBy::Color => "Colour",
            ConnectionGroupBy::Tag => "Tag",
            ConnectionGroupBy::None => "None (flat)",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            ConnectionGroupBy::Group => "Group",
            ConnectionGroupBy::Environment => "Environment",
            ConnectionGroupBy::Engine => "Engine",
            ConnectionGroupBy::Status => "Status",
            ConnectionGroupBy::Color => "Colour",
            ConnectionGroupBy::Tag => "Tag",
            ConnectionGroupBy::None => "Flat",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConnectionSortBy {
    #[default]
    Manual,
    Name,
    LastConnected,
    MostUsed,
    Engine,
    Status,
    Color,
    Host,
    Group,
}

impl ConnectionSortBy {
    pub const ALL: [ConnectionSortBy; 9] = [
        ConnectionSortBy::Manual,
        ConnectionSortBy::Name,
        ConnectionSortBy::LastConnected,
        ConnectionSortBy::MostUsed,
        ConnectionSortBy::Engine,
        ConnectionSortBy::Status,
        ConnectionSortBy::Color,
        ConnectionSortBy::Host,
        ConnectionSortBy::Group,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ConnectionSortBy::Manual => "Manual order",
            ConnectionSortBy::Name => "Name",
            ConnectionSortBy::LastConnected => "Last connected",
            ConnectionSortBy::MostUsed => "Most used",
            ConnectionSortBy::Engine => "Engine",
            ConnectionSortBy::Status => "Status",
            ConnectionSortBy::Color => "Colour",
            ConnectionSortBy::Host => "Host / Path",
            ConnectionSortBy::Group => "Group",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConnectionGroupMeta {
    pub color: u8,
    pub pinned: bool,
    pub notes: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ConnectionViewSettings {
    pub group_by: ConnectionGroupBy,
    /// Nest connections by database engine inside each group.
    pub subgroup_by_engine: bool,
    /// Ordered grouping hierarchy (e.g. [Environment, Engine] or [Engine, Environment]).
    /// When `None`, falls back to `group_by` (+ `subgroup_by_engine`).
    pub grouping_levels: Option<Vec<ConnectionGroupBy>>,
    pub sort_by: ConnectionSortBy,
    pub sort_desc: bool,
    pub pin_favorites: bool,
    pub connected_only: bool,
    pub engine_filter: Option<DbKind>,
    pub collapsed_groups: HashSet<String>,
    pub group_meta: HashMap<String, ConnectionGroupMeta>,
    /// Custom top-level group order (empty = default alphabetical with Ungrouped last).
    pub group_order: Vec<String>,
    /// Custom engine sub-group order (empty = default order).
    pub engine_order: Vec<DbKind>,
}

impl Default for ConnectionViewSettings {
    fn default() -> Self {
        Self {
            group_by: ConnectionGroupBy::Group,
            subgroup_by_engine: false,
            grouping_levels: None,
            sort_by: ConnectionSortBy::Manual,
            sort_desc: false,
            pin_favorites: true,
            connected_only: false,
            engine_filter: None,
            collapsed_groups: HashSet::new(),
            group_meta: HashMap::new(),
            group_order: Vec::new(),
            engine_order: Vec::new(),
        }
    }
}

impl ConnectionViewSettings {
    /// Effective ordered list of grouping levels (empty = flat list).
    pub fn effective_levels(&self) -> Vec<ConnectionGroupBy> {
        if let Some(levels) = &self.grouping_levels {
            return levels
                .iter()
                .copied()
                .filter(|g| *g != ConnectionGroupBy::None)
                .collect();
        }
        if self.group_by == ConnectionGroupBy::None {
            return Vec::new();
        }
        let mut levels = vec![self.group_by];
        if self.subgroup_by_engine && self.group_by != ConnectionGroupBy::Engine {
            levels.push(ConnectionGroupBy::Engine);
        }
        levels
    }

    /// Update the grouping hierarchy and keep legacy fields in sync.
    pub fn set_levels(&mut self, levels: Vec<ConnectionGroupBy>) {
        let mut deduped: Vec<ConnectionGroupBy> = Vec::new();
        for l in levels {
            if l != ConnectionGroupBy::None && !deduped.contains(&l) {
                deduped.push(l);
            }
        }
        self.group_by = deduped.first().copied().unwrap_or(ConnectionGroupBy::None);
        self.subgroup_by_engine =
            deduped.len() > 1 && deduped[1] == ConnectionGroupBy::Engine;
        self.grouping_levels = Some(deduped);
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub theme_mode: ThemeMode,
    pub light_theme_id: String,
    pub dark_theme_id: String,
    pub ui_scale: f32,
    pub show_only_tabs_from_selected_db: bool,
    pub show_server_name_in_tab_group: bool,
    pub connection_view: ConnectionViewSettings,
    pub mongo_view_mode: String,
    pub mongo_page_size: usize,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme_mode: ThemeMode::System,
            light_theme_id: "builtin:light".to_string(),
            dark_theme_id: "builtin:dark".to_string(),
            ui_scale: 1.0,
            show_only_tabs_from_selected_db: false,
            show_server_name_in_tab_group: false,
            connection_view: ConnectionViewSettings::default(),
            mongo_view_mode: "tree".to_string(),
            mongo_page_size: 50,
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
        let clamped = (scale.clamp(0.80, 1.50) * 200.0).round() / 200.0;
        self.ui_scale = clamped;
        self.save();
    }

    pub fn set_show_only_tabs_from_selected_db(&mut self, value: bool) {
        self.show_only_tabs_from_selected_db = value;
        self.save();
    }

    pub fn set_show_server_name_in_tab_group(&mut self, value: bool) {
        self.show_server_name_in_tab_group = value;
        self.save();
    }
}

#[derive(Default)]
pub struct SettingsModal {
    pub open: bool,
    pub open_organizer: bool,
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
        .fixed_size(vec2(520.0, 470.0))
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
            section_card(ui, &p, "TABS & DATABASE", |ui| {
                let mut only_selected = settings.show_only_tabs_from_selected_db;
                if ui
                    .checkbox(
                        &mut only_selected,
                        "Show only tabs from selected database",
                    )
                    .pointer()
                    .on_hover_text(
                        "When enabled, switching databases hides tabs from other databases instead of grouping all tabs by database.",
                    )
                    .changed()
                {
                    settings.set_show_only_tabs_from_selected_db(only_selected);
                }

                ui.add_space(Space::XS);
                let mut show_server = settings.show_server_name_in_tab_group;
                if ui
                    .add_enabled(
                        !settings.show_only_tabs_from_selected_db,
                        egui::Checkbox::new(
                            &mut show_server,
                            "Show server name alongside database name in title of the tab group",
                        ),
                    )
                    .pointer()
                    .changed()
                {
                    settings.set_show_server_name_in_tab_group(show_server);
                }
            });

            ui.add_space(Space::MD);
            section_card(ui, &p, "CONNECTIONS SIDEBAR", |ui| {
                ui.horizontal(|ui| {
                    let levels = settings.connection_view.effective_levels();
                    let summary = if levels.is_empty() {
                        "Flat list".to_string()
                    } else {
                        levels
                            .iter()
                            .map(|l| l.short_label())
                            .collect::<Vec<_>>()
                            .join(" → ")
                    };
                    ui.label(format!("Grouping: {summary}"));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Organize & Group…").pointer().clicked() {
                            modal.open_organizer = true;
                            modal.open = false;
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

/// Modal dialog for configuring multi-level connection grouping, sorting, and filtering.
pub fn render_connection_organizer_modal(
    ctx: &egui::Context,
    open_flag: &mut bool,
    view: &mut ConnectionViewSettings,
    connections: &[ConnectionConfig],
) -> bool {
    if !*open_flag {
        return false;
    }

    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
        *open_flag = false;
        return false;
    }

    let p = Palette::for_ctx(ctx);
    let mut changed = false;

    let rect = ctx.content_rect();
    egui::Area::new(Id::unique("conn-organizer-backdrop"))
        .order(egui::Order::Middle)
        .fixed_pos(rect.min)
        .show(ctx, |ui| {
            let r = ui.allocate_response(rect.size(), egui::Sense::click());
            ui.painter()
                .rect_filled(rect, 0.0, Color32::from_black_alpha(120));
            if r.clicked() {
                *open_flag = false;
            }
        });

    let mut open = *open_flag;
    egui::Window::new("Organize Connections")
        .id(Id::unique("conn-organizer-window"))
        .order(egui::Order::Foreground)
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .fixed_size(vec2(540.0, 520.0))
        .show(ctx, |ui| {
            let mut levels = view.effective_levels();

            section_card(ui, &p, "QUICK PRESETS", |ui| {
                ui.horizontal_wrapped(|ui| {
                    let presets: [(&str, &[ConnectionGroupBy]); 5] = [
                        (
                            "Env → Engine",
                            &[ConnectionGroupBy::Environment, ConnectionGroupBy::Engine],
                        ),
                        (
                            "Engine → Env",
                            &[ConnectionGroupBy::Engine, ConnectionGroupBy::Environment],
                        ),
                        (
                            "Group → Engine",
                            &[ConnectionGroupBy::Group, ConnectionGroupBy::Engine],
                        ),
                        (
                            "Engine → Group",
                            &[ConnectionGroupBy::Engine, ConnectionGroupBy::Group],
                        ),
                        ("Flat", &[]),
                    ];
                    for (label, preset) in presets {
                        let active = levels.as_slice() == preset;
                        if segmented_button(ui, &p, label, active).clicked() {
                            levels = preset.to_vec();
                            view.set_levels(levels.clone());
                            view.collapsed_groups.clear();
                            changed = true;
                        }
                    }
                });
            });

            ui.add_space(Space::MD);
            section_card(ui, &p, "GROUPING HIERARCHY (TOP TO BOTTOM)", |ui| {
                if levels.is_empty() {
                    ui.label(
                        RichText::new("No grouping levels — connections are shown as a flat list.")
                            .size(TextSize::XS)
                            .color(p.text_dim),
                    );
                } else {
                    let mut remove_idx = None;
                    let mut swap_pair = None;
                    let len = levels.len();
                    for idx in 0..len {
                        let current = levels[idx];
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("Level {}", idx + 1))
                                    .font(semibold(TextSize::XS))
                                    .color(p.text_dim),
                            );
                            let mut picked = current;
                            egui::ComboBox::from_id_salt(("org-level", idx))
                                .width(260.0)
                                .selected_text(current.label())
                                .show_ui(ui, |ui| {
                                    for dim in ConnectionGroupBy::DIMENSIONS {
                                        let used_elsewhere = levels
                                            .iter()
                                            .enumerate()
                                            .any(|(j, &d)| j != idx && d == dim);
                                        if !used_elsewhere {
                                            ui.selectable_value(&mut picked, dim, dim.label());
                                        }
                                    }
                                });
                            if picked != current {
                                levels[idx] = picked;
                                view.set_levels(levels.clone());
                                changed = true;
                            }

                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.small_button("×").on_hover_text("Remove level").clicked() {
                                        remove_idx = Some(idx);
                                    }
                                    if ui
                                        .add_enabled(idx + 1 < len, egui::Button::new("↓").small())
                                        .on_hover_text("Move level down")
                                        .clicked()
                                    {
                                        swap_pair = Some((idx, idx + 1));
                                    }
                                    if ui
                                        .add_enabled(idx > 0, egui::Button::new("↑").small())
                                        .on_hover_text("Move level up")
                                        .clicked()
                                    {
                                        swap_pair = Some((idx - 1, idx));
                                    }
                                },
                            );
                        });
                    }
                    if let Some((a, b)) = swap_pair {
                        levels.swap(a, b);
                        view.set_levels(levels.clone());
                        changed = true;
                    } else if let Some(idx) = remove_idx {
                        levels.remove(idx);
                        view.set_levels(levels.clone());
                        changed = true;
                    }
                }

                if let Some(next_dim) = ConnectionGroupBy::DIMENSIONS
                    .iter()
                    .copied()
                    .find(|d| !levels.contains(d))
                {
                    ui.add_space(Space::XS);
                    if ui.button("+ Add grouping level").pointer().clicked() {
                        levels.push(next_dim);
                        view.set_levels(levels.clone());
                        changed = true;
                    }
                }
            });

            ui.add_space(Space::MD);
            section_card(ui, &p, "SORTING & FILTERS", |ui| {
                ui.horizontal(|ui| {
                    ui.label("Sort connections by");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let mut sort_by = view.sort_by;
                        egui::ComboBox::from_id_salt("org-sort-by")
                            .width(170.0)
                            .selected_text(sort_by.label())
                            .show_ui(ui, |ui| {
                                for mode in ConnectionSortBy::ALL {
                                    ui.selectable_value(&mut sort_by, mode, mode.label());
                                }
                            });
                        if sort_by != view.sort_by {
                            view.sort_by = sort_by;
                            changed = true;
                        }
                    });
                });
                ui.horizontal(|ui| {
                    if ui
                        .checkbox(&mut view.pin_favorites, "Pin favorites to top")
                        .changed()
                    {
                        changed = true;
                    }
                    if ui.checkbox(&mut view.sort_desc, "Descending").changed() {
                        changed = true;
                    }
                    if ui
                        .checkbox(&mut view.connected_only, "Connected only")
                        .changed()
                    {
                        changed = true;
                    }
                });
                ui.add_space(Space::XS);
                ui.horizontal(|ui| {
                    ui.label("Engine filter");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let current_lbl = view
                            .engine_filter
                            .map_or("All engines", |k| k.label());
                        egui::ComboBox::from_id_salt("org-engine-filter")
                            .width(170.0)
                            .selected_text(current_lbl)
                            .show_ui(ui, |ui| {
                                if ui
                                    .selectable_label(view.engine_filter.is_none(), "All engines")
                                    .clicked()
                                {
                                    view.engine_filter = None;
                                    changed = true;
                                }
                                for kind in [
                                    DbKind::Sqlite,
                                    DbKind::Postgres,
                                    DbKind::Mysql,
                                    DbKind::Mssql,
                                    DbKind::Mongo,
                                ] {
                                    if ui
                                        .selectable_label(
                                            view.engine_filter == Some(kind),
                                            kind.label(),
                                        )
                                        .clicked()
                                    {
                                        view.engine_filter = Some(kind);
                                        changed = true;
                                    }
                                }
                            });
                    });
                });
            });

            ui.add_space(Space::MD);
            section_card(ui, &p, "DETECTED ENVIRONMENTS & ORDER", |ui| {
                let mut counts: HashMap<&str, usize> = HashMap::new();
                for c in connections {
                    *counts.entry(c.effective_environment()).or_default() += 1;
                }
                let env_order = ["Prod", "Staging", "Test", "Dev", "Local", "Other"];
                let summary: Vec<String> = env_order
                    .iter()
                    .filter_map(|e| counts.get(e).map(|n| format!("{e}: {n}")))
                    .collect();
                let text = if summary.is_empty() {
                    "No connections yet".to_string()
                } else {
                    summary.join("  ·  ")
                };
                ui.label(RichText::new(text).size(TextSize::XS).color(p.text_dim));
                ui.add_space(Space::XS);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Tip: Drag & drop groups, engines, or connections in the sidebar.")
                            .size(TextSize::XS)
                            .color(p.text_dim),
                    );
                    if (!view.group_order.is_empty() || !view.engine_order.is_empty())
                        && ui
                            .with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.small_button("Reset drag order").clicked()
                            })
                            .inner
                    {
                        view.group_order.clear();
                        view.engine_order.clear();
                        changed = true;
                    }
                });
            });

            ui.add_space(Space::MD);
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Done").pointer().clicked() {
                        *open_flag = false;
                    }
                });
            });
        });

    if !open {
        *open_flag = false;
    }
    changed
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
