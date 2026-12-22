//! Fonts and the other display choices which drawing code needs everywhere.
//! Windows system fonts are loaded at runtime, keeping egui's built-ins as fallback.
use egui::{FontData, FontDefinitions, FontFamily, FontId, FontTweak};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, OnceLock, RwLock};

use crate::theme::TextSize;

const SEMIBOLD: &str = "semibold";
const GRID: &str = "grid";

/// Families showing the not yet applied choices in the settings dialog.
pub const PREVIEW: [&str; 3] = ["preview-ui", "preview-editor", "preview-grid"];

pub const SIZE_MIN: f32 = 9.0;
pub const SIZE_MAX: f32 = 24.0;
pub const ROW_MIN: f32 = 20.0;
pub const ROW_MAX: f32 = 44.0;

pub const DEFAULT_UI_FAMILY: &str = "Segoe UI";
pub const DEFAULT_EDITOR_FAMILY: &str = "Consolas";

/// One of the three configurable fonts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FontChoice {
    /// Installed family name; empty means the default of that role.
    pub family: String,
    pub size: f32,
    pub bold: bool,
}

impl Default for FontChoice {
    fn default() -> Self {
        Self::sized(TextSize::MD)
    }
}

impl FontChoice {
    fn sized(size: f32) -> Self {
        Self {
            family: String::new(),
            size,
            bold: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    pub ui_font: FontChoice,
    /// SQL editor, scripts, JSON and every other fixed width text.
    pub editor_font: FontChoice,
    pub grid_font: FontChoice,
    /// Editor line height as a multiple of the font size.
    pub line_spacing: f32,
    pub line_numbers: bool,
    pub highlight_occurrences: bool,
    pub row_height: f32,
    pub striped_rows: bool,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            ui_font: FontChoice::sized(TextSize::MD),
            editor_font: FontChoice::sized(TextSize::MD),
            grid_font: FontChoice::sized(TextSize::MD - 0.5),
            line_spacing: 1.55,
            line_numbers: true,
            highlight_occurrences: true,
            row_height: 26.0,
            striped_rows: true,
        }
    }
}

fn current_lock() -> &'static RwLock<Appearance> {
    static CURRENT: OnceLock<RwLock<Appearance>> = OnceLock::new();
    CURRENT.get_or_init(Default::default)
}

fn with<T>(read: impl FnOnce(&Appearance) -> T) -> T {
    read(&current_lock().read().unwrap_or_else(|e| e.into_inner()))
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}

/// Font of the SQL and script editor.
pub fn editor() -> FontId {
    FontId::monospace(with(|a| a.editor_font.size))
}

pub fn editor_line_height() -> f32 {
    with(|a| a.editor_font.size * a.line_spacing)
}

pub fn line_numbers() -> bool {
    with(|a| a.line_numbers)
}

pub fn highlight_occurrences() -> bool {
    with(|a| a.highlight_occurrences)
}

/// Font of the data grid cells.
pub fn grid() -> FontId {
    FontId::new(with(|a| a.grid_font.size), FontFamily::Name(GRID.into()))
}

/// Height of one grid row; never smaller than its text needs.
pub fn row_height() -> f32 {
    with(|a| a.row_height.max((a.grid_font.size * 1.6).ceil()))
}

pub fn striped_rows() -> bool {
    with(|a| a.striped_rows)
}

/// One face of an installed font file.
#[derive(Clone)]
struct Face {
    path: std::path::PathBuf,
    index: u32,
}

pub struct Family {
    pub name: String,
    regular: Face,
    bold: Option<Face>,
}

