//! Modals for database settings, creation, renaming, dropping, table creation,
//! column/index alterations, sample data generation, storage breakdown, activity monitor, and maintenance.

use egui::{Color32, FontId, RichText, ScrollArea, Ui};
use nightdb_core::db_admin::{
    self, ColumnDefSpec, CreateDatabaseSpec, CreateTableSpec, DbSettingsUpdate, DropObjectKind,
};
use nightdb_core::model::{DbKind, RoutineInfo, TableInfo};

use crate::fonts::semibold;
use crate::state::SessionKey;
use crate::theme::{Palette, Radius, Space, TextSize};
use crate::widgets::{self, Icon};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.2} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Compact byte formatter without decimal places and with space thousands separators (e.g. `1 313 GB`).
pub fn format_bytes_compact(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{} GB", format_thousands((b / GB).round() as u64))
    } else if b >= MB {
        format!("{} MB", format_thousands((b / MB).round() as u64))
    } else if b >= KB {
        format!("{} KB", format_thousands((b / KB).round() as u64))
    } else {
        format!("{} B", format_thousands(bytes))
    }
}

fn sql_preview_box(ui: &mut Ui, sql: &str, p: Palette) {
    ui.add_space(Space::XS);
    ui.label(RichText::new("SQL Preview").size(TextSize::XS).color(p.text_dim));
    egui::Frame::new()
        .fill(p.bg)
        .stroke(egui::Stroke::new(1.0, p.border))
        .corner_radius(Radius::SM)
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ScrollArea::vertical().max_height(110.0).show(ui, |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(sql)
                            .font(FontId::monospace(TextSize::SM))
                            .color(p.text),
                    )
                    .selectable(true),
                );
            });
        });
}

// ---------------------------------------------------------------------------
// 1. Create Database Dialog
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct CreateDbDialog {
    pub conn_id: String,
    pub kind: DbKind,
    pub name: String,
    pub charset: String,
    pub collation: String,
    pub owner: String,
    pub template: String,
}

impl CreateDbDialog {
    pub fn new(conn_id: String, kind: DbKind) -> Self {
        let (charset, collation) = match kind {
            DbKind::Mysql => ("utf8mb4".to_string(), "utf8mb4_unicode_ci".to_string()),
            DbKind::Postgres => ("UTF8".to_string(), String::new()),
            _ => (String::new(), String::new()),
        };
        Self {
            conn_id,
            kind,
            name: String::new(),
            charset,
            collation,
            owner: String::new(),
            template: String::new(),
        }
    }

    pub fn spec(&self) -> CreateDatabaseSpec {
        CreateDatabaseSpec {
            name: self.name.clone(),
            charset: self.charset.clone(),
            collation: self.collation.clone(),
            owner: self.owner.clone(),
            template: self.template.clone(),
        }
    }
}

/// Returns `Some(true)` to create, `Some(false)` to cancel, `None` while open.
pub fn show_create_db_dialog(ctx: &egui::Context, dlg: &mut CreateDbDialog) -> Option<bool> {
    let mut answer = None;
    let modal = egui::Modal::new(egui::Id::unique("create-db-dialog")).show(ctx, |ui| {
        let p = Palette::of(ui);
        ui.set_width(440.0);
        ui.label(
            RichText::new(format!("Create {} Database", dlg.kind.short_label()))
                .font(semibold(TextSize::LG)),
        );
        ui.add_space(Space::SM);

        egui::Grid::new("create-db-fields")
            .num_columns(2)
            .spacing([Space::MD, Space::SM])
            .show(ui, |ui| {
                ui.label(RichText::new("Database Name").color(p.text_dim));
                let resp = widgets::clearable_text_edit(ui, &mut dlg.name, Some(280.0), |te| te);
                if dlg.name.is_empty() {
                    resp.request_focus();
                }
                ui.end_row();

                if matches!(dlg.kind, DbKind::Mysql | DbKind::Postgres) {
                    let lbl = if dlg.kind == DbKind::Postgres {
                        "Encoding"
                    } else {
                        "Character Set"
                    };
                    ui.label(RichText::new(lbl).color(p.text_dim));
                    widgets::clearable_text_edit(ui, &mut dlg.charset, Some(280.0), |te| te);
                    ui.end_row();
                }

                ui.label(RichText::new("Collation").color(p.text_dim));
                widgets::clearable_text_edit(ui, &mut dlg.collation, Some(280.0), |te| te);
                ui.end_row();

                if dlg.kind == DbKind::Postgres {
                    ui.label(RichText::new("Owner (optional)").color(p.text_dim));
                    widgets::clearable_text_edit(ui, &mut dlg.owner, Some(280.0), |te| te);
                    ui.end_row();

                    ui.label(RichText::new("Template (optional)").color(p.text_dim));
                    widgets::clearable_text_edit(ui, &mut dlg.template, Some(280.0), |te| te);
                    ui.end_row();
                }
            });

        let preview = db_admin::build_create_database_sql(dlg.kind, &dlg.spec());
        match &preview {
            Ok(sql) => sql_preview_box(ui, sql, p),
            Err(err) => {
                ui.add_space(Space::XS);
                ui.label(RichText::new(err).size(TextSize::SM).color(p.text_dim));
            }
        }

        ui.add_space(Space::MD);
        let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let valid = preview.is_ok();
            if ui
                .add_enabled(valid, egui::Button::new("Create Database"))
                .clicked()
                || (valid && enter)
            {
                answer = Some(true);
            }
            if ui.button("Cancel").clicked() {
                answer = Some(false);
            }
        });
    });
    if modal.should_close() {
        answer = Some(false);
    }
    answer
}

// ---------------------------------------------------------------------------
// 2. Database Settings / Properties Dialog
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct DbSettingsDialog {
    pub key: SessionKey,
    pub kind: DbKind,
    pub loading: bool,
    pub applying: bool,
    pub error: Option<String>,
    pub server_version: String,
    pub size_bytes: u64,
    pub table_count: usize,
    pub view_count: usize,
    pub routine_count: usize,

    // Postgres
    pub pg_encoding: String,
    pub pg_lc_collate: String,
    pub pg_lc_ctype: String,
    pub pg_owner: String,
    pub pg_conn_limit: i32,
    pub pg_comment: String,

    // MySQL
    pub mysql_charset: String,
    pub mysql_collation: String,

    // MSSQL
    pub mssql_owner: String,
    pub mssql_collation: String,
    pub mssql_recovery_model: String,
    pub mssql_read_only: bool,
    pub mssql_user_access: String,

    // SQLite PRAGMAs
    pub sqlite_journal_mode: String,
    pub sqlite_synchronous: String,
    pub sqlite_foreign_keys: bool,
    pub sqlite_auto_vacuum: String,
    pub sqlite_cache_size: i64,
    pub sqlite_temp_store: String,
    pub sqlite_busy_timeout: i64,
    pub sqlite_page_size: i64,
    pub sqlite_page_count: i64,
}

impl DbSettingsDialog {
    pub fn new(
        key: SessionKey,
        kind: DbKind,
        table_count: usize,
        view_count: usize,
        routine_count: usize,
    ) -> Self {
        Self {
            key,
            kind,
            loading: true,
            applying: false,
            error: None,
            server_version: String::new(),
            size_bytes: 0,
            table_count,
            view_count,
            routine_count,
            pg_encoding: String::new(),
            pg_lc_collate: String::new(),
            pg_lc_ctype: String::new(),
            pg_owner: String::new(),
            pg_conn_limit: -1,
            pg_comment: String::new(),
            mysql_charset: "utf8mb4".into(),
            mysql_collation: "utf8mb4_unicode_ci".into(),
            mssql_owner: String::new(),
            mssql_collation: String::new(),
            mssql_recovery_model: "FULL".into(),
            mssql_read_only: false,
            mssql_user_access: "MULTI_USER".into(),
            sqlite_journal_mode: "wal".into(),
            sqlite_synchronous: "NORMAL".into(),
            sqlite_foreign_keys: true,
            sqlite_auto_vacuum: "NONE".into(),
            sqlite_cache_size: -2000,
            sqlite_temp_store: "DEFAULT".into(),
            sqlite_busy_timeout: 5000,
            sqlite_page_size: 4096,
            sqlite_page_count: 0,
        }
    }

    pub fn to_update(&self) -> DbSettingsUpdate {
        match self.kind {
            DbKind::Mysql => DbSettingsUpdate {
                mysql_charset: Some(self.mysql_charset.clone()),
                mysql_collation: Some(self.mysql_collation.clone()),
                ..Default::default()
            },
            DbKind::Postgres => DbSettingsUpdate {
                pg_owner: Some(self.pg_owner.clone()),
                pg_conn_limit: Some(self.pg_conn_limit),
                pg_comment: Some(self.pg_comment.clone()),
                ..Default::default()
            },
            DbKind::Mssql => DbSettingsUpdate {
                mssql_collation: Some(self.mssql_collation.clone()),
                mssql_recovery_model: Some(self.mssql_recovery_model.clone()),
                mssql_read_only: Some(self.mssql_read_only),
                ..Default::default()
            },
            DbKind::Sqlite => DbSettingsUpdate {
                sqlite_journal_mode: Some(self.sqlite_journal_mode.clone()),
                sqlite_synchronous: Some(self.sqlite_synchronous.clone()),
                sqlite_foreign_keys: Some(self.sqlite_foreign_keys),
                sqlite_auto_vacuum: Some(self.sqlite_auto_vacuum.clone()),
                sqlite_cache_size: Some(self.sqlite_cache_size),
                sqlite_temp_store: Some(self.sqlite_temp_store.clone()),
                sqlite_busy_timeout: Some(self.sqlite_busy_timeout),
                ..Default::default()
            },
            DbKind::Mongo => DbSettingsUpdate::default(),
        }
    }
}

