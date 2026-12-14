//! Load Windows system fonts at runtime, keeping egui's built-ins as fallback.
use egui::{FontData, FontDefinitions, FontFamily};
use std::sync::Arc;

const SEMIBOLD: &str = "semibold";

pub fn semibold(size: f32) -> egui::FontId {
    egui::FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}

pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let dir = std::env::var_os("WINDIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| "C:\\Windows".into())
        .join("Fonts");

    let mut load = |name: &str, file: &str| -> bool {
        let Ok(bytes) = std::fs::read(dir.join(file)) else {
            return false;
        };
        fonts
            .font_data
            .insert(name.to_owned(), Arc::new(FontData::from_owned(bytes)));
        true
    };
    let ui = load("segoe", "segoeui.ttf");
    let bold = load("segoe-semibold", "seguisb.ttf");
    let symbols = load("segoe-symbol", "seguisym.ttf");
    let mono = load("consolas", "consola.ttf");

    let proportional = fonts.families.entry(FontFamily::Proportional).or_default();
    if ui {
        proportional.insert(0, "segoe".into());
    }
    if symbols {
        proportional.push("segoe-symbol".into());
    }
    let mut semi = proportional.clone();
    if bold {
        semi.insert(0, "segoe-semibold".into());
    }
    fonts.families.insert(FontFamily::Name(SEMIBOLD.into()), semi);

    let monospace = fonts.families.entry(FontFamily::Monospace).or_default();
    if mono {
        monospace.insert(0, "consolas".into());
    }
    if symbols {
        monospace.push("segoe-symbol".into());
    }
    ctx.set_fonts(fonts);
}
