//! MCP Server tab UI: clean, deterministic layout with live approval console,
//! active executions, activity log, and dimmed-backdrop modals.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{
    Align2, Color32, CornerRadius, Frame, Id, Key, Label, Margin, Order, RichText, ScrollArea,
    Sense, Stroke, TextEdit, Ui, pos2, vec2,
};
use nightdb_core::mcp::{McpApprovalPolicy, McpLogEntry, McpLogStatus};
use nightdb_core::model::ConnectionConfig;
use nightdb_core::write_guard::{ScriptAccess, classify_script};
use rust_i18n::t;

use crate::code_format::{self, ContentKind};
use crate::fonts::semibold;
use crate::mcp_server::{ActiveMcpExecution, McpServerRuntime, PendingMcpRequest};
use crate::theme::{Palette, Radius, TextSize};
use crate::widgets::{self, Icon, Pointer as _};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum McpLogFilter {
    #[default]
    All,
    DbOnly,
    DiscoveryOnly,
}

pub enum McpUiAction {
    ToggleServer,
    SetPolicy(McpApprovalPolicy),
    SetPort(u16),
    ApproveRequest(u64),
    RejectRequest(u64, String),
    ApproveAll,
    RejectAll,
    StopExecution(u64, Option<String>),
    ClearLog,
    OpenInQueryTab {
        server_id: String,
        database: String,
        query: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InspectSource {
    LogEntry(u64),
    PendingRequest(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InspectPane {
    Query,
    Result,
    Split,
}

#[derive(Debug, Clone)]
pub struct InspectModalState {
    pub source: InspectSource,
    pub pane: InspectPane,
    pub pretty: bool,
    pub word_wrap: bool,
    pub line_numbers: bool,
    pub search_query: String,
    pub search_match_idx: usize,
    pub copied_until: Option<Instant>,
    pub edit_mode: bool,
}

impl InspectModalState {
    pub fn for_log(id: u64, pane: InspectPane, pretty: bool) -> Self {
        Self {
            source: InspectSource::LogEntry(id),
            pane,
            pretty,
            word_wrap: true,
            line_numbers: true,
            search_query: String::new(),
            search_match_idx: 0,
            copied_until: None,
            edit_mode: false,
        }
    }

    pub fn for_pending(id: u64) -> Self {
        Self {
            source: InspectSource::PendingRequest(id),
            pane: InspectPane::Query,
            pretty: true,
            word_wrap: true,
            line_numbers: true,
            search_query: String::new(),
            search_match_idx: 0,
            copied_until: None,
            edit_mode: false,
        }
    }
}

pub struct McpState {
    pub enabled: bool,
    pub runtime: Option<Arc<McpServerRuntime>>,
    pub pending_requests: Vec<PendingMcpRequest>,
    pub active_executions: Vec<ActiveMcpExecution>,
    pub activity_log: Vec<McpLogEntry>,
    pub attention_requested: bool,
    pub show_policy_modal: bool,
    pub show_config_modal: bool,
    pub log_filter_text: String,
    pub log_filter_kind: McpLogFilter,
    pub expanded_log_ids: HashSet<u64>,
    pub copied_log_key: Option<(u64, u8, Instant)>,
    pub copied_url_until: Option<Instant>,
    pub copied_cfg_until: Option<Instant>,
    pub port_input: String,
    /// `(entry_id, box_kind)` pairs where `0 = query`, `1 = result` is forced to Raw instead of Pretty.
    pub raw_log_boxes: HashSet<(u64, u8)>,
    /// Pending request IDs currently showing the syntax-highlighted preview instead of raw TextEdit.
    pub pending_preview_ids: HashSet<u64>,
    pub inspect_modal: Option<InspectModalState>,
}

impl McpState {
    pub fn new(port: u16) -> Self {
        Self {
            enabled: false,
            runtime: None,
            pending_requests: Vec::new(),
            active_executions: Vec::new(),
            activity_log: Vec::new(),
            attention_requested: false,
            show_policy_modal: false,
            show_config_modal: false,
            log_filter_text: String::new(),
            log_filter_kind: McpLogFilter::All,
            expanded_log_ids: HashSet::new(),
            copied_log_key: None,
            copied_url_until: None,
            copied_cfg_until: None,
            port_input: port.to_string(),
            raw_log_boxes: HashSet::new(),
            pending_preview_ids: HashSet::new(),
            inspect_modal: None,
        }
    }
}

pub fn render_mcp_tab(
    ui: &mut Ui,
    mcp: &mut McpState,
    port: u16,
    token: &str,
    policy: McpApprovalPolicy,
    connections: &[ConnectionConfig],
) -> Vec<McpUiAction> {
    let mut actions = Vec::new();
    let p = Palette::of(ui);
    let now = Instant::now();
    let endpoint_url = format!("http://127.0.0.1:{port}/api/mcp");

    let snap = mcp.runtime.as_ref().map(|r| r.snapshot());
    let clients_count = snap.as_ref().map(|s| s.active_clients.len()).unwrap_or(0);
    let total_requests = snap.as_ref().map(|s| s.total_requests).unwrap_or(0);

    if !mcp.active_executions.is_empty() || !mcp.pending_requests.is_empty() {
        ui.ctx().request_repaint_after(Duration::from_millis(250));
    }

    // 1. Top Header Bar
    Frame::new()
        .fill(p.panel_bg)
        .inner_margin(Margin::symmetric(16, 10))
        .stroke(Stroke::new(1.0, p.border))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;

                // Left: Status pill + Title
                let (dot_col, status_txt, pill_bg) = if mcp.enabled {
                    (p.added, "Online", p.added.gamma_multiply(0.14))
                } else {
                    (p.text_dim, "Offline", p.control)
                };
                Frame::new()
                    .fill(pill_bg)
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::symmetric(10, 4))
                    .stroke(Stroke::new(1.0, dot_col.gamma_multiply(0.45)))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let (dot, _) = ui.allocate_exact_size(vec2(8.0, 14.0), Sense::hover());
                            ui.painter().circle_filled(dot.center(), 4.0, dot_col);
                            ui.label(
                                RichText::new(status_txt)
                                    .font(semibold(TextSize::XS))
                                    .color(dot_col),
                            );
                        });
                    });
                ui.label(
                    RichText::new("MCP Server")
                        .font(semibold(TextSize::LG))
                        .color(p.text),
                );

                // URL pill + Copy (placed in left-to-right flow so the frame hugs its content)
                let copied = mcp.copied_url_until.is_some_and(|t| now < t);
                Frame::new()
                    .fill(p.bg)
                    .corner_radius(Radius::MD)
                    .inner_margin(Margin::symmetric(10, 4))
                    .stroke(Stroke::new(1.0, p.border))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(RichText::new("URL:").size(TextSize::XS).color(p.text_dim));
                            ui.label(
                                RichText::new(&endpoint_url)
                                    .monospace()
                                    .size(TextSize::XS)
                                    .color(p.accent),
                            );
                            let tip = if copied {
                                t!("mcp.ui.copied")
                            } else {
                                t!("mcp.ui.copy_url")
                            };
                            let icon = if copied { Icon::Check } else { Icon::Copy };
                            if widgets::icon_button(ui, icon, tip.as_ref()).clicked() {
                                ui.ctx().copy_text(format!("{endpoint_url}?token={token}"));
                                mcp.copied_url_until = Some(now + Duration::from_secs(2));
                            }
                        });
                    });

                // Right-aligned actions using right-to-left layout (no hardcoded width guesses)
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;

                    // Start / Stop
                    let (btn_label, btn_fill, btn_stroke, btn_fg) = if mcp.enabled {
                        (
                            t!("mcp.ui.turn_off"),
                            p.deleted.gamma_multiply(0.14),
                            p.deleted.gamma_multiply(0.55),
                            p.deleted,
                        )
                    } else {
                        (t!("mcp.ui.turn_on"), p.added, p.added, Color32::WHITE)
                    };
                    let toggle_btn = egui::Button::new(
                        RichText::new(btn_label.as_ref()).font(semibold(TextSize::SM)).color(btn_fg),
                    )
                    .fill(btn_fill)
                    .stroke(Stroke::new(1.0, btn_stroke))
                    .corner_radius(Radius::MD)
                    .min_size(vec2(84.0, 28.0));
                    if ui.add(toggle_btn).pointer().clicked() {
                        actions.push(McpUiAction::ToggleServer);
                    }

                    // Copy MCP Config (JSON) — placed before MCP Settings so it appears to its right
                    let copied_cfg = mcp.copied_cfg_until.is_some_and(|t| now < t);
                    let cfg_tip = if copied_cfg {
                        t!("mcp.ui.copied")
                    } else {
                        t!("mcp.ui.copy_config_json")
                    };
                    let cfg_icon = if copied_cfg { Icon::Check } else { Icon::Copy };
                    if widgets::icon_button_tinted(
                        ui,
                        cfg_icon,
                        cfg_tip.as_ref(),
                        copied_cfg.then_some(p.added),
                    )
                    .clicked()
                    {
                        ui.ctx().copy_text(mcp_config_json(port, token));
                        mcp.copied_cfg_until = Some(now + Duration::from_secs(2));
                    }

                    // MCP Settings
                    if widgets::icon_text_button(ui, Icon::Settings, &t!("mcp.ui.mcp_settings"), false, None)
                        .clicked()
                    {
                        mcp.port_input = port.to_string();
                        mcp.show_config_modal = true;
                    }
                });
            });
        });

    ScrollArea::vertical()
        .id_salt("mcp-main-scroll")
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .show(ui, |ui| {
            Frame::new().inner_margin(Margin::same(16)).show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 14.0;

                    // 2. Executive Control Strip: Policy Selector + 4 Metric Cards
                    Frame::new()
                        .fill(p.panel_bg)
                        .corner_radius(Radius::LG)
                        .inner_margin(Margin::symmetric(14, 12))
                        .stroke(Stroke::new(1.0, p.border))
                        .show(ui, |ui| {
                            let avail_w = ui.available_width();
                            let pending_count = mcp.pending_requests.len();
                            let active_count = mcp.active_executions.len();

                            if avail_w >= 820.0 {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 12.0;
                                    if policy_selector_card(ui, p, policy, false) {
                                        mcp.show_policy_modal = true;
                                    }
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 8.0;
                                            metric_cards_row(
                                                ui,
                                                p,
                                                clients_count,
                                                pending_count,
                                                active_count,
                                                total_requests,
                                                100.0,
                                            );
                                        });
                                    });
                                });
                            } else {
                                ui.vertical(|ui| {
                                    ui.set_width(avail_w);
                                    ui.spacing_mut().item_spacing.y = 10.0;
                                    if policy_selector_card(ui, p, policy, true) {
                                        mcp.show_policy_modal = true;
                                    }
                                    let gap = 8.0;
                                    if avail_w >= 360.0 {
                                        let card_w = ((avail_w - 3.0 * gap) / 4.0).floor().max(72.0);
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = gap;
                                            metric_cards_row(
                                                ui,
                                                p,
                                                clients_count,
                                                pending_count,
                                                active_count,
                                                total_requests,
                                                card_w,
                                            );
                                        });
                                    } else {
                                        let card_w = ((avail_w - gap) / 2.0).floor().max(80.0);
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = gap;
                                            metric_card(ui, p, &t!("mcp.ui.clients"), &clients_count.to_string(), p.accent, card_w);
                                            metric_card(
                                                ui,
                                                p,
                                                &t!("mcp.ui.pending"),
                                                &pending_count.to_string(),
                                                if pending_count == 0 { p.text_dim } else { p.modified },
                                                card_w,
                                            );
                                        });
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = gap;
                                            metric_card(
                                                ui,
                                                p,
                                                &t!("mcp.ui.running"),
                                                &active_count.to_string(),
                                                if active_count == 0 { p.text_dim } else { p.added },
                                                card_w,
                                            );
                                            metric_card(ui, p, &t!("mcp.ui.queries"), &total_requests.to_string(), p.accent, card_w);
                                        });
                                    }
                                });
                            }
                        });

                    // 3. Server OFF Alert Banner
                    if !mcp.enabled {
                        Frame::new()
                            .fill(p.modified.gamma_multiply(0.08))
                            .corner_radius(Radius::LG)
                            .inner_margin(Margin::symmetric(16, 12))
                            .stroke(Stroke::new(1.0, p.modified.gamma_multiply(0.45)))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        ui.spacing_mut().item_spacing.y = 2.0;
                                        ui.label(
                                            RichText::new(t!("mcp.ui.server_stopped_title").as_ref())
                                                .font(semibold(TextSize::SM))
                                                .color(p.modified),
                                        );
                                        ui.label(
                                            RichText::new(t!("mcp.ui.server_stopped_desc").as_ref())
                                                .size(TextSize::SM)
                                                .color(p.text_dim),
                                        );
                                    });
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        let btn = egui::Button::new(
                                            RichText::new(t!("mcp.ui.start_server").as_ref())
                                                .font(semibold(TextSize::SM))
                                                .color(Color32::WHITE),
                                        )
                                        .fill(p.added)
                                        .corner_radius(Radius::MD)
                                        .min_size(vec2(120.0, 30.0));
                                        if ui.add(btn).pointer().clicked() {
                                            actions.push(McpUiAction::ToggleServer);
                                        }
                                    });
                                });
                            });
                    }

                    // 4. Active Live Executions
                    if !mcp.active_executions.is_empty() {
                        Frame::new()
                            .fill(p.added.gamma_multiply(0.07))
                            .corner_radius(Radius::LG)
                            .inner_margin(Margin::same(14))
                            .stroke(Stroke::new(1.5, p.added.gamma_multiply(0.55)))
                            .show(ui, |ui| {
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 8.0;
                                    ui.label(
                                        RichText::new(t!(
                                            "mcp.ui.active_queries_title",
                                            count = mcp.active_executions.len()
                                        ).as_ref())
                                        .font(semibold(TextSize::SM))
                                        .color(p.added),
                                    );
                                    for exec in &mcp.active_executions {
                                        Frame::new()
                                            .fill(p.panel_bg)
                                            .corner_radius(Radius::MD)
                                            .inner_margin(Margin::same(10))
                                            .stroke(Stroke::new(1.0, p.added.gamma_multiply(0.4)))
                                            .show(ui, |ui| {
                                                ui.vertical(|ui| {
                                                    ui.spacing_mut().item_spacing.y = 6.0;
                                                    ui.horizontal(|ui| {
                                                        ui.spacing_mut().item_spacing.x = 6.0;
                                                        badge(ui, &exec.caller, p.accent);
                                                        badge(ui, &exec.engine, p.text_dim);
                                                        ui.label(
                                                            RichText::new(&exec.server_name)
                                                                .font(semibold(TextSize::SM))
                                                                .color(p.text),
                                                        );
                                                        if !exec.database_name.is_empty() {
                                                            badge(ui, &format!("DB: {}", exec.database_name), p.text_dim);
                                                        }
                                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                            ui.spacing_mut().item_spacing.x = 6.0;
                                                            let stop_long = egui::Button::new(
                                                                RichText::new("STOP TOO LONG")
                                                                    .font(semibold(TextSize::XS))
                                                                    .color(p.modified),
                                                            )
                                                            .fill(p.modified.gamma_multiply(0.14))
                                                            .stroke(Stroke::new(1.0, p.modified.gamma_multiply(0.5)))
                                                            .corner_radius(Radius::SM);
                                                            if ui.add_enabled(!exec.stopping, stop_long).pointer().clicked() {
                                                                actions.push(McpUiAction::StopExecution(
                                                                    exec.id,
                                                                    Some("Query took too long and was stopped by user (table may be huge).".to_string()),
                                                                ));
                                                            }
                                                            let stop_btn = egui::Button::new(
                                                                RichText::new("STOP")
                                                                    .font(semibold(TextSize::XS))
                                                                    .color(p.deleted),
                                                            )
                                                            .fill(p.deleted.gamma_multiply(0.14))
                                                            .stroke(Stroke::new(1.0, p.deleted.gamma_multiply(0.5)))
                                                            .corner_radius(Radius::SM);
                                                            if ui.add_enabled(!exec.stopping, stop_btn).pointer().clicked() {
                                                                actions.push(McpUiAction::StopExecution(
                                                                    exec.id,
                                                                    Some("STOP: Query execution was stopped by user.".to_string()),
                                                                ));
                                                            }
                                                            let secs = exec.started_at.elapsed().as_secs_f32();
                                                            ui.label(
                                                                RichText::new(t!("mcp.ui.running_secs", secs = format!("{secs:.1}")).as_ref())
                                                                    .monospace()
                                                                    .size(TextSize::XS)
                                                                    .color(p.added),
                                                            );
                                                        });
                                                    });
                                                    ui.add(
                                                        Label::new(
                                                            RichText::new(&exec.query_text)
                                                                .monospace()
                                                                .size(TextSize::XS)
                                                                .color(p.text_dim),
                                                        )
                                                        .wrap(),
                                                    );
                                                });
                                            });
                                    }
                                });
                            });
                    }

                    // 5. Pending Approval Requests
                    if !mcp.pending_requests.is_empty() {
                        Frame::new()
                            .fill(p.modified.gamma_multiply(0.08))
                            .corner_radius(Radius::LG)
                            .inner_margin(Margin::same(14))
                            .stroke(Stroke::new(1.5, p.modified.gamma_multiply(0.65)))
                            .show(ui, |ui| {
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 10.0;
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(t!(
                                                "mcp.ui.pending_approvals_title",
                                                count = mcp.pending_requests.len()
                                            ).as_ref())
                                            .font(semibold(TextSize::SM))
                                            .color(p.modified),
                                        );
                                        if mcp.pending_requests.len() > 1 {
                                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                ui.spacing_mut().item_spacing.x = 8.0;
                                                let app_all = egui::Button::new(
                                                    RichText::new(t!("mcp.ui.approve_all").as_ref())
                                                        .font(semibold(TextSize::XS))
                                                        .color(Color32::WHITE),
                                                )
                                                .fill(p.added)
                                                .corner_radius(Radius::SM);
                                                if ui.add(app_all).pointer().clicked() {
                                                    actions.push(McpUiAction::ApproveAll);
                                                }
                                                let rej_all = egui::Button::new(
                                                    RichText::new(t!("mcp.ui.reject_all").as_ref())
                                                        .font(semibold(TextSize::XS))
                                                        .color(p.deleted),
                                                )
                                                .fill(p.deleted.gamma_multiply(0.14))
                                                .stroke(Stroke::new(1.0, p.deleted.gamma_multiply(0.5)))
                                                .corner_radius(Radius::SM);
                                                if ui.add(rej_all).pointer().clicked() {
                                                    actions.push(McpUiAction::RejectAll);
                                                }
                                            });
                                        }
                                    });

                                    for req in &mut mcp.pending_requests {
                                        Frame::new()
                                            .fill(p.panel_bg)
                                            .corner_radius(Radius::MD)
                                            .inner_margin(Margin::same(12))
                                            .stroke(Stroke::new(1.0, p.modified.gamma_multiply(0.5)))
                                            .show(ui, |ui| {
                                                ui.vertical(|ui| {
                                                    ui.spacing_mut().item_spacing.y = 8.0;
                                                    ui.horizontal(|ui| {
                                                        ui.spacing_mut().item_spacing.x = 6.0;
                                                        badge(ui, &t!("mcp.ui.from_caller", caller = req.caller), p.accent);
                                                        if let Some(ip) = &req.caller_ip {
                                                            ui.label(
                                                                RichText::new(format!("({ip})"))
                                                                    .monospace()
                                                                    .size(TextSize::XS)
                                                                    .color(p.text_dim),
                                                            );
                                                        }
                                                        badge(ui, &req.engine, p.text_dim);
                                                        ui.label(
                                                            RichText::new(&req.server_name)
                                                                .font(semibold(TextSize::MD))
                                                                .color(p.text),
                                                        );
                                                        if !req.database_name.is_empty() && req.database_name != "-" {
                                                            badge(ui, &format!("DB: {}", req.database_name), p.text_dim);
                                                        }
                                                        let secs = req.created_at.elapsed().as_secs();
                                                        let time_txt = t!("mcp.ui.ago_secs", ts = req.timestamp, secs = secs);
                                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                            ui.label(
                                                                RichText::new(time_txt.as_ref())
                                                                    .monospace()
                                                                    .size(TextSize::XS)
                                                                    .color(p.text_dim),
                                                            );
                                                        });
                                                    });

                                                    render_reason_banner(ui, p, req.reason.as_deref(), true);
                                                    let is_write = render_access_verdict(ui, p, req);

                                                    if let Some(warn) = &req.warning {
                                                        Frame::new()
                                                            .fill(p.deleted.gamma_multiply(0.12))
                                                            .corner_radius(Radius::SM)
                                                            .inner_margin(Margin::symmetric(10, 6))
                                                            .stroke(Stroke::new(1.0, p.deleted.gamma_multiply(0.5)))
                                                            .show(ui, |ui| {
                                                                ui.label(
                                                                    RichText::new(warn)
                                                                        .font(semibold(TextSize::XS))
                                                                        .color(p.deleted),
                                                                );
                                                            });
                                                    }

                                                    if req.request_type == "execute_query" {
                                                        let detected_kind = code_format::detect_kind(&req.edited_query, Some(&req.engine));
                                                        let is_preview = mcp.pending_preview_ids.contains(&req.id);
                                                        ui.horizontal_wrapped(|ui| {
                                                            ui.spacing_mut().item_spacing.x = 6.0;
                                                            ui.label(
                                                                RichText::new(t!("mcp.ui.sql_mongo_command").as_ref())
                                                                    .size(TextSize::XS)
                                                                    .color(p.text_dim),
                                                            );
                                                            if let Some(tag) = detected_kind.badge_label() {
                                                                badge(ui, tag, p.accent);
                                                            }
                                                            if req.edited_query != req.query_text {
                                                                badge(ui, &t!("mcp.ui.edited"), p.modified);
                                                            }
                                                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                                ui.spacing_mut().item_spacing.x = 6.0;
                                                                if widgets::icon_text_button(
                                                                    ui,
                                                                    Icon::Maximize,
                                                                    &t!("mcp.ui.expand"),
                                                                    false,
                                                                    None,
                                                                )
                                                                .pointer()
                                                                .on_hover_text(t!("mcp.ui.expand_tooltip").as_ref())
                                                                .clicked()
                                                                {
                                                                    mcp.inspect_modal = Some(InspectModalState::for_pending(req.id));
                                                                }
                                                                let prev_lbl = if is_preview {
                                                                    t!("mcp.ui.edit")
                                                                } else {
                                                                    t!("mcp.ui.syntax_preview")
                                                                };
                                                                if ui.selectable_label(is_preview, RichText::new(prev_lbl.as_ref()).size(TextSize::XS))
                                                                    .pointer()
                                                                    .on_hover_text(t!("mcp.ui.toggle_preview_tooltip").as_ref())
                                                                    .clicked()
                                                                {
                                                                    if is_preview {
                                                                        mcp.pending_preview_ids.remove(&req.id);
                                                                    } else {
                                                                        mcp.pending_preview_ids.insert(req.id);
                                                                    }
                                                                }
                                                                if widgets::icon_text_button(
                                                                    ui,
                                                                    Icon::Format,
                                                                    &t!("mcp.ui.format"),
                                                                    false,
                                                                    None,
                                                                )
                                                                .pointer()
                                                                .on_hover_text(t!("mcp.ui.format_tooltip").as_ref())
                                                                .clicked()
                                                                {
                                                                    req.edited_query = code_format::beautify(&req.edited_query, detected_kind);
                                                                }
                                                                if req.edited_query != req.query_text
                                                                    && ui.button(RichText::new(t!("mcp.ui.reset").as_ref()).size(TextSize::XS))
                                                                        .pointer()
                                                                        .on_hover_text(t!("mcp.ui.reset_tooltip").as_ref())
                                                                        .clicked()
                                                                {
                                                                    req.edited_query = req.query_text.clone();
                                                                }
                                                            });
                                                        });
                                                        if is_preview {
                                                            let pretty_txt = code_format::beautify(&req.edited_query, detected_kind);
                                                            let job = code_format::highlight_code(
                                                                &pretty_txt,
                                                                detected_kind,
                                                                p,
                                                                TextSize::XS,
                                                                p.text,
                                                            );
                                                            Frame::new()
                                                                .fill(p.bg)
                                                                .corner_radius(Radius::SM)
                                                                .inner_margin(Margin::same(10))
                                                                .stroke(Stroke::new(1.0, p.border))
                                                                .show(ui, |ui| {
                                                                    ui.set_min_width(ui.available_width());
                                                                    ScrollArea::vertical()
                                                                        .id_salt(("mcp-pend-prev", req.id))
                                                                        .max_height(180.0)
                                                                        .show(ui, |ui| {
                                                                            ui.add(Label::new(job).wrap());
                                                                        });
                                                                });
                                                        } else {
                                                            let rows = req.edited_query.lines().count().clamp(4, 10);
                                                            ui.add(
                                                                TextEdit::multiline(&mut req.edited_query)
                                                                    .font(egui::TextStyle::Monospace)
                                                                    .desired_rows(rows)
                                                                    .desired_width(f32::INFINITY),
                                                            );
                                                        }
                                                    } else {
                                                        ui.add(
                                                            Label::new(
                                                                RichText::new(&req.query_text)
                                                                    .size(TextSize::SM)
                                                                    .color(p.text),
                                                            )
                                                            .wrap(),
                                                        );
                                                    }

                                                    ui.horizontal(|ui| {
                                                        ui.spacing_mut().item_spacing.x = 8.0;
                                                        let approve_btn = egui::Button::new(
                                                            RichText::new(t!(if is_write { "mcp.verdict.approve_write" } else { "mcp.ui.approve_and_run" }).as_ref())
                                                                .font(semibold(TextSize::SM))
                                                                .color(Color32::WHITE),
                                                        )
                                                        .fill(if is_write { p.deleted } else { p.added })
                                                        .corner_radius(Radius::MD)
                                                        .min_size(vec2(138.0, 28.0));
                                                        if ui.add(approve_btn).pointer().clicked() {
                                                            actions.push(McpUiAction::ApproveRequest(req.id));
                                                        }

                                                        let reject_btn = egui::Button::new(
                                                            RichText::new(t!("mcp.ui.reject").as_ref())
                                                                .font(semibold(TextSize::SM))
                                                                .color(p.deleted),
                                                        )
                                                        .fill(p.deleted.gamma_multiply(0.14))
                                                        .stroke(Stroke::new(1.0, p.deleted.gamma_multiply(0.5)))
                                                        .corner_radius(Radius::MD)
                                                        .min_size(vec2(96.0, 28.0));
                                                        if ui.add(reject_btn).pointer().clicked() {
                                                            actions.push(McpUiAction::RejectRequest(
                                                                req.id,
                                                                t!("mcp.server.rejected_reason").into_owned(),
                                                            ));
                                                        }

                                                        if req.request_type == "execute_query" {
                                                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                                if ui.button(t!("mcp.ui.open_in_query_tab").as_ref()).pointer().clicked() {
                                                                    actions.push(McpUiAction::OpenInQueryTab {
                                                                        server_id: req.server_id.clone(),
                                                                        database: req.database_name.clone(),
                                                                        query: req.edited_query.clone(),
                                                                    });
                                                                }
                                                            });
                                                        }
                                                    });
                                                });
                                            });
                                    }
                                });
                            });
                    }

                    // 6. Live Monitor & Activity Log (AZURKO-style expandable table)
                    Frame::new()
                        .fill(p.panel_bg)
                        .corner_radius(Radius::LG)
                        .inner_margin(Margin::same(14))
                        .stroke(Stroke::new(1.0, p.border))
                        .show(ui, |ui| {
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 10.0;
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 2.0;
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        ui.label(
                                            RichText::new(t!("mcp.ui.monitor_title").as_ref())
                                                .font(semibold(TextSize::SM))
                                                .color(p.text),
                                        );
                                        badge(ui, &mcp.activity_log.len().to_string(), p.accent);
                                    });
                                    ui.add(
                                        Label::new(
                                            RichText::new(t!("mcp.ui.monitor_subtitle").as_ref())
                                                .size(TextSize::XS)
                                                .color(p.text_dim),
                                        )
                                        .wrap(),
                                    );
                                });

                                let mut expand_all_clicked = false;
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    ui.spacing_mut().item_spacing.y = 6.0;
                                    widgets::filter_text_edit(
                                        ui,
                                        &mut mcp.log_filter_text,
                                        Some(220.0),
                                        |te| te.hint_text(t!("mcp.ui.filter_hint").as_ref()),
                                    );
                                    for (flt, lbl) in [
                                        (McpLogFilter::All, t!("mcp.ui.filter_all")),
                                        (McpLogFilter::DbOnly, t!("mcp.ui.filter_db_only")),
                                        (McpLogFilter::DiscoveryOnly, t!("mcp.ui.filter_discovery")),
                                    ] {
                                        let active = mcp.log_filter_kind == flt;
                                        if ui.selectable_label(active, lbl.as_ref()).pointer().clicked() {
                                            mcp.log_filter_kind = flt;
                                        }
                                    }
                                    if !mcp.activity_log.is_empty() {
                                        if widgets::icon_text_button(
                                            ui,
                                            Icon::ExpandAll,
                                            &t!("mcp.ui.expand_all"),
                                            false,
                                            None,
                                        )
                                        .pointer()
                                        .clicked()
                                        {
                                            expand_all_clicked = true;
                                        }
                                        if widgets::icon_text_button(
                                            ui,
                                            Icon::CollapseAll,
                                            &t!("mcp.ui.collapse_all"),
                                            false,
                                            None,
                                        )
                                        .pointer()
                                        .clicked()
                                        {
                                            mcp.expanded_log_ids.clear();
                                        }
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            if ui.button(t!("mcp.ui.clear").as_ref()).pointer().clicked() {
                                                actions.push(McpUiAction::ClearLog);
                                            }
                                        });
                                    }
                                });

                                let q_filter = mcp.log_filter_text.trim().to_ascii_lowercase();
                                let filtered: Vec<McpLogEntry> = mcp
                                    .activity_log
                                    .iter()
                                    .filter(|e| match mcp.log_filter_kind {
                                        McpLogFilter::All => true,
                                        McpLogFilter::DbOnly => e.request_type == "execute_query",
                                        McpLogFilter::DiscoveryOnly => e.request_type != "execute_query",
                                    })
                                    .filter(|e| {
                                        if q_filter.is_empty() {
                                            return true;
                                        }
                                        e.caller.to_ascii_lowercase().contains(&q_filter)
                                            || e.server_name.to_ascii_lowercase().contains(&q_filter)
                                            || e.database_name.to_ascii_lowercase().contains(&q_filter)
                                            || e.query.to_ascii_lowercase().contains(&q_filter)
                                            || e.reason
                                                .as_deref()
                                                .is_some_and(|r| r.to_ascii_lowercase().contains(&q_filter))
                                    })
                                    .cloned()
                                    .collect();
                                if expand_all_clicked {
                                    for entry in &filtered {
                                        mcp.expanded_log_ids.insert(entry.id);
                                    }
                                }

                                if filtered.is_empty() {
                                    ui.add_space(36.0);
                                    ui.vertical_centered(|ui| {
                                        ui.spacing_mut().item_spacing.y = 4.0;
                                        ui.label(
                                            RichText::new(t!("mcp.ui.empty_log_title").as_ref())
                                                .font(semibold(TextSize::MD))
                                                .color(p.text_dim),
                                        );
                                        ui.label(
                                            RichText::new(t!("mcp.ui.empty_log_subtitle").as_ref())
                                                .size(TextSize::XS)
                                                .color(p.text_dim),
                                        );
                                    });
                                    ui.add_space(36.0);
                                } else {
                                    let avail_w = ui.available_width().max(320.0);
                                    let pad_x = 6.0;
                                    let w_time = 56.0;
                                    let w_caller = 118.0;
                                    let w_status = 96.0;
                                    let w_server = 120.0;
                                    let w_engine = 160.0;
                                    let w_rows = 52.0;
                                    let w_dur = 56.0;
                                    let w_detail = 42.0;
                                    let w_reason = 170.0;
                                    let fixed_sum = w_time
                                        + w_caller
                                        + w_status
                                        + w_server
                                        + w_engine
                                        + w_reason
                                        + w_rows
                                        + w_dur
                                        + w_detail;
                                    let total_w = avail_w.max(fixed_sum + pad_x * 2.0 + 80.0);
                                    let w_query = (total_w - fixed_sum - pad_x * 2.0).max(80.0);

                                    ScrollArea::horizontal()
                                        .id_salt("mcp-log-hscroll")
                                        .auto_shrink([false, true])
                                        .show(ui, |ui| {
                                            ui.vertical(|ui| {
                                                ui.set_width(total_w);
                                                ui.spacing_mut().item_spacing.y = 0.0;

                                                // Table Header
                                                let (hdr_rect, _) = ui.allocate_exact_size(vec2(total_w, 26.0), Sense::hover());
                                                ui.painter().hline(
                                                    hdr_rect.x_range(),
                                                    hdr_rect.bottom(),
                                                    Stroke::new(1.0, p.border),
                                                );
                                                let hdr_cols = [
                                                    (w_time, t!("mcp.ui.col_time"), Align2::LEFT_CENTER),
                                                    (w_caller, t!("mcp.ui.col_caller"), Align2::LEFT_CENTER),
                                                    (w_status, t!("mcp.ui.col_status"), Align2::LEFT_CENTER),
                                                    (w_server, t!("mcp.ui.col_server"), Align2::LEFT_CENTER),
                                                    (w_engine, t!("mcp.ui.col_engine"), Align2::LEFT_CENTER),
                                                    (w_query, t!("mcp.ui.col_query"), Align2::LEFT_CENTER),
                                                    (w_reason, t!("mcp.ui.col_reason"), Align2::LEFT_CENTER),
                                                    (w_rows, t!("mcp.ui.col_rows"), Align2::RIGHT_CENTER),
                                                    (w_dur, t!("mcp.ui.col_duration"), Align2::RIGHT_CENTER),
                                                    (w_detail, t!("mcp.ui.col_detail"), Align2::CENTER_CENTER),
                                                ];
                                                let mut hx = hdr_rect.left() + pad_x;
                                                let hy = hdr_rect.center().y;
                                                for (cw, title, align) in hdr_cols {
                                                    let cell_clip = egui::Rect::from_min_max(
                                                        pos2(hx, hdr_rect.top()),
                                                        pos2(hx + cw - 2.0, hdr_rect.bottom()),
                                                    );
                                                    let tx = match align {
                                                        Align2::RIGHT_CENTER => hx + cw - 4.0,
                                                        Align2::CENTER_CENTER => hx + cw * 0.5,
                                                        _ => hx,
                                                    };
                                                    ui.painter().with_clip_rect(cell_clip).text(
                                                        pos2(tx, hy),
                                                        align,
                                                        title.as_ref(),
                                                        semibold(TextSize::XS),
                                                        p.text_dim,
                                                    );
                                                    hx += cw;
                                                }

                                                for entry in &filtered {
                                                    let is_expanded = mcp.expanded_log_ids.contains(&entry.id);
                                                    let (status_lbl, status_col) = match entry.status {
                                                        McpLogStatus::Approved => (t!("mcp.ui.status_approved"), p.added),
                                                        McpLogStatus::AutoApproved => (t!("mcp.ui.status_auto_approved"), p.added),
                                                        McpLogStatus::Rejected => (t!("mcp.ui.status_rejected"), p.deleted),
                                                        McpLogStatus::Stopped => (t!("mcp.ui.status_stopped"), p.modified),
                                                        McpLogStatus::Error => (t!("mcp.ui.status_error"), p.deleted),
                                                    };

                                                    let (row_rect, row_resp) =
                                                        ui.allocate_exact_size(vec2(total_w, 34.0), Sense::click());
                                                    let row_resp = row_resp.pointer();
                                                    if row_resp.hovered() || is_expanded {
                                                        ui.painter().rect_filled(
                                                            row_rect,
                                                            CornerRadius::ZERO,
                                                            if is_expanded { p.selected } else { p.hover },
                                                        );
                                                    }
                                                    ui.painter().hline(
                                                        row_rect.x_range(),
                                                        row_rect.bottom(),
                                                        Stroke::new(1.0, p.border.gamma_multiply(0.55)),
                                                    );
                                                    if row_resp.clicked() {
                                                        if is_expanded {
                                                            mcp.expanded_log_ids.remove(&entry.id);
                                                        } else {
                                                            mcp.expanded_log_ids.insert(entry.id);
                                                        }
                                                    }

                                                    let ry = row_rect.center().y;
                                                    let mut cx = row_rect.left() + pad_x;

                                                    // TIME
                                                    ui.painter().text(
                                                        pos2(cx, ry),
                                                        Align2::LEFT_CENTER,
                                                        &entry.timestamp,
                                                        egui::FontId::monospace(TextSize::XS),
                                                        p.text_dim,
                                                    );
                                                    cx += w_time;

                                                    // CALLER
                                                    let caller_clip = egui::Rect::from_min_max(
                                                        pos2(cx, row_rect.top()),
                                                        pos2(cx + w_caller - 6.0, row_rect.bottom()),
                                                    );
                                                    let caller_short = truncate_chars(&entry.caller, 16);
                                                    ui.painter().with_clip_rect(caller_clip).text(
                                                        pos2(cx, ry),
                                                        Align2::LEFT_CENTER,
                                                        format!("● {caller_short}"),
                                                        semibold(TextSize::XS),
                                                        p.text,
                                                    );
                                                    cx += w_caller;

                                                    // STATUS pill
                                                    let pill_rect = egui::Rect::from_center_size(
                                                        pos2(cx + (w_status - 8.0) * 0.5, ry),
                                                        vec2(w_status - 10.0, 20.0),
                                                    );
                                                    ui.painter().rect(
                                                        pill_rect,
                                                        CornerRadius::same(10),
                                                        status_col.gamma_multiply(0.14),
                                                        Stroke::new(1.0, status_col.gamma_multiply(0.45)),
                                                        egui::StrokeKind::Inside,
                                                    );
                                                    ui.painter().with_clip_rect(pill_rect).text(
                                                        pill_rect.center(),
                                                        Align2::CENTER_CENTER,
                                                        status_lbl,
                                                        semibold(TextSize::XS),
                                                        status_col,
                                                    );
                                                    cx += w_status;

                                                    // TARGET SERVER
                                                    let srv_clip = egui::Rect::from_min_max(
                                                        pos2(cx, row_rect.top()),
                                                        pos2(cx + w_server - 6.0, row_rect.bottom()),
                                                    );
                                                    let srv_short = truncate_chars(&entry.server_name, 17);
                                                    ui.painter().with_clip_rect(srv_clip).text(
                                                        pos2(cx, ry),
                                                        Align2::LEFT_CENTER,
                                                        srv_short,
                                                        semibold(TextSize::XS),
                                                        p.text,
                                                    );
                                                    cx += w_server;

                                                    // ENGINE / DB
                                                    let has_db_target = matches!(
                                                        entry.request_type.as_str(),
                                                        "execute_query" | "list_tables"
                                                    );
                                                    let full_eng = if has_db_target {
                                                        if entry.database_name.is_empty() {
                                                            entry.engine.to_uppercase()
                                                        } else {
                                                            format!("{}/{}", entry.engine, entry.database_name)
                                                        }
                                                    } else {
                                                        "DISCOVERY".to_string()
                                                    };
                                                    let eng_txt = truncate_chars(&full_eng, 23);
                                                    let eng_col = if has_db_target {
                                                        p.accent
                                                    } else {
                                                        Color32::from_rgb(139, 92, 246)
                                                    };
                                                    let eng_rect = egui::Rect::from_center_size(
                                                        pos2(cx + (w_engine - 8.0) * 0.5, ry),
                                                        vec2(w_engine - 10.0, 18.0),
                                                    );
                                                    ui.painter().rect(
                                                        eng_rect,
                                                        CornerRadius::same(4),
                                                        eng_col.gamma_multiply(0.14),
                                                        Stroke::new(1.0, eng_col.gamma_multiply(0.35)),
                                                        egui::StrokeKind::Inside,
                                                    );
                                                    ui.painter().with_clip_rect(eng_rect).text(
                                                        eng_rect.center(),
                                                        Align2::CENTER_CENTER,
                                                        &eng_txt,
                                                        semibold(TextSize::XS),
                                                        eng_col,
                                                    );
                                                    if has_db_target && !entry.database_name.is_empty() {
                                                        ui.interact(
                                                            eng_rect,
                                                            ui.scope_id().with(("mcp-eng", entry.id)),
                                                            Sense::hover(),
                                                        )
                                                        .on_hover_text(format!(
                                                            "{} · DB: {}",
                                                            entry.engine, entry.database_name
                                                        ));
                                                    }
                                                    cx += w_engine;

                                                    // DOPYT / AKCIA
                                                    let q_clip = egui::Rect::from_min_max(
                                                        pos2(cx, row_rect.top()),
                                                        pos2(cx + w_query - 6.0, row_rect.bottom()),
                                                    );
                                                    let one_line_q = entry.query.replace(['\r', '\n'], " ");
                                                    let max_q_chars = ((w_query - 10.0) / 6.8).max(10.0) as usize;
                                                    let q_short = truncate_chars(&one_line_q, max_q_chars);
                                                    ui.painter().with_clip_rect(q_clip).text(
                                                        pos2(cx, ry),
                                                        Align2::LEFT_CENTER,
                                                        q_short,
                                                        egui::FontId::monospace(TextSize::XS),
                                                        p.text,
                                                    );
                                                    cx += w_query;

                                                    // REASON
                                                    let reason_clip = egui::Rect::from_min_max(
                                                        pos2(cx, row_rect.top()),
                                                        pos2(cx + w_reason - 6.0, row_rect.bottom()),
                                                    );
                                                    if let Some(reason_txt) = entry
                                                        .reason
                                                        .as_deref()
                                                        .map(str::trim)
                                                        .filter(|s| !s.is_empty())
                                                    {
                                                        let one_line_r = reason_txt.replace(['\r', '\n'], " ");
                                                        let max_r_chars = ((w_reason - 10.0) / 6.5).max(10.0) as usize;
                                                        let r_short = truncate_chars(&one_line_r, max_r_chars);
                                                        ui.painter().with_clip_rect(reason_clip).text(
                                                            pos2(cx, ry),
                                                            Align2::LEFT_CENTER,
                                                            r_short,
                                                            egui::FontId::proportional(TextSize::XS),
                                                            p.text,
                                                        );
                                                        ui.interact(
                                                            reason_clip,
                                                            ui.scope_id().with(("mcp-reason", entry.id)),
                                                            Sense::hover(),
                                                        )
                                                        .on_hover_text(reason_txt);
                                                    } else {
                                                        ui.painter().with_clip_rect(reason_clip).text(
                                                            pos2(cx, ry),
                                                            Align2::LEFT_CENTER,
                                                            "-",
                                                            egui::FontId::proportional(TextSize::XS),
                                                            p.text_dim,
                                                        );
                                                    }
                                                    cx += w_reason;

                                                    // RIADKOV
                                                    let rows_txt = if entry.row_count > 0 {
                                                        entry.row_count.to_string()
                                                    } else {
                                                        "-".to_string()
                                                    };
                                                    ui.painter().text(
                                                        pos2(cx + w_rows - 4.0, ry),
                                                        Align2::RIGHT_CENTER,
                                                        rows_txt,
                                                        egui::FontId::monospace(TextSize::XS),
                                                        p.text,
                                                    );
                                                    cx += w_rows;

                                                    // TRVANIE
                                                    let dur_txt = if entry.status == McpLogStatus::Rejected {
                                                        "-".to_string()
                                                    } else {
                                                        format!("{}ms", entry.duration_ms)
                                                    };
                                                    ui.painter().text(
                                                        pos2(cx + w_dur - 4.0, ry),
                                                        Align2::RIGHT_CENTER,
                                                        dur_txt,
                                                        egui::FontId::monospace(TextSize::XS),
                                                        p.text_dim,
                                                    );
                                                    cx += w_dur;

                                                    // DETAIL chevron
                                                    ui.painter().text(
                                                        pos2(cx + w_detail * 0.5, ry),
                                                        Align2::CENTER_CENTER,
                                                        if is_expanded { "⌃" } else { "⌄" },
                                                        semibold(TextSize::MD),
                                                        p.text_dim,
                                                    );

                                                    // Expanded Detail Drawer
                                                    if is_expanded {
                                                        Frame::new()
                                                            .fill(p.bg)
                                                            .inner_margin(Margin::same(14))
                                                            .stroke(Stroke::new(1.0, p.border))
                                                            .show(ui, |ui| {
                                                                ui.vertical(|ui| {
                                                                    ui.spacing_mut().item_spacing.y = 10.0;
                                                                    // Metadata strip + Copy / Open buttons
                                                                    ui.horizontal_wrapped(|ui| {
                                                                        ui.spacing_mut().item_spacing.x = 14.0;
                                                                        ui.spacing_mut().item_spacing.y = 4.0;
                                                                        ui.label(
                                                                            RichText::new(t!("mcp.ui.meta_caller", caller = entry.caller).as_ref())
                                                                                .font(semibold(TextSize::XS))
                                                                                .color(p.text),
                                                                        );
                                                                        if let Some(ip) = &entry.caller_ip {
                                                                            ui.label(
                                                                                RichText::new(format!("IP: {ip}"))
                                                                                    .monospace()
                                                                                    .size(TextSize::XS)
                                                                                    .color(p.text_dim),
                                                                            );
                                                                        }
                                                                        ui.label(
                                                                            RichText::new(t!("mcp.ui.meta_type", req_type = entry.request_type).as_ref())
                                                                                .monospace()
                                                                                .size(TextSize::XS)
                                                                                .color(p.text_dim),
                                                                        );
                                                                        ui.label(
                                                                            RichText::new(t!("mcp.ui.meta_server", server = entry.server_name).as_ref())
                                                                                .font(semibold(TextSize::XS))
                                                                                .color(p.text),
                                                                        );
                                                                        if !entry.database_name.is_empty() {
                                                                            ui.label(
                                                                                RichText::new(t!("mcp.ui.meta_database", db = entry.database_name).as_ref())
                                                                                    .font(semibold(TextSize::XS))
                                                                                    .color(p.accent),
                                                                            );
                                                                        }
                                                                        ui.label(
                                                                            RichText::new(t!("mcp.ui.meta_time", ts = entry.timestamp).as_ref())
                                                                                .monospace()
                                                                                .size(TextSize::XS)
                                                                                .color(p.text_dim),
                                                                        );

                                                                        if entry.request_type == "execute_query"
                                                                            && let Some(conn) = connections.iter().find(|c| c.name == entry.server_name)
                                                                        {
                                                                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                                                if ui.button(t!("mcp.ui.open_in_tab").as_ref()).pointer().clicked() {
                                                                                    actions.push(McpUiAction::OpenInQueryTab {
                                                                                        server_id: conn.id.clone(),
                                                                                        database: entry.database_name.clone(),
                                                                                        query: entry.query.clone(),
                                                                                    });
                                                                                }
                                                                            });
                                                                        }
                                                                    });

                                                                    // Agent Reason banner (if provided)
                                                                    render_reason_banner(ui, p, entry.reason.as_deref(), false);

                                                                    // 2-column detail boxes with syntax highlighting, pretty print, expand & copy
                                                                    let col_gap = 14.0;
                                                                    let col_w = ((ui.available_width() - col_gap) * 0.5).max(160.0);
                                                                    let no_output = t!("mcp.ui.no_output_rows");
                                                                    let (out_txt, out_col, out_is_err) = if let Some(err) = &entry.error_message {
                                                                        (err.as_str(), p.deleted, true)
                                                                    } else if let Some(prev) = &entry.result_preview {
                                                                        (prev.as_str(), p.text, false)
                                                                    } else {
                                                                        (no_output.as_ref(), p.text_dim, false)
                                                                    };

                                                                    let q_pretty = !mcp.raw_log_boxes.contains(&(entry.id, 0));
                                                                    let r_pretty = !mcp.raw_log_boxes.contains(&(entry.id, 1));
                                                                    let q_kind = code_format::detect_kind(&entry.query, Some(&entry.engine));
                                                                    let r_kind = if out_is_err {
                                                                        ContentKind::Plain
                                                                    } else {
                                                                        code_format::detect_kind(out_txt, None)
                                                                    };

                                                                    ui.horizontal_top(|ui| {
                                                                        ui.spacing_mut().item_spacing.x = 0.0;

                                                                        // Left box: Query
                                                                        let q_act = detail_code_box(
                                                                            ui,
                                                                            p,
                                                                            col_w,
                                                                            ("mcp-det-q", entry.id),
                                                                            &t!("mcp.ui.full_query_title"),
                                                                            &entry.query,
                                                                            q_kind,
                                                                            q_pretty,
                                                                            p.text,
                                                                            mcp.copied_log_key.is_some_and(|(id, k, t)| id == entry.id && k == 0 && now < t),
                                                                        );
                                                                        if q_act.copy {
                                                                            let txt = if q_pretty {
                                                                                code_format::beautify(&entry.query, q_kind)
                                                                            } else {
                                                                                entry.query.clone()
                                                                            };
                                                                            ui.ctx().copy_text(txt);
                                                                            mcp.copied_log_key = Some((entry.id, 0, now + Duration::from_secs(2)));
                                                                        }
                                                                        if q_act.toggle_pretty {
                                                                            if q_pretty {
                                                                                mcp.raw_log_boxes.insert((entry.id, 0));
                                                                            } else {
                                                                                mcp.raw_log_boxes.remove(&(entry.id, 0));
                                                                            }
                                                                        }
                                                                        if q_act.expand {
                                                                            mcp.inspect_modal = Some(InspectModalState::for_log(
                                                                                entry.id,
                                                                                InspectPane::Query,
                                                                                q_pretty,
                                                                            ));
                                                                        }

                                                                        ui.add_space(col_gap);

                                                                        // Right box: Result / Error
                                                                        let r_act = detail_code_box(
                                                                            ui,
                                                                            p,
                                                                            col_w,
                                                                            ("mcp-det-r", entry.id),
                                                                            &t!("mcp.ui.result_error_title"),
                                                                            out_txt,
                                                                            r_kind,
                                                                            r_pretty,
                                                                            out_col,
                                                                            mcp.copied_log_key.is_some_and(|(id, k, t)| id == entry.id && k == 1 && now < t),
                                                                        );
                                                                        if r_act.copy {
                                                                            let txt = if r_pretty {
                                                                                code_format::beautify(out_txt, r_kind)
                                                                            } else {
                                                                                out_txt.to_string()
                                                                            };
                                                                            ui.ctx().copy_text(txt);
                                                                            mcp.copied_log_key = Some((entry.id, 1, now + Duration::from_secs(2)));
                                                                        }
                                                                        if r_act.toggle_pretty {
                                                                            if r_pretty {
                                                                                mcp.raw_log_boxes.insert((entry.id, 1));
                                                                            } else {
                                                                                mcp.raw_log_boxes.remove(&(entry.id, 1));
                                                                            }
                                                                        }
                                                                        if r_act.expand {
                                                                            mcp.inspect_modal = Some(InspectModalState::for_log(
                                                                                entry.id,
                                                                                InspectPane::Result,
                                                                                r_pretty,
                                                                            ));
                                                                        }
                                                                    });
                                                                });
                                                            });
                                                    }
                                                }
                                            });
                                        });
                                }
                            });
                        });
                });
            });
        });

    render_policy_modal(ui.ctx(), mcp, policy, &mut actions);
    render_config_modal(ui.ctx(), mcp, port, token, &mut actions);
    render_inspect_modal(ui.ctx(), p, mcp, &mut actions);

    actions
}

