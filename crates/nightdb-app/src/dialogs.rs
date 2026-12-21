//! Modal dialogs: connection editor, change review and confirmations.
use egui::{RichText, Ui};
use nightdb_core::model::{ConnectionConfig, DbKind, SshAuthMethod, new_connection_id};

use crate::editor::code_view;
use crate::Review;
use crate::fonts::semibold;
use crate::theme::{Palette, Space, TabColor, TextSize};
use crate::widgets::{self, Icon};

pub struct ConnectionForm {
    pub config: ConnectionConfig,
    port: String,
    ssh_port: String,
    tags_input: String,
    uri_input: String,
    show_uri_import: bool,
    show_password: bool,
    show_ssh_password: bool,
    show_ssh_passphrase: bool,
    pub existing_groups: Vec<String>,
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
            ssh_port: String::new(),
            tags_input: String::new(),
            uri_input: String::new(),
            show_uri_import: false,
            show_password: false,
            show_ssh_password: false,
            show_ssh_passphrase: false,
            existing_groups: Vec::new(),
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
            ssh_port: if config.ssh.port == 0 {
                String::new()
            } else {
                config.ssh.port.to_string()
            },
            tags_input: config.tags_csv(),
            uri_input: String::new(),
            show_uri_import: false,
            show_password: false,
            show_ssh_password: false,
            show_ssh_passphrase: false,
            existing_groups: Vec::new(),
            config,
            is_new: false,
            testing: false,
            test_result: None,
        }
    }

    pub fn with_groups(mut self, groups: Vec<String>) -> Self {
        self.existing_groups = groups;
        self
    }

    /// The configuration with derived fields filled in, or what is missing.
    fn finished(&self) -> Result<ConnectionConfig, String> {
        let mut c = self.config.clone();
        c.group = c.group.trim().to_string();
        c.notes = c.notes.trim().to_string();
        c.set_tags_csv(&self.tags_input);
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
            if c.ssh.enabled {
                if c.ssh.host.trim().is_empty() {
                    return Err("Enter the SSH host".into());
                }
                if c.ssh.username.trim().is_empty() {
                    return Err("Enter the SSH username".into());
                }
                c.ssh.port = if self.ssh_port.trim().is_empty() {
                    22
                } else {
                    self.ssh_port
                        .trim()
                        .parse::<u16>()
                        .ok()
                        .filter(|&p| p > 0)
                        .ok_or_else(|| "SSH port must be a number between 1 and 65535".to_string())?
                };
                if c.ssh.auth_method == SshAuthMethod::PrivateKey
                    && c.ssh.private_key_path.trim().is_empty()
                {
                    return Err("Choose an SSH private key file".into());
                }
            }
        }
        if c.prompt_password && c.kind != DbKind::Sqlite {
            c.password.clear();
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
    /// Close the form and open the Import Connections modal.
    ImportConnections,
}

fn field(ui: &mut Ui, label: &str, value: &mut String, hint: &str, password: bool) {
    let p = Palette::of(ui);
    ui.label(RichText::new(label).color(p.text_dim));
    widgets::clearable_text_edit(ui, value, Some(300.0), |te| {
        te.hint_text(hint).password(password)
    });
    ui.end_row();
}

fn password_field(ui: &mut Ui, label: &str, value: &mut String, hint: &str, show: &mut bool) {
    password_field_enabled(ui, label, value, hint, show, true);
}

fn password_field_enabled(
    ui: &mut Ui,
    label: &str,
    value: &mut String,
    hint: &str,
    show: &mut bool,
    enabled: bool,
) {
    let p = Palette::of(ui);
    ui.label(RichText::new(label).color(p.text_dim));
    ui.add_enabled_ui(enabled, |ui| {
        ui.horizontal(|ui| {
            let btn_w = 24.0;
            let gap = ui.spacing().item_spacing.x;
            widgets::clearable_text_edit(ui, value, Some(300.0 - btn_w - gap), |te| {
                te.hint_text(hint).password(!*show)
            });
            let (icon, tip) = if *show {
                (Icon::ViewOff, "Hide password")
            } else {
                (Icon::View, "Show password")
            };
            if widgets::icon_button(ui, icon, tip).clicked() {
                *show = !*show;
            }
        });
    });
    ui.end_row();
}

