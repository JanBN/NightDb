//! Theme Browser: VS Code-style left sidebar for installed & Open VSX themes,
//! plus a right detail view with color/code preview, screenshots, and README.
use crate::NightDbApp;
use crate::fonts::semibold;
use crate::markdown::{self, Block};
use crate::open_vsx::{self, OpenVsxThemeExt, SearchPage, SortBy};
use crate::theme::{DARK, LIGHT, Palette, Radius, Space, TextSize, ThemeMode};
use crate::widgets;
use crate::vscode_theme::{
    LoadedTheme, ThemeKind, ThemeSource, delete_theme_pack, install_json_file,
    install_vsix_bytes, list_installed_themes, load_theme_by_id, preview_vsix_bytes, themes_dir,
};
use crate::widgets::Pointer as _;
use egui::{
    Color32, ColorImage, FontFamily, FontId, Frame, Key, Margin, RichText, Stroke, TextureHandle,
    TextureOptions, text::LayoutJob, vec2,
};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};
use syntect::highlighting::Theme as SyntectTheme;

const SEARCH_DEBOUNCE: Duration = Duration::from_millis(350);
const PAGE_SIZE: usize = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ThemeFilter {
    All,
    #[default]
    ColorThemes,
    InstalledOnly,
}

impl ThemeFilter {
    pub const ALL: [ThemeFilter; 3] = [
        ThemeFilter::All,
        ThemeFilter::ColorThemes,
        ThemeFilter::InstalledOnly,
    ];

    pub fn label(&self) -> &'static str {
        match self {
            ThemeFilter::All => "All",
            ThemeFilter::ColorThemes => "Color Themes",
            ThemeFilter::InstalledOnly => "Installed Only",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum KindFilter {
    #[default]
    All,
    Dark,
    Light,
}

impl KindFilter {
    pub const ALL: [KindFilter; 3] = [KindFilter::All, KindFilter::Dark, KindFilter::Light];

    pub fn label(&self) -> &'static str {
        match self {
            KindFilter::All => "All",
            KindFilter::Dark => "Dark",
            KindFilter::Light => "Light",
        }
    }
}

pub struct InstalledThemeItem {
    pub id: String,
    pub name: String,
    pub kind: ThemeKind,
    pub source: ThemeSource,
    pub pack_dir_name: Option<String>,
    pub palette: Palette,
    pub syntect_theme: SyntectTheme,
}

#[derive(Clone, PartialEq)]
pub enum SelectedTheme {
    Installed(String),
    OpenVsx(OpenVsxThemeExt),
}

type SearchResult = Result<SearchPage, String>;
type InstallResult = (String, Result<Vec<(String, ThemeKind)>, String>);
type ReadmeResult = (String, Result<(String, String), String>);
type ImageResult = (String, String, Result<(Vec<u8>, u32, u32), String>);
type IconResult = (String, Result<(Vec<u8>, u32, u32), String>);
type PreviewResult = (String, Result<Vec<LoadedTheme>, String>);

pub struct ThemeBrowserState {
    pub open: bool,
    pub installed: Vec<InstalledThemeItem>,
    pub installed_ext_ids: HashSet<String>,
    pub search_query: String,
    pub filter: ThemeFilter,
    pub kind_filter: KindFilter,
    pub live_preview: bool,
    pub live_preview_dirty: bool,
    pub scroll_to_selected: bool,
    pub sort_by: SortBy,
    pub search_results: Vec<OpenVsxThemeExt>,
    pub total_size: usize,
    pub search_append: bool,
    pub search_debounce_deadline: Option<Instant>,
    pub search_rx: Option<Receiver<SearchResult>>,
    pub search_error: Option<String>,
    pub initial_search_done: bool,
    pub install_rx: Option<Receiver<InstallResult>>,
    pub installing_id: Option<String>,
    pub last_installed_theme: Option<(String, ThemeKind, String)>,
    pub status_msg: Option<(bool, String)>,
    pub selected: Option<SelectedTheme>,
    pub detail_key: Option<String>,
    pub detail_readme: Option<Vec<Block>>,
    pub detail_readme_loading: bool,
    pub detail_readme_rx: Option<Receiver<ReadmeResult>>,
    pub detail_images: Vec<(String, TextureHandle)>,
    pub detail_images_rx: Option<Receiver<ImageResult>>,
    pub detail_icon: Option<(String, TextureHandle)>,
    pub detail_icon_rx: Option<Receiver<IconResult>>,
    pub preview_cache: HashMap<String, Vec<LoadedTheme>>,
    pub preview_loading_id: Option<String>,
    pub preview_rx: Option<Receiver<PreviewResult>>,
    pub preview_variant_idx: usize,
}

impl Default for ThemeBrowserState {
    fn default() -> Self {
        Self::new()
    }
}

impl ThemeBrowserState {
    pub fn new() -> Self {
        let mut state = Self {
            open: false,
            installed: Vec::new(),
            installed_ext_ids: HashSet::new(),
            search_query: String::new(),
            filter: ThemeFilter::ColorThemes,
            kind_filter: KindFilter::All,
            live_preview: true,
            live_preview_dirty: false,
            scroll_to_selected: false,
            sort_by: SortBy::Downloads,
            search_results: Vec::new(),
            total_size: 0,
            search_append: false,
            search_debounce_deadline: None,
            search_rx: None,
            search_error: None,
            initial_search_done: false,
            install_rx: None,
            installing_id: None,
            last_installed_theme: None,
            status_msg: None,
            selected: None,
            detail_key: None,
            detail_readme: None,
            detail_readme_loading: false,
            detail_readme_rx: None,
            detail_images: Vec::new(),
            detail_images_rx: None,
            detail_icon: None,
            detail_icon_rx: None,
            preview_cache: HashMap::new(),
            preview_loading_id: None,
            preview_rx: None,
            preview_variant_idx: 0,
        };
        state.refresh_installed();
        state
    }

    pub fn refresh_installed(&mut self) {
        let mut items = Vec::new();
        let mut ext_ids = HashSet::new();

        let empty_dir = PathBuf::new();
        let builtin_dark_syntect = load_theme_by_id(&empty_dir, "builtin:dark")
            .map(|l| l.syntect_theme)
            .unwrap_or_default();
        let builtin_light_syntect = load_theme_by_id(&empty_dir, "builtin:light")
            .map(|l| l.syntect_theme)
            .unwrap_or_default();

        items.push(InstalledThemeItem {
            id: "builtin:dark".to_string(),
            name: "NightGit Dark".to_string(),
            kind: ThemeKind::Dark,
            source: ThemeSource::Builtin,
            pack_dir_name: None,
            palette: DARK,
            syntect_theme: builtin_dark_syntect,
        });
        items.push(InstalledThemeItem {
            id: "builtin:light".to_string(),
            name: "NightGit Light".to_string(),
            kind: ThemeKind::Light,
            source: ThemeSource::Builtin,
            pack_dir_name: None,
            palette: LIGHT,
            syntect_theme: builtin_light_syntect,
        });

        if let Some(dir) = themes_dir() {
            for entry in list_installed_themes(&dir) {
                if let ThemeSource::OpenVsx { ref extension_id } = entry.source {
                    ext_ids.insert(extension_id.clone());
                }
                let loaded = load_theme_by_id(&dir, &entry.id);
                let (palette, syntect_theme) = match loaded {
                    Some(l) => (l.palette, l.syntect_theme),
                    None => (
                        match entry.kind {
                            ThemeKind::Dark => DARK,
                            ThemeKind::Light => LIGHT,
                        },
                        SyntectTheme::default(),
                    ),
                };
                items.push(InstalledThemeItem {
                    id: entry.id,
                    name: entry.name,
                    kind: entry.kind,
                    source: entry.source,
                    pack_dir_name: entry.pack_dir_name,
                    palette,
                    syntect_theme,
                });
            }
        }

        self.installed = items;
        self.installed_ext_ids = ext_ids;
    }

    fn start_search(&mut self, ctx: &egui::Context, append: bool) {
        let query = self.search_query.clone();
        let sort = self.sort_by;
        let offset = if append { self.search_results.len() } else { 0 };
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        self.search_debounce_deadline = None;
        self.search_append = append;
        self.search_rx = Some(rx);
        self.search_error = None;
        self.initial_search_done = true;

        std::thread::spawn(move || {
            let res = open_vsx::search_themes(&query, sort, PAGE_SIZE, offset);
            let _ = tx.send(res);
            ctx.request_repaint();
        });
    }

    fn start_install(&mut self, ctx: &egui::Context, ext: &OpenVsxThemeExt) {
        let Some(dir) = themes_dir() else {
            self.status_msg = Some((false, "Could not resolve themes directory".to_string()));
            return;
        };
        let ext_id = ext.extension_id();
        let url = ext.download_url.clone();
        let display_name = ext.display_name.clone();
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();

        self.installing_id = Some(ext_id.clone());
        self.install_rx = Some(rx);
        self.last_installed_theme = None;
        self.status_msg = Some((true, format!("Downloading {display_name}…")));

        std::thread::spawn(move || {
            let res = (|| {
                let bytes = open_vsx::download_vsix(&url)?;
                let entries = install_vsix_bytes(&dir, &ext_id, &bytes)?;
                Ok(entries.into_iter().map(|e| (e.id, e.kind)).collect())
            })();
            let _ = tx.send((ext_id, res));
            ctx.request_repaint();
        });
    }

