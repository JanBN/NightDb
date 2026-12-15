//! Modal dialog for copying one or more MongoDB collections.
use egui::RichText;
use nightdb_core::mongo::{MongoCopyOptions, generate_copy_script};

use crate::fonts::semibold;
use crate::theme::{Palette, Space, TextSize};
use crate::widgets::{self, Icon};

/// State for the MongoDB Copy Collection dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MongoCopyDialog {
    pub open: bool,
    pub src_conn_id: String,
    pub src_db: String,
    pub dst_conn_id: String,
    pub dst_db: String,
    pub items: Vec<MongoCopyOptions>,
    /// Views to recreate on target database.
    pub views: Vec<String>,
    /// `true` when pasting a whole database (title and target DB prompt).
    pub is_database_copy: bool,
    /// `0 = Overwrite documents with same _id`, `1 = Skip existing`, `2 = Error on duplicate`.
    pub conflict_mode: u8,
    /// `false = Append to existing target collection`, `true = Drop and recreate target collection`.
    pub replace_existing: bool,
    /// Whether to restore indexes on the copied collection(s) (default `true`).
    pub restore_indexes: bool,
}

impl Default for MongoCopyDialog {
    fn default() -> Self {
        Self {
            open: false,
            src_conn_id: String::new(),
            src_db: String::new(),
            dst_conn_id: String::new(),
            dst_db: String::new(),
            items: Vec::new(),
            views: Vec::new(),
            is_database_copy: false,
            conflict_mode: 0,
            replace_existing: false,
            restore_indexes: true,
        }
    }
}

/// Action returned when the user submits or previews the copy dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MongoCopyAction {
    Execute(MongoCopyDialog),
    Preview(String),
}

fn option_label(replace_existing: bool) -> &'static str {
    if replace_existing {
        "Drop and recreate target collection"
    } else {
        "Append to existing target collection"
    }
}

fn conflict_mode_label(mode: u8) -> &'static str {
    match mode {
        1 => "Skip existing documents",
        2 => "Error on duplicate _id",
        _ => "Overwrite documents with same _id",
    }
}

fn sync_items(dlg: &mut MongoCopyDialog) {
    let target_db = if dlg.dst_db.trim().is_empty() {
        None
    } else {
        Some(dlg.dst_db.clone())
    };
    for item in &mut dlg.items {
        item.drop_target = dlg.replace_existing;
        item.copy_indexes = dlg.restore_indexes;
        item.target_db = target_db.clone();
    }
}

