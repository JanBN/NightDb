//! Workspace tabs bar (ported from RustGit): pinning, tab colors, drag-and-drop reordering,
//! context menu actions, reopen closed tabs, keyboard shortcuts, and tab overflow menu.
use std::collections::{HashMap, HashSet};

use nightdb_core::driver::quote_table;
use nightdb_core::model::{ConnectionConfig, DbKind};

use crate::fonts::semibold;
use crate::settings::ConnectionGroupMeta;
use crate::state::{SessionKey, WorkspaceTab};
use crate::theme::{Palette, Radius, Space, TabColor, TextSize, effective_connection_color};
use crate::widgets::{
    Icon, Pointer as _, paint_icon, paint_list_icon, paint_pin_icon, paint_split_icon, tab_strip,
};
use egui::{
    Align, Color32, CornerRadius, CursorIcon, FontId, Key, Modifiers, Order, Rect, Sense, Stroke,
    pos2, vec2,
};

const MAX_CLOSED_TABS: usize = 20;
const TEXT_NUDGE_Y: f32 = 1.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum TabGroupSide {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy)]
pub struct RenderedTabInfo {
    pub id: u64,
    pub idx: usize,
    pub pinned: bool,
    pub rect: Rect,
}

enum TabAction {
    Select(u64),
    KeepOpen(u64),
    Close(u64),
    TogglePin(u64),
    SetColor(u64, TabColor),
    CloseOthers(u64),
    CloseLeft(u64),
    CloseRight(u64),
    CloseUnpinned,
    ReopenClosed,
    MoveBy(u64, isize),
    Duplicate(u64),
    SplitRight(u64),
    MoveToSide(u64, TabGroupSide),
    DuplicateToSide(u64, TabGroupSide),
    MergeSplit,
    CopyTitle(String),
    CopySelectSql(String),
    NewQuery,
    SelectDb(SessionKey),
    ToggleGroupCollapse(SessionKey),
    CloseGroup(SessionKey),
    CloseOtherGroups(SessionKey),
}

pub struct TabBarContext<'a> {
    pub connections: &'a [ConnectionConfig],
    pub group_meta: &'a HashMap<String, ConnectionGroupMeta>,
    pub selected_db: Option<&'a SessionKey>,
    pub show_only_tabs_from_selected_db: bool,
    pub show_server_name_in_tab_group: bool,
    pub pane_side: TabGroupSide,
    pub is_split: bool,
    pub is_focused: bool,
}

pub struct TabBarOutput {
    pub new_query: bool,
    pub duplicate_tab: Option<u64>,
    pub select_db: Option<SessionKey>,
    pub split_tab_right: Option<u64>,
    pub duplicate_to_side: Option<(u64, TabGroupSide)>,
    pub move_to_side: Option<(u64, TabGroupSide)>,
    pub merge_split: bool,
    pub tab_bar_rect: Rect,
    pub rendered_tabs: Vec<RenderedTabInfo>,
}

impl Default for TabBarOutput {
    fn default() -> Self {
        Self {
            new_query: false,
            duplicate_tab: None,
            select_db: None,
            split_tab_right: None,
            duplicate_to_side: None,
            move_to_side: None,
            merge_split: false,
            tab_bar_rect: Rect::NOTHING,
            rendered_tabs: Vec::new(),
        }
    }
}

/// Returns indices of tabs visible under the current filter mode.
pub fn visible_tab_indices(
    tabs: &[WorkspaceTab],
    selected_db: Option<&SessionKey>,
    only_selected: bool,
) -> Vec<usize> {
    if !only_selected {
        return (0..tabs.len()).collect();
    }
    let Some(sel) = selected_db else {
        return (0..tabs.len()).collect();
    };
    tabs.iter()
        .enumerate()
        .filter(|(_, t)| t.target().is_none_or(|tg| tg.key == *sel))
        .map(|(i, _)| i)
        .collect()
}

struct TabGroup {
    key: SessionKey,
    tab_indices: Vec<usize>,
}

/// Groups tab indices by `SessionKey`, preserving first-appearance order of each DB
/// and placing pinned tabs first within each group.
fn group_tab_indices(tabs: &[WorkspaceTab], indices: &[usize]) -> Vec<TabGroup> {
    let mut groups: Vec<TabGroup> = Vec::new();
    for &idx in indices {
        let key = tabs[idx]
            .target()
            .map(|tg| tg.key.clone())
            .unwrap_or_else(|| SessionKey {
                conn_id: "__mcp__".to_string(),
                database: String::new(),
            });
        if let Some(g) = groups.iter_mut().find(|g| g.key == key) {
            g.tab_indices.push(idx);
        } else {
            groups.push(TabGroup {
                key,
                tab_indices: vec![idx],
            });
        }
    }
    for g in &mut groups {
        g.tab_indices.sort_by_key(|&i| !tabs[i].pinned());
    }
    groups
}

/// Linearly blends `tint` over `base` by `alpha` (`0.0..=1.0`).
pub fn blend_color(base: Color32, tint: Color32, alpha: f32) -> Color32 {
    let a = alpha.clamp(0.0, 1.0);
    let mix = |b: u8, t: u8| -> u8 {
        ((b as f32) * (1.0 - a) + (t as f32) * a).round() as u8
    };
    Color32::from_rgb(mix(base.r(), tint.r()), mix(base.g(), tint.g()), mix(base.b(), tint.b()))
}

/// Picks crisp dark or light foreground text for a colored background.
pub fn contrasting_fg(bg: Color32) -> Color32 {
    let lum = 0.299 * (bg.r() as f32) + 0.587 * (bg.g() as f32) + 0.114 * (bg.b() as f32);
    if lum > 155.0 {
        Color32::from_rgb(20, 24, 30)
    } else {
        Color32::from_rgb(248, 250, 252)
    }
}

fn connection_meta(
    connections: &[ConnectionConfig],
    group_meta: &HashMap<String, ConnectionGroupMeta>,
    key: &SessionKey,
    show_server_name: bool,
) -> (String, Option<Color32>, Option<DbKind>) {
    if key.conn_id == "__mcp__" {
        return ("AI · MCP".to_string(), None, None);
    }
    let conn = connections.iter().find(|c| c.id == key.conn_id);
    let color = conn.and_then(|c| effective_connection_color(c, group_meta));
    let kind = conn.map(|c| c.kind);
    let name = if key.database.is_empty() {
        conn.map(|c| c.name.clone())
            .unwrap_or_else(|| "Connection".to_string())
    } else if show_server_name {
        conn.map(|c| format!("{} · {}", c.name, key.database))
            .unwrap_or_else(|| key.database.clone())
    } else {
        key.database.clone()
    };
    (name, color, kind)
}

pub struct TabManager {
    pub closed_tabs: Vec<WorkspaceTab>,
    pub tab_drag: Option<u64>,
    pub scroll_to_active_tab: bool,
    /// A tab with unsaved changes the user asked to close.
    pub confirm_close: Option<u64>,
    /// Database groups currently collapsed in Chrome-style grouped tab mode.
    pub collapsed_groups: HashSet<SessionKey>,
    /// Whether the main workspace is split into Left and Right tab groups.
    pub split_open: bool,
    /// Fraction of workspace width given to the Left group (`0.2..=0.8`).
    pub split_ratio: f32,
    /// Which tab group currently has focus (its active tab is `NightDbApp::active_tab`).
    pub focused_group: TabGroupSide,
    /// IDs of tabs assigned to the Right group when `split_open` is true.
    pub right_tabs: HashSet<u64>,
    /// Active tab ID of the unfocused group when `split_open` is true.
    pub secondary_active_tab: Option<u64>,
}

impl Default for TabManager {
    fn default() -> Self {
        Self {
            closed_tabs: Vec::new(),
            tab_drag: None,
            scroll_to_active_tab: false,
            confirm_close: None,
            collapsed_groups: HashSet::new(),
            split_open: false,
            split_ratio: 0.5,
            focused_group: TabGroupSide::Left,
            right_tabs: HashSet::new(),
            secondary_active_tab: None,
        }
    }
}

impl TabManager {
    pub fn group_of(&self, id: u64) -> TabGroupSide {
        if self.split_open && self.right_tabs.contains(&id) {
            TabGroupSide::Right
        } else {
            TabGroupSide::Left
        }
    }

    pub fn active_for(&self, side: TabGroupSide, active_tab: Option<u64>) -> Option<u64> {
        if !self.split_open || side == self.focused_group {
            active_tab
        } else {
            self.secondary_active_tab
        }
    }

    pub fn set_active_for(
        &mut self,
        side: TabGroupSide,
        active_tab: &mut Option<u64>,
        id: Option<u64>,
    ) {
        if !self.split_open || side == self.focused_group {
            *active_tab = id;
        } else {
            self.secondary_active_tab = id;
        }
    }

    pub fn focus_group(&mut self, side: TabGroupSide, active_tab: &mut Option<u64>) {
        if self.split_open && self.focused_group != side {
            std::mem::swap(active_tab, &mut self.secondary_active_tab);
            self.focused_group = side;
        }
    }

    /// Keeps `right_tabs`, `split_open`, `focused_group`, `active_tab`, and `secondary_active_tab`
    /// consistent after any tab addition, removal, or move.
    pub fn reconcile_groups(&mut self, tabs: &[WorkspaceTab], active_tab: &mut Option<u64>) {
        let valid_ids: HashSet<u64> = tabs.iter().map(|t| t.id()).collect();
        self.right_tabs.retain(|id| valid_ids.contains(id));

        if !self.split_open {
            self.right_tabs.clear();
            self.focused_group = TabGroupSide::Left;
            self.secondary_active_tab = None;
            if active_tab.is_none_or(|id| !valid_ids.contains(&id)) {
                *active_tab = tabs.first().map(|t| t.id());
            }
            return;
        }

        let left_count = tabs
            .iter()
            .filter(|t| !self.right_tabs.contains(&t.id()))
            .count();
        let right_count = tabs
            .iter()
            .filter(|t| self.right_tabs.contains(&t.id()))
            .count();

        if left_count == 0 || right_count == 0 {
            if left_count == 0 && right_count > 0 && self.focused_group == TabGroupSide::Left {
                std::mem::swap(active_tab, &mut self.secondary_active_tab);
            } else if right_count == 0 && self.focused_group == TabGroupSide::Right {
                std::mem::swap(active_tab, &mut self.secondary_active_tab);
            }
            self.right_tabs.clear();
            self.split_open = false;
            self.focused_group = TabGroupSide::Left;
            self.secondary_active_tab = None;
            if active_tab.is_none_or(|id| !valid_ids.contains(&id)) {
                *active_tab = tabs.first().map(|t| t.id());
            }
            return;
        }

        let focused = self.focused_group;
        let other = match focused {
            TabGroupSide::Left => TabGroupSide::Right,
            TabGroupSide::Right => TabGroupSide::Left,
        };
        if active_tab.is_none_or(|id| !valid_ids.contains(&id) || self.group_of(id) != focused) {
            *active_tab = tabs
                .iter()
                .find(|t| self.group_of(t.id()) == focused)
                .map(|t| t.id());
        }
        if self
            .secondary_active_tab
            .is_none_or(|id| !valid_ids.contains(&id) || self.group_of(id) != other)
        {
            self.secondary_active_tab = tabs
                .iter()
                .find(|t| self.group_of(t.id()) == other)
                .map(|t| t.id());
        }
    }