    fn maybe_start_preview(&mut self, ctx: &egui::Context, ext: &OpenVsxThemeExt) {
        let ext_id = ext.extension_id();
        if !self.live_preview
            || self.preview_cache.contains_key(&ext_id)
            || self.installed_ext_ids.contains(&ext_id)
            || self.preview_loading_id.as_deref() == Some(&ext_id)
        {
            return;
        }
        let url = ext.download_url.clone();
        let (tx, rx) = mpsc::channel();
        self.preview_loading_id = Some(ext_id.clone());
        self.preview_rx = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let res = (|| {
                let bytes = open_vsx::download_vsix(&url)?;
                preview_vsix_bytes(&ext_id, &bytes)
            })();
            let _ = tx.send((ext_id, res));
            ctx.request_repaint();
        });
    }

    fn load_detail(&mut self, ctx: &egui::Context, ext: &OpenVsxThemeExt) {
        self.maybe_start_preview(ctx, ext);

        let key = format!("openvsx:{}", ext.extension_id());
        if self.detail_key.as_deref() == Some(&key) {
            return;
        }
        self.detail_key = Some(key.clone());
        self.preview_variant_idx = 0;
        self.detail_readme = None;
        self.detail_readme_loading = true;
        self.detail_images.clear();
        self.detail_images_rx = None;
        self.detail_icon = None;
        self.detail_icon_rx = None;

        let (tx, rx) = mpsc::channel();
        self.detail_readme_rx = Some(rx);
        let ns = ext.namespace.clone();
        let name = ext.name.clone();
        let ver = ext.version.clone();
        let ctx_readme = ctx.clone();
        let key_readme = key.clone();
        std::thread::spawn(move || {
            let res = open_vsx::fetch_readme(&ns, &name, &ver);
            let _ = tx.send((key_readme, res));
            ctx_readme.request_repaint();
        });

        if let Some(icon_url) = ext.icon_url.clone() {
            let (tx_icon, rx_icon) = mpsc::channel();
            self.detail_icon_rx = Some(rx_icon);
            let ctx_icon = ctx.clone();
            std::thread::spawn(move || {
                let res = open_vsx::fetch_image_rgba(&icon_url);
                let _ = tx_icon.send((key, res));
                ctx_icon.request_repaint();
            });
        }
    }

    fn poll_background(&mut self, ctx: &egui::Context) -> Option<LoadedTheme> {
        let mut ready_preview: Option<LoadedTheme> = None;
        if let Some(rx) = &self.search_rx {
            if let Ok(res) = rx.try_recv() {
                self.search_rx = None;
                let append = self.search_append;
                self.search_append = false;
                match res {
                    Ok(page) => {
                        if append {
                            self.search_results.extend(page.extensions);
                        } else {
                            self.search_results = page.extensions;
                        }
                        self.total_size = page.total_size;
                        self.search_error = None;
                    }
                    Err(e) => {
                        self.search_error = Some(e);
                    }
                }
            }
        }

        if let Some(rx) = &self.install_rx {
            if let Ok((ext_id, res)) = rx.try_recv() {
                self.install_rx = None;
                self.installing_id = None;
                match res {
                    Ok(installed_entries) => {
                        self.refresh_installed();
                        let count = installed_entries.len();
                        if let Some((first_id, first_kind)) = installed_entries.first().cloned() {
                            let label = self
                                .installed
                                .iter()
                                .find(|t| t.id == first_id)
                                .map(|t| t.name.clone())
                                .unwrap_or_else(|| ext_id.clone());
                            self.last_installed_theme = Some((first_id.clone(), first_kind, label));
                            if matches!(
                                &self.selected,
                                Some(SelectedTheme::OpenVsx(ext)) if ext.extension_id() == ext_id
                            ) {
                                self.selected = Some(SelectedTheme::Installed(first_id));
                            }
                        }
                        self.status_msg = Some((
                            true,
                            format!(
                                "Installed {ext_id} ({count} theme{})",
                                if count == 1 { "" } else { "s" }
                            ),
                        ));
                    }
                    Err(e) => {
                        self.last_installed_theme = None;
                        self.status_msg = Some((false, format!("Install failed: {e}")));
                    }
                }
            }
        }

        if let Some(rx) = &self.detail_readme_rx {
            if let Ok((key, res)) = rx.try_recv() {
                self.detail_readme_rx = None;
                if self.detail_key.as_deref() == Some(&key) {
                    self.detail_readme_loading = false;
                    match res {
                        Ok((md, base_url)) => {
                            let images = open_vsx::extract_markdown_images(&md, &base_url);
                            self.detail_readme = Some(markdown::parse(&md));
                            if !images.is_empty() {
                                let (tx_img, rx_img) = mpsc::channel();
                                self.detail_images_rx = Some(rx_img);
                                for (url, alt) in images {
                                    let tx_i = tx_img.clone();
                                    let key_i = key.clone();
                                    let ctx_i = ctx.clone();
                                    std::thread::spawn(move || {
                                        let res = open_vsx::fetch_image_rgba(&url);
                                        let _ = tx_i.send((key_i, alt, res));
                                        ctx_i.request_repaint();
                                    });
                                }
                            }
                        }
                        Err(_) => {
                            self.detail_readme = Some(Vec::new());
                        }
                    }
                }
            }
        }

        if let Some(rx) = &self.detail_images_rx {
            while let Ok((key, alt, res)) = rx.try_recv() {
                if self.detail_key.as_deref() == Some(&key) {
                    if let Ok((rgba, w, h)) = res {
                        let color_img =
                            ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
                        let tex_name = format!("theme-img-{key}-{}", self.detail_images.len());
                        let tex = ctx.load_texture(tex_name, color_img, TextureOptions::LINEAR);
                        self.detail_images.push((alt, tex));
                    }
                }
            }
        }

        if let Some(rx) = &self.detail_icon_rx {
            if let Ok((key, res)) = rx.try_recv() {
                self.detail_icon_rx = None;
                if self.detail_key.as_deref() == Some(&key) {
                    if let Ok((rgba, w, h)) = res {
                        let color_img =
                            ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
                        let tex = ctx.load_texture(
                            format!("theme-icon-{key}"),
                            color_img,
                            TextureOptions::LINEAR,
                        );
                        self.detail_icon = Some((key, tex));
                    }
                }
            }
        }

        if let Some(rx) = &self.preview_rx {
            if let Ok((ext_id, res)) = rx.try_recv() {
                self.preview_rx = None;
                if self.preview_loading_id.as_deref() == Some(&ext_id) {
                    self.preview_loading_id = None;
                }
                let themes = res.unwrap_or_default();
                self.preview_cache.insert(ext_id.clone(), themes);
                if self.live_preview
                    && matches!(
                        &self.selected,
                        Some(SelectedTheme::OpenVsx(ext)) if ext.extension_id() == ext_id
                    )
                {
                    if let Some(cached) = self.preview_cache.get(&ext_id) {
                        if !cached.is_empty() {
                            let idx = best_variant_index(cached, ctx.theme() == egui::Theme::Dark);
                            self.preview_variant_idx = idx;
                            ready_preview = Some(cached[idx].clone());
                        }
                    }
                }
            }
        }

        ready_preview
    }
}

fn best_variant_index(themes: &[LoadedTheme], dark_mode: bool) -> usize {
    let target = if dark_mode {
        ThemeKind::Dark
    } else {
        ThemeKind::Light
    };
    themes
        .iter()
        .position(|t| t.kind == target)
        .unwrap_or(0)
}

impl NightDbApp {
    pub(crate) fn uninstall_theme_pack(&mut self, ctx: &egui::Context, pack: &str) {
        let Some(dir) = themes_dir() else {
            return;
        };
        let mut theme_changed = false;
        match delete_theme_pack(&dir, pack) {
            Ok(()) => {
                self.theme_browser.refresh_installed();
                if !self
                    .theme_browser
                    .installed
                    .iter()
                    .any(|t| t.id == self.settings.dark_theme_id)
                {
                    self.settings.set_dark_theme_id("builtin:dark".to_string());
                    theme_changed = true;
                }
                if !self
                    .theme_browser
                    .installed
                    .iter()
                    .any(|t| t.id == self.settings.light_theme_id)
                {
                    self.settings.set_light_theme_id("builtin:light".to_string());
                    theme_changed = true;
                }
                if let Some(SelectedTheme::Installed(ref sel_id)) = self.theme_browser.selected {
                    if !self.theme_browser.installed.iter().any(|t| &t.id == sel_id) {
                        self.theme_browser.selected = None;
                    }
                }
                self.theme_browser.status_msg = Some((true, "Removed theme pack".to_string()));
            }
            Err(e) => {
                self.theme_browser.status_msg = Some((false, format!("Delete failed: {e}")));
            }
        }
        if theme_changed || self.theme_browser.live_preview_dirty {
            self.theme_browser.live_preview_dirty = false;
            self.apply_theme(ctx);
        }
    }

    pub(crate) fn apply_theme_now(&mut self, ctx: &egui::Context, id: String, kind: ThemeKind) {
        self.theme_browser.live_preview_dirty = false;
        match kind {
            ThemeKind::Dark => self.settings.set_dark_theme_id(id),
            ThemeKind::Light => self.settings.set_light_theme_id(id),
        }
        let currently_dark = ctx.theme() == egui::Theme::Dark;
        match kind {
            ThemeKind::Dark if !currently_dark => {
                self.settings.set_theme_mode(ThemeMode::Dark);
            }
            ThemeKind::Light if currently_dark => {
                self.settings.set_theme_mode(ThemeMode::Light);
            }
            _ => {}
        }
        self.apply_theme(ctx);
    }