fn build_preview_script(dlg: &MongoCopyDialog) -> String {
    let target_db = if dlg.dst_db.trim().is_empty() {
        None
    } else {
        Some(dlg.dst_db.clone())
    };
    dlg.items
        .iter()
        .map(|item| {
            let mut opts = item.clone();
            opts.drop_target = dlg.replace_existing;
            opts.copy_indexes = dlg.restore_indexes;
            opts.target_db = target_db.clone();
            generate_copy_script(&opts)
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Render the MongoDB Copy Collection modal dialog.
pub fn show(ctx: &egui::Context, dlg: &mut MongoCopyDialog) -> Option<MongoCopyAction> {
    if !dlg.open {
        return None;
    }

    let mut action: Option<MongoCopyAction> = None;
    let mut should_close = false;

    let modal = egui::Modal::new(egui::Id::unique("mongo-copy-dialog")).show(ctx, |ui| {
        let p = Palette::of(ui);
        ui.set_width(470.0);

        let title = if dlg.is_database_copy {
            format!("Copy Database \"{}\"", dlg.src_db)
        } else if dlg.items.len() == 1 {
            let coll = &dlg.items[0].source_collection;
            if dlg.src_db.is_empty() {
                format!("Copy Collection \"{coll}\"")
            } else {
                format!("Copy Collection \"{}.{coll}\"", dlg.src_db)
            }
        } else {
            format!("Copy {} Collections", dlg.items.len())
        };
        ui.label(RichText::new(title).font(semibold(TextSize::LG)));
        ui.add_space(Space::SM);

        egui::Grid::new("mongo-copy-fields")
            .num_columns(2)
            .spacing([Space::MD, Space::SM])
            .show(ui, |ui| {
                ui.label(RichText::new("Source").color(p.text_dim));
                let source_text = if dlg.items.len() == 1 {
                    let coll = &dlg.items[0].source_collection;
                    if dlg.src_db.is_empty() {
                        coll.clone()
                    } else {
                        format!("{}.{coll}", dlg.src_db)
                    }
                } else if dlg.src_db.is_empty() {
                    format!("{} collections", dlg.items.len())
                } else {
                    format!("{} ({} collections)", dlg.src_db, dlg.items.len())
                };
                ui.label(RichText::new(source_text).color(p.text));
                ui.end_row();

                ui.label(RichText::new("Target Database").color(p.text_dim));
                widgets::clearable_text_edit(ui, &mut dlg.dst_db, Some(300.0), |te| {
                    te.hint_text("Target database name")
                });
                ui.end_row();

                if dlg.items.len() == 1 {
                    ui.label(RichText::new("Target Collection").color(p.text_dim));
                    widgets::clearable_text_edit(
                        ui,
                        &mut dlg.items[0].target_collection,
                        Some(300.0),
                        |te| te.hint_text("Target collection name"),
                    );
                    ui.end_row();
                }

                ui.label(RichText::new("Option").color(p.text_dim));
                egui::ComboBox::from_id_salt("mongo-copy-option")
                    .width(300.0)
                    .selected_text(option_label(dlg.replace_existing))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut dlg.replace_existing,
                            false,
                            option_label(false),
                        );
                        ui.selectable_value(
                            &mut dlg.replace_existing,
                            true,
                            option_label(true),
                        );
                    });
                ui.end_row();

                ui.label(RichText::new("Insertion").color(p.text_dim));
                egui::ComboBox::from_id_salt("mongo-copy-insertion")
                    .width(300.0)
                    .selected_text(conflict_mode_label(dlg.conflict_mode))
                    .show_ui(ui, |ui| {
                        for mode in [0u8, 1, 2] {
                            ui.selectable_value(
                                &mut dlg.conflict_mode,
                                mode,
                                conflict_mode_label(mode),
                            );
                        }
                    });
                ui.end_row();

                ui.label("");
                ui.checkbox(
                    &mut dlg.restore_indexes,
                    "Restore all indexes of copied database or collection",
                );
                ui.end_row();

                if !dlg.views.is_empty() {
                    ui.label(RichText::new("Views").color(p.text_dim));
                    ui.label(
                        RichText::new(format!(
                            "{} view{} will also be recreated",
                            dlg.views.len(),
                            if dlg.views.len() == 1 { "" } else { "s" }
                        ))
                        .color(p.text),
                    );
                    ui.end_row();
                }
            });

        ui.add_space(Space::MD);

        let can_copy = (!dlg.items.is_empty() || !dlg.views.is_empty())
            && !dlg.dst_db.trim().is_empty()
            && dlg
                .items
                .iter()
                .all(|item| !item.target_collection.trim().is_empty());

        ui.horizontal(|ui| {
            ui.add_enabled_ui(can_copy, |ui| {
                if ui.button("Preview").clicked() {
                    sync_items(dlg);
                    action = Some(MongoCopyAction::Preview(build_preview_script(dlg)));
                }
            });

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_enabled_ui(can_copy, |ui| {
                    if widgets::primary_button(ui, Some(Icon::Copy), "Copy").clicked() {
                        sync_items(dlg);
                        dlg.open = false;
                        action = Some(MongoCopyAction::Execute(dlg.clone()));
                    }
                });
                if ui.button("Cancel").clicked() {
                    should_close = true;
                }
            });
        });
    });

    if should_close || (modal.should_close() && action.is_none()) {
        dlg.open = false;
        return None;
    }

    action
}
