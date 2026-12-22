//! Modal dialog for copying one or more MongoDB collections.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

use egui::RichText;
use nightdb_core::model::ConnectionConfig;
use nightdb_core::mongo::{MongoCopyOptions, generate_copy_script};
use nightdb_drivers::mongo::{MongoCopyProgress, MongoCopyTuning};

use crate::fonts::semibold;
use crate::theme::{Palette, Space, TextSize, env_tab_color};
use crate::widgets::{self, Icon};

/// Picker for one setting of a running copy.
fn tuning_combo(ui: &mut egui::Ui, label: &str, value: &AtomicUsize, choices: &[usize]) {
    let mut selected = value.load(Ordering::Relaxed);
    ui.label(label);
    egui::ComboBox::from_id_salt(label)
        .width(80.0)
        .selected_text(selected.to_string())
        .show_ui(ui, |ui| {
            for &choice in choices {
                ui.selectable_value(&mut selected, choice, choice.to_string());
            }
        });
    value.store(selected, Ordering::Relaxed);
}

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

/// Live progress and completion state for an active MongoDB copy operation.
#[derive(Debug, Clone)]
pub struct MongoCopyProgressState {
    pub active: bool,
    /// Dismissed with OK while the copy still finishes in the background.
    pub hidden: bool,
    pub is_database_copy: bool,
    pub src_db: String,
    pub dst_db: String,
    pub progress: MongoCopyProgress,
    pub finished: bool,
    pub result: Option<Result<String, String>>,
    pub cancel_flag: Arc<AtomicBool>,
    /// Batch settings shared with the running copy.
    pub tuning: Option<Arc<MongoCopyTuning>>,
    /// Time and total document count the current speed is measured from.
    pub speed_sample: Option<(Instant, u64)>,
    pub docs_per_sec: Option<f64>,
}

impl Default for MongoCopyProgressState {
    fn default() -> Self {
        Self {
            active: false,
            hidden: false,
            is_database_copy: false,
            src_db: String::new(),
            dst_db: String::new(),
            progress: MongoCopyProgress::default(),
            finished: false,
            result: None,
            cancel_flag: Arc::new(AtomicBool::new(false)),
            tuning: None,
            speed_sample: None,
            docs_per_sec: None,
        }
    }
}

/// Connection name with its environment badge, so Prod is never mistaken for Test.
fn connection_row(ui: &mut egui::Ui, label: &str, conn: Option<&ConnectionConfig>) {
    let p = Palette::of(ui);
    ui.label(RichText::new(label).color(p.text_dim));
    ui.horizontal(|ui| {
        let Some(conn) = conn else {
            ui.label(RichText::new("Unknown connection").color(p.deleted));
            return;
        };
        let env = conn.effective_environment();
        let color = env_tab_color(env)
            .and_then(|c| c.rgb())
            .unwrap_or(p.border);
        egui::Frame::new()
            .fill(color.gamma_multiply(0.2))
            .stroke(egui::Stroke::new(1.0, color))
            .corner_radius(4)
            .inner_margin(egui::Margin::symmetric(6, 1))
            .show(ui, |ui| {
                ui.label(
                    RichText::new(env.to_uppercase())
                        .font(semibold(TextSize::SM))
                        .color(p.text),
                );
            });
        ui.add(egui::Label::new(RichText::new(&conn.name).color(p.text)).truncate());
    });
    ui.end_row();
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
pub fn show(
    ctx: &egui::Context,
    dlg: &mut MongoCopyDialog,
    src_conn: Option<&ConnectionConfig>,
    dst_conn: Option<&ConnectionConfig>,
) -> Option<MongoCopyAction> {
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
                connection_row(ui, "Source Connection", src_conn);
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

                connection_row(ui, "Target Connection", dst_conn);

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

/// Round tinted icon telling how the copy ended.
fn status_badge(ui: &mut egui::Ui, icon: Icon, color: egui::Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(36.0, 36.0), egui::Sense::hover());
    ui.painter()
        .circle_filled(rect.center(), 18.0, color.gamma_multiply(0.15));
    widgets::paint_icon(
        ui.painter(),
        egui::Rect::from_center_size(rect.center(), egui::vec2(18.0, 18.0)),
        icon,
        color,
    );
}

/// Outcome message in a tinted box; the part after the last ": " (the counts) goes on its own line.
fn result_card(ui: &mut egui::Ui, message: &str, color: egui::Color32) {
    let p = Palette::of(ui);
    let message = message.replace('`', "");
    let (main, counts) = match message.rsplit_once(": ") {
        Some((main, counts)) => (main, Some(counts)),
        None => (message.as_str(), None),
    };
    egui::Frame::new()
        .fill(color.gamma_multiply(0.08))
        .stroke(egui::Stroke::new(1.0, color.gamma_multiply(0.4)))
        .corner_radius(6)
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(egui::Label::new(RichText::new(main).color(p.text)).wrap());
            if let Some(counts) = counts {
                ui.add_space(Space::XS);
                ui.label(
                    RichText::new(counts)
                        .font(semibold(TextSize::MD))
                        .color(p.text),
                );
            }
        });
}