    pub(crate) fn apply_live_preview_loaded(&mut self, ctx: &egui::Context, loaded: &LoadedTheme) {
        self.apply_live_preview_parts(
            ctx,
            loaded.kind,
            loaded.palette,
            loaded.syntect_theme.clone(),
        );
    }

    pub(crate) fn apply_live_preview_parts(
        &mut self,
        ctx: &egui::Context,
        kind: ThemeKind,
        palette: Palette,
        syntect_theme: SyntectTheme,
    ) {
        let dir = themes_dir().unwrap_or_default();
        let (light_pal, _light_syn, dark_pal, _dark_syn, pref) = match kind {
            ThemeKind::Dark => {
                let light = load_theme_by_id(&dir, &self.settings.light_theme_id)
                    .or_else(|| load_theme_by_id(&dir, "builtin:light"))
                    .expect("builtin:light theme must load");
                (
                    light.palette,
                    light.syntect_theme,
                    palette,
                    syntect_theme,
                    egui::ThemePreference::Dark,
                )
            }
            ThemeKind::Light => {
                let dark = load_theme_by_id(&dir, &self.settings.dark_theme_id)
                    .or_else(|| load_theme_by_id(&dir, "builtin:dark"))
                    .expect("builtin:dark theme must load");
                (
                    palette,
                    syntect_theme,
                    dark.palette,
                    dark.syntect_theme,
                    egui::ThemePreference::Light,
                )
            }
        };
        crate::theme::apply_palettes(ctx, light_pal, dark_pal);
        ctx.set_theme(pref);
        self.theme_browser.live_preview_dirty = true;
    }

    fn preview_installed_theme(&mut self, ctx: &egui::Context, id: &str) {
        let Some((kind, palette, syntect_theme)) = self
            .theme_browser
            .installed
            .iter()
            .find(|i| i.id == id)
            .map(|i| (i.kind, i.palette, i.syntect_theme.clone()))
        else {
            return;
        };
        self.apply_live_preview_parts(ctx, kind, palette, syntect_theme);
    }

    fn select_openvsx_theme(&mut self, ctx: &egui::Context, ext: OpenVsxThemeExt) {
        let ext_id = ext.extension_id();
        self.theme_browser.load_detail(ctx, &ext);
        self.theme_browser.selected = Some(SelectedTheme::OpenVsx(ext));
        if !self.theme_browser.live_preview {
            return;
        }
        let dark_mode = ctx.theme() == egui::Theme::Dark;
        if self.theme_browser.installed_ext_ids.contains(&ext_id) {
            let target_kind = if dark_mode {
                ThemeKind::Dark
            } else {
                ThemeKind::Light
            };
            let matching_id = self
                .theme_browser
                .installed
                .iter()
                .filter(|t| {
                    matches!(
                        &t.source,
                        ThemeSource::OpenVsx { extension_id } if extension_id == &ext_id
                    )
                })
                .find(|t| t.kind == target_kind)
                .or_else(|| {
                    self.theme_browser.installed.iter().find(|t| {
                        matches!(
                            &t.source,
                            ThemeSource::OpenVsx { extension_id } if extension_id == &ext_id
                        )
                    })
                })
                .map(|t| t.id.clone());
            if let Some(id) = matching_id {
                self.preview_installed_theme(ctx, &id);
            }
        } else if let Some(cached) = self.theme_browser.preview_cache.get(&ext_id) {
            if !cached.is_empty() {
                let idx = best_variant_index(cached, dark_mode);
                self.theme_browser.preview_variant_idx = idx;
                let loaded = cached[idx].clone();
                self.apply_live_preview_loaded(ctx, &loaded);
            }
        }
    }

