//! Virtualized data grid: only visible rows and columns are laid out and painted.
//! Sticky header with per-column filters, row number gutter, column selection with
//! drag & drop and hiding, resizing, range selection, inline editing and keyboard navigation.
use std::collections::{BTreeSet, HashMap};

use egui::{
    Align2, Color32, CursorIcon, Event, FontId, Id, Key, Modifiers, Painter, Pos2, Rect, Response,
    RichText, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2,
};
use nightdb_core::export::{ExportFormat, export};
use nightdb_core::model::{CellValue, ColumnInfo, DbKind, SortDir, SortSpec, TypeClass};
use serde::{Deserialize, Serialize};

use crate::fonts;
use crate::fonts::semibold;
use crate::theme::{FILTER_ACTIVE, Palette, Radius, TextSize};
use crate::widgets::{self, Icon, paint_icon};

const NAME_H: f32 = 32.0;
const FILTER_H: f32 = 32.0;
const MIN_COL_W: f32 = 56.0;
const MAX_AUTO_W: f32 = 380.0;
const CELL_PAD: f32 = 9.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    None,
    Modified,
    Inserted,
    Deleted,
}

/// What the grid displays. Rows are addressed by display index.
pub trait GridModel {
    fn columns(&self) -> &[ColumnInfo];
    fn row_count(&self) -> usize;
    fn cell(&self, row: usize, col: usize) -> &CellValue;
    fn mark(&self, _row: usize, _col: usize) -> Mark {
        Mark::None
    }
    fn row_label(&self, row: usize) -> String {
        (row + 1).to_string()
    }
    fn editable_column(&self, _col: usize) -> bool {
        true
    }
}

#[derive(Default)]
pub struct GridOptions<'a> {
    pub editable: bool,
    pub sorts: &'a [SortSpec],
    /// Column names that are part of the primary key / reference another table.
    pub key_columns: &'a [String],
    pub fk_columns: &'a [String],
    pub kind: Option<DbKind>,
    pub table_name: &'a str,
    pub can_undo: bool,
    pub can_redo: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum GridEvent {
    /// Header clicked: `additive` (Alt) adds a secondary sort.
    Sort { col: usize, additive: bool },
    SortSet { col: usize, dir: Option<SortDir> },
    FilterSubmit,
    Edit { row: usize, col: usize, value: CellValue },
    DeleteRows { rows: Vec<usize> },
    DuplicateRow { row: usize },
    RevertCells { cells: Vec<(usize, usize)> },
    InsertRow,
    InsertRowsWithValues { rows: Vec<Vec<(usize, CellValue)>> },
    Undo,
    Redo,
    Autofill {
        source: (usize, usize, usize, usize),
        target: (usize, usize, usize, usize),
    },
    FollowReference { row: usize, col: usize },
    OpenInspector,
    SelectionChanged,
}

struct Editing {
    row: usize,
    col: usize,
    buffer: String,
    fresh: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GridLayoutSnapshot {
    pub signature: Vec<String>,
    pub order: Vec<usize>,
    pub hidden: Vec<bool>,
    pub widths: Vec<f32>,
    pub pinned: Vec<usize>,
}

#[derive(Default)]
pub struct GridState {
    /// Column indices in display order.
    order: Vec<usize>,
    pub hidden: Vec<bool>,
    widths: Vec<f32>,
    signature: Vec<String>,
    auto_sized_with_rows: bool,
    /// Selection as (row, display position); `anchor` is where a range started.
    anchor: Option<(usize, usize)>,
    cursor: Option<(usize, usize)>,
    row_selected: bool,
    editing: Option<Editing>,
    drag_col: Option<usize>,
    /// Columns selected with Ctrl/Shift, and where a Shift range starts.
    picked: BTreeSet<usize>,
    pick_anchor: Option<usize>,
    /// Individual cells `(row, display_pos)` toggled with Ctrl/Cmd+Click.
    pub picked_cells: BTreeSet<(usize, usize)>,
    /// Pinned (frozen) column indices.
    pub pinned: BTreeSet<usize>,
    /// Active autofill drag `(source, target)` in `(r0, c0, r1, c1)` coordinates.
    autofill_drag: Option<((usize, usize, usize, usize), (usize, usize, usize, usize))>,
    /// Quick-find bar state.
    pub find_open: bool,
    find_query: String,
    find_focus: bool,
    find_current: Option<(usize, usize)>,
    scroll_to_cursor: bool,
    reveal: Option<usize>,
    /// Column to highlight and reveal again once widths are sized from real rows.
    pending_focus: Option<usize>,
    scroll_reset: bool,
    context: Option<(usize, usize)>,
    value_input: String,
    set_value_input: String,
    /// Rows on screen during the last frame, for paging keys and lazy loading.
    pub last_visible_row: usize,
    visible_count: usize,
}

impl GridState {
    pub fn cursor_row(&self) -> Option<usize> {
        self.cursor.map(|(r, _)| r)
    }
    /// Keep order/width/visibility in step with the columns; layout survives reloads.
    fn sync(&mut self, model: &dyn GridModel, painter: &Painter) {
        let columns = model.columns();
        let same = self.signature.len() == columns.len()
            && self.signature.iter().zip(columns).all(|(a, c)| a == &c.name);
        if !same {
            let old_sig = std::mem::take(&mut self.signature);
            let old_order = std::mem::take(&mut self.order);
            let old_hidden = std::mem::take(&mut self.hidden);
            let old_widths = std::mem::take(&mut self.widths);
            let old_pinned = std::mem::take(&mut self.pinned);
            self.signature = columns.iter().map(|c| c.name.clone()).collect();
            let index_of = |name: &str| self.signature.iter().position(|n| n == name);
            let mut order = Vec::new();
            for old in old_order {
                if let Some(name) = old_sig.get(old)
                    && let Some(next) = index_of(name)
                    && !order.contains(&next)
                {
                    order.push(next);
                }
            }
            for i in 0..columns.len() {
                if !order.contains(&i) {
                    order.push(i);
                }
            }
            self.order = order;
            self.hidden = columns
                .iter()
                .map(|c| {
                    old_sig
                        .iter()
                        .position(|n| n == &c.name)
                        .and_then(|i| old_hidden.get(i).copied())
                        .unwrap_or(false)
                })
                .collect();
            self.widths = columns
                .iter()
                .map(|c| {
                    old_sig
                        .iter()
                        .position(|n| n == &c.name)
                        .and_then(|i| old_widths.get(i).copied())
                        .unwrap_or(0.0)
                })
                .collect();
            self.pinned = old_pinned
                .into_iter()
                .filter_map(|old| old_sig.get(old).and_then(|name| index_of(name)))
                .collect();
            self.anchor = None;
            self.cursor = None;
            self.row_selected = false;
            self.editing = None;
            self.drag_col = None;
            self.clear_picks();
            self.picked_cells.clear();
            self.autofill_drag = None;
            self.auto_sized_with_rows = self.widths.iter().all(|w| *w > 0.0) && model.row_count() > 0;
            if let Some(col) = self.pending_focus {
                self.pick_only(col);
            }
        }
        if !self.auto_sized_with_rows {
            for i in 0..columns.len() {
                if self.widths.get(i).copied().unwrap_or(0.0) <= 0.0 {
                    self.widths[i] = auto_width(model, painter, i, 100);
                }
            }
            self.auto_sized_with_rows = model.row_count() > 0;
        }
        if self.auto_sized_with_rows
            && let Some(col) = self.pending_focus.take()
        {
            self.reveal = Some(col);
        }
    }

    /// Highlight a column and scroll to it, also in a grid that has not loaded yet.
    pub fn focus_column(&mut self, col: usize) {
        if let Some(hidden) = self.hidden.get_mut(col) {
            *hidden = false;
        }
        self.pick_only(col);
        self.reveal = Some(col);
        self.pending_focus = Some(col);
    }

    /// Scroll horizontally until the column is on screen.
    pub fn reveal_column(&mut self, col: usize) {
        self.reveal = Some(col);
    }

    pub fn reset_layout(&mut self) {
        self.signature.clear();
    }

    pub fn snapshot_layout(&self) -> GridLayoutSnapshot {
        GridLayoutSnapshot {
            signature: self.signature.clone(),
            order: self.order.clone(),
            hidden: self.hidden.clone(),
            widths: self.widths.clone(),
            pinned: self.pinned.iter().copied().collect(),
        }
    }

    pub fn restore_layout(&mut self, snap: GridLayoutSnapshot) {
        let n = snap.signature.len();
        if n == 0
            || snap.order.len() != n
            || snap.hidden.len() != n
            || snap.widths.len() != n
        {
            return;
        }
        self.signature = snap.signature;
        self.order = snap.order;
        self.hidden = snap.hidden;
        self.widths = snap.widths;
        self.pinned = snap.pinned.into_iter().filter(|&i| i < n).collect();
        self.auto_sized_with_rows = self.widths.iter().any(|&w| w > 0.0);
    }

    pub fn visible(&self) -> Vec<usize> {
        if self.pinned.is_empty() {
            return self
                .order
                .iter()
                .copied()
                .filter(|&i| !self.hidden.get(i).copied().unwrap_or(false))
                .collect();
        }
        let mut out: Vec<usize> = self
            .order
            .iter()
            .copied()
            .filter(|&i| !self.hidden.get(i).copied().unwrap_or(false) && self.pinned.contains(&i))
            .collect();
        out.extend(
            self.order
                .iter()
                .copied()
                .filter(|&i| !self.hidden.get(i).copied().unwrap_or(false) && !self.pinned.contains(&i)),
        );
        out
    }

    pub fn ordered(&self) -> &[usize] {
        &self.order
    }

    pub fn is_picked(&self, col: usize) -> bool {
        self.picked.contains(&col)
    }

    pub fn clear_picks(&mut self) {
        self.picked.clear();
        self.pick_anchor = None;
    }

    /// Select just `col`.
    pub fn pick_only(&mut self, col: usize) {
        self.picked = BTreeSet::from([col]);
        self.pick_anchor = Some(col);
    }

    /// Ctrl/Shift click on a column. `list` holds the columns in the order the user
    /// sees them: Ctrl toggles one, Shift selects a range, Ctrl+Shift adds a range.
    pub fn pick(&mut self, col: usize, ctrl: bool, shift: bool, list: &[usize]) {
        let at = |c: usize| list.iter().position(|&x| x == c);
        if shift
            && let Some(from) = self.pick_anchor.and_then(at)
            && let Some(to) = at(col)
        {
            if !ctrl {
                self.picked.clear();
            }
            self.picked.extend(&list[from.min(to)..=from.max(to)]);
        } else if ctrl {
            if !self.picked.remove(&col) {
                self.picked.insert(col);
            }
            self.pick_anchor = Some(col);
        } else {
            self.pick_only(col);
        }
    }

    /// Columns an action on `col` applies to: the whole selection when `col` is part
    /// of it (limited to the columns in `list`, in that order), else `col` alone.
    pub fn targets(&self, col: usize, list: &[usize]) -> Vec<usize> {
        if !self.is_picked(col) {
            return vec![col];
        }
        list.iter().copied().filter(|&c| self.is_picked(c)).collect()
    }

    /// Move `cols`, keeping their order, in front of column `before` (`None` = to the end).
    pub fn move_columns(&mut self, cols: &[usize], before: Option<usize>) {
        // Dropping onto the moved block itself lands in front of what follows it.
        let target = before
            .and_then(|b| self.order.iter().position(|&c| c == b))
            .and_then(|i| self.order[i..].iter().copied().find(|c| !cols.contains(c)));
        let selected = self.selected_cell();
        let moved: Vec<usize> = cols
            .iter()
            .copied()
            .filter(|c| self.order.contains(c))
            .collect();
        self.order.retain(|c| !moved.contains(c));
        let to = target
            .and_then(|t| self.order.iter().position(|&c| c == t))
            .unwrap_or(self.order.len());
        self.order.splice(to..to, moved);
        // Keep the same cell selected after the move.
        if let Some((row, col)) = selected
            && let Some(pos) = self.visible().iter().position(|&c| c == col)
        {
            self.anchor = Some((row, pos));
            self.cursor = Some((row, pos));
        }
    }