    pub fn move_tab_to_group(
        &mut self,
        tabs: &mut Vec<WorkspaceTab>,
        active_tab: &mut Option<u64>,
        id: u64,
        target: TabGroupSide,
        insert_at: Option<usize>,
    ) {
        if Self::tab_index(tabs, id).is_none() {
            return;
        }
        if target == TabGroupSide::Right && !self.split_open {
            if tabs.len() <= 1 {
                return;
            }
            self.split_open = true;
            self.right_tabs.insert(id);
            if let Some(t) = tabs.iter_mut().find(|t| t.id() == id) {
                t.set_preview(false);
            }
            if *active_tab == Some(id) {
                *active_tab = tabs
                    .iter()
                    .find(|t| t.id() != id && !self.right_tabs.contains(&t.id()))
                    .map(|t| t.id());
            }
            self.secondary_active_tab = Some(id);
            self.focus_group(TabGroupSide::Right, active_tab);
            if let Some(ins) = insert_at {
                Self::move_tab(tabs, id, ins);
            }
            self.reconcile_groups(tabs, active_tab);
            self.scroll_to_active_tab = true;
            return;
        }

        if self.split_open {
            let src = self.group_of(id);
            if src != target {
                if target == TabGroupSide::Right {
                    self.right_tabs.insert(id);
                } else {
                    self.right_tabs.remove(&id);
                }
                if let Some(t) = tabs.iter_mut().find(|t| t.id() == id) {
                    t.set_preview(false);
                }
                if self.active_for(src, *active_tab) == Some(id) {
                    let fallback = tabs
                        .iter()
                        .find(|t| self.group_of(t.id()) == src)
                        .map(|t| t.id());
                    self.set_active_for(src, active_tab, fallback);
                }
                self.set_active_for(target, active_tab, Some(id));
                self.focus_group(target, active_tab);
            }
            if let Some(ins) = insert_at {
                Self::move_tab(tabs, id, ins);
            }
            self.reconcile_groups(tabs, active_tab);
            self.scroll_to_active_tab = true;
        }
    }

    pub fn merge_split(&mut self, tabs: &[WorkspaceTab], active_tab: &mut Option<u64>) {
        if !self.split_open {
            return;
        }
        self.right_tabs.clear();
        self.split_open = false;
        self.focused_group = TabGroupSide::Left;
        self.secondary_active_tab = None;
        self.reconcile_groups(tabs, active_tab);
        self.scroll_to_active_tab = true;
    }

    pub fn tab_index(tabs: &[WorkspaceTab], id: u64) -> Option<usize> {
        tabs.iter().position(|t| t.id() == id)
    }

    pub fn is_tab_pinned(tabs: &[WorkspaceTab], id: u64) -> bool {
        tabs.iter().find(|t| t.id() == id).is_some_and(|t| t.pinned())
    }

    pub fn pinned_tab_count(tabs: &[WorkspaceTab]) -> usize {
        tabs.iter().filter(|t| t.pinned()).count()
    }

    fn push_closed_tab(&mut self, tab: WorkspaceTab) {
        let id = tab.id();
        self.closed_tabs.retain(|t| t.id() != id);
        self.closed_tabs.push(tab);
        if self.closed_tabs.len() > MAX_CLOSED_TABS {
            let overflow = self.closed_tabs.len() - MAX_CLOSED_TABS;
            self.closed_tabs.drain(0..overflow);
        }
    }

    pub fn reopen_closed_tab(
        &mut self,
        tabs: &mut Vec<WorkspaceTab>,
        active_tab: &mut Option<u64>,
    ) {
        if let Some(tab) = self.closed_tabs.pop() {
            let id = tab.id();
            let boundary = if tab.pinned() {
                Self::pinned_tab_count(tabs)
            } else {
                tabs.len()
            };
            tabs.insert(boundary, tab);
            if self.split_open && self.focused_group == TabGroupSide::Right {
                self.right_tabs.insert(id);
            }
            *active_tab = Some(id);
            self.scroll_to_active_tab = true;
            self.reconcile_groups(tabs, active_tab);
        }
    }

    pub fn close_tab(
        &mut self,
        tabs: &mut Vec<WorkspaceTab>,
        active_tab: &mut Option<u64>,
        id: u64,
    ) {
        let Some(idx) = Self::tab_index(tabs, id) else {
            return;
        };
        if tabs[idx].pinned() {
            return;
        }
        if tabs[idx].pending_edits_count() > 0 {
            self.confirm_close = Some(id);
            return;
        }
        let side = self.group_of(id);
        let was_selected = self.active_for(side, *active_tab) == Some(id);
        let removed = tabs.remove(idx);
        self.right_tabs.remove(&id);
        self.push_closed_tab(removed);
        if was_selected {
            let next = tabs[idx..]
                .iter()
                .find(|t| self.group_of(t.id()) == side)
                .or_else(|| {
                    tabs[..idx]
                        .iter()
                        .rev()
                        .find(|t| self.group_of(t.id()) == side)
                })
                .map(|t| t.id());
            self.set_active_for(side, active_tab, next);
        }
        self.reconcile_groups(tabs, active_tab);
    }

    pub fn set_tab_color(tabs: &mut [WorkspaceTab], id: u64, color: TabColor) {
        if let Some(tab) = tabs.iter_mut().find(|t| t.id() == id) {
            tab.set_color(color);
        }
    }

    pub fn toggle_pin_tab(tabs: &mut Vec<WorkspaceTab>, id: u64) {
        let Some(idx) = Self::tab_index(tabs, id) else {
            return;
        };
        let mut entry = tabs.remove(idx);
        let next_pinned = !entry.pinned();
        entry.set_pinned(next_pinned);
        let boundary = tabs.iter().filter(|t| t.pinned()).count();
        tabs.insert(boundary, entry);
    }

    pub fn close_other_tabs(
        &mut self,
        tabs: &mut Vec<WorkspaceTab>,
        active_tab: &mut Option<u64>,
        keep_id: u64,
    ) {
        let side = self.group_of(keep_id);
        let mut kept = Vec::with_capacity(tabs.len());
        let mut closed = Vec::new();
        for t in tabs.drain(..) {
            if self.group_of(t.id()) != side
                || t.pinned()
                || t.id() == keep_id
                || t.pending_edits_count() > 0
            {
                kept.push(t);
            } else {
                closed.push(t);
            }
        }
        *tabs = kept;
        for c in closed {
            self.right_tabs.remove(&c.id());
            self.push_closed_tab(c);
        }
        if let Some(sel) = self.active_for(side, *active_tab)
            && !tabs.iter().any(|t| t.id() == sel)
        {
            self.set_active_for(side, active_tab, Some(keep_id));
        }
        self.reconcile_groups(tabs, active_tab);
    }

    pub fn close_tabs_to_left(
        &mut self,
        tabs: &mut Vec<WorkspaceTab>,
        active_tab: &mut Option<u64>,
        target_id: u64,
    ) {
        let Some(idx) = Self::tab_index(tabs, target_id) else {
            return;
        };
        let side = self.group_of(target_id);
        let mut kept = Vec::with_capacity(tabs.len());
        let mut closed = Vec::new();
        for (i, t) in tabs.drain(..).enumerate() {
            if self.group_of(t.id()) != side
                || i >= idx
                || t.pinned()
                || t.pending_edits_count() > 0
            {
                kept.push(t);
            } else {
                closed.push(t);
            }
        }
        *tabs = kept;
        for c in closed {
            self.right_tabs.remove(&c.id());
            self.push_closed_tab(c);
        }
        if let Some(sel) = self.active_for(side, *active_tab)
            && !tabs.iter().any(|t| t.id() == sel)
        {
            self.set_active_for(side, active_tab, Some(target_id));
        }
        self.reconcile_groups(tabs, active_tab);
    }

    pub fn close_tabs_to_right(
        &mut self,
        tabs: &mut Vec<WorkspaceTab>,
        active_tab: &mut Option<u64>,
        target_id: u64,
    ) {
        let Some(idx) = Self::tab_index(tabs, target_id) else {
            return;
        };
        let side = self.group_of(target_id);
        let mut kept = Vec::with_capacity(tabs.len());
        let mut closed = Vec::new();
        for (i, t) in tabs.drain(..).enumerate() {
            if self.group_of(t.id()) != side
                || i <= idx
                || t.pinned()
                || t.pending_edits_count() > 0
            {
                kept.push(t);
            } else {
                closed.push(t);
            }
        }
        *tabs = kept;
        for c in closed {
            self.right_tabs.remove(&c.id());
            self.push_closed_tab(c);
        }
        if let Some(sel) = self.active_for(side, *active_tab)
            && !tabs.iter().any(|t| t.id() == sel)
        {
            self.set_active_for(side, active_tab, Some(target_id));
        }
        self.reconcile_groups(tabs, active_tab);
    }

    pub fn close_unpinned_tabs_in_side(
        &mut self,
        tabs: &mut Vec<WorkspaceTab>,
        active_tab: &mut Option<u64>,
        side: TabGroupSide,
    ) {
        let mut kept = Vec::with_capacity(tabs.len());
        let mut closed = Vec::new();
        for t in tabs.drain(..) {
            if self.group_of(t.id()) != side || t.pinned() || t.pending_edits_count() > 0 {
                kept.push(t);
            } else {
                closed.push(t);
            }
        }
        *tabs = kept;
        for c in closed {
            self.right_tabs.remove(&c.id());
            self.push_closed_tab(c);
        }
        self.reconcile_groups(tabs, active_tab);
    }