    fn status_banner_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, p: &Palette) {
        let Some((ok, msg)) = self.theme_browser.status_msg.clone() else {
            return;
        };
        let color = if ok { p.added } else { p.deleted };
        let apply_info = if ok {
            self.theme_browser.last_installed_theme.clone()
        } else {
            None
        };
        let mut clicked_apply = None;
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(&msg)
                    .font(FontId::proportional(TextSize::XS))
                    .color(color),
            );
            if let Some((id, kind, _)) = apply_info {
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new("Apply Now")
                                .font(semibold(TextSize::XS))
                                .color(p.accent_text),
                        )
                        .fill(p.accent_fill)
                        .corner_radius(Radius::SM)
                        .min_size(vec2(0.0, 20.0)),
                    )
                    .pointer()
                    .clicked()
                {
                    clicked_apply = Some((id, kind));
                }
            }
        });
        if let Some((id, kind)) = clicked_apply {
            self.apply_theme_now(ctx, id, kind);
            self.theme_browser.last_installed_theme = None;
        }
    }

    pub(crate) fn themes_sidebar_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let p = Palette::of(ui);
        if let Some(loaded) = self.theme_browser.poll_background(&ctx) {
            self.apply_live_preview_loaded(&ctx, &loaded);
        }

        if !self.theme_browser.initial_search_done
            && self.theme_browser.search_rx.is_none()
            && self.theme_browser.filter != ThemeFilter::InstalledOnly
        {
            self.theme_browser.start_search(&ctx, false);
        }

        if let Some(deadline) = self.theme_browser.search_debounce_deadline {
            if self.theme_browser.filter == ThemeFilter::InstalledOnly {
                self.theme_browser.search_debounce_deadline = None;
            } else {
                let now = Instant::now();
                if now >= deadline {
                    self.theme_browser.start_search(&ctx, false);
                } else {
                    ctx.request_repaint_after(deadline - now);
                }
            }
        }

        // Header row: "THEMES", Import, and Close
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("THEMES")
                    .font(semibold(TextSize::XS))
                    .color(p.text_dim),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if crate::widgets::icon_button(
                    ui,
                    crate::widgets::Icon::Close,
                    "Close Themes sidebar",
                )
                .clicked()
                {
                    self.close_themes_browser(&ctx);
                }
                if ui
                    .small_button("Import")
                    .on_hover_text("Import .json / .jsonc / .vsix theme")
                    .pointer()
                    .clicked()
                {
                    if let Some(path) = rfd::FileDialog::new()
                        .set_title("Import VS Code Theme")
                        .add_filter("VS Code Theme", &["json", "jsonc", "vsix"])
                        .pick_file()
                    {
                        self.import_theme_file(&path);
                    }
                }
            });
        });

        ui.add_space(Space::XS);

        // Search bar + clear "×" + Go button
        let mut trigger_search = false;
        let mut search_focused = false;
        let has_query = !self.theme_browser.search_query.is_empty();
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let searching = self.theme_browser.search_rx.is_some();
                if ui
                    .add_enabled(
                        !searching,
                        egui::Button::new(if searching { "…" } else { "Go" }),
                    )
                    .pointer()
                    .clicked()
                {
                    trigger_search = true;
                }
                let edit_w = ui.available_width().max(60.0);
                let resp = widgets::filter_text_edit(
                    ui,
                    &mut self.theme_browser.search_query,
                    Some(edit_w),
                    |te| {
                        te.id(egui::Id::unique("themes-search-input"))
                            .hint_text("Search themes…")
                    },
                );
                if has_query && self.theme_browser.search_query.is_empty() {
                    trigger_search = true;
                }
                search_focused = resp.has_focus();
                if resp.changed() {
                    if self.theme_browser.filter != ThemeFilter::InstalledOnly {
                        self.theme_browser.search_debounce_deadline =
                            Some(Instant::now() + SEARCH_DEBOUNCE);
                        ctx.request_repaint_after(SEARCH_DEBOUNCE);
                    } else {
                        self.theme_browser.search_debounce_deadline = None;
                    }
                }
                if resp.lost_focus()
                    && ui.input(|i| i.key_pressed(Key::Enter))
                    && self.theme_browser.filter != ThemeFilter::InstalledOnly
                {
                    trigger_search = true;
                }
            });
        });
        if trigger_search {
            self.theme_browser.start_search(&ctx, false);
        }

        // Filter pills, Live Preview toggle & Sort bar
        ui.add_space(Space::XS);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
            for filter in ThemeFilter::ALL {
                let active = self.theme_browser.filter == filter;
                if role_button(ui, &p, filter.label(), active).clicked() {
                    self.theme_browser.filter = filter;
                    if filter == ThemeFilter::InstalledOnly {
                        self.theme_browser.search_debounce_deadline = None;
                    }
                }
            }
            let prev_live = self.theme_browser.live_preview;
            if role_button(ui, &p, "Live Preview", prev_live)
                .on_hover_text("Preview installed themes immediately when selected")
                .clicked()
            {
                self.theme_browser.live_preview = !prev_live;
                if !self.theme_browser.live_preview && self.theme_browser.live_preview_dirty {
                    self.theme_browser.live_preview_dirty = false;
                    self.apply_theme(&ctx);
                }
            }
        });

        if self.theme_browser.filter != ThemeFilter::InstalledOnly {
            ui.add_space(2.0);
            let prev_sort = self.theme_browser.sort_by;
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Sort:")
                        .font(FontId::proportional(TextSize::XS))
                        .color(p.text_dim),
                );
                egui::ComboBox::from_id_salt("theme-sort-by")
                    .selected_text(self.theme_browser.sort_by.label())
                    .width((ui.available_width() - 8.0).max(100.0))
                    .show_ui(ui, |ui| {
                        for sort in SortBy::ALL {
                            ui.selectable_value(
                                &mut self.theme_browser.sort_by,
                                sort,
                                sort.label(),
                            );
                        }
                    });
            });
            if self.theme_browser.sort_by != prev_sort {
                self.theme_browser.start_search(&ctx, false);
            }
        }

        if self.theme_browser.status_msg.is_some() {
            ui.add_space(Space::XS);
            self.status_banner_ui(ui, &ctx, &p);
        }

        ui.add_space(Space::XS);
        ui.separator();

        let query_lower = self.theme_browser.search_query.trim().to_ascii_lowercase();
        let currently_dark = ctx.theme() == egui::Theme::Dark;
        let mut select_installed: Option<String> = None;
        let mut apply_installed: Option<(String, ThemeKind)> = None;
        let mut uninstall_pack: Option<String> = None;
        let mut select_openvsx: Option<OpenVsxThemeExt> = None;
        let mut install_ext: Option<OpenVsxThemeExt> = None;
        let mut load_more = false;
        let mut visible_items: Vec<SelectedTheme> = Vec::new();
        let scroll_to_selected = std::mem::take(&mut self.theme_browser.scroll_to_selected);

        egui::ScrollArea::vertical()
            .id_salt("themes-sidebar-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(Space::XS);
                let installed_fold = section(ui, &p, "themes-installed", "INSTALLED", |ui| {
                    ui.spacing_mut().item_spacing = vec2(4.0, 2.0);
                    for kf in KindFilter::ALL.into_iter().rev() {
                        let active = self.theme_browser.kind_filter == kf;
                        if role_button(ui, &p, kf.label(), active).clicked() {
                            self.theme_browser.kind_filter = kf;
                        }
                    }
                });
                section_body(ui, installed_fold, |ui| {
                    let mut any_installed = false;
                    for item in &self.theme_browser.installed {
                        if !query_lower.is_empty()
                            && !item.name.to_ascii_lowercase().contains(&query_lower)
                        {
                            continue;
                        }
                        let kind_matches = match self.theme_browser.kind_filter {
                            KindFilter::All => true,
                            KindFilter::Dark => item.kind == ThemeKind::Dark,
                            KindFilter::Light => item.kind == ThemeKind::Light,
                        };
                        if !kind_matches {
                            continue;
                        }
                        any_installed = true;
                        visible_items.push(SelectedTheme::Installed(item.id.clone()));
                        let is_selected = matches!(
                            &self.theme_browser.selected,
                            Some(SelectedTheme::Installed(id)) if id == &item.id
                        );
                        let is_dark_active = self.settings.dark_theme_id == item.id;
                        let is_light_active = self.settings.light_theme_id == item.id;
                        let is_live_active = match item.kind {
                            ThemeKind::Dark => is_dark_active && currently_dark,
                            ThemeKind::Light => is_light_active && !currently_dark,
                        };

                        let row_w = (ui.available_width() - 2.0).max(100.0);
                        let (rect, resp) = ui.allocate_exact_size(
                            vec2(row_w, 40.0),
                            egui::Sense::click(),
                        );
                        if is_selected {
                            ui.painter().rect_filled(rect, Radius::SM, p.selected);
                            if scroll_to_selected {
                                resp.scroll_to_me(Some(egui::Align::Center));
                            }
                        } else if resp.hovered() {
                            ui.painter().rect_filled(rect, Radius::SM, p.hover);
                        }

                        let mut quick_clicked = false;
                        let row_hovered = resp.hovered() || ui.rect_contains_pointer(rect);
                        let show_actions = row_hovered
                            || is_selected
                            || self.theme_browser.filter == ThemeFilter::InstalledOnly;
                        let inner = rect.shrink2(vec2(8.0, 5.0));
                        ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                            ui.horizontal(|ui| {
                                draw_theme_tile(ui, &p, &item.palette);
                                ui.add_space(4.0);
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if show_actions && item.source != ThemeSource::Builtin {
                                            if let Some(ref pack) = item.pack_dir_name {
                                                let del_btn = egui::Button::new(
                                                    RichText::new("Uninstall")
                                                        .font(FontId::proportional(TextSize::XS))
                                                        .color(p.deleted),
                                                )
                                                .fill(p.control)
                                                .stroke(Stroke::new(1.0, p.border))
                                                .corner_radius(Radius::SM)
                                                .min_size(vec2(0.0, 22.0));
                                                if ui
                                                    .add(del_btn)
                                                    .on_hover_text("Uninstall this theme pack")
                                                    .pointer()
                                                    .clicked()
                                                {
                                                    quick_clicked = true;
                                                    uninstall_pack = Some(pack.clone());
                                                }
                                            }
                                        }
                                        if is_live_active {
                                            active_pill(ui, &p, "✓ Active");
                                        } else if row_hovered || is_selected {
                                            let btn = egui::Button::new(
                                                RichText::new("Apply")
                                                    .font(semibold(TextSize::XS))
                                                    .color(p.accent_text),
                                            )
                                            .fill(p.accent_fill)
                                            .stroke(Stroke::NONE)
                                            .corner_radius(Radius::SM)
                                            .min_size(vec2(46.0, 22.0));
                                            if ui
                                                .add(btn)
                                                .on_hover_text("Apply this color theme")
                                                .pointer()
                                                .clicked()
                                            {
                                                quick_clicked = true;
                                                apply_installed = Some((item.id.clone(), item.kind));
                                            }
                                        } else if self.settings.theme_mode == ThemeMode::System {
                                            if is_dark_active {
                                                ui.label(
                                                    RichText::new("Auto Dark")
                                                        .font(FontId::proportional(TextSize::XS))
                                                        .color(p.text_dim),
                                                );
                                            } else if is_light_active {
                                                ui.label(
                                                    RichText::new("Auto Light")
                                                        .font(FontId::proportional(TextSize::XS))
                                                        .color(p.text_dim),
                                                );
                                            }
                                        }

                                        ui.with_layout(
                                            egui::Layout::top_down(egui::Align::Min),
                                            |ui| {
                                                ui.spacing_mut().item_spacing.y = 1.0;
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(&item.name)
                                                            .font(semibold(TextSize::SM))
                                                            .color(p.text),
                                                    )
                                                    .truncate(),
                                                );
                                                let kind_label = match item.kind {
                                                    ThemeKind::Dark => "Dark",
                                                    ThemeKind::Light => "Light",
                                                };
                                                let src_label = match &item.source {
                                                    ThemeSource::Builtin => "Built-in",
                                                    ThemeSource::Local => "Local",
                                                    ThemeSource::OpenVsx { extension_id } => extension_id.as_str(),
                                                };
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(format!("{kind_label} · {src_label}"))
                                                            .font(FontId::proportional(TextSize::XS))
                                                            .color(p.text_dim),
                                                    )
                                                    .truncate(),
                                                );
                                            },
                                        );
                                    },
                                );
                            });
                        });

                        if !quick_clicked
                            && resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
                        {
                            select_installed = Some(item.id.clone());
                        }
                    }

                    if !any_installed {
                        ui.label(
                            RichText::new("No matching installed themes.")
                                .font(FontId::proportional(TextSize::XS))
                                .color(p.text_dim),
                        );
                    }
                });

                if self.theme_browser.filter != ThemeFilter::InstalledOnly {
                    ui.add_space(Space::SM);
                    let remote_fold = section(ui, &p, "themes-open-vsx", "OPEN VSX", |_| {});
                    section_body(ui, remote_fold, |ui| {
                        let hide_icons = self.theme_browser.filter == ThemeFilter::ColorThemes;
                        let visible_results: Vec<&OpenVsxThemeExt> = self
                            .theme_browser
                            .search_results
                            .iter()
                            .filter(|ext| !hide_icons || !open_vsx::is_likely_icon_only(ext))
                            .collect();

                        if let Some(ref err) = self.theme_browser.search_error {
                            ui.label(
                                RichText::new(err)
                                    .font(FontId::proportional(TextSize::XS))
                                    .color(p.deleted),
                            );
                        } else if self.theme_browser.search_results.is_empty()
                            && self.theme_browser.search_rx.is_some()
                        {
                            ui.label(
                                RichText::new("Loading themes from Open VSX…")
                                    .font(FontId::proportional(TextSize::XS))
                                    .color(p.text_dim),
                            );
                        } else if visible_results.is_empty() {
                            ui.label(
                                RichText::new("No matching themes found.")
                                    .font(FontId::proportional(TextSize::XS))
                                    .color(p.text_dim),
                            );
                        } else {
                            for ext in visible_results {
                                visible_items.push(SelectedTheme::OpenVsx(ext.clone()));
                                let ext_id = ext.extension_id();
                                let is_installed =
                                    self.theme_browser.installed_ext_ids.contains(&ext_id);
                                let is_installing =
                                    self.theme_browser.installing_id.as_deref() == Some(&ext_id);
                                let busy = self.theme_browser.installing_id.is_some();
                                let is_selected = matches!(
                                    &self.theme_browser.selected,
                                    Some(SelectedTheme::OpenVsx(s)) if s.extension_id() == ext_id
                                );

                                let row_w = (ui.available_width() - 2.0).max(100.0);
                                let (rect, resp) = ui.allocate_exact_size(
                                    vec2(row_w, 42.0),
                                    egui::Sense::click(),
                                );
                                if is_selected {
                                    ui.painter().rect_filled(rect, Radius::SM, p.selected);
                                    if scroll_to_selected {
                                        resp.scroll_to_me(Some(egui::Align::Center));
                                    }
                                } else if resp.hovered() {
                                    ui.painter().rect_filled(rect, Radius::SM, p.hover);
                                }

                                let mut btn_clicked = false;
                                let inner = rect.shrink2(vec2(6.0, 4.0));
                                ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                                    ui.horizontal(|ui| {
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                let btn_label = if is_installing {
                                                    "…"
                                                } else if is_installed {
                                                    "✓"
                                                } else {
                                                    "Install"
                                                };
                                                let btn = ui
                                                    .add_enabled(
                                                        !busy,
                                                        egui::Button::new(btn_label).small(),
                                                    )
                                                    .pointer();
                                                if btn.clicked() {
                                                    btn_clicked = true;
                                                    install_ext = Some(ext.clone());
                                                }

                                                ui.with_layout(
                                                    egui::Layout::top_down(egui::Align::Min),
                                                    |ui| {
                                                        ui.spacing_mut().item_spacing.y = 1.0;
                                                        ui.add(
                                                            egui::Label::new(
                                                                RichText::new(&ext.display_name)
                                                                    .font(semibold(TextSize::SM))
                                                                    .color(p.text),
                                                            )
                                                            .truncate(),
                                                        );
                                                        let meta_text = match ext.average_rating {
                                                            Some(r) => format!(
                                                                "{} · {} · ★ {:.1}",
                                                                ext.namespace,
                                                                format_downloads(ext.download_count),
                                                                r
                                                            ),
                                                            None => format!(
                                                                "{} · {}",
                                                                ext.namespace,
                                                                format_downloads(ext.download_count)
                                                            ),
                                                        };
                                                        ui.add(
                                                            egui::Label::new(
                                                                RichText::new(meta_text)
                                                                    .font(FontId::proportional(
                                                                        TextSize::XS,
                                                                    ))
                                                                    .color(p.text_dim),
                                                            )
                                                            .truncate(),
                                                        );
                                                    },
                                                );
                                            },
                                        );
                                    });
                                });

                                if !btn_clicked
                                    && resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
                                {
                                    select_openvsx = Some(ext.clone());
                                }
                            }

                            if self.theme_browser.search_results.len() < self.theme_browser.total_size {
                                ui.add_space(Space::XS);
                                let loading = self.theme_browser.search_rx.is_some();
                                let label = if loading && self.theme_browser.search_append {
                                    "Loading more…"
                                } else {
                                    "Load more…"
                                };
                                if ui
                                    .add_enabled(
                                        !loading,
                                        egui::Button::new(label).min_size(vec2(ui.available_width(), 26.0)),
                                    )
                                    .pointer()
                                    .clicked()
                                {
                                    load_more = true;
                                }
                            }
                        }
                    });
                }
            });

        if let Some((id, kind)) = apply_installed {
            self.apply_theme_now(&ctx, id, kind);
        }
        if let Some(pack) = uninstall_pack {
            self.uninstall_theme_pack(&ctx, &pack);
        }
        if let Some(id) = select_installed {
            self.theme_browser.selected = Some(SelectedTheme::Installed(id.clone()));
            if self.theme_browser.live_preview {
                self.preview_installed_theme(&ctx, &id);
            }
        }
        if let Some(ext) = select_openvsx {
            self.select_openvsx_theme(&ctx, ext);
        }
        if let Some(ext) = install_ext {
            self.theme_browser.start_install(&ctx, &ext);
        }
        if load_more {
            self.theme_browser.start_search(&ctx, true);
        }

        // Keyboard navigation (ArrowUp / ArrowDown / Enter) when no modal is open
        let no_modal = !self.modal_open();
        if no_modal && !visible_items.is_empty() {
            let down = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowDown));
            let up = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowUp));
            if down || up {
                let cur_idx = self.theme_browser.selected.as_ref().and_then(|sel| {
                    visible_items.iter().position(|item| match (sel, item) {
                        (SelectedTheme::Installed(a), SelectedTheme::Installed(b)) => a == b,
                        (SelectedTheme::OpenVsx(a), SelectedTheme::OpenVsx(b)) => {
                            a.extension_id() == b.extension_id()
                        }
                        _ => false,
                    })
                });
                let len = visible_items.len();
                let next_idx = if down {
                    cur_idx.map(|i| (i + 1) % len).unwrap_or(0)
                } else {
                    cur_idx.map(|i| (i + len - 1) % len).unwrap_or(len - 1)
                };
                let next = visible_items[next_idx].clone();
                self.theme_browser.scroll_to_selected = true;
                match next {
                    SelectedTheme::Installed(id) => {
                        self.theme_browser.selected = Some(SelectedTheme::Installed(id.clone()));
                        if self.theme_browser.live_preview {
                            self.preview_installed_theme(&ctx, &id);
                        }
                    }
                    SelectedTheme::OpenVsx(ext) => {
                        self.select_openvsx_theme(&ctx, ext);
                    }
                }
            } else if !search_focused
                && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter))
            {
                match self.theme_browser.selected.clone() {
                    Some(SelectedTheme::Installed(id)) => {
                        if let Some(kind) = self
                            .theme_browser
                            .installed
                            .iter()
                            .find(|item| item.id == id)
                            .map(|item| item.kind)
                        {
                            self.apply_theme_now(&ctx, id, kind);
                        }
                    }
                    Some(SelectedTheme::OpenVsx(ext)) => {
                        self.theme_browser.load_detail(&ctx, &ext);
                    }
                    None => {}
                }
            }
        }
    }

    pub(crate) fn theme_detail_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let p = Palette::of(ui);
        if let Some(loaded) = self.theme_browser.poll_background(&ctx) {
            self.apply_live_preview_loaded(&ctx, &loaded);
        }

        let Some(selected) = self.theme_browser.selected.clone() else {
            return;
        };

        // Top bar
        Frame::new()
            .fill(p.panel_bg)
            .inner_margin(Margin::symmetric(14, 8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("← Back").pointer().clicked() {
                        self.theme_browser.selected = None;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Close Themes").pointer().clicked() {
                            self.close_themes_browser(&ctx);
                        }
                    });
                });
            });

        let mut apply_now: Option<(String, ThemeKind)> = None;
        let mut set_dark: Option<String> = None;
        let mut set_light: Option<String> = None;
        let mut delete_pack: Option<String> = None;
        let mut install_ext: Option<OpenVsxThemeExt> = None;
        let mut clicked_preview_variant: Option<(String, usize)> = None;

        egui::ScrollArea::vertical()
            .id_salt("theme-detail-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                Frame::new()
                    .inner_margin(Margin::symmetric(24, 18))
                    .show(ui, |ui| {
                        ui.set_max_width(860.0);

                        match &selected {
                            SelectedTheme::Installed(id) => {
                                let Some(item) = self
                                    .theme_browser
                                    .installed
                                    .iter()
                                    .find(|t| &t.id == id)
                                else {
                                    ui.label(
                                        RichText::new("Theme not found.")
                                            .font(FontId::proportional(TextSize::MD))
                                            .color(p.text_dim),
                                    );
                                    return;
                                };

                                // Header card
                                ui.horizontal(|ui| {
                                    draw_swatch_tile(ui, &p, &item.palette, 56.0);
                                    ui.add_space(Space::MD);
                                    ui.vertical(|ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new(&item.name)
                                                    .font(semibold(TextSize::XL))
                                                    .color(p.text),
                                            );
                                            kind_badge(
                                                ui,
                                                &p,
                                                match item.kind {
                                                    ThemeKind::Dark => "Dark",
                                                    ThemeKind::Light => "Light",
                                                },
                                            );
                                        });
                                        let src_label = match &item.source {
                                            ThemeSource::Builtin => "Built-in NightGit theme".to_string(),
                                            ThemeSource::Local => "Imported local theme".to_string(),
                                            ThemeSource::OpenVsx { extension_id } => {
                                                format!("Open VSX · {extension_id}")
                                            }
                                        };
                                        ui.label(
                                            RichText::new(src_label)
                                                .font(FontId::proportional(TextSize::SM))
                                                .color(p.text_dim),
                                        );
                                        ui.add_space(Space::XS);

                                        let is_dark_active = self.settings.dark_theme_id == item.id;
                                        let is_light_active =
                                            self.settings.light_theme_id == item.id;
                                        ui.horizontal_wrapped(|ui| {
                                            if ui
                                                .add(
                                                    egui::Button::new(
                                                        RichText::new("Apply Now")
                                                            .font(semibold(TextSize::XS))
                                                            .color(p.accent_text),
                                                    )
                                                    .fill(p.accent_fill)
                                                    .corner_radius(Radius::SM)
                                                    .min_size(vec2(0.0, 24.0)),
                                                )
                                                .pointer()
                                                .clicked()
                                            {
                                                apply_now = Some((item.id.clone(), item.kind));
                                            }
                                            if role_button(
                                                ui,
                                                &p,
                                                "Use as Dark Theme",
                                                is_dark_active,
                                            )
                                            .clicked()
                                            {
                                                set_dark = Some(item.id.clone());
                                            }
                                            if role_button(
                                                ui,
                                                &p,
                                                "Use as Light Theme",
                                                is_light_active,
                                            )
                                            .clicked()
                                            {
                                                set_light = Some(item.id.clone());
                                            }
                                            if item.source != ThemeSource::Builtin {
                                                if let Some(ref pack) = item.pack_dir_name {
                                                    if ui.button("Uninstall").pointer().clicked() {
                                                        delete_pack = Some(pack.clone());
                                                    }
                                                }
                                            }
                                        });
                                    });
                                });

                                ui.add_space(Space::LG);
                                ui.separator();
                                ui.add_space(Space::MD);

                                draw_palette_and_code_preview(
                                    ui,
                                    &p,
                                    &item.palette,
                                    &item.syntect_theme,
                                );
                            }

                            SelectedTheme::OpenVsx(ext) => {
                                let ext_id = ext.extension_id();
                                let detail_key = format!("openvsx:{ext_id}");
                                let is_installed =
                                    self.theme_browser.installed_ext_ids.contains(&ext_id);
                                let is_installing =
                                    self.theme_browser.installing_id.as_deref() == Some(&ext_id);
                                let busy = self.theme_browser.installing_id.is_some();

                                let variants: Vec<&InstalledThemeItem> = self
                                    .theme_browser
                                    .installed
                                    .iter()
                                    .filter(|t| {
                                        matches!(
                                            &t.source,
                                            ThemeSource::OpenVsx { extension_id } if extension_id == &ext_id
                                        )
                                    })
                                    .collect();

                                // Header card
                                ui.horizontal(|ui| {
                                    if let Some((ref k, ref tex)) = self.theme_browser.detail_icon {
                                        if k == &detail_key {
                                            ui.add(
                                                egui::Image::new((tex.id(), vec2(64.0, 64.0)))
                                                    .corner_radius(Radius::MD),
                                            );
                                        } else {
                                            draw_swatch_tile(ui, &p, &p, 64.0);
                                        }
                                    } else if let Some(first) = variants.first() {
                                        draw_swatch_tile(ui, &p, &first.palette, 64.0);
                                    } else if let Some(first_preview) = self
                                        .theme_browser
                                        .preview_cache
                                        .get(&ext_id)
                                        .and_then(|v| v.first())
                                    {
                                        draw_swatch_tile(ui, &p, &first_preview.palette, 64.0);
                                    } else {
                                        draw_swatch_tile(ui, &p, &p, 64.0);
                                    }

                                    ui.add_space(Space::MD);
                                    ui.vertical(|ui| {
                                        ui.label(
                                            RichText::new(&ext.display_name)
                                                .font(semibold(TextSize::XL))
                                                .color(p.text),
                                        );
                                        let meta = match ext.average_rating {
                                            Some(r) => format!(
                                                "{}  ·  {}  ·  v{}  ·  {} downloads  ·  ★ {:.1}",
                                                ext.namespace,
                                                ext_id,
                                                ext.version,
                                                format_downloads(ext.download_count),
                                                r
                                            ),
                                            None => format!(
                                                "{}  ·  {}  ·  v{}  ·  {} downloads",
                                                ext.namespace,
                                                ext_id,
                                                ext.version,
                                                format_downloads(ext.download_count)
                                            ),
                                        };
                                        ui.label(
                                            RichText::new(meta)
                                                .font(FontId::proportional(TextSize::SM))
                                                .color(p.text_dim),
                                        );
                                        if !ext.description.is_empty() {
                                            ui.add_space(2.0);
                                            ui.label(
                                                RichText::new(&ext.description)
                                                    .font(FontId::proportional(TextSize::SM))
                                                    .color(p.text),
                                            );
                                        }
                                        ui.add_space(Space::XS);
                                        let label = if is_installing {
                                            "Installing…"
                                        } else if is_installed {
                                            "Reinstall"
                                        } else {
                                            "Install"
                                        };
                                        if ui
                                            .add_enabled(!busy, egui::Button::new(label))
                                            .pointer()
                                            .clicked()
                                        {
                                            install_ext = Some(ext.clone());
                                        }
                                    });
                                });

                                // Installed variants
                                if !variants.is_empty() {
                                    ui.add_space(Space::MD);
                                    ui.label(
                                        RichText::new("INCLUDED COLOR THEMES")
                                            .font(semibold(TextSize::XS))
                                            .color(p.text_dim),
                                    );
                                    ui.add_space(Space::XS);

                                    for v in &variants {
                                        let is_dark_active = self.settings.dark_theme_id == v.id;
                                        let is_light_active = self.settings.light_theme_id == v.id;
                                        Frame::new()
                                            .fill(p.panel_bg)
                                            .stroke(Stroke::new(1.0, p.border))
                                            .corner_radius(Radius::MD)
                                            .inner_margin(Margin::symmetric(10, 6))
                                            .show(ui, |ui| {
                                                ui.horizontal(|ui| {
                                                    draw_mini_swatches(ui, &p, &v.palette);
                                                    ui.add_space(Space::XS);
                                                    ui.label(
                                                        RichText::new(&v.name)
                                                            .font(semibold(TextSize::SM))
                                                            .color(p.text),
                                                    );
                                                    kind_badge(
                                                        ui,
                                                        &p,
                                                        match v.kind {
                                                            ThemeKind::Dark => "Dark",
                                                            ThemeKind::Light => "Light",
                                                        },
                                                    );
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            if role_button(
                                                                ui,
                                                                &p,
                                                                "Use as Light",
                                                                is_light_active,
                                                            )
                                                            .clicked()
                                                            {
                                                                set_light = Some(v.id.clone());
                                                            }
                                                            if role_button(
                                                                ui,
                                                                &p,
                                                                "Use as Dark",
                                                                is_dark_active,
                                                            )
                                                            .clicked()
                                                            {
                                                                set_dark = Some(v.id.clone());
                                                            }
                                                            if ui
                                                                .add(
                                                                    egui::Button::new(
                                                                        RichText::new("Apply")
                                                                            .font(semibold(
                                                                                TextSize::XS,
                                                                            ))
                                                                            .color(p.accent_text),
                                                                    )
                                                                    .fill(p.accent_fill)
                                                                    .corner_radius(Radius::SM)
                                                                    .min_size(vec2(0.0, 24.0)),
                                                                )
                                                                .pointer()
                                                                .clicked()
                                                            {
                                                                apply_now =
                                                                    Some((v.id.clone(), v.kind));
                                                            }
                                                        },
                                                    );
                                                });
                                            });
                                        ui.add_space(Space::XS);
                                    }

                                    ui.add_space(Space::SM);
                                    draw_palette_and_code_preview(
                                        ui,
                                        &p,
                                        &variants[0].palette,
                                        &variants[0].syntect_theme,
                                    );
                                } else if !is_installed {
                                    if self.theme_browser.preview_loading_id.as_deref()
                                        == Some(&ext_id)
                                    {
                                        ui.add_space(Space::SM);
                                        ui.label(
                                            RichText::new("Loading live preview…")
                                                .font(FontId::proportional(TextSize::SM))
                                                .color(p.text_dim),
                                        );
                                    } else if let Some(preview_themes) = self
                                        .theme_browser
                                        .preview_cache
                                        .get(&ext_id)
                                        .filter(|v| !v.is_empty())
                                    {
                                        let active_idx = self
                                            .theme_browser
                                            .preview_variant_idx
                                            .min(preview_themes.len() - 1);
                                        ui.add_space(Space::MD);
                                        ui.label(
                                            RichText::new("LIVE PREVIEW (UNINSTALLED)")
                                                .font(semibold(TextSize::XS))
                                                .color(p.text_dim),
                                        );
                                        ui.add_space(Space::XS);
                                        ui.horizontal_wrapped(|ui| {
                                            for (i, vt) in preview_themes.iter().enumerate() {
                                                let active = i == active_idx;
                                                let fill = if active {
                                                    p.accent_fill
                                                } else {
                                                    p.panel_bg
                                                };
                                                let text_color = if active {
                                                    p.accent_text
                                                } else {
                                                    p.text
                                                };
                                                let stroke_color = if active {
                                                    p.accent
                                                } else {
                                                    p.border
                                                };
                                                let kind_tag = match vt.kind {
                                                    ThemeKind::Dark => "Dark",
                                                    ThemeKind::Light => "Light",
                                                };
                                                let resp = Frame::new()
                                                    .fill(fill)
                                                    .stroke(Stroke::new(1.0, stroke_color))
                                                    .corner_radius(Radius::SM)
                                                    .inner_margin(Margin::symmetric(8, 4))
                                                    .show(ui, |ui| {
                                                        ui.horizontal(|ui| {
                                                            draw_mini_swatches(
                                                                ui,
                                                                &p,
                                                                &vt.palette,
                                                            );
                                                            ui.add_space(4.0);
                                                            ui.label(
                                                                RichText::new(format!(
                                                                    "{} ({kind_tag})",
                                                                    vt.name
                                                                ))
                                                                .font(semibold(TextSize::XS))
                                                                .color(text_color),
                                                            );
                                                        });
                                                    })
                                                    .response
                                                    .interact(egui::Sense::click())
                                                    .pointer();
                                                if resp.clicked() {
                                                    clicked_preview_variant =
                                                        Some((ext_id.clone(), i));
                                                }
                                            }
                                        });
                                        ui.add_space(Space::SM);
                                        draw_palette_and_code_preview(
                                            ui,
                                            &p,
                                            &preview_themes[active_idx].palette,
                                            &preview_themes[active_idx].syntect_theme,
                                        );
                                    }
                                }

                                ui.add_space(Space::LG);
                                ui.separator();
                                ui.add_space(Space::MD);

                                // Screenshots / Images
                                if !self.theme_browser.detail_images.is_empty() {
                                    ui.label(
                                        RichText::new("SCREENSHOTS")
                                            .font(semibold(TextSize::XS))
                                            .color(p.text_dim),
                                    );
                                    ui.add_space(Space::XS);
                                    let max_w = ui.available_width().min(720.0).max(160.0);
                                    for (alt, tex) in &self.theme_browser.detail_images {
                                        let size = tex.resolution_vec2();
                                        let scale = if size.x > max_w {
                                            max_w / size.x
                                        } else {
                                            1.0
                                        };
                                        ui.add(
                                            egui::Image::new((tex.id(), size * scale))
                                                .corner_radius(Radius::MD),
                                        );
                                        if !alt.is_empty() {
                                            ui.label(
                                                RichText::new(alt)
                                                    .font(FontId::proportional(TextSize::XS))
                                                    .color(p.text_dim),
                                            );
                                        }
                                        ui.add_space(Space::SM);
                                    }
                                    ui.add_space(Space::MD);
                                    ui.separator();
                                    ui.add_space(Space::MD);
                                }

                                // README
                                if self.theme_browser.detail_readme_loading {
                                    ui.label(
                                        RichText::new("Loading README & screenshots…")
                                            .font(FontId::proportional(TextSize::SM))
                                            .color(p.text_dim),
                                    );
                                } else if let Some(ref blocks) = self.theme_browser.detail_readme {
                                    if !blocks.is_empty() {
                                        ui.label(
                                            RichText::new("README")
                                                .font(semibold(TextSize::XS))
                                                .color(p.text_dim),
                                        );
                                        ui.add_space(Space::XS);
                                        markdown::show(ui, blocks);
                                    } else {
                                        ui.label(
                                            RichText::new("No README available for this extension.")
                                                .font(FontId::proportional(TextSize::SM))
                                                .color(p.text_dim),
                                        );
                                    }
                                }
                            }
                        }
                    });
            });

        let mut theme_changed = false;
        if let Some((id, kind)) = apply_now {
            self.apply_theme_now(&ctx, id, kind);
            self.theme_browser.last_installed_theme = None;
        }
        if let Some(id) = set_dark {
            self.settings.set_dark_theme_id(id);
            theme_changed = true;
        }
        if let Some(id) = set_light {
            self.settings.set_light_theme_id(id);
            theme_changed = true;
        }
        if let Some(pack) = delete_pack {
            self.uninstall_theme_pack(&ctx, &pack);
        }
        if let Some(ext) = install_ext {
            self.theme_browser.start_install(&ctx, &ext);
        }
        if let Some((ext_id, idx)) = clicked_preview_variant {
            self.theme_browser.preview_variant_idx = idx;
            if let Some(loaded) = self
                .theme_browser
                .preview_cache
                .get(&ext_id)
                .and_then(|v| v.get(idx))
                .cloned()
            {
                self.apply_live_preview_loaded(&ctx, &loaded);
            }
        }
        if theme_changed {
            self.apply_theme(&ctx);
        }
    }

    fn import_theme_file(&mut self, path: &PathBuf) {
        let Some(dir) = themes_dir() else {
            self.theme_browser.status_msg =
                Some((false, "Could not resolve themes directory".to_string()));
            return;
        };
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();

        if ext == "vsix" {
            match std::fs::read(path) {
                Ok(bytes) => {
                    let stem = path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("imported");
                    let ext_id = format!("local.{stem}");
                    match install_vsix_bytes(&dir, &ext_id, &bytes) {
                        Ok(entries) => {
                            self.theme_browser.refresh_installed();
                            self.theme_browser.status_msg = Some((
                                true,
                                format!("Imported {} theme(s) from VSIX", entries.len()),
                            ));
                        }
                        Err(e) => {
                            self.theme_browser.status_msg =
                                Some((false, format!("VSIX import failed: {e}")));
                        }
                    }
                }
                Err(e) => {
                    self.theme_browser.status_msg =
                        Some((false, format!("Failed to read file: {e}")));
                }
            }
        } else {
            match install_json_file(&dir, path) {
                Ok(entry) => {
                    self.theme_browser.refresh_installed();
                    self.theme_browser.status_msg =
                        Some((true, format!("Imported \"{}\"", entry.name)));
                }
                Err(e) => {
                    self.theme_browser.status_msg =
                        Some((false, format!("Theme import failed: {e}")));
                }
            }
        }
    }
}