fn modal_backdrop(ctx: &egui::Context, id_salt: &str, open: &mut bool) -> bool {
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
        *open = false;
        return false;
    }
    let rect = ctx.content_rect();
    egui::Area::new(Id::unique(id_salt))
        .order(Order::Middle)
        .fixed_pos(rect.min)
        .show(ctx, |ui| {
            let r = ui.allocate_response(rect.size(), Sense::click());
            ui.painter()
                .rect_filled(rect, 0.0, Color32::from_black_alpha(120));
            if r.clicked() {
                *open = false;
            }
        });
    *open
}

fn render_policy_modal(
    ctx: &egui::Context,
    mcp: &mut McpState,
    current: McpApprovalPolicy,
    actions: &mut Vec<McpUiAction>,
) {
    if !mcp.show_policy_modal {
        return;
    }
    if !modal_backdrop(ctx, "mcp-policy-backdrop", &mut mcp.show_policy_modal) {
        return;
    }
    egui::Window::new(t!("mcp.ui.policy_modal_title").as_ref())
        .id(Id::unique("mcp-policy-window"))
        .title_bar(false)
        .order(Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .min_width(660.0)
        .max_width(660.0)
        .show(ctx, |ui| {
            let p = Palette::of(ui);
            Frame::new().inner_margin(Margin::same(10)).show(ui, |ui| {
            ui.vertical(|ui| {
                ui.set_width(624.0);
                ui.spacing_mut().item_spacing.y = 12.0;

                // Custom modal header (clean title + borderless close icon button)
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(t!("mcp.ui.policy_modal_title").as_ref())
                            .font(semibold(TextSize::MD))
                            .color(p.text),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if widgets::icon_button(ui, Icon::Close, &t!("mcp.ui.close")).clicked() {
                            mcp.show_policy_modal = false;
                        }
                    });
                });
                ui.separator();

                ui.label(
                    RichText::new(t!("mcp.ui.policy_modal_desc").as_ref())
                        .size(TextSize::XS)
                        .color(p.text_dim),
                );

                let grid_spacing = 12.0;
                // Each card has Margin::same(12) (24px) + up to 2px stroke (4px) = 28px horizontal chrome
                let card_inner_w = ((ui.available_width() - grid_spacing) * 0.5 - 28.0).max(240.0);

                egui::Grid::new("mcp-policy-grid")
                    .num_columns(2)
                    .spacing(vec2(grid_spacing, grid_spacing))
                    .show(ui, |ui| {
                        for (idx, pol) in McpApprovalPolicy::ALL.iter().enumerate() {
                            let selected = *pol == current;
                            let col = policy_color(p, *pol);
                            let card = Frame::new()
                                .fill(if selected { col.gamma_multiply(0.09) } else { p.panel_bg })
                                .corner_radius(Radius::LG)
                                .inner_margin(Margin::same(12))
                                .stroke(Stroke::new(
                                    if selected { 2.0 } else { 1.0 },
                                    if selected { col } else { p.border },
                                ))
                                .show(ui, |ui| {
                                    ui.vertical(|ui| {
                                        ui.set_width(card_inner_w);
                                        ui.set_height(124.0);
                                        ui.spacing_mut().item_spacing.y = 6.0;

                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new(pol.label())
                                                    .font(semibold(TextSize::MD))
                                                    .color(p.text),
                                            );
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if ui.radio(selected, "").clicked() {
                                                        actions.push(McpUiAction::SetPolicy(*pol));
                                                    }
                                                },
                                            );
                                        });

                                        badge(ui, &pol.short_tag(), col);

                                        ui.add(
                                            Label::new(
                                                RichText::new(pol.description())
                                                    .size(TextSize::XS)
                                                    .color(p.text_dim),
                                            )
                                            .wrap(),
                                        );

                                        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                                            ui.horizontal(|ui| {
                                                ui.label(
                                                    RichText::new(pol.db_rule_text())
                                                        .size(TextSize::XS)
                                                        .color(p.text_dim),
                                                );
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(egui::Align::Center),
                                                    |ui| {
                                                        ui.label(
                                                            RichText::new(pol.discovery_rule_text())
                                                                .size(TextSize::XS)
                                                                .color(p.added),
                                                        );
                                                    },
                                                );
                                            });
                                        });
                                    });
                                })
                                .response
                                .interact(Sense::click())
                                .pointer();

                            if card.clicked() {
                                actions.push(McpUiAction::SetPolicy(*pol));
                            }
                            if idx % 2 == 1 {
                                ui.end_row();
                            }
                        }
                    });

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(RichText::new(t!("mcp.ui.close").as_ref()).font(semibold(TextSize::SM)))
                                .min_size(vec2(84.0, 28.0)),
                        )
                        .pointer()
                        .clicked()
                    {
                        mcp.show_policy_modal = false;
                    }
                });
            });
            });
        });
}