    pub fn close_unpinned_tabs(
        &mut self,
        tabs: &mut Vec<WorkspaceTab>,
        active_tab: &mut Option<u64>,
    ) {
        let side = self.focused_group;
        self.close_unpinned_tabs_in_side(tabs, active_tab, side);
    }

    pub fn close_group_tabs_in_side(
        &mut self,
        tabs: &mut Vec<WorkspaceTab>,
        active_tab: &mut Option<u64>,
        key: &SessionKey,
        side: TabGroupSide,
    ) {
        let mut kept = Vec::with_capacity(tabs.len());
        let mut closed = Vec::new();
        for t in tabs.drain(..) {
            if self.group_of(t.id()) != side
                || t.target().is_none_or(|tg| &tg.key != key)
                || t.pinned()
                || t.pending_edits_count() > 0
            {
                kept.push(t);
            } else {
                closed.push(t);
            }
        }
        *tabs = kept;
        for c in closed {
            self.right_tabs.remove(&c.id());
            self.push_closed_tab(c);
        }
        self.reconcile_groups(tabs, active_tab);
    }

    pub fn close_group_tabs(
        &mut self,
        tabs: &mut Vec<WorkspaceTab>,
        active_tab: &mut Option<u64>,
        key: &SessionKey,
    ) {
        let side = self.focused_group;
        self.close_group_tabs_in_side(tabs, active_tab, key, side);
    }

    pub fn close_other_group_tabs_in_side(
        &mut self,
        tabs: &mut Vec<WorkspaceTab>,
        active_tab: &mut Option<u64>,
        keep_key: &SessionKey,
        side: TabGroupSide,
    ) {
        let mut kept = Vec::with_capacity(tabs.len());
        let mut closed = Vec::new();
        for t in tabs.drain(..) {
            if self.group_of(t.id()) != side
                || t.target().is_some_and(|tg| &tg.key == keep_key)
                || t.pinned()
                || t.pending_edits_count() > 0
            {
                kept.push(t);
            } else {
                closed.push(t);
            }
        }
        *tabs = kept;
        for c in closed {
            self.right_tabs.remove(&c.id());
            self.push_closed_tab(c);
        }
        self.reconcile_groups(tabs, active_tab);
    }

    pub fn move_tab(tabs: &mut Vec<WorkspaceTab>, id: u64, insert_idx: usize) {
        let Some(from_idx) = Self::tab_index(tabs, id) else {
            return;
        };
        let pinned = tabs[from_idx].pinned();
        let pinned_count = Self::pinned_tab_count(tabs);
        let (group_start, group_end) = if pinned {
            (0, pinned_count)
        } else {
            (pinned_count, tabs.len())
        };
        let clamped = insert_idx.clamp(group_start, group_end);
        let target = if from_idx < clamped {
            clamped.saturating_sub(1)
        } else {
            clamped
        };
        if target == from_idx {
            return;
        }
        let item = tabs.remove(from_idx);
        tabs.insert(target, item);
    }

    pub fn move_tab_by(tabs: &mut Vec<WorkspaceTab>, id: u64, delta: isize) {
        let Some(idx) = Self::tab_index(tabs, id) else {
            return;
        };
        let pinned = tabs[idx].pinned();
        let pinned_count = Self::pinned_tab_count(tabs);
        let (group_start, group_end) = if pinned {
            (0, pinned_count)
        } else {
            (pinned_count, tabs.len())
        };
        if group_end <= group_start {
            return;
        }
        let next = (idx as isize + delta)
            .clamp(group_start as isize, (group_end - 1) as isize) as usize;
        if next == idx {
            return;
        }
        let item = tabs.remove(idx);
        tabs.insert(next, item);
    }

    pub fn move_tab_by_in_side(
        &self,
        tabs: &mut Vec<WorkspaceTab>,
        id: u64,
        delta: isize,
        side: TabGroupSide,
    ) {
        let Some(idx) = Self::tab_index(tabs, id) else {
            return;
        };
        let pinned = tabs[idx].pinned();
        let same_side_indices: Vec<usize> = tabs
            .iter()
            .enumerate()
            .filter(|(_, t)| self.group_of(t.id()) == side && t.pinned() == pinned)
            .map(|(i, _)| i)
            .collect();
        let Some(pos) = same_side_indices.iter().position(|&i| i == idx) else {
            return;
        };
        let next_pos = (pos as isize + delta).clamp(0, (same_side_indices.len() - 1) as isize) as usize;
        if next_pos == pos {
            return;
        }
        let target_idx = same_side_indices[next_pos];
        let item = tabs.remove(idx);
        tabs.insert(target_idx, item);
    }

    pub fn cycle_tab(
        &mut self,
        tabs: &[WorkspaceTab],
        active_tab: &mut Option<u64>,
        reverse: bool,
    ) {
        let side = self.focused_group;
        let side_ids: Vec<u64> = tabs
            .iter()
            .filter(|t| self.group_of(t.id()) == side)
            .map(|t| t.id())
            .collect();
        if side_ids.len() <= 1 {
            return;
        }
        let cur = active_tab
            .and_then(|s| side_ids.iter().position(|&id| id == s))
            .unwrap_or(0);
        let len = side_ids.len();
        let next = if reverse {
            (cur + len - 1) % len
        } else {
            (cur + 1) % len
        };
        *active_tab = Some(side_ids[next]);
        self.scroll_to_active_tab = true;
    }