fn draw_palette_and_code_preview(
    ui: &mut egui::Ui,
    p: &Palette,
    pal: &Palette,
    syntect_theme: &SyntectTheme,
) {
    ui.label(
        RichText::new("COLOR & LIVE DIFF PREVIEW")
            .font(semibold(TextSize::XS))
            .color(p.text_dim),
    );
    ui.add_space(Space::XS);

    draw_swatches(ui, p, pal);
    ui.add_space(Space::SM);

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum DiffKind {
        Context,
        Deleted,
        Added,
    }
    struct DiffLine {
        kind: DiffKind,
        old_no: Option<usize>,
        new_no: Option<usize>,
        code: &'static str,
    }

    let snippet: [DiffLine; 8] = [
        DiffLine { kind: DiffKind::Context, old_no: Some(12), new_no: Some(12), code: "pub fn apply_theme(ctx: &egui::Context, id: &str) -> Result<(), String> {" },
        DiffLine { kind: DiffKind::Deleted, old_no: Some(13), new_no: None,     code: "    let mode = ThemeMode::Legacy;" },
        DiffLine { kind: DiffKind::Deleted, old_no: Some(14), new_no: None,     code: "    ctx.set_visuals(Visuals::dark());" },
        DiffLine { kind: DiffKind::Added,   old_no: None,     new_no: Some(13), code: "    let theme = load_theme_by_id(id)?;" },
        DiffLine { kind: DiffKind::Added,   old_no: None,     new_no: Some(14), code: "    apply_palettes(ctx, theme.palette); // live switch" },
        DiffLine { kind: DiffKind::Added,   old_no: None,     new_no: Some(15), code: "    highlight::set_active(theme.syntect_theme);" },
        DiffLine { kind: DiffKind::Context, old_no: Some(15), new_no: Some(16), code: "    Ok(())" },
        DiffLine { kind: DiffKind::Context, old_no: Some(16), new_no: Some(17), code: "}" },
    ];

    let code_lines: Vec<&str> = snippet.iter().map(|l| l.code).collect();
    let highlighted = highlight_preview_lines(&code_lines, syntect_theme);

    Frame::new()
        .fill(pal.bg)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(Radius::MD)
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            Frame::new()
                .fill(pal.panel_bg)
                .corner_radius(Radius::SM)
                .inner_margin(Margin::symmetric(8, 5))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("src/theme/switcher.rs")
                                .font(FontId::new(TextSize::XS, FontFamily::Monospace))
                                .color(pal.text),
                        );
                        ui.label(
                            RichText::new("M")
                                .font(semibold(TextSize::XS))
                                .color(pal.modified),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new("●")
                                    .font(FontId::proportional(TextSize::XS))
                                    .color(pal.accent),
                            );
                            ui.label(
                                RichText::new("-2")
                                    .font(FontId::new(TextSize::XS, FontFamily::Monospace))
                                    .color(pal.deleted),
                            );
                            ui.label(
                                RichText::new("+3")
                                    .font(FontId::new(TextSize::XS, FontFamily::Monospace))
                                    .color(pal.added),
                            );
                        });
                    });
                });
            ui.add_space(6.0);

            let mono = FontId::new(TextSize::SM, FontFamily::Monospace);
            for (idx, line) in snippet.iter().enumerate() {
                let row_bg = match line.kind {
                    DiffKind::Added => pal.diff_added_bg,
                    DiffKind::Deleted => pal.diff_removed_bg,
                    DiffKind::Context => Color32::TRANSPARENT,
                };
                let (sign, sign_color) = match line.kind {
                    DiffKind::Added => ("+", pal.added),
                    DiffKind::Deleted => ("-", pal.deleted),
                    DiffKind::Context => (" ", pal.text_dim),
                };
                let old_str = line
                    .old_no
                    .map_or_else(|| "  ".to_string(), |n| format!("{n:>2}"));
                let new_str = line
                    .new_no
                    .map_or_else(|| "  ".to_string(), |n| format!("{n:>2}"));

                let mut job = LayoutJob::default();
                let gutter_fmt = egui::TextFormat::simple(mono.clone(), pal.text_dim);
                job.append(&format!("{old_str} {new_str} "), 0.0, gutter_fmt);
                job.append(
                    &format!("{sign} "),
                    0.0,
                    egui::TextFormat::simple(mono.clone(), sign_color),
                );

                if let Some(spans) = highlighted.as_ref().and_then(|v| v.get(idx)) {
                    let mut start = 0;
                    for &(end, color) in spans {
                        if end > start && end <= line.code.len() {
                            job.append(
                                &line.code[start..end],
                                0.0,
                                egui::TextFormat::simple(mono.clone(), color),
                            );
                            start = end;
                        }
                    }
                    if start < line.code.len() {
                        job.append(
                            &line.code[start..],
                            0.0,
                            egui::TextFormat::simple(mono.clone(), pal.text),
                        );
                    }
                } else {
                    job.append(
                        line.code,
                        0.0,
                        egui::TextFormat::simple(mono.clone(), pal.text),
                    );
                }

                Frame::new()
                    .fill(row_bg)
                    .inner_margin(Margin::symmetric(4, 1))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(job);
                    });
            }
        });
}