fn render_config_modal(
    ctx: &egui::Context,
    mcp: &mut McpState,
    port: u16,
    token: &str,
    actions: &mut Vec<McpUiAction>,
) {
    if !mcp.show_config_modal {
        return;
    }
    if !modal_backdrop(ctx, "mcp-config-backdrop", &mut mcp.show_config_modal) {
        return;
    }
    egui::Window::new(t!("mcp.ui.mcp_settings").as_ref())
        .id(Id::unique("mcp-config-window"))
        .title_bar(false)
        .order(Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .min_width(560.0)
        .max_width(560.0)
        .show(ctx, |ui| {
            let p = Palette::of(ui);
            Frame::new().inner_margin(Margin::same(10)).show(ui, |ui| {
            ui.vertical(|ui| {
                ui.set_width(524.0);
                ui.spacing_mut().item_spacing.y = 10.0;

                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(t!("mcp.ui.mcp_settings").as_ref())
                            .font(semibold(TextSize::MD))
                            .color(p.text),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if widgets::icon_button(ui, Icon::Close, &t!("mcp.ui.close")).clicked() {
                            mcp.show_config_modal = false;
                        }
                    });
                });
                ui.separator();

                ui.horizontal(|ui| {
                    ui.label(RichText::new("HTTP / SSE Port:").font(semibold(TextSize::SM)).color(p.text));
                    ui.add(TextEdit::singleline(&mut mcp.port_input).desired_width(80.0));
                    if ui.button(t!("mcp.ui.save_port").as_ref()).pointer().clicked()
                        && let Ok(new_port) = mcp.port_input.trim().parse::<u16>()
                        && new_port >= 1024
                    {
                        actions.push(McpUiAction::SetPort(new_port));
                    }
                });

                let cfg_json = mcp_config_json(port, token);
                ui.label(
                    RichText::new(t!("mcp.ui.config_json_label").as_ref())
                        .size(TextSize::XS)
                        .color(p.text_dim),
                );
                let mut ro_text = cfg_json.clone();
                ui.add(
                    TextEdit::multiline(&mut ro_text)
                        .font(egui::TextStyle::Monospace)
                        .desired_rows(9)
                        .desired_width(f32::INFINITY),
                );
                ui.horizontal(|ui| {
                    let copied = mcp.copied_cfg_until.is_some_and(|t| Instant::now() < t);
                    if ui
                        .button(if copied {
                            t!("mcp.ui.copied").into_owned()
                        } else {
                            t!("mcp.ui.copy_json").into_owned()
                        })
                        .pointer()
                        .clicked()
                    {
                        ui.ctx().copy_text(cfg_json);
                        mcp.copied_cfg_until = Some(Instant::now() + Duration::from_secs(2));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(RichText::new(t!("mcp.ui.close").as_ref()).font(semibold(TextSize::SM)))
                                    .min_size(vec2(84.0, 28.0)),
                            )
                            .pointer()
                            .clicked()
                        {
                            mcp.show_config_modal = false;
                        }
                    });
                });
            });
            });
        });
}

