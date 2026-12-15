//! Design tokens, palette, and egui style (ported from RustGit/NightGit).
use egui::{Color32, ThemePreference};
use serde::{Deserialize, Serialize};

/// Type scale.
pub struct TextSize;
impl TextSize {
    pub const XS: f32 = 11.0;
    pub const SM: f32 = 12.0;
    pub const MD: f32 = 13.0;
    pub const LG: f32 = 15.0;
    #[allow(dead_code)]
    pub const XL: f32 = 20.0;
}

/// Spacing scale.
pub struct Space;
impl Space {
    pub const XS: f32 = 4.0;
    pub const SM: f32 = 8.0;
    pub const MD: f32 = 12.0;
    pub const LG: f32 = 16.0;
    #[allow(dead_code)]
    pub const XL: f32 = 24.0;
}

/// Corner radius scale.
pub struct Radius;
impl Radius {
    pub const SM: f32 = 4.0;
    pub const MD: f32 = 6.0;
    pub const LG: f32 = 10.0;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeMode {
    #[default]
    System,
    Dark,
    Light,
}

impl ThemeMode {
    pub const ALL: [ThemeMode; 3] = [ThemeMode::System, ThemeMode::Dark, ThemeMode::Light];

    pub fn label(self) -> &'static str {
        match self {
            ThemeMode::System => "System (Auto)",
            ThemeMode::Dark => "Dark",
            ThemeMode::Light => "Light",
        }
    }

    pub fn to_preference(self) -> ThemePreference {
        match self {
            ThemeMode::System => ThemePreference::System,
            ThemeMode::Dark => ThemePreference::Dark,
            ThemeMode::Light => ThemePreference::Light,
        }
    }

