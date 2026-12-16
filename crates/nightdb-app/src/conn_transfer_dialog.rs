//! Export & Import Connection Sessions modals (NoSQLBooster-inspired UX + DbGate/NightDB formats).

use std::collections::HashSet;
use std::path::PathBuf;

use eframe::egui::{self, RichText};
use nightdb_core::conn_transfer::{
    ConflictStrategy, ExportFormat, ExportOptions, ImportedBundle, TransferError,
    connection_to_uri, import_connections_bytes,
};
use nightdb_core::model::{ConnectionConfig, DbKind};

use crate::theme::{Palette, Radius, Space, TabColor, TextSize};
use crate::widgets::{self, Pointer as _};

#[derive(Debug, Clone)]
pub struct ExportConnectionsModal {
    pub open: bool,
    pub selected_ids: HashSet<String>,
    pub destination: String,
    pub format: ExportFormat,
    pub clear_passwords: bool,
    pub include_app_config: bool,
    pub include_history: bool,
    pub passphrase: String,
    pub error: Option<String>,
}

impl Default for ExportConnectionsModal {
    fn default() -> Self {
        Self {
            open: false,
            selected_ids: HashSet::new(),
            destination: default_export_path(ExportFormat::DbGateZip),
            format: ExportFormat::DbGateZip,
            clear_passwords: false,
            include_app_config: true,
            include_history: true,
            passphrase: String::new(),
            error: None,
        }
    }
}

impl ExportConnectionsModal {
    pub fn open_for(&mut self, connections: &[ConnectionConfig]) {
        self.open = true;
        self.selected_ids = connections.iter().map(|c| c.id.clone()).collect();
        self.destination = default_export_path(self.format);
        self.error = None;
    }
}

#[derive(Debug, Clone)]
pub struct ImportConnectionsModal {
    pub open: bool,
    pub source_path: Option<PathBuf>,
    pub raw_bytes: Vec<u8>,
    pub passphrase: String,
    pub needs_passphrase: bool,
    pub bundle: Option<ImportedBundle>,
    pub selected_indices: HashSet<usize>,
    pub conflict_strategy: ConflictStrategy,
    pub search: String,
    pub paste_text: String,
    pub show_paste_box: bool,
    pub show_warnings: bool,
    pub error: Option<String>,
}

impl Default for ImportConnectionsModal {
    fn default() -> Self {
        Self {
            open: false,
            source_path: None,
            raw_bytes: Vec::new(),
            passphrase: String::new(),
            needs_passphrase: false,
            bundle: None,
            selected_indices: HashSet::new(),
            conflict_strategy: ConflictStrategy::Skip,
            search: String::new(),
            paste_text: String::new(),
            show_paste_box: false,
            show_warnings: false,
            error: None,
        }
    }
}

impl ImportConnectionsModal {
    pub fn open_empty(&mut self) {
        self.open = true;
        self.reset_source();
    }

    pub fn reset_source(&mut self) {
        self.source_path = None;
        self.raw_bytes.clear();
        self.passphrase.clear();
        self.needs_passphrase = false;
        self.bundle = None;
        self.selected_indices.clear();
        self.search.clear();
        self.paste_text.clear();
        self.show_paste_box = false;
        self.show_warnings = false;
        self.error = None;
    }

    pub fn open_from_bytes(&mut self, path: Option<PathBuf>, bytes: Vec<u8>) {
        self.open = true;
        self.source_path = path;
        self.raw_bytes = bytes;
        self.passphrase.clear();
        self.needs_passphrase = false;
        self.bundle = None;
        self.selected_indices.clear();
        self.search.clear();
        self.show_paste_box = false;
        self.show_warnings = false;
        self.error = None;
        self.try_parse();
    }

    pub fn pick_file_and_load(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter(
                "Supported Connection Exports",
                &[
                    "json", "zip", "dbp", "xml", "plist", "ncx", "txt", "regsrvr", "env", "yml",
                    "yaml",
                ],
            )
            .add_filter("All Files", &["*"])
            .pick_file()
        {
            match std::fs::read(&path) {
                Ok(bytes) => self.open_from_bytes(Some(path), bytes),
                Err(e) => self.error = Some(format!("Could not read file: {e}")),
            }
        }
    }

    pub fn try_parse(&mut self) {
        let pass = if self.passphrase.is_empty() {
            None
        } else {
            Some(self.passphrase.as_str())
        };
        match import_connections_bytes(&self.raw_bytes, pass) {
            Ok(bundle) => {
                self.selected_indices = (0..bundle.connections.len()).collect();
                self.needs_passphrase = false;
                self.error = None;
                self.bundle = Some(bundle);
            }
            Err(TransferError::PassphraseRequired) => {
                self.needs_passphrase = true;
                self.error = None;
            }
            Err(err) => {
                if self.needs_passphrase {
                    self.error = Some(format!("Could not unlock archive: {err}"));
                } else {
                    self.error = Some(err.to_string());
                }
            }
        }
    }
}