    /// Show or hide `cols`; at least one column always stays visible.
    pub fn set_hidden(&mut self, cols: &[usize], hidden: bool) {
        for &c in cols {
            if let Some(h) = self.hidden.get_mut(c) {
                *h = hidden;
            }
        }
        if hidden
            && self.visible().is_empty()
            && let Some(h) = cols.first().and_then(|&c| self.hidden.get_mut(c))
        {
            *h = false;
        }
    }

    /// Selected cell as (row, column index).
    pub fn selected_cell(&self) -> Option<(usize, usize)> {
        let (row, pos) = self.cursor?;
        self.visible().get(pos).map(|&c| (row, c))
    }

    pub fn select(&mut self, row: usize, pos: usize) {
        self.anchor = Some((row, pos));
        self.cursor = Some((row, pos));
        self.scroll_to_cursor = true;
    }

    pub fn clear_picked_cells(&mut self) {
        self.picked_cells.clear();
    }

    pub fn is_selected(&self, row: usize, pos: usize) -> bool {
        self.selection()
            .is_some_and(|((r0, r1), (c0, c1))| row >= r0 && row <= r1 && pos >= c0 && pos <= c1)
            || self.picked_cells.contains(&(row, pos))
    }

    /// Forget selection and jump back to the top (new result set).
    pub fn reset_view(&mut self) {
        self.anchor = None;
        self.cursor = None;
        self.picked_cells.clear();
        self.autofill_drag = None;
        self.editing = None;
        self.scroll_reset = true;
        self.last_visible_row = 0;
    }

    pub fn stop_editing(&mut self) {
        self.editing = None;
    }

    pub fn is_editing(&self) -> bool {
        self.editing.is_some()
    }

    /// Selected rectangle: inclusive row range and display-position range.
    pub fn selection(&self) -> Option<((usize, usize), (usize, usize))> {
        let (a, b) = (self.anchor?, self.cursor?);
        Some(((a.0.min(b.0), a.0.max(b.0)), (a.1.min(b.1), a.1.max(b.1))))
    }

    /// Count and numeric aggregates of the selection (only for more than one cell).
    pub fn selection_stats(&self, model: &dyn GridModel) -> Option<String> {
        let visible = self.visible();
        let max_row = model.row_count().checked_sub(1)?;
        let max_pos = visible.len().checked_sub(1)?;

        if self.picked_cells.is_empty() {
            let ((r0, r1), (c0, c1)) = self.selection()?;
            if r0 == r1 && c0 == c1 {
                return None;
            }
            let cols = visible.get(c0..=c1.min(max_pos))?;
            let r1 = r1.min(max_row);
            let cells = (r1 + 1).saturating_sub(r0) * cols.len();
            let mut out = format!("{} cells · {} rows", group(cells as u64), group((r1 + 1 - r0) as u64));
            // Aggregating millions of cells every frame would stall the UI.
            if cells > 200_000 {
                return Some(out);
            }
            let (mut n, mut sum, mut min, mut max) = (0u64, 0.0f64, f64::MAX, f64::MIN);
            for row in r0..=r1 {
                for &col in cols {
                    let value = model.cell(row, col);
                    let numeric = value.is_numeric() || model.columns()[col].class().is_numeric();
                    if let Some(v) = value.as_f64().filter(|_| numeric) {
                        n += 1;
                        sum += v;
                        min = min.min(v);
                        max = max.max(v);
                    }
                }
            }
            if n > 0 {
                out.push_str(&format!(
                    " · Sum {} · Avg {} · Min {} · Max {}",
                    number(sum),
                    number(sum / n as f64),
                    number(min),
                    number(max)
                ));
            }
            return Some(out);
        }

        let mut selected: BTreeSet<(usize, usize)> = BTreeSet::new();
        if let Some(((r0, r1), (c0, c1))) = self.selection() {
            let r1 = r1.min(max_row);
            let c1 = c1.min(max_pos);
            if r0 <= r1 && c0 <= c1 {
                if (r1 + 1 - r0) * (c1 + 1 - c0) > 200_000 {
                    let cells = (r1 + 1 - r0) * (c1 + 1 - c0) + self.picked_cells.len();
                    return Some(format!("{} cells", group(cells as u64)));
                }
                for r in r0..=r1 {
                    for p in c0..=c1 {
                        selected.insert((r, p));
                    }
                }
            }
        }
        for &(r, p) in &self.picked_cells {
            if r <= max_row && p <= max_pos {
                selected.insert((r, p));
            }
        }
        if selected.len() <= 1 {
            return None;
        }
        let distinct_rows: BTreeSet<usize> = selected.iter().map(|&(r, _)| r).collect();
        let mut out = format!(
            "{} cells · {} rows",
            group(selected.len() as u64),
            group(distinct_rows.len() as u64)
        );
        if selected.len() > 200_000 {
            return Some(out);
        }
        let (mut n, mut sum, mut min, mut max) = (0u64, 0.0f64, f64::MAX, f64::MIN);
        for (row, pos) in selected {
            let col = visible[pos];
            let value = model.cell(row, col);
            let numeric = value.is_numeric() || model.columns()[col].class().is_numeric();
            if let Some(v) = value.as_f64().filter(|_| numeric) {
                n += 1;
                sum += v;
                min = min.min(v);
                max = max.max(v);
            }
        }
        if n > 0 {
            out.push_str(&format!(
                " · Sum {} · Avg {} · Min {} · Max {}",
                number(sum),
                number(sum / n as f64),
                number(min),
                number(max)
            ));
        }
        Some(out)
    }
}

fn number(v: f64) -> String {
    if !v.is_finite() {
        return v.to_string();
    }
    let rounded = (v * 10_000.0).round() / 10_000.0;
    let rounded = if rounded == 0.0 { 0.0 } else { rounded };
    let formatted = rounded.to_string();
    let (sign, unsigned) = match formatted.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", formatted.as_str()),
    };
    let (int_part, frac_part) = match unsigned.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (unsigned, None),
    };
    if !int_part.bytes().all(|b| b.is_ascii_digit()) {
        return formatted;
    }
    let grouped = group_digits(int_part);
    match frac_part {
        Some(f) => format!("{sign}{grouped}.{f}"),
        None => format!("{sign}{grouped}"),
    }
}

fn group_digits(digits: &str) -> String {
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push('\u{2009}');
        }
        out.push(c);
    }
    out
}

/// `1234567` -> `1 234 567`.
pub fn group(n: u64) -> String {
    group_digits(&n.to_string())
}

fn cell_font() -> FontId {
    fonts::grid()
}

fn auto_width(model: &dyn GridModel, painter: &Painter, col: usize, sample: usize) -> f32 {
    let column = &model.columns()[col];
    let measure = |text: String, font: FontId| {
        painter
            .layout_no_wrap(text, font, Color32::WHITE)
            .size()
            .x
    };
    // Room for the key icon and sort arrow next to the header text.
    let mut width = measure(column.name.clone(), semibold(TextSize::SM)) + 44.0;
    for row in 0..model.row_count().min(sample) {
        let text = display_text(model.cell(row, col), 60);
        width = width.max(measure(text, cell_font()) + CELL_PAD * 2.0);
        if width >= MAX_AUTO_W {
            break;
        }
    }
    width.clamp(96.0, MAX_AUTO_W).ceil()
}

/// Single-line preview of a value.
pub fn display_text(value: &CellValue, max_chars: usize) -> String {
    match value {
        CellValue::Null => "NULL".into(),
        CellValue::Text(s) => {
            let mut out = String::with_capacity(s.len().min(max_chars * 2));
            let mut chars = s.chars();
            for c in chars.by_ref().take(max_chars) {
                match c {
                    '\n' => out.push('↵'),
                    '\r' => {}
                    '\t' => out.push(' '),
                    other => out.push(other),
                }
            }
            if chars.next().is_some() {
                out.push('…');
            }
            out
        }
        CellValue::Bytes(b) => {
            let head: String = b.iter().take(12).map(|x| format!("{x:02x}")).collect();
            let more = if b.len() > 12 { "…" } else { "" };
            let kind = crate::preview::magic(b).map_or(String::new(), |f| format!("{}  ", f.label));
            format!("{kind}0x{head}{more}  ({} B)", b.len())
        }
        other => other.as_display_string(),
    }
}

/// Turn typed text into a value of the column's type.
pub fn parse_input(input: &str, class: TypeClass) -> CellValue {
    if input == "NULL" {
        return CellValue::Null;
    }
    let trimmed = input.trim();
    match class {
        TypeClass::Int => trimmed.parse().map(CellValue::Int).ok(),
        TypeClass::Float => trimmed.parse().map(CellValue::Float).ok(),
        TypeClass::Bool => match trimmed.to_ascii_lowercase().as_str() {
            "true" | "1" | "t" => Some(CellValue::Bool(true)),
            "false" | "0" | "f" => Some(CellValue::Bool(false)),
            _ => None,
        },
        _ => None,
    }
    .unwrap_or_else(|| CellValue::Text(input.to_string()))
}

struct Layout {
    visible: Vec<usize>,
    /// Left edge of each visible column in content coordinates (without the gutter).
    starts: Vec<f32>,
    total_w: f32,
    gutter_w: f32,
    pinned_count: usize,
    pinned_w: f32,
}

impl Layout {
    fn unpinned_column_at(&self, x: f32) -> Option<usize> {
        if x < self.pinned_w || x >= self.total_w {
            return None;
        }
        let pos = self.starts.partition_point(|&s| s <= x).saturating_sub(1);
        (pos >= self.pinned_count).then_some(pos)
    }

    fn pinned_column_at(&self, x: f32) -> Option<usize> {
        if self.pinned_count == 0 || x < 0.0 || x >= self.pinned_w {
            return None;
        }
        let pos = self.starts[..self.pinned_count]
            .partition_point(|&s| s <= x)
            .saturating_sub(1);
        Some(pos)
    }

    fn cell_x(&self, pos: usize, area_left: f32, data_x: f32) -> f32 {
        if pos < self.pinned_count {
            area_left + self.gutter_w + self.starts[pos]
        } else {
            data_x + self.starts[pos]
        }
    }
}

pub struct Grid<'a> {
    pub id: Id,
    pub model: &'a dyn GridModel,
    pub state: &'a mut GridState,
    /// Filter texts by column name; `None` hides the filter row.
    pub filters: Option<&'a mut HashMap<String, String>>,
    pub options: GridOptions<'a>,
}

