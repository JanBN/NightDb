//! Side panel showing the whole value of the selected cell: pictures, PDF pages and
//! archive contents as what they are, JSON and XML formatted, anything else as text or hex.
use std::path::{Path, PathBuf};

use egui::{Color32, RichText, TextureHandle, TextureOptions, Ui, vec2};
use nightdb_core::model::{CellValue, ColumnInfo, TypeClass};

use crate::code_format::{ContentKind, highlight_code};
use crate::fonts::semibold;
use crate::grid::{GridModel, group, parse_input};
use crate::preview::{self, Entry, Format, Kind, Pdf, Picture};
use crate::state::{ResultSet, TableTab, WorkspaceTab};
use crate::theme::{Palette, Space, TextSize};
use crate::widgets::{self, Icon};

/// Long values are shown up to this size; the clipboard always gets everything.
const SHOW_LIMIT: usize = 100_000;

#[derive(Default)]
pub struct Inspector {
    pub open: bool,
    /// Cell the documents were built from: (tab id, row, column).
    cell: Option<(u64, usize, usize)>,
    value: Option<CellValue>,
    /// The cell itself, then whatever was opened from inside it.
    stack: Vec<Doc>,
    /// Show pictures pixel for pixel instead of fitted.
    actual_size: bool,
    enlarged: bool,
}

/// Something to tell the user: (is it an error, text).
pub type Notice = (bool, String);

struct Selected<'a> {
    key: (u64, usize, usize),
    column: ColumnInfo,
    value: &'a CellValue,
    editable: bool,
    /// Proposed file name, without extension.
    stem: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Preview,
    Text,
    Hex,
}

struct Doc {
    stem: String,
    /// What Save writes.
    bytes: Vec<u8>,
    format: Format,
    /// The bytes are a file, not just the text of a column.
    binary: bool,
    text: Option<Text>,
    view: View,
    hex: Option<String>,
    preview: Option<Preview>,
}

struct Text {
    original: String,
    draft: String,
    code: ContentKind,
    truncated: bool,
}

enum Preview {
    Picture(Shown),
    Pdf {
        pdf: Pdf,
        page: usize,
        shown: Result<Shown, String>,
    },
    Files {
        entries: Vec<Entry>,
        filter: String,
    },
    Failed(String),
}

struct Shown {
    texture: TextureHandle,
    pixels: std::sync::Arc<egui::ColorImage>,
    size: [u32; 2],
}

/// What the user asked for while the panel was being drawn.
enum Action {
    Save,
    Open,
    Copy,
    CopyImage,
    Load,
    Back,
    OpenEntry(usize),
    SaveEntry(usize),
    ExtractAll,
}

fn from_result(id: u64, set: &ResultSet) -> Option<Selected<'_>> {
    let (row, col) = set.grid.selected_cell()?;
    (row < set.row_count()).then(|| Selected {
        key: (id, row, col),
        column: set.columns()[col].clone(),
        value: set.cell(row, col),
        editable: false,
        stem: format!("{}_{}", set.columns()[col].name, row + 1),
    })
}

fn selected(tab: &WorkspaceTab) -> Option<Selected<'_>> {
    match tab {
        WorkspaceTab::Table(t) => {
            let (row, col) = t.grid.selected_cell()?;
            (row < t.row_count()).then(|| Selected {
                key: (t.id, row, col),
                column: t.columns[col].clone(),
                value: t.value(row, col),
                editable: t.read_only_reason().is_none(),
                stem: format!("{}_{}_{}", t.table.name, t.columns[col].name, row + 1),
            })
        }
        WorkspaceTab::Query(q) => from_result(q.id, q.results.get(q.active_result)?),
        WorkspaceTab::QueryDesigner(d) => from_result(d.id, d.results.get(d.active_result)?),
        WorkspaceTab::ErDiagram(_) | WorkspaceTab::Mcp(_) => None,
    }
}

/// Equality that treats NaN as equal to itself, so a draft is not rebuilt every frame.
fn same(a: &CellValue, b: &CellValue) -> bool {
    match (a, b) {
        (CellValue::Float(a), CellValue::Float(b)) => a.total_cmp(b).is_eq(),
        _ => a == b,
    }
}