fn mcp_config_json(port: u16, token: &str) -> String {
    format!(
        "{{\n  \"mcpServers\": {{\n    \"nightdb\": {{\n      \"serverUrl\": \"http://127.0.0.1:{port}/mcp/sse?token={token}\",\n      \"url\": \"http://127.0.0.1:{port}/api/mcp?token={token}\"\n    }}\n  }}\n}}"
    )
}

fn policy_color(p: Palette, pol: McpApprovalPolicy) -> Color32 {
    match pol {
        McpApprovalPolicy::RequireAll => p.modified,
        McpApprovalPolicy::AutoApproveReadOnly => p.added,
        McpApprovalPolicy::AutoApprove => p.deleted,
    }
}

fn badge(ui: &mut Ui, text: &str, color: Color32) {
    Frame::new()
        .fill(color.gamma_multiply(0.14))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(6, 2))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.4)))
        .show(ui, |ui| {
            ui.label(RichText::new(text).font(semibold(TextSize::XS)).color(color));
        });
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let head: String = s.chars().take(max.saturating_sub(1)).collect();
        format!("{head}…")
    }
}

fn policy_selector_card(ui: &mut Ui, p: Palette, policy: McpApprovalPolicy, full_width: bool) -> bool {
    let pol_col = policy_color(p, policy);
    let pol_resp = Frame::new()
        .fill(pol_col.gamma_multiply(0.08))
        .corner_radius(Radius::MD)
        .inner_margin(Margin::symmetric(14, 8))
        .stroke(Stroke::new(1.0, pol_col.gamma_multiply(0.45)))
        .show(ui, |ui| {
            if full_width {
                ui.set_width((ui.available_width()).max(120.0));
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 3.0;
                        ui.label(
                            RichText::new(t!("mcp.ui.approval_policy_label").as_ref())
                                .font(semibold(TextSize::XS))
                                .color(p.text_dim),
                        );
                        ui.label(
                            RichText::new(policy.label())
                                .font(semibold(TextSize::MD))
                                .color(p.text),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        ui.label(
                            RichText::new("▾")
                                .size(TextSize::MD)
                                .color(p.text_dim),
                        );
                        badge(ui, &policy.short_tag(), pol_col);
                    });
                });
            } else {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 3.0;
                        ui.label(
                            RichText::new(t!("mcp.ui.approval_policy_label").as_ref())
                                .font(semibold(TextSize::XS))
                                .color(p.text_dim),
                        );
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            ui.label(
                                RichText::new(policy.label())
                                    .font(semibold(TextSize::MD))
                                    .color(p.text),
                            );
                            badge(ui, &policy.short_tag(), pol_col);
                        });
                    });
                    ui.label(
                        RichText::new("▾")
                            .size(TextSize::MD)
                            .color(p.text_dim),
                    );
                });
            }
        })
        .response
        .interact(Sense::click())
        .pointer()
        .on_hover_text(t!("mcp.ui.approval_policy_tooltip").as_ref());
    pol_resp.clicked()
}