/// Fonts installed in Windows, for all users and for this one.
pub fn installed() -> &'static [Family] {
    static FAMILIES: OnceLock<Vec<Family>> = OnceLock::new();
    FAMILIES.get_or_init(|| {
        let dir = windows_fonts_dir();
        let mut faces = std::collections::BTreeMap::new();
        for (value, file) in font_registry() {
            let path = dir.join(file);
            let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase());
            if !matches!(ext.as_deref(), Some("ttf" | "otf" | "ttc")) {
                continue;
            }
            // "Cambria & Cambria Math (TrueType)": one collection, two faces.
            let names = value.rsplit_once(" (").map_or(value.as_str(), |(n, _)| n);
            for (index, name) in names.split(" & ").enumerate() {
                let face = Face {
                    path: path.clone(),
                    index: index as u32,
                };
                faces.insert(name.trim().to_string(), face);
            }
        }
        faces
            .iter()
            .filter(|(name, _)| {
                ![" Bold", " Italic", " Oblique"]
                    .iter()
                    .any(|s| name.ends_with(s))
            })
            .map(|(name, face)| Family {
                name: name.clone(),
                regular: face.clone(),
                bold: faces.get(&format!("{name} Bold")).cloned(),
            })
            .collect()
    })
}

pub fn has_bold(name: &str) -> bool {
    installed()
        .iter()
        .any(|f| f.name == name && f.bold.is_some())
}

fn windows_fonts_dir() -> std::path::PathBuf {
    std::env::var_os("WINDIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| "C:\\Windows".into())
        .join("Fonts")
}

/// Name and file of every font registered for all users and for this one.
#[cfg(windows)]
fn font_registry() -> Vec<(String, String)> {
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ, RegCloseKey, RegEnumValueW,
        RegOpenKeyExW,
    };
    let path: Vec<u16> = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Fonts\0"
        .encode_utf16()
        .collect();
    let mut out = Vec::new();
    for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        let mut key: HKEY = std::ptr::null_mut();
        // SAFETY: NUL terminated path and a place for the handle.
        if unsafe { RegOpenKeyExW(root, path.as_ptr(), 0, KEY_READ, &mut key) } != 0 {
            continue;
        }
        for index in 0.. {
            let mut name = [0u16; 512];
            let mut data = [0u16; 1024];
            let (mut name_len, mut bytes, mut kind) =
                (name.len() as u32, size_of_val(&data) as u32, 0);
            // SAFETY: both buffers have the stated sizes.
            let status = unsafe {
                RegEnumValueW(
                    key,
                    index,
                    name.as_mut_ptr(),
                    &mut name_len,
                    std::ptr::null(),
                    &mut kind,
                    data.as_mut_ptr().cast(),
                    &mut bytes,
                )
            };
            if status != 0 {
                break;
            }
            if kind == REG_SZ {
                let file = String::from_utf16_lossy(&data[..bytes as usize / 2]);
                out.push((
                    String::from_utf16_lossy(&name[..name_len as usize]),
                    file.trim_end_matches('\0').to_string(),
                ));
            }
        }
        // SAFETY: the handle was opened above.
        unsafe { RegCloseKey(key) };
    }
    out
}

#[cfg(not(windows))]
fn font_registry() -> Vec<(String, String)> {
    Vec::new()
}

/// The file of the chosen font, `None` when it is missing or unreadable.
fn load(family: &str, bold: bool) -> Option<FontData> {
    let family = installed().iter().find(|f| f.name == family)?;
    let face = bold
        .then_some(family.bold.as_ref())
        .flatten()
        .unwrap_or(&family.regular);
    let bytes = std::fs::read(&face.path).ok()?;
    // egui panics on a font it cannot parse.
    skrifa::FontRef::from_index(&bytes, face.index).ok()?;
    let mut data = FontData::from_owned(bytes);
    data.index = face.index;
    Some(data)
}

/// Puts a font in front of `fallback` and registers the result as `family`.
/// `scale` enlarges only the glyphs of this family.
fn register(
    fonts: &mut FontDefinitions,
    family: FontFamily,
    fallback: &[String],
    data: Option<FontData>,
    scale: f32,
) {
    let mut stack = fallback.to_vec();
    if let Some(data) = data {
        let key = format!("{family}");
        let data = data.tweak(FontTweak {
            scale,
            ..Default::default()
        });
        fonts.font_data.insert(key.clone(), Arc::new(data));
        stack.insert(0, key);
    }
    fonts.families.insert(family, stack);
}