fn import_connections_button(ui: &mut Ui) -> egui::Response {
    let p = Palette::of(ui);
    let galley = ui.painter().layout_no_wrap(
        "Import connections…".to_owned(),
        semibold(TextSize::SM),
        p.text,
    );
    let pad_x = 12.0;
    let icon_size = 14.0;
    let icon_gap = 6.0;
    let w = pad_x * 2.0 + icon_size + icon_gap + galley.size().x;
    let h = 28.0;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::click());
    let hovered = response.hovered();
    let fill = if hovered {
        p.accent.gamma_multiply(0.18)
    } else {
        p.accent.gamma_multiply(0.10)
    };
    let border = if hovered {
        p.accent.gamma_multiply(0.75)
    } else {
        p.accent.gamma_multiply(0.45)
    };
    ui.painter().rect(
        rect,
        crate::theme::Radius::MD,
        fill,
        egui::Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    let icon_rect = egui::Rect::from_center_size(
        egui::pos2(rect.left() + pad_x + icon_size / 2.0, rect.center().y),
        egui::vec2(icon_size, icon_size),
    );
    widgets::paint_icon(ui.painter(), icon_rect, Icon::Download, p.accent);
    let text_pos = egui::pos2(
        rect.left() + pad_x + icon_size + icon_gap,
        rect.center().y - galley.size().y / 2.0,
    );
    ui.painter().galley(text_pos, galley, p.text);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub fn connection_form(ctx: &egui::Context, form: &mut ConnectionForm) -> FormResult {
    let mut result = FormResult::Open;
    let modal = egui::Modal::new(egui::Id::unique("connection-form")).show(ctx, |ui| {
        let p = Palette::of(ui);
        ui.set_width(470.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(if form.is_new {
                    "New connection"
                } else {
                    "Edit connection"
                })
                .font(semibold(TextSize::LG)),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if form.is_new && import_connections_button(ui).clicked() {
                    result = FormResult::ImportConnections;
                }
                if ui
                    .small_button(if form.show_uri_import {
                        "Hide URI"
                    } else {
                        "Paste URI…"
                    })
                    .clicked()
                {
                    form.show_uri_import = !form.show_uri_import;
                }
            });
        });
        if form.show_uri_import {
            ui.add_space(Space::XS);
            ui.horizontal(|ui| {
                let uri_hint = if form.config.kind == DbKind::Mongo {
                    "mongodb://user:pass@host:27017/db"
                } else {
                    "postgres://user:pass@host:5432/db or mongodb://..."
                };
                widgets::clearable_text_edit(ui, &mut form.uri_input, Some(370.0), |te| {
                    te.hint_text(uri_hint)
                });
                if ui.button("Parse").clicked() {
                    match ConnectionConfig::from_uri(&form.uri_input) {
                        Ok(mut parsed) => {
                            parsed.id = form.config.id.clone();
                            parsed.group = form.config.group.clone();
                            parsed.color = form.config.color;
                            parsed.pinned = form.config.pinned;
                            form.port = if parsed.port == 0 {
                                String::new()
                            } else {
                                parsed.port.to_string()
                            };
                            form.config = parsed;
                            form.show_uri_import = false;
                            form.test_result = Some(Ok("URI parsed".into()));
                        }
                        Err(e) => form.test_result = Some(Err(e)),
                    }
                }
            });
        }
        ui.add_space(Space::MD);
        let c = &mut form.config;
        let mut create = false;
        egui::ScrollArea::vertical()
            .max_height(540.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
        egui::Grid::new("connection-fields")
            .num_columns(2)
            .spacing([Space::MD, Space::SM])
            .show(ui, |ui| {
                let engines = [
                    (DbKind::Sqlite, "SQLite"),
                    (DbKind::Postgres, "PostgreSQL"),
                    (DbKind::Mysql, "MySQL / MariaDB"),
                    (DbKind::Mssql, "SQL Server"),
                    (DbKind::Mongo, "MongoDB"),
                ];
                let current_label = engines
                    .iter()
                    .find(|(k, _)| *k == c.kind)
                    .map(|(_, l)| *l)
                    .unwrap_or("SQLite");
                ui.label(RichText::new("Type").color(p.text_dim));
                ui.horizontal(|ui| {
                    let (icon_rect, _) =
                        ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
                    widgets::paint_engine_icon(ui.painter(), icon_rect, c.kind);
                    let mut selected_kind = c.kind;
                    egui::ComboBox::from_id_salt("conn-engine-picker")
                        .width(276.0)
                        .selected_text(current_label)
                        .show_ui(ui, |ui| {
                            for (kind, label) in engines {
                                ui.horizontal(|ui| {
                                    let (ir, _) = ui.allocate_exact_size(
                                        egui::vec2(14.0, 14.0),
                                        egui::Sense::hover(),
                                    );
                                    widgets::paint_engine_icon(ui.painter(), ir, kind);
                                    ui.selectable_value(&mut selected_kind, kind, label);
                                });
                            }
                        });
                    if selected_kind != c.kind {
                        c.kind = selected_kind;
                        form.port.clear();
                        form.test_result = None;
                    }
                });
                ui.end_row();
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
                    } else if c.kind == DbKind::Mongo {
                        "Optional (leave empty if no auth)"
                    } else {
                        ""
                    };
                    field(ui, "User", &mut c.username, user_hint, false);
                    let pw_hint = if c.prompt_password {
                        "Will be asked on connect"
                    } else {
                        ""
                    };
                    password_field_enabled(
                        ui,
                        "Password",
                        &mut c.password,
                        pw_hint,
                        &mut form.show_password,
                        !c.prompt_password,
                    );
                    ui.label("");
                    ui.checkbox(
                        &mut c.prompt_password,
                        "Ask for password when connecting (do not save)",
                    );
                    ui.end_row();
                    let db_hint = if c.kind == DbKind::Mongo {
                        "Default (e.g. admin)"
                    } else {
                        "Default"
                    };
                    field(ui, "Database", &mut c.database, db_hint, false);
                    ui.label(RichText::new("TLS").color(p.text_dim));
                    ui.checkbox(&mut c.ssl, "Require an encrypted, verified connection");
                    ui.end_row();
                    ui.label(RichText::new("SSH Tunnel").color(p.text_dim));
                    ui.checkbox(&mut c.ssh.enabled, "Connect through an SSH bastion host");
                    ui.end_row();
                    if c.ssh.enabled {
                        field(ui, "SSH Host", &mut c.ssh.host, "bastion.example.com", false);
                        field(ui, "SSH Port", &mut form.ssh_port, "22", false);
                        field(ui, "SSH User", &mut c.ssh.username, "ubuntu", false);
                        ui.label(RichText::new("SSH Auth").color(p.text_dim));
                        ui.horizontal(|ui| {
                            ui.radio_value(
                                &mut c.ssh.auth_method,
                                SshAuthMethod::Password,
                                "Password",
                            );
                            ui.radio_value(
                                &mut c.ssh.auth_method,
                                SshAuthMethod::PrivateKey,
                                "Private key",
                            );
                        });
                        ui.end_row();
                        match c.ssh.auth_method {
                            SshAuthMethod::Password => {
                                password_field(
                                    ui,
                                    "SSH Password",
                                    &mut c.ssh.password,
                                    "",
                                    &mut form.show_ssh_password,
                                );
                            }
                            SshAuthMethod::PrivateKey => {
                                ui.label(RichText::new("Key File").color(p.text_dim));
                                ui.horizontal(|ui| {
                                    widgets::clearable_text_edit(
                                        ui,
                                        &mut c.ssh.private_key_path,
                                        Some(220.0),
                                        |te| te.hint_text(r"C:\Users\you\.ssh\id_ed25519"),
                                    );
                                    if widgets::icon_text_button(
                                        ui,
                                        Icon::Folder,
                                        "Browse…",
                                        false,
                                        None,
                                    )
                                    .clicked()
                                        && let Some(path) = rfd::FileDialog::new()
                                            .add_filter("SSH Keys", &["pem", "key", "pub"])
                                            .add_filter("All files", &["*"])
                                            .pick_file()
                                    {
                                        c.ssh.private_key_path = path.display().to_string();
                                    }
                                });
                                ui.end_row();
                                password_field(
                                    ui,
                                    "Passphrase",
                                    &mut c.ssh.passphrase,
                                    "Optional key passphrase",
                                    &mut form.show_ssh_passphrase,
                                );
                            }
                        }
                    }
                }
                ui.label(RichText::new("Safety").color(p.text_dim));
                ui.horizontal(|ui| {
                    ui.checkbox(&mut c.read_only, "Read-only");
                    ui.add_space(Space::SM);
                    ui.checkbox(&mut c.pinned, "Pin to top");
                });
                ui.end_row();
                ui.label(RichText::new("Group").color(p.text_dim));
                ui.horizontal(|ui| {
                    let group_w = if form.existing_groups.is_empty() {
                        300.0
                    } else {
                        210.0
                    };
                    widgets::clearable_text_edit(ui, &mut c.group, Some(group_w), |te| {
                        te.hint_text("e.g. Production, Local (optional)")
                    });
                    if !form.existing_groups.is_empty() {
                        egui::ComboBox::from_id_salt("conn-group-picker")
                            .selected_text("Pick…")
                            .width(82.0)
                            .show_ui(ui, |ui| {
                                if ui.selectable_label(c.group.is_empty(), "(None)").clicked() {
                                    c.group.clear();
                                }
                                for g in &form.existing_groups {
                                    if ui.selectable_label(c.group == *g, g).clicked() {
                                        c.group = g.clone();
                                    }
                                }
                            });
                    }
                });
                ui.end_row();
                field(ui, "Tags", &mut form.tags_input, "prod, analytics (comma-separated)", false);
                field(ui, "Notes", &mut c.notes, "Optional description", false);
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
pub fn review(ctx: &egui::Context, review: &mut Review) -> Option<bool> {
    let mut answer = None;
    let mut changed = false;
    let (kind, count, committing) = (review.kind, review.staged.len(), review.committing);
    let Review {
        sql,
        error,
        references,
        cascade,
        ..
    } = &mut *review;
    let error = error.as_deref();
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
        if !references.is_empty() {
            ui.add_space(Space::SM);
            ui.add_enabled_ui(!committing, |ui| {
                changed |= ui
                    .checkbox(cascade, "Delete references CASCADE")
                    .changed();
                if !*cascade {
                    return;
                }
                ui.horizontal(|ui| {
                    for (label, on) in [("Check all", true), ("Uncheck all", false)] {
                        if ui.button(label).clicked() {
                            references.iter_mut().for_each(|r| r.2 = on);
                            changed = true;
                        }
                    }
                });
                egui::ScrollArea::vertical()
                    .id_salt("cascade-references")
                    .max_height(140.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for (schema, table, on) in references.iter_mut() {
                            let label = match schema.as_deref() {
                                Some(s) if !["", "dbo", "main", "public"].contains(&s) => {
                                    format!("{s}.{table}")
                                }
                                _ => table.clone(),
                            };
                            changed |= ui.checkbox(on, label).changed();
                        }
                    });
            });
        }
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
            let copy_label = if kind == DbKind::Mongo {
                "Copy script"
            } else {
                "Copy SQL"
            };
            if widgets::icon_text_button(ui, Icon::Copy, copy_label, false, None).clicked() {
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
    if changed {
        review.rebuild();
    }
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

pub enum GroupDialogTarget {
    /// Create a new empty group (or open New Connection in it).
    NewGroup,
    /// Assign a specific connection to the entered group.
    AssignConnection(String),
    /// Rename an existing group.
    RenameGroup(String),
}

pub struct GroupDialog {
    pub title: String,
    pub name: String,
    pub color: u8,
    pub pinned: bool,
    pub notes: String,
    pub target: GroupDialogTarget,
}

/// Modal to create or edit a connection group. `Some(true)` = confirmed, `Some(false)` = cancelled.
pub fn group_dialog(ctx: &egui::Context, dialog: &mut GroupDialog) -> Option<bool> {
    let mut answer = None;
    let modal = egui::Modal::new(egui::Id::unique("group-dialog")).show(ctx, |ui| {
        let p = Palette::of(ui);
        ui.set_width(390.0);
        ui.label(RichText::new(&dialog.title).font(semibold(TextSize::LG)));
        ui.add_space(Space::SM);
        egui::Grid::new("group-dialog-fields")
            .num_columns(2)
            .spacing([Space::MD, Space::SM])
            .show(ui, |ui| {
                ui.label(RichText::new("Name").color(p.text_dim));
                let edit = widgets::clearable_text_edit(ui, &mut dialog.name, Some(270.0), |te| {
                    te.hint_text("e.g. Production, Analytics, Local")
                });
                if dialog.name.is_empty() {
                    edit.request_focus();
                }
                ui.end_row();

                ui.label(RichText::new("Colour").color(p.text_dim));
                ui.horizontal(|ui| {
                    for (i, color) in TabColor::ALL.iter().enumerate() {
                        let (rect, response) = ui
                            .allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::click());
                        let fill = color.rgb().unwrap_or(p.control);
                        ui.painter().circle_filled(rect.center(), 7.0, fill);
                        if dialog.color as usize == i {
                            ui.painter().circle_stroke(
                                rect.center(),
                                9.5,
                                egui::Stroke::new(1.5, p.accent),
                            );
                        }
                        if response.on_hover_text(color.label()).clicked() {
                            dialog.color = i as u8;
                        }
                    }
                });
                ui.end_row();

                ui.label(RichText::new("Priority").color(p.text_dim));
                ui.checkbox(&mut dialog.pinned, "Pin group to top");
                ui.end_row();

                ui.label(RichText::new("Notes").color(p.text_dim));
                widgets::clearable_text_edit(ui, &mut dialog.notes, Some(270.0), |te| {
                    te.hint_text("Optional description")
                });
                ui.end_row();
            });
        let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.add_space(Space::MD);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let can_save = !dialog.name.trim().is_empty();
            if ui
                .add_enabled_ui(can_save, |ui| {
                    widgets::primary_button(ui, Some(Icon::Check), "Save")
                })
                .inner
                .clicked()
                || (enter && can_save)
            {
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

#[derive(Debug, Clone)]
pub enum MongoPromptTarget {
    CreateDatabase { conn_id: String },
    CreateCollection { key: crate::state::SessionKey },
    RenameCollection { key: crate::state::SessionKey, old_name: String },
    BackupCollection { key: crate::state::SessionKey, name: String },
    RenameDatabase { key: crate::state::SessionKey },
}

#[derive(Debug, Clone)]
pub struct MongoPromptDialog {
    pub title: String,
    pub primary_label: String,
    pub primary_value: String,
    pub secondary_label: Option<String>,
    pub secondary_value: String,
    pub submit_label: String,
    pub target: MongoPromptTarget,
}

/// Modal prompt for MongoDB database/collection creation & renaming.
pub fn mongo_prompt_dialog(ctx: &egui::Context, dialog: &mut MongoPromptDialog) -> Option<bool> {
    let mut answer = None;
    let modal = egui::Modal::new(egui::Id::unique("mongo-prompt-dialog")).show(ctx, |ui| {
        let p = Palette::of(ui);
        ui.set_width(400.0);
        ui.label(RichText::new(&dialog.title).font(semibold(TextSize::LG)));
        ui.add_space(Space::SM);
        egui::Grid::new("mongo-prompt-fields")
            .num_columns(2)
            .spacing([Space::MD, Space::SM])
            .show(ui, |ui| {
                ui.label(RichText::new(&dialog.primary_label).color(p.text_dim));
                let resp = widgets::clearable_text_edit(
                    ui,
                    &mut dialog.primary_value,
                    Some(260.0),
                    |te| te,
                );
                if dialog.primary_value.is_empty() {
                    resp.request_focus();
                }
                ui.end_row();
                if let Some(sec_label) = &dialog.secondary_label {
                    ui.label(RichText::new(sec_label).color(p.text_dim));
                    widgets::clearable_text_edit(
                        ui,
                        &mut dialog.secondary_value,
                        Some(260.0),
                        |te| te,
                    );
                    ui.end_row();
                }
            });
        let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.add_space(Space::MD);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let can_submit = !dialog.primary_value.trim().is_empty()
                && dialog
                    .secondary_label
                    .as_ref()
                    .is_none_or(|_| !dialog.secondary_value.trim().is_empty());
            if ui
                .add_enabled_ui(can_submit, |ui| {
                    widgets::primary_button(ui, Some(Icon::Check), &dialog.submit_label)
                })
                .inner
                .clicked()
                || (enter && can_submit)
            {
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


#[derive(Debug, Clone)]
pub struct PasswordPromptDialog {
    pub key: crate::state::SessionKey,
    pub conn_name: String,
    pub kind: DbKind,
    pub host: String,
    pub username: String,
    pub need_db_password: bool,
    pub need_ssh_password: bool,
    pub db_password: String,
    pub ssh_password: String,
    pub show_db_password: bool,
    pub show_ssh_password: bool,
    pub save_password: bool,
    pub error_message: Option<String>,
    pub ssh_host: String,
    pub ssh_username: String,
}

/// Modal prompt asking for database and/or SSH password when not saved or when authentication fails.
pub fn password_prompt_dialog(
    ctx: &egui::Context,
    dialog: &mut PasswordPromptDialog,
) -> Option<bool> {
    let mut answer = None;
    let modal = egui::Modal::new(egui::Id::unique("password-prompt-dialog")).show(ctx, |ui| {
        let p = Palette::of(ui);
        ui.set_width(420.0);
        ui.label(RichText::new("Authentication Required").font(semibold(TextSize::LG)));
        ui.add_space(Space::XS);

        let target_desc = if dialog.username.trim().is_empty() {
            format!("{} ({} @ {})", dialog.conn_name, dialog.kind.short_label(), dialog.host)
        } else {
            format!(
                "{} ({}: {}@{})",
                dialog.conn_name,
                dialog.kind.short_label(),
                dialog.username,
                dialog.host
            )
        };
        ui.label(RichText::new(target_desc).size(TextSize::SM).color(p.text_dim));

        if let Some(err) = &dialog.error_message {
            ui.add_space(Space::SM);
            egui::Frame::new()
                .fill(p.deleted.gamma_multiply(0.1))
                .stroke(egui::Stroke::new(1.0, p.deleted.gamma_multiply(0.35)))
                .corner_radius(crate::theme::Radius::MD)
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.label(RichText::new(err).size(TextSize::SM).color(p.deleted));
                });
        }

        ui.add_space(Space::MD);
        egui::Grid::new("password-prompt-fields")
            .num_columns(2)
            .spacing([Space::MD, Space::SM])
            .show(ui, |ui| {
                if dialog.need_db_password {
                    ui.label(RichText::new("Password").color(p.text_dim));
                    ui.horizontal(|ui| {
                        let btn_w = 24.0;
                        let gap = ui.spacing().item_spacing.x;
                        let resp = widgets::clearable_text_edit(
                            ui,
                            &mut dialog.db_password,
                            Some(280.0 - btn_w - gap),
                            |te| te.hint_text("Database password").password(!dialog.show_db_password),
                        );
                        if dialog.db_password.is_empty() {
                            resp.request_focus();
                        }
                        let (icon, tip) = if dialog.show_db_password {
                            (Icon::ViewOff, "Hide password")
                        } else {
                            (Icon::View, "Show password")
                        };
                        if widgets::icon_button(ui, icon, tip).clicked() {
                            dialog.show_db_password = !dialog.show_db_password;
                        }
                    });
                    ui.end_row();
                }

                if dialog.need_ssh_password {
                    ui.label(RichText::new("SSH Password").color(p.text_dim));
                    ui.horizontal(|ui| {
                        let btn_w = 24.0;
                        let gap = ui.spacing().item_spacing.x;
                        let hint = format!("{}@{}", dialog.ssh_username, dialog.ssh_host);
                        let resp = widgets::clearable_text_edit(
                            ui,
                            &mut dialog.ssh_password,
                            Some(280.0 - btn_w - gap),
                            |te| te.hint_text(hint).password(!dialog.show_ssh_password),
                        );
                        if !dialog.need_db_password && dialog.ssh_password.is_empty() {
                            resp.request_focus();
                        }
                        let (icon, tip) = if dialog.show_ssh_password {
                            (Icon::ViewOff, "Hide password")
                        } else {
                            (Icon::View, "Show password")
                        };
                        if widgets::icon_button(ui, icon, tip).clicked() {
                            dialog.show_ssh_password = !dialog.show_ssh_password;
                        }
                    });
                    ui.end_row();
                }

                ui.label("");
                ui.checkbox(&mut dialog.save_password, "Save password");
                ui.end_row();
            });

        let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.add_space(Space::MD);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let can_submit = (!dialog.need_db_password || !dialog.db_password.is_empty())
                && (!dialog.need_ssh_password || !dialog.ssh_password.is_empty());
            if ui
                .add_enabled_ui(can_submit, |ui| {
                    widgets::primary_button(ui, Some(Icon::Check), "Connect")
                })
                .inner
                .clicked()
                || (enter && can_submit)
            {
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

pub struct NewQueryTarget {
    pub key: crate::state::SessionKey,
    pub conn_name: String,
    pub db_name: String,
    pub kind: DbKind,
    pub is_connected: bool,
    pub is_current: bool,
}

pub struct NewQueryPicker {
    pub targets: Vec<NewQueryTarget>,
    pub filter: String,
    pub selected: usize,
    focus_filter: bool,
}

impl NewQueryPicker {
    pub fn new(targets: Vec<NewQueryTarget>) -> Self {
        let selected = targets.iter().position(|t| t.is_current).unwrap_or(0);
        Self {
            targets,
            filter: String::new(),
            selected,
            focus_filter: true,
        }
    }
}

/// Modal popup to choose which connected connection & database to open a new query on.
/// Returns `None` while open, `Some(None)` if cancelled, `Some(Some(key))` when chosen.
pub fn new_query_picker_dialog(
    ctx: &egui::Context,
    picker: &mut NewQueryPicker,
) -> Option<Option<crate::state::SessionKey>> {
    let mut answer: Option<Option<crate::state::SessionKey>> = None;

    let modal = egui::Modal::new(egui::Id::unique("new-query-target-picker")).show(ctx, |ui| {
        let p = Palette::of(ui);
        ui.set_min_width(440.0);
        ui.set_max_width(520.0);

        ui.horizontal(|ui| {
            let (icon_rect, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
            widgets::paint_icon(ui.painter(), icon_rect, Icon::Sql, p.accent);
            ui.label(RichText::new("New Query — Select Target").font(semibold(TextSize::LG)));
        });
        ui.add_space(Space::XS);
        ui.label(
            RichText::new("Choose which connection and database to run the query on.")
                .size(TextSize::SM)
                .color(p.text_dim),
        );
        ui.add_space(Space::SM);

        let filter_resp = widgets::filter_text_edit(
            ui,
            &mut picker.filter,
            Some(f32::INFINITY),
            |te| te.hint_text("Filter connections or databases…"),
        );
        if picker.focus_filter {
            filter_resp.request_focus();
            picker.focus_filter = false;
        }
        if filter_resp.changed() {
            picker.selected = 0;
        }

        let needle = picker.filter.trim().to_lowercase();
        let filtered: Vec<usize> = picker
            .targets
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                needle.is_empty()
                    || t.conn_name.to_lowercase().contains(&needle)
                    || t.db_name.to_lowercase().contains(&needle)
                    || t.kind.label().to_lowercase().contains(&needle)
            })
            .map(|(i, _)| i)
            .collect();

        if !filtered.is_empty() && picker.selected >= filtered.len() {
            picker.selected = filtered.len() - 1;
        }

        if ui.input(|i| i.key_pressed(egui::Key::ArrowDown)) && !filtered.is_empty() {
            picker.selected = (picker.selected + 1) % filtered.len();
        }
        if ui.input(|i| i.key_pressed(egui::Key::ArrowUp)) && !filtered.is_empty() {
            picker.selected = if picker.selected == 0 {
                filtered.len() - 1
            } else {
                picker.selected - 1
            };
        }

        ui.add_space(Space::SM);
        egui::ScrollArea::vertical()
            .max_height(320.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                if filtered.is_empty() {
                    ui.label(
                        RichText::new("No matching connections or databases.")
                            .size(TextSize::SM)
                            .color(p.text_dim),
                    );
                    return;
                }
                for (row_idx, &target_idx) in filtered.iter().enumerate() {
                    let target = &picker.targets[target_idx];
                    let is_sel = row_idx == picker.selected;
                    let fill = if is_sel {
                        p.selected
                    } else {
                        egui::Color32::TRANSPARENT
                    };
                    let (rect, resp) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), 34.0),
                        egui::Sense::click(),
                    );
                    let bg = if resp.hovered() && !is_sel {
                        p.hover
                    } else {
                        fill
                    };
                    ui.painter().rect_filled(rect, crate::theme::Radius::MD, bg);

                    let mut child = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(rect.shrink2(egui::vec2(10.0, 4.0)))
                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    );
                    child.spacing_mut().item_spacing.x = Space::SM;

                    let dot_color = if target.is_connected {
                        p.added
                    } else {
                        p.text_dim
                    };
                    let (dot_rect, _) =
                        child.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                    child
                        .painter()
                        .circle_filled(dot_rect.center(), 3.5, dot_color);

                    child.label(
                        RichText::new(target.kind.label())
                            .size(TextSize::XS)
                            .color(p.accent)
                            .monospace(),
                    );
                    child.label(
                        RichText::new(&target.conn_name)
                            .font(semibold(TextSize::SM))
                            .color(p.text),
                    );
                    if !target.db_name.is_empty() {
                        child.label(
                            RichText::new("·")
                                .size(TextSize::SM)
                                .color(p.text_dim),
                        );
                        child.label(
                            RichText::new(&target.db_name)
                                .size(TextSize::SM)
                                .color(p.text),
                        );
                    }

                    child.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if target.is_current {
                            ui.label(
                                RichText::new("current")
                                    .size(TextSize::XS)
                                    .color(p.accent),
                            );
                        } else if target.is_connected {
                            ui.label(
                                RichText::new("connected")
                                    .size(TextSize::XS)
                                    .color(p.text_dim),
                            );
                        }
                    });

                    if resp.clicked() {
                        answer = Some(Some(target.key.clone()));
                    }
                }
            });

        let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
        if enter && answer.is_none() && let Some(&idx) = filtered.get(picker.selected) {
            answer = Some(Some(picker.targets[idx].key.clone()));
        }

        ui.add_space(Space::MD);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let can_open = !filtered.is_empty();
            if ui
                .add_enabled_ui(can_open, |ui| {
                    widgets::primary_button(ui, Some(Icon::Sql), "Open Query")
                })
                .inner
                .clicked()
                && let Some(&idx) = filtered.get(picker.selected)
            {
                answer = Some(Some(picker.targets[idx].key.clone()));
            }
            if ui.button("Cancel").clicked() {
                answer = Some(None);
            }
        });
    });

    if modal.should_close() && answer.is_none() {
        answer = Some(None);
    }
    answer
}

#[derive(Debug, Clone)]
pub struct V8RuntimeDialog {
    pub pending_tab_id: u64,
    pub pending_sql: String,
    pub target_path: std::path::PathBuf,
    pub downloading: bool,
    pub downloaded: u64,
    pub total: Option<u64>,
    pub status: String,
    pub error: Option<String>,
    pub cancel_flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl V8RuntimeDialog {
    pub fn new(pending_tab_id: u64, pending_sql: String, target_path: std::path::PathBuf) -> Self {
        Self {
            pending_tab_id,
            pending_sql,
            target_path,
            downloading: false,
            downloaded: 0,
            total: None,
            status: String::new(),
            error: None,
            cancel_flag: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum V8RuntimeAction {
    Download,
    Cancel,
}

/// Modal dialog prompting the user to download portable Node.js (V8) with live progress.
pub fn v8_runtime_dialog(
    ctx: &egui::Context,
    dialog: &mut V8RuntimeDialog,
) -> Option<V8RuntimeAction> {
    let mut action = None;
    let modal = egui::Modal::new(egui::Id::unique("v8-runtime-dialog")).show(ctx, |ui| {
        let p = Palette::of(ui);
        ui.set_width(460.0);
        ui.label(RichText::new("V8 Runtime Required for Debugging").font(semibold(TextSize::LG)));
        ui.add_space(Space::SM);

        ui.label(
            RichText::new(
                "Debugging MongoDB JavaScript requires the V8 runtime (portable Node.js). \
                 RustDB can download the official portable node.exe automatically (~30 MB) \
                 without any system installation.",
            )
            .size(TextSize::SM)
            .color(p.text),
        );
        ui.add_space(Space::XS);
        ui.label(
            RichText::new(format!("Destination: {}", dialog.target_path.display()))
                .monospace()
                .size(TextSize::XS)
                .color(p.text_dim),
        );

        if let Some(err) = &dialog.error {
            ui.add_space(Space::SM);
            egui::Frame::new()
                .fill(p.deleted.gamma_multiply(0.1))
                .stroke(egui::Stroke::new(1.0, p.deleted.gamma_multiply(0.35)))
                .corner_radius(crate::theme::Radius::MD)
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.label(RichText::new(err).size(TextSize::SM).color(p.deleted));
                });
        }

        if dialog.downloading {
            ui.add_space(Space::MD);
            let frac = match dialog.total {
                Some(t) if t > 0 => (dialog.downloaded as f32 / t as f32).clamp(0.0, 1.0),
                _ => 0.0,
            };
            let progress_text = match dialog.total {
                Some(t) if t > 0 => format!(
                    "{:.1} MB / {:.1} MB",
                    dialog.downloaded as f64 / (1024.0 * 1024.0),
                    t as f64 / (1024.0 * 1024.0)
                ),
                _ => format!("{:.1} MB", dialog.downloaded as f64 / (1024.0 * 1024.0)),
            };
            ui.add(
                egui::ProgressBar::new(frac)
                    .show_percentage()
                    .text(progress_text),
            );
            ui.add_space(Space::XS);
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(14.0));
                ui.label(
                    RichText::new(&dialog.status)
                        .size(TextSize::XS)
                        .color(p.text_dim),
                );
            });
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
        }

        ui.add_space(Space::MD);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if !dialog.downloading {
                let label = if dialog.error.is_some() {
                    "Retry Download"
                } else {
                    "Download & Debug"
                };
                if widgets::primary_button(ui, Some(Icon::Download), label).clicked() {
                    action = Some(V8RuntimeAction::Download);
                }
            }
            if ui.button("Cancel").clicked() {
                action = Some(V8RuntimeAction::Cancel);
            }
        });
    });

    if modal.should_close() && action.is_none() {
        action = Some(V8RuntimeAction::Cancel);
    }
    action
}
