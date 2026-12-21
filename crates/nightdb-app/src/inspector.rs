//! Side panel showing the whole value of the selected cell.
use egui::{RichText, Ui};
use nightdb_core::model::{CellValue, ColumnInfo, TypeClass};

use crate::fonts::semibold;
use crate::grid::{GridModel, group, parse_input};
use crate::state::{TableTab, WorkspaceTab};
use crate::theme::{Palette, Space, TextSize};
use crate::widgets::{self, Icon};

/// Long values are shown up to this size; the clipboard always gets everything.
const SHOW_LIMIT: usize = 100_000;

#[derive(Default)]
pub struct Inspector {
    pub open: bool,
    /// Cell the draft belongs to: (tab id, row, column).
    cell: Option<(u64, usize, usize)>,
    draft: String,
    original: String,
}

struct Selected {
    key: (u64, usize, usize),
    column: ColumnInfo,
    value: CellValue,
    editable: bool,
}

fn selected(tab: &WorkspaceTab) -> Option<Selected> {
    match tab {
        WorkspaceTab::Table(t) => {
            let (row, col) = t.grid.selected_cell()?;
            (row < t.row_count()).then(|| Selected {
                key: (t.id, row, col),
                column: t.columns[col].clone(),
                value: t.value(row, col).clone(),
                editable: t.read_only_reason().is_none(),
            })
        }
        WorkspaceTab::Query(q) => {
            let set = q.results.get(q.active_result)?;
            let (row, col) = set.grid.selected_cell()?;
            (row < set.row_count()).then(|| Selected {
                key: (q.id, row, col),
                column: set.columns()[col].clone(),
                value: set.cell(row, col).clone(),
                editable: false,
            })
        }
        WorkspaceTab::QueryDesigner(d) => {
            let set = d.results.get(d.active_result)?;
            let (row, col) = set.grid.selected_cell()?;
            (row < set.row_count()).then(|| Selected {
                key: (d.id, row, col),
                column: set.columns()[col].clone(),
                value: set.cell(row, col).clone(),
                editable: false,
            })
        }
        WorkspaceTab::ErDiagram(_) | WorkspaceTab::Mcp(_) => None,
    }
}

fn pretty(value: &CellValue) -> String {
    match value {
        CellValue::Null => String::new(),
        CellValue::Bytes(bytes) => {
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
        other => {
            let text = other.as_display_string();
            let trimmed = text.trim_start();
            if (trimmed.starts_with('{') || trimmed.starts_with('['))
                && let Ok(json) = serde_json::from_str::<serde_json::Value>(&text)
                && let Ok(formatted) = serde_json::to_string_pretty(&json)
            {
                return formatted;
            }
            text
        }
    }
}

pub fn show(ui: &mut Ui, state: &mut Inspector, tab: Option<&mut WorkspaceTab>) {
    let p = Palette::of(ui);
    ui.horizontal(|ui| {
        widgets::section_label(ui, "CELL VALUE");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::icon_button(ui, Icon::Close, "Close (F3)").clicked() {
                state.open = false;
            }
        });
    });
    let Some(tab) = tab else {
        return;
    };
    let Some(cell) = selected(tab) else {
        ui.label(RichText::new("Select a cell to see its value.").color(p.text_dim));
        return;
    };
    let shown = pretty(&cell.value);
    // Start a new draft when the selection moves or the value changes underneath.
    if state.cell != Some(cell.key) || state.original != shown {
        state.cell = Some(cell.key);
        state.draft = shown.chars().take(SHOW_LIMIT).collect();
        state.original = shown;
    }

    ui.label(RichText::new(&cell.column.name).font(semibold(TextSize::MD)));
    let size = match &cell.value {
        CellValue::Null => "NULL".to_string(),
        CellValue::Text(t) => format!("{} characters", group(t.chars().count() as u64)),
        CellValue::Bytes(b) => format!("{} bytes", group(b.len() as u64)),
        _ => String::new(),
    };
    ui.label(
        RichText::new(format!(
            "{} {}",
            cell.column.data_type.to_lowercase(),
            size
        ))
        .size(TextSize::XS)
        .color(p.text_dim),
    );
    ui.add_space(Space::SM);

    let binary = matches!(cell.value, CellValue::Bytes(_));
    let truncated = state.original.len() > state.draft.len();
    let editable = cell.editable && !binary && !truncated;
    let changed = editable && state.draft != state.original.as_str();
    let mut new_value = None;
    ui.horizontal(|ui| {
        if widgets::icon_text_button(ui, Icon::Copy, "Copy", false, None).clicked() {
            ui.ctx().copy_text(match &cell.value {
                CellValue::Null => String::new(),
                CellValue::Bytes(_) => state.draft.clone(),
                other => other.as_display_string(),
            });
        }
        if cell.editable {
            ui.add_enabled_ui(changed, |ui| {
                if widgets::filled_button(ui, Some(Icon::Check), "Apply", p.success_fill).clicked()
                {
                    new_value = Some(parse_input(&state.draft, cell.column.class()));
                }
            });
            if cell.column.nullable && ui.button("Set NULL").clicked() {
                new_value = Some(CellValue::Null);
            }
        }
    });
    if truncated {
        ui.label(
            RichText::new("Value is too long to edit here; Copy takes all of it.")
                .size(TextSize::XS)
                .color(p.modified),
        );
    }
    ui.add_space(Space::XS);
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let before = state.draft.clone();
            let mut edit = egui::TextEdit::multiline(&mut state.draft)
                .desired_width(f32::INFINITY)
                .desired_rows(16)
                .interactive(true);
            if binary || cell.column.class() == TypeClass::Json {
                edit = edit.code_editor();
            }
            if cell.value.is_null() {
                edit = edit.hint_text("NULL");
            }
            ui.add(edit);
            if !editable {
                // Keep the text selectable but unchanged.
                state.draft = before;
            }
        });

    if let (Some(value), WorkspaceTab::Table(t)) = (new_value, tab) {
        let t: &mut TableTab = t;
        t.set_value(cell.key.1, cell.key.2, value);
    }
}
