//! Modal dialogs: connection editor, change review and confirmations.
use egui::{RichText, Ui};
use rustdb_core::model::{ConnectionConfig, DbKind, new_connection_id};

use crate::editor::code_view;
use crate::fonts::semibold;
use crate::theme::{Palette, Space, TabColor, TextSize};
use crate::widgets::{self, Icon};

pub struct ConnectionForm {
    pub config: ConnectionConfig,
    port: String,
    is_new: bool,
    pub testing: bool,
    pub test_result: Option<Result<String, String>>,
}

impl ConnectionForm {
    pub fn new_connection() -> Self {
        Self {
            config: ConnectionConfig {
                id: new_connection_id(),
                host: "localhost".into(),
                ..Default::default()
            },
            port: String::new(),
            is_new: true,
            testing: false,
            test_result: None,
        }
    }

    pub fn edit(config: ConnectionConfig) -> Self {
        Self {
            port: if config.port == 0 {
                String::new()
            } else {
                config.port.to_string()
            },
            config,
            is_new: false,
            testing: false,
            test_result: None,
        }
    }

    /// The configuration with derived fields filled in, or what is missing.
    fn finished(&self) -> Result<ConnectionConfig, String> {
        let mut c = self.config.clone();
        if c.kind == DbKind::Sqlite {
            if c.file_path.trim().is_empty() {
                return Err("Choose a database file".into());
            }
        } else {
            if c.host.trim().is_empty() {
                return Err("Enter the server host".into());
            }
            c.port = if self.port.trim().is_empty() {
                c.kind.default_port()
            } else {
                self.port
                    .trim()
                    .parse()
                    .map_err(|_| "Port must be a number between 1 and 65535".to_string())?
            };
        }
        if c.name.trim().is_empty() {
            c.name = if c.kind == DbKind::Sqlite {
                std::path::Path::new(&c.file_path)
                    .file_stem()
                    .map_or("SQLite".into(), |s| s.to_string_lossy().into_owned())
            } else if c.database.is_empty() {
                c.host.clone()
            } else {
                format!("{} @ {}", c.database, c.host)
            };
        }
        Ok(c)
    }
}

pub enum FormResult {
    Open,
    Cancel,
    Save { config: ConnectionConfig, connect: bool },
    Test(ConnectionConfig),
    /// Create an empty SQLite file, then save and connect.
    CreateFile(ConnectionConfig),
}

fn field(ui: &mut Ui, label: &str, value: &mut String, hint: &str, password: bool) {
    let p = Palette::of(ui);
    ui.label(RichText::new(label).color(p.text_dim));
    ui.add(
        egui::TextEdit::singleline(value)
            .hint_text(hint)
            .password(password)
            .desired_width(300.0),
    );
    ui.end_row();
}

pub fn connection_form(ctx: &egui::Context, form: &mut ConnectionForm) -> FormResult {
    let mut result = FormResult::Open;
    let modal = egui::Modal::new(egui::Id::unique("connection-form")).show(ctx, |ui| {
        let p = Palette::of(ui);
        ui.set_width(440.0);
        ui.label(
            RichText::new(if form.is_new {
                "New connection"
            } else {
                "Edit connection"
            })
            .font(semibold(TextSize::LG)),
        );
        ui.add_space(Space::SM);
        let engines = [
            (DbKind::Sqlite, "SQLite"),
            (DbKind::Postgres, "PostgreSQL"),
            (DbKind::Mysql, "MySQL / MariaDB"),
            (DbKind::Mssql, "SQL Server"),
        ];
        if let Some(kind) = widgets::segmented(ui, form.config.kind, &engines) {
            form.config.kind = kind;
            form.port.clear();
            form.test_result = None;
        }
        ui.add_space(Space::MD);
        let c = &mut form.config;
        let mut create = false;
        egui::Grid::new("connection-fields")
            .num_columns(2)
            .spacing([Space::MD, Space::SM])
            .show(ui, |ui| {
                field(ui, "Name", &mut c.name, "Optional", false);
                if c.kind == DbKind::Sqlite {
                    field(ui, "File", &mut c.file_path, r"C:\data\app.sqlite", false);
                    ui.label("");
                    ui.horizontal(|ui| {
                        if widgets::icon_text_button(ui, Icon::Folder, "Browse…", false, None)
                            .clicked()
                            && let Some(path) = rfd::FileDialog::new()
                                .add_filter("SQLite", &["sqlite", "sqlite3", "db", "db3"])
                                .add_filter("All files", &["*"])
                                .pick_file()
                        {
                            c.file_path = path.display().to_string();
                        }
                        if widgets::icon_text_button(ui, Icon::Plus, "Create new…", false, None)
                            .clicked()
                            && let Some(path) = rfd::FileDialog::new()
                                .set_file_name("database.sqlite")
                                .save_file()
                        {
                            c.file_path = path.display().to_string();
                            create = true;
                        }
                    });
                    ui.end_row();
                } else {
                    let host_hint = if c.kind == DbKind::Mssql {
                        r"localhost or server\instance"
                    } else {
                        "localhost"
                    };
                    field(ui, "Host", &mut c.host, host_hint, false);
                    let port_hint = c.kind.default_port().to_string();
                    field(ui, "Port", &mut form.port, &port_hint, false);
                    let user_hint = if c.kind == DbKind::Mssql && cfg!(windows) {
                        "Empty for Windows authentication"
                    } else {
                        ""
                    };
                    field(ui, "User", &mut c.username, user_hint, false);
                    field(ui, "Password", &mut c.password, "", true);
                    field(ui, "Database", &mut c.database, "Default", false);
                    ui.label(RichText::new("TLS").color(p.text_dim));
                    ui.checkbox(&mut c.ssl, "Require an encrypted, verified connection");
                    ui.end_row();
                }
                ui.label(RichText::new("Safety").color(p.text_dim));
                ui.checkbox(&mut c.read_only, "Read-only (no editing in grids)");
                ui.end_row();
                ui.label(RichText::new("Colour").color(p.text_dim));
                ui.horizontal(|ui| {
                    for (i, color) in TabColor::ALL.iter().enumerate() {
                        let (rect, response) = ui
                            .allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::click());
                        let fill = color.rgb().unwrap_or(p.control);
                        ui.painter().circle_filled(rect.center(), 7.0, fill);
                        if c.color as usize == i {
                            ui.painter().circle_stroke(
                                rect.center(),
                                9.5,
                                egui::Stroke::new(1.5, p.accent),
                            );
                        }
                        if response.on_hover_text(color.label()).clicked() {
                            c.color = i as u8;
                        }
                    }
                });
                ui.end_row();
            });
        if create {
            match form.finished() {
                Ok(config) => result = FormResult::CreateFile(config),
                Err(e) => form.test_result = Some(Err(e)),
            }
        }
        if let Some(test) = &form.test_result {
            ui.add_space(Space::SM);
            let (color, text) = match test {
                Ok(text) => (p.added, text),
                Err(text) => (p.deleted, text),
            };
            ui.add(egui::Label::new(RichText::new(text).color(color)).wrap());
        }
        ui.add_space(Space::MD);
        ui.horizontal(|ui| {
            if form.testing {
                ui.add(egui::Spinner::new());
                ui.label("Testing…");
            } else if ui.button("Test connection").clicked() {
                match form.finished() {
                    Ok(config) => result = FormResult::Test(config),
                    Err(e) => form.test_result = Some(Err(e)),
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let connect = widgets::primary_button(ui, Some(Icon::Check), "Save & connect")
                    .clicked();
                let save = ui.button("Save").clicked();
                if ui.button("Cancel").clicked() {
                    result = FormResult::Cancel;
                }
                if connect || save {
                    match form.finished() {
                        Ok(config) => result = FormResult::Save { config, connect },
                        Err(e) => form.test_result = Some(Err(e)),
                    }
                }
            });
        });
    });
    if modal.should_close() && matches!(result, FormResult::Open) {
        result = FormResult::Cancel;
    }
    result
}