pub enum DbSettingsAction {
    Close,
    Refresh,
    Apply(Vec<String>),
}

pub fn show_db_settings_dialog(
    ctx: &egui::Context,
    dlg: &mut DbSettingsDialog,
    read_only_conn: bool,
) -> Option<DbSettingsAction> {
    let mut action = None;
    let modal = egui::Modal::new(egui::Id::unique("db-settings-dialog")).show(ctx, |ui| {
        let p = Palette::of(ui);
        ui.set_width(520.0);
        let db_title = if dlg.key.database.is_empty() {
            "Database Settings"
        } else {
            &dlg.key.database
        };
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("Database Settings — {db_title}"))
                    .font(semibold(TextSize::LG)),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::icon_button(ui, Icon::Refresh, "Reload settings").clicked() {
                    action = Some(DbSettingsAction::Refresh);
                }
            });
        });
        ui.add_space(Space::XS);

        // Summary stats card
        egui::Frame::new()
            .fill(p.panel_bg)
            .stroke(egui::Stroke::new(1.0, p.border))
            .corner_radius(Radius::SM)
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!("Engine: {}", dlg.kind.label()))
                            .font(semibold(TextSize::SM)),
                    );
                    ui.separator();
                    ui.label(
                        RichText::new(format!("Size: {}", format_bytes(dlg.size_bytes)))
                            .font(semibold(TextSize::SM)),
                    );
                    ui.separator();
                    ui.label(RichText::new(format!("Tables: {}", dlg.table_count)).size(TextSize::SM));
                    ui.separator();
                    ui.label(RichText::new(format!("Views: {}", dlg.view_count)).size(TextSize::SM));
                    ui.separator();
                    ui.label(
                        RichText::new(format!("Routines/Triggers: {}", dlg.routine_count))
                            .size(TextSize::SM),
                    );
                });
                if !dlg.server_version.is_empty() {
                    ui.add_space(2.0);
                    let ver_line = dlg.server_version.lines().next().unwrap_or(&dlg.server_version);
                    ui.label(RichText::new(ver_line).size(TextSize::XS).color(p.text_dim));
                }
            });

        ui.add_space(Space::SM);

        if dlg.loading {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Loading database properties…");
            });
        } else if let Some(err) = &dlg.error {
            ui.label(RichText::new(err).color(p.deleted));
        } else {
            egui::Grid::new("db-settings-grid")
                .num_columns(2)
                .spacing([Space::MD, Space::SM])
                .show(ui, |ui| match dlg.kind {
                    DbKind::Mysql => {
                        ui.label(RichText::new("Character Set").color(p.text_dim));
                        widgets::clearable_text_edit(
                            ui,
                            &mut dlg.mysql_charset,
                            Some(280.0),
                            |te| te,
                        );
                        ui.end_row();

                        ui.label(RichText::new("Collation").color(p.text_dim));
                        widgets::clearable_text_edit(
                            ui,
                            &mut dlg.mysql_collation,
                            Some(280.0),
                            |te| te,
                        );
                        ui.end_row();
                    }
                    DbKind::Postgres => {
                        ui.label(RichText::new("Encoding / Locale").color(p.text_dim));
                        ui.label(format!(
                            "{} ({} / {})",
                            dlg.pg_encoding, dlg.pg_lc_collate, dlg.pg_lc_ctype
                        ));
                        ui.end_row();

                        ui.label(RichText::new("Owner").color(p.text_dim));
                        widgets::clearable_text_edit(ui, &mut dlg.pg_owner, Some(280.0), |te| te);
                        ui.end_row();

                        ui.label(RichText::new("Connection Limit").color(p.text_dim));
                        ui.add(
                            egui::DragValue::new(&mut dlg.pg_conn_limit)
                                .range(-1..=100_000)
                                .suffix(" (-1 = unlimited)"),
                        );
                        ui.end_row();

                        ui.label(RichText::new("Comment").color(p.text_dim));
                        widgets::clearable_text_edit(ui, &mut dlg.pg_comment, Some(280.0), |te| te);
                        ui.end_row();
                    }
                    DbKind::Mssql => {
                        ui.label(RichText::new("Owner").color(p.text_dim));
                        ui.label(&dlg.mssql_owner);
                        ui.end_row();

                        ui.label(RichText::new("Collation").color(p.text_dim));
                        widgets::clearable_text_edit(
                            ui,
                            &mut dlg.mssql_collation,
                            Some(280.0),
                            |te| te,
                        );
                        ui.end_row();

                        ui.label(RichText::new("Recovery Model").color(p.text_dim));
                        egui::ComboBox::from_id_salt("mssql-recovery")
                            .selected_text(&dlg.mssql_recovery_model)
                            .show_ui(ui, |ui| {
                                for m in ["FULL", "SIMPLE", "BULK_LOGGED"] {
                                    ui.selectable_value(
                                        &mut dlg.mssql_recovery_model,
                                        m.to_string(),
                                        m,
                                    );
                                }
                            });
                        ui.end_row();

                        ui.label(RichText::new("Access Mode").color(p.text_dim));
                        ui.checkbox(&mut dlg.mssql_read_only, "Database is Read-Only");
                        ui.end_row();
                    }
                    DbKind::Sqlite => {
                        ui.label(RichText::new("Page Size / Count").color(p.text_dim));
                        ui.label(format!(
                            "{} B × {} pages",
                            dlg.sqlite_page_size, dlg.sqlite_page_count
                        ));
                        ui.end_row();

                        ui.label(RichText::new("Journal Mode").color(p.text_dim));
                        egui::ComboBox::from_id_salt("sqlite-jm")
                            .selected_text(&dlg.sqlite_journal_mode)
                            .show_ui(ui, |ui| {
                                for m in ["wal", "delete", "truncate", "persist", "memory", "off"] {
                                    ui.selectable_value(
                                        &mut dlg.sqlite_journal_mode,
                                        m.to_string(),
                                        m,
                                    );
                                }
                            });
                        ui.end_row();

                        ui.label(RichText::new("Synchronous").color(p.text_dim));
                        egui::ComboBox::from_id_salt("sqlite-sync")
                            .selected_text(&dlg.sqlite_synchronous)
                            .show_ui(ui, |ui| {
                                for m in ["OFF", "NORMAL", "FULL", "EXTRA"] {
                                    ui.selectable_value(
                                        &mut dlg.sqlite_synchronous,
                                        m.to_string(),
                                        m,
                                    );
                                }
                            });
                        ui.end_row();

                        ui.label(RichText::new("Foreign Keys").color(p.text_dim));
                        ui.checkbox(&mut dlg.sqlite_foreign_keys, "Enforce PRAGMA foreign_keys");
                        ui.end_row();

                        ui.label(RichText::new("Auto Vacuum").color(p.text_dim));
                        egui::ComboBox::from_id_salt("sqlite-av")
                            .selected_text(&dlg.sqlite_auto_vacuum)
                            .show_ui(ui, |ui| {
                                for m in ["NONE", "FULL", "INCREMENTAL"] {
                                    ui.selectable_value(
                                        &mut dlg.sqlite_auto_vacuum,
                                        m.to_string(),
                                        m,
                                    );
                                }
                            });
                        ui.end_row();

                        ui.label(RichText::new("Temp Store").color(p.text_dim));
                        egui::ComboBox::from_id_salt("sqlite-ts")
                            .selected_text(&dlg.sqlite_temp_store)
                            .show_ui(ui, |ui| {
                                for m in ["DEFAULT", "FILE", "MEMORY"] {
                                    ui.selectable_value(
                                        &mut dlg.sqlite_temp_store,
                                        m.to_string(),
                                        m,
                                    );
                                }
                            });
                        ui.end_row();

                        ui.label(RichText::new("Cache Size").color(p.text_dim));
                        ui.add(
                            egui::DragValue::new(&mut dlg.sqlite_cache_size)
                                .range(-1_000_000..=1_000_000)
                                .suffix(" (neg = KiB)"),
                        );
                        ui.end_row();

                        ui.label(RichText::new("Busy Timeout (ms)").color(p.text_dim));
                        ui.add(egui::DragValue::new(&mut dlg.sqlite_busy_timeout).range(0..=120_000));
                        ui.end_row();
                    }
                    DbKind::Mongo => {}
                });

            let stmts = db_admin::build_update_database_settings_sql(
                dlg.kind,
                &dlg.key.database,
                &dlg.to_update(),
            );
            if !stmts.is_empty() {
                sql_preview_box(ui, &stmts.join("\n"), p);
            }

            ui.add_space(Space::MD);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let can_apply = !read_only_conn && !dlg.applying && !stmts.is_empty();
                if ui
                    .add_enabled(
                        can_apply,
                        egui::Button::new(if dlg.applying {
                            "Applying…"
                        } else {
                            "Apply Settings"
                        }),
                    )
                    .clicked()
                {
                    action = Some(DbSettingsAction::Apply(stmts));
                }
                if ui.button("Close").clicked() {
                    action = Some(DbSettingsAction::Close);
                }
                if read_only_conn {
                    ui.label(RichText::new("Connection is Read-Only").color(p.modified));
                }
            });
        }
        if dlg.loading || dlg.error.is_some() {
            ui.add_space(Space::SM);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Close").clicked() {
                    action = Some(DbSettingsAction::Close);
                }
            });
        }
    });
    if modal.should_close() {
        action = Some(DbSettingsAction::Close);
    }
    action
}