impl Grid<'_> {
    /// Fill all remaining space of `ui`.
    pub fn show(mut self, ui: &mut Ui) -> Vec<GridEvent> {
        let p = Palette::of(ui);
        let mut events = Vec::new();
        let parent_clip = ui.clip_rect();
        let mut outer = ui.available_rect_before_wrap();
        if parent_clip.right() > outer.left() {
            outer.max.x = outer.max.x.min(parent_clip.right());
        }
        ui.allocate_rect(outer, Sense::hover());
        ui.painter().rect_filled(outer, 0.0, p.bg);
        if self.model.columns().is_empty() {
            return events;
        }
        self.state.sync(self.model, ui.painter());
        let rows_before = self.state.selection().map(|s| s.0);

        let header_h = NAME_H + if self.filters.is_some() { FILTER_H } else { 0.0 };
        let header = Rect::from_min_size(outer.min, vec2(outer.width(), header_h));
        let body = Rect::from_min_max(pos2(outer.left(), header.bottom()), outer.max);

        let visible = self.state.visible();
        let mut starts = Vec::with_capacity(visible.len());
        let mut total_w = 0.0;
        for &c in &visible {
            starts.push(total_w);
            total_w += self.state.widths[c];
        }
        let pinned_count = visible
            .iter()
            .take_while(|c| self.state.pinned.contains(c))
            .count();
        let pinned_w: f32 = visible[..pinned_count]
            .iter()
            .map(|&c| self.state.widths[c])
            .sum();
        let digits = self
            .model
            .row_label(self.model.row_count().saturating_sub(1))
            .len()
            .max(2);
        let layout = Layout {
            visible,
            starts,
            total_w,
            gutter_w: digits as f32 * 7.5 + 22.0,
            pinned_count,
            pinned_w,
        };

        let rows = self.model.row_count();
        // Space after the last column keeps its resize handle and filter button reachable.
        let content = vec2(
            layout.gutter_w + layout.total_w + 60.0,
            rows as f32 * fonts::row_height() + 8.0,
        );

        let mut scroll = egui::ScrollArea::both()
            .id_salt(self.id.with("scroll"))
            .auto_shrink([false, false])
            .scroll_source(egui::containers::scroll_area::ScrollSource::SCROLL_BAR
                | egui::containers::scroll_area::ScrollSource::MOUSE_WHEEL);
        if std::mem::take(&mut self.state.scroll_reset) {
            scroll = scroll.vertical_scroll_offset(0.0);
        }

        let mut body_ui = ui.new_child(egui::UiBuilder::new().max_rect(body));
        body_ui.set_clip_rect(body.intersect(parent_clip));
        scroll.show_viewport(&mut body_ui, |ui, viewport| {
            ui.set_min_size(content);
            // Screen position of content coordinate (0, 0).
            let origin = ui.max_rect().min;
            self.body(ui, &layout, body, origin, viewport, &mut events);
            self.header(ui, &layout, header, parent_clip, viewport.min.x, &mut events);
        });
        if self.state.find_open {
            self.find_bar(ui, body, &layout, &mut events);
        }
        // Ctrl+A and Escape change the selected rows without moving the cursor.
        if rows_before != self.state.selection().map(|s| s.0) {
            events.push(GridEvent::SelectionChanged);
        }
        events
    }

    fn body(
        &mut self,
        ui: &mut Ui,
        layout: &Layout,
        body: Rect,
        origin: Pos2,
        viewport: Rect,
        events: &mut Vec<GridEvent>,
    ) {
        let p = Palette::of(ui);
        let rows = self.model.row_count();
        let first = (viewport.min.y / fonts::row_height()).floor().max(0.0) as usize;
        let last = ((viewport.max.y / fonts::row_height()).ceil().max(0.0) as usize).min(rows);
        self.state.last_visible_row = last;
        self.state.visible_count = ((viewport.height() / fonts::row_height()) as usize).max(1);

        let id = self.id.with("body");
        let area = body.intersect(ui.clip_rect());
        let response = ui.interact(area, id, Sense::click_and_drag());

        let data_x = origin.x + layout.gutter_w;
        let hit = |pos: Pos2| -> Option<(usize, Option<usize>)> {
            let y = pos.y - origin.y;
            if y < 0.0 {
                return None;
            }
            let row = (y / fonts::row_height()) as usize;
            if row >= rows {
                return None;
            }
            if pos.x < area.left() + layout.gutter_w {
                return Some((row, None));
            }
            if let Some(p) = layout.pinned_column_at(pos.x - (area.left() + layout.gutter_w)) {
                return Some((row, Some(p)));
            }
            layout.unpinned_column_at(pos.x - data_x).map(|c| (row, Some(c)))
        };

        self.mouse(ui, &response, &hit, layout, events);
        if ui.memory(|m| m.has_focus(id)) && self.state.editing.is_none() {
            self.keyboard(ui, layout, events);
        }

        let painter = ui.painter().with_clip_rect(area);
        let selection = self.state.selection();
        let cursor = self.state.cursor;
        let hovered_row = response
            .hover_pos()
            .and_then(hit)
            .map(|(r, _)| r);
        let find_q = (self.state.find_open && !self.state.find_query.is_empty())
            .then(|| self.state.find_query.to_lowercase());
        let first_col = if layout.pinned_count < layout.visible.len() {
            layout
                .unpinned_column_at((viewport.min.x - layout.gutter_w).max(layout.pinned_w))
                .unwrap_or(layout.pinned_count)
        } else {
            layout.visible.len()
        };
        let unpinned_area = if layout.pinned_count > 0 {
            Rect::from_min_max(
                pos2(area.left() + layout.gutter_w + layout.pinned_w, area.top()),
                area.max,
            )
        } else {
            area
        };
        let unpinned_painter = painter.with_clip_rect(unpinned_area);

        for row in first..last {
            let y = origin.y + row as f32 * fonts::row_height();
            let row_rect = Rect::from_min_size(pos2(area.left(), y), vec2(area.width(), fonts::row_height()));
            let selected_row = selection.is_some_and(|((a, b), _)| row >= a && row <= b)
                || self.state.picked_cells.range((row, 0)..=(row, usize::MAX)).next().is_some();
            let fill = if selected_row {
                Some(p.selected.gamma_multiply(0.45))
            } else if hovered_row == Some(row) {
                Some(p.hover.gamma_multiply(0.55))
            } else if row % 2 == 1 && fonts::striped_rows() {
                Some(p.row_alt)
            } else {
                None
            };
            if let Some(fill) = fill {
                let width = (data_x + layout.total_w - area.left()).min(area.width());
                unpinned_painter.rect_filled(
                    Rect::from_min_size(row_rect.min, vec2(width.max(0.0), fonts::row_height())),
                    0.0,
                    fill,
                );
            }

            for pos in first_col..layout.visible.len() {
                let col = layout.visible[pos];
                let x = data_x + layout.starts[pos];
                if x > area.right() {
                    break;
                }
                let rect = Rect::from_min_size(pos2(x, y), vec2(self.state.widths[col], fonts::row_height()));
                self.paint_cell(
                    &unpinned_painter,
                    rect,
                    row,
                    pos,
                    col,
                    find_q.as_deref(),
                    p,
                );
            }
            unpinned_painter.hline(
                area.left()..=(data_x + layout.total_w).min(area.right()),
                y + fonts::row_height() - 0.5,
                Stroke::new(1.0, p.border.gamma_multiply(0.55)),
            );
        }

        // Column separators down to the last row (unpinned).
        let rows_bottom = (origin.y + rows as f32 * fonts::row_height()).min(area.bottom());
        for pos in first_col..layout.visible.len() {
            let col = layout.visible[pos];
            let x = data_x + layout.starts[pos] + self.state.widths[col] - 0.5;
            if x > area.right() {
                break;
            }
            unpinned_painter.vline(
                x,
                area.top()..=rows_bottom,
                Stroke::new(1.0, p.border.gamma_multiply(0.7)),
            );
        }

        // Sticky pinned columns (if any).
        if layout.pinned_count > 0 {
            let pinned_right = (area.left() + layout.gutter_w + layout.pinned_w).min(area.right());
            let pinned_area = Rect::from_min_max(
                pos2(area.left() + layout.gutter_w, area.top()),
                pos2(pinned_right, area.bottom()),
            );
            let pinned_painter = painter.with_clip_rect(pinned_area);
            for row in first..last {
                let y = origin.y + row as f32 * fonts::row_height();
                let selected_row = selection.is_some_and(|((a, b), _)| row >= a && row <= b)
                    || self.state.picked_cells.range((row, 0)..=(row, usize::MAX)).next().is_some();
                let bg_rect = Rect::from_min_size(
                    pos2(area.left() + layout.gutter_w, y),
                    vec2(layout.pinned_w, fonts::row_height()),
                );
                pinned_painter.rect_filled(bg_rect, 0.0, p.bg);
                let fill = if selected_row {
                    Some(p.selected.gamma_multiply(0.45))
                } else if hovered_row == Some(row) {
                    Some(p.hover.gamma_multiply(0.55))
                } else if row % 2 == 1 && fonts::striped_rows() {
                    Some(p.row_alt)
                } else {
                    None
                };
                if let Some(fill) = fill {
                    pinned_painter.rect_filled(bg_rect, 0.0, fill);
                }
                for pos in 0..layout.pinned_count {
                    let col = layout.visible[pos];
                    let x = area.left() + layout.gutter_w + layout.starts[pos];
                    let rect = Rect::from_min_size(pos2(x, y), vec2(self.state.widths[col], fonts::row_height()));
                    self.paint_cell(&pinned_painter, rect, row, pos, col, find_q.as_deref(), p);
                }
                pinned_painter.hline(
                    pinned_area.x_range(),
                    y + fonts::row_height() - 0.5,
                    Stroke::new(1.0, p.border.gamma_multiply(0.55)),
                );
            }
            for pos in 0..layout.pinned_count {
                let col = layout.visible[pos];
                let x = area.left() + layout.gutter_w + layout.starts[pos] + self.state.widths[col] - 0.5;
                pinned_painter.vline(
                    x,
                    area.top()..=rows_bottom,
                    Stroke::new(1.0, p.border.gamma_multiply(0.7)),
                );
            }
            painter.vline(
                pinned_right - 0.5,
                area.y_range(),
                Stroke::new(1.5, p.border),
            );
        }

        // Cursor outline.
        if let Some((row, pos)) = cursor
            && row >= first
            && row < last
            && pos < layout.visible.len()
        {
            let col = layout.visible[pos];
            let x = layout.cell_x(pos, area.left(), data_x);
            let rect = Rect::from_min_size(
                pos2(x, origin.y + row as f32 * fonts::row_height()),
                vec2(self.state.widths[col] - 1.0, fonts::row_height() - 1.0),
            );
            let strong = ui.memory(|m| m.has_focus(id)) || self.state.editing.is_some();
            let color = if strong { p.accent } else { p.text_dim };
            let clip_painter = if pos < layout.pinned_count {
                &painter
            } else {
                &unpinned_painter
            };
            clip_painter.rect_stroke(rect, 2.0, Stroke::new(1.5, color), StrokeKind::Inside);
        }

        self.autofill_handle(ui, &painter, layout, area, origin, &hit, events);

        // Sticky row numbers.
        let gutter = Rect::from_min_size(area.min, vec2(layout.gutter_w, area.height()));
        painter.rect_filled(gutter, 0.0, p.panel_bg);
        for row in first..last {
            let y = origin.y + row as f32 * fonts::row_height();
            let selected = selection.is_some_and(|((a, b), _)| row >= a && row <= b)
                || self.state.picked_cells.range((row, 0)..=(row, usize::MAX)).next().is_some();
            if selected {
                painter.rect_filled(
                    Rect::from_min_size(pos2(area.left(), y), vec2(layout.gutter_w, fonts::row_height())),
                    0.0,
                    p.selected,
                );
            }
            let mark = layout
                .visible
                .first()
                .map_or(Mark::None, |&c| self.model.mark(row, c));
            let strip = match mark {
                Mark::Inserted => Some(p.added),
                Mark::Deleted => Some(p.deleted),
                _ => None,
            };
            if let Some(color) = strip {
                painter.rect_filled(
                    Rect::from_min_size(pos2(area.left(), y), vec2(3.0, fonts::row_height())),
                    0.0,
                    color,
                );
            }
            painter.text(
                pos2(area.left() + layout.gutter_w - 8.0, y + fonts::row_height() * 0.5),
                Align2::RIGHT_CENTER,
                self.model.row_label(row),
                FontId::monospace(TextSize::XS),
                if selected { p.text } else { p.text_dim },
            );
        }
        painter.vline(gutter.right() - 0.5, area.y_range(), Stroke::new(1.0, p.border));

        self.editor(ui, layout, area.left(), pos2(data_x, origin.y), area, events);

        if let Some(col) = self.state.reveal.take()
            && let Some(pos) = layout.visible.iter().position(|&c| c == col)
        {
            if pos >= layout.pinned_count {
                let rect = Rect::from_min_size(
                    pos2(
                        data_x + layout.starts[pos] - layout.gutter_w - layout.pinned_w,
                        area.center().y,
                    ),
                    vec2(self.state.widths[col] + layout.gutter_w + layout.pinned_w, 1.0),
                );
                ui.scroll_to_rect(rect, None);
            }
        }

        if self.state.scroll_to_cursor {
            self.state.scroll_to_cursor = false;
            if let Some((row, pos)) = self.state.cursor
                && pos < layout.visible.len()
            {
                let col = layout.visible[pos];
                let rect = if pos < layout.pinned_count {
                    Rect::from_min_size(
                        pos2(area.left() + layout.gutter_w + layout.starts[pos], origin.y + row as f32 * fonts::row_height()),
                        vec2(self.state.widths[col], fonts::row_height()),
                    )
                } else {
                    // Extend to the left by the gutter + pinned columns so the cell is not hidden under them.
                    Rect::from_min_size(
                        pos2(
                            data_x + layout.starts[pos] - layout.gutter_w - layout.pinned_w,
                            origin.y + row as f32 * fonts::row_height(),
                        ),
                        vec2(self.state.widths[col] + layout.gutter_w + layout.pinned_w, fonts::row_height()),
                    )
                };
                ui.scroll_to_rect(rect, None);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_cell(
        &self,
        painter: &Painter,
        rect: Rect,
        row: usize,
        pos: usize,
        col: usize,
        find_q: Option<&str>,
        p: Palette,
    ) {
        let in_selection = self.state.is_selected(row, pos);
        let mark = self.model.mark(row, col);
        match mark {
            Mark::Modified => {
                painter.rect_filled(rect, 0.0, p.modified.gamma_multiply(0.18));
            }
            Mark::Inserted => {
                painter.rect_filled(rect, 0.0, p.added.gamma_multiply(0.14));
            }
            Mark::Deleted => {
                painter.rect_filled(rect, 0.0, p.deleted.gamma_multiply(0.16));
            }
            Mark::None => {}
        }
        if in_selection || self.state.is_picked(col) {
            painter.rect_filled(rect, 0.0, p.accent.gamma_multiply(0.12));
        }
        if let Some(q) = find_q
            && display_text(self.model.cell(row, col), 256)
                .to_lowercase()
                .contains(q)
        {
            if self.state.find_current == Some((row, col)) {
                painter.rect_filled(rect, 0.0, p.modified.gamma_multiply(0.42));
                painter.rect_stroke(rect, 0.0, Stroke::new(1.5, p.modified), StrokeKind::Inside);
            } else {
                painter.rect_filled(rect, 0.0, p.modified.gamma_multiply(0.20));
            }
        }
        self.paint_value(painter, rect, row, col, mark, p);
    }

    #[allow(clippy::too_many_arguments)]
    fn autofill_handle(
        &mut self,
        ui: &mut Ui,
        painter: &Painter,
        layout: &Layout,
        area: Rect,
        origin: Pos2,
        hit: &dyn Fn(Pos2) -> Option<(usize, Option<usize>)>,
        events: &mut Vec<GridEvent>,
    ) {
        if !self.options.editable || self.state.editing.is_some() {
            self.state.autofill_drag = None;
            return;
        }
        let rows = self.model.row_count();
        let Some(((r0, r1), (c0, c1))) = self.state.selection() else {
            self.state.autofill_drag = None;
            return;
        };
        if rows == 0 || layout.visible.is_empty() {
            return;
        }
        let r1 = r1.min(rows - 1);
        let c1 = c1.min(layout.visible.len() - 1);
        let data_x = origin.x + layout.gutter_w;
        let col_right = layout.cell_x(c1, area.left(), data_x) + self.state.widths[layout.visible[c1]];
        let row_bottom = origin.y + (r1 + 1) as f32 * fonts::row_height();
        let p = Palette::of(ui);

        let visible_horizontally = c1 < layout.pinned_count
            || col_right >= area.left() + layout.gutter_w + layout.pinned_w;
        if visible_horizontally && area.expand(4.0).contains(pos2(col_right, row_bottom)) {
            let handle_rect = Rect::from_center_size(pos2(col_right - 1.0, row_bottom - 1.0), vec2(6.0, 6.0));
            let resp = ui.interact(
                handle_rect.expand(3.0),
                self.id.with("autofill_handle"),
                Sense::drag(),
            );
            if resp.hovered() || resp.dragged() {
                ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
            }
            painter.rect_filled(handle_rect, 0.0, p.accent);
            painter.rect_stroke(handle_rect, 0.0, Stroke::new(1.0, p.bg), StrokeKind::Outside);
            if resp.drag_started() {
                self.state.autofill_drag = Some(((r0, c0, r1, c1), (r0, c0, r1, c1)));
            }
        }

        if let Some((source, mut target)) = self.state.autofill_drag {
            if ui.input(|i| i.pointer.primary_down()) {
                ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
                if let Some(at) = ui.input(|i| i.pointer.interact_pos())
                    && let Some((hr, Some(hp))) = hit(at)
                {
                    let (sr0, sc0, sr1, sc1) = source;
                    let dr = if hr < sr0 {
                        sr0 - hr
                    } else if hr > sr1 {
                        hr - sr1
                    } else {
                        0
                    };
                    let dc = if hp < sc0 {
                        sc0 - hp
                    } else if hp > sc1 {
                        hp - sc1
                    } else {
                        0
                    };
                    target = if dr >= dc {
                        (sr0.min(hr), sc0, sr1.max(hr), sc1)
                    } else {
                        (sr0, sc0.min(hp), sr1, sc1.max(hp))
                    };
                    self.state.autofill_drag = Some((source, target));
                }
                let (tr0, tc0, tr1, tc1) = target;
                let left = layout.cell_x(tc0, area.left(), data_x);
                let right = layout.cell_x(tc1, area.left(), data_x)
                    + self.state.widths[layout.visible[tc1]];
                let target_rect = Rect::from_min_max(
                    pos2(left, origin.y + tr0 as f32 * fonts::row_height()),
                    pos2(right, origin.y + (tr1 + 1) as f32 * fonts::row_height()),
                );
                painter.rect_filled(target_rect, 0.0, p.accent.gamma_multiply(0.10));
                painter.rect_stroke(
                    target_rect,
                    0.0,
                    Stroke::new(1.5, p.accent),
                    StrokeKind::Inside,
                );
            } else {
                self.state.autofill_drag = None;
                if target != source {
                    self.state.anchor = Some((target.0, target.1));
                    self.state.cursor = Some((target.2, target.3));
                    events.push(GridEvent::Autofill { source, target });
                    events.push(GridEvent::SelectionChanged);
                }
            }
        }
    }

    fn paint_value(
        &self,
        painter: &Painter,
        rect: Rect,
        row: usize,
        col: usize,
        mark: Mark,
        p: Palette,
    ) {
        let value = self.model.cell(row, col);
        let class = self.model.columns()[col].class();
        let max_chars = (rect.width() / 5.0) as usize + 4;
        let text = display_text(value, max_chars);
        let color = match value {
            CellValue::Null => p.text_dim.gamma_multiply(0.8),
            CellValue::Bool(true) => p.added,
            CellValue::Bool(false) => p.deleted,
            CellValue::Bytes(_) => p.text_dim,
            _ => p.text,
        };
        let color = if mark == Mark::Deleted { p.text_dim } else { color };
        let right = value.is_numeric() || (class.is_numeric() && !value.is_null());
        let mut job = egui::text::LayoutJob::simple_singleline(text, cell_font(), color);
        if value.is_null() {
            job.sections[0].format.italics = true;
        }
        if mark == Mark::Deleted {
            job.sections[0].format.strikethrough = Stroke::new(1.0, p.deleted);
        }
        let galley = painter.layout_job(job);
        let width = galley.size().x;
        let x = if right && width < rect.width() - CELL_PAD * 2.0 {
            rect.right() - CELL_PAD - width
        } else {
            rect.left() + CELL_PAD
        };
        let clip = rect.shrink2(vec2(4.0, 0.0)).intersect(painter.clip_rect());
        painter
            .with_clip_rect(clip)
            .galley(pos2(x, rect.center().y - galley.size().y * 0.5), galley, color);
    }

    fn mouse(
        &mut self,
        ui: &mut Ui,
        response: &Response,
        hit: &dyn Fn(Pos2) -> Option<(usize, Option<usize>)>,
        layout: &Layout,
        events: &mut Vec<GridEvent>,
    ) {
        let last_pos = layout.visible.len().saturating_sub(1);
        let (shift, cmd, pressed, down, pointer) = ui.input(|i| {
            (
                i.modifiers.shift,
                i.modifiers.command,
                i.pointer.primary_pressed(),
                i.pointer.primary_down(),
                i.pointer.interact_pos(),
            )
        });
        let before = self.state.cursor;

        if pressed
            && response.contains_pointer()
            && self.state.autofill_drag.is_none()
            && let Some((row, pos)) = pointer.and_then(hit)
        {
            response.request_focus();
            self.state.clear_picks();
            if cmd {
                match pos {
                    Some(pos) => {
                        if !self.state.picked_cells.remove(&(row, pos)) {
                            self.state.picked_cells.insert((row, pos));
                        }
                        if self.state.cursor.is_none() {
                            self.state.anchor = Some((row, pos));
                            self.state.cursor = Some((row, pos));
                            self.state.row_selected = false;
                        }
                    }
                    None => {
                        let all_picked = (0..layout.visible.len())
                            .all(|p| self.state.picked_cells.contains(&(row, p)));
                        for p in 0..layout.visible.len() {
                            if all_picked {
                                self.state.picked_cells.remove(&(row, p));
                            } else {
                                self.state.picked_cells.insert((row, p));
                            }
                        }
                    }
                }
                events.push(GridEvent::SelectionChanged);
            } else {
                self.state.clear_picked_cells();
                match pos {
                    Some(pos) => {
                        if !(shift && self.state.anchor.is_some()) {
                            self.state.anchor = Some((row, pos));
                        }
                        self.state.cursor = Some((row, pos));
                        self.state.row_selected = false;
                    }
                    None => {
                        // Row header selects whole rows.
                        let start = match self.state.anchor {
                            Some((r, _)) if shift => r,
                            _ => row,
                        };
                        self.state.anchor = Some((start, last_pos));
                        self.state.cursor = Some((row, 0));
                        self.state.row_selected = true;
                    }
                }
            }
        } else if down
            && response.dragged()
            && self.state.autofill_drag.is_none()
            && let Some(at) = pointer
        {
            // Drag to extend the selection, auto-scrolling at the edges.
            if let Some((row, Some(pos))) = hit(at) {
                self.state.cursor = Some((row, pos));
            }
            let area = response.rect;
            let edge = 24.0;
            let mut delta = Vec2::ZERO;
            if at.y > area.bottom() - edge {
                delta.y = -12.0;
            } else if at.y < area.top() + edge {
                delta.y = 12.0;
            }
            if at.x > area.right() - edge {
                delta.x = -12.0;
            } else if at.x < area.left() + edge {
                delta.x = 12.0;
            }
            if delta != Vec2::ZERO {
                ui.scroll_with_delta(delta);
                ui.ctx().request_repaint();
            }
        }

        if response.double_clicked()
            && let Some((row, Some(pos))) = response.interact_pointer_pos().and_then(hit)
        {
            let col = layout.visible[pos];
            if self.options.editable && self.model.editable_column(col) {
                self.start_editing(row, col, None, events);
            } else {
                events.push(GridEvent::OpenInspector);
            }
        }

        if response.secondary_clicked()
            && let Some((row, hit_pos)) = response.interact_pointer_pos().and_then(hit)
        {
            let pos = hit_pos.unwrap_or(0);
            let inside = self.state.is_selected(row, pos);
            if !inside {
                self.state.clear_picked_cells();
                match hit_pos {
                    Some(p) => {
                        self.state.anchor = Some((row, p));
                        self.state.cursor = Some((row, p));
                        self.state.row_selected = false;
                    }
                    None => {
                        self.state.anchor = Some((row, last_pos));
                        self.state.cursor = Some((row, 0));
                        self.state.row_selected = true;
                    }
                }
            }
            self.state.context = Some((row, pos));
            self.state.set_value_input = layout
                .visible
                .get(pos)
                .map(|&col| match self.model.cell(row, col) {
                    CellValue::Null => String::new(),
                    other => other.as_display_string(),
                })
                .unwrap_or_default();
            response.request_focus();
        }
        if before != self.state.cursor {
            events.push(GridEvent::SelectionChanged);
        }

        if let Some((row, pos)) = self.state.context
            && row < self.model.row_count()
            && pos < layout.visible.len()
        {
            response.context_menu(|ui| self.cell_menu(ui, layout, row, pos, events));
        }
    }

    fn selected_rows(&self) -> Vec<usize> {
        let mut rows = BTreeSet::new();
        let max_row = self.model.row_count().saturating_sub(1);
        if self.model.row_count() > 0 {
            if let Some(((a, b), _)) = self.state.selection() {
                for r in a..=b.min(max_row) {
                    rows.insert(r);
                }
            }
            for &(r, _) in &self.state.picked_cells {
                if r <= max_row {
                    rows.insert(r);
                }
            }
        }
        rows.into_iter().collect()
    }

    fn selected_cells(&self, layout: &Layout) -> Vec<(usize, usize)> {
        let mut cells = BTreeSet::new();
        let max_row = self.model.row_count().saturating_sub(1);
        let max_pos = layout.visible.len().saturating_sub(1);
        if self.model.row_count() > 0 && !layout.visible.is_empty() {
            if let Some(((r0, r1), (c0, c1))) = self.state.selection() {
                for r in r0..=r1.min(max_row) {
                    for p in c0..=c1.min(max_pos) {
                        cells.insert((r, layout.visible[p]));
                    }
                }
            }
            for &(r, p) in &self.state.picked_cells {
                if r <= max_row && p <= max_pos {
                    cells.insert((r, layout.visible[p]));
                }
            }
        }
        cells.into_iter().collect()
    }

    /// Text of the selection (values only for one cell, else in `format`).
    fn selection_text(&self, layout: &Layout, format: ExportFormat) -> String {
        let rows = self.model.row_count();
        if rows == 0 || layout.visible.is_empty() {
            return String::new();
        }
        if self.state.picked_cells.is_empty() {
            let Some(((r0, r1), (c0, c1))) = self.state.selection() else {
                return String::new();
            };
            let r1 = r1.min(rows - 1);
            let c1 = c1.min(layout.visible.len() - 1);
            let cols = &layout.visible[c0.min(c1)..=c1];
            if r0 == r1 && cols.len() == 1 && format == ExportFormat::Tsv {
                let value = self.model.cell(r0, cols[0]);
                return if value.is_null() {
                    String::new()
                } else {
                    value.as_display_string()
                };
            }
            let data: Vec<Vec<CellValue>> = (r0..=r1)
                .map(|r| cols.iter().map(|&c| self.model.cell(r, c).clone()).collect())
                .collect();
            let columns: Vec<ColumnInfo> =
                cols.iter().map(|&c| self.model.columns()[c].clone()).collect();
            let all: Vec<usize> = (0..columns.len()).collect();
            return export(
                format,
                self.options.kind.unwrap_or(DbKind::Sqlite),
                self.options.table_name,
                &columns,
                &all,
                data.iter().map(Vec::as_slice),
            );
        }

        let mut row_set = BTreeSet::new();
        let mut pos_set = BTreeSet::new();
        let mut cell_set = BTreeSet::new();
        if let Some(((r0, r1), (c0, c1))) = self.state.selection() {
            let r1 = r1.min(rows - 1);
            let c1 = c1.min(layout.visible.len() - 1);
            for r in r0..=r1 {
                row_set.insert(r);
                for p in c0..=c1 {
                    pos_set.insert(p);
                    cell_set.insert((r, p));
                }
            }
        }
        for &(r, p) in &self.state.picked_cells {
            if r < rows && p < layout.visible.len() {
                row_set.insert(r);
                pos_set.insert(p);
                cell_set.insert((r, p));
            }
        }
        if cell_set.is_empty() {
            return String::new();
        }
        if cell_set.len() == 1 && format == ExportFormat::Tsv {
            let &(r, p) = cell_set.iter().next().unwrap();
            let value = self.model.cell(r, layout.visible[p]);
            return if value.is_null() {
                String::new()
            } else {
                value.as_display_string()
            };
        }
        let cols: Vec<usize> = pos_set.iter().map(|&p| layout.visible[p]).collect();
        let data: Vec<Vec<CellValue>> = row_set
            .iter()
            .map(|&r| {
                pos_set
                    .iter()
                    .map(|&p| {
                        if cell_set.contains(&(r, p)) {
                            self.model.cell(r, layout.visible[p]).clone()
                        } else {
                            CellValue::Null
                        }
                    })
                    .collect()
            })
            .collect();
        let columns: Vec<ColumnInfo> = cols.iter().map(|&c| self.model.columns()[c].clone()).collect();
        let all: Vec<usize> = (0..columns.len()).collect();
        export(
            format,
            self.options.kind.unwrap_or(DbKind::Sqlite),
            self.options.table_name,
            &columns,
            &all,
            data.iter().map(Vec::as_slice),
        )
    }

    fn cell_menu(
        &mut self,
        ui: &mut Ui,
        layout: &Layout,
        row: usize,
        pos: usize,
        events: &mut Vec<GridEvent>,
    ) {
        ui.set_min_width(220.0);
        let col = layout.visible[pos];
        let column = self.model.columns()[col].clone();
        let value = self.model.cell(row, col).clone();

        if ui.button("Copy                                   Ctrl+C").clicked() {
            let text = self.selection_text(layout, ExportFormat::Tsv);
            ui.ctx().copy_text(text);
            ui.close();
        }
        ui.menu_button("Copy as", |ui| {
            for format in ExportFormat::ALL {
                if ui.button(format.label()).clicked() {
                    let text = self.selection_text(layout, format);
                    ui.ctx().copy_text(text);
                    ui.close();
                }
            }
        });
        if ui.button("Copy column name").clicked() {
            ui.ctx().copy_text(column.name.clone());
            ui.close();
        }
        if ui.button("View value                              F3").clicked() {
            events.push(GridEvent::OpenInspector);
            ui.close();
        }
        if ui.button("Find in grid                            Ctrl+F").clicked() {
            self.state.find_open = true;
            self.state.find_focus = true;
            ui.close();
        }

        if let Some(filters) = self.filters.as_deref_mut() {
            ui.separator();
            let text = value.as_display_string();
            let quoted = format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""));
            let choices: Vec<(&str, String)> = if value.is_null() {
                vec![("Filter: is NULL", "NULL".into()), ("Filter: is not NULL", "NOT NULL".into())]
            } else {
                vec![
                    ("Filter by this value", format!("={quoted}")),
                    ("Exclude this value", format!("!={quoted}")),
                ]
            };
            for (label, expr) in choices {
                if ui.button(label).clicked() {
                    filters.insert(column.name.clone(), expr);
                    events.push(GridEvent::FilterSubmit);
                    ui.close();
                }
            }
        }

        if self.options.fk_columns.contains(&column.name) && !value.is_null() {
            ui.separator();
            if ui.button("Open referenced row").clicked() {
                events.push(GridEvent::FollowReference { row, col });
                ui.close();
            }
        }

        if self.options.editable {
            ui.separator();
            if ui.button("Edit cell                                    F2").clicked() {
                self.start_editing(row, col, None, events);
                ui.close();
            }
            if ui.button("Set NULL                                  Del").clicked() {
                self.set_selection(layout, CellValue::Null, events);
                ui.close();
            }
            ui.menu_button("Set value", |ui| {
                ui.set_width(220.0);
                let input = widgets::clearable_text_edit(
                    ui,
                    &mut self.state.set_value_input,
                    Some(f32::INFINITY),
                    |te| te.hint_text("Value"),
                );
                let enter = input.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                ui.add_space(crate::theme::Space::XS);
                let apply = ui
                    .horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            widgets::primary_button(ui, Some(Icon::Check), "Apply").clicked()
                        })
                        .inner
                    })
                    .inner;
                if enter || apply {
                    let text = self.state.set_value_input.clone();
                    self.set_selection_text(layout, &text, events);
                    ui.close();
                }
            });
            if ui.button("Insert row                                 Ins").clicked() {
                events.push(GridEvent::InsertRow);
                ui.close();
            }
            if ui.button("Duplicate row").clicked() {
                events.push(GridEvent::DuplicateRow { row });
                ui.close();
            }
            let rows = self.selected_rows();
            let label = if rows.len() > 1 {
                format!("Delete {} rows                  Ctrl+Del", rows.len())
            } else {
                "Delete row                        Ctrl+Del".to_string()
            };
            if ui.button(RichText::new(label).color(Palette::of(ui).deleted)).clicked() {
                events.push(GridEvent::DeleteRows { rows });
                ui.close();
            }
            if ui.button("Revert changes").clicked() {
                let cells = self.selected_cells(layout);
                events.push(GridEvent::RevertCells { cells });
                ui.close();
            }
            ui.separator();
            if ui
                .add_enabled(
                    self.options.can_undo,
                    egui::Button::new("Undo                                    Ctrl+Z"),
                )
                .clicked()
            {
                events.push(GridEvent::Undo);
                ui.close();
            }
            if ui
                .add_enabled(
                    self.options.can_redo,
                    egui::Button::new("Redo                                    Ctrl+Y"),
                )
                .clicked()
            {
                events.push(GridEvent::Redo);
                ui.close();
            }
        }
    }

    fn set_selection(&self, layout: &Layout, value: CellValue, events: &mut Vec<GridEvent>) {
        for (row, col) in self.selected_cells(layout) {
            if !self.model.editable_column(col) {
                continue;
            }
            events.push(GridEvent::Edit {
                row,
                col,
                value: value.clone(),
            });
        }
    }

    fn set_selection_text(&self, layout: &Layout, text: &str, events: &mut Vec<GridEvent>) {
        let columns = self.model.columns();
        for (row, col) in self.selected_cells(layout) {
            if !self.model.editable_column(col) {
                continue;
            }
            events.push(GridEvent::Edit {
                row,
                col,
                value: parse_input(text, columns[col].class()),
            });
        }
    }

    fn start_editing(
        &mut self,
        row: usize,
        col: usize,
        initial: Option<String>,
        events: &mut Vec<GridEvent>,
    ) {
        if !self.model.editable_column(col) {
            return;
        }
        if initial.is_none() && self.model.cell(row, col).as_display_string().contains('\n') {
            events.push(GridEvent::OpenInspector);
            return;
        }
        let buffer = initial.unwrap_or_else(|| match self.model.cell(row, col) {
            CellValue::Null => String::new(),
            other => other.as_display_string(),
        });
        self.state.editing = Some(Editing {
            row,
            col,
            buffer,
            fresh: true,
        });
    }

    fn keyboard(&mut self, ui: &mut Ui, layout: &Layout, events: &mut Vec<GridEvent>) {
        let rows = self.model.row_count();
        if rows == 0 || layout.visible.is_empty() {
            return;
        }
        let id = self.id.with("body");
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                id,
                egui::EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: true,
                },
            );
        });
        let last_row = rows - 1;
        let last_col = layout.visible.len() - 1;
        let page = self.state.visible_count.saturating_sub(1).max(1);
        let (row, pos) = self.state.cursor.unwrap_or((0, 0));
        let (mut row, mut pos) = (row.min(last_row), pos.min(last_col));
        let mut moved = false;
        let mut extend = false;

        let no_mods = ui.input(|i| {
            !i.modifiers.shift && !i.modifiers.ctrl && !i.modifiers.alt && !i.modifiers.command
        });
        if row == 0
            && self.filters.is_some()
            && no_mods
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowUp))
        {
            let col = layout.visible[pos];
            ui.memory_mut(|m| m.request_focus(self.id.with(("filter_input", col))));
            return;
        }

        let moves = [
            Key::ArrowUp,
            Key::ArrowDown,
            Key::ArrowLeft,
            Key::ArrowRight,
            Key::PageUp,
            Key::PageDown,
            Key::Home,
            Key::End,
        ];
        ui.input_mut(|i| {
            for key in moves {
                for (modifiers, shift, ctrl) in [
                    (Modifiers::COMMAND | Modifiers::SHIFT, true, true),
                    (Modifiers::COMMAND, false, true),
                    (Modifiers::SHIFT, true, false),
                    (Modifiers::NONE, false, false),
                ] {
                    // `consume_key` ignores extra Shift/Alt, so test the strictest combination first.
                    if i.consume_key(modifiers, key) {
                        match key {
                            Key::ArrowUp => row = if ctrl { 0 } else { row.saturating_sub(1) },
                            Key::ArrowDown => {
                                row = if ctrl { last_row } else { (row + 1).min(last_row) }
                            }
                            Key::ArrowLeft => pos = if ctrl { 0 } else { pos.saturating_sub(1) },
                            Key::ArrowRight => {
                                pos = if ctrl { last_col } else { (pos + 1).min(last_col) }
                            }
                            Key::PageUp => row = row.saturating_sub(page),
                            Key::PageDown => row = (row + page).min(last_row),
                            Key::Home => {
                                pos = 0;
                                if ctrl {
                                    row = 0;
                                }
                            }
                            Key::End => {
                                pos = last_col;
                                if ctrl {
                                    row = last_row;
                                }
                            }
                            _ => {}
                        }
                        moved = true;
                        extend = shift;
                        break;
                    }
                }
            }
            if i.consume_key(Modifiers::SHIFT, Key::Tab) {
                (row, pos) = step_tab(row, pos, last_row, last_col, true);
                moved = true;
            } else if i.consume_key(Modifiers::NONE, Key::Tab) {
                (row, pos) = step_tab(row, pos, last_row, last_col, false);
                moved = true;
            }
        });

        if moved {
            if !extend {
                self.state.anchor = Some((row, pos));
                self.state.row_selected = false;
            }
            self.state.clear_picked_cells();
            self.state.cursor = Some((row, pos));
            self.state.scroll_to_cursor = true;
            events.push(GridEvent::SelectionChanged);
        }

        let col = layout.visible[pos];
        let mut copy = false;
        let mut typed: Option<String> = None;
        let mut pasted: Option<String> = None;
        ui.input(|i| {
            for event in &i.events {
                match event {
                    Event::Copy => copy = true,
                    Event::Text(t) => typed = Some(t.clone()),
                    Event::Paste(t) => pasted = Some(t.clone()),
                    _ => {}
                }
            }
        });
        if copy {
            let text = self.selection_text(layout, ExportFormat::Tsv);
            ui.ctx().copy_text(text);
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F)) {
            self.state.find_open = !self.state.find_open;
            if self.state.find_open {
                self.state.find_focus = true;
            } else {
                ui.memory_mut(|m| m.request_focus(id));
            }
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::A)) {
            self.state.anchor = Some((0, 0));
            self.state.cursor = Some((last_row, last_col));
            self.state.row_selected = true;
            self.state.clear_picked_cells();
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            self.state.anchor = self.state.cursor;
            self.state.row_selected = false;
            self.state.clear_picks();
            self.state.clear_picked_cells();
        }
        if self.state.cursor.is_none() {
            return;
        }
        if !self.options.editable {
            if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                events.push(GridEvent::OpenInspector);
            }
            return;
        }
        let edit_key = ui.input_mut(|i| {
            i.consume_key(Modifiers::NONE, Key::Enter) || i.consume_key(Modifiers::NONE, Key::F2)
        });
        if edit_key {
            self.start_editing(row, col, None, events);
        } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Insert)) {
            events.push(GridEvent::InsertRow);
        } else if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Num0)) {
            self.set_selection(layout, CellValue::Null, events);
        } else if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::U)) {
            let cells = self.selected_cells(layout);
            events.push(GridEvent::RevertCells { cells });
        } else if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::C)) {
            for r in self.selected_rows() {
                events.push(GridEvent::DuplicateRow { row: r });
            }
        } else if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z))
            || ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Y))
        {
            events.push(GridEvent::Redo);
        } else if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Z)) {
            events.push(GridEvent::Undo);
        } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Backspace)) {
            self.start_editing(row, col, Some(String::new()), events);
        } else if self.model.columns()[col].class() == TypeClass::Bool
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Space))
        {
            let next = match self.model.cell(row, col) {
                CellValue::Bool(true) => CellValue::Bool(false),
                _ => CellValue::Bool(true),
            };
            events.push(GridEvent::Edit {
                row,
                col,
                value: next,
            });
        } else if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Delete)) {
            events.push(GridEvent::DeleteRows {
                rows: self.selected_rows(),
            });
        } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Delete)) {
            let whole_row = self.state.row_selected
                || self
                    .state
                    .selection()
                    .is_some_and(|(_, (c0, c1))| c0 == 0 && c1 >= last_col && last_col > 0);
            if whole_row {
                events.push(GridEvent::DeleteRows {
                    rows: self.selected_rows(),
                });
            } else {
                self.set_selection(layout, CellValue::Null, events);
            }
        } else if let Some(text) = typed {
            // Typing replaces the value, like a spreadsheet.
            self.start_editing(row, col, Some(text), events);
        } else if let Some(text) = pasted {
            self.paste(layout, &text, events);
        }
    }

    /// Paste tab separated text starting at the top-left of the selection.
    fn paste(&self, layout: &Layout, text: &str, events: &mut Vec<GridEvent>) {
        let Some(((r0, _), (c0, _))) = self.state.selection() else {
            return;
        };
        let lines: Vec<&str> = text.trim_end_matches(['\r', '\n']).split('\n').collect();
        let single = lines.len() == 1 && !lines[0].contains('\t');
        let columns = self.model.columns();
        if single {
            let value = lines[0].trim_end_matches('\r');
            for (row, col) in self.selected_cells(layout) {
                events.push(GridEvent::Edit {
                    row,
                    col,
                    value: parse_input(value, columns[col].class()),
                });
            }
            return;
        }
        let mut extra_rows: Vec<Vec<(usize, CellValue)>> = Vec::new();
        for (dr, line) in lines.iter().enumerate() {
            let row = r0 + dr;
            let mut row_vals = Vec::new();
            for (dc, field) in line.trim_end_matches('\r').split('\t').enumerate() {
                let Some(&col) = layout.visible.get(c0 + dc) else {
                    break;
                };
                let value = parse_input(field, columns[col].class());
                if row < self.model.row_count() {
                    events.push(GridEvent::Edit { row, col, value });
                } else {
                    row_vals.push((col, value));
                }
            }
            if row >= self.model.row_count() && !row_vals.is_empty() {
                extra_rows.push(row_vals);
            }
        }
        if !extra_rows.is_empty() {
            events.push(GridEvent::InsertRowsWithValues { rows: extra_rows });
        }
    }

    fn editor(
        &mut self,
        ui: &mut Ui,
        layout: &Layout,
        area_left: f32,
        data_origin: Pos2,
        area: Rect,
        events: &mut Vec<GridEvent>,
    ) {
        let p = Palette::of(ui);
        let id = self.id.with("editor");
        let Some(editing) = self.state.editing.as_mut() else {
            return;
        };
        let Some(pos) = layout.visible.iter().position(|&c| c == editing.col) else {
            self.state.editing = None;
            return;
        };
        if editing.row >= self.model.row_count() {
            self.state.editing = None;
            return;
        }
        let x = layout.cell_x(pos, area_left, data_origin.x);
        let rect = Rect::from_min_size(
            pos2(x, data_origin.y + editing.row as f32 * fonts::row_height()),
            vec2(self.state.widths[editing.col].max(120.0), fonts::row_height()),
        );
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect));
        child.set_clip_rect(area);
        child.painter().rect_filled(rect, 2.0, p.bg);
        child
            .painter()
            .rect_stroke(rect, 2.0, Stroke::new(1.5, p.accent), StrokeKind::Inside);
        let (escape, enter, tab, shift) = child.input(|i| {
            (
                i.key_pressed(Key::Escape),
                i.key_pressed(Key::Enter),
                i.key_pressed(Key::Tab),
                i.modifiers.shift,
            )
        });
        let response = child.put(
            rect.shrink2(vec2(2.0, 1.0)),
            egui::TextEdit::singleline(&mut editing.buffer)
                .id(id)
                .font(cell_font())
                .frame(egui::Frame::NONE)
                .margin(egui::Margin::symmetric(6, 2))
                .align(egui::Align2::LEFT_CENTER),
        );
        if editing.fresh {
            editing.fresh = false;
            response.request_focus();
            child.scroll_to_rect(rect, None);
            return;
        }
        if escape {
            self.state.editing = None;
            ui.memory_mut(|m| m.request_focus(self.id.with("body")));
        } else if response.lost_focus() || enter || tab {
            let (row, col) = (editing.row, editing.col);
            let original = self.model.cell(row, col);
            let class = self.model.columns()[col].class();
            let unchanged = match original {
                CellValue::Null => editing.buffer.is_empty(),
                other => other.as_display_string() == editing.buffer,
            };
            if !unchanged {
                // Numbers typed into an untyped column stay numbers.
                let value = match original {
                    CellValue::Int(_) => parse_input(&editing.buffer, TypeClass::Int),
                    CellValue::Float(_) => parse_input(&editing.buffer, TypeClass::Float),
                    CellValue::Bool(_) => parse_input(&editing.buffer, TypeClass::Bool),
                    _ => parse_input(&editing.buffer, class),
                };
                events.push(GridEvent::Edit { row, col, value });
            }
            self.state.editing = None;
            if enter || tab {
                let last_row = self.model.row_count().saturating_sub(1);
                let last_col = layout.visible.len().saturating_sub(1);
                let (next_row, next_pos) = if tab {
                    step_tab(row, pos, last_row, last_col, shift)
                } else {
                    ((row + 1).min(last_row), pos)
                };
                self.state.select(next_row, next_pos);
                self.state.clear_picked_cells();
                ui.memory_mut(|m| m.request_focus(self.id.with("body")));
                events.push(GridEvent::SelectionChanged);
            }
        }
    }

    fn header(
        &mut self,
        ui: &mut Ui,
        layout: &Layout,
        header: Rect,
        parent_clip: Rect,
        offset_x: f32,
        events: &mut Vec<GridEvent>,
    ) {
        let p = Palette::of(ui);
        let clip = header.intersect(parent_clip);
        let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(header));
        ui.set_clip_rect(clip);
        let painter = ui.painter().clone();
        painter.rect_filled(header, 0.0, p.panel_bg);

        let data_x = header.left() + layout.gutter_w - offset_x;
        let columns_clip = Rect::from_min_max(
            pos2(header.left() + layout.gutter_w, header.top()),
            header.max,
        )
        .intersect(clip);
        let unpinned_clip = if layout.pinned_count > 0 {
            Rect::from_min_max(
                pos2(header.left() + layout.gutter_w + layout.pinned_w, header.top()),
                header.max,
            )
            .intersect(clip)
        } else {
            columns_clip
        };
        let mut drop_at: Option<(usize, f32)> = None;
        let pointer = ui.input(|i| i.pointer.latest_pos());
        let columns = self.model.columns().to_vec();

        ui.set_clip_rect(unpinned_clip);
        for pos in layout.pinned_count..layout.visible.len() {
            let col = layout.visible[pos];
            let x = data_x + layout.starts[pos];
            self.paint_header_col(
                &mut ui,
                &painter,
                layout,
                header,
                unpinned_clip,
                pos,
                col,
                x,
                &columns,
                pointer,
                &mut drop_at,
                false,
                events,
            );
        }

        if layout.pinned_count > 0 {
            let pinned_clip = Rect::from_min_max(
                pos2(header.left() + layout.gutter_w, header.top()),
                pos2(
                    (header.left() + layout.gutter_w + layout.pinned_w).min(header.right()),
                    header.bottom(),
                ),
            )
            .intersect(clip);
            ui.set_clip_rect(pinned_clip);
            for pos in 0..layout.pinned_count {
                let col = layout.visible[pos];
                let x = header.left() + layout.gutter_w + layout.starts[pos];
                self.paint_header_col(
                    &mut ui,
                    &painter,
                    layout,
                    header,
                    pinned_clip,
                    pos,
                    col,
                    x,
                    &columns,
                    pointer,
                    &mut drop_at,
                    true,
                    events,
                );
            }
            painter.with_clip_rect(clip).vline(
                pinned_clip.right() - 0.5,
                header.y_range(),
                Stroke::new(1.5, p.border),
            );
        }

        // Corner: select all.
        ui.set_clip_rect(clip);
        let corner = Rect::from_min_size(header.min, vec2(layout.gutter_w, header.height()));
        let corner_resp = ui
            .interact(corner.intersect(clip), self.id.with("corner"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        if corner_resp.clicked() && self.model.row_count() > 0 && !layout.visible.is_empty() {
            let last_row = self.model.row_count() - 1;
            let last_col = layout.visible.len() - 1;
            self.state.anchor = Some((0, 0));
            self.state.cursor = Some((last_row, last_col));
            self.state.row_selected = true;
            self.state.clear_picked_cells();
            ui.memory_mut(|m| m.request_focus(self.id.with("body")));
            events.push(GridEvent::SelectionChanged);
        }
        painter.rect_filled(corner, 0.0, p.panel_bg);
        painter.text(
            pos2(corner.right() - 8.0, header.top() + NAME_H * 0.5),
            Align2::RIGHT_CENTER,
            "#",
            semibold(TextSize::SM),
            p.text_dim,
        );
        if self.filters.is_some() {
            let icon = Rect::from_center_size(
                pos2(corner.right() - 13.0, header.top() + NAME_H + FILTER_H * 0.5),
                vec2(12.0, 12.0),
            );
            paint_icon(&painter, icon, Icon::Filter, p.text_dim);
        }
        painter.vline(corner.right() - 0.5, header.y_range(), Stroke::new(1.0, p.border));
        painter.hline(header.x_range(), header.bottom() - 0.5, Stroke::new(1.0, p.border));

        // Column drag in progress.
        if let Some(drag) = self.state.drag_col {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            if let Some((_, x)) = drop_at {
                painter
                    .with_clip_rect(columns_clip)
                    .vline(x, header.y_range(), Stroke::new(3.0, p.accent));
            }
            let moving = self.state.targets(drag, &layout.visible);
            if let (Some(at), Some(column)) = (pointer, columns.get(drag)) {
                let label = match moving.len() {
                    0 | 1 => column.name.clone(),
                    n => format!("{}  +{}", column.name, n - 1),
                };
                egui::Area::new(self.id.with("drag-ghost"))
                    .order(egui::Order::Tooltip)
                    .interactable(false)
                    .fixed_pos(at + vec2(14.0, 10.0))
                    .show(ui.ctx(), |ui| {
                        egui::Frame::new()
                            .fill(p.raised)
                            .stroke(Stroke::new(1.0, p.accent))
                            .corner_radius(Radius::MD)
                            .inner_margin(egui::Margin::symmetric(10, 5))
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(label)
                                            .font(semibold(TextSize::SM))
                                            .color(p.text),
                                    )
                                    .wrap_mode(egui::TextWrapMode::Extend),
                                );
                            });
                    });
            }
            // Auto-scroll while dragging near the edges.
            if let Some(at) = pointer {
                if at.x > header.right() - 40.0 {
                    ui.scroll_with_delta(vec2(-14.0, 0.0));
                    ui.ctx().request_repaint();
                } else if at.x < columns_clip.left() + 40.0 {
                    ui.scroll_with_delta(vec2(14.0, 0.0));
                    ui.ctx().request_repaint();
                }
            }
            if ui.input(|i| !i.pointer.primary_down()) {
                if let Some((before, _)) = drop_at {
                    self.state
                        .move_columns(&moving, layout.visible.get(before).copied());
                }
                self.state.drag_col = None;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_header_col(
        &mut self,
        ui: &mut Ui,
        painter: &Painter,
        layout: &Layout,
        header: Rect,
        columns_clip: Rect,
        pos: usize,
        col: usize,
        x: f32,
        columns: &[ColumnInfo],
        pointer: Option<Pos2>,
        drop_at: &mut Option<(usize, f32)>,
        opaque_bg: bool,
        events: &mut Vec<GridEvent>,
    ) {
        let p = Palette::of(ui);
        let w = self.state.widths[col];
        // Drop target: the gap nearest to the pointer.
        if self.state.drag_col.is_some()
            && let Some(at) = pointer
        {
            if at.x >= x && at.x < x + w * 0.5 {
                *drop_at = Some((pos, x));
            } else if at.x >= x + w * 0.5 && at.x < x + w {
                *drop_at = Some((pos + 1, x + w));
            }
        }
        if x + w < header.left() || x > header.right() {
            return;
        }
        if opaque_bg {
            painter.with_clip_rect(columns_clip).rect_filled(
                Rect::from_min_size(pos2(x, header.top()), vec2(w, header.height())),
                0.0,
                p.panel_bg,
            );
        }
        let column = &columns[col];
        let name_rect = Rect::from_min_size(pos2(x, header.top()), vec2(w, NAME_H));

        let response = ui.interact(
            name_rect.intersect(columns_clip),
            self.id.with(("head", col)),
            Sense::click_and_drag(),
        );
        let sort = self
            .options
            .sorts
            .iter()
            .enumerate()
            .find(|(_, s)| s.column == column.name);
        if self.state.is_picked(col) {
            painter
                .with_clip_rect(columns_clip)
                .rect_filled(name_rect, 0.0, p.selected);
        } else if response.hovered() && self.state.drag_col.is_none() {
            painter
                .with_clip_rect(columns_clip)
                .rect_filled(name_rect, 0.0, p.hover);
        }

        let cell_painter = painter.with_clip_rect(name_rect.shrink(2.0).intersect(columns_clip));
        let mut text_x = x + CELL_PAD;
        let cy = name_rect.center().y;
        let is_key = self.options.key_columns.contains(&column.name);
        let is_fk = self.options.fk_columns.contains(&column.name);
        if is_key || is_fk {
            let icon = Rect::from_center_size(pos2(text_x + 5.0, cy), vec2(12.0, 12.0));
            let (icon_kind, color) = if is_key {
                (Icon::Key, p.modified)
            } else {
                (Icon::Link, p.accent)
            };
            paint_icon(&cell_painter, icon, icon_kind, color);
            text_x += 16.0;
        }
        let name_color = if sort.is_some() { p.accent } else { p.text };
        let galley = cell_painter.layout_no_wrap(
            column.name.clone(),
            semibold(TextSize::SM),
            name_color,
        );
        let name_w = galley.size().x;
        cell_painter.galley(pos2(text_x, cy - galley.size().y * 0.5), galley, name_color);
        let mut after = text_x + name_w + 6.0;
        if let Some((index, spec)) = sort {
            let icon = match spec.dir {
                SortDir::Asc => Icon::ArrowUp,
                SortDir::Desc => Icon::ArrowDown,
            };
            let rect = Rect::from_center_size(pos2(after + 4.0, cy), vec2(12.0, 12.0));
            paint_icon(&cell_painter, rect, icon, p.accent);
            after += 12.0;
            if self.options.sorts.len() > 1 {
                cell_painter.text(
                    pos2(after, cy),
                    Align2::LEFT_CENTER,
                    (index + 1).to_string(),
                    FontId::proportional(TextSize::XS),
                    p.accent,
                );
                after += 10.0;
            }
        }
        if !column.data_type.is_empty() {
            let ty = cell_painter.layout_no_wrap(
                column.data_type.to_lowercase(),
                FontId::proportional(TextSize::XS - 1.0),
                p.text_dim,
            );
            if after + ty.size().x + 8.0 < x + w {
                let at = pos2(x + w - CELL_PAD + 2.0 - ty.size().x, cy - ty.size().y * 0.5);
                cell_painter.galley(at, ty, p.text_dim);
            }
        }

        if response.clicked() {
            let m = ui.input(|i| i.modifiers);
            // Focus the grid so that Escape clears the column selection.
            ui.memory_mut(|mem| mem.request_focus(self.id.with("body")));
            if m.command || m.shift {
                self.state.pick(col, m.command, m.shift, &layout.visible);
            } else {
                self.state.clear_picks();
                self.state.pick_anchor = Some(col);
                events.push(GridEvent::Sort { col, additive: m.alt });
            }
        }
        if response.drag_started_by(egui::PointerButton::Primary) {
            if !self.state.is_picked(col) {
                self.state.clear_picks();
            }
            self.state.drag_col = Some(col);
        }
        if response.secondary_clicked() && !self.state.is_picked(col) {
            self.state.clear_picks();
        }
        let response = response.on_hover_cursor(if self.state.drag_col.is_some() {
            CursorIcon::Grabbing
        } else {
            CursorIcon::PointingHand
        });
        response.context_menu(|ui| self.header_menu(ui, layout, col, events));
        if self.state.drag_col.is_none() {
            let hint = format!(
                "{}  {}{}\nClick: sort · Alt+click: add sort · Ctrl/Shift+click: select · Drag: move",
                column.name,
                column.data_type,
                if column.nullable { "" } else { " · NOT NULL" }
            );
            response.on_hover_text(hint);
        }

        if self.filters.is_some() {
            let rect = Rect::from_min_size(pos2(x, header.top() + NAME_H), vec2(w, FILTER_H));
            self.filter_cell(ui, rect, columns_clip, pos, col, column, events);
        }

        painter.with_clip_rect(columns_clip).vline(
            x + w - 0.5,
            header.y_range(),
            Stroke::new(1.0, p.border),
        );

        // Resize handle on the right edge; double-click fits the content.
        let handle = Rect::from_min_size(
            pos2(x + w - 4.0, header.top()),
            vec2(8.0, NAME_H),
        )
        .intersect(columns_clip);
        let resize = ui.interact(handle, self.id.with(("resize", col)), Sense::click_and_drag());
        if resize.hovered() || resize.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
            painter.with_clip_rect(columns_clip).vline(
                x + w - 1.0,
                header.y_range(),
                Stroke::new(2.0, p.accent),
            );
        }
        if resize.double_clicked() {
            self.state.widths[col] = auto_width(self.model, painter, col, 2000);
        } else if resize.dragged() {
            self.state.widths[col] = (w + resize.drag_delta().x).clamp(MIN_COL_W, 2000.0);
        }
    }

    fn header_menu(&mut self, ui: &mut Ui, layout: &Layout, col: usize, events: &mut Vec<GridEvent>) {
        ui.set_min_width(200.0);
        for (label, dir) in [
            ("Sort ascending", Some(SortDir::Asc)),
            ("Sort descending", Some(SortDir::Desc)),
            ("Remove sorting", None),
        ] {
            if ui.button(label).clicked() {
                events.push(GridEvent::SortSet { col, dir });
                ui.close();
            }
        }
        ui.separator();
        let columns = self.model.columns();
        let targets = self.state.targets(col, &layout.visible);
        let many = targets.len() > 1;
        let copy = if many { "Copy column names" } else { "Copy column name" };
        if ui.button(copy).clicked() {
            let names: Vec<&str> = targets.iter().map(|&c| columns[c].name.as_str()).collect();
            ui.ctx().copy_text(names.join(", "));
            ui.close();
        }
        let hide = if many {
            format!("Hide {} columns", targets.len())
        } else {
            "Hide column".to_string()
        };
        if ui.button(hide).clicked() {
            self.state.set_hidden(&targets, true);
            ui.close();
        }
        let only = if many {
            format!("Show only these {} columns", targets.len())
        } else {
            "Show only this column".to_string()
        };
        if ui.button(only).clicked() {
            let others: Vec<usize> = layout
                .visible
                .iter()
                .copied()
                .filter(|c| !targets.contains(c))
                .collect();
            self.state.set_hidden(&others, true);
            ui.close();
        }
        let hidden: Vec<usize> = self
            .state
            .ordered()
            .iter()
            .copied()
            .filter(|c| !layout.visible.contains(c))
            .collect();
        if !hidden.is_empty() {
            ui.menu_button("Show column", |ui| {
                egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                    for &c in &hidden {
                        if ui.button(columns[c].name.as_str()).clicked() {
                            self.state.set_hidden(&[c], false);
                            ui.close();
                        }
                    }
                });
            });
        }
        if ui.button("Show all columns").clicked() {
            self.state.hidden.iter_mut().for_each(|h| *h = false);
            ui.close();
        }
        ui.separator();
        if self.state.pinned.contains(&col) {
            if ui.button("Unpin column").clicked() {
                self.state.pinned.remove(&col);
                ui.close();
            }
        } else if ui.button("Pin column").clicked() {
            self.state.pinned.insert(col);
            ui.close();
        }
        if !self.state.pinned.is_empty() && ui.button("Unpin all columns").clicked() {
            self.state.pinned.clear();
            ui.close();
        }
        ui.separator();
        if ui.button("Fit all columns").clicked() {
            self.state.auto_sized_with_rows = false;
            ui.close();
        }
        if ui.button("Reset layout").clicked() {
            self.state.reset_layout();
            ui.close();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn filter_cell(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        clip: Rect,
        pos: usize,
        col: usize,
        column: &ColumnInfo,
        events: &mut Vec<GridEvent>,
    ) {
        let p = Palette::of(ui);
        let edit_id = self.id.with(("filter_input", col));
        let Some(filters) = self.filters.as_deref_mut() else {
            return;
        };
        let text = filters.entry(column.name.clone()).or_default();
        let active = !text.trim().is_empty();
        let validation_err = if active {
            nightdb_core::filter::validate_filter(text, column.class()).err()
        } else {
            None
        };
        let invalid = validation_err.is_some();

        let frame = Rect::from_min_max(
            pos2(rect.left() + 4.0, rect.top() + 2.0),
            pos2(rect.right() - 28.0, rect.bottom() - 6.0),
        );
        let button = Rect::from_min_size(pos2(rect.right() - 26.0, frame.top()), vec2(22.0, frame.height()));

        let focused = ui.memory(|m| m.has_focus(edit_id));
        if focused && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown)) {
            if self.model.row_count() > 0 {
                self.state.select(0, pos);
                self.state.row_selected = false;
                self.state.clear_picked_cells();
                events.push(GridEvent::SelectionChanged);
            }
            ui.memory_mut(|m| m.request_focus(self.id.with("body")));
        }
        let stroke = if invalid {
            Stroke::new(1.5, p.deleted)
        } else if active {
            Stroke::new(1.5, FILTER_ACTIVE)
        } else if focused {
            Stroke::new(1.0, p.accent)
        } else {
            Stroke::new(1.0, p.border)
        };
        let fill = if invalid { p.diff_removed_bg } else { p.bg };
        let painter = ui.painter().with_clip_rect(clip);
        painter.rect(frame, Radius::SM, fill, stroke, StrokeKind::Inside);

        let mut inner = frame.shrink2(vec2(2.0, 1.0)).translate(vec2(0.0, -1.5));
        if active {
            inner.max.x -= 18.0;
        }
        let mut response = ui.put(
            inner,
            egui::TextEdit::singleline(text)
                .id(edit_id)
                .font(FontId::proportional(TextSize::SM))
                .frame(egui::Frame::NONE)
                .margin(egui::Margin::symmetric(5, 0))
                .min_size(vec2(0.0, inner.height()))
                .hint_text("Filter")
                .align(egui::Align2::LEFT_CENTER),
        );
        if let Some(err) = &validation_err {
            response = response.on_hover_text(err);
        }
        if response.lost_focus() && !invalid {
            events.push(GridEvent::FilterSubmit);
        }
        if active {
            let clear = Rect::from_center_size(pos2(frame.right() - 10.0, frame.center().y), vec2(16.0, 16.0));
            let r = ui
                .interact(clear.intersect(clip), self.id.with(("clear", col)), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            paint_icon(&painter, clear, Icon::Close, if r.hovered() { p.text } else { p.text_dim });
            if r.clicked() {
                text.clear();
                events.push(GridEvent::FilterSubmit);
            }
        }

        let menu = ui
            .interact(button.intersect(clip), self.id.with(("menu", col)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text("Filter operators");
        if menu.hovered() || egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&menu)) {
            painter.rect_filled(button, Radius::SM, p.hover);
        }
        paint_icon(
            &painter,
            button,
            Icon::ChevronDown,
            if invalid {
                p.deleted
            } else if active {
                FILTER_ACTIVE
            } else {
                p.text_dim
            },
        );

        if menu.clicked() {
            self.state.value_input.clear();
        }
        let value_input = &mut self.state.value_input;
        // Anchored to the clicked button, so it always opens where the user clicked.
        egui::Popup::menu(&menu)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                if let Some(expr) = widgets::filter_menu(ui, &column.name, column.class(), value_input)
                {
                    *text = expr;
                    events.push(GridEvent::FilterSubmit);
                    ui.close();
                }
            });
    }

    fn find_bar(
        &mut self,
        ui: &mut Ui,
        body: Rect,
        layout: &Layout,
        events: &mut Vec<GridEvent>,
    ) {
        let p = Palette::of(ui);
        let bar_w = 320.0_f32.min(body.width() - 16.0).max(160.0);
        let bar_pos = pos2(
            (body.right() - bar_w - 16.0).max(body.left() + 8.0),
            (body.bottom() - 44.0).max(body.top() + 8.0),
        );
        let mut step_dir: Option<isize> = None;
        let mut close = false;

        let q_lower = self.state.find_query.to_lowercase();
        let mut matches: Vec<(usize, usize)> = Vec::new();
        if !q_lower.is_empty() {
            for r in 0..self.model.row_count() {
                for (pos, &col) in layout.visible.iter().enumerate() {
                    if display_text(self.model.cell(r, col), 256)
                        .to_lowercase()
                        .contains(&q_lower)
                    {
                        matches.push((r, pos));
                    }
                }
            }
        }
        let current_idx = self.state.find_current.and_then(|(cr, cc)| {
            matches
                .iter()
                .position(|&(r, pos)| r == cr && layout.visible[pos] == cc)
        });

        egui::Area::new(self.id.with("find_bar"))
            .order(egui::Order::Foreground)
            .fixed_pos(bar_pos)
            .show(ui.ctx(), |ui| {
                egui::Frame::new()
                    .fill(p.raised)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(Radius::MD)
                    .inner_margin(egui::Margin::symmetric(8, 5))
                    .show(ui, |ui| {
                        ui.set_width(bar_w - 16.0);
                        ui.horizontal(|ui| {
                            let input_id = self.id.with("find_input");
                            let resp = widgets::clearable_text_edit(
                                ui,
                                &mut self.state.find_query,
                                Some(140.0),
                                |te| te.id(input_id).hint_text("Find in grid…"),
                            );
                            if std::mem::take(&mut self.state.find_focus) {
                                resp.request_focus();
                            }
                            if ui.input_mut(|i| {
                                i.consume_key(Modifiers::COMMAND, Key::F)
                                    || i.consume_key(Modifiers::NONE, Key::Escape)
                            }) {
                                close = true;
                            } else if ui.input_mut(|i| {
                                i.consume_key(Modifiers::SHIFT, Key::Enter)
                                    || i.consume_key(Modifiers::SHIFT, Key::F3)
                            }) {
                                step_dir = Some(-1);
                            } else if ui.input_mut(|i| {
                                i.consume_key(Modifiers::NONE, Key::Enter)
                                    || i.consume_key(Modifiers::NONE, Key::F3)
                            }) {
                                step_dir = Some(1);
                            }

                            let count_label = if q_lower.is_empty() {
                                String::new()
                            } else if let Some(idx) = current_idx {
                                format!("{}/{}", idx + 1, matches.len())
                            } else {
                                format!("{} matches", matches.len())
                            };
                            if !count_label.is_empty() {
                                ui.label(
                                    RichText::new(count_label)
                                        .font(FontId::proportional(TextSize::XS))
                                        .color(p.text_dim),
                                );
                            }
                            if widgets::icon_button_bordered(
                                ui,
                                Icon::ChevronUp,
                                "Previous (Shift+F3)",
                                20.0,
                            )
                            .clicked()
                            {
                                step_dir = Some(-1);
                            }
                            if widgets::icon_button_bordered(
                                ui,
                                Icon::ChevronDown,
                                "Next (F3)",
                                20.0,
                            )
                            .clicked()
                            {
                                step_dir = Some(1);
                            }
                            if widgets::icon_button(ui, Icon::Close, "Close (Esc)").clicked() {
                                close = true;
                            }
                        });
                    });
            });

        if close {
            self.state.find_open = false;
            self.state.find_current = None;
            ui.memory_mut(|m| m.request_focus(self.id.with("body")));
        } else if let Some(dir) = step_dir
            && !matches.is_empty()
        {
            let next_idx = match current_idx {
                Some(idx) => {
                    if dir > 0 {
                        (idx + 1) % matches.len()
                    } else {
                        (idx + matches.len() - 1) % matches.len()
                    }
                }
                None => {
                    if dir > 0 {
                        0
                    } else {
                        matches.len() - 1
                    }
                }
            };
            let (r, pos) = matches[next_idx];
            self.state.find_current = Some((r, layout.visible[pos]));
            self.state.select(r, pos);
            self.state.clear_picked_cells();
            events.push(GridEvent::SelectionChanged);
        }
    }
}