pub enum ExportModalAction {
    None,
    Export {
        selected_ids: HashSet<String>,
        destination: PathBuf,
        format: ExportFormat,
        options: ExportOptions,
    },
    CopyUris(String),
}

pub enum ImportModalAction {
    None,
    Import {
        connections: Vec<ConnectionConfig>,
        strategy: ConflictStrategy,
    },
}

fn default_export_path(format: ExportFormat) -> String {
    let date = chrono::Local::now().format("%Y%m%d");
    let file_name = match format {
        ExportFormat::DbGateZip => "dbgateconfig.zip".to_string(),
        ExportFormat::RustDbEncrypted => format!("nightdb-connections-{date}.nightdb.json"),
        ExportFormat::NoSqlBoosterJson => format!("nosqlbooster-connections-{date}.json"),
    };
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .map(|p| p.join("Desktop").join(&file_name))
        .filter(|p| p.parent().is_some_and(|d| d.exists()))
        .unwrap_or_else(|| PathBuf::from(&file_name))
        .display()
        .to_string()
}

fn color_label(idx: u8) -> (&'static str, Option<egui::Color32>) {
    match idx {
        1 => ("blue", TabColor::Blue.rgb()),
        2 => ("green", TabColor::Green.rgb()),
        3 => ("yellow", TabColor::Amber.rgb()),
        4 => ("red", TabColor::Red.rgb()),
        5 => ("purple", TabColor::Purple.rgb()),
        6 => ("teal", TabColor::Teal.rgb()),
        _ => ("none", None),
    }
}

fn format_relative_time(ts: Option<i64>) -> String {
    let Some(secs) = ts else {
        return String::new();
    };
    let now = chrono::Utc::now().timestamp();
    let diff = (now - secs).max(0);
    if diff < 60 {
        "just now".into()
    } else if diff < 3600 {
        format!("{} min ago", diff / 60)
    } else if diff < 86_400 {
        format!("{} hours ago", diff / 3600)
    } else if diff < 30 * 86_400 {
        format!("{} days ago", diff / 86_400)
    } else {
        format!("{} months ago", diff / (30 * 86_400))
    }
}

fn server_display(c: &ConnectionConfig) -> String {
    if c.kind == DbKind::Sqlite {
        return c.file_path.clone();
    }
    let port = if c.port == 0 {
        c.kind.default_port()
    } else {
        c.port
    };
    if c.host.is_empty() {
        String::new()
    } else {
        format!("{}:{port}", c.host)
    }
}

fn security_display(c: &ConnectionConfig) -> String {
    if c.kind == DbKind::Sqlite {
        return "local file".into();
    }
    let mut s = if c.username.is_empty() {
        "no auth".into()
    } else if c.database.is_empty() {
        c.username.clone()
    } else {
        format!("{} @ {}", c.username, c.database)
    };
    if c.ssh.enabled {
        s.push_str(" + SSH");
    }
    s
}

const TABLE_HDR_H: f32 = 28.0;
const TABLE_ROW_H: f32 = 28.0;
const COL_CHECK_W: f32 = 34.0;
const CELL_PAD_X: f32 = 8.0;

fn paint_table_header_bg(ui: &egui::Ui, rect: egui::Rect, p: Palette) {
    let r = Radius::MD as u8;
    ui.painter().rect_filled(
        rect,
        egui::CornerRadius {
            nw: r,
            ne: r,
            sw: 0,
            se: 0,
        },
        p.panel_bg,
    );
    ui.painter().hline(
        rect.x_range(),
        rect.bottom(),
        egui::Stroke::new(1.0, p.border),
    );
}

fn paint_table_row_bg(ui: &egui::Ui, rect: egui::Rect, idx: usize, hovered: bool, p: Palette) {
    let bg = if hovered {
        p.hover
    } else if idx % 2 == 0 {
        p.bg
    } else {
        p.row_alt
    };
    ui.painter().rect_filled(rect, 0.0, bg);
    ui.painter().hline(
        rect.x_range(),
        rect.bottom(),
        egui::Stroke::new(1.0, p.border.gamma_multiply(0.4)),
    );
}

fn table_cell(
    ui: &mut egui::Ui,
    width: f32,
    height: f32,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let inner = rect.shrink2(egui::vec2(CELL_PAD_X, 0.0));
    let mut cell_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    cell_ui.set_clip_rect(cell_ui.clip_rect().intersect(inner));
    add_contents(&mut cell_ui);
}

fn table_checkbox_cell(ui: &mut egui::Ui, width: f32, height: f32, checked: &mut bool) -> bool {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let mut cell_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::centered_and_justified(egui::Direction::LeftToRight)),
    );
    cell_ui.checkbox(checked, "").changed()
}

