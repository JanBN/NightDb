//! Modal dialogs for MySQL database export, import, and live dump progress.
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::Local;
use egui::RichText;
use nightdb_core::dump::{DumpContent, DumpOptions, DumpOutputMode, DumpProgress};

use crate::fonts::semibold;
use crate::theme::{Palette, Space, TextSize};
use crate::widgets::{self, Icon};

#[derive(Debug, Clone)]
pub struct DbExportDialog {
    pub open: bool,
    pub conn_id: String,
    pub conn_name: String,
    pub databases: Vec<String>,
    pub options: DumpOptions,
    pub destination: String,
}

impl Default for DbExportDialog {
    fn default() -> Self {
        Self {
            open: false,
            conn_id: String::new(),
            conn_name: String::new(),
            databases: Vec::new(),
            options: DumpOptions::default(),
            destination: String::new(),
        }
    }
}

impl DbExportDialog {
    pub fn open_for(&mut self, conn_id: String, conn_name: String, databases: Vec<String>) {
        self.open = true;
        self.conn_id = conn_id;
        self.conn_name = conn_name;
        self.databases = databases;
        self.options = DumpOptions::default();
        if self.databases.len() > 1 {
            self.options.output_mode = DumpOutputMode::ZipArchive;
        }
        self.destination = default_export_destination(&self.databases, self.options.output_mode);
    }
}

fn default_export_destination(databases: &[String], mode: DumpOutputMode) -> String {
    let date = Local::now().format("%Y%m%d-%H%M%S").to_string();
    let base = if databases.len() == 1 {
        format!("{}-{date}", databases[0])
    } else {
        format!("mysql-backup-{date}")
    };
    let desktop = dirs_or_cwd();
    match mode {
        DumpOutputMode::SingleSqlFile => desktop.join(format!("{base}.sql")).display().to_string(),
        DumpOutputMode::ZipArchive => desktop.join(format!("{base}.zip")).display().to_string(),
        DumpOutputMode::FolderOfSqlFiles => desktop.join(&base).display().to_string(),
    }
}

fn dirs_or_cwd() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

#[derive(Debug, Clone)]
pub struct DbImportDialog {
    pub open: bool,
    pub conn_id: String,
    pub conn_name: String,
    /// When `Some`, imports directly into this database (ignoring `USE`/`CREATE DATABASE` in dump).
    pub target_database: Option<String>,
    pub override_target_db: bool,
    pub custom_target_db: String,
    pub source_path: String,
}

impl Default for DbImportDialog {
    fn default() -> Self {
        Self {
            open: false,
            conn_id: String::new(),
            conn_name: String::new(),
            target_database: None,
            override_target_db: false,
            custom_target_db: String::new(),
            source_path: String::new(),
        }
    }
}

impl DbImportDialog {
    pub fn open_server(&mut self, conn_id: String, conn_name: String) {
        self.open = true;
        self.conn_id = conn_id;
        self.conn_name = conn_name;
        self.target_database = None;
        self.override_target_db = false;
        self.custom_target_db.clear();
        self.source_path.clear();
    }

    pub fn open_database(&mut self, conn_id: String, conn_name: String, database: String) {
        self.open = true;
        self.conn_id = conn_id;
        self.conn_name = conn_name;
        self.target_database = Some(database.clone());
        self.override_target_db = true;
        self.custom_target_db = database;
        self.source_path.clear();
    }