/// Render the MongoDB copy progress & completion modal dialog.
pub fn show_progress(ctx: &egui::Context, state: &mut MongoCopyProgressState) {
    if !state.active || state.hidden {
        return;
    }

    let mut close_clicked = false;
    let modal = egui::Modal::new(egui::Id::unique("mongo-copy-progress-dialog")).show(ctx, |ui| {
        let p = Palette::of(ui);
        ui.set_width(450.0);

        let title = if state.finished {
            match &state.result {
                Some(Ok(_)) => "MongoDB Copy Complete",
                Some(Err(err)) if err.to_ascii_lowercase().contains("cancelled") => {
                    "MongoDB Copy Cancelled"
                }
                _ => "MongoDB Copy Failed",
            }
        } else if state.is_database_copy {
            "Copying MongoDB Database…"
        } else {
            "Copying MongoDB Collection…"
        };
        let route = if state.src_db.is_empty() {
            state.dst_db.clone()
        } else {
            format!("{} -> {}", state.src_db, state.dst_db)
        };
        let outcome = state.finished.then(|| match &state.result {
            Some(Err(_)) => (Icon::Close, p.deleted),
            _ => (Icon::Check, p.added),
        });

        ui.horizontal(|ui| {
            if let Some((icon, color)) = outcome {
                status_badge(ui, icon, color);
                ui.add_space(Space::SM);
            }
            ui.vertical(|ui| {
                ui.label(RichText::new(title).font(semibold(TextSize::LG)));
                if !route.is_empty() {
                    ui.label(RichText::new(route).size(TextSize::SM).color(p.text_dim));
                }
            });
        });
        ui.add_space(Space::MD);

        if state.finished {
            match &state.result {
                Some(Ok(summary)) => result_card(ui, summary, p.added),
                Some(Err(err)) => result_card(ui, err, p.deleted),
                None => result_card(ui, "Done.", p.added),
            }

            ui.add_space(Space::LG);
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::primary_button(ui, Some(Icon::Check), "Done").clicked() {
                        close_clicked = true;
                    }
                });
            });
        } else {
            let pr = &state.progress;
            let phase_text = if pr.collection.is_empty() {
                if pr.phase.is_empty() {
                    "Preparing copy…".to_string()
                } else {
                    pr.phase.clone()
                }
            } else if pr.collection_total > 1 {
                format!(
                    "{}: {} ({}/{})",
                    pr.phase, pr.collection, pr.collection_index, pr.collection_total
                )
            } else {
                format!("{}: {}", pr.phase, pr.collection)
            };
            ui.label(RichText::new(phase_text).font(semibold(TextSize::MD)));
            ui.add_space(Space::SM);

            let frac = if let Some(total) = pr.docs_total
                && total > 0
            {
                let coll_frac = (pr.docs_copied as f32 / total as f32).clamp(0.0, 1.0);
                if pr.collection_total > 1 {
                    let done_colls = pr.collection_index.saturating_sub(1) as f32;
                    ((done_colls + coll_frac) / pr.collection_total as f32).clamp(0.0, 1.0)
                } else {
                    coll_frac
                }
            } else if pr.collection_total > 0 {
                (pr.collection_index.saturating_sub(1) as f32 / pr.collection_total as f32)
                    .clamp(0.0, 1.0)
            } else {
                0.0
            };
            ui.add(
                egui::ProgressBar::new(frac)
                    .text(format!("{:.1}%", frac * 100.0))
                    .animate(true),
            );
            ui.add_space(Space::SM);

            let stats = if let Some(total) = pr.docs_total {
                if pr.collection_total > 1 {
                    format!(
                        "Collection docs: {} / {}   •   Total copied: {}   •   Indexes: {}",
                        pr.docs_copied, total, pr.total_docs_copied, pr.total_indexes_copied
                    )
                } else {
                    format!(
                        "Documents copied: {} / {}   •   Indexes: {}",
                        pr.docs_copied, total, pr.total_indexes_copied
                    )
                }
            } else {
                format!(
                    "Documents copied: {}   •   Indexes: {}",
                    pr.total_docs_copied, pr.total_indexes_copied
                )
            };
            ui.label(RichText::new(stats).size(TextSize::SM).color(p.text_dim));

            let now = Instant::now();
            match state.speed_sample {
                None => state.speed_sample = Some((now, pr.total_docs_copied)),
                Some((at, docs)) => {
                    let secs = now.duration_since(at).as_secs_f64();
                    if secs >= 3.0 {
                        let copied = pr.total_docs_copied.saturating_sub(docs);
                        state.docs_per_sec = Some(copied as f64 / secs);
                        state.speed_sample = Some((now, pr.total_docs_copied));
                    }
                }
            }
            if let Some(speed) = state.docs_per_sec {
                let mut line = format!("Speed: {speed:.0} docs/s");
                if let Some(total) = pr.docs_total
                    && speed >= 1.0
                {
                    let left = (total.saturating_sub(pr.docs_copied) as f64 / speed) as u64;
                    line.push_str(&format!("   •   Remaining: {}m {}s", left / 60, left % 60));
                }
                ui.label(RichText::new(line).size(TextSize::SM).color(p.text_dim));
            }

            if let Some(tuning) = state.tuning.as_ref().filter(|_| !pr.server_side) {
                ui.add_space(Space::SM);
                ui.horizontal(|ui| {
                    tuning_combo(ui, "Batch size", &tuning.batch_size, &[100, 500, 1000, 2000, 5000]);
                    tuning_combo(ui, "Parallel writes", &tuning.parallel, &[1, 2, 4, 8, 16, 32]);
                });
            }
            ui.add_space(Space::MD);

            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let cancelling = state.cancel_flag.load(Ordering::Relaxed);
                    // All documents are in; only indexes and views remain.
                    if frac >= 1.0 && !cancelling {
                        if widgets::primary_button(ui, Some(Icon::Check), "OK").clicked() {
                            state.hidden = true;
                        }
                    } else if ui
                        .add_enabled(
                            !cancelling,
                            egui::Button::new(if cancelling { "Cancelling…" } else { "Cancel" }),
                        )
                        .clicked()
                    {
                        state.cancel_flag.store(true, Ordering::Relaxed);
                    }
                });
            });
        }
    });

    if state.finished && (close_clicked || modal.should_close()) {
        state.active = false;
    }
}