fn step_tab(
    row: usize,
    pos: usize,
    last_row: usize,
    last_col: usize,
    backwards: bool,
) -> (usize, usize) {
    if backwards {
        if pos > 0 {
            (row, pos - 1)
        } else if row > 0 {
            (row - 1, last_col)
        } else {
            (0, 0)
        }
    } else if pos < last_col {
        (row, pos + 1)
    } else if row < last_row {
        (row + 1, 0)
    } else {
        (last_row, last_col)
    }
}

#[cfg(test)]
mod tests {
    use super::GridState;

    fn state() -> GridState {
        GridState {
            order: (0..5).collect(),
            hidden: vec![false; 5],
            ..Default::default()
        }
    }

    #[test]
    fn ctrl_toggles_and_shift_selects_a_range() {
        let mut s = state();
        let list = s.visible();
        s.pick(1, true, false, &list);
        s.pick(3, true, false, &list);
        assert_eq!(s.targets(1, &list), [1, 3]);
        s.pick(1, false, true, &list);
        assert_eq!(s.targets(2, &list), [1, 2, 3]);
        s.pick(2, true, false, &list);
        assert_eq!(s.targets(1, &list), [1, 3]);
        // A column outside the selection acts alone.
        assert_eq!(s.targets(4, &list), [4]);
    }