fn metric_cards_row(
    ui: &mut Ui,
    p: Palette,
    clients_count: usize,
    pending_count: usize,
    active_count: usize,
    total_requests: u64,
    card_w: f32,
) {
    metric_card(ui, p, &t!("mcp.ui.clients"), &clients_count.to_string(), p.accent, card_w);
    metric_card(
        ui,
        p,
        &t!("mcp.ui.pending"),
        &pending_count.to_string(),
        if pending_count == 0 { p.text_dim } else { p.modified },
        card_w,
    );
    metric_card(
        ui,
        p,
        &t!("mcp.ui.running"),
        &active_count.to_string(),
        if active_count == 0 { p.text_dim } else { p.added },
        card_w,
    );
    metric_card(ui, p, &t!("mcp.ui.queries"), &total_requests.to_string(), p.accent, card_w);
}

fn metric_card(ui: &mut Ui, p: Palette, label: &str, value: &str, accent: Color32, width: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 52.0), Sense::hover());
    ui.painter().rect(
        rect,
        Radius::MD,
        p.bg,
        Stroke::new(1.0, p.border),
        egui::StrokeKind::Inside,
    );
    ui.painter().text(
        pos2(rect.left() + 10.0, rect.top() + 15.0),
        Align2::LEFT_CENTER,
        label,
        semibold(TextSize::XS),
        p.text_dim,
    );
    ui.painter().text(
        pos2(rect.left() + 10.0, rect.top() + 36.0),
        Align2::LEFT_CENTER,
        value,
        semibold(TextSize::LG),
        accent,
    );
}