fn draw_swatch_tile(ui: &mut egui::Ui, p: &Palette, pal: &Palette, size: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), egui::Sense::hover());
    ui.painter().rect_filled(rect, Radius::MD, pal.panel_bg);
    ui.painter()
        .rect_stroke(rect, Radius::MD, Stroke::new(1.0, p.border), egui::StrokeKind::Inside);
    let inner = rect.shrink(8.0);
    let half_w = (inner.width() - 4.0) / 2.0;
    let half_h = (inner.height() - 4.0) / 2.0;
    let cells = [
        (egui::pos2(inner.left(), inner.top()), pal.bg),
        (egui::pos2(inner.left() + half_w + 4.0, inner.top()), pal.accent),
        (egui::pos2(inner.left(), inner.top() + half_h + 4.0), pal.added),
        (
            egui::pos2(inner.left() + half_w + 4.0, inner.top() + half_h + 4.0),
            pal.deleted,
        ),
    ];
    for (pos, color) in cells {
        ui.painter().rect_filled(
            egui::Rect::from_min_size(pos, vec2(half_w, half_h)),
            3.0,
            color,
        );
    }
}

fn draw_theme_tile(ui: &mut egui::Ui, p: &Palette, pal: &Palette) {
    let (rect, _) = ui.allocate_exact_size(vec2(26.0, 26.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 5.0, pal.bg);
    let left_strip = egui::Rect::from_min_max(rect.min, egui::pos2(rect.min.x + 8.0, rect.max.y));
    ui.painter().rect_filled(left_strip, 4.0, pal.panel_bg);
    let dot_accent = egui::pos2(rect.min.x + 15.0, rect.min.y + 9.0);
    let dot_added = egui::pos2(rect.min.x + 15.0, rect.min.y + 18.0);
    let dot_deleted = egui::pos2(rect.min.x + 21.0, rect.min.y + 18.0);
    ui.painter().circle_filled(dot_accent, 2.5, pal.accent);
    ui.painter().circle_filled(dot_added, 2.2, pal.added);
    ui.painter().circle_filled(dot_deleted, 2.2, pal.deleted);
    ui.painter().rect_stroke(
        rect,
        5.0,
        Stroke::new(1.0, p.border),
        egui::StrokeKind::Inside,
    );
}

fn draw_mini_swatches(ui: &mut egui::Ui, p: &Palette, pal: &Palette) {
    let colors = [pal.bg, pal.panel_bg, pal.accent, pal.added];
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        for color in colors {
            let (rect, _) = ui.allocate_exact_size(vec2(10.0, 10.0), egui::Sense::hover());
            ui.painter().rect_filled(rect, 2.0, color);
            ui.painter().rect_stroke(
                rect,
                2.0,
                Stroke::new(1.0, p.border),
                egui::StrokeKind::Inside,
            );
        }
    });
}