    #[test]
    fn moves_a_selection_as_one_block() {
        let mut s = state();
        s.move_columns(&[1, 3], Some(0));
        assert_eq!(s.ordered(), [1, 3, 0, 2, 4]);
        s.move_columns(&[1, 3], None);
        assert_eq!(s.ordered(), [0, 2, 4, 1, 3]);
        // Dropped onto one of the moved columns: stays in front of what follows.
        s.move_columns(&[2, 1], Some(2));
        assert_eq!(s.ordered(), [0, 2, 1, 4, 3]);
    }

    #[test]
    fn hiding_keeps_one_column_visible() {
        let mut s = state();
        s.set_hidden(&[0, 1, 2, 3, 4], true);
        assert_eq!(s.visible(), [0]);
        s.set_hidden(&[2, 4], false);
        assert_eq!(s.visible(), [0, 2, 4]);
    }

    #[test]
    fn tab_wrapping_steps_across_rows() {
        use super::step_tab;
        assert_eq!(step_tab(0, 0, 2, 3, false), (0, 1));
        assert_eq!(step_tab(0, 3, 2, 3, false), (1, 0));
        assert_eq!(step_tab(2, 3, 2, 3, false), (2, 3));
        assert_eq!(step_tab(1, 0, 2, 3, true), (0, 3));
        assert_eq!(step_tab(0, 0, 2, 3, true), (0, 0));
    }

    #[test]
    fn picked_cells_and_pinned_columns() {
        let mut s = state();
        s.select(0, 0);
        s.picked_cells.insert((2, 3));
        assert!(s.is_selected(0, 0));
        assert!(s.is_selected(2, 3));
        assert!(!s.is_selected(1, 1));
        s.clear_picked_cells();
        assert!(!s.is_selected(2, 3));

        s.pinned.insert(3);
        s.pinned.insert(1);
        assert_eq!(s.visible(), [1, 3, 0, 2, 4]);
    }

    #[test]
    fn formats_numbers_with_thin_space_thousands_separators() {
        use super::{group, number};
        assert_eq!(group(0), "0");
        assert_eq!(group(21_017_066), "21\u{2009}017\u{2009}066");
        assert_eq!(number(705_353_460.0), "705\u{2009}353\u{2009}460");
        assert_eq!(number(47_023_564.0), "47\u{2009}023\u{2009}564");
        assert_eq!(number(-12_345.6789), "-12\u{2009}345.6789");
        assert_eq!(number(-0.00001), "0");
        assert_eq!(number(999.5), "999.5");
    }
}