#[derive(Default)]
struct DetailBoxAction {
    copy: bool,
    expand: bool,
    toggle_pretty: bool,
}

#[allow(clippy::too_many_arguments)]
fn detail_code_box(
    ui: &mut Ui,
    p: Palette,
    col_w: f32,
    scroll_id: (&str, u64),
    title: &str,
    raw_text: &str,
    kind: ContentKind,
    pretty: bool,
    text_color: Color32,
    copied: bool,
) -> DetailBoxAction {
    let mut act = DetailBoxAction::default();
    let display_text = if pretty && kind != ContentKind::Plain {
        code_format::beautify(raw_text, kind)
    } else {
        raw_text.to_string()
    };

    ui.allocate_ui(vec2(col_w, 0.0), |ui| {
        ui.vertical(|ui| {
            ui.set_width(col_w);
            ui.spacing_mut().item_spacing.y = 6.0;

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(
                    RichText::new(title)
                        .font(semibold(TextSize::XS))
                        .color(p.text_dim),
                );
                if let Some(tag) = kind.badge_label() {
                    badge(ui, tag, p.accent);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let tip = if copied {
                        t!("mcp.ui.copied")
                    } else {
                        t!("mcp.ui.copy")
                    };
                    let icon = if copied { Icon::Check } else { Icon::Copy };
                    if widgets::icon_button(ui, icon, tip.as_ref()).clicked() {
                        act.copy = true;
                    }
                    if widgets::icon_button(ui, Icon::Maximize, &t!("mcp.ui.expand_detail_tooltip")).clicked() {
                        act.expand = true;
                    }
                    if kind != ContentKind::Plain {
                        let lbl = if pretty { "Pretty" } else { "Raw" };
                        if ui
                            .selectable_label(pretty, RichText::new(lbl).size(TextSize::XS))
                            .pointer()
                            .on_hover_text(t!("mcp.ui.toggle_pretty_tooltip").as_ref())
                            .clicked()
                        {
                            act.toggle_pretty = true;
                        }
                    }
                });
            });

            let frame_resp = Frame::new()
                .fill(p.bg)
                .corner_radius(Radius::MD)
                .inner_margin(Margin::same(10))
                .stroke(Stroke::new(1.0, p.border))
                .show(ui, |ui| {
                    let inner_w = (col_w - 22.0).max(120.0);
                    ui.set_min_width(inner_w);
                    ui.set_min_height(100.0);
                    ScrollArea::both()
                        .id_salt(scroll_id)
                        .max_height(210.0)
                        .show(ui, |ui| {
                            let job = code_format::highlight_code(
                                &display_text,
                                kind,
                                p,
                                TextSize::XS,
                                text_color,
                            );
                            ui.add(Label::new(job).wrap());
                        });
                })
                .response
                .interact(Sense::click());
            if frame_resp.double_clicked() {
                act.expand = true;
            }
        });
    });
    act
}