    pub fn handle_shortcuts(
        &mut self,
        ctx: &egui::Context,
        tabs: &mut Vec<WorkspaceTab>,
        active_tab: &mut Option<u64>,
        modal_open: bool,
    ) {
        if modal_open {
            return;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Tab)) {
            self.cycle_tab(tabs, active_tab, true);
            return;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Tab)) {
            self.cycle_tab(tabs, active_tab, false);
            return;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::T)) {
            self.reopen_closed_tab(tabs, active_tab);
            return;
        }
        let typing = ctx.egui_wants_keyboard_input();
        if !typing
            && ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::W))
            && let Some(sel) = *active_tab
            && !Self::is_tab_pinned(tabs, sel)
        {
            self.close_tab(tabs, active_tab, sel);
        }
    }

    /// Render the tab strip with optional DB grouping, `[≡ N]` list, `+` new tab, and split buttons.
    pub fn render_tab_bar(
        &mut self,
        ui: &mut egui::Ui,
        tabs: &mut Vec<WorkspaceTab>,
        active_tab: &mut Option<u64>,
        tab_ctx: &TabBarContext<'_>,
    ) -> TabBarOutput {
        let p = Palette::of(ui);
        let ctx = ui.ctx().clone();
        let pane_side = tab_ctx.pane_side;
        let selected = self.active_for(pane_side, *active_tab);
        let pane_indices: Vec<usize> = tabs
            .iter()
            .enumerate()
            .filter(|(_, t)| self.group_of(t.id()) == pane_side)
            .map(|(i, _)| i)
            .collect();
        let visible_indices: Vec<usize> = visible_tab_indices(
            tabs,
            tab_ctx.selected_db,
            tab_ctx.show_only_tabs_from_selected_db,
        )
        .into_iter()
        .filter(|&i| self.group_of(tabs[i].id()) == pane_side)
        .collect();
        let total_visible = visible_indices.len();
        let last_closed_title = self.closed_tabs.last().map(|t| t.title());
        let mut action: Option<TabAction> = None;

        let mut rendered: Vec<RenderedTabInfo> = Vec::with_capacity(total_visible);
        let mut tab_bar_rect = Rect::NOTHING;
        let scroll_to_active = self.scroll_to_active_tab && tab_ctx.is_focused;
        if tab_ctx.is_focused {
            self.scroll_to_active_tab = false;
        }

        let grouped_mode = !tab_ctx.show_only_tabs_from_selected_db;
        let single_tab_h = 34.0;
        let tab_h = single_tab_h;
        let bar_radius = CornerRadius::same(Radius::LG as u8);
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

        let count_str = total_visible.to_string();
        let count_w = ui
            .painter()
            .layout_no_wrap(count_str.clone(), semibold(TextSize::SM), p.text)
            .size()
            .x;
        let list_btn_w = (26.0 + count_w).max(44.0);
        let add_btn_w = 32.0;
        let show_split_btn = !tab_ctx.is_split || pane_side == TabGroupSide::Right;
        let split_btn_w = if show_split_btn { 32.0 } else { 0.0 };
        let split_gap = if show_split_btn { Space::SM } else { 0.0 };
        let right_controls_w =
            Space::SM + list_btn_w + Space::SM + add_btn_w + split_gap + split_btn_w + Space::SM;

        let total_tabs = pane_indices.len();
        let strip_salt = match pane_side {
            TabGroupSide::Left => "workspace-tabs-scroll-left",
            TabGroupSide::Right => "workspace-tabs-scroll-right",
        };

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            let bar_w = (ui.available_width() - right_controls_w).max(80.0);
            tab_bar_rect = tab_strip(ui, strip_salt, bar_w, tab_h, |ui| {
                if grouped_mode {
                    let groups = group_tab_indices(tabs, &visible_indices);
                    let num_groups = groups.len();
                    for (g_pos, group) in groups.into_iter().enumerate() {
                        if g_pos > 0 {
                            let (sep_rect, _) =
                                ui.allocate_exact_size(vec2(10.0, tab_h), Sense::hover());
                            ui.painter().vline(
                                sep_rect.center().x,
                                (sep_rect.top() + 8.0)..=(sep_rect.bottom() - 8.0),
                                Stroke::new(1.0, p.border),
                            );
                        }

                        let is_mcp_group = group.key.conn_id == "__mcp__";
                        let is_collapsed = !is_mcp_group && self.collapsed_groups.contains(&group.key);
                        let (db_label, conn_rgb, _conn_kind) = connection_meta(
                            tab_ctx.connections,
                            tab_ctx.group_meta,
                            &group.key,
                            tab_ctx.show_server_name_in_tab_group,
                        );
                        let group_col = conn_rgb.unwrap_or(p.accent);
                        let mut group_start_x: Option<f32> = None;
                        let mut group_end_x: Option<f32> = None;
                        let mut group_bottom_y: f32 = 0.0;
                        let mut group_active_rect: Option<Rect> = None;

                        if !is_mcp_group {
                            let is_active_group = tab_ctx
                                .selected_db
                                .is_some_and(|sel| sel == &group.key);
                            let fg = contrasting_fg(group_col);
                            let hdr_font = semibold(TextSize::XS);
                            let chip_text = if is_collapsed {
                                format!("{db_label} ({})", group.tab_indices.len())
                            } else {
                                db_label.clone()
                            };
                            let mut hdr_galley = ui.painter().layout_no_wrap(
                                chip_text.clone(),
                                hdr_font.clone(),
                                fg,
                            );
                            let max_chip_text_w = 140.0;
                            if hdr_galley.size().x > max_chip_text_w {
                                let mut truncated = chip_text;
                                while truncated.chars().count() > 1 {
                                    truncated.pop();
                                    let candidate = format!("{truncated}…");
                                    hdr_galley = ui.painter().layout_no_wrap(
                                        candidate,
                                        hdr_font.clone(),
                                        fg,
                                    );
                                    if hdr_galley.size().x <= max_chip_text_w {
                                        break;
                                    }
                                }
                            }
                            let chip_w = (16.0 + hdr_galley.size().x).min(164.0);
                            let (slot_rect, _) =
                                ui.allocate_exact_size(vec2(chip_w + 8.0, tab_h), Sense::hover());
                            let chip_rect = Rect::from_center_size(
                                pos2(slot_rect.center().x, slot_rect.center().y),
                                vec2(chip_w, 22.0),
                            );
                            group_start_x = Some(chip_rect.left() + 2.0);
                            group_end_x = Some(chip_rect.right() - 2.0);
                            group_bottom_y = slot_rect.bottom();

                            let tip = if is_collapsed {
                                format!(
                                    "{db_label} ({} tabs hidden) — click to expand, right-click for actions",
                                    group.tab_indices.len()
                                )
                            } else {
                                format!("{db_label} — click to collapse, right-click for actions")
                            };
                            let chip_resp = ui
                                .interact(
                                    chip_rect,
                                    ui.scope_id().with(("group-chip", &group.key)),
                                    Sense::click(),
                                )
                                .pointer()
                                .on_hover_text(tip);

                            let chip_bg = if chip_resp.hovered() {
                                blend_color(group_col, Color32::WHITE, 0.14)
                            } else if is_active_group || !is_collapsed {
                                group_col
                            } else {
                                blend_color(p.panel_bg, group_col, 0.78)
                            };
                            ui.painter().rect_filled(
                                chip_rect,
                                CornerRadius::same(6),
                                chip_bg,
                            );
                            ui.painter().galley(
                                pos2(
                                    chip_rect.center().x - hdr_galley.size().x * 0.5,
                                    chip_rect.center().y - hdr_galley.size().y * 0.5 - 0.5,
                                ),
                                hdr_galley,
                                Color32::TRANSPARENT,
                            );

                            let has_closable_in_group = group
                                .tab_indices
                                .iter()
                                .any(|&i| !tabs[i].pinned());
                            if chip_resp.middle_clicked() && has_closable_in_group {
                                action = Some(TabAction::CloseGroup(group.key.clone()));
                            } else if chip_resp.clicked() {
                                action = Some(TabAction::ToggleGroupCollapse(group.key.clone()));
                            }
                            chip_resp.context_menu(|ui| {
                                ui.set_min_width(175.0);
                                let toggle_lbl = if is_collapsed {
                                    "Expand Group"
                                } else {
                                    "Collapse Group"
                                };
                                if ui.button(toggle_lbl).clicked() {
                                    action = Some(TabAction::ToggleGroupCollapse(group.key.clone()));
                                    ui.close();
                                }
                                if ui.button("Switch to Database").clicked() {
                                    action = Some(TabAction::SelectDb(group.key.clone()));
                                    ui.close();
                                }
                                ui.separator();
                                if ui
                                    .add_enabled(
                                        has_closable_in_group,
                                        egui::Button::new("Close Tabs in Group"),
                                    )
                                    .clicked()
                                {
                                    action = Some(TabAction::CloseGroup(group.key.clone()));
                                    ui.close();
                                }
                                if ui
                                    .add_enabled(
                                        num_groups > 1,
                                        egui::Button::new("Close Other Groups"),
                                    )
                                    .clicked()
                                {
                                    action = Some(TabAction::CloseOtherGroups(group.key.clone()));
                                    ui.close();
                                }
                                ui.separator();
                                if ui.button("Copy name").clicked() {
                                    // A server-level group has no database, so its
                                    // name is the connection's.
                                    let text = if group.key.database.is_empty() {
                                        tab_ctx.connections
                                            .iter()
                                            .find(|c| c.id == group.key.conn_id)
                                            .map(|c| c.name.clone())
                                            .unwrap_or_default()
                                    } else {
                                        group.key.database.clone()
                                    };
                                    ui.ctx().copy_text(text);
                                    ui.close();
                                }
                            });
                        }

                        if !is_collapsed {
                            for &idx in &group.tab_indices {
                                let is_tab_active = selected == Some(tabs[idx].id());
                                let w = measure_tab_width(ui, &tabs[idx], is_tab_active);
                                let rect = render_single_tab(
                                    ui,
                                    &p,
                                    tabs,
                                    &pane_indices,
                                    idx,
                                    w,
                                    single_tab_h,
                                    selected,
                                    (!is_mcp_group).then_some(group_col),
                                    (!is_mcp_group).then_some(conn_rgb).flatten(),
                                    self.tab_drag,
                                    scroll_to_active,
                                    pane_side,
                                    tab_ctx.is_split,
                                    tab_ctx.is_focused,
                                    &last_closed_title,
                                    &mut self.tab_drag,
                                    &mut action,
                                );
                                if group_start_x.is_none() {
                                    group_start_x = Some(rect.left() + 2.0);
                                }
                                group_end_x = Some(rect.right());
                                group_bottom_y = rect.bottom();
                                if is_tab_active {
                                    group_active_rect = Some(rect);
                                }
                                rendered.push(RenderedTabInfo {
                                    id: tabs[idx].id(),
                                    idx,
                                    pinned: tabs[idx].pinned(),
                                    rect,
                                });
                            }

                            // Chrome-style continuous 2px colored underline across the entire group
                            // (drawn as an exact 2px rect above tab_strip's 1px outer border so thickness matches the active tab stroke).
                            if !is_mcp_group
                                && let (Some(gx0), Some(gx1)) = (group_start_x, group_end_x)
                            {
                                let line_top = group_bottom_y - 3.0;
                                let line_bot = group_bottom_y - 1.0;
                                if let Some(act) = group_active_rect {
                                    if act.left() + 2.0 > gx0 {
                                        ui.painter().rect_filled(
                                            Rect::from_min_max(pos2(gx0, line_top), pos2(act.left() + 2.0, line_bot)),
                                            CornerRadius::ZERO,
                                            group_col,
                                        );
                                    }
                                    if gx1 - 2.0 > act.right() - 2.0 {
                                        ui.painter().rect_filled(
                                            Rect::from_min_max(pos2(act.right() - 2.0, line_top), pos2(gx1 - 2.0, line_bot)),
                                            CornerRadius::ZERO,
                                            group_col,
                                        );
                                    }
                                } else {
                                    ui.painter().rect_filled(
                                        Rect::from_min_max(pos2(gx0, line_top), pos2(gx1 - 2.0, line_bot)),
                                        CornerRadius::ZERO,
                                        group_col,
                                    );
                                }
                            }
                        }
                    }
                } else {
                    for (vis_pos, &idx) in visible_indices.iter().enumerate() {
                        let tab = &tabs[idx];
                        if tab.pinned() == false
                            && vis_pos > 0
                            && tabs[visible_indices[vis_pos - 1]].pinned()
                        {
                            let (sep_rect, _) =
                                ui.allocate_exact_size(vec2(6.0, tab_h), Sense::hover());
                            ui.painter().vline(
                                sep_rect.center().x,
                                (sep_rect.top() + 6.0)..=(sep_rect.bottom() - 6.0),
                                Stroke::new(1.5, p.accent.gamma_multiply(0.45)),
                            );
                        }
                        let conn_rgb = tab.target().and_then(|tg| {
                            connection_meta(tab_ctx.connections, tab_ctx.group_meta, &tg.key, false)
                                .1
                        });
                        let w = measure_tab_width(ui, tab, selected == Some(tab.id()));
                        let rect = render_single_tab(
                            ui,
                            &p,
                            tabs,
                            &pane_indices,
                            idx,
                            w,
                            single_tab_h,
                            selected,
                            None,
                            conn_rgb,
                            self.tab_drag,
                            scroll_to_active,
                            pane_side,
                            tab_ctx.is_split,
                            tab_ctx.is_focused,
                            &last_closed_title,
                            &mut self.tab_drag,
                            &mut action,
                        );
                        rendered.push(RenderedTabInfo {
                            id: tabs[idx].id(),
                            idx,
                            pinned: tabs[idx].pinned(),
                            rect,
                        });
                    }
                }
            });

            // Far-right "[≡ N]" (open tabs list) and "+" (new tab) rounded buttons.
            ui.add_space(Space::SM);
            let (list_rect, list_resp) =
                ui.allocate_exact_size(vec2(list_btn_w, tab_h), Sense::click());
            let list_resp = list_resp
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text("Open tabs");
            ui.painter().rect_filled(
                list_rect,
                bar_radius,
                if list_resp.hovered() { p.hover } else { p.bg },
            );
            ui.painter().rect_stroke(
                list_rect,
                bar_radius,
                Stroke::new(1.0, p.border),
                egui::StrokeKind::Inside,
            );
            let list_col = if list_resp.hovered() {
                p.text
            } else {
                p.text_dim
            };
            paint_list_icon(
                ui.painter(),
                pos2(list_rect.left() + 14.0, list_rect.center().y),
                list_col,
            );
            ui.painter().text(
                pos2(list_rect.left() + 24.0, list_rect.center().y),
                egui::Align2::LEFT_CENTER,
                &count_str,
                semibold(TextSize::SM),
                p.text,
            );

            ui.add_space(Space::SM);
            let (add_rect, add_resp) =
                ui.allocate_exact_size(vec2(add_btn_w, tab_h), Sense::click());
            let add_resp = add_resp
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text("New Query");
            ui.painter().rect_filled(
                add_rect,
                bar_radius,
                if add_resp.hovered() { p.hover } else { p.bg },
            );
            ui.painter().rect_stroke(
                add_rect,
                bar_radius,
                Stroke::new(1.0, p.border),
                egui::StrokeKind::Inside,
            );
            paint_icon(
                ui.painter(),
                add_rect,
                Icon::Plus,
                if add_resp.hovered() {
                    p.text
                } else {
                    p.text_dim
                },
            );

            if add_resp.clicked() {
                action = Some(TabAction::NewQuery);
            }

            if show_split_btn {
                ui.add_space(Space::SM);
                let (split_rect, split_resp) =
                    ui.allocate_exact_size(vec2(split_btn_w, tab_h), Sense::click());
                let tip = if tab_ctx.is_split {
                    "Merge Split Panes"
                } else {
                    "Split Right (Ctrl+\\)"
                };
                let split_resp = split_resp
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(tip);
                ui.painter().rect_filled(
                    split_rect,
                    bar_radius,
                    if split_resp.hovered() { p.hover } else { p.bg },
                );
                ui.painter().rect_stroke(
                    split_rect,
                    bar_radius,
                    Stroke::new(
                        1.0,
                        if tab_ctx.is_split {
                            p.accent.gamma_multiply(0.55)
                        } else {
                            p.border
                        },
                    ),
                    egui::StrokeKind::Inside,
                );
                let split_col = if tab_ctx.is_split {
                    p.accent
                } else if split_resp.hovered() {
                    p.text
                } else {
                    p.text_dim
                };
                paint_split_icon(ui.painter(), split_rect.center(), split_col, tab_ctx.is_split);
                if split_resp.clicked() {
                    if tab_ctx.is_split {
                        action = Some(TabAction::MergeSplit);
                    } else if let Some(sel) = selected {
                        action = Some(TabAction::SplitRight(sel));
                    }
                }
            }

            egui::Popup::menu(&list_resp).show(|ui| {
                ui.set_min_width(240.0);
                let groups = group_tab_indices(tabs, &visible_indices);
                for (g_pos, group) in groups.iter().enumerate() {
                    if g_pos > 0 {
                        ui.separator();
                    }
                    let is_mcp = group.key.conn_id == "__mcp__";
                    let (db_label, conn_rgb, _) = connection_meta(
                        tab_ctx.connections,
                        tab_ctx.group_meta,
                        &group.key,
                        tab_ctx.show_server_name_in_tab_group,
                    );
                    let group_col = if is_mcp {
                        p.text_dim
                    } else {
                        conn_rgb.unwrap_or(p.accent)
                    };
                    let is_collapsed = !is_mcp && self.collapsed_groups.contains(&group.key);

                    ui.horizontal(|ui| {
                        ui.add_space(4.0);
                        let (dot_rect, _) = ui.allocate_exact_size(vec2(10.0, 14.0), Sense::hover());
                        ui.painter().rect_filled(
                            Rect::from_center_size(dot_rect.center(), vec2(8.0, 8.0)),
                            CornerRadius::same(2),
                            group_col,
                        );
                        ui.label(
                            egui::RichText::new(&db_label)
                                .font(semibold(TextSize::XS))
                                .color(if is_mcp { p.text_dim } else { p.text }),
                        );
                        if is_collapsed {
                            ui.label(
                                egui::RichText::new("• hidden")
                                    .size(TextSize::XS)
                                    .color(p.text_dim),
                            );
                        }
                    });

                    for &idx in &group.tab_indices {
                        let tab = &tabs[idx];
                        let id = tab.id();
                        let is_active = selected == Some(id);
                        let prefix = if is_active {
                            "● "
                        } else if tab.pinned() {
                            "◆ "
                        } else {
                            "   "
                        };
                        let edits = tab.pending_edits_count();
                        let suffix = if edits > 0 {
                            format!("  ({edits})")
                        } else {
                            String::new()
                        };
                        let label = format!("  {prefix}{}{suffix}", tab.title());
                        let rt = if is_active {
                            egui::RichText::new(label).strong().color(group_col)
                        } else {
                            egui::RichText::new(label)
                        };
                        if ui.button(rt).clicked() {
                            action = Some(TabAction::Select(id));
                            ui.close();
                        }
                    }
                }
                if last_closed_title.is_some() || total_tabs > 1 {
                    ui.separator();
                }
                if let Some(title) = &last_closed_title
                    && ui.button(format!("Reopen {title}")).clicked()
                {
                    action = Some(TabAction::ReopenClosed);
                    ui.close();
                }
                if pane_indices.iter().any(|&i| !tabs[i].pinned())
                    && ui.button("Close All Unpinned").clicked()
                {
                    action = Some(TabAction::CloseUnpinned);
                    ui.close();
                }
            });
        });

        let mut output = TabBarOutput {
            tab_bar_rect,
            rendered_tabs: rendered,
            ..Default::default()
        };
        if let Some(act) = action {
            match act {
                TabAction::Select(id) => {
                    self.focus_group(pane_side, active_tab);
                    self.set_active_for(pane_side, active_tab, Some(id));
                    self.scroll_to_active_tab = true;
                    if let Some(key) = tabs
                        .iter()
                        .find(|t| t.id() == id)
                        .and_then(|t| t.target())
                        .map(|tg| tg.key.clone())
                    {
                        self.collapsed_groups.remove(&key);
                        output.select_db = Some(key);
                    }
                }
                TabAction::KeepOpen(id) => {
                    if let Some(tab) = tabs.iter_mut().find(|t| t.id() == id) {
                        tab.set_preview(false);
                    }
                }
                TabAction::Close(id) => self.close_tab(tabs, active_tab, id),
                TabAction::TogglePin(id) => Self::toggle_pin_tab(tabs, id),
                TabAction::SetColor(id, color) => Self::set_tab_color(tabs, id, color),
                TabAction::CloseOthers(id) => self.close_other_tabs(tabs, active_tab, id),
                TabAction::CloseLeft(id) => self.close_tabs_to_left(tabs, active_tab, id),
                TabAction::CloseRight(id) => self.close_tabs_to_right(tabs, active_tab, id),
                TabAction::CloseUnpinned => {
                    self.close_unpinned_tabs_in_side(tabs, active_tab, pane_side)
                }
                TabAction::ReopenClosed => {
                    self.focus_group(pane_side, active_tab);
                    self.reopen_closed_tab(tabs, active_tab);
                }
                TabAction::MoveBy(id, delta) => {
                    self.move_tab_by_in_side(tabs, id, delta, pane_side)
                }
                TabAction::Duplicate(id) => {
                    self.focus_group(pane_side, active_tab);
                    output.duplicate_tab = Some(id);
                }
                TabAction::SplitRight(id) => output.split_tab_right = Some(id),
                TabAction::MoveToSide(id, side) => output.move_to_side = Some((id, side)),
                TabAction::DuplicateToSide(id, side) => {
                    output.duplicate_to_side = Some((id, side))
                }
                TabAction::MergeSplit => output.merge_split = true,
                TabAction::CopyTitle(title) => ctx.copy_text(title),
                TabAction::CopySelectSql(sql) => ctx.copy_text(sql),
                TabAction::NewQuery => {
                    self.focus_group(pane_side, active_tab);
                    output.new_query = true;
                }
                TabAction::SelectDb(key) => {
                    self.focus_group(pane_side, active_tab);
                    self.collapsed_groups.remove(&key);
                    output.select_db = Some(key.clone());
                    if !self.active_for(pane_side, *active_tab).is_some_and(|id| {
                        tabs.iter()
                            .any(|t| t.id() == id && t.target().is_some_and(|tg| tg.key == key))
                    }) {
                        let first_in_group = tabs
                            .iter()
                            .find(|t| {
                                self.group_of(t.id()) == pane_side
                                    && t.target().is_some_and(|tg| tg.key == key)
                            })
                            .map(|t| t.id());
                        self.set_active_for(pane_side, active_tab, first_in_group);
                    }
                }
                TabAction::ToggleGroupCollapse(key) => {
                    if !self.collapsed_groups.remove(&key) {
                        self.collapsed_groups.insert(key.clone());
                        let active_in_group = self.active_for(pane_side, *active_tab).is_some_and(|id| {
                            tabs.iter()
                                .any(|t| t.id() == id && t.target().is_some_and(|tg| tg.key == key))
                        });
                        if active_in_group
                            && let Some(other) = tabs.iter().find(|t| {
                                self.group_of(t.id()) == pane_side
                                    && t.target().is_none_or(|tg| {
                                        tg.key != key && !self.collapsed_groups.contains(&tg.key)
                                    })
                            })
                        {
                            self.set_active_for(pane_side, active_tab, Some(other.id()));
                            output.select_db = other.target().map(|tg| tg.key.clone());
                        }
                    } else {
                        output.select_db = Some(key);
                    }
                }
                TabAction::CloseGroup(key) => {
                    self.close_group_tabs_in_side(tabs, active_tab, &key, pane_side)
                }
                TabAction::CloseOtherGroups(key) => {
                    self.close_other_group_tabs_in_side(tabs, active_tab, &key, pane_side)
                }
            }
        }
        output
    }

    /// Handles active tab drag visuals (drop line, VS Code-style split/move overlay, ghost)
    /// and commits the reorder/move/split when the pointer is released.
    pub fn finish_tab_drag(
        &mut self,
        ctx: &egui::Context,
        tabs: &mut Vec<WorkspaceTab>,
        active_tab: &mut Option<u64>,
        left_bar: Rect,
        left_tabs: &[RenderedTabInfo],
        left_pane: Rect,
        right_pane_info: Option<(Rect, &[RenderedTabInfo], Rect)>,
    ) {
        let Some(drag_id) = self.tab_drag else {
            return;
        };
        let p = Palette::for_ctx(ctx);
        let drag_pinned = Self::is_tab_pinned(tabs, drag_id);
        let src_side = self.group_of(drag_id);
        let pointer_pos = ctx.pointer_interact_pos();

        enum DropTarget {
            ReorderBar {
                side: TabGroupSide,
                bar_rect: Rect,
                insert_idx: usize,
                indicator_x: Option<f32>,
            },
            MovePane {
                side: TabGroupSide,
                overlay_rect: Rect,
                label: &'static str,
            },
        }

        let compute_bar_insert = |bar_tabs: &[RenderedTabInfo], pos: egui::Pos2| -> (usize, Option<f32>) {
            let group_tabs: Vec<&RenderedTabInfo> =
                bar_tabs.iter().filter(|t| t.pinned == drag_pinned).collect();
            if group_tabs.is_empty() {
                let fallback_idx = if drag_pinned {
                    Self::pinned_tab_count(tabs)
                } else {
                    tabs.len()
                };
                return (fallback_idx, None);
            }
            for t in &group_tabs {
                if pos.x < t.rect.center().x {
                    return (t.idx, Some(t.rect.left() - 1.0));
                }
            }
            let last = group_tabs.last().unwrap();
            (last.idx + 1, Some(last.rect.right() + 1.0))
        };

        let drop_target = pointer_pos.and_then(|pos| {
            if let Some((right_bar, right_tabs, right_pane)) = right_pane_info {
                if right_bar.expand(4.0).contains(pos) {
                    let (insert_idx, indicator_x) = compute_bar_insert(right_tabs, pos);
                    return Some(DropTarget::ReorderBar {
                        side: TabGroupSide::Right,
                        bar_rect: right_bar,
                        insert_idx,
                        indicator_x,
                    });
                }
                if left_bar.expand(4.0).contains(pos) {
                    let (insert_idx, indicator_x) = compute_bar_insert(left_tabs, pos);
                    return Some(DropTarget::ReorderBar {
                        side: TabGroupSide::Left,
                        bar_rect: left_bar,
                        insert_idx,
                        indicator_x,
                    });
                }
                if src_side == TabGroupSide::Left && right_pane.contains(pos) {
                    return Some(DropTarget::MovePane {
                        side: TabGroupSide::Right,
                        overlay_rect: right_pane,
                        label: "Move to Right",
                    });
                }
                if src_side == TabGroupSide::Right && left_pane.contains(pos) {
                    return Some(DropTarget::MovePane {
                        side: TabGroupSide::Left,
                        overlay_rect: left_pane,
                        label: "Move to Left",
                    });
                }
                None
            } else {
                // Single-pane mode: dragging over the right 40% of the content area offers Split Right.
                let split_zone = Rect::from_min_max(
                    pos2(
                        left_pane.left() + left_pane.width() * 0.6,
                        left_bar.bottom(),
                    ),
                    left_pane.max,
                );
                if tabs.len() > 1 && split_zone.contains(pos) {
                    let overlay = Rect::from_min_max(
                        pos2(left_pane.center().x, left_bar.bottom()),
                        left_pane.max,
                    );
                    return Some(DropTarget::MovePane {
                        side: TabGroupSide::Right,
                        overlay_rect: overlay,
                        label: "Split Right",
                    });
                }
                if left_bar.expand(8.0).contains(pos) || left_pane.contains(pos) {
                    let (insert_idx, indicator_x) = compute_bar_insert(left_tabs, pos);
                    return Some(DropTarget::ReorderBar {
                        side: TabGroupSide::Left,
                        bar_rect: left_bar,
                        insert_idx,
                        indicator_x,
                    });
                }
                None
            }
        });

        if ctx.input(|i| i.pointer.any_down()) {
            ctx.set_cursor_icon(CursorIcon::Grabbing);
            match &drop_target {
                Some(DropTarget::ReorderBar {
                    bar_rect,
                    indicator_x: Some(ix),
                    ..
                }) => {
                    let top = bar_rect.top() + 2.0;
                    let bot = bar_rect.bottom() - 2.0;
                    let painter = ctx.layer_painter(egui::LayerId::new(
                        Order::Foreground,
                        egui::Id::unique("tab-drop-indicator"),
                    ));
                    painter.vline(*ix, top..=bot, Stroke::new(2.0, p.accent));
                    painter.circle_filled(pos2(*ix, top), 2.5, p.accent);
                    painter.circle_filled(pos2(*ix, bot), 2.5, p.accent);
                }
                Some(DropTarget::MovePane {
                    overlay_rect,
                    label,
                    ..
                }) => {
                    let painter = ctx.layer_painter(egui::LayerId::new(
                        Order::Foreground,
                        egui::Id::unique("tab-split-drop-overlay"),
                    ));
                    let r = overlay_rect.shrink(4.0);
                    painter.rect_filled(r, Radius::MD, p.accent.gamma_multiply(0.14));
                    painter.rect_stroke(
                        r,
                        Radius::MD,
                        Stroke::new(2.0, p.accent.gamma_multiply(0.8)),
                        egui::StrokeKind::Inside,
                    );
                    let galley = painter.layout_no_wrap(
                        (*label).to_string(),
                        semibold(TextSize::SM),
                        p.accent,
                    );
                    let pill_rect =
                        Rect::from_center_size(r.center(), galley.size() + vec2(24.0, 14.0));
                    painter.rect_filled(pill_rect, Radius::LG, p.panel_bg.gamma_multiply(0.95));
                    painter.rect_stroke(
                        pill_rect,
                        Radius::LG,
                        Stroke::new(1.0, p.accent),
                        egui::StrokeKind::Inside,
                    );
                    painter.galley(
                        pill_rect.center() - galley.size() * 0.5,
                        galley,
                        Color32::TRANSPARENT,
                    );
                }
                _ => {}
            }
            if let Some(pos) = pointer_pos {
                let label = tabs
                    .iter()
                    .find(|t| t.id() == drag_id)
                    .map(|t| t.title())
                    .unwrap_or_default();
                egui::Area::new(egui::Id::unique("tab-drag-ghost"))
                    .order(Order::Tooltip)
                    .interactable(false)
                    .fixed_pos(pos + vec2(12.0, 10.0))
                    .show(ctx, |ui| {
                        egui::Frame::NONE
                            .fill(p.panel_bg)
                            .stroke(Stroke::new(1.0, p.accent))
                            .corner_radius(Radius::MD)
                            .inner_margin(egui::Margin::symmetric(10, 4))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    if drag_pinned {
                                        let (r, _) = ui.allocate_exact_size(
                                            vec2(10.0, 12.0),
                                            Sense::hover(),
                                        );
                                        paint_pin_icon(ui.painter(), r.center(), p.accent);
                                    }
                                    ui.label(
                                        egui::RichText::new(label)
                                            .strong()
                                            .size(TextSize::SM)
                                            .color(p.text),
                                    );
                                });
                            });
                    });
            }
        } else {
            match drop_target {
                Some(DropTarget::ReorderBar {
                    side, insert_idx, ..
                }) => {
                    if side != src_side {
                        self.move_tab_to_group(tabs, active_tab, drag_id, side, Some(insert_idx));
                    } else {
                        Self::move_tab(tabs, drag_id, insert_idx);
                    }
                }
                Some(DropTarget::MovePane { side, .. }) => {
                    self.move_tab_to_group(tabs, active_tab, drag_id, side, None);
                }
                None => {}
            }
            self.tab_drag = None;
        }
    }
}