    pub fn effective_target_db(&self) -> Option<String> {
        if self.override_target_db {
            let trimmed = self.custom_target_db.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
        None
    }
}

#[derive(Clone)]
pub struct DbDumpProgressState {
    pub active: bool,
    pub is_import: bool,
    pub progress: DumpProgress,
    pub cancel_flag: Arc<AtomicBool>,
}

impl Default for DbDumpProgressState {
    fn default() -> Self {
        Self {
            active: false,
            is_import: false,
            progress: DumpProgress::default(),
            cancel_flag: Arc::new(AtomicBool::new(false)),
        }
    }
}

pub enum DbExportAction {
    StartExport {
        conn_id: String,
        databases: Vec<String>,
        options: DumpOptions,
        destination: PathBuf,
    },
}

pub enum DbImportAction {
    StartImport {
        conn_id: String,
        source_path: PathBuf,
        target_database: Option<String>,
    },
}

pub fn show_export(ctx: &egui::Context, dlg: &mut DbExportDialog) -> Option<DbExportAction> {
    if !dlg.open {
        return None;
    }
    let mut action = None;
    let mut keep_open = true;

    let title = if dlg.databases.len() == 1 {
        format!("Export MySQL Database `{}`", dlg.databases[0])
    } else {
        format!("Export {} MySQL Databases", dlg.databases.len())
    };

    egui::Window::new(title)
        .open(&mut keep_open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(500.0)
        .show(ctx, |ui| {
            let p = Palette::of(ui);
            ui.label(
                RichText::new(format!("Server: {}", dlg.conn_name))
                    .size(TextSize::MD)
                    .color(p.text_dim),
            );
            if dlg.databases.len() > 1 {
                let preview = if dlg.databases.len() <= 5 {
                    dlg.databases.join(", ")
                } else {
                    format!(
                        "{}, … (+{} more)",
                        dlg.databases[..4].join(", "),
                        dlg.databases.len() - 4
                    )
                };
                ui.label(
                    RichText::new(format!("Databases: {preview}"))
                        .size(TextSize::SM)
                        .color(p.text_dim),
                );
            }
            ui.add_space(Space::MD);

            // Output format
            ui.label(RichText::new("Output format").font(semibold(TextSize::MD)));
            ui.horizontal(|ui| {
                for mode in [
                    DumpOutputMode::SingleSqlFile,
                    DumpOutputMode::ZipArchive,
                    DumpOutputMode::FolderOfSqlFiles,
                ] {
                    if ui
                        .radio_value(&mut dlg.options.output_mode, mode, mode.label())
                        .clicked()
                    {
                        dlg.destination =
                            default_export_destination(&dlg.databases, dlg.options.output_mode);
                    }
                }
            });
            ui.add_space(Space::SM);

            // Destination path
            ui.label(RichText::new("Destination").font(semibold(TextSize::MD)));
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut dlg.destination)
                        .desired_width(385.0)
                        .hint_text("Choose output file or folder…"),
                );
                if ui.button("Browse…").clicked() {
                    let picked = match dlg.options.output_mode {
                        DumpOutputMode::SingleSqlFile => rfd::FileDialog::new()
                            .add_filter("SQL script", &["sql"])
                            .set_file_name(
                                PathBuf::from(&dlg.destination)
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .unwrap_or("backup.sql"),
                            )
                            .save_file(),
                        DumpOutputMode::ZipArchive => rfd::FileDialog::new()
                            .add_filter("ZIP archive", &["zip"])
                            .set_file_name(
                                PathBuf::from(&dlg.destination)
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .unwrap_or("backup.zip"),
                            )
                            .save_file(),
                        DumpOutputMode::FolderOfSqlFiles => rfd::FileDialog::new().pick_folder(),
                    };
                    if let Some(path) = picked {
                        dlg.destination = path.display().to_string();
                    }
                }
            });
            ui.add_space(Space::MD);

            // Content
            ui.label(RichText::new("Content").font(semibold(TextSize::MD)));
            ui.horizontal(|ui| {
                for c in [
                    DumpContent::StructureAndData,
                    DumpContent::StructureOnly,
                    DumpContent::DataOnly,
                ] {
                    ui.radio_value(&mut dlg.options.content, c, c.label());
                }
            });
            ui.add_space(Space::SM);

            // Objects
            ui.label(RichText::new("Objects").font(semibold(TextSize::MD)));
            ui.horizontal(|ui| {
                ui.checkbox(&mut dlg.options.include_tables, "Tables");
                ui.checkbox(&mut dlg.options.include_views, "Views");
                ui.checkbox(&mut dlg.options.include_routines, "Routines");
                ui.checkbox(&mut dlg.options.include_triggers, "Triggers");
                ui.checkbox(&mut dlg.options.include_events, "Events");
            });
            ui.add_space(Space::SM);

            // Options
            ui.label(RichText::new("Options").font(semibold(TextSize::MD)));
            ui.checkbox(
                &mut dlg.options.create_database_if_not_exists,
                "Include CREATE DATABASE IF NOT EXISTS + USE",
            );
            ui.checkbox(
                &mut dlg.options.drop_table_if_exists,
                "Include DROP TABLE / VIEW IF EXISTS",
            );
            ui.checkbox(
                &mut dlg.options.single_transaction,
                "Consistent snapshot (InnoDB single transaction)",
            );
            ui.checkbox(
                &mut dlg.options.disable_foreign_keys,
                "Disable FOREIGN_KEY_CHECKS & wrap in COMMIT",
            );

            ui.add_space(Space::LG);
            ui.separator();
            ui.add_space(Space::SM);
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let can_start = !dlg.destination.trim().is_empty() && !dlg.databases.is_empty();
                    ui.add_enabled_ui(can_start, |ui| {
                        if widgets::primary_button(ui, Some(Icon::Download), "Export").clicked() {
                            action = Some(DbExportAction::StartExport {
                                conn_id: dlg.conn_id.clone(),
                                databases: dlg.databases.clone(),
                                options: dlg.options.clone(),
                                destination: PathBuf::from(dlg.destination.trim()),
                            });
                            dlg.open = false;
                        }
                    });
                    if ui.button("Cancel").clicked() {
                        dlg.open = false;
                    }
                });
            });
        });

    if !keep_open {
        dlg.open = false;
    }
    action
}