fn render_inspect_modal(
    ctx: &egui::Context,
    p: Palette,
    mcp: &mut McpState,
    actions: &mut Vec<McpUiAction>,
) {
    let Some(mut modal) = mcp.inspect_modal.take() else {
        return;
    };
    let mut open = true;
    if !modal_backdrop(ctx, "mcp-inspect-backdrop", &mut open) {
        return;
    }

    let now = Instant::now();
    let screen = ctx.content_rect();
    let modal_w = (screen.width() * 0.86).clamp(520.0, 1280.0);
    let modal_h = (screen.height() * 0.84).clamp(420.0, 880.0);
    let mut keep_open = true;

    egui::Window::new("mcp-inspect-modal")
        .title_bar(false)
        .resizable(false)
        .collapsible(false)
        .order(Order::Foreground)
        .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .fixed_size(vec2(modal_w, modal_h))
        .frame(
            Frame::new()
                .fill(p.panel_bg)
                .corner_radius(Radius::LG)
                .inner_margin(Margin::same(18))
                .stroke(Stroke::new(1.0, p.border)),
        )
        .show(ctx, |ui| {
            ui.set_width(modal_w - 36.0);
            ui.set_height(modal_h - 36.0);

            match modal.source {
                InspectSource::LogEntry(entry_id) => {
                    let Some(entry) = mcp.activity_log.iter().find(|e| e.id == entry_id).cloned() else {
                        keep_open = false;
                        return;
                    };
                    let no_output = t!("mcp.ui.no_output_rows");
                    let (out_txt, out_col, out_is_err) = if let Some(err) = &entry.error_message {
                        (err.as_str(), p.deleted, true)
                    } else if let Some(prev) = &entry.result_preview {
                        (prev.as_str(), p.text, false)
                    } else {
                        (no_output.as_ref(), p.text_dim, false)
                    };
                    let q_kind = code_format::detect_kind(&entry.query, Some(&entry.engine));
                    let r_kind = if out_is_err {
                        ContentKind::Plain
                    } else {
                        code_format::detect_kind(out_txt, None)
                    };

                    // Header
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        ui.label(
                            RichText::new(t!("mcp.ui.detail_modal_title").as_ref())
                                .font(semibold(TextSize::LG))
                                .color(p.text),
                        );
                        badge(ui, &entry.caller, p.accent);
                        badge(ui, &entry.server_name, p.text_dim);
                        if !entry.database_name.is_empty() && entry.database_name != "-" {
                            badge(ui, &entry.database_name, p.accent);
                        }
                        badge(ui, &entry.engine, p.text_dim);
                        ui.label(
                            RichText::new(t!(
                                "mcp.ui.detail_meta",
                                ts = entry.timestamp,
                                rows = entry.row_count,
                                ms = entry.duration_ms
                            ).as_ref())
                                .monospace()
                                .size(TextSize::XS)
                                .color(p.text_dim),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if widgets::icon_button(ui, Icon::Close, &t!("mcp.ui.close_esc")).clicked() {
                                keep_open = false;
                            }
                        });
                    });

                    ui.add_space(8.0);
                    render_reason_banner(ui, p, entry.reason.as_deref(), false);

                    // Pane switcher + toolbar
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        ui.spacing_mut().item_spacing.y = 6.0;
                        for (pane, lbl) in [
                            (InspectPane::Query, t!("mcp.ui.pane_query")),
                            (InspectPane::Result, t!("mcp.ui.pane_result")),
                            (InspectPane::Split, t!("mcp.ui.pane_split")),
                        ] {
                            if ui.selectable_label(modal.pane == pane, lbl.as_ref()).pointer().clicked() {
                                modal.pane = pane;
                                modal.search_match_idx = 0;
                            }
                        }
                        ui.separator();
                        if ui
                            .selectable_label(modal.pretty, "Pretty Print")
                            .pointer()
                            .clicked()
                        {
                            modal.pretty = !modal.pretty;
                            modal.search_match_idx = 0;
                        }
                        if ui
                            .selectable_label(modal.line_numbers, t!("mcp.ui.line_numbers").as_ref())
                            .pointer()
                            .clicked()
                        {
                            modal.line_numbers = !modal.line_numbers;
                        }
                        if ui
                            .selectable_label(modal.word_wrap, t!("mcp.ui.word_wrap").as_ref())
                            .pointer()
                            .clicked()
                        {
                            modal.word_wrap = !modal.word_wrap;
                        }

                        ui.separator();
                        widgets::filter_text_edit(
                            ui,
                            &mut modal.search_query,
                            Some(150.0),
                            |te| te.hint_text(t!("mcp.ui.search_hint").as_ref()),
                        );

                        let active_raw = match modal.pane {
                            InspectPane::Query => entry.query.as_str(),
                            InspectPane::Result | InspectPane::Split => out_txt,
                        };
                        let active_kind = match modal.pane {
                            InspectPane::Query => q_kind,
                            InspectPane::Result | InspectPane::Split => r_kind,
                        };
                        let active_display = if modal.pretty && active_kind != ContentKind::Plain {
                            code_format::beautify(active_raw, active_kind)
                        } else {
                            active_raw.to_string()
                        };

                        if !modal.search_query.trim().is_empty() {
                            let lower_t = active_display.to_ascii_lowercase();
                            let lower_q = modal.search_query.trim().to_ascii_lowercase();
                            let count = lower_t.match_indices(&lower_q).count();
                            let cur = if count == 0 { 0 } else { (modal.search_match_idx % count) + 1 };
                            ui.label(
                                RichText::new(format!("{cur}/{count}"))
                                    .monospace()
                                    .size(TextSize::XS)
                                    .color(if count == 0 { p.deleted } else { p.text_dim }),
                            );
                            if count > 0 {
                                if widgets::icon_button_bordered(
                                    ui,
                                    Icon::ChevronUp,
                                    "Previous match",
                                    20.0,
                                )
                                .clicked()
                                {
                                    modal.search_match_idx = (modal.search_match_idx + count - 1) % count;
                                }
                                if widgets::icon_button_bordered(
                                    ui,
                                    Icon::ChevronDown,
                                    "Next match",
                                    20.0,
                                )
                                .clicked()
                                {
                                    modal.search_match_idx = (modal.search_match_idx + 1) % count;
                                }
                            }
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let copied = modal.copied_until.is_some_and(|t| now < t);
                            let copy_lbl = if copied {
                                t!("mcp.ui.copied")
                            } else {
                                t!("mcp.ui.copy")
                            };
                            if widgets::icon_text_button(
                                ui,
                                if copied { Icon::Check } else { Icon::Copy },
                                copy_lbl.as_ref(),
                                false,
                                None,
                            )
                            .pointer()
                            .clicked()
                            {
                                ui.ctx().copy_text(active_display.clone());
                                modal.copied_until = Some(now + Duration::from_secs(2));
                            }
                            if entry.request_type == "execute_query"
                                && ui.button(t!("mcp.ui.open_in_query_tab").as_ref()).pointer().clicked()
                            {
                                actions.push(McpUiAction::OpenInQueryTab {
                                    server_id: entry.server_name.clone(),
                                    database: if entry.database_name == "-" {
                                        String::new()
                                    } else {
                                        entry.database_name.clone()
                                    },
                                    query: entry.query.clone(),
                                });
                            }
                        });
                    });

                    ui.add_space(8.0);

                    let avail_h = ui.available_height();
                    match modal.pane {
                        InspectPane::Query => {
                            let txt = if modal.pretty && q_kind != ContentKind::Plain {
                                code_format::beautify(&entry.query, q_kind)
                            } else {
                                entry.query.clone()
                            };
                            code_format::render_code_viewport(
                                ui,
                                p,
                                ("mcp-modal-q", entry.id),
                                &txt,
                                q_kind,
                                p.text,
                                modal.line_numbers,
                                modal.word_wrap,
                                &modal.search_query,
                                modal.search_match_idx,
                                avail_h,
                            );
                        }
                        InspectPane::Result => {
                            let txt = if modal.pretty && r_kind != ContentKind::Plain {
                                code_format::beautify(out_txt, r_kind)
                            } else {
                                out_txt.to_string()
                            };
                            code_format::render_code_viewport(
                                ui,
                                p,
                                ("mcp-modal-r", entry.id),
                                &txt,
                                r_kind,
                                out_col,
                                modal.line_numbers,
                                modal.word_wrap,
                                &modal.search_query,
                                modal.search_match_idx,
                                avail_h,
                            );
                        }
                        InspectPane::Split => {
                            let gap = 12.0;
                            let half_w = ((ui.available_width() - gap) * 0.5).max(200.0);
                            let q_txt = if modal.pretty && q_kind != ContentKind::Plain {
                                code_format::beautify(&entry.query, q_kind)
                            } else {
                                entry.query.clone()
                            };
                            let r_txt = if modal.pretty && r_kind != ContentKind::Plain {
                                code_format::beautify(out_txt, r_kind)
                            } else {
                                out_txt.to_string()
                            };
                            ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing.x = 0.0;
                                ui.allocate_ui(vec2(half_w, avail_h), |ui| {
                                    ui.vertical(|ui| {
                                        ui.label(
                                            RichText::new(t!("mcp.ui.query_upper").as_ref())
                                                .font(semibold(TextSize::XS))
                                                .color(p.text_dim),
                                        );
                                        ui.add_space(4.0);
                                        code_format::render_code_viewport(
                                            ui,
                                            p,
                                            ("mcp-modal-sq", entry.id),
                                            &q_txt,
                                            q_kind,
                                            p.text,
                                            modal.line_numbers,
                                            modal.word_wrap,
                                            &modal.search_query,
                                            modal.search_match_idx,
                                            (avail_h - 24.0).max(120.0),
                                        );
                                    });
                                });
                                ui.add_space(gap);
                                ui.allocate_ui(vec2(half_w, avail_h), |ui| {
                                    ui.vertical(|ui| {
                                        ui.label(
                                            RichText::new(t!("mcp.ui.result_upper").as_ref())
                                                .font(semibold(TextSize::XS))
                                                .color(p.text_dim),
                                        );
                                        ui.add_space(4.0);
                                        code_format::render_code_viewport(
                                            ui,
                                            p,
                                            ("mcp-modal-sr", entry.id),
                                            &r_txt,
                                            r_kind,
                                            out_col,
                                            modal.line_numbers,
                                            modal.word_wrap,
                                            &modal.search_query,
                                            modal.search_match_idx,
                                            (avail_h - 24.0).max(120.0),
                                        );
                                    });
                                });
                            });
                        }
                    }
                }
                InspectSource::PendingRequest(req_id) => {
                    let Some(req) = mcp.pending_requests.iter_mut().find(|r| r.id == req_id) else {
                        keep_open = false;
                        return;
                    };
                    let kind = code_format::detect_kind(&req.edited_query, Some(&req.engine));

                    // Header
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        ui.label(
                            RichText::new(t!("mcp.ui.review_modal_title").as_ref())
                                .font(semibold(TextSize::LG))
                                .color(p.modified),
                        );
                        badge(ui, &req.caller, p.accent);
                        badge(ui, &req.server_name, p.text_dim);
                        if !req.database_name.is_empty() && req.database_name != "-" {
                            badge(ui, &req.database_name, p.accent);
                        }
                        if let Some(tag) = kind.badge_label() {
                            badge(ui, tag, p.accent);
                        }
                        if req.edited_query != req.query_text {
                            badge(ui, &t!("mcp.ui.edited"), p.modified);
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if widgets::icon_button(ui, Icon::Close, &t!("mcp.ui.close_esc")).clicked() {
                                keep_open = false;
                            }
                        });
                    });

                    ui.add_space(8.0);
                    render_reason_banner(ui, p, req.reason.as_deref(), true);
                    let is_write = render_access_verdict(ui, p, req);
                    ui.add_space(4.0);
                    if let Some(warn) = &req.warning {
                        Frame::new()
                            .fill(p.deleted.gamma_multiply(0.12))
                            .corner_radius(Radius::SM)
                            .inner_margin(Margin::symmetric(10, 6))
                            .stroke(Stroke::new(1.0, p.deleted.gamma_multiply(0.5)))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(warn)
                                        .font(semibold(TextSize::XS))
                                        .color(p.deleted),
                                );
                            });
                        ui.add_space(4.0);
                    }

                    // Toolbar
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        if widgets::icon_text_button(
                            ui,
                            Icon::Format,
                            &t!("mcp.ui.beautify"),
                            false,
                            None,
                        )
                        .pointer()
                        .clicked()
                        {
                            req.edited_query = code_format::beautify(&req.edited_query, kind);
                        }
                        let edit_lbl = if modal.edit_mode {
                            t!("mcp.ui.syntax_preview")
                        } else {
                            t!("mcp.ui.edit_text")
                        };
                        if ui.selectable_label(modal.edit_mode, edit_lbl.as_ref()).pointer().clicked() {
                            modal.edit_mode = !modal.edit_mode;
                        }
                        if !modal.edit_mode {
                            if ui.selectable_label(modal.line_numbers, t!("mcp.ui.line_numbers").as_ref()).pointer().clicked() {
                                modal.line_numbers = !modal.line_numbers;
                            }
                            if ui.selectable_label(modal.word_wrap, t!("mcp.ui.word_wrap").as_ref()).pointer().clicked() {
                                modal.word_wrap = !modal.word_wrap;
                            }
                            widgets::filter_text_edit(
                                ui,
                                &mut modal.search_query,
                                Some(150.0),
                                |te| te.hint_text(t!("mcp.ui.search_hint").as_ref()),
                            );
                        }
                        if req.edited_query != req.query_text
                            && ui.button(t!("mcp.ui.restore_original").as_ref()).pointer().clicked()
                        {
                            req.edited_query = req.query_text.clone();
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let copied = modal.copied_until.is_some_and(|t| now < t);
                            let copy_lbl = if copied {
                                t!("mcp.ui.copied")
                            } else {
                                t!("mcp.ui.copy")
                            };
                            if widgets::icon_text_button(
                                ui,
                                if copied { Icon::Check } else { Icon::Copy },
                                copy_lbl.as_ref(),
                                false,
                                None,
                            )
                            .pointer()
                            .clicked()
                            {
                                ui.ctx().copy_text(req.edited_query.clone());
                                modal.copied_until = Some(now + Duration::from_secs(2));
                            }
                        });
                    });

                    ui.add_space(8.0);
                    let code_h = (ui.available_height() - 44.0).max(160.0);
                    if modal.edit_mode {
                        Frame::new()
                            .fill(p.bg)
                            .corner_radius(Radius::MD)
                            .inner_margin(Margin::same(10))
                            .stroke(Stroke::new(1.0, p.border))
                            .show(ui, |ui| {
                                ScrollArea::vertical()
                                    .id_salt(("mcp-modal-pend-edit", req.id))
                                    .max_height(code_h - 20.0)
                                    .show(ui, |ui| {
                                        ui.add(
                                            TextEdit::multiline(&mut req.edited_query)
                                                .font(egui::TextStyle::Monospace)
                                                .desired_width(f32::INFINITY)
                                                .desired_rows(20),
                                        );
                                    });
                            });
                    } else {
                        let shown = if modal.pretty && kind != ContentKind::Plain {
                            code_format::beautify(&req.edited_query, kind)
                        } else {
                            req.edited_query.clone()
                        };
                        code_format::render_code_viewport(
                            ui,
                            p,
                            ("mcp-modal-pend-view", req.id),
                            &shown,
                            kind,
                            p.text,
                            modal.line_numbers,
                            modal.word_wrap,
                            &modal.search_query,
                            modal.search_match_idx,
                            code_h,
                        );
                    }

                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let approve_btn = egui::Button::new(
                            RichText::new(t!(if is_write { "mcp.verdict.approve_write" } else { "mcp.ui.approve_and_run" }).as_ref())
                                .font(semibold(TextSize::SM))
                                .color(Color32::WHITE),
                        )
                        .fill(if is_write { p.deleted } else { p.added })
                        .corner_radius(Radius::MD)
                        .min_size(vec2(148.0, 30.0));
                        if ui.add(approve_btn).pointer().clicked() {
                            actions.push(McpUiAction::ApproveRequest(req.id));
                            keep_open = false;
                        }

                        let reject_btn = egui::Button::new(
                            RichText::new(t!("mcp.ui.reject").as_ref())
                                .font(semibold(TextSize::SM))
                                .color(p.deleted),
                        )
                        .fill(p.deleted.gamma_multiply(0.14))
                        .stroke(Stroke::new(1.0, p.deleted.gamma_multiply(0.5)))
                        .corner_radius(Radius::MD)
                        .min_size(vec2(100.0, 30.0));
                        if ui.add(reject_btn).pointer().clicked() {
                            actions.push(McpUiAction::RejectRequest(
                                req.id,
                                t!("mcp.server.rejected_reason").into_owned(),
                            ));
                            keep_open = false;
                        }
                    });
                }
            }
        });

    if keep_open {
        mcp.inspect_modal = Some(modal);
    }
}