impl Text {
    fn new(source: &str, format: Format) -> Self {
        let (original, code) = match format.kind {
            Kind::Json => (preview::pretty_json(source), ContentKind::Json),
            Kind::Svg => (preview::pretty_xml(source), ContentKind::Xml),
            // Re-indenting HTML could change what it shows.
            Kind::Xml if format.ext == "html" => (source.to_string(), ContentKind::Xml),
            Kind::Xml => (preview::pretty_xml(source), ContentKind::Xml),
            _ => (source.to_string(), ContentKind::Plain),
        };
        let draft: String = original.chars().take(SHOW_LIMIT).collect();
        let truncated = draft.len() < original.len();
        Text {
            original,
            draft,
            code,
            truncated,
        }
    }
}

fn has_preview(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Image | Kind::Svg | Kind::Pdf | Kind::Zip | Kind::Gzip
    )
}

impl Doc {
    /// A file: a binary column, a base64 value or something from inside an archive.
    fn file(bytes: Vec<u8>, stem: String) -> Self {
        let format = preview::detect(&bytes);
        let text = matches!(format.kind, Kind::Json | Kind::Xml | Kind::Svg | Kind::Text)
            .then(|| preview::as_text(&bytes))
            .flatten()
            .map(|s| Text::new(&s, format));
        let view = if has_preview(format.kind) {
            View::Preview
        } else if text.is_some() {
            View::Text
        } else {
            View::Hex
        };
        Doc {
            stem,
            bytes,
            format,
            binary: true,
            text,
            view,
            hex: None,
            preview: None,
        }
    }

    fn cell(value: &CellValue, stem: String) -> Self {
        let source = match value {
            CellValue::Bytes(bytes) => return Doc::file(bytes.clone(), stem),
            CellValue::Null => String::new(),
            other => other.as_display_string(),
        };
        if let Some(bytes) = preview::from_base64(&source) {
            let mut doc = Doc::file(bytes, stem);
            let plain = preview::text_format("");
            doc.text = Some(Text::new(&source, plain));
            return doc;
        }
        let format = preview::text_format(&source);
        Doc {
            stem,
            bytes: source.as_bytes().to_vec(),
            format,
            binary: false,
            text: Some(Text::new(&source, format)),
            view: if has_preview(format.kind) {
                View::Preview
            } else {
                View::Text
            },
            hex: None,
            preview: None,
        }
    }

    fn file_name(&self) -> String {
        preview::file_name(&self.stem, self.format.ext)
    }

    /// Build the preview the first time it is looked at.
    fn prepare(&mut self, ctx: &egui::Context) {
        if self.preview.is_some() {
            return;
        }
        let side = ctx.input(|i| i.max_texture_side) as u32;
        let built = match self.format.kind {
            Kind::Image => {
                preview::decode_image(&self.bytes, side).map(|p| Preview::Picture(upload(ctx, p)))
            }
            Kind::Svg => {
                preview::render_svg(&self.bytes, side).map(|p| Preview::Picture(upload(ctx, p)))
            }
            Kind::Pdf => Pdf::open(&self.bytes).map(|pdf| {
                let shown = pdf.render(0, side).map(|p| upload(ctx, p));
                Preview::Pdf {
                    pdf,
                    page: 0,
                    shown,
                }
            }),
            Kind::Zip => preview::zip_entries(&self.bytes).map(|entries| Preview::Files {
                entries,
                filter: String::new(),
            }),
            Kind::Gzip => preview::gunzip(&self.bytes).map(|content| Preview::Files {
                entries: vec![Entry {
                    index: 0,
                    name: "content".into(),
                    size: content.len() as u64,
                }],
                filter: String::new(),
            }),
            _ => Err("No preview for this format.".into()),
        };
        self.preview = Some(built.unwrap_or_else(Preview::Failed));
    }

    fn read_entry(&self, index: usize) -> Result<Vec<u8>, String> {
        match self.format.kind {
            Kind::Gzip => preview::gunzip(&self.bytes),
            _ => preview::zip_read(&self.bytes, index),
        }
    }

    fn entry_name(&self, index: usize) -> Option<&str> {
        match &self.preview {
            Some(Preview::Files { entries, .. }) => entries
                .iter()
                .find(|e| e.index == index)
                .map(|e| e.name.as_str()),
            _ => None,
        }
    }
}