// ---------------------------------------------------------------------------
// 3. Unified SQL Object Prompt (Rename / Drop / Duplicate / Truncate)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum SqlPromptTarget {
    RenameDatabase {
        key: SessionKey,
        kind: DbKind,
    },
    DropDatabase {
        keys: Vec<SessionKey>,
        kind: DbKind,
    },
    RenameTable {
        key: SessionKey,
        kind: DbKind,
        table: TableInfo,
    },
    DuplicateTable {
        key: SessionKey,
        kind: DbKind,
        table: TableInfo,
    },
    TruncateTable {
        key: SessionKey,
        kind: DbKind,
        table: TableInfo,
    },
    DropTable {
        key: SessionKey,
        kind: DbKind,
        table: TableInfo,
    },
    DropTables {
        key: SessionKey,
        kind: DbKind,
        tables: Vec<TableInfo>,
    },
    DropRoutine {
        key: SessionKey,
        kind: DbKind,
        routine: RoutineInfo,
    },
    RenameColumn {
        key: SessionKey,
        kind: DbKind,
        schema: Option<String>,
        table: String,
        old_col: String,
    },
}

#[derive(Debug, Clone)]
pub struct SqlPromptDialog {
    pub title: String,
    pub description: String,
    pub input_label: Option<String>,
    pub input_value: String,
    pub checkbox_label: Option<String>,
    pub checkbox_value: bool,
    pub danger: bool,
    pub submit_label: String,
    pub target: SqlPromptTarget,
    pub in_progress: bool,
    pub status_message: Option<String>,
    pub progress: Option<(usize, usize)>,
    pub error: Option<String>,
}

impl SqlPromptDialog {
    pub fn preview_sql(&self) -> Result<Vec<String>, String> {
        match &self.target {
            SqlPromptTarget::RenameDatabase { key, kind } => {
                db_admin::build_rename_database_sql(*kind, &key.database, &self.input_value)
                    .map(|s| vec![s])
            }
            SqlPromptTarget::DropDatabase { keys, kind } => keys
                .iter()
                .map(|k| db_admin::build_drop_database_sql(*kind, &k.database, self.checkbox_value))
                .collect(),
            SqlPromptTarget::RenameTable { kind, table, .. } => db_admin::build_rename_table_sql(
                *kind,
                table.schema.as_deref(),
                &table.name,
                &self.input_value,
                table.is_view,
            )
            .map(|s| vec![s]),
            SqlPromptTarget::DuplicateTable { kind, table, .. } => {
                db_admin::build_duplicate_table_sql(
                    *kind,
                    table.schema.as_deref(),
                    &table.name,
                    &self.input_value,
                    self.checkbox_value,
                )
            }
            SqlPromptTarget::TruncateTable { kind, table, .. } => Ok(vec![
                db_admin::build_truncate_table_sql(*kind, table.schema.as_deref(), &table.name),
            ]),
            SqlPromptTarget::DropTable { kind, table, .. } => {
                let obj = if table.is_view {
                    DropObjectKind::View
                } else {
                    DropObjectKind::Table
                };
                Ok(vec![db_admin::build_drop_object_sql(
                    *kind,
                    obj,
                    table.schema.as_deref(),
                    &table.name,
                    self.checkbox_value,
                )])
            }
            SqlPromptTarget::DropTables { kind, tables, .. } => Ok(tables
                .iter()
                .map(|t| {
                    let obj = if t.is_view {
                        DropObjectKind::View
                    } else {
                        DropObjectKind::Table
                    };
                    db_admin::build_drop_object_sql(
                        *kind,
                        obj,
                        t.schema.as_deref(),
                        &t.name,
                        self.checkbox_value,
                    )
                })
                .collect()),
            SqlPromptTarget::DropRoutine { kind, routine, .. } => Ok(vec![
                db_admin::build_drop_routine_sql(*kind, routine, self.checkbox_value),
            ]),
            SqlPromptTarget::RenameColumn {
                kind,
                schema,
                table,
                old_col,
                ..
            } => db_admin::build_rename_column_sql(
                *kind,
                schema.as_deref(),
                table,
                old_col,
                &self.input_value,
            )
            .map(|s| vec![s]),
        }
    }
}

pub fn show_sql_prompt_dialog(
    ctx: &egui::Context,
    dlg: &mut SqlPromptDialog,
) -> Option<Result<Vec<String>, ()>> {
    let mut result = None;
    let modal = egui::Modal::new(egui::Id::unique("sql-prompt-dialog")).show(ctx, |ui| {
        let p = Palette::of(ui);
        ui.set_width(450.0);
        ui.label(RichText::new(&dlg.title).font(semibold(TextSize::LG)));
        if !dlg.description.is_empty() {
            ui.add_space(Space::XS);
            ui.label(
                RichText::new(&dlg.description)
                    .size(TextSize::SM)
                    .color(if dlg.danger { p.deleted } else { p.text_dim }),
            );
        }
        ui.add_space(Space::SM);

        if let Some(lbl) = &dlg.input_label {
            ui.add_enabled_ui(!dlg.in_progress, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(lbl).color(p.text_dim));
                    widgets::clearable_text_edit(ui, &mut dlg.input_value, Some(260.0), |te| te);
                });
            });
        }

        if let Some(cb_lbl) = &dlg.checkbox_label {
            ui.add_space(Space::XS);
            ui.add_enabled(
                !dlg.in_progress,
                egui::Checkbox::new(&mut dlg.checkbox_value, cb_lbl),
            );
        }

        let preview = dlg.preview_sql();
        match &preview {
            Ok(stmts) => sql_preview_box(ui, &stmts.join("\n"), p),
            Err(err) => {
                ui.add_space(Space::XS);
                ui.label(RichText::new(err).size(TextSize::SM).color(p.text_dim));
            }
        }

        if dlg.in_progress {
            ui.add_space(Space::SM);
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(15.0));
                let status = dlg
                    .status_message
                    .as_deref()
                    .unwrap_or("Working...");
                ui.label(RichText::new(status).size(TextSize::SM).color(p.text));
            });
            ui.add_space(Space::XS);
            let bar = match dlg.progress {
                Some((completed, total)) if total > 1 => {
                    egui::ProgressBar::new(completed as f32 / total as f32)
                        .animate(true)
                        .text(format!("{completed} / {total}"))
                }
                _ => egui::ProgressBar::new(1.0)
                    .animate(true)
                    .text("Dropping..."),
            };
            ui.add(bar);
        } else if let Some(err) = &dlg.error {
            ui.add_space(Space::SM);
            egui::Frame::new()
                .fill(p.bg)
                .stroke(egui::Stroke::new(1.0, p.deleted))
                .corner_radius(Radius::SM)
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.label(RichText::new(err).size(TextSize::SM).color(p.deleted));
                });
        }

        ui.add_space(Space::MD);
        let enter_allowed =
            !dlg.danger || matches!(dlg.target, SqlPromptTarget::DropDatabase { .. });
        let enter = !dlg.in_progress
            && enter_allowed
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let valid = preview.is_ok() && !dlg.in_progress;
            let submit_label = if dlg.in_progress {
                "Dropping...".to_string()
            } else {
                dlg.submit_label.clone()
            };
            let submit_clicked = if dlg.danger {
                let btn = egui::Button::new(RichText::new(submit_label).color(Color32::WHITE))
                    .fill(p.danger_fill);
                ui.add_enabled(valid, btn).clicked()
            } else {
                ui.add_enabled(valid, egui::Button::new(submit_label))
                    .clicked()
            };
            let cancel_clicked = ui
                .add_enabled(!dlg.in_progress, egui::Button::new("Cancel"))
                .clicked();
            if cancel_clicked {
                result = Some(Err(()));
            } else if submit_clicked || (valid && enter) {
                if let Ok(stmts) = preview {
                    result = Some(Ok(stmts));
                }
            }
        });
    });
    if !dlg.in_progress && modal.should_close() {
        result = Some(Err(()));
    }
    result
}

// ---------------------------------------------------------------------------
// 4. Create Table Dialog (Visual Table Designer)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct CreateTableDialog {
    pub key: SessionKey,
    pub kind: DbKind,
    pub schema: String,
    pub name: String,
    pub if_not_exists: bool,
    pub columns: Vec<ColumnDefSpec>,
}

impl CreateTableDialog {
    pub fn new(key: SessionKey, kind: DbKind) -> Self {
        let default_schema = match kind {
            DbKind::Postgres => "public".to_string(),
            DbKind::Mssql => "dbo".to_string(),
            _ => String::new(),
        };
        let id_type = match kind {
            DbKind::Sqlite => "INTEGER".to_string(),
            _ => "BIGINT".to_string(),
        };
        Self {
            key,
            kind,
            schema: default_schema,
            name: String::new(),
            if_not_exists: true,
            columns: vec![
                ColumnDefSpec {
                    name: "id".into(),
                    data_type: id_type,
                    nullable: false,
                    primary_key: true,
                    auto_increment: true,
                    unique: false,
                    default_value: String::new(),
                },
                ColumnDefSpec {
                    name: "name".into(),
                    data_type: match kind {
                        DbKind::Sqlite => "TEXT".into(),
                        DbKind::Mssql => "NVARCHAR(255)".into(),
                        _ => "VARCHAR(255)".into(),
                    },
                    nullable: false,
                    ..Default::default()
                },
            ],
        }
    }