/// Tells the approver whether the (possibly edited) script writes. Returns `true` for a write.
fn render_access_verdict(ui: &mut Ui, p: Palette, req: &PendingMcpRequest) -> bool {
    let Some(kind) = req.kind.filter(|_| req.request_type == "execute_query") else {
        return false;
    };
    let (text, color, size, is_write) = match classify_script(kind, &req.edited_query) {
        ScriptAccess::ReadOnly => (t!("mcp.verdict.read_only"), p.added, TextSize::SM, false),
        ScriptAccess::Write(op) => (t!("mcp.verdict.write", op = op), p.deleted, TextSize::XL, true),
        ScriptAccess::Unknown(what) => (
            t!("mcp.verdict.unknown", what = what),
            p.modified,
            TextSize::SM,
            false,
        ),
    };
    let (fill, text_color) = if is_write {
        (color, Color32::WHITE)
    } else {
        (color.gamma_multiply(0.12), color)
    };
    Frame::new()
        .fill(fill)
        .corner_radius(Radius::SM)
        .inner_margin(Margin::symmetric(12, 8))
        .stroke(Stroke::new(1.5, color))
        .show(ui, |ui| {
            if is_write {
                ui.set_min_width(ui.available_width());
            }
            ui.label(RichText::new(text.as_ref()).font(semibold(size)).color(text_color));
        });
    is_write
}

fn render_reason_banner(ui: &mut Ui, p: Palette, reason: Option<&str>, show_missing: bool) {
    let trimmed = reason.map(str::trim).filter(|s| !s.is_empty());
    if let Some(text) = trimmed {
        Frame::new()
            .fill(p.accent.gamma_multiply(0.08))
            .corner_radius(Radius::SM)
            .inner_margin(Margin::symmetric(10, 6))
            .stroke(Stroke::new(1.0, p.accent.gamma_multiply(0.3)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(t!("mcp.ui.agent_reason").as_ref())
                            .font(semibold(TextSize::XS))
                            .color(p.accent),
                    );
                    ui.add(
                        Label::new(
                            RichText::new(text)
                                .size(TextSize::XS)
                                .color(p.text),
                        )
                        .wrap(),
                    );
                });
            });
    } else if show_missing {
        Frame::new()
            .fill(p.control)
            .corner_radius(Radius::SM)
            .inner_margin(Margin::symmetric(10, 5))
            .stroke(Stroke::new(1.0, p.border))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(t!("mcp.ui.agent_reason").as_ref())
                            .font(semibold(TextSize::XS))
                            .color(p.text_dim),
                    );
                    ui.label(
                        RichText::new(t!("mcp.ui.no_reason_provided").as_ref())
                            .italics()
                            .size(TextSize::XS)
                            .color(p.text_dim),
                    );
                });
            });
    }
}