pub fn show_import(ctx: &egui::Context, dlg: &mut DbImportDialog) -> Option<DbImportAction> {
    if !dlg.open {
        return None;
    }
    let mut action = None;
    let mut keep_open = true;

    let title = match &dlg.target_database {
        Some(db) => format!("Import SQL into `{db}`"),
        None => "Import MySQL Database(s)".to_string(),
    };

    egui::Window::new(title)
        .open(&mut keep_open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(480.0)
        .show(ctx, |ui| {
            let p = Palette::of(ui);
            ui.label(
                RichText::new(format!("Target server: {}", dlg.conn_name))
                    .size(TextSize::MD)
                    .color(p.text_dim),
            );
            ui.add_space(Space::MD);

            ui.label(RichText::new("Source file (.sql or .zip)").font(semibold(TextSize::MD)));
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut dlg.source_path)
                        .desired_width(365.0)
                        .hint_text("Select .sql or .zip backup…"),
                );
                if ui.button("Browse…").clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .add_filter("MySQL backup (SQL / ZIP)", &["sql", "zip"])
                        .pick_file()
                {
                    dlg.source_path = path.display().to_string();
                }
            });
            ui.add_space(Space::MD);

            ui.checkbox(
                &mut dlg.override_target_db,
                "Import into a specific target database (override USE / CREATE DATABASE)",
            );
            if dlg.override_target_db {
                ui.horizontal(|ui| {
                    ui.label("Target database:");
                    ui.add(
                        egui::TextEdit::singleline(&mut dlg.custom_target_db)
                            .desired_width(240.0)
                            .hint_text("e.g. local_dev_db"),
                    );
                });
            } else {
                ui.label(
                    RichText::new("Databases will be created/selected according to the SQL dump.")
                        .size(TextSize::SM)
                        .color(p.text_dim),
                );
            }

            ui.add_space(Space::LG);
            ui.separator();
            ui.add_space(Space::SM);
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let valid_target = !dlg.override_target_db || !dlg.custom_target_db.trim().is_empty();
                    let can_start = !dlg.source_path.trim().is_empty() && valid_target;
                    ui.add_enabled_ui(can_start, |ui| {
                        if widgets::primary_button(ui, None, "Import").clicked() {
                            action = Some(DbImportAction::StartImport {
                                conn_id: dlg.conn_id.clone(),
                                source_path: PathBuf::from(dlg.source_path.trim()),
                                target_database: dlg.effective_target_db(),
                            });
                            dlg.open = false;
                        }
                    });
                    if ui.button("Cancel").clicked() {
                        dlg.open = false;
                    }
                });
            });
        });

    if !keep_open {
        dlg.open = false;
    }
    action
}

pub fn show_progress(ctx: &egui::Context, state: &DbDumpProgressState) {
    if !state.active {
        return;
    }
    let title = if state.is_import {
        "Importing MySQL Database…"
    } else {
        "Exporting MySQL Database…"
    };

    egui::Window::new(title)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .default_width(420.0)
        .show(ctx, |ui| {
            let p = Palette::of(ui);
            let pr = &state.progress;
            let db_info = if pr.db_total > 0 {
                format!("{} ({}/{})", pr.database, pr.db_index, pr.db_total)
            } else {
                pr.database.clone()
            };
            ui.label(RichText::new(format!("{}: {db_info}", pr.phase)).font(semibold(TextSize::MD)));
            if !pr.object.is_empty() {
                ui.label(
                    RichText::new(format!(
                        "Object: {} ({}/{})",
                        pr.object, pr.object_index, pr.object_total
                    ))
                    .size(TextSize::SM)
                    .color(p.text_dim),
                );
            }
            ui.add_space(Space::SM);

            let frac = if pr.object_total > 0 {
                (pr.object_index as f32 / pr.object_total as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            ui.add(egui::ProgressBar::new(frac).animate(true));
            ui.add_space(Space::SM);

            let kb = pr.bytes_processed as f64 / 1024.0;
            let stats = if state.is_import {
                format!("Statements executed: {}   •   Processed: {kb:.1} KB", pr.rows_processed)
            } else {
                format!("Rows exported: {}   •   Written: {kb:.1} KB", pr.rows_processed)
            };
            ui.label(RichText::new(stats).size(TextSize::SM).color(p.text_dim));
            ui.add_space(Space::MD);

            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let cancelling = state.cancel_flag.load(Ordering::Relaxed);
                    if ui
                        .add_enabled(!cancelling, egui::Button::new(if cancelling { "Cancelling…" } else { "Cancel" }))
                        .clicked()
                    {
                        state.cancel_flag.store(true, Ordering::Relaxed);
                    }
                });
            });
        });
}