fn active_pill(ui: &mut egui::Ui, p: &Palette, label: &str) {
    Frame::new()
        .fill(p.accent_fill)
        .corner_radius(Radius::SM)
        .inner_margin(Margin::symmetric(5, 1))
        .show(ui, |ui| {
            ui.label(
                RichText::new(label)
                    .font(semibold(TextSize::XS))
                    .color(p.accent_text),
            );
        });
}

fn role_button(ui: &mut egui::Ui, p: &Palette, label: &str, active: bool) -> egui::Response {
    let text = if active {
        RichText::new(label)
            .font(semibold(TextSize::XS))
            .color(p.accent_text)
    } else {
        RichText::new(label)
            .font(FontId::proportional(TextSize::XS))
            .color(p.text)
    };
    let mut btn = egui::Button::new(text)
        .corner_radius(Radius::SM)
        .min_size(vec2(0.0, 24.0));
    if active {
        btn = btn
            .fill(p.accent_fill)
            .stroke(Stroke::new(1.0, p.accent));
    } else {
        btn = btn.fill(p.bg).stroke(Stroke::new(1.0, p.border));
    }
    ui.add(btn).pointer()
}

fn kind_badge(ui: &mut egui::Ui, p: &Palette, label: &str) {
    Frame::new()
        .fill(p.control)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(Radius::SM)
        .inner_margin(Margin::symmetric(5, 1))
        .show(ui, |ui| {
            ui.label(
                RichText::new(label)
                    .font(FontId::proportional(TextSize::XS))
                    .color(p.text_dim),
            );
        });
}