fn layout_tab_title(
    ui: &egui::Ui,
    text: String,
    font_id: FontId,
    color: Color32,
    italics: bool,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::single_section(
        text,
        egui::TextFormat {
            font_id,
            color,
            italics,
            ..Default::default()
        },
    );
    job.wrap.max_width = f32::INFINITY;
    ui.painter().layout_job(job)
}

fn measure_tab_width(ui: &egui::Ui, tab: &WorkspaceTab, is_active: bool) -> f32 {
    let font = if is_active {
        semibold(TextSize::SM)
    } else {
        FontId::proportional(TextSize::SM)
    };
    let title_w = layout_tab_title(ui, tab.title(), font, Color32::WHITE, tab.preview())
        .size()
        .x;
    let edits = tab.pending_edits_count();
    let badge_w = if edits > 0 {
        let bw = ui
            .painter()
            .layout_no_wrap(edits.to_string(), semibold(TextSize::XS), Color32::WHITE)
            .size()
            .x;
        6.0 + (bw + 10.0).max(18.0)
    } else {
        0.0
    };
    let pinned = tab.pinned();
    let can_close = !pinned;
    let icon_w = 18.0;
    let close_w = if can_close { 18.0 } else { 0.0 };
    let right_pad = if can_close { 8.0 } else { 12.0 };
    let min_w = if pinned { 64.0 } else { 88.0 };
    (12.0 + icon_w + title_w + badge_w + close_w + right_pad).max(min_w)
}