    pub fn spec(&self) -> CreateTableSpec {
        CreateTableSpec {
            schema: if self.schema.trim().is_empty() {
                None
            } else {
                Some(self.schema.trim().to_string())
            },
            name: self.name.clone(),
            columns: self.columns.clone(),
            if_not_exists: self.if_not_exists,
        }
    }
}

pub fn show_create_table_dialog(
    ctx: &egui::Context,
    dlg: &mut CreateTableDialog,
) -> Option<Result<String, ()>> {
    let mut result = None;
    let modal = egui::Modal::new(egui::Id::unique("create-table-dialog")).show(ctx, |ui| {
        let p = Palette::of(ui);
        ui.set_width(720.0);
        ui.label(RichText::new("Create New Table").font(semibold(TextSize::LG)));
        ui.add_space(Space::SM);

        ui.horizontal(|ui| {
            if matches!(dlg.kind, DbKind::Postgres | DbKind::Mssql) {
                ui.label(RichText::new("Schema").color(p.text_dim));
                ui.add(egui::TextEdit::singleline(&mut dlg.schema).desired_width(100.0));
                ui.add_space(Space::SM);
            }
            ui.label(RichText::new("Table Name").color(p.text_dim));
            let resp = widgets::clearable_text_edit(ui, &mut dlg.name, Some(220.0), |te| te);
            if dlg.name.is_empty() {
                resp.request_focus();
            }
            if dlg.kind != DbKind::Mssql {
                ui.checkbox(&mut dlg.if_not_exists, "IF NOT EXISTS");
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::icon_text_button(ui, Icon::Plus, "Add Column", false, None).clicked() {
                    dlg.columns.push(ColumnDefSpec {
                        data_type: db_admin::common_data_types(dlg.kind)
                            .first()
                            .copied()
                            .unwrap_or("TEXT")
                            .to_string(),
                        ..Default::default()
                    });
                }
            });
        });

        ui.add_space(Space::SM);
        let types = db_admin::common_data_types(dlg.kind);
        let mut remove_idx: Option<usize> = None;

        ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
            egui::Grid::new("create-table-cols")
                .striped(true)
                .spacing([Space::SM, Space::XS])
                .show(ui, |ui| {
                    ui.label(RichText::new("Column").font(semibold(TextSize::XS)).color(p.text_dim));
                    ui.label(RichText::new("Type").font(semibold(TextSize::XS)).color(p.text_dim));
                    ui.label(RichText::new("PK").font(semibold(TextSize::XS)).color(p.text_dim));
                    ui.label(RichText::new("NN").font(semibold(TextSize::XS)).color(p.text_dim));
                    ui.label(RichText::new("AI").font(semibold(TextSize::XS)).color(p.text_dim));
                    ui.label(RichText::new("UQ").font(semibold(TextSize::XS)).color(p.text_dim));
                    ui.label(RichText::new("Default").font(semibold(TextSize::XS)).color(p.text_dim));
                    ui.label("");
                    ui.end_row();

                    for (i, col) in dlg.columns.iter_mut().enumerate() {
                        ui.add(egui::TextEdit::singleline(&mut col.name).desired_width(130.0));
                        ui.horizontal(|ui| {
                            ui.add(egui::TextEdit::singleline(&mut col.data_type).desired_width(130.0));
                            egui::ComboBox::from_id_salt(("col-type-preset", i))
                                .width(20.0)
                                .selected_text("")
                                .show_ui(ui, |ui| {
                                    for &t in types {
                                        if ui.selectable_label(col.data_type == t, t).clicked() {
                                            col.data_type = t.to_string();
                                        }
                                    }
                                });
                        });
                        ui.checkbox(&mut col.primary_key, "");
                        let mut not_null = !col.nullable;
                        if ui.checkbox(&mut not_null, "").changed() {
                            col.nullable = !not_null;
                        }
                        ui.checkbox(&mut col.auto_increment, "");
                        ui.checkbox(&mut col.unique, "");
                        ui.add(
                            egui::TextEdit::singleline(&mut col.default_value)
                                .hint_text("NULL")
                                .desired_width(90.0),
                        );
                        if widgets::icon_button(ui, Icon::Trash, "Remove column").clicked() {
                            remove_idx = Some(i);
                        }
                        ui.end_row();
                    }
                });
        });

        if let Some(idx) = remove_idx {
            if dlg.columns.len() > 1 {
                dlg.columns.remove(idx);
            }
        }

        let preview = db_admin::build_create_table_sql(dlg.kind, &dlg.spec());
        match &preview {
            Ok(sql) => sql_preview_box(ui, sql, p),
            Err(err) => {
                ui.add_space(Space::XS);
                ui.label(RichText::new(err).size(TextSize::SM).color(p.text_dim));
            }
        }

        ui.add_space(Space::MD);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let valid = preview.is_ok();
            if ui
                .add_enabled(valid, egui::Button::new("Create Table"))
                .clicked()
            {
                if let Ok(sql) = preview {
                    result = Some(Ok(sql));
                }
            }
            if ui.button("Cancel").clicked() {
                result = Some(Err(()));
            }
        });
    });
    if modal.should_close() {
        result = Some(Err(()));
    }
    result
}

// ---------------------------------------------------------------------------
// 5. Add Column & Create Index Dialogs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct AddColumnDialog {
    pub key: SessionKey,
    pub kind: DbKind,
    pub schema: Option<String>,
    pub table: String,
    pub col: ColumnDefSpec,
}

impl AddColumnDialog {
    pub fn new(key: SessionKey, kind: DbKind, schema: Option<String>, table: String) -> Self {
        Self {
            key,
            kind,
            schema,
            table,
            col: ColumnDefSpec {
                data_type: db_admin::common_data_types(kind)
                    .first()
                    .copied()
                    .unwrap_or("TEXT")
                    .to_string(),
                ..Default::default()
            },
        }
    }
}

pub fn show_add_column_dialog(
    ctx: &egui::Context,
    dlg: &mut AddColumnDialog,
) -> Option<Result<String, ()>> {
    let mut result = None;
    let modal = egui::Modal::new(egui::Id::unique("add-column-dialog")).show(ctx, |ui| {
        let p = Palette::of(ui);
        ui.set_width(440.0);
        ui.label(
            RichText::new(format!("Add Column to \"{}\"", dlg.table)).font(semibold(TextSize::LG)),
        );
        ui.add_space(Space::SM);

        let types = db_admin::common_data_types(dlg.kind);
        egui::Grid::new("add-col-grid")
            .num_columns(2)
            .spacing([Space::MD, Space::SM])
            .show(ui, |ui| {
                ui.label(RichText::new("Column Name").color(p.text_dim));
                widgets::clearable_text_edit(ui, &mut dlg.col.name, Some(240.0), |te| te);
                ui.end_row();

                ui.label(RichText::new("Data Type").color(p.text_dim));
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut dlg.col.data_type).desired_width(180.0));
                    egui::ComboBox::from_id_salt("add-col-type")
                        .width(20.0)
                        .selected_text("")
                        .show_ui(ui, |ui| {
                            for &t in types {
                                if ui.selectable_label(dlg.col.data_type == t, t).clicked() {
                                    dlg.col.data_type = t.to_string();
                                }
                            }
                        });
                });
                ui.end_row();

                ui.label(RichText::new("Constraints").color(p.text_dim));
                ui.horizontal(|ui| {
                    let mut nn = !dlg.col.nullable;
                    if ui.checkbox(&mut nn, "NOT NULL").changed() {
                        dlg.col.nullable = !nn;
                    }
                    ui.checkbox(&mut dlg.col.unique, "UNIQUE");
                });
                ui.end_row();

                ui.label(RichText::new("Default Value").color(p.text_dim));
                widgets::clearable_text_edit(ui, &mut dlg.col.default_value, Some(240.0), |te| {
                    te.hint_text("Optional SQL literal, e.g. 0 or 'active'")
                });
                ui.end_row();
            });

        let preview = db_admin::build_add_column_sql(
            dlg.kind,
            dlg.schema.as_deref(),
            &dlg.table,
            &dlg.col,
        );
        match &preview {
            Ok(sql) => sql_preview_box(ui, sql, p),
            Err(err) => {
                ui.add_space(Space::XS);
                ui.label(RichText::new(err).size(TextSize::SM).color(p.text_dim));
            }
        }

        ui.add_space(Space::MD);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let valid = preview.is_ok();
            if ui
                .add_enabled(valid, egui::Button::new("Add Column"))
                .clicked()
            {
                if let Ok(sql) = preview {
                    result = Some(Ok(sql));
                }
            }
            if ui.button("Cancel").clicked() {
                result = Some(Err(()));
            }
        });
    });
    if modal.should_close() {
        result = Some(Err(()));
    }
    result
}

#[derive(Debug, Clone)]
pub struct CreateIndexDialog {
    pub key: SessionKey,
    pub kind: DbKind,
    pub schema: Option<String>,
    pub table: String,
    pub idx_name: String,
    pub unique: bool,
    pub all_columns: Vec<String>,
    pub selected_columns: Vec<String>,
}