fn or_default<'a>(family: &'a str, default: &'a str) -> &'a str {
    if family.is_empty() { default } else { family }
}

/// Registers the applied fonts and those previewed in the settings.
pub fn set_fonts(ctx: &egui::Context, applied: &Appearance, preview: &Appearance) {
    let mut fonts = FontDefinitions::default();
    let builtin = |family| fonts.families.get(&family).cloned().unwrap_or_default();
    let mut proportional = builtin(FontFamily::Proportional);
    let mut monospace = builtin(FontFamily::Monospace);

    // Segoe UI stands in for a missing choice and for missing glyphs.
    let dir = windows_fonts_dir();
    let mut load_file = |name: &str, file: &str| -> bool {
        let Ok(bytes) = std::fs::read(dir.join(file)) else {
            return false;
        };
        fonts
            .font_data
            .insert(name.to_owned(), Arc::new(FontData::from_owned(bytes)));
        true
    };
    if load_file("segoe", "segoeui.ttf") {
        proportional.insert(0, "segoe".into());
    }
    if load_file("segoe-symbol", "seguisym.ttf") {
        proportional.push("segoe-symbol".into());
        monospace.push("segoe-symbol".into());
    }
    if load_file("consolas", "consola.ttf") {
        monospace.insert(0, "consolas".into());
    }

    // Interface text sizes are fixed in the code, so the font itself is scaled.
    let ui = &applied.ui_font;
    let ui_family = or_default(&ui.family, DEFAULT_UI_FAMILY);
    let scale = ui.size / TextSize::MD;
    register(
        &mut fonts,
        FontFamily::Proportional,
        &proportional,
        load(ui_family, ui.bold),
        scale,
    );
    let semibold = if ui.family.is_empty() {
        std::fs::read(dir.join("seguisb.ttf")).ok().map(FontData::from_owned)
    } else {
        load(ui_family, true)
    };
    register(
        &mut fonts,
        FontFamily::Name(SEMIBOLD.into()),
        &proportional,
        semibold.or_else(|| load(ui_family, ui.bold)),
        scale,
    );

    let editor = &applied.editor_font;
    let editor_data = load(
        or_default(&editor.family, DEFAULT_EDITOR_FAMILY),
        editor.bold,
    );
    register(&mut fonts, FontFamily::Monospace, &monospace, editor_data, 1.0);

    let grid = &applied.grid_font;
    let grid_data = load(or_default(&grid.family, DEFAULT_UI_FAMILY), grid.bold);
    register(
        &mut fonts,
        FontFamily::Name(GRID.into()),
        &proportional,
        grid_data,
        1.0,
    );

    for (index, (choice, default, fallback)) in [
        (&preview.ui_font, DEFAULT_UI_FAMILY, &proportional),
        (&preview.editor_font, DEFAULT_EDITOR_FAMILY, &monospace),
        (&preview.grid_font, DEFAULT_UI_FAMILY, &proportional),
    ]
    .into_iter()
    .enumerate()
    {
        let data = load(or_default(&choice.family, default), choice.bold);
        register(
            &mut fonts,
            FontFamily::Name(PREVIEW[index].into()),
            fallback,
            data,
            1.0,
        );
    }
    ctx.set_fonts(fonts);
}

/// Puts the chosen fonts, sizes and display options into use.
pub fn apply(ctx: &egui::Context, appearance: &Appearance) {
    *current_lock().write().unwrap_or_else(|e| e.into_inner()) = appearance.clone();
    set_fonts(ctx, appearance, appearance);
    let size = appearance.editor_font.size;
    ctx.all_styles_mut(|s| {
        s.text_styles
            .insert(egui::TextStyle::Monospace, FontId::monospace(size - 1.0));
    });
}

/// Registers the fonts currently in use; for a context which has none yet.
#[cfg(test)]
pub fn install(ctx: &egui::Context) {
    let current = with(Clone::clone);
    set_fonts(ctx, &current, &current);
}