fn upload(ctx: &egui::Context, picture: Picture) -> Shown {
    let pixels = std::sync::Arc::new(picture.pixels);
    Shown {
        texture: ctx.load_texture("cell-preview", pixels.clone(), TextureOptions::LINEAR),
        pixels,
        size: picture.size,
    }
}

fn size_text(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{:.1} KB", bytes as f64 / 1024.0),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

fn hex_dump(bytes: &[u8]) -> String {
    let mut out = String::new();
    for (i, chunk) in bytes.chunks(16).take(SHOW_LIMIT / 64).enumerate() {
        let hex: Vec<String> = chunk.iter().map(|b| format!("{b:02x}")).collect();
        let ascii: String = chunk
            .iter()
            .map(|&b| if b.is_ascii_graphic() || b == b' ' { b as char } else { '.' })
            .collect();
        out.push_str(&format!("{:08x}  {:<47}  {ascii}\n", i * 16, hex.join(" ")));
    }
    out
}

pub fn show(ui: &mut Ui, state: &mut Inspector, tab: Option<&mut WorkspaceTab>) -> Option<Notice> {
    let p = Palette::of(ui);
    ui.horizontal(|ui| {
        widgets::section_label(ui, "CELL VALUE");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::icon_button(ui, Icon::Close, "Close (F3)").clicked() {
                state.open = false;
            }
        });
    });
    let tab = tab?;
    let Some(cell) = selected(tab) else {
        ui.label(RichText::new("Select a cell to see its value.").color(p.text_dim));
        return None;
    };
    // Start over when the selection moves or the value changes underneath.
    let current = state.value.as_ref().is_some_and(|v| same(v, cell.value));
    if state.cell != Some(cell.key) || !current || state.stack.is_empty() {
        state.cell = Some(cell.key);
        state.value = Some(cell.value.clone());
        state.stack = vec![Doc::cell(cell.value, cell.stem.clone())];
        state.enlarged = false;
    }

    let root = state.stack.len() == 1;
    let null = root && cell.value.is_null();
    let class = cell.column.class();
    let binary_column = class == TypeClass::Binary || matches!(cell.value, CellValue::Bytes(_));
    let can_load = root
        && cell.editable
        && (binary_column || matches!(class, TypeClass::Text | TypeClass::Json | TypeClass::Other));

    let mut action = None;
    let mut new_value = None;
    let mut enlarge = false;

    ui.label(RichText::new(&cell.column.name).font(semibold(TextSize::MD)));
    let size = if null {
        "NULL".to_string()
    } else {
        match cell.value {
            CellValue::Text(t) if root => {
                format!("{} characters", group(t.chars().count() as u64))
            }
            CellValue::Bytes(b) if root => format!("{} bytes", group(b.len() as u64)),
            _ => String::new(),
        }
    };
    ui.label(
        RichText::new(format!("{} {}", cell.column.data_type.to_lowercase(), size))
            .size(TextSize::XS)
            .color(p.text_dim),
    );

    let actual_size = &mut state.actual_size;
    let Some(doc) = state.stack.last_mut() else {
        return None;
    };
    if !root {
        ui.horizontal(|ui| {
            if widgets::icon_text_button(ui, Icon::ChevronLeft, "Back", false, None).clicked() {
                action = Some(Action::Back);
            }
            ui.label(RichText::new(doc.file_name()).size(TextSize::SM));
        });
    }
    if !null && (doc.binary || doc.format.kind != Kind::Text) {
        let mut badge = doc.format.label.to_string();
        if let Some(Preview::Picture(shown)) = &doc.preview {
            badge.push_str(&format!(" · {}×{}", shown.size[0], shown.size[1]));
        }
        badge.push_str(&format!(" · {}", size_text(doc.bytes.len() as u64)));
        ui.label(RichText::new(badge).size(TextSize::XS).color(p.accent));
    }
    ui.add_space(Space::SM);

    let editable = root
        && cell.editable
        && class != TypeClass::Binary
        && !matches!(cell.value, CellValue::Bytes(_))
        && doc.text.as_ref().is_some_and(|t| !t.truncated);
    let picture = matches!(doc.preview, Some(Preview::Picture(_)));
    ui.horizontal_wrapped(|ui| {
        let mut button = |ui: &mut Ui, icon, label, tip: &str, wanted: Action| {
            if widgets::icon_text_button(ui, icon, label, false, None)
                .on_hover_text(tip)
                .clicked()
            {
                action = Some(wanted);
            }
        };
        if !null {
            button(ui, Icon::Save, "Save…", "Save to a file on this computer", Action::Save);
            if doc.binary && doc.format.openable {
                button(ui, Icon::Link, "Open", "Open in the default program", Action::Open);
            }
            button(ui, Icon::Copy, "Copy", "Copy the value", Action::Copy);
            if picture {
                button(ui, Icon::Copy, "Copy image", "Copy as a picture", Action::CopyImage);
            }
        }
        if can_load {
            button(ui, Icon::Folder, "Load…", "Replace the value with a file", Action::Load);
        }
        if matches!(doc.preview, Some(Preview::Picture(_) | Preview::Pdf { .. }))
            && doc.view == View::Preview
            && widgets::icon_text_button(ui, Icon::Search, "Enlarge", false, None).clicked()
        {
            enlarge = true;
        }
        if root && cell.editable {
            let changed = editable && doc.text.as_ref().is_some_and(|t| t.draft != t.original);
            ui.add_enabled_ui(changed, |ui| {
                if widgets::filled_button(ui, Some(Icon::Check), "Apply", p.success_fill).clicked()
                    && let Some(text) = &doc.text
                {
                    new_value = Some(parse_input(&text.draft, class));
                }
            });
            if cell.column.nullable && ui.button("Set NULL").clicked() {
                new_value = Some(CellValue::Null);
            }
        }
    });

    let mut views = Vec::new();
    if has_preview(doc.format.kind) {
        views.push((View::Preview, "Preview"));
    }
    if doc.text.is_some() {
        views.push((View::Text, "Text"));
    }
    if doc.binary {
        views.push((View::Hex, "Hex"));
    }
    if views.len() > 1 {
        ui.add_space(Space::XS);
        if let Some(view) = widgets::segmented(ui, doc.view, &views) {
            doc.view = view;
        }
    }
    if doc.view == View::Text && doc.text.as_ref().is_some_and(|t| t.truncated) {
        ui.label(
            RichText::new("Value is too long to show whole; Copy and Save take all of it.")
                .size(TextSize::XS)
                .color(p.modified),
        );
    }
    ui.add_space(Space::XS);

    match doc.view {
        View::Preview => {
            doc.prepare(ui.ctx());
            preview_ui(ui, p, doc, actual_size, &mut action, &mut enlarge, "side");
        }
        View::Text => {
            if let Some(text) = &mut doc.text {
                text_ui(ui, p, text, editable, null);
            }
        }
        View::Hex => {
            let hex = doc.hex.get_or_insert_with(|| hex_dump(&doc.bytes));
            egui::ScrollArea::both()
                .id_salt("cell-hex")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    // A `&str` buffer can be selected but not changed.
                    ui.add(
                        egui::TextEdit::multiline(&mut hex.as_str())
                            .code_editor()
                            .desired_width(f32::INFINITY),
                    );
                });
        }
    }

    state.enlarged |= enlarge;
    if state.enlarged {
        let ctx = ui.ctx().clone();
        let screen = ctx.content_rect().size();
        let modal = egui::Modal::new(egui::Id::unique("cell-enlarged")).show(&ctx, |ui| {
            ui.set_width(screen.x * 0.85);
            ui.set_height(screen.y * 0.85);
            let mut close = false;
            ui.horizontal(|ui| {
                ui.label(RichText::new(doc.file_name()).font(semibold(TextSize::MD)));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    close = widgets::icon_button(ui, Icon::Close, "Close (Esc)").clicked();
                });
            });
            let mut ignored = false;
            preview_ui(ui, p, doc, actual_size, &mut action, &mut ignored, "large");
            close
        });
        if modal.inner || modal.should_close() {
            state.enlarged = false;
        }
    }

    let key = cell.key;
    let stem = cell.stem;
    let copied = match cell.value {
        _ if !root => None,
        CellValue::Null | CellValue::Bytes(_) => None,
        other => Some(other.as_display_string()),
    };
    let notice = action.and_then(|action| run(ui.ctx(), state, action, copied, binary_column, &mut new_value, &stem));

    if let (Some(value), WorkspaceTab::Table(t)) = (new_value, tab) {
        let t: &mut TableTab = t;
        t.set_value(key.1, key.2, value);
    }
    notice
}