impl CreateIndexDialog {
    pub fn new(key: SessionKey, kind: DbKind, table: &TableInfo) -> Self {
        let first_col = table.columns.first().map(|c| c.name.clone());
        let idx_name = match &first_col {
            Some(c) => format!("idx_{}_{}", table.name, c),
            None => format!("idx_{}_1", table.name),
        };
        Self {
            key,
            kind,
            schema: table.schema.clone(),
            table: table.name.clone(),
            idx_name,
            unique: false,
            all_columns: table.columns.iter().map(|c| c.name.clone()).collect(),
            selected_columns: first_col.into_iter().collect(),
        }
    }
}

pub fn show_create_index_dialog(
    ctx: &egui::Context,
    dlg: &mut CreateIndexDialog,
) -> Option<Result<String, ()>> {
    let mut result = None;
    let modal = egui::Modal::new(egui::Id::unique("create-index-dialog")).show(ctx, |ui| {
        let p = Palette::of(ui);
        ui.set_width(440.0);
        ui.label(
            RichText::new(format!("Create Index on \"{}\"", dlg.table))
                .font(semibold(TextSize::LG)),
        );
        ui.add_space(Space::SM);

        egui::Grid::new("create-idx-grid")
            .num_columns(2)
            .spacing([Space::MD, Space::SM])
            .show(ui, |ui| {
                ui.label(RichText::new("Index Name").color(p.text_dim));
                widgets::clearable_text_edit(ui, &mut dlg.idx_name, Some(260.0), |te| te);
                ui.end_row();

                ui.label(RichText::new("Options").color(p.text_dim));
                ui.checkbox(&mut dlg.unique, "UNIQUE index");
                ui.end_row();
            });

        ui.add_space(Space::XS);
        ui.label(RichText::new("Columns").size(TextSize::SM).color(p.text_dim));
        ScrollArea::vertical().max_height(140.0).show(ui, |ui| {
            for col in &dlg.all_columns {
                let mut checked = dlg.selected_columns.contains(col);
                if ui.checkbox(&mut checked, col).changed() {
                    if checked {
                        dlg.selected_columns.push(col.clone());
                    } else {
                        dlg.selected_columns.retain(|c| c != col);
                    }
                }
            }
        });

        let preview = db_admin::build_create_index_sql(
            dlg.kind,
            dlg.schema.as_deref(),
            &dlg.table,
            &dlg.idx_name,
            &dlg.selected_columns,
            dlg.unique,
        );
        match &preview {
            Ok(sql) => sql_preview_box(ui, sql, p),
            Err(err) => {
                ui.add_space(Space::XS);
                ui.label(RichText::new(err).size(TextSize::SM).color(p.text_dim));
            }
        }

        ui.add_space(Space::MD);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let valid = preview.is_ok();
            if ui
                .add_enabled(valid, egui::Button::new("Create Index"))
                .clicked()
            {
                if let Ok(sql) = preview {
                    result = Some(Ok(sql));
                }
            }
            if ui.button("Cancel").clicked() {
                result = Some(Err(()));
            }
        });
    });
    if modal.should_close() {
        result = Some(Err(()));
    }
    result
}

// ---------------------------------------------------------------------------
// 6. Generate Sample Data Dialog
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct SampleDataDialog {
    pub key: SessionKey,
    pub kind: DbKind,
    pub table: TableInfo,
    pub row_count: usize,
}

pub enum SampleDataAction {
    Cancel,
    Execute(String),
    OpenInQuery(String),
}

pub fn show_sample_data_dialog(
    ctx: &egui::Context,
    dlg: &mut SampleDataDialog,
) -> Option<SampleDataAction> {
    let mut action = None;
    let modal = egui::Modal::new(egui::Id::unique("sample-data-dialog")).show(ctx, |ui| {
        let p = Palette::of(ui);
        ui.set_width(540.0);
        ui.label(
            RichText::new(format!("Generate Sample Rows — \"{}\"", dlg.table.name))
                .font(semibold(TextSize::LG)),
        );
        ui.add_space(Space::SM);

        ui.horizontal(|ui| {
            ui.label(RichText::new("Number of rows:").color(p.text_dim));
            ui.add(egui::DragValue::new(&mut dlg.row_count).range(1..=500));
            for n in [10usize, 50, 100] {
                if ui.selectable_label(dlg.row_count == n, format!("{n}")).clicked() {
                    dlg.row_count = n;
                }
            }
        });

        let preview_sql = db_admin::build_sample_inserts(dlg.kind, &dlg.table, dlg.row_count.min(8));
        sql_preview_box(ui, &preview_sql, p);

        ui.add_space(Space::MD);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Insert Rows Now").clicked() {
                let full_sql = db_admin::build_sample_inserts(dlg.kind, &dlg.table, dlg.row_count);
                action = Some(SampleDataAction::Execute(full_sql));
            }
            if ui.button("Open in Query Tab").clicked() {
                let full_sql = db_admin::build_sample_inserts(dlg.kind, &dlg.table, dlg.row_count);
                action = Some(SampleDataAction::OpenInQuery(full_sql));
            }
            if ui.button("Cancel").clicked() {
                action = Some(SampleDataAction::Cancel);
            }
        });
    });
    if modal.should_close() {
        action = Some(SampleDataAction::Cancel);
    }
    action
}

// ---------------------------------------------------------------------------
// 7. Database Tools Dialog (Storage Breakdown, Activity Monitor, Maintenance)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DbToolsTab {
    Storage,
    Activity,
    Maintenance,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageSortCol {
    Table,
    Rows,
    Data,
    Index,
    Total,
}

#[derive(Debug, Clone)]
pub struct StorageTableRow {
    pub schema: String,
    pub table: String,
    pub row_estimate: u64,
    pub data_bytes: u64,
    pub index_bytes: u64,
    pub total_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct ProcessRow {
    pub pid: String,
    pub username: String,
    pub database: String,
    pub state: String,
    pub duration_sec: u64,
    pub query: String,
}

#[derive(Debug, Clone)]
pub struct DbToolsDialog {
    pub key: SessionKey,
    pub kind: DbKind,
    pub active_tab: DbToolsTab,

    // Storage
    pub storage_loading: bool,
    pub storage_error: Option<String>,
    pub storage_rows: Vec<StorageTableRow>,
    pub storage_search: String,
    pub storage_sort: StorageSortCol,
    pub storage_sort_desc: bool,

    // Activity
    pub activity_loading: bool,
    pub activity_error: Option<String>,
    pub processes: Vec<ProcessRow>,
    pub activity_search: String,
    pub activity_only_running: bool,

    // Maintenance
    pub maint_table: Option<String>,
    pub maint_schema: Option<String>,
    pub available_tables: Vec<TableInfo>,
    pub maint_running: bool,
    pub maint_output: String,
}

impl DbToolsDialog {
    pub fn new(
        key: SessionKey,
        kind: DbKind,
        active_tab: DbToolsTab,
        available_tables: Vec<TableInfo>,
    ) -> Self {
        Self {
            key,
            kind,
            active_tab,
            storage_loading: active_tab == DbToolsTab::Storage,
            storage_error: None,
            storage_rows: Vec::new(),
            storage_search: String::new(),
            storage_sort: StorageSortCol::Total,
            storage_sort_desc: true,
            activity_loading: active_tab == DbToolsTab::Activity,
            activity_error: None,
            processes: Vec::new(),
            activity_search: String::new(),
            activity_only_running: false,
            maint_table: None,
            maint_schema: None,
            available_tables,
            maint_running: false,
            maint_output: String::new(),
        }
    }
}

pub enum DbToolsAction {
    Close,
    RefreshStorage,
    RefreshActivity,
    KillProcess(String),
    RunMaintenance {
        action_id: String,
        sql: String,
    },
    OpenTable(String, String),
}

fn format_thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(' ');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

fn kpi_card(ui: &mut Ui, width: f32, title: &str, value: &str, subtitle: &str, p: Palette) {
    egui::Frame::new()
        .fill(p.panel_bg)
        .stroke(egui::Stroke::new(1.0, p.border))
        .corner_radius(Radius::MD)
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(width - 24.0);
            ui.label(RichText::new(title).size(TextSize::XS).color(p.text_dim));
            ui.add_space(2.0);
            ui.label(
                RichText::new(value)
                    .font(semibold(TextSize::LG))
                    .color(p.text),
            );
            if !subtitle.is_empty() {
                ui.add_space(1.0);
                ui.label(RichText::new(subtitle).size(TextSize::XS).color(p.text_dim));
            }
        });
}

fn sort_header_btn(
    ui: &mut Ui,
    width: f32,
    label: &str,
    col: StorageSortCol,
    current: &mut StorageSortCol,
    desc: &mut bool,
    align_right: bool,
    p: Palette,
) {
    let active = *current == col;
    let arrow = if active {
        if *desc { " ↓" } else { " ↑" }
    } else {
        ""
    };
    let text = format!("{label}{arrow}");
    let layout = if align_right {
        egui::Layout::right_to_left(egui::Align::Center)
    } else {
        egui::Layout::left_to_right(egui::Align::Center)
    };
    ui.allocate_ui_with_layout(egui::vec2(width, 26.0), layout, |ui| {
        let resp = ui.add(
            egui::Button::new(
                RichText::new(text)
                    .font(semibold(TextSize::XS))
                    .color(if active { p.accent } else { p.text_dim }),
            )
            .frame(false),
        );
        if resp.clicked() {
            if active {
                *desc = !*desc;
            } else {
                *current = col;
                *desc = col != StorageSortCol::Table;
            }
        }
    });
}