fn table_header_label(ui: &mut egui::Ui, width: f32, title: &str, p: Palette) {
    table_cell(ui, width, TABLE_HDR_H, |ui| {
        ui.label(
            RichText::new(title)
                .size(TextSize::SM)
                .strong()
                .color(p.text_dim),
        );
    });
}

fn draw_type_cell(ui: &mut egui::Ui, kind: DbKind, p: Palette) {
    let (icon_rect, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
    widgets::engine_badge(ui, icon_rect, kind);
    ui.add_space(6.0);
    ui.label(
        RichText::new(kind.short_label())
            .size(TextSize::SM)
            .color(p.text),
    );
}

fn draw_status_pill(ui: &mut egui::Ui, label: &str, color: egui::Color32) {
    egui::Frame::NONE
        .fill(color.gamma_multiply(0.14))
        .stroke(egui::Stroke::new(1.0, color.gamma_multiply(0.35)))
        .corner_radius(10.0)
        .inner_margin(egui::Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.label(
                RichText::new(label)
                    .size(TextSize::XS)
                    .strong()
                    .color(color),
            );
        });
}

fn draw_color_cell(ui: &mut egui::Ui, color_idx: u8, p: Palette) {
    let (c_name, c_col) = color_label(color_idx);
    if let Some(col) = c_col {
        let (dot_rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
        ui.painter().circle_filled(dot_rect.center(), 4.0, col);
        ui.add_space(5.0);
        ui.label(RichText::new(c_name).size(TextSize::SM).color(p.text));
    } else {
        ui.label(RichText::new("—").size(TextSize::SM).color(p.text_dim));
    }
}

pub fn show_export_modal(
    ctx: &egui::Context,
    state: &mut ExportConnectionsModal,
    connections: &[ConnectionConfig],
) -> ExportModalAction {
    if !state.open {
        return ExportModalAction::None;
    }

    let mut action = ExportModalAction::None;
    let mut close = false;

    let modal = egui::Modal::new(egui::Id::unique("export-connections-modal")).show(ctx, |ui| {
        let p = Palette::of(ui);
        ui.set_min_width(740.0);
        ui.set_max_width(840.0);

        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Export Connection Sessions")
                    .size(TextSize::LG)
                    .strong(),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::icon_button(ui, widgets::Icon::Close, "Close").clicked() {
                    close = true;
                }
            });
        });
        ui.add_space(Space::SM);

        ui.horizontal(|ui| {
            ui.label(RichText::new("Connections").size(TextSize::SM).color(p.text_dim));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    RichText::new(format!(
                        "{} of {} selected",
                        state.selected_ids.len(),
                        connections.len()
                    ))
                    .size(TextSize::SM)
                    .color(p.text_dim),
                );
            });
        });
        ui.add_space(4.0);

        let all_selected = !connections.is_empty()
            && connections.iter().all(|c| state.selected_ids.contains(&c.id));

        egui::Frame::NONE
            .fill(p.bg)
            .stroke(egui::Stroke::new(1.0, p.border))
            .corner_radius(Radius::MD)
            .inner_margin(0.0)
            .show(ui, |ui| {
                let table_w = ui.available_width();
                let col_type_w = 86.0;
                let col_color_w = 76.0;
                let col_last_w = 98.0;
                let scrollbar_reserve = 12.0;
                let rem = (table_w
                    - COL_CHECK_W
                    - col_type_w
                    - col_color_w
                    - col_last_w
                    - scrollbar_reserve)
                    .max(240.0);
                let col_name_w = (rem * 0.36).floor();
                let col_server_w = (rem * 0.36).floor();
                let col_sec_w = (rem - col_name_w - col_server_w).max(80.0);

                // Header row
                let (hdr_rect, _) =
                    ui.allocate_exact_size(egui::vec2(table_w, TABLE_HDR_H), egui::Sense::hover());
                paint_table_header_bg(ui, hdr_rect, p);
                let mut hdr_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(hdr_rect)
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                );
                hdr_ui.spacing_mut().item_spacing.x = 0.0;

                let mut checked = all_selected;
                if table_checkbox_cell(&mut hdr_ui, COL_CHECK_W, TABLE_HDR_H, &mut checked) {
                    if checked {
                        state.selected_ids = connections.iter().map(|c| c.id.clone()).collect();
                    } else {
                        state.selected_ids.clear();
                    }
                }
                table_header_label(&mut hdr_ui, col_name_w, "Name", p);
                table_header_label(&mut hdr_ui, col_type_w, "Type", p);
                table_header_label(&mut hdr_ui, col_server_w, "Server", p);
                table_header_label(&mut hdr_ui, col_sec_w, "Security", p);
                table_header_label(&mut hdr_ui, col_color_w, "Color", p);
                table_header_label(&mut hdr_ui, col_last_w, "Last Accessed", p);

                egui::ScrollArea::vertical()
                    .max_height(240.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        let row_w = ui.available_width();
                        for (idx, c) in connections.iter().enumerate() {
                            let mut is_sel = state.selected_ids.contains(&c.id);
                            let (_, c_col) = color_label(c.color);

                            let (row_rect, row_resp) = ui.allocate_exact_size(
                                egui::vec2(row_w, TABLE_ROW_H),
                                egui::Sense::click(),
                            );
                            let hovered = row_resp.hovered();
                            paint_table_row_bg(ui, row_rect, idx, hovered, p);
                            if hovered {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                            }

                            let mut row_ui = ui.new_child(
                                egui::UiBuilder::new()
                                    .max_rect(row_rect)
                                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
                            );
                            row_ui.spacing_mut().item_spacing.x = 0.0;

                            let cb_changed = table_checkbox_cell(
                                &mut row_ui,
                                COL_CHECK_W,
                                TABLE_ROW_H,
                                &mut is_sel,
                            );
                            let toggled = cb_changed || row_resp.clicked();
                            if row_resp.clicked() && !cb_changed {
                                is_sel = !is_sel;
                            }
                            if toggled {
                                if is_sel {
                                    state.selected_ids.insert(c.id.clone());
                                } else {
                                    state.selected_ids.remove(&c.id);
                                }
                            }

                            let name_col = c_col.unwrap_or(p.text);
                            table_cell(&mut row_ui, col_name_w, TABLE_ROW_H, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&c.name).size(TextSize::SM).color(name_col),
                                    )
                                    .truncate(),
                                );
                            });
                            table_cell(&mut row_ui, col_type_w, TABLE_ROW_H, |ui| {
                                draw_type_cell(ui, c.kind, p);
                            });
                            table_cell(&mut row_ui, col_server_w, TABLE_ROW_H, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(server_display(c))
                                            .size(TextSize::SM)
                                            .monospace()
                                            .color(p.text_dim),
                                    )
                                    .truncate(),
                                );
                            });
                            table_cell(&mut row_ui, col_sec_w, TABLE_ROW_H, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(security_display(c))
                                            .size(TextSize::SM)
                                            .color(p.text_dim),
                                    )
                                    .truncate(),
                                );
                            });
                            table_cell(&mut row_ui, col_color_w, TABLE_ROW_H, |ui| {
                                draw_color_cell(ui, c.color, p);
                            });
                            table_cell(&mut row_ui, col_last_w, TABLE_ROW_H, |ui| {
                                let rel = format_relative_time(c.last_connected_at);
                                let txt = if rel.is_empty() { "—" } else { &rel };
                                ui.label(
                                    RichText::new(txt).size(TextSize::SM).color(p.text_dim),
                                );
                            });
                        }
                    });
            });

        ui.add_space(Space::MD);
        ui.label(RichText::new("Destination File:").size(TextSize::SM).color(p.text_dim));
        ui.horizontal(|ui| {
            let dest_w = ui.available_width() - 36.0;
            widgets::clearable_text_edit(ui, &mut state.destination, Some(dest_w), |te| te);
            if widgets::icon_button_bordered(ui, widgets::Icon::Folder, "Browse…", 24.0).clicked() {
                let (ext, filter_name) = match state.format {
                    ExportFormat::DbGateZip => ("zip", "DbGate Config ZIP"),
                    ExportFormat::RustDbEncrypted => ("json", "NightDB Encrypted Backup"),
                    ExportFormat::NoSqlBoosterJson => ("json", "NoSQLBooster JSON"),
                };
                if let Some(path) = rfd::FileDialog::new()
                    .set_file_name(
                        PathBuf::from(&state.destination)
                            .file_name()
                            .map_or_else(|| "export".to_string(), |s| s.to_string_lossy().into_owned()),
                    )
                    .add_filter(filter_name, &[ext])
                    .save_file()
                {
                    state.destination = path.display().to_string();
                }
            }
        });

        ui.add_space(Space::SM);
        ui.horizontal(|ui| {
            ui.label("Format:");
            let prev_fmt = state.format;
            ui.radio_value(
                &mut state.format,
                ExportFormat::DbGateZip,
                "DbGate ZIP (dbgateconfig.zip)",
            );
            ui.radio_value(
                &mut state.format,
                ExportFormat::RustDbEncrypted,
                "NightDB Encrypted (Argon2id)",
            );
            ui.radio_value(
                &mut state.format,
                ExportFormat::NoSqlBoosterJson,
                "NoSQLBooster JSON",
            );
            if state.format != prev_fmt {
                state.destination = default_export_path(state.format);
                state.error = None;
            }
        });

        if state.format == ExportFormat::RustDbEncrypted {
            ui.horizontal(|ui| {
                ui.label("Archive Passphrase:");
                widgets::clearable_text_edit(ui, &mut state.passphrase, Some(260.0), |te| {
                    te.password(true).hint_text("Required for AES-256-GCM encryption")
                });
            });
        }

        ui.add_space(4.0);
        ui.checkbox(
            &mut state.clear_passwords,
            "Do not export passwords and SSH tunnel credentials",
        );
        ui.checkbox(
            &mut state.include_app_config,
            "Include general configuration items for the application",
        );
        ui.checkbox(
            &mut state.include_history,
            "Include saved query history",
        );

        if let Some(err) = &state.error {
            ui.add_space(4.0);
            ui.label(RichText::new(err).color(p.deleted));
        }

        ui.add_space(Space::MD);
        ui.separator();
        ui.horizontal(|ui| {
            if ui.button("Reset Options").pointer().clicked() {
                state.clear_passwords = false;
                state.include_app_config = true;
                state.include_history = true;
                state.selected_ids = connections.iter().map(|c| c.id.clone()).collect();
            }
            if ui.button("Clear Options").pointer().clicked() {
                state.clear_passwords = false;
                state.include_app_config = false;
                state.include_history = false;
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Cancel").pointer().clicked() {
                    close = true;
                }
                let ok_btn = widgets::primary_button(ui, None, "OK, Export Sessions");
                if ok_btn.clicked() {
                    if state.selected_ids.is_empty() {
                        state.error = Some("Select at least one connection to export.".into());
                    } else if state.format == ExportFormat::RustDbEncrypted
                        && state.passphrase.trim().is_empty()
                    {
                        state.error = Some("Enter a passphrase for NightDB Encrypted export.".into());
                    } else {
                        action = ExportModalAction::Export {
                            selected_ids: state.selected_ids.clone(),
                            destination: PathBuf::from(&state.destination),
                            format: state.format,
                            options: ExportOptions {
                                format: Some(state.format),
                                clear_passwords: state.clear_passwords,
                                include_app_config: state.include_app_config,
                                include_history: state.include_history,
                                include_favorites: false,
                                passphrase: state.passphrase.clone(),
                            },
                        };
                    }
                }
                if ui.button("To URI (Clipboard)").pointer().clicked() {
                    let uris: Vec<String> = connections
                        .iter()
                        .filter(|c| state.selected_ids.contains(&c.id))
                        .map(|c| {
                            format!(
                                "// {}\n{}",
                                c.name,
                                connection_to_uri(c, !state.clear_passwords)
                            )
                        })
                        .collect();
                    action = ExportModalAction::CopyUris(uris.join("\n"));
                }
            });
        });
    });

    if modal.should_close() || close {
        state.open = false;
        state.passphrase.clear();
    }

    action
}