fn text_ui(ui: &mut Ui, p: Palette, text: &mut Text, editable: bool, null: bool) {
    let code = text.code;
    let mut layouter = |ui: &Ui, buffer: &dyn egui::TextBuffer, wrap_width: f32| {
        let mut job = highlight_code(buffer.as_str(), code, p, TextSize::SM, p.text);
        job.wrap.max_width = wrap_width;
        ui.fonts_mut(|f| f.layout_job(job))
    };
    egui::ScrollArea::vertical()
        .id_salt("cell-text")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let mut read_only = text.draft.as_str();
            let buffer: &mut dyn egui::TextBuffer = if editable {
                &mut text.draft
            } else {
                &mut read_only
            };
            let mut edit = egui::TextEdit::multiline(buffer)
                .desired_width(f32::INFINITY)
                .desired_rows(16);
            if code != ContentKind::Plain {
                edit = edit.code_editor().layouter(&mut layouter);
            }
            if null {
                edit = edit.hint_text("NULL");
            }
            ui.add(edit);
        });
}

fn preview_ui(
    ui: &mut Ui,
    p: Palette,
    doc: &mut Doc,
    actual_size: &mut bool,
    action: &mut Option<Action>,
    enlarge: &mut bool,
    salt: &str,
) {
    let kind = doc.format.kind;
    match &mut doc.preview {
        Some(Preview::Picture(shown)) => {
            ui.checkbox(actual_size, "Actual size");
            if picture_ui(ui, shown, *actual_size, salt) {
                *enlarge = true;
            }
        }
        Some(Preview::Pdf { pdf, page, shown }) => {
            let pages = pdf.pages();
            let mut turn = *page;
            ui.horizontal(|ui| {
                if widgets::icon_button(ui, Icon::ChevronLeft, "Previous page").clicked() {
                    turn = turn.saturating_sub(1);
                }
                ui.label(format!("Page {} of {}", *page + 1, pages));
                if widgets::icon_button(ui, Icon::ChevronRight, "Next page").clicked() {
                    turn = (turn + 1).min(pages.saturating_sub(1));
                }
                ui.checkbox(actual_size, "Actual size");
            });
            if turn != *page {
                *page = turn;
                let side = ui.ctx().input(|i| i.max_texture_side) as u32;
                *shown = pdf.render(turn, side).map(|pic| upload(ui.ctx(), pic));
            }
            match shown {
                Ok(shown) => {
                    if picture_ui(ui, shown, *actual_size, salt) {
                        *enlarge = true;
                    }
                }
                Err(error) => {
                    ui.colored_label(p.modified, error.as_str());
                }
            }
        }
        Some(Preview::Files { entries, filter }) => {
            ui.horizontal(|ui| {
                ui.label(format!("{} files", group(entries.len() as u64)));
                if kind == Kind::Zip
                    && widgets::icon_text_button(ui, Icon::Download, "Extract all…", false, None)
                        .clicked()
                {
                    *action = Some(Action::ExtractAll);
                }
            });
            if entries.len() > 15 {
                ui.add(
                    egui::TextEdit::singleline(filter)
                        .hint_text("Filter files…")
                        .desired_width(f32::INFINITY),
                );
            }
            let needle = filter.to_lowercase();
            let visible: Vec<&Entry> = entries
                .iter()
                .filter(|e| needle.is_empty() || e.name.to_lowercase().contains(&needle))
                .collect();
            egui::ScrollArea::vertical()
                .id_salt("cell-files")
                .auto_shrink([false, false])
                .show_rows(ui, 26.0, visible.len(), |ui, rows| {
                    for entry in &visible[rows] {
                        ui.horizontal(|ui| {
                            ui.set_height(26.0);
                            if widgets::icon_button(ui, Icon::Save, "Save this file…").clicked() {
                                *action = Some(Action::SaveEntry(entry.index));
                            }
                            ui.label(
                                RichText::new(size_text(entry.size))
                                    .size(TextSize::XS)
                                    .color(p.text_dim),
                            );
                            if ui
                                .add(egui::Button::new(&entry.name).frame(false).truncate())
                                .on_hover_text(&entry.name)
                                .clicked()
                            {
                                *action = Some(Action::OpenEntry(entry.index));
                            }
                        });
                    }
                });
        }
        Some(Preview::Failed(error)) => {
            ui.colored_label(p.modified, error.as_str());
        }
        None => {}
    }
}