pub fn show_db_tools_dialog(
    ctx: &egui::Context,
    dlg: &mut DbToolsDialog,
    read_only_conn: bool,
) -> Option<DbToolsAction> {
    let mut action = None;
    let screen = ctx.content_rect();
    let modal_w = (screen.width() - 64.0).clamp(760.0, 1080.0);
    let modal_h = (screen.height() - 64.0).clamp(540.0, 760.0);

    let modal = egui::Modal::new(egui::Id::unique("db-tools-dialog")).show(ctx, |ui| {
        let p = Palette::of(ui);
        ui.set_min_size(egui::vec2(modal_w, modal_h));
        ui.set_max_size(egui::vec2(modal_w, modal_h));

        // Header bar
        ui.horizontal(|ui| {
            let db_lbl = if dlg.key.database.is_empty() {
                dlg.kind.label().to_string()
            } else {
                dlg.key.database.clone()
            };
            ui.label(
                RichText::new(format!("Database Tools — {db_lbl}"))
                    .font(semibold(TextSize::XL)),
            );
            ui.add_space(Space::SM);
            egui::Frame::new()
                .fill(p.control)
                .corner_radius(Radius::SM)
                .inner_margin(egui::Margin::symmetric(8, 2))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(dlg.kind.short_label())
                            .size(TextSize::XS)
                            .color(p.text_dim),
                    );
                });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::icon_button(ui, Icon::Close, "Close").clicked() {
                    action = Some(DbToolsAction::Close);
                }
            });
        });

        ui.add_space(Space::SM);
        if let Some(next_tab) = widgets::segmented(
            ui,
            dlg.active_tab,
            &[
                (DbToolsTab::Storage, "Storage & Sizes"),
                (DbToolsTab::Activity, "Activity Monitor"),
                (DbToolsTab::Maintenance, "Maintenance"),
            ],
        ) {
            dlg.active_tab = next_tab;
            match next_tab {
                DbToolsTab::Storage if dlg.storage_rows.is_empty() && !dlg.storage_loading => {
                    action = Some(DbToolsAction::RefreshStorage);
                }
                DbToolsTab::Activity if dlg.processes.is_empty() && !dlg.activity_loading => {
                    action = Some(DbToolsAction::RefreshActivity);
                }
                _ => {}
            }
        }
        ui.add_space(Space::SM);

        match dlg.active_tab {
            DbToolsTab::Storage => {
                if dlg.storage_loading {
                    ui.centered_and_justified(|ui| {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Measuring table sizes…");
                        });
                    });
                } else if let Some(err) = &dlg.storage_error {
                    ui.label(RichText::new(err).color(p.deleted));
                } else {
                    let total_bytes: u64 = dlg.storage_rows.iter().map(|r| r.total_bytes).sum();
                    let total_data: u64 = dlg.storage_rows.iter().map(|r| r.data_bytes).sum();
                    let total_idx: u64 = dlg.storage_rows.iter().map(|r| r.index_bytes).sum();
                    let total_rows: u64 = dlg.storage_rows.iter().map(|r| r.row_estimate).sum();

                    // KPI Summary Cards
                    let card_w = (modal_w - Space::SM * 3.0) / 4.0;
                    ui.horizontal(|ui| {
                        let data_pct = if total_bytes > 0 {
                            (total_data as f64 / total_bytes as f64) * 100.0
                        } else {
                            0.0
                        };
                        kpi_card(
                            ui,
                            card_w,
                            "TOTAL SIZE",
                            &format_bytes(total_bytes),
                            &format!("{:.1}% data · {:.1}% idx", data_pct, 100.0 - data_pct),
                            p,
                        );
                        kpi_card(
                            ui,
                            card_w,
                            "TABLES",
                            &format_thousands(dlg.storage_rows.len() as u64),
                            "User base tables",
                            p,
                        );
                        kpi_card(
                            ui,
                            card_w,
                            "EST. TOTAL ROWS",
                            &format_thousands(total_rows),
                            "Across all tables",
                            p,
                        );
                        kpi_card(
                            ui,
                            card_w,
                            "DATA / INDEXES",
                            &format_bytes(total_data),
                            &format!("{} in indexes", format_bytes(total_idx)),
                            p,
                        );
                    });

                    ui.add_space(Space::SM);

                    // Search & Refresh Toolbar
                    ui.horizontal(|ui| {
                        widgets::clearable_text_edit(
                            ui,
                            &mut dlg.storage_search,
                            Some(280.0),
                            |te| te.hint_text("Filter tables…"),
                        );
                        let needle = dlg.storage_search.trim().to_ascii_lowercase();
                        let filtered_count = if needle.is_empty() {
                            dlg.storage_rows.len()
                        } else {
                            dlg.storage_rows
                                .iter()
                                .filter(|r| {
                                    r.table.to_ascii_lowercase().contains(&needle)
                                        || r.schema.to_ascii_lowercase().contains(&needle)
                                })
                                .count()
                        };
                        if !needle.is_empty() {
                            ui.label(
                                RichText::new(format!(
                                    "{filtered_count} of {} tables",
                                    dlg.storage_rows.len()
                                ))
                                .size(TextSize::XS)
                                .color(p.text_dim),
                            );
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if widgets::icon_text_button(
                                ui,
                                Icon::Refresh,
                                "Refresh",
                                false,
                                None,
                            )
                            .clicked()
                            {
                                action = Some(DbToolsAction::RefreshStorage);
                            }
                        });
                    });

                    ui.add_space(Space::XS);

                    // Filter & sort indices
                    let needle = dlg.storage_search.trim().to_ascii_lowercase();
                    let mut indices: Vec<usize> = dlg
                        .storage_rows
                        .iter()
                        .enumerate()
                        .filter(|(_, r)| {
                            needle.is_empty()
                                || r.table.to_ascii_lowercase().contains(&needle)
                                || r.schema.to_ascii_lowercase().contains(&needle)
                        })
                        .map(|(i, _)| i)
                        .collect();

                    indices.sort_by(|&a, &b| {
                        let ra = &dlg.storage_rows[a];
                        let rb = &dlg.storage_rows[b];
                        let ord = match dlg.storage_sort {
                            StorageSortCol::Table => ra.table.cmp(&rb.table),
                            StorageSortCol::Rows => ra.row_estimate.cmp(&rb.row_estimate),
                            StorageSortCol::Data => ra.data_bytes.cmp(&rb.data_bytes),
                            StorageSortCol::Index => ra.index_bytes.cmp(&rb.index_bytes),
                            StorageSortCol::Total => ra.total_bytes.cmp(&rb.total_bytes),
                        };
                        if dlg.storage_sort_desc {
                            ord.reverse()
                        } else {
                            ord
                        }
                    });

                    let max_bytes = dlg
                        .storage_rows
                        .iter()
                        .map(|r| r.total_bytes)
                        .max()
                        .unwrap_or(1)
                        .max(1);

                    // Table container
                    let w = ui.available_width();
                    let scrollbar_reserve = 14.0;
                    let c_rows = 120.0;
                    let c_data = 100.0;
                    let c_idx = 100.0;
                    let c_total = 105.0;
                    let c_share = 190.0;
                    let c_tbl = (w - scrollbar_reserve - 20.0 - c_rows - c_data - c_idx - c_total - c_share).max(160.0);

                    egui::Frame::new()
                        .fill(p.bg)
                        .stroke(egui::Stroke::new(1.0, p.border))
                        .corner_radius(Radius::MD)
                        .show(ui, |ui| {
                            // Pixel-aligned header row matching data columns exactly
                            let header_h = 32.0;
                            let (hrect, _) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), header_h),
                                egui::Sense::hover(),
                            );
                            ui.painter().rect_filled(hrect, 0.0, p.panel_bg);

                            let mut hx = hrect.left() + 10.0;
                            let hcy = hrect.center().y;
                            let header_cols: &[(&str, f32, Option<StorageSortCol>, bool)] = &[
                                ("Table", c_tbl, Some(StorageSortCol::Table), false),
                                ("Est. Rows", c_rows, Some(StorageSortCol::Rows), true),
                                ("Data", c_data, Some(StorageSortCol::Data), true),
                                ("Indexes", c_idx, Some(StorageSortCol::Index), true),
                                ("Total", c_total, Some(StorageSortCol::Total), true),
                                ("Share", c_share, None, false),
                            ];
                            for &(label, cw, sort_col, right_align) in header_cols {
                                let cell_rect = egui::Rect::from_min_size(
                                    egui::pos2(hx, hrect.top()),
                                    egui::vec2(cw, header_h),
                                );
                                let active = sort_col.is_some_and(|c| dlg.storage_sort == c);
                                let arrow = if active {
                                    if dlg.storage_sort_desc { " ↓" } else { " ↑" }
                                } else {
                                    ""
                                };
                                let text = format!("{label}{arrow}");
                                let (pos, align) = if right_align {
                                    (egui::pos2(cell_rect.right(), hcy), egui::Align2::RIGHT_CENTER)
                                } else {
                                    let pad = if sort_col.is_none() { 12.0 } else { 0.0 };
                                    (egui::pos2(cell_rect.left() + pad, hcy), egui::Align2::LEFT_CENTER)
                                };
                                if let Some(sc) = sort_col {
                                    let hresp = ui.interact(
                                        cell_rect,
                                        ui.id().with(("hdr", label)),
                                        egui::Sense::click(),
                                    );
                                    if hresp.hovered() {
                                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                    }
                                    if hresp.clicked() {
                                        if dlg.storage_sort == sc {
                                            dlg.storage_sort_desc = !dlg.storage_sort_desc;
                                        } else {
                                            dlg.storage_sort = sc;
                                            dlg.storage_sort_desc = sc != StorageSortCol::Table;
                                        }
                                    }
                                    let color = if active || hresp.hovered() {
                                        p.accent
                                    } else {
                                        p.text_dim
                                    };
                                    ui.painter().text(
                                        pos,
                                        align,
                                        text,
                                        semibold(TextSize::XS),
                                        color,
                                    );
                                } else {
                                    ui.painter().text(
                                        pos,
                                        align,
                                        text,
                                        semibold(TextSize::XS),
                                        p.text_dim,
                                    );
                                }
                                hx += cw;
                            }
                            widgets::hline(ui);

                            let row_h = 30.0;
                            let avail_h = (ui.available_height() - 4.0).max(200.0);
                            ScrollArea::vertical()
                                .id_salt("storage-virtual-scroll")
                                .auto_shrink([false, false])
                                .min_scrolled_height(avail_h)
                                .max_height(avail_h)
                                .show_rows(ui, row_h, indices.len(), |ui, range| {
                                    for pos in range {
                                        let row = &dlg.storage_rows[indices[pos]];
                                        let (rect, resp) = ui.allocate_exact_size(
                                            egui::vec2(ui.available_width(), row_h),
                                            egui::Sense::click(),
                                        );
                                        let bg = if resp.hovered() {
                                            p.hover
                                        } else if pos % 2 == 1 {
                                            p.row_alt
                                        } else {
                                            p.bg
                                        };
                                        ui.painter().rect_filled(rect, 0.0, bg);

                                        let display = if row.schema.is_empty()
                                            || row.schema == "public"
                                            || row.schema == "main"
                                            || row.schema == "dbo"
                                        {
                                            row.table.clone()
                                        } else {
                                            format!("{}.{}", row.schema, row.table)
                                        };

                                        let mut x = rect.left() + 10.0;
                                        let cy = rect.center().y;

                                        // Table name (clipped to column width)
                                        let name_color = if resp.hovered() {
                                            p.accent
                                        } else {
                                            p.text
                                        };
                                        let tbl_clip = egui::Rect::from_min_size(
                                            egui::pos2(x, rect.top()),
                                            egui::vec2((c_tbl - 10.0).max(40.0), row_h),
                                        );
                                        ui.painter().with_clip_rect(tbl_clip).text(
                                            egui::pos2(x, cy),
                                            egui::Align2::LEFT_CENTER,
                                            &display,
                                            FontId::proportional(TextSize::SM),
                                            name_color,
                                        );
                                        x += c_tbl;

                                        // Est. Rows
                                        ui.painter().text(
                                            egui::pos2(x + c_rows, cy),
                                            egui::Align2::RIGHT_CENTER,
                                            format_thousands(row.row_estimate),
                                            FontId::monospace(TextSize::XS),
                                            p.text_dim,
                                        );
                                        x += c_rows;

                                        // Data
                                        ui.painter().text(
                                            egui::pos2(x + c_data, cy),
                                            egui::Align2::RIGHT_CENTER,
                                            format_bytes(row.data_bytes),
                                            FontId::monospace(TextSize::XS),
                                            p.text_dim,
                                        );
                                        x += c_data;

                                        // Indexes
                                        ui.painter().text(
                                            egui::pos2(x + c_idx, cy),
                                            egui::Align2::RIGHT_CENTER,
                                            format_bytes(row.index_bytes),
                                            FontId::monospace(TextSize::XS),
                                            p.text_dim,
                                        );
                                        x += c_idx;

                                        // Total
                                        ui.painter().text(
                                            egui::pos2(x + c_total, cy),
                                            egui::Align2::RIGHT_CENTER,
                                            format_bytes(row.total_bytes),
                                            semibold(TextSize::SM),
                                            p.text,
                                        );
                                        x += c_total + 12.0;

                                        // Share bar + %
                                        let bar_w = (c_share - 68.0).max(40.0);
                                        let bar_rect = egui::Rect::from_min_size(
                                            egui::pos2(x, cy - 3.5),
                                            egui::vec2(bar_w, 7.0),
                                        );
                                        ui.painter().rect_filled(bar_rect, 3.5, p.control);
                                        let frac = (row.total_bytes as f32 / max_bytes as f32)
                                            .clamp(0.0, 1.0);
                                        if frac > 0.0 {
                                            let fill_w = (bar_w * frac).max(4.0);
                                            let fill_rect = egui::Rect::from_min_size(
                                                bar_rect.min,
                                                egui::vec2(fill_w, 7.0),
                                            );
                                            ui.painter().rect_filled(
                                                fill_rect,
                                                3.5,
                                                p.accent_fill,
                                            );
                                        }
                                        let pct = if total_bytes > 0 {
                                            (row.total_bytes as f64 / total_bytes as f64) * 100.0
                                        } else {
                                            0.0
                                        };
                                        ui.painter().text(
                                            egui::pos2(x + bar_w + 8.0, cy),
                                            egui::Align2::LEFT_CENTER,
                                            format!("{pct:.1}%"),
                                            FontId::monospace(TextSize::XS),
                                            p.text_dim,
                                        );

                                        if resp.hovered() {
                                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                        }
                                        if resp.clicked() {
                                            action = Some(DbToolsAction::OpenTable(
                                                row.schema.clone(),
                                                row.table.clone(),
                                            ));
                                        }
                                    }
                                });
                        });
                }
            }
            DbToolsTab::Activity => {
                ui.horizontal(|ui| {
                    widgets::clearable_text_edit(
                        ui,
                        &mut dlg.activity_search,
                        Some(250.0),
                        |te| te.hint_text("Filter sessions / SQL…"),
                    );
                    ui.add_space(Space::SM);
                    ui.checkbox(&mut dlg.activity_only_running, "Running queries only");
                    ui.add_space(Space::SM);
                    let running_cnt = dlg
                        .processes
                        .iter()
                        .filter(|pr| {
                            let s = pr.state.to_ascii_lowercase();
                            !s.is_empty() && s != "sleeping" && s != "idle"
                        })
                        .count();
                    ui.label(
                        RichText::new(format!(
                            "{} sessions ({running_cnt} running)",
                            dlg.processes.len()
                        ))
                        .font(semibold(TextSize::SM))
                        .color(p.text_dim),
                    )
                    .on_hover_text(
                        "Shows all open client/pool connections and currently executing SQL queries on the server.",
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if widgets::icon_text_button(ui, Icon::Refresh, "Refresh", false, None)
                            .clicked()
                        {
                            action = Some(DbToolsAction::RefreshActivity);
                        }
                    });
                });
                ui.add_space(Space::SM);

                if db_admin::build_process_list_query(dlg.kind).is_none() {
                    ui.label(
                        RichText::new(format!(
                            "Process / activity monitor is not available for {}.",
                            dlg.kind.label()
                        ))
                        .color(p.text_dim),
                    );
                } else if dlg.activity_loading {
                    ui.centered_and_justified(|ui| {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Loading active queries…");
                        });
                    });
                } else if let Some(err) = &dlg.activity_error {
                    ui.label(RichText::new(err).color(p.deleted));
                } else {
                    let needle = dlg.activity_search.trim().to_ascii_lowercase();
                    let filtered: Vec<&ProcessRow> = dlg
                        .processes
                        .iter()
                        .filter(|pr| {
                            if dlg.activity_only_running {
                                let s = pr.state.to_ascii_lowercase();
                                if s.is_empty() || s == "sleeping" || s == "idle" {
                                    return false;
                                }
                            }
                            needle.is_empty()
                                || pr.username.to_ascii_lowercase().contains(&needle)
                                || pr.database.to_ascii_lowercase().contains(&needle)
                                || pr.state.to_ascii_lowercase().contains(&needle)
                                || pr.query.to_ascii_lowercase().contains(&needle)
                                || pr.pid.contains(&needle)
                        })
                        .collect();

                    let w = ui.available_width();
                    let scrollbar_reserve = 14.0;
                    let c_pid = 60.0;
                    let c_user = 150.0;
                    let c_db = 190.0;
                    let c_state = 85.0;
                    let c_time = 65.0;
                    let c_kill = 64.0;
                    let c_query = (w - scrollbar_reserve - 24.0 - c_pid - c_user - c_db - c_state - c_time - c_kill).max(120.0);

                    egui::Frame::new()
                        .fill(p.bg)
                        .stroke(egui::Stroke::new(1.0, p.border))
                        .corner_radius(Radius::MD)
                        .show(ui, |ui| {
                            let header_h = 32.0;
                            let (hrect, _) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), header_h),
                                egui::Sense::hover(),
                            );
                            ui.painter().rect_filled(hrect, 0.0, p.panel_bg);

                            let mut hx = hrect.left() + 12.0;
                            let hcy = hrect.center().y;
                            for (lbl, cw, right) in [
                                ("PID", c_pid, false),
                                ("User", c_user, false),
                                ("Database", c_db, false),
                                ("State", c_state, false),
                                ("Time", c_time, true),
                                ("Query", c_query, false),
                            ] {
                                let (pos, align) = if right {
                                    (egui::pos2(hx + cw - 8.0, hcy), egui::Align2::RIGHT_CENTER)
                                } else {
                                    (egui::pos2(hx, hcy), egui::Align2::LEFT_CENTER)
                                };
                                ui.painter().text(
                                    pos,
                                    align,
                                    lbl,
                                    semibold(TextSize::XS),
                                    p.text_dim,
                                );
                                hx += cw;
                            }
                            widgets::hline(ui);

                            let row_h = 30.0;
                            let avail_h = (ui.available_height() - 4.0).max(200.0);
                            ScrollArea::vertical()
                                .id_salt("activity-virtual-scroll")
                                .auto_shrink([false, false])
                                .min_scrolled_height(avail_h)
                                .max_height(avail_h)
                                .show_rows(ui, row_h, filtered.len(), |ui, range| {
                                    for pos in range {
                                        let proc = filtered[pos];
                                        let (rect, resp) = ui.allocate_exact_size(
                                            egui::vec2(ui.available_width(), row_h),
                                            egui::Sense::hover(),
                                        );
                                        let bg = if resp.hovered() {
                                            p.hover
                                        } else if pos % 2 == 1 {
                                            p.row_alt
                                        } else {
                                            p.bg
                                        };
                                        ui.painter().rect_filled(rect, 0.0, bg);

                                        let mut x = rect.left() + 12.0;
                                        let cy = rect.center().y;

                                        // PID
                                        ui.painter().text(
                                            egui::pos2(x, cy),
                                            egui::Align2::LEFT_CENTER,
                                            &proc.pid,
                                            FontId::monospace(TextSize::XS),
                                            p.text_dim,
                                        );
                                        x += c_pid;

                                        // User
                                        let user_clip = egui::Rect::from_min_size(
                                            egui::pos2(x, rect.top()),
                                            egui::vec2(c_user - 8.0, row_h),
                                        );
                                        ui.painter().with_clip_rect(user_clip).text(
                                            egui::pos2(x, cy),
                                            egui::Align2::LEFT_CENTER,
                                            &proc.username,
                                            FontId::proportional(TextSize::SM),
                                            p.text,
                                        );
                                        x += c_user;

                                        // Database
                                        let db_clip = egui::Rect::from_min_size(
                                            egui::pos2(x, rect.top()),
                                            egui::vec2(c_db - 8.0, row_h),
                                        );
                                        ui.painter().with_clip_rect(db_clip).text(
                                            egui::pos2(x, cy),
                                            egui::Align2::LEFT_CENTER,
                                            &proc.database,
                                            FontId::proportional(TextSize::SM),
                                            p.text,
                                        );
                                        x += c_db;

                                        // State
                                        let st_l = proc.state.to_ascii_lowercase();
                                        let is_running =
                                            !st_l.is_empty() && st_l != "sleeping" && st_l != "idle";
                                        let st_color = if is_running { p.added } else { p.text_dim };
                                        ui.painter().text(
                                            egui::pos2(x, cy),
                                            egui::Align2::LEFT_CENTER,
                                            &proc.state,
                                            if is_running {
                                                semibold(TextSize::XS)
                                            } else {
                                                FontId::proportional(TextSize::XS)
                                            },
                                            st_color,
                                        );
                                        x += c_state;

                                        // Time
                                        ui.painter().text(
                                            egui::pos2(x + c_time - 8.0, cy),
                                            egui::Align2::RIGHT_CENTER,
                                            format!("{}s", proc.duration_sec),
                                            FontId::monospace(TextSize::XS),
                                            p.text_dim,
                                        );
                                        x += c_time;

                                        // Query
                                        let q_clip = egui::Rect::from_min_size(
                                            egui::pos2(x, rect.top()),
                                            egui::vec2(c_query - 8.0, row_h),
                                        );
                                        let q_one_line = proc.query.replace(['\r', '\n'], " ");
                                        ui.painter().with_clip_rect(q_clip).text(
                                            egui::pos2(x, cy),
                                            egui::Align2::LEFT_CENTER,
                                            &q_one_line,
                                            FontId::monospace(TextSize::XS),
                                            p.text,
                                        );
                                        if !proc.query.is_empty() {
                                            ui.interact(
                                                q_clip,
                                                ui.id().with(("qtip", pos)),
                                                egui::Sense::hover(),
                                            )
                                            .on_hover_text(&proc.query);
                                        }
                                        x += c_query;

                                        // Kill button
                                        if !read_only_conn {
                                            let btn_rect = egui::Rect::from_min_size(
                                                egui::pos2(x + 4.0, cy - 10.0),
                                                egui::vec2(48.0, 20.0),
                                            );
                                            let bresp = ui.interact(
                                                btn_rect,
                                                ui.id().with(("kill", pos)),
                                                egui::Sense::click(),
                                            );
                                            let fill = if bresp.hovered() {
                                                p.deleted
                                            } else {
                                                p.danger_fill
                                            };
                                            ui.painter().rect_filled(btn_rect, Radius::SM, fill);
                                            ui.painter().text(
                                                btn_rect.center(),
                                                egui::Align2::CENTER_CENTER,
                                                "Kill",
                                                semibold(TextSize::XS),
                                                Color32::WHITE,
                                            );
                                            if bresp.hovered() {
                                                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                            }
                                            if bresp.clicked() {
                                                action = Some(DbToolsAction::KillProcess(
                                                    proc.pid.clone(),
                                                ));
                                            }
                                        }
                                    }
                                });
                        });
                }
            }
            DbToolsTab::Maintenance => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Target Scope:").color(p.text_dim));
                    let scope_label = dlg
                        .maint_table
                        .as_deref()
                        .unwrap_or("Entire Database")
                        .to_string();
                    egui::ComboBox::from_id_salt("maint-table-scope")
                        .width(240.0)
                        .selected_text(&scope_label)
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_label(dlg.maint_table.is_none(), "Entire Database")
                                .clicked()
                            {
                                dlg.maint_table = None;
                                dlg.maint_schema = None;
                            }
                            for t in &dlg.available_tables {
                                if t.is_view {
                                    continue;
                                }
                                let active = dlg.maint_table.as_deref() == Some(&t.name);
                                if ui.selectable_label(active, t.display_name()).clicked() {
                                    dlg.maint_table = Some(t.name.clone());
                                    dlg.maint_schema = t.schema.clone();
                                }
                            }
                        });
                });

                ui.add_space(Space::SM);
                let actions = db_admin::maintenance_actions_for(dlg.kind);
                let list_h = if dlg.maint_output.is_empty() {
                    (ui.available_height() - 8.0).max(200.0)
                } else {
                    (ui.available_height() - 160.0).max(160.0)
                };
                ScrollArea::vertical()
                    .id_salt("maint-actions-scroll")
                    .auto_shrink([false, false])
                    .max_height(list_h)
                    .show(ui, |ui| {
                        for act in actions {
                            let sql_res = db_admin::build_maintenance_sql(
                                dlg.kind,
                                act.id,
                                &dlg.key.database,
                                dlg.maint_schema.as_deref(),
                                dlg.maint_table.as_deref(),
                            );
                            egui::Frame::new()
                                .fill(p.panel_bg)
                                .stroke(egui::Stroke::new(1.0, p.border))
                                .corner_radius(Radius::MD)
                                .inner_margin(egui::Margin::symmetric(12, 10))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        ui.vertical(|ui| {
                                            ui.label(
                                                RichText::new(act.label)
                                                    .font(semibold(TextSize::SM)),
                                            );
                                            ui.label(
                                                RichText::new(act.description)
                                                    .size(TextSize::XS)
                                                    .color(p.text_dim),
                                            );
                                        });
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                let enabled = !read_only_conn
                                                    && !dlg.maint_running
                                                    && sql_res.is_ok();
                                                if ui
                                                    .add_enabled(enabled, egui::Button::new("Run"))
                                                    .clicked()
                                                {
                                                    if let Ok(sql) = sql_res {
                                                        action = Some(DbToolsAction::RunMaintenance {
                                                            action_id: act.label.to_string(),
                                                            sql,
                                                        });
                                                    }
                                                }
                                            },
                                        );
                                    });
                                });
                            ui.add_space(Space::XS);
                        }
                    });

                if !dlg.maint_output.is_empty() {
                    sql_preview_box(ui, &dlg.maint_output, p);
                }
            }
        }
    });
    if modal.should_close() {
        action = Some(DbToolsAction::Close);
    }
    action
}

#[cfg(test)]
mod tests {
    use super::format_bytes_compact;

    #[test]
    fn compact_bytes_rounds_and_separates_thousands() {
        assert_eq!(format_bytes_compact(0), "0 B");
        assert_eq!(format_bytes_compact(1023), "1 023 B");
        assert_eq!(format_bytes_compact(512 * 1024), "512 KB");
        assert_eq!(format_bytes_compact(16 * 1024 * 1024), "16 MB");
        // 1312.81 GB -> 1 313 GB
        let gb_1312_81 = (1312.81_f64 * 1024.0 * 1024.0 * 1024.0) as u64;
        assert_eq!(format_bytes_compact(gb_1312_81), "1 313 GB");
        // 49.69 GB -> 50 GB
        let gb_49_69 = (49.69_f64 * 1024.0 * 1024.0 * 1024.0) as u64;
        assert_eq!(format_bytes_compact(gb_49_69), "50 GB");
    }
}