#[allow(clippy::too_many_arguments)]
fn render_single_tab(
    ui: &mut egui::Ui,
    p: &Palette,
    tabs: &[WorkspaceTab],
    pane_indices: &[usize],
    idx: usize,
    w: f32,
    tab_h: f32,
    selected: Option<u64>,
    group_col: Option<Color32>,
    conn_rgb: Option<Color32>,
    current_drag: Option<u64>,
    scroll_to_active: bool,
    pane_side: TabGroupSide,
    is_split: bool,
    is_focused: bool,
    last_closed_title: &Option<String>,
    tab_drag_out: &mut Option<u64>,
    action: &mut Option<TabAction>,
) -> Rect {
    let tab = &tabs[idx];
    let id = tab.id();
    let pinned = tab.pinned();
    let is_preview = tab.preview();
    let tab_color = tab.color();
    let is_active = selected == Some(id);
    let is_dragging_this = current_drag == Some(id);
    let can_close_tab = !pinned;
    let name = tab.title();
    let edits = tab.pending_edits_count();
    let is_table = matches!(tab, WorkspaceTab::Table(_));
    let is_view = matches!(tab, WorkspaceTab::Table(t) if t.table.is_view);

    let font = if is_active {
        semibold(TextSize::SM)
    } else {
        FontId::proportional(TextSize::SM)
    };
    let text_col = if is_dragging_this {
        p.text_dim.gamma_multiply(0.45)
    } else if is_active {
        if is_split && !is_focused {
            p.text
        } else {
            p.accent
        }
    } else {
        p.text_dim
    };
    let title_g = layout_tab_title(ui, name.clone(), font, text_col, is_preview);
    let badge_g = (edits > 0).then(|| {
        ui.painter()
            .layout_no_wrap(edits.to_string(), semibold(TextSize::XS), p.modified)
    });

    let (rect, resp) = ui.allocate_exact_size(vec2(w, tab_h), Sense::click_and_drag());

    if is_active && scroll_to_active {
        resp.scroll_to_me(Some(Align::Center));
    }

    let tab_shape = CornerRadius {
        nw: 8,
        ne: 8,
        sw: 0,
        se: 0,
    };
    let tab_bottom = if group_col.is_some() {
        rect.bottom() - 1.0
    } else {
        rect.bottom()
    };
    let tab_rect = Rect::from_min_max(pos2(rect.left(), rect.top() + 3.0), pos2(rect.right(), tab_bottom));

    let effective_tab_rgb = tab_color.rgb().or(conn_rgb);

    if is_active {
        ui.painter().rect_filled(tab_rect, tab_shape, p.bg);
        let mut outline_col = effective_tab_rgb.or(group_col).unwrap_or(p.accent);
        if is_split && !is_focused {
            outline_col = outline_col.gamma_multiply(0.5);
        }
        ui.painter().rect_stroke(
            tab_rect,
            tab_shape,
            Stroke::new(if group_col.is_some() { 2.0 } else { 1.5 }, outline_col),
            egui::StrokeKind::Inside,
        );
        // Erase the bottom stroke so the active tab merges into the workspace below
        let bottom_cover = Rect::from_min_max(
            pos2(tab_rect.left() + 2.0, tab_rect.bottom() - 2.5),
            pos2(tab_rect.right() - 2.0, tab_rect.bottom() + 1.5),
        );
        ui.painter().rect_filled(bottom_cover, CornerRadius::ZERO, p.bg);
    } else if resp.hovered() && current_drag.is_none() {
        ui.painter().rect_filled(tab_rect, tab_shape, p.hover);
    }

    // In grouped mode the group chip + bottom underline already show the connection color,
    // so only draw an inactive top stripe for an explicit per-tab color override.
    let stripe_rgb = if group_col.is_some() {
        tab_color.rgb()
    } else {
        effective_tab_rgb
    };
    if !is_active && let Some(rgb) = stripe_rgb {
        let stripe = Rect::from_min_max(
            pos2(tab_rect.left() + 6.0, tab_rect.top() + 1.0),
            pos2(tab_rect.right() - 6.0, tab_rect.top() + 3.0),
        );
        ui.painter().rect_filled(stripe, 1.0, rgb);
    }

    // Subtle inset vertical divider on the right edge of inactive tabs.
    if !is_active {
        ui.painter().vline(
            rect.right() - 0.5,
            (tab_rect.top() + 6.0)..=(tab_rect.bottom() - 6.0),
            Stroke::new(1.0, p.border.gamma_multiply(0.65)),
        );
    }

    let mut x = rect.left() + 12.0;
    let cy = tab_rect.center().y;
    let icon_col = if is_active {
        p.accent
    } else if resp.hovered() {
        p.text
    } else {
        p.text_dim
    };

    if pinned {
        paint_pin_icon(ui.painter(), pos2(x + 4.0, cy), icon_col);
    } else {
        let icon = if matches!(tab, WorkspaceTab::Mcp(_)) {
            Icon::Terminal
        } else if !is_table {
            Icon::Sql
        } else if is_view {
            Icon::View
        } else {
            Icon::Table
        };
        let ir = Rect::from_center_size(pos2(x + 5.0, cy), vec2(13.0, 13.0));
        paint_icon(ui.painter(), ir, icon, icon_col);
    }
    x += 18.0;

    if !is_active && resp.hovered() && !is_dragging_this {
        let hover_g = layout_tab_title(
            ui,
            name.clone(),
            FontId::proportional(TextSize::SM),
            p.text,
            is_preview,
        );
        ui.painter().galley(
            pos2(x, cy - hover_g.size().y * 0.5 - TEXT_NUDGE_Y),
            hover_g,
            Color32::TRANSPARENT,
        );
    } else {
        ui.painter().galley(
            pos2(x, cy - title_g.size().y * 0.5 - TEXT_NUDGE_Y),
            title_g.clone(),
            Color32::TRANSPARENT,
        );
    }
    x += title_g.size().x;

    if let Some(bg_g) = badge_g {
        paint_tab_pill(ui.painter(), x, cy, 6.0, bg_g, p.modified);
    }

    let mut close_clicked = false;
    if can_close_tab && (is_active || resp.hovered()) && current_drag.is_none() {
        let close_rect = Rect::from_center_size(pos2(rect.right() - 12.0, cy), vec2(16.0, 16.0));
        let close_resp = ui
            .interact(
                close_rect,
                ui.scope_id().with(("tab-close", id)),
                Sense::click(),
            )
            .pointer();
        let col = if close_resp.hovered() {
            p.text
        } else {
            p.text_dim
        };
        if close_resp.hovered() {
            ui.painter().rect_filled(close_rect, Radius::SM, p.hover);
        }
        paint_icon(ui.painter(), close_rect, Icon::Close, col);
        if close_resp.clicked() {
            close_clicked = true;
            *action = Some(TabAction::Close(id));
        }
    }

    if !close_clicked {
        if resp.drag_started() {
            *tab_drag_out = Some(id);
            if is_preview {
                *action = Some(TabAction::KeepOpen(id));
            }
        } else if resp.middle_clicked() && can_close_tab {
            *action = Some(TabAction::Close(id));
        } else if resp.double_clicked() && is_preview {
            *action = Some(TabAction::KeepOpen(id));
        } else if resp.clicked() && !is_active {
            *action = Some(TabAction::Select(id));
        }
    }

    let pane_pos = pane_indices.iter().position(|&i| i == idx).unwrap_or(0);
    let has_other_unpinned = pane_indices
        .iter()
        .any(|&i| !tabs[i].pinned() && tabs[i].id() != id);
    let has_unpinned_left = pane_indices[..pane_pos]
        .iter()
        .any(|&i| !tabs[i].pinned());
    let has_unpinned_right = pane_indices[pane_pos + 1..]
        .iter()
        .any(|&i| !tabs[i].pinned());
    let has_closable_unpinned = pane_indices.iter().any(|&i| !tabs[i].pinned());
    let same_pin_positions: Vec<usize> = pane_indices
        .iter()
        .copied()
        .filter(|&i| tabs[i].pinned() == pinned)
        .collect();
    let pin_pos = same_pin_positions.iter().position(|&i| i == idx).unwrap_or(0);
    let can_move_left = pin_pos > 0;
    let can_move_right = pin_pos + 1 < same_pin_positions.len();
    let copy_query: Option<(&'static str, String)> = match tab {
        WorkspaceTab::Table(t) => Some(match t.target.kind {
            DbKind::Mongo => {
                let n = &t.table.name;
                let is_ident = !n.is_empty()
                    && !n.as_bytes()[0].is_ascii_digit()
                    && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
                let q = if is_ident {
                    format!("db.{n}.find({{}}).limit(100)")
                } else {
                    format!("db.getCollection({n:?}).find({{}}).limit(100)")
                };
                ("Copy Find Query", q)
            }
            DbKind::Mssql => {
                let name = quote_table(t.target.kind, t.table.schema.as_deref(), &t.table.name);
                ("Copy SELECT SQL", format!("SELECT TOP 100 * FROM {name};"))
            }
            _ => {
                let name = quote_table(t.target.kind, t.table.schema.as_deref(), &t.table.name);
                ("Copy SELECT SQL", format!("SELECT * FROM {name} LIMIT 100;"))
            }
        }),
        WorkspaceTab::Query(_) | WorkspaceTab::ErDiagram(_) | WorkspaceTab::Mcp(_) => None,
        WorkspaceTab::QueryDesigner(d) => {
            let sql = d.generated_sql();
            if sql.is_empty() {
                None
            } else {
                Some(("Copy SELECT SQL", sql))
            }
        }
    };

    resp.context_menu(|ui| {
        ui.set_min_width(190.0);
        if is_preview && ui.button("Keep Open").clicked() {
            *action = Some(TabAction::KeepOpen(id));
            ui.close();
        }
        let pin_label = if pinned { "Unpin Tab" } else { "Pin Tab" };
        if ui.button(pin_label).clicked() {
            *action = Some(TabAction::TogglePin(id));
            ui.close();
        }
        ui.menu_button("Tab Color", |ui| {
            ui.set_min_width(130.0);
            for c in TabColor::ALL {
                let prefix = if tab_color == c { "✓ " } else { "   " };
                let label = format!("{prefix}{}", c.label());
                let rt = if let Some(rgb) = c.rgb() {
                    egui::RichText::new(label).color(rgb)
                } else {
                    egui::RichText::new(label)
                };
                if ui.button(rt).clicked() {
                    *action = Some(TabAction::SetColor(id, c));
                    ui.close();
                }
            }
        });
        ui.separator();
        if ui
            .add_enabled(can_close_tab, egui::Button::new("Close"))
            .clicked()
        {
            *action = Some(TabAction::Close(id));
            ui.close();
        }
        if ui
            .add_enabled(has_other_unpinned, egui::Button::new("Close Others"))
            .clicked()
        {
            *action = Some(TabAction::CloseOthers(id));
            ui.close();
        }
        if ui
            .add_enabled(has_unpinned_left, egui::Button::new("Close to the Left"))
            .clicked()
        {
            *action = Some(TabAction::CloseLeft(id));
            ui.close();
        }
        if ui
            .add_enabled(has_unpinned_right, egui::Button::new("Close to the Right"))
            .clicked()
        {
            *action = Some(TabAction::CloseRight(id));
            ui.close();
        }
        if ui
            .add_enabled(has_closable_unpinned, egui::Button::new("Close All Unpinned"))
            .clicked()
        {
            *action = Some(TabAction::CloseUnpinned);
            ui.close();
        }
        ui.separator();
        let reopen_label = match last_closed_title {
            Some(t) => format!("Reopen {t}"),
            None => "Reopen Closed Tab".to_string(),
        };
        if ui
            .add_enabled(
                last_closed_title.is_some(),
                egui::Button::new(reopen_label),
            )
            .clicked()
        {
            *action = Some(TabAction::ReopenClosed);
            ui.close();
        }
        ui.separator();
        if ui
            .add_enabled(can_move_left, egui::Button::new("Move Left"))
            .clicked()
        {
            *action = Some(TabAction::MoveBy(id, -1));
            ui.close();
        }
        if ui
            .add_enabled(can_move_right, egui::Button::new("Move Right"))
            .clicked()
        {
            *action = Some(TabAction::MoveBy(id, 1));
            ui.close();
        }
        ui.separator();
        if !is_split {
            if ui.button("Split Right").clicked() {
                *action = Some(TabAction::SplitRight(id));
                ui.close();
            }
            if ui
                .add_enabled(
                    pane_indices.len() > 1,
                    egui::Button::new("Move to Split Right"),
                )
                .clicked()
            {
                *action = Some(TabAction::MoveToSide(id, TabGroupSide::Right));
                ui.close();
            }
        } else {
            let (other_side, move_lbl, dup_lbl) = match pane_side {
                TabGroupSide::Left => (
                    TabGroupSide::Right,
                    "Move to Right Pane",
                    "Open Copy in Right Pane",
                ),
                TabGroupSide::Right => (
                    TabGroupSide::Left,
                    "Move to Left Pane",
                    "Open Copy in Left Pane",
                ),
            };
            if ui.button(move_lbl).clicked() {
                *action = Some(TabAction::MoveToSide(id, other_side));
                ui.close();
            }
            if ui.button(dup_lbl).clicked() {
                *action = Some(TabAction::DuplicateToSide(id, other_side));
                ui.close();
            }
            if ui.button("Merge Split Panes").clicked() {
                *action = Some(TabAction::MergeSplit);
                ui.close();
            }
        }
        ui.separator();
        if ui.button("Copy name").clicked() {
            ui.ctx().copy_text(match tab {
                WorkspaceTab::Table(t) => t.table.display_name(),
                _ => name.clone(),
            });
            ui.close();
        }
        if ui.button("Duplicate Tab").clicked() {
            *action = Some(TabAction::Duplicate(id));
            ui.close();
        }
        ui.separator();
        if ui.button("Copy Tab Name").clicked() {
            *action = Some(TabAction::CopyTitle(name.clone()));
            ui.close();
        }
        if let Some((label, sql)) = copy_query
            && ui.button(label).clicked()
        {
            *action = Some(TabAction::CopySelectSql(sql));
            ui.close();
        }
    });

    let cursor = if current_drag.is_some() {
        CursorIcon::Grabbing
    } else {
        CursorIcon::PointingHand
    };
    let resp = resp.on_hover_cursor(cursor);
    if current_drag.is_none() {
        resp.on_hover_ui(|ui| {
            let header = if pinned {
                format!("{name}  (Pinned)")
            } else {
                name.clone()
            };
            ui.label(egui::RichText::new(header).strong());
            if let WorkspaceTab::Table(t) = tab {
                ui.label(
                    egui::RichText::new(format!(
                        "{} columns  •  {} rows loaded",
                        t.table.columns.len(),
                        t.rows.len()
                    ))
                    .small()
                    .color(p.text_dim),
                );
                if edits > 0 {
                    ui.label(
                        egui::RichText::new(format!("{edits} pending edit(s)"))
                            .small()
                            .color(p.modified),
                    );
                }
            } else {
                let subtitle = match tab {
                    WorkspaceTab::Query(q) if q.target.kind == DbKind::Mongo => "MongoDB Query tab",
                    WorkspaceTab::Query(_) => "SQL Query tab",
                    WorkspaceTab::QueryDesigner(_) => "Query Designer tab",
                    WorkspaceTab::ErDiagram(_) => "ER Diagram tab",
                    WorkspaceTab::Mcp(_) => "MCP Server tab",
                    WorkspaceTab::Table(_) => unreachable!(),
                };
                ui.label(egui::RichText::new(subtitle).small().color(p.text_dim));
            }
        });
    }

    rect
}