/// Returns true when the picture was clicked.
fn picture_ui(ui: &mut Ui, shown: &Shown, actual_size: bool, salt: &str) -> bool {
    let mut clicked = false;
    egui::ScrollArea::both()
        .id_salt(("cell-picture", salt))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let full = vec2(shown.pixels.width() as f32, shown.pixels.height() as f32)
                / ui.ctx().pixels_per_point();
            let room = ui.available_size();
            let scale = if actual_size {
                1.0
            } else {
                (room.x / full.x).min(room.y / full.y).min(1.0)
            };
            let (rect, response) = ui.allocate_exact_size(full * scale, egui::Sense::click());
            // Transparent drawings stay visible on dark themes.
            ui.painter().rect_filled(rect, 0.0, Color32::WHITE);
            egui::Image::new(&shown.texture).paint_at(ui, rect);
            clicked = response
                .on_hover_cursor(egui::CursorIcon::ZoomIn)
                .clicked();
        });
    clicked
}

fn run(
    ctx: &egui::Context,
    state: &mut Inspector,
    action: Action,
    copied: Option<String>,
    binary_column: bool,
    new_value: &mut Option<CellValue>,
    stem: &str,
) -> Option<Notice> {
    if matches!(action, Action::Back) {
        state.stack.pop();
        state.enlarged = false;
        return None;
    }
    let doc = state.stack.last()?;
    match action {
        Action::Save => save(&doc.file_name(), &doc.bytes),
        Action::Open => open(&doc.file_name(), &doc.bytes).err().map(|e| (true, e)),
        Action::Copy => {
            let text = copied.unwrap_or_else(|| match &doc.text {
                Some(_) if doc.binary => preview::as_text(&doc.bytes).unwrap_or_default(),
                _ => format!("0x{}", hex::encode(&doc.bytes)),
            });
            ctx.copy_text(text);
            None
        }
        Action::CopyImage => {
            if let Some(Preview::Picture(shown)) = &doc.preview {
                ctx.copy_image((*shown.pixels).clone());
            }
            None
        }
        Action::Load => match load(binary_column) {
            Ok(value) => {
                *new_value = value;
                None
            }
            Err(e) => Some((true, e)),
        },
        Action::OpenEntry(index) => {
            let name = doc.entry_name(index)?.to_string();
            match doc.read_entry(index) {
                Ok(bytes) => {
                    let inner = Doc::file(bytes, entry_stem(doc, &name));
                    state.stack.push(inner);
                    None
                }
                Err(e) => Some((true, e)),
            }
        }
        Action::SaveEntry(index) => {
            let name = doc.entry_name(index)?.to_string();
            match doc.read_entry(index) {
                Ok(bytes) => {
                    let base = name.rsplit(['/', '\\']).next().unwrap_or(&name);
                    let (base_stem, ext) = match base.rsplit_once('.') {
                        Some((s, e)) if !s.is_empty() => (s.to_string(), e.to_string()),
                        _ => {
                            let inner = Doc::file(Vec::new(), String::new());
                            let ext = preview::magic(&bytes).unwrap_or(inner.format).ext;
                            (entry_stem(doc, base), ext.to_string())
                        }
                    };
                    save(&preview::file_name(&base_stem, &ext), &bytes)
                }
                Err(e) => Some((true, e)),
            }
        }
        Action::ExtractAll => extract_all(doc, stem),
        Action::Back => None,
    }
}

