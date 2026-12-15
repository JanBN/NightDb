//! VS Code theme parser (JSONC), Palette mapper, syntect Theme converter, and local theme store.
use crate::theme::{DARK, LIGHT, Palette};
use egui::Color32;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;
use syntect::highlighting::{
    Color as SyntectColor, FontStyle, ScopeSelectors, StyleModifier, Theme as SyntectTheme,
    ThemeItem, ThemeSet, ThemeSettings,
};
use zip::ZipArchive;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeKind {
    Dark,
    Light,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeSource {
    Builtin,
    Local,
    OpenVsx { extension_id: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThemeEntry {
    pub id: String,
    pub name: String,
    pub kind: ThemeKind,
    pub source: ThemeSource,
    pub pack_dir_name: Option<String>,
    pub rel_path: PathBuf,
}

#[derive(Clone)]
#[allow(dead_code)]
pub struct LoadedTheme {
    pub id: String,
    pub name: String,
    pub kind: ThemeKind,
    pub source: ThemeSource,
    pub palette: Palette,
    pub syntect_theme: SyntectTheme,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawVsCodeTheme {
    #[serde(default)]
    name: Option<String>,
    #[serde(default, rename = "type")]
    theme_type: Option<String>,
    #[serde(default)]
    include: Option<String>,
    #[serde(default)]
    colors: HashMap<String, String>,
    #[serde(default)]
    token_colors: Vec<TokenColorRule>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
enum ScopeField {
    Single(String),
    Multiple(Vec<String>),
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TokenColorSettings {
    #[serde(default)]
    foreground: Option<String>,
    #[serde(default)]
    background: Option<String>,
    #[serde(default)]
    font_style: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct TokenColorRule {
    #[serde(default)]
    #[allow(dead_code)]
    name: Option<String>,
    #[serde(default)]
    scope: Option<ScopeField>,
    #[serde(default)]
    settings: TokenColorSettings,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct PackageJson {
    #[serde(default)]
    contributes: Option<PackageContributes>,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct PackageContributes {
    #[serde(default)]
    themes: Vec<PackageThemeEntry>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PackageThemeEntry {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    ui_theme: Option<String>,
    #[serde(default)]
    path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PackMeta {
    extension_id: String,
}

const META_FILE_NAME: &str = ".nightgit-meta.json";

/// Returns the directory where installed themes are stored.
pub fn themes_dir() -> Option<PathBuf> {
    let base = std::env::var("APPDATA")
        .or_else(|_| std::env::var("XDG_CONFIG_HOME"))
        .or_else(|_| std::env::var("HOME").map(|h| format!("{h}/.config")))
        .ok()?;
    Some(PathBuf::from(base).join("NightDB").join("themes"))
}

/// Strip `//` line comments, `/* ... */` block comments (respecting string literals),
/// and trailing commas before `}` or `]` from JSONC input.
pub fn strip_jsonc(input: &str) -> String {
    let no_comments = strip_comments(input);
    strip_trailing_commas(&no_comments)
}

fn strip_comments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    let mut in_string = false;
    let mut escaped = false;

    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }

        if c == '"' {
            in_string = true;
            out.push(c);
        } else if c == '/' {
            match chars.peek() {
                Some('/') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if next == '\n' {
                            out.push('\n');
                            break;
                        }
                    }
                }
                Some('*') => {
                    chars.next();
                    while let Some(next) = chars.next() {
                        if next == '\n' {
                            out.push('\n');
                        } else if next == '*' && chars.peek() == Some(&'/') {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => out.push(c),
            }
        } else {
            out.push(c);
        }
    }

    out
}

fn strip_trailing_commas(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    let mut in_string = false;
    let mut escaped = false;

    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }

        if c == '"' {
            in_string = true;
            out.push(c);
        } else if c == ',' {
            let mut clone = chars.clone();
            let mut is_trailing = false;
            while let Some(&ahead) = clone.peek() {
                if ahead.is_whitespace() {
                    clone.next();
                } else {
                    is_trailing = ahead == '}' || ahead == ']';
                    break;
                }
            }
            if !is_trailing {
                out.push(',');
            }
        } else {
            out.push(c);
        }
    }

    out
}

/// Parse `#RGB`, `#RGBA`, `#RRGGBB`, or `#RRGGBBAA` into `egui::Color32`.
pub fn parse_hex_color(s: &str) -> Option<Color32> {
    let s = s.trim();
    let hex = s.strip_prefix('#')?;
    let bytes = hex.as_bytes();

    let hex_nibble = |b: u8| -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    };

    let hex_pair = |hi: u8, lo: u8| -> Option<u8> { Some((hex_nibble(hi)? << 4) | hex_nibble(lo)?) };

    match bytes.len() {
        3 => {
            let r = hex_nibble(bytes[0])? * 17;
            let g = hex_nibble(bytes[1])? * 17;
            let b = hex_nibble(bytes[2])? * 17;
            Some(Color32::from_rgb(r, g, b))
        }
        4 => {
            let r = hex_nibble(bytes[0])? * 17;
            let g = hex_nibble(bytes[1])? * 17;
            let b = hex_nibble(bytes[2])? * 17;
            let a = hex_nibble(bytes[3])? * 17;
            Some(Color32::from_rgba_unmultiplied(r, g, b, a))
        }
        6 => {
            let r = hex_pair(bytes[0], bytes[1])?;
            let g = hex_pair(bytes[2], bytes[3])?;
            let b = hex_pair(bytes[4], bytes[5])?;
            Some(Color32::from_rgb(r, g, b))
        }
        8 => {
            let r = hex_pair(bytes[0], bytes[1])?;
            let g = hex_pair(bytes[2], bytes[3])?;
            let b = hex_pair(bytes[4], bytes[5])?;
            let a = hex_pair(bytes[6], bytes[7])?;
            Some(Color32::from_rgba_unmultiplied(r, g, b, a))
        }
        _ => None,
    }
}

fn parse_theme_kind(s: &str) -> Option<ThemeKind> {
    match s.trim().to_ascii_lowercase().as_str() {
        "light" | "hclight" | "hc-light" | "vs" => Some(ThemeKind::Light),
        "dark" | "hcdark" | "hc" | "hc-black" | "vs-dark" => Some(ThemeKind::Dark),
        _ => None,
    }
}

fn relative_luminance(c: Color32) -> f32 {
    let [r, g, b, _] = c.to_srgba_unmultiplied();
    (0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32) / 255.0
}

fn wcag_channel(c: u8) -> f32 {
    let v = c as f32 / 255.0;
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

fn wcag_luminance(c: Color32) -> f32 {
    let [r, g, b, _] = c.to_srgba_unmultiplied();
    0.2126 * wcag_channel(r) + 0.7152 * wcag_channel(g) + 0.0722 * wcag_channel(b)
}

pub fn contrast_ratio(a: Color32, b: Color32) -> f32 {
    let la = wcag_luminance(a);
    let lb = wcag_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

pub fn ensure_contrast(
    fg: Color32,
    bg: Color32,
    min_ratio: f32,
    fallback_dark: Color32,
    fallback_light: Color32,
) -> Color32 {
    if contrast_ratio(fg, bg) >= min_ratio {
        return fg;
    }
    if contrast_ratio(fallback_dark, bg) >= contrast_ratio(fallback_light, bg) {
        fallback_dark
    } else {
        fallback_light
    }
}

fn blend_over(fg: Color32, bg: Color32) -> Color32 {
    let [fr, fg_c, fb, fa] = fg.to_srgba_unmultiplied();
    if fa == 255 {
        return fg;
    }
    let [br, bg_c, bb, _] = bg.to_srgba_unmultiplied();
    let alpha = fa as f32 / 255.0;
    let inv = 1.0 - alpha;
    Color32::from_rgb(
        (fr as f32 * alpha + br as f32 * inv).round() as u8,
        (fg_c as f32 * alpha + bg_c as f32 * inv).round() as u8,
        (fb as f32 * alpha + bb as f32 * inv).round() as u8,
    )
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let [ar, ag, ab, _] = a.to_srgba_unmultiplied();
    let [br, bg, bb, _] = b.to_srgba_unmultiplied();
    let inv = 1.0 - t;
    Color32::from_rgb(
        (ar as f32 * inv + br as f32 * t).round() as u8,
        (ag as f32 * inv + bg as f32 * t).round() as u8,
        (ab as f32 * inv + bb as f32 * t).round() as u8,
    )
}

fn shift_luminance(c: Color32, kind: ThemeKind, amount: f32) -> Color32 {
    let target = match kind {
        ThemeKind::Dark => Color32::WHITE,
        ThemeKind::Light => Color32::BLACK,
    };
    lerp_color(c, target, amount)
}

fn contrast_text(bg: Color32) -> Color32 {
    if relative_luminance(bg) > 0.52 {
        Color32::from_rgb(0x11, 0x13, 0x17)
    } else {
        Color32::WHITE
    }
}

fn merge_raw_theme(base: RawVsCodeTheme, mut current: RawVsCodeTheme) -> RawVsCodeTheme {
    let mut merged_colors = base.colors;
    merged_colors.extend(current.colors);
    current.colors = merged_colors;

    let mut merged_tokens = base.token_colors;
    merged_tokens.extend(current.token_colors);
    current.token_colors = merged_tokens;

    if current.name.is_none() {
        current.name = base.name;
    }
    if current.theme_type.is_none() {
        current.theme_type = base.theme_type;
    }
    current
}

fn load_merged_raw_theme(path: &Path) -> Result<RawVsCodeTheme, String> {
    let mut visited = HashSet::new();
    load_merged_recursive(path, &mut visited)
}

fn load_merged_recursive(
    path: &Path,
    visited: &mut HashSet<PathBuf>,
) -> Result<RawVsCodeTheme, String> {
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if !visited.insert(canonical) {
        return Err(format!("Cyclic theme include detected at {}", path.display()));
    }

    let content = fs::read_to_string(path)
        .map_err(|e| format!("Failed to read theme {}: {e}", path.display()))?;
    let clean = strip_jsonc(&content);
    let mut current: RawVsCodeTheme = serde_json::from_str(&clean)
        .map_err(|e| format!("Failed to parse theme {}: {e}", path.display()))?;

    if let Some(include_rel) = current.include.take() {
        if let Some(parent_dir) = path.parent() {
            let include_path = parent_dir.join(&include_rel);
            if include_path.exists() {
                if let Ok(base) = load_merged_recursive(&include_path, visited) {
                    current = merge_raw_theme(base, current);
                }
            }
        }
    }

    Ok(current)
}

fn infer_theme_kind(raw: &RawVsCodeTheme, hint: Option<ThemeKind>) -> ThemeKind {
    if let Some(kind) = raw.theme_type.as_deref().and_then(parse_theme_kind) {
        return kind;
    }
    if let Some(bg_hex) = raw.colors.get("editor.background") {
        if let Some(bg) = parse_hex_color(bg_hex) {
            return if relative_luminance(bg) > 0.5 {
                ThemeKind::Light
            } else {
                ThemeKind::Dark
            };
        }
    }
    hint.unwrap_or(ThemeKind::Dark)
}

fn pick_color(colors: &HashMap<String, String>, keys: &[&str]) -> Option<Color32> {
    for key in keys {
        if let Some(hex) = colors.get(*key) {
            if let Some(c) = parse_hex_color(hex) {
                return Some(c);
            }
        }
    }
    None
}

fn map_colors_to_palette(colors: &HashMap<String, String>, kind: ThemeKind) -> Palette {
    let base = match kind {
        ThemeKind::Dark => DARK,
        ThemeKind::Light => LIGHT,
    };

    let bg = pick_color(colors, &["editor.background"])
        .map(|c| blend_over(c, base.bg))
        .unwrap_or(base.bg);

    let panel_bg = pick_color(colors, &["sideBar.background", "panel.background"])
        .map(|c| blend_over(c, bg))
        .unwrap_or_else(|| shift_luminance(bg, kind, 0.04));

    let raised = pick_color(
        colors,
        &[
            "editorWidget.background",
            "menu.background",
            "dropdown.background",
        ],
    )
    .map(|c| blend_over(c, panel_bg))
    .unwrap_or(panel_bg);

    let control = pick_color(colors, &["button.secondaryBackground", "input.background"])
        .map(|c| blend_over(c, bg))
        .unwrap_or(bg);

    let text = pick_color(colors, &["editor.foreground", "foreground"])
        .map(|c| blend_over(c, bg))
        .unwrap_or(base.text);
    let text = ensure_contrast(text, bg, 4.5, LIGHT.text, DARK.text);

    let text_dim = pick_color(colors, &["descriptionForeground", "sideBarTitle.foreground"])
        .map(|c| blend_over(c, bg))
        .unwrap_or_else(|| lerp_color(text, bg, 0.42));
    let text_dim = ensure_contrast(text_dim, bg, 3.0, LIGHT.text_dim, DARK.text_dim);

    let hover = pick_color(colors, &["list.hoverBackground"])
        .map(|c| blend_over(c, bg))
        .unwrap_or_else(|| lerp_color(bg, text, 0.08));

    let selected = pick_color(
        colors,
        &[
            "list.activeSelectionBackground",
            "editor.selectionBackground",
        ],
    )
    .map(|c| blend_over(c, bg))
    .unwrap_or(base.selected);

    let border = pick_color(
        colors,
        &[
            "panel.border",
            "sideBar.border",
            "editorGroup.border",
            "widget.border",
        ],
    )
    .map(|c| blend_over(c, bg))
    .unwrap_or(base.border);

    let button_bg = pick_color(colors, &["button.background"]).map(|c| blend_over(c, bg));
    let focus_border = pick_color(colors, &["focusBorder"]).map(|c| blend_over(c, bg));
    let link_fg = pick_color(colors, &["textLink.foreground"]).map(|c| blend_over(c, bg));

    let accent = focus_border
        .or(link_fg)
        .or(button_bg)
        .unwrap_or(base.accent);
    let accent = ensure_contrast(accent, bg, 3.0, LIGHT.accent, DARK.accent);

    let accent_fill = button_bg
        .or(focus_border)
        .unwrap_or(accent);

    let accent_text = contrast_text(accent_fill);

    let danger_fill = pick_color(colors, &["errorForeground", "editorError.foreground"])
        .map(|c| blend_over(c, bg))
        .unwrap_or(base.danger_fill);

    let success_fill = pick_color(
        colors,
        &[
            "testing.iconPassed",
            "gitDecoration.addedResourceForeground",
        ],
    )
    .map(|c| blend_over(c, bg))
    .unwrap_or(base.success_fill);

    let modified = pick_color(colors, &["gitDecoration.modifiedResourceForeground"])
        .map(|c| blend_over(c, bg))
        .unwrap_or(base.modified);

    let added = pick_color(colors, &["gitDecoration.addedResourceForeground"])
        .map(|c| blend_over(c, bg))
        .unwrap_or(base.added);

    let deleted = pick_color(colors, &["gitDecoration.deletedResourceForeground"])
        .map(|c| blend_over(c, bg))
        .unwrap_or(base.deleted);

    let conflict = pick_color(colors, &["gitDecoration.conflictingResourceForeground"])
        .map(|c| blend_over(c, bg))
        .unwrap_or(base.conflict);

    let statusbar_bg = pick_color(colors, &["statusBar.background"])
        .map(|c| blend_over(c, bg))
        .unwrap_or(panel_bg);

    let statusbar_text = pick_color(colors, &["statusBar.foreground"])
        .map(|c| blend_over(c, statusbar_bg))
        .unwrap_or(text_dim);
    let statusbar_text = ensure_contrast(statusbar_text, statusbar_bg, 3.0, LIGHT.text, DARK.text);

    let tab_active_bg = pick_color(colors, &["tab.activeBackground"])
        .map(|c| blend_over(c, bg))
        .unwrap_or(bg);

    let diff_added_bg = pick_color(
        colors,
        &[
            "diffEditor.insertedLineBackground",
            "diffEditor.insertedTextBackground",
        ],
    )
    .map(|c| blend_over(c, bg))
    .unwrap_or_else(|| lerp_color(bg, added, 0.13));

    let diff_removed_bg = pick_color(
        colors,
        &[
            "diffEditor.removedLineBackground",
            "diffEditor.removedTextBackground",
        ],
    )
    .map(|c| blend_over(c, bg))
    .unwrap_or_else(|| lerp_color(bg, deleted, 0.13));

    Palette {
        bg,
        panel_bg,
        raised,
        control,
        hover,
        selected,
        border,
        text,
        text_dim,
        accent,
        accent_fill,
        accent_text,
        danger_fill,
        success_fill,
        modified,
        added,
        deleted,
        conflict,
        info: conflict,
        row_alt: lerp_color(
            bg,
            if kind == ThemeKind::Dark {
                Color32::WHITE
            } else {
                Color32::BLACK
            },
            0.03,
        ),
        statusbar_bg,
        statusbar_text,
        tab_active_bg,
        diff_added_bg,
        diff_removed_bg,
    }
}

fn to_syntect_color(c: Color32) -> SyntectColor {
    let [r, g, b, a] = c.to_srgba_unmultiplied();
    SyntectColor { r, g, b, a }
}

fn parse_font_style(s: &str) -> FontStyle {
    let mut style = FontStyle::empty();
    for part in s.split_whitespace() {
        match part.to_ascii_lowercase().as_str() {
            "bold" => style |= FontStyle::BOLD,
            "italic" => style |= FontStyle::ITALIC,
            "underline" => style |= FontStyle::UNDERLINE,
            _ => {}
        }
    }
    style
}

fn convert_to_syntect_theme(raw: &RawVsCodeTheme, palette: &Palette) -> SyntectTheme {
    let mut settings = ThemeSettings::default();
    settings.foreground = Some(to_syntect_color(
        pick_color(&raw.colors, &["editor.foreground", "foreground"]).unwrap_or(palette.text),
    ));
    settings.background = Some(to_syntect_color(
        pick_color(&raw.colors, &["editor.background"]).unwrap_or(palette.bg),
    ));
    settings.caret = pick_color(&raw.colors, &["editorCursor.foreground"]).map(to_syntect_color);
    settings.selection =
        pick_color(&raw.colors, &["editor.selectionBackground"]).map(to_syntect_color);
    settings.line_highlight =
        pick_color(&raw.colors, &["editor.lineHighlightBackground"]).map(to_syntect_color);

    let mut scopes = Vec::with_capacity(raw.token_colors.len());
    for rule in &raw.token_colors {
        let fg = rule
            .settings
            .foreground
            .as_deref()
            .and_then(parse_hex_color)
            .map(to_syntect_color);
        let bg = rule
            .settings
            .background
            .as_deref()
            .and_then(parse_hex_color)
            .map(to_syntect_color);
        let font_style = rule
            .settings
            .font_style
            .as_deref()
            .map(parse_font_style);

        if fg.is_none() && bg.is_none() && font_style.is_none() {
            continue;
        }

        let style = StyleModifier {
            foreground: fg,
            background: bg,
            font_style,
        };

        let Some(scope_field) = &rule.scope else {
            // Global settings rule without scope: apply foreground/background if not already set
            if settings.foreground.is_none() {
                settings.foreground = fg;
            }
            if settings.background.is_none() {
                settings.background = bg;
            }
            continue;
        };

        let scope_str = match scope_field {
            ScopeField::Single(s) => s.clone(),
            ScopeField::Multiple(list) => list.join(", "),
        };
        if scope_str.trim().is_empty() {
            continue;
        }

        if let Ok(selectors) = ScopeSelectors::from_str(&scope_str) {
            scopes.push(ThemeItem {
                scope: selectors,
                style,
            });
        } else {
            // Try each comma-separated selector individually so one bad selector doesn't drop the whole rule
            for part in scope_str.split(',') {
                let trimmed = part.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Ok(selectors) = ScopeSelectors::from_str(trimmed) {
                    scopes.push(ThemeItem {
                        scope: selectors,
                        style,
                    });
                }
            }
        }
    }

    SyntectTheme {
        name: raw.name.clone(),
        author: None,
        settings,
        scopes,
    }
}

fn slugify(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut last_dash = false;
    for c in input.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "theme".to_string()
    } else {
        out
    }
}

fn sanitize_pack_name(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for c in input.chars() {
        if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
            out.push(c);
        } else {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('.');
    if trimmed.is_empty() {
        "pack".to_string()
    } else {
        trimmed.to_string()
    }
}

fn normalize_zip_rel_path(raw: &str) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    let trimmed = raw.trim().replace('\\', "/");
    let stripped = trimmed.strip_prefix("./").unwrap_or(&trimmed);
    for comp in Path::new(stripped).components() {
        match comp {
            Component::Normal(p) => out.push(p),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if out.as_os_str().is_empty() {
        None
    } else {
        Some(out)
    }
}

fn path_to_zip_key(path: &Path) -> String {
    path.components()
        .filter_map(|c| match c {
            Component::Normal(p) => Some(p.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn find_zip_entry_case_insensitive(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    target: &str,
) -> Option<String> {
    let target_lower = target.to_ascii_lowercase();
    for i in 0..archive.len() {
        if let Ok(file) = archive.by_index(i) {
            let name = file.name().replace('\\', "/");
            if name.eq_ignore_ascii_case(&target_lower) {
                return Some(file.name().to_string());
            }
        }
    }
    None
}

fn read_zip_entry_bytes(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    name: &str,
) -> Result<Vec<u8>, String> {
    let mut file = archive
        .by_name(name)
        .map_err(|e| format!("Missing archive entry {name}: {e}"))?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)
        .map_err(|e| format!("Failed reading archive entry {name}: {e}"))?;
    Ok(buf)
}

fn resolve_theme_label(
    t: &PackageThemeEntry,
    rel: &Path,
    nls: &HashMap<String, String>,
) -> String {
    let raw_label = t
        .label
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| t.id.as_deref())
        .unwrap_or("");
    let resolved_nls = raw_label
        .strip_prefix('%')
        .and_then(|s| s.strip_suffix('%'))
        .and_then(|k| nls.get(k))
        .map(|s| s.as_str());
    resolved_nls
        .or_else(|| {
            if raw_label.is_empty()
                || (raw_label.starts_with('%') && raw_label.ends_with('%'))
            {
                None
            } else {
                Some(raw_label)
            }
        })
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            rel.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Theme")
                .to_string()
        })
}

fn unique_theme_slug(label: &str, used_slugs: &mut HashSet<String>) -> String {
    let mut slug = slugify(label);
    if !used_slugs.insert(slug.clone()) {
        let mut idx = 2;
        while !used_slugs.insert(format!("{slug}-{idx}")) {
            idx += 1;
        }
        slug = format!("{slug}-{idx}");
    }
    slug
}

fn load_merged_raw_theme_from_zip(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    rel_path: &Path,
    visited: &mut HashSet<String>,
    depth: usize,
) -> Result<RawVsCodeTheme, String> {
    if depth > 8 {
        return Err("Maximum theme include depth exceeded".to_string());
    }
    let rel_key = path_to_zip_key(rel_path);
    if !visited.insert(rel_key.to_ascii_lowercase()) {
        return Err(format!("Cyclic theme include detected at {rel_key}"));
    }

    let zip_target = format!("extension/{rel_key}");
    let actual_zip_name = find_zip_entry_case_insensitive(archive, &zip_target)
        .ok_or_else(|| format!("Missing archive entry {zip_target}"))?;
    let file_bytes = read_zip_entry_bytes(archive, &actual_zip_name)?;
    let text = String::from_utf8(file_bytes)
        .map_err(|e| format!("Theme {rel_key} is not valid UTF-8: {e}"))?;
    let mut current: RawVsCodeTheme = serde_json::from_str(&strip_jsonc(&text))
        .map_err(|e| format!("Failed to parse theme {rel_key}: {e}"))?;

    if let Some(include_rel) = current.include.take() {
        if let Some(parent_rel) = rel_path.parent() {
            let combined = parent_rel.join(&include_rel);
            if let Some(norm) = normalize_zip_rel_path(&combined.to_string_lossy()) {
                if let Ok(base) = load_merged_raw_theme_from_zip(archive, &norm, visited, depth + 1)
                {
                    current = merge_raw_theme(base, current);
                }
            }
        }
    }

    Ok(current)
}

/// Parse and convert all contributed color themes inside a `.vsix` archive purely in memory
/// (without writing anything to disk) for live preview.
pub fn preview_vsix_bytes(extension_id: &str, bytes: &[u8]) -> Result<Vec<LoadedTheme>, String> {
    let cursor = Cursor::new(bytes);
    let mut archive =
        ZipArchive::new(cursor).map_err(|e| format!("Invalid VSIX archive: {e}"))?;

    let pkg_zip_name = find_zip_entry_case_insensitive(&mut archive, "extension/package.json")
        .ok_or_else(|| "VSIX archive does not contain extension/package.json".to_string())?;
    let pkg_bytes = read_zip_entry_bytes(&mut archive, &pkg_zip_name)?;
    let pkg_str = String::from_utf8(pkg_bytes)
        .map_err(|e| format!("package.json is not valid UTF-8: {e}"))?;
    let pkg: PackageJson = serde_json::from_str(&strip_jsonc(&pkg_str))
        .map_err(|e| format!("Failed to parse package.json: {e}"))?;

    let themes = pkg.contributes.map(|c| c.themes).unwrap_or_default();
    if themes.is_empty() {
        return Ok(Vec::new());
    }

    let nls: HashMap<String, String> =
        find_zip_entry_case_insensitive(&mut archive, "extension/package.nls.json")
            .and_then(|name| read_zip_entry_bytes(&mut archive, &name).ok())
            .and_then(|b| String::from_utf8(b).ok())
            .and_then(|s| serde_json::from_str::<HashMap<String, String>>(&strip_jsonc(&s)).ok())
            .unwrap_or_default();

    let mut loaded = Vec::new();
    let mut used_slugs = HashSet::new();

    for t in &themes {
        let Some(rel_path) = normalize_zip_rel_path(&t.path) else {
            continue;
        };
        let mut visited = HashSet::new();
        let Ok(raw) = load_merged_raw_theme_from_zip(&mut archive, &rel_path, &mut visited, 0)
        else {
            continue;
        };
        let label = resolve_theme_label(t, &rel_path, &nls);
        let slug = unique_theme_slug(&label, &mut used_slugs);
        let hint = t.ui_theme.as_deref().and_then(parse_theme_kind);
        let kind = infer_theme_kind(&raw, hint);
        let palette = map_colors_to_palette(&raw.colors, kind);
        let syntect_theme = convert_to_syntect_theme(&raw, &palette);

        loaded.push(LoadedTheme {
            id: format!("vsx:{extension_id}:{slug}"),
            name: label,
            kind,
            source: ThemeSource::OpenVsx {
                extension_id: extension_id.to_string(),
            },
            palette,
            syntect_theme,
        });
    }

    Ok(loaded)
}

/// Install a `.vsix` extension archive into `dir`, extracting only `package.json`
/// and the contributed theme `.json` files (plus any `include`d `.json` files).
pub fn install_vsix_bytes(
    dir: &Path,
    extension_id: &str,
    bytes: &[u8],
) -> Result<Vec<ThemeEntry>, String> {
    let cursor = Cursor::new(bytes);
    let mut archive =
        ZipArchive::new(cursor).map_err(|e| format!("Invalid VSIX archive: {e}"))?;

    let pkg_zip_name = find_zip_entry_case_insensitive(&mut archive, "extension/package.json")
        .ok_or_else(|| "VSIX archive does not contain extension/package.json".to_string())?;
    let pkg_bytes = read_zip_entry_bytes(&mut archive, &pkg_zip_name)?;
    let pkg_str = String::from_utf8(pkg_bytes)
        .map_err(|e| format!("package.json is not valid UTF-8: {e}"))?;
    let pkg: PackageJson = serde_json::from_str(&strip_jsonc(&pkg_str))
        .map_err(|e| format!("Failed to parse package.json: {e}"))?;

    let themes = pkg
        .contributes
        .map(|c| c.themes)
        .unwrap_or_default();
    if themes.is_empty() {
        return Err("This package does not contain any VS Code color themes (it may be an icon or language extension).".to_string());
    }

    let pack_dir_name = format!("vsx_{}", sanitize_pack_name(extension_id));
    let pack_dir = dir.join(&pack_dir_name);
    if pack_dir.exists() {
        fs::remove_dir_all(&pack_dir)
            .map_err(|e| format!("Failed to replace existing pack: {e}"))?;
    }
    fs::create_dir_all(&pack_dir)
        .map_err(|e| format!("Failed to create pack directory: {e}"))?;

    fs::write(pack_dir.join("package.json"), pkg_str.as_bytes())
        .map_err(|e| format!("Failed to write package.json: {e}"))?;
    if let Some(nls_zip_name) =
        find_zip_entry_case_insensitive(&mut archive, "extension/package.nls.json")
    {
        if let Ok(nls_bytes) = read_zip_entry_bytes(&mut archive, &nls_zip_name) {
            let _ = fs::write(pack_dir.join("package.nls.json"), &nls_bytes);
        }
    }

    let meta = PackMeta {
        extension_id: extension_id.to_string(),
    };
    if let Ok(meta_json) = serde_json::to_string(&meta) {
        let _ = fs::write(pack_dir.join(META_FILE_NAME), meta_json);
    }

    let mut extracted_files = HashSet::new();
    let mut queue: Vec<PathBuf> = Vec::new();
    let mut entries = Vec::new();
    let mut used_slugs = HashSet::new();

    for t in &themes {
        let Some(rel_path) = normalize_zip_rel_path(&t.path) else {
            continue;
        };
        queue.push(rel_path.clone());

        let base_label = t
            .label
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| t.id.as_deref())
            .unwrap_or_else(|| {
                rel_path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Theme")
            });
        let mut slug = slugify(base_label);
        if !used_slugs.insert(slug.clone()) {
            let mut idx = 2;
            while !used_slugs.insert(format!("{slug}-{idx}")) {
                idx += 1;
            }
            slug = format!("{slug}-{idx}");
        }

        let kind = t
            .ui_theme
            .as_deref()
            .and_then(parse_theme_kind)
            .unwrap_or(ThemeKind::Dark);

        entries.push(ThemeEntry {
            id: format!("vsx:{extension_id}:{slug}"),
            name: base_label.to_string(),
            kind,
            source: ThemeSource::OpenVsx {
                extension_id: extension_id.to_string(),
            },
            pack_dir_name: Some(pack_dir_name.clone()),
            rel_path: PathBuf::from(&pack_dir_name).join(&rel_path),
        });
    }

    while let Some(rel_path) = queue.pop() {
        let rel_key = path_to_zip_key(&rel_path);
        if !extracted_files.insert(rel_key.clone()) {
            continue;
        }
        let zip_target = format!("extension/{rel_key}");
        let Some(actual_zip_name) = find_zip_entry_case_insensitive(&mut archive, &zip_target)
        else {
            continue;
        };
        let Ok(file_bytes) = read_zip_entry_bytes(&mut archive, &actual_zip_name) else {
            continue;
        };

        let dest = pack_dir.join(&rel_path);
        if let Some(parent) = dest.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(&dest, &file_bytes);

        if let Ok(text) = std::str::from_utf8(&file_bytes) {
            if let Ok(raw) = serde_json::from_str::<RawVsCodeTheme>(&strip_jsonc(text)) {
                if let Some(inc) = raw.include {
                    if let Some(parent_rel) = rel_path.parent() {
                        let combined = parent_rel.join(&inc);
                        if let Some(norm) = normalize_zip_rel_path(&combined.to_string_lossy()) {
                            queue.push(norm);
                        }
                    }
                }
            }
        }
    }

    if entries.is_empty() {
        let _ = fs::remove_dir_all(&pack_dir);
        return Err("This package does not contain any VS Code color themes (it may be an icon or language extension).".to_string());
    }

    Ok(entries)
}

/// Install a standalone VS Code `.json` / `.jsonc` theme file into `dir`.
pub fn install_json_file(dir: &Path, src_path: &Path) -> Result<ThemeEntry, String> {
    let raw = load_merged_raw_theme(src_path)?;
    let kind = infer_theme_kind(&raw, None);

    let file_name = src_path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| "Invalid theme file name".to_string())?;
    let safe_name = sanitize_pack_name(file_name);

    fs::create_dir_all(dir).map_err(|e| format!("Failed to create themes dir: {e}"))?;
    let dest = dir.join(&safe_name);
    fs::copy(src_path, &dest).map_err(|e| format!("Failed to copy theme file: {e}"))?;

    let name = raw
        .name
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            Path::new(&safe_name)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Custom Theme")
                .to_string()
        });

    Ok(ThemeEntry {
        id: format!("local:{safe_name}"),
        name,
        kind,
        source: ThemeSource::Local,
        pack_dir_name: Some(safe_name.clone()),
        rel_path: PathBuf::from(safe_name),
    })
}

/// Delete an installed theme pack directory or standalone theme file from `dir`.
pub fn delete_theme_pack(dir: &Path, pack_dir_name: &str) -> Result<(), String> {
    let mut comps = Path::new(pack_dir_name).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => {}
        _ => return Err("Invalid theme pack name".to_string()),
    }

    let target = dir.join(pack_dir_name);
    if !target.exists() {
        return Ok(());
    }
    if target.is_dir() {
        fs::remove_dir_all(&target).map_err(|e| format!("Failed to remove theme pack: {e}"))
    } else {
        fs::remove_file(&target).map_err(|e| format!("Failed to remove theme file: {e}"))
    }
}

/// Discover all installed themes under `dir`.
pub fn list_installed_themes(dir: &Path) -> Vec<ThemeEntry> {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return Vec::new();
    };

    let mut entries = Vec::new();
    for item in read_dir.flatten() {
        let path = item.path();
        let Some(file_name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if path.is_dir() {
            let pkg_path = path.join("package.json");
            if !pkg_path.exists() {
                continue;
            }
            let Ok(pkg_str) = fs::read_to_string(&pkg_path) else {
                continue;
            };
            let Ok(pkg) = serde_json::from_str::<PackageJson>(&strip_jsonc(&pkg_str)) else {
                continue;
            };
            let meta = fs::read_to_string(path.join(META_FILE_NAME))
                .ok()
                .and_then(|s| serde_json::from_str::<PackMeta>(&s).ok());
            let nls: HashMap<String, String> = fs::read_to_string(path.join("package.nls.json"))
                .ok()
                .and_then(|s| serde_json::from_str::<HashMap<String, String>>(&strip_jsonc(&s)).ok())
                .unwrap_or_default();

            let themes = pkg.contributes.map(|c| c.themes).unwrap_or_default();
            let mut used_slugs = HashSet::new();
            for t in themes {
                let Some(rel) = normalize_zip_rel_path(&t.path) else {
                    continue;
                };
                if !path.join(&rel).exists() {
                    continue;
                }
                let label = resolve_theme_label(&t, &rel, &nls);

                let kind = t
                    .ui_theme
                    .as_deref()
                    .and_then(parse_theme_kind)
                    .unwrap_or(ThemeKind::Dark);

                let (id, source) = if let Some(m) = &meta {
                    let slug = unique_theme_slug(&label, &mut used_slugs);
                    (
                        format!("vsx:{}:{slug}", m.extension_id),
                        ThemeSource::OpenVsx {
                            extension_id: m.extension_id.clone(),
                        },
                    )
                } else {
                    let rel_str = path_to_zip_key(&PathBuf::from(file_name).join(&rel));
                    (format!("local:{rel_str}"), ThemeSource::Local)
                };

                entries.push(ThemeEntry {
                    id,
                    name: label,
                    kind,
                    source,
                    pack_dir_name: Some(file_name.to_string()),
                    rel_path: PathBuf::from(file_name).join(rel),
                });
            }
        } else if path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json") || ext.eq_ignore_ascii_case("jsonc"))
        {
            if let Ok(raw) = load_merged_raw_theme(&path) {
                let kind = infer_theme_kind(&raw, None);
                let name = raw
                    .name
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| {
                        path.file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("Custom Theme")
                            .to_string()
                    });
                entries.push(ThemeEntry {
                    id: format!("local:{file_name}"),
                    name,
                    kind,
                    source: ThemeSource::Local,
                    pack_dir_name: Some(file_name.to_string()),
                    rel_path: PathBuf::from(file_name),
                });
            }
        }
    }

    entries.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.id.cmp(&b.id)));
    entries
}

fn builtin_syntect_theme(kind: ThemeKind) -> SyntectTheme {
    let ts = ThemeSet::load_defaults();
    let key = match kind {
        ThemeKind::Dark => "base16-ocean.dark",
        ThemeKind::Light => "InspiredGitHub",
    };
    ts.themes
        .get(key)
        .cloned()
        .or_else(|| ts.themes.values().next().cloned())
        .unwrap_or_default()
}

/// Load a theme by ID (`"builtin:dark"`, `"builtin:light"`, or an installed theme ID).
pub fn load_theme_by_id(dir: &Path, id: &str) -> Option<LoadedTheme> {
    match id {
        "builtin:dark" => {
            return Some(LoadedTheme {
                id: "builtin:dark".to_string(),
                name: "NightGit Dark".to_string(),
                kind: ThemeKind::Dark,
                source: ThemeSource::Builtin,
                palette: DARK,
                syntect_theme: builtin_syntect_theme(ThemeKind::Dark),
            });
        }
        "builtin:light" => {
            return Some(LoadedTheme {
                id: "builtin:light".to_string(),
                name: "NightGit Light".to_string(),
                kind: ThemeKind::Light,
                source: ThemeSource::Builtin,
                palette: LIGHT,
                syntect_theme: builtin_syntect_theme(ThemeKind::Light),
            });
        }
        _ => {}
    }

    let entry = list_installed_themes(dir).into_iter().find(|e| e.id == id)?;
    let full_path = dir.join(&entry.rel_path);
    let raw = load_merged_raw_theme(&full_path).ok()?;
    let kind = infer_theme_kind(&raw, Some(entry.kind));
    let palette = map_colors_to_palette(&raw.colors, kind);
    let syntect_theme = convert_to_syntect_theme(&raw, &palette);

    Some(LoadedTheme {
        id: entry.id,
        name: entry.name,
        kind,
        source: entry.source,
        palette,
        syntect_theme,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nightgit_test_{name}_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn strip_jsonc_handles_comments_strings_and_trailing_commas() {
        let input = r#"{
            // line comment
            "url": "https://example.com//not-a-comment",
            "block_in_str": "/* also not a comment */",
            /* block
               comment */
            "arr": [1, 2, 3, ],
            "nested": { "a": true, },
        }"#;
        let stripped = strip_jsonc(input);
        let parsed: serde_json::Value = serde_json::from_str(&stripped).unwrap();
        assert_eq!(parsed["url"], "https://example.com//not-a-comment");
        assert_eq!(parsed["block_in_str"], "/* also not a comment */");
        assert_eq!(parsed["arr"], serde_json::json!([1, 2, 3]));
        assert_eq!(parsed["nested"]["a"], true);
    }

    #[test]
    fn parse_hex_color_formats() {
        assert_eq!(parse_hex_color("#fff"), Some(Color32::from_rgb(255, 255, 255)));
        assert_eq!(parse_hex_color("#abc"), Some(Color32::from_rgb(0xaa, 0xbb, 0xcc)));
        assert_eq!(
            parse_hex_color("#1234"),
            Some(Color32::from_rgba_unmultiplied(0x11, 0x22, 0x33, 0x44))
        );
        assert_eq!(
            parse_hex_color("#1e222a"),
            Some(Color32::from_rgb(0x1e, 0x22, 0x2a))
        );
        assert_eq!(
            parse_hex_color("#1e222a80"),
            Some(Color32::from_rgba_unmultiplied(0x1e, 0x22, 0x2a, 0x80))
        );
        assert_eq!(parse_hex_color("not-a-hex"), None);
        assert_eq!(parse_hex_color("#12345"), None);
    }

    #[test]
    fn include_merging_and_cycle_protection() {
        let dir = temp_dir("include_merge");
        let base_path = dir.join("base.json");
        let child_path = dir.join("child.json");

        fs::write(
            &base_path,
            r##"{
                "type": "dark",
                "colors": {
                    "editor.background": "#101010",
                    "editor.foreground": "#eeeeee"
                },
                "tokenColors": [
                    { "scope": "comment", "settings": { "foreground": "#888888" } }
                ]
            }"##,
        )
        .unwrap();

        fs::write(
            &child_path,
            r##"{
                "name": "Child Theme",
                "include": "./base.json",
                "colors": {
                    "editor.background": "#202020"
                },
                "tokenColors": [
                    { "scope": ["keyword", "storage"], "settings": { "foreground": "#ff0000", "fontStyle": "bold" } }
                ]
            }"##,
        )
        .unwrap();

        let merged = load_merged_raw_theme(&child_path).unwrap();
        assert_eq!(merged.name.as_deref(), Some("Child Theme"));
        assert_eq!(merged.colors.get("editor.background").map(String::as_str), Some("#202020"));
        assert_eq!(merged.colors.get("editor.foreground").map(String::as_str), Some("#eeeeee"));
        assert_eq!(merged.token_colors.len(), 2);

        // Cycle test
        let cyc_a = dir.join("a.json");
        let cyc_b = dir.join("b.json");
        fs::write(&cyc_a, r#"{ "include": "./b.json", "colors": {} }"#).unwrap();
        fs::write(&cyc_b, r#"{ "include": "./a.json", "colors": {} }"#).unwrap();
        let res = load_merged_raw_theme(&cyc_a);
        assert!(res.is_ok()); // Cycle breaks cleanly without stack overflow

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn palette_mapping_and_syntect_conversion() {
        let raw_json = r##"{
            "name": "Test Dark",
            "type": "dark",
            "colors": {
                "editor.background": "#181825",
                "editor.foreground": "#cdd6f4",
                "sideBar.background": "#11111b",
                "button.background": "#89b4fa",
                "gitDecoration.addedResourceForeground": "#a6e3a1"
            },
            "tokenColors": [
                {
                    "scope": "comment, punctuation.definition.comment",
                    "settings": { "foreground": "#6c7086", "fontStyle": "italic" }
                },
                {
                    "scope": ["keyword", "storage.type"],
                    "settings": { "foreground": "#cba6f7", "fontStyle": "bold" }
                },
                {
                    "scope": "",
                    "settings": { "foreground": "#ff0000" }
                }
            ]
        }"##;
        let raw: RawVsCodeTheme = serde_json::from_str(&strip_jsonc(raw_json)).unwrap();
        let kind = infer_theme_kind(&raw, None);
        assert_eq!(kind, ThemeKind::Dark);

        let palette = map_colors_to_palette(&raw.colors, kind);
        assert_eq!(palette.bg, Color32::from_rgb(0x18, 0x18, 0x25));
        assert_eq!(palette.panel_bg, Color32::from_rgb(0x11, 0x11, 0x1b));
        assert_eq!(palette.text, Color32::from_rgb(0xcd, 0xd6, 0xf4));
        assert_eq!(palette.accent_fill, Color32::from_rgb(0x89, 0xb4, 0xfa));
        assert_eq!(palette.added, Color32::from_rgb(0xa6, 0xe3, 0xa1));
        // Bright accent_fill (#89b4fa) should get dark contrast text
        assert_eq!(palette.accent_text, Color32::from_rgb(0x11, 0x13, 0x17));

        let syntect_theme = convert_to_syntect_theme(&raw, &palette);
        assert_eq!(
            syntect_theme.settings.background,
            Some(SyntectColor { r: 0x18, g: 0x18, b: 0x25, a: 0xff })
        );
        assert_eq!(syntect_theme.scopes.len(), 2);
        assert_eq!(syntect_theme.scopes[0].style.font_style, Some(FontStyle::ITALIC));
        assert_eq!(syntect_theme.scopes[1].style.font_style, Some(FontStyle::BOLD));
    }

    #[test]
    fn vsix_extraction_and_store_lifecycle() {
        let dir = temp_dir("vsix_store");

        // Build an in-memory .vsix zip
        let mut buf = Vec::new();
        {
            let mut zip = ZipWriter::new(Cursor::new(&mut buf));
            let opts = SimpleFileOptions::default();

            zip.start_file("extension/package.json", opts).unwrap();
            zip.write_all(
                br#"{
                    "name": "catppuccin",
                    "contributes": {
                        "themes": [
                            {
                                "label": "Catppuccin Mocha",
                                "uiTheme": "vs-dark",
                                "path": "./themes/mocha.json"
                            }
                        ]
                    }
                }"#,
            )
            .unwrap();

            zip.start_file("extension/themes/mocha.json", opts).unwrap();
            zip.write_all(
                br##"{
                    "name": "Catppuccin Mocha",
                    "include": "./base.json",
                    "colors": {
                        "editor.background": "#1e1e2e"
                    }
                }"##,
            )
            .unwrap();

            zip.start_file("extension/themes/base.json", opts).unwrap();
            zip.write_all(
                br##"{
                    "type": "dark",
                    "colors": {
                        "editor.foreground": "#cdd6f4"
                    },
                    "tokenColors": [
                        { "scope": "comment", "settings": { "foreground": "#6c7086" } }
                    ]
                }"##,
            )
            .unwrap();

            zip.start_file("extension/README.md", opts).unwrap();
            zip.write_all(b"Should not be extracted").unwrap();
            zip.finish().unwrap();
        }

        let installed = install_vsix_bytes(&dir, "catppuccin.catppuccin-vsc", &buf).unwrap();
        assert_eq!(installed.len(), 1);
        assert_eq!(installed[0].id, "vsx:catppuccin.catppuccin-vsc:catppuccin-mocha");
        assert_eq!(installed[0].kind, ThemeKind::Dark);

        // README.md should not have been extracted
        assert!(!dir.join("vsx_catppuccin.catppuccin-vsc/README.md").exists());

        // List & load
        let listed = list_installed_themes(&dir);
        assert_eq!(listed.len(), 1);
        let loaded = load_theme_by_id(&dir, &installed[0].id).unwrap();
        assert_eq!(loaded.palette.bg, Color32::from_rgb(0x1e, 0x1e, 0x2e));
        assert_eq!(loaded.palette.text, Color32::from_rgb(0xcd, 0xd6, 0xf4));
        assert_eq!(loaded.syntect_theme.scopes.len(), 1);

        // Builtin themes also load
        assert!(load_theme_by_id(&dir, "builtin:dark").is_some());
        assert!(load_theme_by_id(&dir, "builtin:light").is_some());

        // Delete pack
        delete_theme_pack(&dir, installed[0].pack_dir_name.as_deref().unwrap()).unwrap();
        assert!(list_installed_themes(&dir).is_empty());

        // Install standalone JSONC file from a separate source directory
        let src_dir = temp_dir("json_src");
        let src_json = src_dir.join("my_custom.jsonc");
        fs::write(
            &src_json,
            r##"{
                // custom theme
                "name": "My Custom Light",
                "type": "light",
                "colors": { "editor.background": "#fafafa", },
            }"##,
        )
        .unwrap();
        let local_entry = install_json_file(&dir, &src_json).unwrap();
        assert_eq!(local_entry.id, "local:my_custom.jsonc");
        assert_eq!(local_entry.kind, ThemeKind::Light);
        let loaded_local = load_theme_by_id(&dir, &local_entry.id).unwrap();
        assert_eq!(loaded_local.palette.bg, Color32::from_rgb(0xfa, 0xfa, 0xfa));

        let _ = fs::remove_dir_all(&src_dir);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn contrast_enforcement_and_new_mappings() {
        // Low-contrast dark theme: dark text/dim/accent/statusbar_text on dark backgrounds
        let mut colors = HashMap::new();
        colors.insert("editor.background".to_string(), "#181825".to_string());
        colors.insert("editor.foreground".to_string(), "#222233".to_string());
        colors.insert("descriptionForeground".to_string(), "#242436".to_string());
        colors.insert("focusBorder".to_string(), "#202030".to_string());
        colors.insert("statusBar.background".to_string(), "#11111b".to_string());
        colors.insert("statusBar.foreground".to_string(), "#1a1a28".to_string());
        colors.insert("tab.activeBackground".to_string(), "#1e1e2e".to_string());
        colors.insert("diffEditor.insertedLineBackground".to_string(), "#a6e3a120".to_string());
        colors.insert("diffEditor.removedLineBackground".to_string(), "#f38ba820".to_string());

        let palette = map_colors_to_palette(&colors, ThemeKind::Dark);
        assert_eq!(palette.statusbar_bg, Color32::from_rgb(0x11, 0x11, 0x1b));
        assert_eq!(palette.tab_active_bg, Color32::from_rgb(0x1e, 0x1e, 0x2e));
        assert!(contrast_ratio(palette.text, palette.bg) >= 4.5);
        assert!(contrast_ratio(palette.text_dim, palette.bg) >= 3.0);
        assert!(contrast_ratio(palette.accent, palette.bg) >= 3.0);
        assert!(contrast_ratio(palette.statusbar_text, palette.statusbar_bg) >= 3.0);
        // Diff backgrounds should be blended over bg, not equal to raw bg
        assert_ne!(palette.diff_added_bg, palette.bg);
        assert_ne!(palette.diff_removed_bg, palette.bg);
    }

    #[test]
    fn preview_vsix_bytes_in_memory_with_nls_and_include() {
        use std::io::Write;
        use zip::write::SimpleFileOptions;

        let mut buf = Vec::new();
        {
            let mut zip = zip::ZipWriter::new(Cursor::new(&mut buf));
            let opts = SimpleFileOptions::default();

            zip.start_file("extension/package.json", opts).unwrap();
            zip.write_all(
                br#"{
                    "contributes": {
                        "themes": [
                            { "label": "%theme.dark.label%", "uiTheme": "vs-dark", "path": "./themes/dark.json" },
                            { "label": "Light Variant", "uiTheme": "vs", "path": "./themes/light.json" }
                        ]
                    }
                }"#,
            )
            .unwrap();

            zip.start_file("extension/package.nls.json", opts).unwrap();
            zip.write_all(br#"{ "theme.dark.label": "Midnight Resolved" }"#)
                .unwrap();

            zip.start_file("extension/themes/base.json", opts).unwrap();
            zip.write_all(
                br##"{
                    "colors": {
                        "editor.background": "#101218",
                        "editor.foreground": "#e0e4ec"
                    },
                    "tokenColors": [
                        { "scope": "keyword", "settings": { "foreground": "#ff79c6" } }
                    ]
                }"##,
            )
            .unwrap();

            zip.start_file("extension/themes/dark.json", opts).unwrap();
            zip.write_all(
                br##"{
                    "include": "./base.json",
                    "colors": {
                        "focusBorder": "#50fa7b"
                    }
                }"##,
            )
            .unwrap();

            zip.start_file("extension/themes/light.json", opts).unwrap();
            zip.write_all(
                br##"{
                    "type": "light",
                    "colors": {
                        "editor.background": "#fafafa",
                        "editor.foreground": "#222222"
                    }
                }"##,
            )
            .unwrap();

            zip.finish().unwrap();
        }

        let themes = preview_vsix_bytes("acme.midnight", &buf).unwrap();
        assert_eq!(themes.len(), 2);

        assert_eq!(themes[0].id, "vsx:acme.midnight:midnight-resolved");
        assert_eq!(themes[0].name, "Midnight Resolved");
        assert_eq!(themes[0].kind, ThemeKind::Dark);
        assert_eq!(themes[0].palette.bg, Color32::from_rgb(0x10, 0x12, 0x18));
        assert_eq!(themes[0].palette.accent, Color32::from_rgb(0x50, 0xfa, 0x7b));
        assert!(!themes[0].syntect_theme.scopes.is_empty());

        assert_eq!(themes[1].name, "Light Variant");
        assert_eq!(themes[1].kind, ThemeKind::Light);
        assert_eq!(themes[1].palette.bg, Color32::from_rgb(0xfa, 0xfa, 0xfa));

        // Icon-only / empty contributes.themes returns Ok(vec![])
        let mut empty_buf = Vec::new();
        {
            let mut zip = zip::ZipWriter::new(Cursor::new(&mut empty_buf));
            let opts = SimpleFileOptions::default();
            zip.start_file("extension/package.json", opts).unwrap();
            zip.write_all(br#"{ "name": "icon-pack" }"#).unwrap();
            zip.finish().unwrap();
        }
        let empty = preview_vsix_bytes("acme.icons", &empty_buf).unwrap();
        assert!(empty.is_empty());
    }
}