fn draw_swatches(ui: &mut egui::Ui, p: &Palette, pal: &Palette) {
    let colors = [
        ("Background", pal.bg),
        ("Panel", pal.panel_bg),
        ("Accent", pal.accent),
        ("Added", pal.added),
        ("Deleted", pal.deleted),
    ];
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for (name, color) in colors {
            let (rect, resp) = ui.allocate_exact_size(vec2(22.0, 22.0), egui::Sense::hover());
            ui.painter().rect_filled(rect, 4.0, color);
            ui.painter().rect_stroke(
                rect,
                4.0,
                Stroke::new(1.0, p.border),
                egui::StrokeKind::Inside,
            );
            resp.on_hover_text(name);
        }
    });
}

fn format_downloads(count: u64) -> String {
    if count >= 1_000_000 {
        format!("{:.1}M", count as f64 / 1_000_000.0)
    } else if count >= 1_000 {
        format!("{:.1}K", count as f64 / 1_000.0)
    } else {
        count.to_string()
    }
}

fn highlight_preview_lines(lines: &[&str], theme_ref: &SyntectTheme) -> Option<Vec<Vec<(usize, Color32)>>> {
    use std::sync::OnceLock;
    use syntect::easy::HighlightLines;
    use syntect::parsing::SyntaxSet;

    static SYNTAX_SET: OnceLock<SyntaxSet> = OnceLock::new();
    let ss = SYNTAX_SET.get_or_init(SyntaxSet::load_defaults_newlines);
    let syntax = ss.find_syntax_by_extension("rs")?;
    let mut state = HighlightLines::new(syntax, theme_ref);
    let mut out = Vec::with_capacity(lines.len());
    let mut buffer = String::new();
    for line in lines {
        buffer.clear();
        buffer.push_str(line);
        buffer.push('\n');
        let mut spans: Vec<(usize, Color32)> = Vec::new();
        let mut end = 0;
        for (style, piece) in state.highlight_line(&buffer, ss).ok()? {
            end = (end + piece.len()).min(line.len());
            let c = style.foreground;
            let color = Color32::from_rgb(c.r, c.g, c.b);
            match spans.last_mut() {
                Some((e, last)) if *last == color => *e = end,
                _ => spans.push((end, color)),
            }
        }
        out.push(spans);
    }
    Some(out)
}

/// Sidebar heading like VS Code: click it to fold the list underneath.
fn section(
    ui: &mut egui::Ui,
    p: &Palette,
    salt: &'static str,
    title: &str,
    extra: impl FnOnce(&mut egui::Ui),
) -> egui::collapsing_header::CollapsingState {
    let id = ui.make_persistent_id(salt);
    let mut state =
        egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, true);
    let (rect, header) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.0), egui::Sense::click());
    header.widget_info(|| egui::WidgetInfo::labeled(egui::Role::DisclosureTriangle, true, title));
    let hovered = header.hovered();
    {
        let painter = ui.painter();
        painter.rect_filled(rect, 0.0, if hovered { p.hover } else { p.raised });
        paint_chevron(
            painter,
            egui::pos2(rect.min.x + 9.0, rect.center().y),
            state.openness(ui.ctx()),
            p.text_dim,
        );
        painter.text(
            egui::pos2(rect.min.x + 20.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            title,
            FontId::proportional(TextSize::XS),
            p.text,
        );
    }
    // Trailing controls sit on the header without moving the list cursor.
    let mut extra_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(egui::vec2(4.0, 2.0)))
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    extra(&mut extra_ui);
    if header.clicked() {
        state.toggle(ui);
    }
    state.store(ui.ctx());
    state
}

fn section_body(
    ui: &mut egui::Ui,
    mut state: egui::collapsing_header::CollapsingState,
    add_body: impl FnOnce(&mut egui::Ui),
) {
    if state.is_open() {
        ui.add_space(2.0);
    }
    state.show_body_unindented(ui, add_body);
}

fn paint_chevron(painter: &egui::Painter, center: egui::Pos2, openness: f32, colour: Color32) {
    let angle = openness * std::f32::consts::FRAC_PI_2;
    let (s, co) = angle.sin_cos();
    let rot = |x: f32, y: f32| {
        egui::pos2(center.x + x * co - y * s, center.y + x * s + y * co)
    };
    painter.add(egui::Shape::convex_polygon(
        vec![rot(-2.4, -3.8), rot(3.4, 0.0), rot(-2.4, 3.8)],
        colour,
        Stroke::NONE,
    ));
}