/// Name of a file from inside an archive, without its extension.
fn entry_stem(doc: &Doc, name: &str) -> String {
    if doc.format.kind == Kind::Gzip {
        return doc.stem.clone();
    }
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    base.rsplit_once('.')
        .map_or(base, |(stem, _)| stem)
        .to_string()
}

fn save(name: &str, bytes: &[u8]) -> Option<Notice> {
    let ext = name.rsplit_once('.').map_or("bin", |(_, e)| e);
    let path = rfd::FileDialog::new()
        .set_file_name(name)
        .add_filter(ext.to_uppercase(), &[ext])
        .add_filter("All files", &["*"])
        .save_file()?;
    Some(match std::fs::write(&path, bytes) {
        Ok(()) => (false, format!("Saved {}", path.display())),
        Err(e) => (true, format!("Cannot save {}: {e}", path.display())),
    })
}

/// `None` when the user closed the dialog.
fn load(binary: bool) -> Result<Option<CellValue>, String> {
    let Some(path) = rfd::FileDialog::new().pick_file() else {
        return Ok(None);
    };
    let size = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
    if size > preview::MAX_UNPACKED {
        return Err("The file is larger than 200 MB.".into());
    }
    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
    if binary {
        return Ok(Some(CellValue::Bytes(bytes)));
    }
    String::from_utf8(bytes)
        .map(|text| Some(CellValue::Text(text)))
        .map_err(|_| "This is a text column and the file is not UTF-8 text.".into())
}