pub fn show_import_modal(
    ctx: &egui::Context,
    state: &mut ImportConnectionsModal,
    existing: &[ConnectionConfig],
) -> ImportModalAction {
    if !state.open {
        return ImportModalAction::None;
    }

    // Handle OS drag-and-drop onto the window while the modal is open
    let is_dragging_file = ctx.input(|i| !i.raw.hovered_files.is_empty());
    let dropped_files = ctx.input(|i| i.raw.dropped_files.clone());
    if let Some(file) = dropped_files.into_iter().next() {
        let path = file.path().to_path_buf();
        match file.bytes() {
            Ok(bytes) => state.open_from_bytes(Some(path), bytes),
            Err(_) => match std::fs::read(&path) {
                Ok(bytes) => state.open_from_bytes(Some(path), bytes),
                Err(e) => state.error = Some(format!("Could not read dropped file: {e}")),
            },
        }
    }

    let mut action = ImportModalAction::None;
    let mut close = false;

    let modal = egui::Modal::new(egui::Id::unique("import-connections-modal")).show(ctx, |ui| {
        let p = Palette::of(ui);
        ui.set_min_width(620.0);
        ui.set_max_width(740.0);

        // Header
        ui.horizontal(|ui| {
            let (icon_rect, _) =
                ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
            widgets::paint_icon(ui.painter(), icon_rect, widgets::Icon::Download, p.accent);
            ui.label(
                RichText::new("Import Connections")
                    .size(TextSize::LG)
                    .strong(),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::icon_button(ui, widgets::Icon::Close, "Close").clicked() {
                    close = true;
                }
                if state.bundle.is_some() || state.needs_passphrase {
                    if ui.button("Clear").pointer().clicked() {
                        state.reset_source();
                    }
                    if ui.button("Change File…").pointer().clicked() {
                        state.pick_file_and_load();
                    }
                }
            });
        });

        ui.add_space(Space::SM);

        // Dropzone (when no bundle is loaded yet and not awaiting passphrase)
        if state.bundle.is_none() && !state.needs_passphrase {
            let drop_fill = if is_dragging_file {
                p.accent.linear_multiply(0.14)
            } else {
                p.bg
            };
            let drop_stroke = if is_dragging_file {
                egui::Stroke::new(2.0, p.accent)
            } else {
                egui::Stroke::new(1.0, p.border)
            };

            let drop_resp = egui::Frame::NONE
                .fill(drop_fill)
                .stroke(drop_stroke)
                .corner_radius(Radius::LG)
                .inner_margin(egui::Margin::symmetric(20, 18))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.vertical_centered(|ui| {
                        let (drop_icon_rect, _) =
                            ui.allocate_exact_size(egui::vec2(28.0, 28.0), egui::Sense::hover());
                        widgets::paint_icon(
                            ui.painter(),
                            drop_icon_rect,
                            widgets::Icon::Download,
                            if is_dragging_file { p.accent } else { p.text_dim },
                        );
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(if is_dragging_file {
                                "Drop file to inspect connections"
                            } else {
                                "Drag & drop a connection export file here"
                            })
                            .size(TextSize::MD)
                            .strong()
                            .color(if is_dragging_file { p.accent } else { p.text }),
                        );
                        ui.add_space(3.0);
                        ui.label(
                            RichText::new("Auto-detects format, previews connections, and lets you choose what to import.")
                                .size(TextSize::SM)
                                .color(p.text_dim),
                        );
                        ui.add_space(12.0);
                    });

                    // Action buttons centered cleanly
                    ui.horizontal(|ui| {
                        let btns_w = 290.0;
                        ui.add_space(((ui.available_width() - btns_w) / 2.0).max(0.0));
                        if widgets::primary_button(ui, Some(widgets::Icon::Folder), "Browse File…")
                            .clicked()
                        {
                            state.pick_file_and_load();
                        }
                        if ui
                            .button(if state.show_paste_box {
                                "Hide Paste Area"
                            } else {
                                "Paste Text / URI / XML…"
                            })
                            .pointer()
                            .clicked()
                        {
                            state.show_paste_box = !state.show_paste_box;
                        }
                    });

                    ui.add_space(14.0);

                    // Supported tools in 3 clean, non-wrapping rows
                    let rows: [&[&str]; 3] = [
                        &["DBeaver", "DataGrip", "pgAdmin 4", "TablePlus", "Beekeeper Studio"],
                        &["HeidiSQL", "Navicat (.ncx)", "MySQL Workbench", "SSMS (.regsrvr)", "VS Code / ADS"],
                        &["MongoDB Compass", ".env / Docker Compose", "DbGate", "NoSQLBooster", "NightDB"],
                    ];
                    for (r_idx, row) in rows.iter().enumerate() {
                        if r_idx > 0 {
                            ui.add_space(5.0);
                        }
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            for tool in *row {
                                egui::Frame::NONE
                                    .fill(p.raised)
                                    .stroke(egui::Stroke::new(1.0, p.border))
                                    .corner_radius(Radius::SM)
                                    .inner_margin(egui::Margin::symmetric(8, 3))
                                    .show(ui, |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(*tool)
                                                    .size(TextSize::XS)
                                                    .color(p.text_dim),
                                            )
                                            .extend(),
                                        );
                                    });
                            }
                        });
                    }
                });

            if drop_resp.response.hovered() && !is_dragging_file {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Default);
            }

            if state.show_paste_box {
                ui.add_space(Space::SM);
                egui::Frame::NONE
                    .fill(p.bg)
                    .stroke(egui::Stroke::new(1.0, p.border))
                    .corner_radius(Radius::MD)
                    .inner_margin(8.0)
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new("Paste JSON, DataGrip XML, .env, docker-compose.yml, or connection URIs:")
                                .size(TextSize::XS)
                                .color(p.text_dim),
                        );
                        ui.add_space(4.0);
                        egui::ScrollArea::vertical().max_height(120.0).show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut state.paste_text)
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(4)
                                    .font(egui::TextStyle::Monospace),
                            );
                        });
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if widgets::primary_button(ui, None, "Parse Pasted Content").clicked()
                                && !state.paste_text.trim().is_empty()
                            {
                                let bytes = state.paste_text.as_bytes().to_vec();
                                state.open_from_bytes(None, bytes);
                            }
                        });
                    });
            }
        }

        // Passphrase prompt for NightDB encrypted backups
        if state.needs_passphrase {
            egui::Frame::NONE
                .fill(p.bg)
                .stroke(egui::Stroke::new(1.0, p.border))
                .corner_radius(Radius::MD)
                .inner_margin(12.0)
                .show(ui, |ui| {
                    ui.label("This backup is encrypted with Argon2id + AES-256-GCM. Enter passphrase:");
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        let resp = widgets::clearable_text_edit(
                            ui,
                            &mut state.passphrase,
                            Some(280.0),
                            |te| te.password(true),
                        );
                        let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if widgets::primary_button(ui, None, "Unlock").clicked() || enter {
                            state.try_parse();
                        }
                    });
                });
        }

        if let Some(err) = &state.error {
            ui.add_space(6.0);
            egui::Frame::NONE
                .fill(p.deleted.linear_multiply(0.12))
                .stroke(egui::Stroke::new(1.0, p.deleted))
                .corner_radius(Radius::MD)
                .inner_margin(8.0)
                .show(ui, |ui| {
                    ui.label(RichText::new(err).size(TextSize::SM).color(p.deleted));
                });
        }

        // Parsed bundle preview & per-connection selection
        if let Some(bundle) = &state.bundle {
            let fmt_label = bundle.source_format.label();
            let total = bundle.connections.len();
            let selected_count = state.selected_indices.len();

            // Detected source banner
            egui::Frame::NONE
                .fill(p.bg)
                .stroke(egui::Stroke::new(1.0, p.border))
                .corner_radius(Radius::MD)
                .inner_margin(egui::Margin::symmetric(10, 7))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        draw_status_pill(ui, fmt_label, p.accent);
                        if let Some(path) = &state.source_path {
                            let fname = path
                                .file_name()
                                .and_then(|s| s.to_str())
                                .unwrap_or("file");
                            ui.label(
                                RichText::new(fname)
                                    .size(TextSize::SM)
                                    .color(p.text)
                                    .strong(),
                            );
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("{selected_count} of {total} selected"))
                                    .size(TextSize::SM)
                                    .color(p.text_dim),
                            );
                        });
                    });
                });

            ui.add_space(8.0);

            // Search + quick select bar
            ui.horizontal(|ui| {
                widgets::clearable_text_edit(ui, &mut state.search, Some(220.0), |te| {
                    te.hint_text("Filter connections…")
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("New Only").pointer().clicked() {
                        state.selected_indices = bundle
                            .connections
                            .iter()
                            .enumerate()
                            .filter(|(_, c)| {
                                !existing
                                    .iter()
                                    .any(|e| e.id == c.id || (!c.name.is_empty() && e.name == c.name))
                            })
                            .map(|(idx, _)| idx)
                            .collect();
                    }
                    if ui.small_button("None").pointer().clicked() {
                        state.selected_indices.clear();
                    }
                    if ui.small_button("All").pointer().clicked() {
                        state.selected_indices = (0..total).collect();
                    }
                });
            });

            ui.add_space(6.0);

            let q = state.search.trim().to_ascii_lowercase();
            let filtered_indices: Vec<usize> = bundle
                .connections
                .iter()
                .enumerate()
                .filter(|(_, c)| {
                    if q.is_empty() {
                        return true;
                    }
                    c.name.to_ascii_lowercase().contains(&q)
                        || c.host.to_ascii_lowercase().contains(&q)
                        || c.database.to_ascii_lowercase().contains(&q)
                        || c.kind.short_label().to_ascii_lowercase().contains(&q)
                        || c.group.to_ascii_lowercase().contains(&q)
                })
                .map(|(i, _)| i)
                .collect();

            let all_filtered_sel = !filtered_indices.is_empty()
                && filtered_indices
                    .iter()
                    .all(|idx| state.selected_indices.contains(idx));

            egui::Frame::NONE
                .fill(p.bg)
                .stroke(egui::Stroke::new(1.0, p.border))
                .corner_radius(Radius::MD)
                .inner_margin(0.0)
                .show(ui, |ui| {
                    let table_w = ui.available_width();
                    let col_type_w = 90.0;
                    let col_status_w = 84.0;
                    let scrollbar_reserve = 12.0;
                    let rem = (table_w - COL_CHECK_W - col_type_w - col_status_w - scrollbar_reserve)
                        .max(200.0);
                    let col_name_w = (rem * 0.56).floor();
                    let col_server_w = (rem - col_name_w).max(100.0);

                    // Header row
                    let (hdr_rect, _) = ui.allocate_exact_size(
                        egui::vec2(table_w, TABLE_HDR_H),
                        egui::Sense::hover(),
                    );
                    paint_table_header_bg(ui, hdr_rect, p);
                    let mut hdr_ui = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(hdr_rect)
                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    );
                    hdr_ui.spacing_mut().item_spacing.x = 0.0;

                    let mut checked = all_filtered_sel;
                    if table_checkbox_cell(&mut hdr_ui, COL_CHECK_W, TABLE_HDR_H, &mut checked) {
                        if checked {
                            for idx in &filtered_indices {
                                state.selected_indices.insert(*idx);
                            }
                        } else {
                            for idx in &filtered_indices {
                                state.selected_indices.remove(idx);
                            }
                        }
                    }
                    table_header_label(&mut hdr_ui, col_name_w, "Name", p);
                    table_header_label(&mut hdr_ui, col_type_w, "Type", p);
                    table_header_label(&mut hdr_ui, col_server_w, "Server", p);
                    table_header_label(&mut hdr_ui, col_status_w, "Status", p);

                    egui::ScrollArea::vertical()
                        .max_height(260.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            let row_w = ui.available_width();
                            for (vis_idx, &idx) in filtered_indices.iter().enumerate() {
                                let c = &bundle.connections[idx];
                                let mut is_sel = state.selected_indices.contains(&idx);
                                let exists = existing
                                    .iter()
                                    .any(|e| e.id == c.id || (!c.name.is_empty() && e.name == c.name));

                                let (row_rect, row_resp) = ui.allocate_exact_size(
                                    egui::vec2(row_w, TABLE_ROW_H),
                                    egui::Sense::click(),
                                );
                                let hovered = row_resp.hovered();
                                paint_table_row_bg(ui, row_rect, vis_idx, hovered, p);
                                if hovered {
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                }

                                let mut row_ui = ui.new_child(
                                    egui::UiBuilder::new()
                                        .max_rect(row_rect)
                                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                                );
                                row_ui.spacing_mut().item_spacing.x = 0.0;

                                let cb_changed = table_checkbox_cell(
                                    &mut row_ui,
                                    COL_CHECK_W,
                                    TABLE_ROW_H,
                                    &mut is_sel,
                                );
                                let toggled = cb_changed || row_resp.clicked();
                                if row_resp.clicked() && !cb_changed {
                                    is_sel = !is_sel;
                                }
                                if toggled {
                                    if is_sel {
                                        state.selected_indices.insert(idx);
                                    } else {
                                        state.selected_indices.remove(&idx);
                                    }
                                }

                                table_cell(&mut row_ui, col_name_w, TABLE_ROW_H, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&c.name)
                                                    .size(TextSize::SM)
                                                    .color(p.text),
                                            )
                                            .truncate(),
                                        );
                                        if c.ssh.enabled {
                                            draw_status_pill(ui, "SSH", p.text_dim);
                                        }
                                        if c.ssl {
                                            draw_status_pill(ui, "TLS", p.text_dim);
                                        }
                                    });
                                });
                                table_cell(&mut row_ui, col_type_w, TABLE_ROW_H, |ui| {
                                    draw_type_cell(ui, c.kind, p);
                                });
                                table_cell(&mut row_ui, col_server_w, TABLE_ROW_H, |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(server_display(c))
                                                .size(TextSize::SM)
                                                .monospace()
                                                .color(p.text_dim),
                                        )
                                        .truncate(),
                                    );
                                });
                                table_cell(&mut row_ui, col_status_w, TABLE_ROW_H, |ui| {
                                    if exists {
                                        draw_status_pill(ui, "Exists", p.modified);
                                    } else {
                                        draw_status_pill(ui, "New", p.accent);
                                    }
                                });
                            }
                        });
                });

            if !bundle.warnings.is_empty() {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let toggle_lbl = if state.show_warnings {
                        format!("▼ {} warning(s)", bundle.warnings.len())
                    } else {
                        format!("▶ {} warning(s) while reading", bundle.warnings.len())
                    };
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(toggle_lbl)
                                    .size(TextSize::SM)
                                    .color(p.modified),
                            )
                            .frame(false),
                        )
                        .pointer()
                        .clicked()
                    {
                        state.show_warnings = !state.show_warnings;
                    }
                });
                if state.show_warnings {
                    egui::Frame::NONE
                        .fill(p.modified.linear_multiply(0.08))
                        .stroke(egui::Stroke::new(1.0, p.modified.linear_multiply(0.4)))
                        .corner_radius(Radius::SM)
                        .inner_margin(8.0)
                        .show(ui, |ui| {
                            for w in &bundle.warnings {
                                ui.label(
                                    RichText::new(format!("• {w}"))
                                        .size(TextSize::XS)
                                        .color(p.text_dim),
                                );
                            }
                        });
                }
            }

            ui.add_space(Space::SM);
            ui.horizontal(|ui| {
                ui.label("On conflict:");
                ui.radio_value(&mut state.conflict_strategy, ConflictStrategy::Skip, "Skip");
                ui.radio_value(
                    &mut state.conflict_strategy,
                    ConflictStrategy::Overwrite,
                    "Overwrite",
                );
                ui.radio_value(
                    &mut state.conflict_strategy,
                    ConflictStrategy::Rename,
                    "Rename (keep both)",
                );
            });
        }

        ui.add_space(Space::MD);
        ui.separator();
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Cancel").pointer().clicked() {
                    close = true;
                }
                if let Some(bundle) = &state.bundle {
                    let count = state.selected_indices.len();
                    if widgets::primary_button(ui, None, &format!("Import {count} Connections"))
                        .clicked()
                        && count > 0
                    {
                        let chosen: Vec<ConnectionConfig> = bundle
                            .connections
                            .iter()
                            .enumerate()
                            .filter(|(idx, _)| state.selected_indices.contains(idx))
                            .map(|(_, c)| c.clone())
                            .collect();
                        action = ImportModalAction::Import {
                            connections: chosen,
                            strategy: state.conflict_strategy,
                        };
                    }
                }
            });
        });
    });

    if modal.should_close() || close {
        state.open = false;
        state.passphrase.clear();
        state.raw_bytes.clear();
    }

    action
}