    pub fn next(self) -> Self {
        match self {
            ThemeMode::System => ThemeMode::Dark,
            ThemeMode::Dark => ThemeMode::Light,
            ThemeMode::Light => ThemeMode::System,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TabColor {
    #[default]
    None,
    Blue,
    Green,
    Amber,
    Red,
    Purple,
    Teal,
}

impl TabColor {
    pub const ALL: [TabColor; 7] = [
        TabColor::None,
        TabColor::Blue,
        TabColor::Green,
        TabColor::Amber,
        TabColor::Red,
        TabColor::Purple,
        TabColor::Teal,
    ];

    pub fn label(self) -> &'static str {
        match self {
            TabColor::None => "None",
            TabColor::Blue => "Blue",
            TabColor::Green => "Green",
            TabColor::Amber => "Amber",
            TabColor::Red => "Red",
            TabColor::Purple => "Purple",
            TabColor::Teal => "Teal",
        }
    }

    pub fn rgb(self) -> Option<Color32> {
        match self {
            TabColor::None => None,
            TabColor::Blue => Some(Color32::from_rgb(56, 139, 253)),
            TabColor::Green => Some(Color32::from_rgb(46, 160, 67)),
            TabColor::Amber => Some(Color32::from_rgb(210, 153, 34)),
            TabColor::Red => Some(Color32::from_rgb(248, 81, 73)),
            TabColor::Purple => Some(Color32::from_rgb(163, 113, 247)),
            TabColor::Teal => Some(Color32::from_rgb(45, 182, 165)),
        }
    }
}

/// Default semantic color for an environment label (`Prod`, `Staging`, `Test`, `Dev`, `Local`).
pub fn env_tab_color(env: &str) -> Option<TabColor> {
    let lower = env.trim().to_ascii_lowercase();
    if matches!(lower.as_str(), "prod" | "production" | "live") {
        Some(TabColor::Red)
    } else if matches!(lower.as_str(), "staging" | "stage" | "stg" | "uat" | "preprod") {
        Some(TabColor::Amber)
    } else if matches!(lower.as_str(), "test" | "testing" | "qa") {
        Some(TabColor::Green)
    } else if matches!(lower.as_str(), "dev" | "devel" | "development") {
        Some(TabColor::Blue)
    } else if matches!(lower.as_str(), "local" | "localhost") {
        Some(TabColor::Teal)
    } else {
        None
    }
}

/// Resolves the effective `TabColor` for a connection:
/// 1. Explicit connection color (`conn.color != 0`)
/// 2. Explicit folder/group color (`group_meta[conn.group].color != 0`)
/// 3. Environment default (`Prod` -> Red, `Staging` -> Amber, `Test` -> Green, `Dev` -> Blue, `Local` -> Teal)
pub fn effective_connection_tab_color(
    conn: &nightdb_core::model::ConnectionConfig,
    group_meta: &std::collections::HashMap<String, crate::settings::ConnectionGroupMeta>,
) -> Option<TabColor> {
    if conn.color != 0
        && let Some(&tc) = TabColor::ALL.get(conn.color as usize)
        && tc != TabColor::None
    {
        return Some(tc);
    }
    if !conn.group.is_empty()
        && let Some(meta) = group_meta.get(&conn.group)
        && meta.color != 0
        && let Some(&tc) = TabColor::ALL.get(meta.color as usize)
        && tc != TabColor::None
    {
        return Some(tc);
    }
    env_tab_color(conn.effective_environment())
}

/// Resolves the effective RGB accent color for a connection.
pub fn effective_connection_color(
    conn: &nightdb_core::model::ConnectionConfig,
    group_meta: &std::collections::HashMap<String, crate::settings::ConnectionGroupMeta>,
) -> Option<Color32> {
    effective_connection_tab_color(conn, group_meta).and_then(|tc| tc.rgb())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    /// Surface 1: content (editor, data grid rows).
    pub bg: Color32,
    /// Surface 2: sidebars, toolbars, bars.
    pub panel_bg: Color32,
    /// Surface 3: windows, menus, popups.
    pub raised: Color32,
    /// Fill of a secondary button / control.
    pub control: Color32,
    pub hover: Color32,
    pub selected: Color32,
    pub border: Color32,
    pub text: Color32,
    pub text_dim: Color32,
    /// Accent for text, icons, and active indicators.
    pub accent: Color32,
    /// Accent for filled primary buttons; readable under `accent_text`.
    pub accent_fill: Color32,
    pub accent_text: Color32,
    /// Semantic status fills.
    pub danger_fill: Color32,
    pub success_fill: Color32,
    /// Semantic text/dot colors.
    pub modified: Color32,
    pub added: Color32,
    pub deleted: Color32,
    pub conflict: Color32,
    #[allow(dead_code)]
    pub info: Color32,
    /// Subtle alternating row tint for data grids.
    pub row_alt: Color32,
    pub statusbar_bg: Color32,
    pub statusbar_text: Color32,
    pub tab_active_bg: Color32,
    pub diff_added_bg: Color32,
    pub diff_removed_bg: Color32,
}

const fn rgb(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

pub const LIGHT: Palette = Palette {
    bg: rgb(0xffffff),
    panel_bg: rgb(0xf6f8fa),
    raised: rgb(0xffffff),
    control: rgb(0xeff2f6),
    hover: rgb(0xe6eaf0),
    selected: rgb(0xdce8fc),
    border: rgb(0xe1e5ec),
    text: rgb(0x1b1f24),
    text_dim: rgb(0x656d78),
    accent: rgb(0x2563eb),
    accent_fill: rgb(0x2563eb),
    danger_fill: rgb(0xcf222e),
    success_fill: rgb(0x1a7f37),
    accent_text: rgb(0xffffff),
    modified: rgb(0xa86b00),
    added: rgb(0x1a7f37),
    deleted: rgb(0xcf222e),
    conflict: rgb(0x8250df),
    info: rgb(0x8250df),
    row_alt: rgb(0xf9fafb),
    statusbar_bg: rgb(0xf6f8fa),
    statusbar_text: rgb(0x656d78),
    tab_active_bg: rgb(0xffffff),
    diff_added_bg: rgb(0xe1eee5),
    diff_removed_bg: rgb(0xf9e2e4),
};

pub const DARK: Palette = Palette {
    bg: rgb(0x111317),
    panel_bg: rgb(0x171a20),
    raised: rgb(0x1e222a),
    control: rgb(0x242933),
    hover: rgb(0x2b313d),
    selected: rgb(0x1f365c),
    border: rgb(0x282d38),
    text: rgb(0xe8ebf0),
    text_dim: rgb(0x8c95a6),
    accent: rgb(0x5899ff),
    accent_fill: rgb(0x2f6feb),
    danger_fill: rgb(0xd13834),
    success_fill: rgb(0x269240),
    accent_text: rgb(0xffffff),
    modified: rgb(0xe5b546),
    added: rgb(0x4cc36f),
    deleted: rgb(0xf47067),
    conflict: rgb(0xb388ff),
    info: rgb(0xb388ff),
    row_alt: rgb(0x15181e),
    statusbar_bg: rgb(0x171a20),
    statusbar_text: rgb(0x8c95a6),
    tab_active_bg: rgb(0x111317),
    diff_added_bg: rgb(0x192a22),
    diff_removed_bg: rgb(0x2f1f21),
};

/// Strong orange border color for active filter inputs.
pub const FILTER_ACTIVE: Color32 = Color32::from_rgb(249, 115, 22);

#[derive(Clone)]
struct ActivePalettes {
    light: Palette,
    dark: Palette,
    revision: u64,
}

fn active_palettes_id() -> egui::Id {
    egui::Id::unique("nightdb_active_palettes")
}

impl Palette {
    pub fn of(ui: &egui::Ui) -> Palette {
        let dark = ui.visuals().dark_mode;
        ui.ctx().data(|d| {
            d.get_temp::<ActivePalettes>(active_palettes_id())
                .map(|ap| if dark { ap.dark } else { ap.light })
                .unwrap_or(if dark { DARK } else { LIGHT })
        })
    }

    pub fn for_ctx(ctx: &egui::Context) -> Palette {
        let dark = ctx.global_style().visuals.dark_mode;
        ctx.data(|d| {
            d.get_temp::<ActivePalettes>(active_palettes_id())
                .map(|ap| if dark { ap.dark } else { ap.light })
                .unwrap_or(if dark { DARK } else { LIGHT })
        })
    }
}

#[allow(dead_code)]
pub fn theme_revision(ctx: &egui::Context) -> u64 {
    ctx.data(|d| {
        d.get_temp::<ActivePalettes>(active_palettes_id())
            .map(|ap| ap.revision)
            .unwrap_or(0)
    })
}

fn apply_visuals(v: &mut egui::Visuals, is_dark: bool, p: Palette) {
    use egui::{CornerRadius, Stroke};

    v.interact_cursor = Some(egui::CursorIcon::PointingHand);
    v.panel_fill = p.panel_bg;
    v.window_fill = p.raised;
    v.window_stroke = Stroke::new(1.0, p.border);
    v.window_corner_radius = CornerRadius::same(Radius::LG as u8);
    v.menu_corner_radius = CornerRadius::same(Radius::LG as u8);
    let shadow_alpha = if is_dark { 110 } else { 28 };
    v.window_shadow = egui::Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(shadow_alpha),
    };
    v.popup_shadow = egui::Shadow {
        offset: [0, 4],
        blur: 14,
        spread: 0,
        color: Color32::from_black_alpha(shadow_alpha),
    };
    v.extreme_bg_color = p.bg;
    v.faint_bg_color = p.row_alt;
    v.hyperlink_color = p.accent;
    v.warn_fg_color = p.modified;
    v.error_fg_color = p.deleted;
    v.selection.bg_fill = p.selected;
    v.selection.stroke = Stroke::new(1.0, p.accent);

    let radius = CornerRadius::same(Radius::MD as u8);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = p.panel_bg;
    w.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
    w.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
    w.noninteractive.corner_radius = radius;
    for (state, fill) in [
        (&mut w.inactive, p.control),
        (&mut w.hovered, p.hover),
        (&mut w.active, p.selected),
        (&mut w.open, p.hover),
    ] {
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.bg_stroke = Stroke::new(1.0, p.border);
        state.fg_stroke = Stroke::new(1.0, p.text);
        state.corner_radius = radius;
        state.expansion = 0.0;
    }
    w.inactive.bg_fill = p.bg;
    w.hovered.bg_stroke = Stroke::new(1.0, p.accent.gamma_multiply(0.55));
    w.active.bg_stroke = Stroke::new(1.0, p.accent);
}

/// Apply light and dark palettes to egui visuals, store them in context data, and bump revision.
pub fn apply_palettes(ctx: &egui::Context, light: Palette, dark: Palette) {
    use egui::Theme;

    ctx.data_mut(|d| {
        let revision = d
            .get_temp::<ActivePalettes>(active_palettes_id())
            .map(|ap| ap.revision.saturating_add(1))
            .unwrap_or(1);
        d.insert_temp(
            active_palettes_id(),
            ActivePalettes {
                light,
                dark,
                revision,
            },
        );
    });

    for (theme, p) in [(Theme::Light, light), (Theme::Dark, dark)] {
        ctx.style_mut_of(theme, |s| {
            apply_visuals(&mut s.visuals, theme == Theme::Dark, p);
        });
    }
}

/// Apply spacing, typography, and widget visuals to both light and dark egui styles.
pub fn setup(ctx: &egui::Context) {
    use egui::{FontFamily, FontId, Margin, TextStyle, Theme, vec2};

    for theme in [Theme::Light, Theme::Dark] {
        ctx.style_mut_of(theme, |s| {
            s.text_styles = [
                (
                    TextStyle::Heading,
                    FontId::new(TextSize::LG, FontFamily::Proportional),
                ),
                (
                    TextStyle::Body,
                    FontId::new(TextSize::MD, FontFamily::Proportional),
                ),
                (
                    TextStyle::Button,
                    FontId::new(TextSize::MD, FontFamily::Proportional),
                ),
                (
                    TextStyle::Small,
                    FontId::new(TextSize::SM, FontFamily::Proportional),
                ),
                (
                    TextStyle::Monospace,
                    FontId::new(TextSize::SM, FontFamily::Monospace),
                ),
            ]
            .into();

            s.spacing.item_spacing = vec2(Space::SM, Space::XS);
            s.spacing.button_padding = vec2(10.0, 5.0);
            s.spacing.interact_size.y = 26.0;
            s.spacing.menu_margin = Margin::same(Space::SM as i8);
            s.spacing.window_margin = Margin::same(Space::LG as i8);
            s.spacing.scroll = egui::style::ScrollStyle {
                bar_width: 6.0,
                floating_width: 4.0,
                bar_inner_margin: 1.0,
                bar_outer_margin: 2.0,
                ..egui::style::ScrollStyle::floating()
            };
            s.interaction.selectable_labels = false;
        });
    }
    apply_palettes(ctx, LIGHT, DARK);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::ConnectionGroupMeta;
    use nightdb_core::model::ConnectionConfig;
    use std::collections::HashMap;

    #[test]
    fn effective_color_defaults_to_red_for_prod_and_allows_override() {
        let mut conn = ConnectionConfig::new_sqlite("OLO2G prod", "");
        conn.group = "Prod".to_string();
        let meta = HashMap::new();

        assert_eq!(
            effective_connection_tab_color(&conn, &meta),
            Some(TabColor::Red)
        );

        // Explicit connection color overrides Prod default.
        conn.color = 5; // Purple
        assert_eq!(
            effective_connection_tab_color(&conn, &meta),
            Some(TabColor::Purple)
        );
    }

    #[test]
    fn effective_color_inherits_group_meta_before_env() {
        let mut conn = ConnectionConfig::new_sqlite("custom", "");
        conn.group = "TeamA".to_string();
        let mut meta = HashMap::new();
        meta.insert(
            "TeamA".to_string(),
            ConnectionGroupMeta {
                color: 1, // Blue
                ..Default::default()
            },
        );
        assert_eq!(
            effective_connection_tab_color(&conn, &meta),
            Some(TabColor::Blue)
        );

        // Neutral when no color, no group color, and no known environment.
        conn.group.clear();
        assert_eq!(effective_connection_tab_color(&conn, &meta), None);
    }

    #[test]
    fn env_tab_color_maps_staging_and_test() {
        assert_eq!(env_tab_color("Staging"), Some(TabColor::Amber));
        assert_eq!(env_tab_color("Test"), Some(TabColor::Green));
        assert_eq!(env_tab_color("Dev"), Some(TabColor::Blue));
        assert_eq!(env_tab_color("Local"), Some(TabColor::Teal));
        assert_eq!(env_tab_color("Other"), None);
    }
}