/// Write a copy to the temp folder and hand it to Windows.
fn open(name: &str, bytes: &[u8]) -> Result<(), String> {
    let root = std::env::temp_dir().join("nightdb-preview");
    static CLEAN: std::sync::Once = std::sync::Once::new();
    CLEAN.call_once(|| {
        // Copies from earlier runs; ones still open in a program stay.
        let _ = std::fs::remove_dir_all(&root);
    });
    let dir = new_folder(&root, &std::process::id().to_string())?;
    let path = dir.join(name);
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    let program = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(program)
        .arg(&path)
        .spawn()
        .map(drop)
        .map_err(|e| format!("Cannot open the file: {e}"))
}

/// Create a folder that did not exist yet: `name`, `name (2)`, …
fn new_folder(parent: &Path, name: &str) -> Result<PathBuf, String> {
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    for n in 1..10_000 {
        let dir = if n == 1 {
            parent.join(name)
        } else {
            parent.join(format!("{name} ({n})"))
        };
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("Too many folders with this name.".into())
}

/// The path of an archive entry with everything that could leave the folder removed.
fn inside(dir: &Path, name: &str) -> Option<PathBuf> {
    let mut path = dir.to_path_buf();
    let mut any = false;
    for part in name.split(['/', '\\']) {
        if matches!(part, "" | "." | "..") {
            continue;
        }
        let safe: String = part
            .chars()
            .map(|c| if c.is_control() || r#"<>:"|?*"#.contains(c) { '_' } else { c })
            .collect();
        path.push(safe);
        any = true;
    }
    any.then_some(path)
}

fn extract_all(doc: &Doc, stem: &str) -> Option<Notice> {
    let Some(Preview::Files { entries, .. }) = &doc.preview else {
        return None;
    };
    let parent = rfd::FileDialog::new().pick_folder()?;
    let written = || -> Result<(PathBuf, usize), String> {
        let name = preview::file_name(stem, "files");
        let dir = new_folder(&parent, name.trim_end_matches(".files"))?;
        let mut total = 0u64;
        let mut count = 0;
        for entry in entries {
            let Some(path) = inside(&dir, &entry.name) else {
                continue;
            };
            let bytes = doc.read_entry(entry.index)?;
            total += bytes.len() as u64;
            if total > preview::MAX_UNPACKED * 5 {
                return Err("The archive unpacks to more than 1 GB.".into());
            }
            if let Some(folder) = path.parent() {
                std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
            }
            std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
            count += 1;
        }
        Ok((dir, count))
    };
    Some(match written() {
        Ok((dir, count)) => (false, format!("Extracted {count} files to {}", dir.display())),
        Err(e) => (true, format!("Extracting failed: {e}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_view_from_the_content() {
        let json = Doc::cell(&CellValue::Text(r#"{"a":1}"#.into()), "c".into());
        assert!(json.view == View::Text && !json.binary);
        assert_eq!(json.text.unwrap().draft, "{\n  \"a\": 1\n}");

        let jpeg = Doc::cell(&CellValue::Bytes(b"\xff\xd8\xff\xe0\0\0".to_vec()), "c".into());
        assert!(jpeg.view == View::Preview && jpeg.text.is_none());
        assert_eq!(jpeg.file_name(), "c.jpg");

        let raw = Doc::cell(&CellValue::Bytes(vec![0, 1, 2]), "c".into());
        assert!(raw.view == View::Hex);
    }

    #[test]
    fn archive_paths_stay_inside_the_folder() {
        let dir = Path::new("out");
        assert_eq!(inside(dir, "../../a/./b:c.txt"), Some(dir.join("a").join("b_c.txt")));
        assert_eq!(inside(dir, "/.."), None);
    }
}