/// Review of the statements that will be committed. `Some(true)` commits.
pub fn review(
    ctx: &egui::Context,
    sql: &str,
    kind: DbKind,
    count: usize,
    committing: bool,
    error: Option<&str>,
) -> Option<bool> {
    let mut answer = None;
    let modal = egui::Modal::new(egui::Id::unique("review-changes")).show(ctx, |ui| {
        let p = Palette::of(ui);
        ui.set_width(640.0);
        ui.label(RichText::new("Review changes").font(semibold(TextSize::LG)));
        ui.label(
            RichText::new(format!(
                "{count} row change{} will be committed in one transaction.",
                if count == 1 { "" } else { "s" }
            ))
            .color(p.text_dim),
        );
        ui.add_space(Space::SM);
        egui::Frame::new()
            .fill(p.panel_bg)
            .stroke(egui::Stroke::new(1.0, p.border))
            .inner_margin(10)
            .corner_radius(6)
            .show(ui, |ui| {
                egui::ScrollArea::both()
                    .max_height(360.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| code_view(ui, sql, kind));
            });
        if let Some(error) = error {
            ui.add_space(Space::SM);
            egui::Frame::new()
                .fill(p.deleted.gamma_multiply(0.12))
                .stroke(egui::Stroke::new(1.0, p.deleted.gamma_multiply(0.45)))
                .inner_margin(egui::Margin::symmetric(10, 8))
                .corner_radius(6)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let (icon, _) =
                            ui.allocate_exact_size(egui::vec2(16.0, 20.0), egui::Sense::hover());
                        widgets::paint_icon(ui.painter(), icon, Icon::Info, p.deleted);
                        ui.add(egui::Label::new(RichText::new(error).color(p.deleted)).wrap());
                    });
                });
        }
        ui.add_space(Space::MD);
        ui.horizontal(|ui| {
            if widgets::icon_text_button(ui, Icon::Copy, "Copy SQL", false, None).clicked() {
                ui.ctx().copy_text(sql.to_string());
            }
            if committing {
                ui.add_space(Space::SM);
                ui.add(egui::Spinner::new());
                ui.label(RichText::new("Committing…").color(p.text_dim));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_enabled_ui(!committing, |ui| {
                    if widgets::filled_button(ui, Some(Icon::Check), "Commit", p.success_fill)
                        .clicked()
                    {
                        answer = Some(true);
                    }
                });
                if ui.button("Cancel").clicked() {
                    answer = Some(false);
                }
            });
        });
    });
    if modal.should_close() && answer.is_none() {
        answer = Some(false);
    }
    answer
}

/// Destructive action confirmation. `Some(true)` proceeds.
pub fn confirm(ctx: &egui::Context, title: &str, text: &str, action: &str) -> Option<bool> {
    let mut answer = None;
    let modal = egui::Modal::new(egui::Id::unique("confirm")).show(ctx, |ui| {
        let p = Palette::of(ui);
        ui.set_width(380.0);
        ui.label(RichText::new(title).font(semibold(TextSize::LG)));
        ui.add_space(Space::SM);
        ui.add(egui::Label::new(RichText::new(text).color(p.text_dim)).wrap());
        ui.add_space(Space::MD);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::filled_button(ui, None, action, p.danger_fill).clicked() {
                answer = Some(true);
            }
            if ui.button("Cancel").clicked() {
                answer = Some(false);
            }
        });
    });
    if modal.should_close() && answer.is_none() {
        answer = Some(false);
    }
    answer
}
