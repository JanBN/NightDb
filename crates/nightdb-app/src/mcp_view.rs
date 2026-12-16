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
        }
    }
}

pub fn render_mcp_tab(
    ui: &mut Ui,
    mcp: &mut McpState,
    port: u16,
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
                            let tip = if copied { "Skopírované!" } else { "Kopírovať URL" };
                            let icon = if copied { Icon::Check } else { Icon::Copy };
                            if widgets::icon_button(ui, icon, tip).clicked() {
                                ui.ctx().copy_text(endpoint_url.clone());
                                mcp.copied_url_until = Some(now + Duration::from_secs(2));
                            }
                        });
                    });

                // Right-aligned actions using right-to-left layout (no hardcoded width guesses)
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;

                    // Zapnúť / Vypnúť
                    let (btn_label, btn_fill, btn_stroke, btn_fg) = if mcp.enabled {
                        (
                            "Vypnúť",
                            p.deleted.gamma_multiply(0.14),
                            p.deleted.gamma_multiply(0.55),
                            p.deleted,
                        )
                    } else {
                        ("Zapnúť", p.added, p.added, Color32::WHITE)
                    };
                    let toggle_btn = egui::Button::new(
                        RichText::new(btn_label).font(semibold(TextSize::SM)).color(btn_fg),
                    )
                    .fill(btn_fill)
                    .stroke(Stroke::new(1.0, btn_stroke))
                    .corner_radius(Radius::MD)
                    .min_size(vec2(84.0, 28.0));
                    if ui.add(toggle_btn).pointer().clicked() {
                        actions.push(McpUiAction::ToggleServer);
                    }

                    // Copy Nastavenie MCP (JSON) — placed before Nastavenie MCP so it appears to its right
                    let copied_cfg = mcp.copied_cfg_until.is_some_and(|t| now < t);
                    let cfg_tip = if copied_cfg {
                        "Skopírované!"
                    } else {
                        "Kopírovať nastavenie MCP (JSON)"
                    };
                    let cfg_icon = if copied_cfg { Icon::Check } else { Icon::Copy };
                    if widgets::icon_button_tinted(
                        ui,
                        cfg_icon,
                        cfg_tip,
                        copied_cfg.then_some(p.added),
                    )
                    .clicked()
                    {
                        ui.ctx().copy_text(mcp_config_json(port));
                        mcp.copied_cfg_until = Some(now + Duration::from_secs(2));
                    }

                    // Nastavenie MCP
                    if widgets::icon_text_button(ui, Icon::Settings, "Nastavenie MCP", false, None)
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
                                            metric_card(ui, p, "KLIENTI", &clients_count.to_string(), p.accent, card_w);
                                            metric_card(
                                                ui,
                                                p,
                                                "ČAKAJÚCE",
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
                                                "PRÁVE BEŽÍ",
                                                &active_count.to_string(),
                                                if active_count == 0 { p.text_dim } else { p.added },
                                                card_w,
                                            );
                                            metric_card(ui, p, "DOPYTY", &total_requests.to_string(), p.accent, card_w);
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
                                            RichText::new("MCP SERVER JE ZASTAVENÝ")
                                                .font(semibold(TextSize::SM))
                                                .color(p.modified),
                                        );
                                        ui.label(
                                            RichText::new(
                                                "AI agenti sa nemôžu pripojiť ani spúšťať príkazy. Kliknite na Zapnúť server, keď potrebujete sprístupniť databázy.",
                                            )
                                            .size(TextSize::SM)
                                            .color(p.text_dim),
                                        );
                                    });
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        let btn = egui::Button::new(
                                            RichText::new("Zapnúť server")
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
                                        RichText::new(format!(
                                            "PRÁVE BEŽIACE DOPYTY V DATABÁZE ({})",
                                            mcp.active_executions.len()
                                        ))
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
                                                                RichText::new(format!("Beží {secs:.1}s"))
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
                                            RichText::new(format!(
                                                "ČAKAJÚCE ŽIADOSTI O SCHVÁLENIE ({})",
                                                mcp.pending_requests.len()
                                            ))
                                            .font(semibold(TextSize::SM))
                                            .color(p.modified),
                                        );
                                        if mcp.pending_requests.len() > 1 {
                                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                ui.spacing_mut().item_spacing.x = 8.0;
                                                let app_all = egui::Button::new(
                                                    RichText::new("Schváliť všetky")
                                                        .font(semibold(TextSize::XS))
                                                        .color(Color32::WHITE),
                                                )
                                                .fill(p.added)
                                                .corner_radius(Radius::SM);
                                                if ui.add(app_all).pointer().clicked() {
                                                    actions.push(McpUiAction::ApproveAll);
                                                }
                                                let rej_all = egui::Button::new(
                                                    RichText::new("Zamietnuť všetky")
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
                                                        badge(ui, &format!("Od: {}", req.caller), p.accent);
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
                                                        let time_txt = format!("{} (pred {secs}s)", req.timestamp);
                                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                            ui.label(
                                                                RichText::new(time_txt)
                                                                    .monospace()
                                                                    .size(TextSize::XS)
                                                                    .color(p.text_dim),
                                                            );
                                                        });
                                                    });

                                                    if let Some(reason) = &req.reason
                                                        && !reason.trim().is_empty()
                                                    {
                                                        Frame::new()
                                                            .fill(p.accent.gamma_multiply(0.08))
                                                            .corner_radius(Radius::SM)
                                                            .inner_margin(Margin::symmetric(10, 6))
                                                            .stroke(Stroke::new(1.0, p.accent.gamma_multiply(0.3)))
                                                            .show(ui, |ui| {
                                                                ui.horizontal(|ui| {
                                                                    ui.label(
                                                                        RichText::new("Dôvod agenta:")
                                                                            .font(semibold(TextSize::XS))
                                                                            .color(p.accent),
                                                                    );
                                                                    ui.add(
                                                                        Label::new(
                                                                            RichText::new(reason)
                                                                                .size(TextSize::XS)
                                                                                .color(p.text),
                                                                        )
                                                                        .wrap(),
                                                                    );
                                                                });
                                                            });
                                                    }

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
                                                        ui.horizontal(|ui| {
                                                            ui.label(
                                                                RichText::new("SQL / Mongo príkaz (môžete pred schválením upraviť):")
                                                                    .size(TextSize::XS)
                                                                    .color(p.text_dim),
                                                            );
                                                            if req.edited_query != req.query_text {
                                                                badge(ui, "Upravené", p.modified);
                                                            }
                                                        });
                                                        ui.add(
                                                            TextEdit::multiline(&mut req.edited_query)
                                                                .font(egui::TextStyle::Monospace)
                                                                .desired_rows(4)
                                                                .desired_width(f32::INFINITY),
                                                        );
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
                                                            RichText::new("Schváliť a spustiť")
                                                                .font(semibold(TextSize::SM))
                                                                .color(Color32::WHITE),
                                                        )
                                                        .fill(p.added)
                                                        .corner_radius(Radius::MD)
                                                        .min_size(vec2(138.0, 28.0));
                                                        if ui.add(approve_btn).pointer().clicked() {
                                                            actions.push(McpUiAction::ApproveRequest(req.id));
                                                        }

                                                        let reject_btn = egui::Button::new(
                                                            RichText::new("Zamietnuť")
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
                                                                "Zamietnuté používateľom v NightDB".to_string(),
                                                            ));
                                                        }

                                                        if req.request_type == "execute_query" {
                                                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                                if ui.button("Otvoriť v Query Tabe").pointer().clicked() {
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
                                            RichText::new("ŽIVÝ MONITOR A DENNÍK DOPYTOV MCP")
                                                .font(semibold(TextSize::SM))
                                                .color(p.text),
                                        );
                                        badge(ui, &mcp.activity_log.len().to_string(), p.accent);
                                    });
                                    ui.add(
                                        Label::new(
                                            RichText::new("Reálny prehľad kto, kedy a aké query odoslal na databázu (kliknutím na riadok zobrazíte detail)")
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
                                    ui.add(
                                        TextEdit::singleline(&mut mcp.log_filter_text)
                                            .hint_text("Filtrovať dopyty / volajúceho…")
                                            .desired_width(220.0),
                                    );
                                    for (flt, lbl) in [
                                        (McpLogFilter::All, "Všetko"),
                                        (McpLogFilter::DbOnly, "Iba DB"),
                                        (McpLogFilter::DiscoveryOnly, "Zoznam serverov"),
                                    ] {
                                        let active = mcp.log_filter_kind == flt;
                                        if ui.selectable_label(active, lbl).pointer().clicked() {
                                            mcp.log_filter_kind = flt;
                                        }
                                    }
                                    if !mcp.activity_log.is_empty() {
                                        if widgets::icon_text_button(
                                            ui,
                                            Icon::ExpandAll,
                                            "Rozbaliť všetko",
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
                                            "Zbaliť všetko",
                                            false,
                                            None,
                                        )
                                        .pointer()
                                        .clicked()
                                        {
                                            mcp.expanded_log_ids.clear();
                                        }
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            if ui.button("Vymazať").pointer().clicked() {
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
                                            RichText::new("Zatiaľ neboli zaznamenané žiadne dopyty cez MCP.")
                                                .font(semibold(TextSize::MD))
                                                .color(p.text_dim),
                                        );
                                        ui.label(
                                            RichText::new("Keď AI agent pošle dopyt, okamžite sa zobrazí v tomto monitore.")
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
                                    let fixed_sum = w_time
                                        + w_caller
                                        + w_status
                                        + w_server
                                        + w_engine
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
                                                    (w_time, "ČAS", Align2::LEFT_CENTER),
                                                    (w_caller, "VOLAJÚCI (AGENT)", Align2::LEFT_CENTER),
                                                    (w_status, "STAV", Align2::LEFT_CENTER),
                                                    (w_server, "CIEĽOVÝ SERVER", Align2::LEFT_CENTER),
                                                    (w_engine, "ENGINE / DB", Align2::LEFT_CENTER),
                                                    (w_query, "DOPYT / AKCIA", Align2::LEFT_CENTER),
                                                    (w_rows, "RIADKOV", Align2::RIGHT_CENTER),
                                                    (w_dur, "TRVANIE", Align2::RIGHT_CENTER),
                                                    (w_detail, "DETAIL", Align2::CENTER_CENTER),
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
                                                        title,
                                                        semibold(TextSize::XS),
                                                        p.text_dim,
                                                    );
                                                    hx += cw;
                                                }

                                                for entry in &filtered {
                                                    let is_expanded = mcp.expanded_log_ids.contains(&entry.id);
                                                    let (status_lbl, status_col) = match entry.status {
                                                        McpLogStatus::Approved => ("Schválené", p.added),
                                                        McpLogStatus::AutoApproved => ("Auto-Schválené", p.added),
                                                        McpLogStatus::Rejected => ("Zamietnuté", p.deleted),
                                                        McpLogStatus::Stopped => ("Zastavené", p.modified),
                                                        McpLogStatus::Error => ("Chyba", p.deleted),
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

                                                    // ČAS
                                                    ui.painter().text(
                                                        pos2(cx, ry),
                                                        Align2::LEFT_CENTER,
                                                        &entry.timestamp,
                                                        egui::FontId::monospace(TextSize::XS),
                                                        p.text_dim,
                                                    );
                                                    cx += w_time;

                                                    // VOLAJÚCI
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

                                                    // STAV pill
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

                                                    // CIEĽOVÝ SERVER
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
                                                                            RichText::new(format!("Volajúci: {}", entry.caller))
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
                                                                            RichText::new(format!("Typ: {}", entry.request_type))
                                                                                .monospace()
                                                                                .size(TextSize::XS)
                                                                                .color(p.text_dim),
                                                                        );
                                                                        ui.label(
                                                                            RichText::new(format!("Server: {}", entry.server_name))
                                                                                .font(semibold(TextSize::XS))
                                                                                .color(p.text),
                                                                        );
                                                                        if !entry.database_name.is_empty() {
                                                                            ui.label(
                                                                                RichText::new(format!("Databáza: {}", entry.database_name))
                                                                                    .font(semibold(TextSize::XS))
                                                                                    .color(p.accent),
                                                                            );
                                                                        }
                                                                        ui.label(
                                                                            RichText::new(format!("Čas: {}", entry.timestamp))
                                                                                .monospace()
                                                                                .size(TextSize::XS)
                                                                                .color(p.text_dim),
                                                                        );

                                                                        if entry.request_type == "execute_query"
                                                                            && let Some(conn) = connections.iter().find(|c| c.name == entry.server_name)
                                                                        {
                                                                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                                                if ui.button("Otvoriť v Tabe").pointer().clicked() {
                                                                                    actions.push(McpUiAction::OpenInQueryTab {
                                                                                        server_id: conn.id.clone(),
                                                                                        database: entry.database_name.clone(),
                                                                                        query: entry.query.clone(),
                                                                                    });
                                                                                }
                                                                            });
                                                                        }
                                                                    });

                                                                    // 2-column detail boxes with explicit gutter and corner copy buttons
                                                                    let col_gap = 14.0;
                                                                    let col_w = ((ui.available_width() - col_gap) * 0.5).max(160.0);
                                                                    let (out_txt, out_col) = if let Some(err) = &entry.error_message {
                                                                        (err.as_str(), p.deleted)
                                                                    } else if let Some(prev) = &entry.result_preview {
                                                                        (prev.as_str(), p.text)
                                                                    } else {
                                                                        ("Príkaz prebehol bez výstupných riadkov.", p.text_dim)
                                                                    };

                                                                    ui.horizontal_top(|ui| {
                                                                        ui.spacing_mut().item_spacing.x = 0.0;

                                                                        // Left box: Query
                                                                        if detail_copy_box(
                                                                            ui,
                                                                            p,
                                                                            col_w,
                                                                            ("mcp-det-q", entry.id),
                                                                            "CELÉ ZNENIE DOPYTU:",
                                                                            &entry.query,
                                                                            p.text,
                                                                            mcp.copied_log_key.is_some_and(|(id, k, t)| id == entry.id && k == 0 && now < t),
                                                                        ) {
                                                                            ui.ctx().copy_text(entry.query.clone());
                                                                            mcp.copied_log_key = Some((entry.id, 0, now + Duration::from_secs(2)));
                                                                        }

                                                                        ui.add_space(col_gap);

                                                                        // Right box: Result / Error
                                                                        if detail_copy_box(
                                                                            ui,
                                                                            p,
                                                                            col_w,
                                                                            ("mcp-det-r", entry.id),
                                                                            "VÝSLEDOK / CHYBOVÁ ODPOVEĎ:",
                                                                            out_txt,
                                                                            out_col,
                                                                            mcp.copied_log_key.is_some_and(|(id, k, t)| id == entry.id && k == 1 && now < t),
                                                                        ) {
                                                                            ui.ctx().copy_text(out_txt.to_string());
                                                                            mcp.copied_log_key = Some((entry.id, 1, now + Duration::from_secs(2)));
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
    render_config_modal(ui.ctx(), mcp, port, &mut actions);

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
    egui::Window::new("PRAVIDLO SCHVAĽOVANIA DOPYTOV (POLICY)")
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
                        RichText::new("PRAVIDLO SCHVAĽOVANIA DOPYTOV (POLICY)")
                            .font(semibold(TextSize::MD))
                            .color(p.text),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if widgets::icon_button(ui, Icon::Close, "Zavrieť").clicked() {
                            mcp.show_policy_modal = false;
                        }
                    });
                });
                ui.separator();

                ui.label(
                    RichText::new("Definuje, ktoré príkazy môžu AI agenti spustiť ihneď a kedy MCP server vyžaduje vaše manuálne potvrdenie.")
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

                                        badge(ui, pol.short_tag(), col);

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
                            egui::Button::new(RichText::new("Zavrieť").font(semibold(TextSize::SM)))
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
    actions: &mut Vec<McpUiAction>,
) {
    if !mcp.show_config_modal {
        return;
    }
    if !modal_backdrop(ctx, "mcp-config-backdrop", &mut mcp.show_config_modal) {
        return;
    }
    egui::Window::new("Nastavenie MCP")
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
                        RichText::new("Nastavenie MCP")
                            .font(semibold(TextSize::MD))
                            .color(p.text),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if widgets::icon_button(ui, Icon::Close, "Zavrieť").clicked() {
                            mcp.show_config_modal = false;
                        }
                    });
                });
                ui.separator();

                ui.horizontal(|ui| {
                    ui.label(RichText::new("HTTP / SSE Port:").font(semibold(TextSize::SM)).color(p.text));
                    ui.add(TextEdit::singleline(&mut mcp.port_input).desired_width(80.0));
                    if ui.button("Uložiť port").pointer().clicked()
                        && let Ok(new_port) = mcp.port_input.trim().parse::<u16>()
                        && new_port >= 1024
                    {
                        actions.push(McpUiAction::SetPort(new_port));
                    }
                });

                let cfg_json = mcp_config_json(port);
                ui.label(
                    RichText::new("Konfigurácia JSON pre Antigravity / Cursor / Claude:")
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
                        .button(if copied { "Skopírované!" } else { "Kopírovať JSON" })
                        .pointer()
                        .clicked()
                    {
                        ui.ctx().copy_text(cfg_json);
                        mcp.copied_cfg_until = Some(Instant::now() + Duration::from_secs(2));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(RichText::new("Zavrieť").font(semibold(TextSize::SM)))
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

fn mcp_config_json(port: u16) -> String {
    format!(
        "{{\n  \"mcpServers\": {{\n    \"nightdb\": {{\n      \"serverUrl\": \"http://127.0.0.1:{port}/mcp/sse\",\n      \"url\": \"http://127.0.0.1:{port}/api/mcp\"\n    }}\n  }}\n}}"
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
                            RichText::new("PRAVIDLO SCHVAĽOVANIA")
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
                        badge(ui, policy.short_tag(), pol_col);
                    });
                });
            } else {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 3.0;
                        ui.label(
                            RichText::new("PRAVIDLO SCHVAĽOVANIA")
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
                            badge(ui, policy.short_tag(), pol_col);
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
        .on_hover_text("Kliknutím zmeníte pravidlo schvaľovania dopytov");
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
    metric_card(ui, p, "KLIENTI", &clients_count.to_string(), p.accent, card_w);
    metric_card(
        ui,
        p,
        "ČAKAJÚCE",
        &pending_count.to_string(),
        if pending_count == 0 { p.text_dim } else { p.modified },
        card_w,
    );
    metric_card(
        ui,
        p,
        "PRÁVE BEŽÍ",
        &active_count.to_string(),
        if active_count == 0 { p.text_dim } else { p.added },
        card_w,
    );
    metric_card(ui, p, "DOPYTY", &total_requests.to_string(), p.accent, card_w);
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

#[allow(clippy::too_many_arguments)]
fn detail_copy_box(
    ui: &mut Ui,
    p: Palette,
    col_w: f32,
    scroll_id: (&str, u64),
    title: &str,
    text: &str,
    text_color: Color32,
    copied: bool,
) -> bool {
    let mut copy_clicked = false;
    ui.allocate_ui(vec2(col_w, 0.0), |ui| {
        ui.vertical(|ui| {
            ui.set_width(col_w);
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.label(
                RichText::new(title)
                    .font(semibold(TextSize::XS))
                    .color(p.text_dim),
            );
            Frame::new()
                .fill(p.panel_bg)
                .corner_radius(Radius::MD)
                .inner_margin(Margin::same(10))
                .stroke(Stroke::new(1.0, p.border))
                .show(ui, |ui| {
                    let inner_w = (col_w - 22.0).max(120.0);
                    ui.set_min_width(inner_w);
                    ui.set_min_height(100.0);
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let text_w = (inner_w - 30.0).max(90.0);
                        ui.allocate_ui(vec2(text_w, 0.0), |ui| {
                            ScrollArea::vertical()
                                .id_salt(scroll_id)
                                .max_height(180.0)
                                .show(ui, |ui| {
                                    ui.set_width(text_w);
                                    ui.add(
                                        Label::new(
                                            RichText::new(text)
                                                .monospace()
                                                .size(TextSize::XS)
                                                .color(text_color),
                                        )
                                        .wrap(),
                                    );
                                });
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                            let tip = if copied { "Skopírované!" } else { "Kopírovať" };
                            let icon = if copied { Icon::Check } else { Icon::Copy };
                            if widgets::icon_button(ui, icon, tip).clicked() {
                                copy_clicked = true;
                            }
                        });
                    });
                });
        });
    });
    copy_clicked
}