fn paint_tab_pill(
    painter: &egui::Painter,
    x: f32,
    cy: f32,
    gap: f32,
    galley: std::sync::Arc<egui::Galley>,
    color: Color32,
) -> f32 {
    let pill_w = (galley.size().x + 10.0).max(18.0);
    let pill_h = 16.0;
    let pill_rect =
        Rect::from_center_size(pos2(x + gap + pill_w * 0.5, cy), vec2(pill_w, pill_h));
    painter.rect_filled(
        pill_rect,
        CornerRadius::same(Radius::LG as u8),
        color.gamma_multiply(0.16),
    );
    painter.rect_stroke(
        pill_rect,
        CornerRadius::same(Radius::LG as u8),
        Stroke::new(0.75, color.gamma_multiply(0.45)),
        egui::StrokeKind::Inside,
    );
    painter.galley(
        pos2(
            pill_rect.center().x - galley.size().x * 0.5,
            pill_rect.center().y - galley.size().y * 0.5 - TEXT_NUDGE_Y,
        ),
        galley,
        Color32::TRANSPARENT,
    );
    gap + pill_w
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{QueryTab, Target};
    use nightdb_drivers::sqlite::SqliteDriver;
    use std::sync::Arc;

    fn query_tab(id: u64, conn_id: &str, database: &str, pinned: bool) -> WorkspaceTab {
        let target = Target {
            key: SessionKey {
                conn_id: conn_id.to_string(),
                database: database.to_string(),
            },
            driver: Arc::new(SqliteDriver::new(":memory:")),
            kind: DbKind::Sqlite,
            read_only: false,
        };
        let mut q = QueryTab::new(id, target, format!("Query {id}"), String::new());
        q.pinned = pinned;
        WorkspaceTab::Query(Box::new(q))
    }

    #[test]
    fn visible_tab_indices_filters_when_enabled() {
        let tabs = vec![
            query_tab(1, "c1", "db_a", false),
            query_tab(2, "c1", "db_b", false),
            query_tab(3, "c2", "", false),
            query_tab(4, "c1", "db_a", true),
        ];
        let db_a = SessionKey {
            conn_id: "c1".into(),
            database: "db_a".into(),
        };
        assert_eq!(visible_tab_indices(&tabs, Some(&db_a), false), vec![0, 1, 2, 3]);
        assert_eq!(visible_tab_indices(&tabs, Some(&db_a), true), vec![0, 3]);
        assert_eq!(visible_tab_indices(&tabs, None, true), vec![0, 1, 2, 3]);
    }

    #[test]
    fn group_tab_indices_groups_by_db_and_pins_first() {
        let tabs = vec![
            query_tab(1, "c1", "db_a", false),
            query_tab(2, "c2", "db_b", false),
            query_tab(3, "c1", "db_a", true),
        ];
        let all = visible_tab_indices(&tabs, None, false);
        let groups = group_tab_indices(&tabs, &all);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].key.database, "db_a");
        assert_eq!(groups[0].tab_indices, vec![2, 0]);
        assert_eq!(groups[1].key.database, "db_b");
        assert_eq!(groups[1].tab_indices, vec![1]);
    }

    #[test]
    fn close_group_tabs_respects_pinned_and_updates_active() {
        let mut mgr = TabManager::default();
        let mut tabs = vec![
            query_tab(1, "c1", "db_a", false),
            query_tab(2, "c1", "db_a", true),
            query_tab(3, "c2", "db_b", false),
        ];
        let mut active = Some(1);
        let db_a = SessionKey {
            conn_id: "c1".into(),
            database: "db_a".into(),
        };
        mgr.close_group_tabs(&mut tabs, &mut active, &db_a);
        assert_eq!(tabs.iter().map(|t| t.id()).collect::<Vec<_>>(), vec![2, 3]);
        assert_eq!(active, Some(2));
    }

    #[test]
    fn contrasting_fg_picks_readable_text() {
        assert_eq!(
            contrasting_fg(Color32::from_rgb(248, 81, 73)),
            Color32::from_rgb(248, 250, 252)
        );
        assert_eq!(
            contrasting_fg(Color32::from_rgb(240, 220, 100)),
            Color32::from_rgb(20, 24, 30)
        );
    }

    #[test]
    fn split_move_and_collapse_when_right_emptied() {
        let mut mgr = TabManager::default();
        let mut tabs = vec![
            query_tab(1, "c1", "db_a", false),
            query_tab(2, "c1", "db_a", false),
            query_tab(3, "c1", "db_a", false),
        ];
        let mut active = Some(1);

        mgr.move_tab_to_group(&mut tabs, &mut active, 2, TabGroupSide::Right, None);
        assert!(mgr.split_open);
        assert_eq!(mgr.focused_group, TabGroupSide::Right);
        assert_eq!(active, Some(2));
        assert_eq!(mgr.secondary_active_tab, Some(1));
        assert_eq!(mgr.group_of(2), TabGroupSide::Right);
        assert_eq!(mgr.group_of(1), TabGroupSide::Left);

        mgr.focus_group(TabGroupSide::Left, &mut active);
        assert_eq!(mgr.focused_group, TabGroupSide::Left);
        assert_eq!(active, Some(1));
        assert_eq!(mgr.secondary_active_tab, Some(2));

        // Closing the only tab in Right collapses split back to Left.
        mgr.close_tab(&mut tabs, &mut active, 2);
        assert!(!mgr.split_open);
        assert_eq!(mgr.focused_group, TabGroupSide::Left);
        assert_eq!(active, Some(1));
        assert!(mgr.right_tabs.is_empty());
    }

    #[test]
    fn close_other_tabs_only_affects_current_pane() {
        let mut mgr = TabManager::default();
        let mut tabs = vec![
            query_tab(1, "c1", "db_a", false),
            query_tab(2, "c1", "db_a", false),
            query_tab(3, "c1", "db_a", false),
            query_tab(4, "c1", "db_a", false),
        ];
        let mut active = Some(1);
        mgr.move_tab_to_group(&mut tabs, &mut active, 3, TabGroupSide::Right, None);
        mgr.move_tab_to_group(&mut tabs, &mut active, 4, TabGroupSide::Right, None);
        assert!(mgr.split_open);

        // Close others in Right keeping tab 4: tab 3 closes, Left tabs 1 & 2 remain untouched.
        mgr.close_other_tabs(&mut tabs, &mut active, 4);
        assert_eq!(
            tabs.iter().map(|t| t.id()).collect::<Vec<_>>(),
            vec![1, 2, 4]
        );
        assert!(mgr.split_open);
    }
}
