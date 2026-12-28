#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Native multi-room desktop client for RadRust VPN.
//!
//! Hosting is intentionally absent here: only `radrust-hub.exe` on a VPS or
//! other reachable machine creates a room. This window adds rooms by IP/domain
//! and can keep several rooms connected at once, each with its own roster,
//! latency graph and optional Wintun data plane. The compact dark layout
//! follows the installed Radmin VPN reference.

use std::collections::HashSet;
use std::ffi::c_void;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, CursorIcon, FontData, FontDefinitions, FontFamily,
    FontId, Frame, Id, Layout, Margin, Order, Pos2, Rect, Response, RichText, ScrollArea, Sense,
    Shape, Stroke, StrokeKind, TextEdit, Ui, Vec2, ViewportCommand,
};
use radrust::client::{normalize_room_address, DEFAULT_HUB_PORT};
use radrust::diagnostics::{DiagnosticKind, DiagnosticPhase, DiagnosticRoute, PeerDiagnostic};
use radrust::gui_backend::{BackendCmd, GuiBackend, GuiModel, SavedNetwork};
use radrust::health::{
    evaluate_health, evaluate_port, listener_label, port_positive, Finding, HealthFilter,
    HealthSeverity, LocalDiagnostic, TcpProbeOutcome,
};
use radrust::ports::{parse_tcp_port_input, PortListenerState};
use radrust::state::{Counters, PeerView, ProbeOutcome, Snapshot};
use radrust::topology::{
    jitter_from_history, radial_layout, TopologyEdge, TopologyEdgeSample, TopologyEdgeState,
    TopologyNode, TopologyRoute, TopologySnapshot,
};

include!("radrust_gui/theme.rs");
include!("radrust_gui/topology_view.rs");

// Hierarchy through geometry: the room is the primary container, while
// participants live in a shorter, borderless and indented list inside it.
const ROOM_HEADER_H: f32 = 52.0;
const ROOM_HEADER_PAD_Y: f32 = 6.0;
const ROOM_AVATAR_D: f32 = 28.0;
const PEER_LIST_INSET_LEFT: f32 = 12.0;
const PEER_LIST_INSET_RIGHT: f32 = 12.0;
const PEER_ROW_H: f32 = 48.0;
const PEER_AVATAR_D: f32 = 28.0;
const PEER_AVATAR_GAP: f32 = 10.0;
const PEER_LINE_H: f32 = 19.0;
const PEER_RIGHT_W: f32 = 112.0;
const PEER_ROW_EDGE_PAD: f32 = 8.0;

fn rooms_word(n: usize) -> &'static str {
    let n10 = n % 10;
    let n100 = n % 100;
    if n10 == 1 && n100 != 11 {
        "комната"
    } else if (2..=4).contains(&n10) && !(10..=20).contains(&n100) {
        "комнаты"
    } else {
        "комнат"
    }
}

fn peers_word(n: usize) -> &'static str {
    let n10 = n % 10;
    let n100 = n % 100;
    if n10 == 1 && n100 != 11 {
        "участник"
    } else if (2..=4).contains(&n10) && !(10..=20).contains(&n100) {
        "участника"
    } else {
        "участников"
    }
}

#[derive(Clone, PartialEq, Eq)]
enum Modal {
    None,
    Add,
    Settings,
    About,
    WintunLicense,
    Forget,
    RoomInfo(String),
    Topology(String),
}

struct AddForm {
    address: String,
    display_name: String,
    use_tun: bool,
    error: Option<String>,
}

// Copy feedback is a single restrained colour confirmation: hold bright green,
// then let only the address return to its neutral colour.
const COPY_FEEDBACK_HOLD: Duration = Duration::from_millis(850);
const COPY_FEEDBACK_FADE: Duration = Duration::from_millis(120);
const COPY_FX_DURATION: Duration = Duration::from_millis(970);

struct CopyFeedback {
    room_id: String,
    peer_ip: String,
    started: Instant,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ToastTone {
    Info,
    Success,
    Warning,
}

impl ToastTone {
    fn duration(self) -> Duration {
        match self {
            Self::Success | Self::Info => Duration::from_millis(2_400),
            Self::Warning => Duration::from_millis(4_000),
        }
    }
}

#[derive(Clone)]
struct Toast {
    message: String,
    tone: ToastTone,
    started: Instant,
}

#[derive(Clone, Copy)]
enum PeerMenuChoice {
    CopyIp,
    Ping,
    Forwarding,
    RetryP2p,
    Dismiss,
}

struct PeerRow<'a> {
    room_id: &'a str,
    name: &'a str,
    ip: &'a str,
    is_self: bool,
    mode: &'a str,
    latency_ms: Option<u32>,
    history: &'a [u16],
    p2p_attempts: u32,
    p2p_next_retry_at_ms: Option<u64>,
    diagnostic: Option<&'a PeerDiagnostic>,
    ping_diagnostic: Option<&'a PeerDiagnostic>,
    forwarding_diagnostic: Option<&'a PeerDiagnostic>,
    probe_outcomes: &'a [ProbeOutcome],
}

fn with_alpha(color: Color32, alpha: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(
        color.r(),
        color.g(),
        color.b(),
        (alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
    )
}

/// A small, crisp check shared by copy confirmation and successful checks.
fn paint_check_mark(painter: &egui::Painter, center: Pos2, size: f32, color: Color32) {
    let first = center + Vec2::new(-0.42 * size, 0.02 * size);
    let elbow = center + Vec2::new(-0.10 * size, 0.33 * size);
    let end = center + Vec2::new(0.46 * size, -0.32 * size);
    let stroke = Stroke::new((size * 0.17).max(1.45), color);
    painter.line_segment([first, elbow], stroke);
    painter.line_segment([elbow, end], stroke);
}

// Completion uses a plain line glyph, without coloured badge circles or glows.
fn paint_completion_glyph(
    painter: &egui::Painter,
    rect: Rect,
    phase: DiagnosticPhase,
    tone: Color32,
) {
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.30;
    let stroke = Stroke::new(1.6_f32.max(r * 0.20), tone);
    match phase {
        DiagnosticPhase::Passed => paint_check_mark(painter, c, r * 1.55, tone),
        DiagnosticPhase::Partial => {
            painter.line_segment(
                [c + Vec2::new(0.0, -r * 0.72), c + Vec2::new(0.0, r * 0.12)],
                stroke,
            );
            painter.circle_filled(c + Vec2::new(0.0, r * 0.68), stroke.width * 0.52, tone);
        }
        DiagnosticPhase::Failed => {
            let s = r * 0.58;
            painter.line_segment([c + Vec2::new(-s, -s), c + Vec2::new(s, s)], stroke);
            painter.line_segment([c + Vec2::new(s, -s), c + Vec2::new(-s, s)], stroke);
        }
        DiagnosticPhase::Cancelled => {
            painter.line_segment(
                [c + Vec2::new(-r * 0.58, 0.0), c + Vec2::new(r * 0.58, 0.0)],
                stroke,
            );
        }
        DiagnosticPhase::Running => {}
    }
}

// Plain text menu rows: neutral hover fill, no coloured icons or accent bars.
fn menu_item(ui: &mut Ui, label: &str, enabled: bool, shortcut: Option<&str>) -> Response {
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(220.0, 30.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let hovered = enabled && response.hovered();
    if hovered {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(RADIUS_SMALL), SURFACE_HOVER);
    }
    ui.painter().text(
        Pos2::new(rect.left() + 10.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        regular_font(12.5),
        if !enabled {
            TEXT_MUTED
        } else if hovered {
            TEXT_PRIMARY
        } else {
            TEXT_SECONDARY
        },
    );
    if let Some(shortcut) = shortcut {
        ui.painter().text(
            Pos2::new(rect.right() - 10.0, rect.center().y),
            Align2::RIGHT_CENTER,
            shortcut,
            FontId::monospace(10.0),
            TEXT_MUTED,
        );
    }
    if enabled {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    }
}

fn rtt_text(ms: u32) -> String {
    if ms == 0 {
        "<1".to_string()
    } else {
        ms.to_string()
    }
}

fn paint_route_badge(ui: &mut Ui, mode: &str, attempts: u32, next_retry_at_ms: Option<u64>) {
    let direct = mode == "direct";
    let hint = if direct {
        "Прямое зашифрованное соединение с участником, минуя хаб".to_string()
    } else if attempts == 0 {
        "Трафик идёт через хаб комнаты: прямой P2P-канал пока не установлен".to_string()
    } else if let Some(next_at) = next_retry_at_ms {
        let remaining_ms = next_at.saturating_sub(radrust::util::now_ms());
        let seconds = remaining_ms.div_ceil(1000).max(1);
        format!("P2P пока недоступен: попытка №{attempts}, следующая примерно через {seconds} с. Трафик идёт через relay хаба.")
    } else {
        format!(
            "Идёт попытка прямого P2P-соединения №{attempts}; трафик пока идёт через relay хаба."
        )
    };
    ui.label(label_semi(
        if direct { "P2P" } else { "relay" },
        9.8,
        TEXT_SECONDARY,
    ))
    .on_hover_text(hint);
}

// One quiet trend line, with no frame, fill, dot or decorative baseline.
fn paint_latency_sparkline(ui: &mut Ui, latency_ms: Option<u32>, history: &[u16]) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(52.0, 20.0), Sense::hover());
    if history.is_empty() {
        return response;
    }
    let painter = ui.painter();
    let line_color = match latency_ms {
        Some(ms) if ms > 140 => DANGER,
        Some(ms) if ms > 75 => WARNING,
        _ => TEXT_MUTED,
    };
    let inner = rect.shrink2(Vec2::new(3.0, 5.0));
    let max_value = history.iter().copied().max().unwrap_or(0).max(10) as f32;
    let count = history.len();
    let step = if count > 1 {
        inner.width() / (count - 1) as f32
    } else {
        0.0
    };
    let to_point = |index: usize, value: u16| -> Pos2 {
        let x = inner.left() + index as f32 * step;
        let normalized = (value as f32 / max_value).clamp(0.0, 1.0);
        Pos2::new(x, inner.bottom() - normalized * inner.height())
    };
    if count >= 2 {
        let points: Vec<Pos2> = history
            .iter()
            .enumerate()
            .map(|(i, v)| to_point(i, *v))
            .collect();
        painter.add(Shape::line(points, Stroke::new(1.25_f32, line_color)));
    } else {
        painter.circle_filled(to_point(0, history[0]), 1.4, line_color);
    }
    response
}

/// Right-to-left: quiet trend line and one numeric RTT. Redundant bar meters
/// and their coloured scale were removed; only warning/poor values use colour.
fn paint_latency_readout(ui: &mut Ui, latency_ms: Option<u32>, history: &[u16]) {
    let color = match latency_ms {
        None => TEXT_MUTED,
        Some(ms) if ms > 140 => DANGER,
        Some(ms) if ms > 75 => WARNING,
        Some(_) => TEXT_SECONDARY,
    };
    let text = match latency_ms {
        Some(0) => "<1 мс".to_string(),
        Some(ms) => format!("{ms} мс"),
        None => "…".to_string(),
    };
    let detail = match latency_ms {
        Some(ms) => format!("Задержка ответа до участника: {ms} мс (RTT). Шкала: ≤75 мс — норма, ≤140 — повышенная, выше — плохая."),
        None => "Ожидаем ответ на проверку задержки (RTT) до участника…".to_string(),
    };
    ui.label(label_regular(text, 11.5, color))
        .on_hover_text(&detail);
    if !history.is_empty() {
        ui.add_space(6.0);
        paint_latency_sparkline(ui, latency_ms, history).on_hover_text(format!(
            "{detail}\nГрафик: последние {} измерений.",
            history.len().min(24)
        ));
    }
}

struct RadRustApp {
    backend: GuiBackend,
    model: GuiModel,
    modal: Modal,
    add: Option<AddForm>,
    settings_name: String,
    settings_use_tun: bool,
    settings_error: Option<String>,
    forget_id: Option<String>,
    forget_name: String,
    toast: Option<Toast>,
    copy_feedback: Option<CopyFeedback>,
    topology_ui: Option<TopologyUi>,
    expanded_rooms: HashSet<String>,
    room_order: Vec<String>,
    known_rooms: HashSet<String>,
    #[cfg(debug_assertions)]
    debug_started: Instant,
    #[cfg(debug_assertions)]
    debug_disconnect_requested: bool,
    #[cfg(debug_assertions)]
    debug_forget_requested: bool,
    #[cfg(debug_assertions)]
    debug_force_collapsed: bool,
    #[cfg(debug_assertions)]
    debug_diag_requested: bool,
    #[cfg(debug_assertions)]
    debug_diag_logged: bool,
}

impl RadRustApp {
    fn new(cc: &eframe::CreationContext<'_>, backend: GuiBackend) -> Self {
        install_fonts(&cc.egui_ctx);
        let model = backend.model();
        let known_rooms = model.store.networks.iter().map(|n| n.id.clone()).collect();
        let mut ordered: Vec<&SavedNetwork> = model.store.networks.iter().collect();
        ordered.sort_by_key(|n| std::cmp::Reverse(n.last_used_ms));
        let room_order = ordered.iter().map(|n| n.id.clone()).collect();
        #[allow(unused_mut)]
        let mut app = Self {
            backend,
            model,
            modal: Modal::None,
            add: None,
            settings_name: String::new(),
            settings_use_tun: false,
            settings_error: None,
            forget_id: None,
            forget_name: String::new(),
            toast: None,
            copy_feedback: None,
            topology_ui: None,
            expanded_rooms: HashSet::new(),
            room_order,
            known_rooms,
            #[cfg(debug_assertions)]
            debug_started: Instant::now(),
            #[cfg(debug_assertions)]
            debug_disconnect_requested: false,
            #[cfg(debug_assertions)]
            debug_forget_requested: false,
            #[cfg(debug_assertions)]
            debug_force_collapsed: false,
            #[cfg(debug_assertions)]
            debug_diag_requested: false,
            #[cfg(debug_assertions)]
            debug_diag_logged: false,
        };
        #[cfg(debug_assertions)]
        app.debug_automation();
        app
    }

    fn toast_tone(&mut self, tone: ToastTone, message: impl Into<String>) {
        self.toast = Some(Toast {
            message: message.into(),
            tone,
            started: Instant::now(),
        });
    }

    fn copy_peer_ip(&mut self, ctx: &egui::Context, room_id: &str, peer_ip: &str) {
        ctx.copy_text(peer_ip.to_string());
        self.copy_feedback = Some(CopyFeedback {
            room_id: room_id.to_string(),
            peer_ip: peer_ip.to_string(),
            started: Instant::now(),
        });
        ctx.request_repaint_after(COPY_FEEDBACK_HOLD);
    }

    fn copy_room_address(&mut self, ctx: &egui::Context, address: &str) {
        ctx.copy_text(address.to_string());
        self.toast_tone(ToastTone::Success, "Адрес комнаты скопирован");
    }

    fn open_add(&mut self) {
        self.add = Some(AddForm {
            address: String::new(),
            display_name: self.model.store.display_name.clone(),
            use_tun: self.model.store.use_tun && self.model.can_wintun,
            error: None,
        });
        self.modal = Modal::Add;
    }

    fn open_settings(&mut self) {
        self.settings_name = self.model.store.display_name.clone();
        self.settings_use_tun = self.model.store.use_tun && self.model.can_wintun;
        self.settings_error = None;
        self.modal = Modal::Settings;
    }

    fn sync_model(&mut self) {
        self.model = self.backend.model();
        let current_ids: HashSet<String> = self
            .model
            .store
            .networks
            .iter()
            .map(|n| n.id.clone())
            .collect();
        #[cfg(debug_assertions)]
        let force_collapsed = self.debug_force_collapsed;
        #[cfg(not(debug_assertions))]
        let force_collapsed = false;
        for network in &self.model.store.networks {
            if !self.known_rooms.contains(&network.id) {
                self.room_order.insert(0, network.id.clone());
                if !force_collapsed {
                    self.expanded_rooms.insert(network.id.clone());
                }
            }
        }
        self.room_order.retain(|id| current_ids.contains(id));
        self.expanded_rooms.retain(|id| current_ids.contains(id));
        if let Modal::RoomInfo(id) = &self.modal {
            if !current_ids.contains(id) {
                self.modal = Modal::None;
            }
        }
        self.known_rooms = current_ids;
    }

    fn room_state(&self, id: &str) -> &str {
        self.model
            .snapshots
            .get(id)
            .map(|s| s.state.as_str())
            .unwrap_or("offline")
    }

    fn room_active(&self, id: &str) -> bool {
        self.model.snapshots.contains_key(id)
    }

    fn active_count(&self) -> usize {
        self.model.snapshots.len()
    }

    fn connected_count(&self) -> usize {
        self.model
            .snapshots
            .values()
            .filter(|s| s.state == "connected")
            .count()
    }

    fn aggregate_state(&self) -> &'static str {
        if self
            .model
            .snapshots
            .values()
            .any(|s| s.state == "connected")
        {
            "connected"
        } else if self
            .model
            .snapshots
            .values()
            .any(|s| matches!(s.state.as_str(), "starting" | "connecting" | "reconnecting"))
        {
            "connecting"
        } else if self.model.snapshots.values().any(|s| s.state == "error") {
            "error"
        } else {
            "offline"
        }
    }

    fn status_info(&self) -> (&'static str, Color32) {
        match self.aggregate_state() {
            "connected" => ("В сети", SUCCESS),
            "connecting" => ("Подключение…", WARNING),
            "error" => ("Ошибка", DANGER),
            _ => ("Не в сети", TEXT_MUTED),
        }
    }

    fn use_tun(&self) -> bool {
        self.model.store.use_tun && self.model.can_wintun
    }

    fn paint_title_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("titlebar")
            .exact_height(48.0)
            .frame(
                Frame::new()
                    .fill(CANVAS)
                    .inner_margin(Margin::symmetric(14, 0)),
            )
            .show(ctx, |ui| {
                let panel_rect = ui.max_rect();
                let drag = ui.interact(
                    panel_rect,
                    Id::new("titlebar_drag"),
                    Sense::click_and_drag(),
                );
                if drag.dragged() {
                    ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                }
                ui.horizontal_centered(|ui| {
                    ui.add_space(36.0);
                    let (logo_rect, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
                    paint_brand_logo(ui.painter(), logo_rect);
                    ui.add_space(6.0);
                    ui.label(label_semi("RADRUST", 19.0, TEXT_PRIMARY));
                    ui.label(label_regular("VPN", 18.0, TEXT_MUTED));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let (rect_close, resp_close) =
                            ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
                        if resp_close.hovered() {
                            ui.painter().rect_filled(
                                rect_close,
                                CornerRadius::same(RADIUS_SMALL),
                                DANGER_TINT,
                            );
                        }
                        let c = rect_close.center();
                        let col = if resp_close.hovered() {
                            DANGER
                        } else {
                            TEXT_SECONDARY
                        };
                        let s = 4.8;
                        ui.painter().line_segment(
                            [c + Vec2::new(-s, -s), c + Vec2::new(s, s)],
                            Stroke::new(1.5_f32, col),
                        );
                        ui.painter().line_segment(
                            [c + Vec2::new(s, -s), c + Vec2::new(-s, s)],
                            Stroke::new(1.5_f32, col),
                        );
                        if resp_close
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .clicked()
                        {
                            ctx.send_viewport_cmd(ViewportCommand::Close);
                        }
                        let (rect_min, resp_min) =
                            ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
                        if resp_min.hovered() {
                            ui.painter().rect_filled(
                                rect_min,
                                CornerRadius::same(RADIUS_SMALL),
                                SURFACE_HOVER,
                            );
                        }
                        let c = rect_min.center();
                        let col = if resp_min.hovered() {
                            TEXT_PRIMARY
                        } else {
                            TEXT_SECONDARY
                        };
                        ui.painter().line_segment(
                            [c + Vec2::new(-5.0, 0.0), c + Vec2::new(5.0, 0.0)],
                            Stroke::new(1.5_f32, col),
                        );
                        if resp_min.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                            ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
                        }
                    });
                });
            });
    }

    fn paint_menu_row(&mut self, ui: &mut Ui) {
        ui.scope(|ui| {
            let visuals = ui.visuals_mut();
            visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
            visuals.widgets.inactive.bg_fill = Color32::TRANSPARENT;
            visuals.widgets.inactive.bg_stroke = Stroke::NONE;
            visuals.widgets.hovered.weak_bg_fill = SURFACE_HOVER;
            visuals.widgets.hovered.bg_fill = SURFACE_HOVER;
            visuals.widgets.hovered.bg_stroke = Stroke::NONE;
            visuals.widgets.active.weak_bg_fill = SURFACE_HOVER;
            visuals.widgets.active.bg_fill = SURFACE_HOVER;
            visuals.widgets.active.bg_stroke = Stroke::NONE;
            visuals.widgets.open.weak_bg_fill = SURFACE_HOVER;
            visuals.widgets.open.bg_fill = SURFACE_HOVER;
            visuals.widgets.open.bg_stroke = Stroke::NONE;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(2.0, 2.0);
                ui.menu_button(label_regular("Система", 14.0, TEXT_SECONDARY), |ui| {
                    ui.set_min_width(190.0);
                    if ui.button("Настройки…").clicked() {
                        self.open_settings();
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.button("Выход").clicked() {
                        ui.ctx().send_viewport_cmd(ViewportCommand::Close);
                        ui.close_menu();
                    }
                });
                let any = self
                    .model
                    .snapshots
                    .values()
                    .any(|s| s.state == "connected");
                let has_rooms = !self.model.store.networks.is_empty();
                let use_tun = self.use_tun();
                ui.menu_button(label_regular("Сеть", 14.0, TEXT_SECONDARY), |ui| {
                    ui.set_min_width(230.0);
                    if ui.button("Добавить сеть…").clicked() {
                        self.open_add();
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui
                        .add_enabled(
                            has_rooms && !any,
                            egui::Button::new("Подключить все комнаты"),
                        )
                        .clicked()
                    {
                        let ids: Vec<String> = self
                            .model
                            .store
                            .networks
                            .iter()
                            .map(|n| n.id.clone())
                            .collect();
                        self.expanded_rooms.extend(ids);
                        self.backend.send(BackendCmd::ConnectAll { use_tun });
                        ui.close_menu();
                    }
                    if ui
                        .add_enabled(
                            self.active_count() > 0,
                            egui::Button::new("Отключить все комнаты"),
                        )
                        .clicked()
                    {
                        self.backend.send(BackendCmd::DisconnectAll);
                        ui.close_menu();
                    }
                });
                ui.menu_button(label_regular("Справка", 14.0, TEXT_SECONDARY), |ui| {
                    ui.set_min_width(170.0);
                    if ui.button("О программе").clicked() {
                        self.modal = Modal::About;
                        ui.close_menu();
                    }
                });
            });
        });
    }

    fn paint_user_card(&mut self, ui: &mut Ui) {
        let active_count = self.active_count();
        let connected_count = self.connected_count();
        let total = self.model.store.networks.len();
        let state = self.aggregate_state().to_string();
        let alias = self.model.store.display_name.clone();
        let activity = if connected_count > 0 {
            format!("Активно {connected_count} из {total} комнат")
        } else if active_count > 0 {
            if state == "error" {
                format!("Активно 0 из {total} комнат")
            } else {
                "Подключаем комнаты…".to_string()
            }
        } else if total > 0 {
            format!("Добавлено {total} {word}", word = rooms_word(total))
        } else {
            "Виртуальный IP не назначен".to_string()
        };
        let (status, status_color) = self.status_info();
        Frame::new()
            .fill(SURFACE)
            .corner_radius(RADIUS_MEDIUM)
            .inner_margin(Margin::symmetric(16, 12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let (power_rect, power_resp) =
                        ui.allocate_exact_size(Vec2::splat(56.0), Sense::click());
                    paint_power_button(ui.painter(), power_rect, &state, power_resp.hovered());
                    let power_resp = power_resp.on_hover_cursor(CursorIcon::PointingHand);
                    if power_resp.clicked() {
                        if active_count > 0 {
                            self.backend.send(BackendCmd::DisconnectAll);
                        } else if total > 0 {
                            let ids: Vec<String> = self
                                .model
                                .store
                                .networks
                                .iter()
                                .map(|n| n.id.clone())
                                .collect();
                            self.expanded_rooms.extend(ids);
                            self.backend.send(BackendCmd::ConnectAll {
                                use_tun: self.use_tun(),
                            });
                        } else {
                            self.open_add();
                        }
                    }
                    let _ = if active_count > 0 {
                        power_resp.on_hover_text("Отключить все комнаты")
                    } else if total > 0 {
                        power_resp.on_hover_text("Подключить все комнаты")
                    } else {
                        power_resp.on_hover_text("Добавить первую сеть")
                    };
                    ui.add_space(14.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 3.0;
                        ui.label(label_semi(alias, 20.0, TEXT_PRIMARY));
                        ui.label(label_regular(activity, 12.0, TEXT_SECONDARY));
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let (dot, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                            ui.painter().circle_filled(dot.center(), 3.0, status_color);
                            let label_color = if state == "connected" {
                                TEXT_PRIMARY
                            } else {
                                TEXT_SECONDARY
                            };
                            ui.label(label_regular(status, 11.5, label_color));
                        });
                    });
                });
            });
    }

    fn rooms_ui(&mut self, ui: &mut Ui) {
        if let Some(error) = self.model.last_error.clone() {
            Frame::new()
                .fill(SURFACE_RAISED)
                .corner_radius(RADIUS_MEDIUM)
                .inner_margin(Margin::symmetric(14, 10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(label_semi("!", 13.0, DANGER));
                        ui.add(egui::Label::new(label_regular(error, 12.0, TEXT_SECONDARY)).wrap());
                    });
                });
            ui.add_space(4.0);
        }
        let can_tun = self.model.can_wintun;
        let bottom_space = if can_tun { 112.0 } else { 150.0 };
        let scroll_height = (ui.available_height() - bottom_space).max(120.0);
        let ordered: Vec<SavedNetwork> = self
            .room_order
            .iter()
            .filter_map(|id| {
                self.model
                    .store
                    .networks
                    .iter()
                    .find(|n| &n.id == id)
                    .cloned()
            })
            .collect();
        let use_tun = self.use_tun();
        ScrollArea::vertical()
            .id_salt("saved_room_list")
            .max_height(scroll_height)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // Reserve a slim gutter so the floating scrollbar never covers
                // room separators or the right-aligned counter.
                ui.set_width((ui.available_width() - 7.0).max(200.0));
                if ordered.is_empty() {
                    self.welcome_empty(ui);
                    return;
                }
                ui.add_space(1.0);
                ui.horizontal(|ui| {
                    ui.add_space(2.0);
                    ui.label(label_semi("МОИ КОМНАТЫ", 11.0, TEXT_MUTED));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(label_regular(
                            format!("{} подкл. из {}", self.connected_count(), ordered.len()),
                            11.0,
                            TEXT_MUTED,
                        ));
                    });
                });
                ui.add_space(5.0);
                for network in &ordered {
                    if let Some(action) = self.room_card(ui, network) {
                        match action {
                            RoomAction::ToggleExpand => {
                                if self.expanded_rooms.contains(&network.id) {
                                    self.expanded_rooms.remove(&network.id);
                                } else {
                                    self.expanded_rooms.insert(network.id.clone());
                                }
                            }
                            RoomAction::ToggleConnection => {
                                if self.room_active(&network.id) {
                                    self.backend.send(BackendCmd::DisconnectRoom {
                                        id: network.id.clone(),
                                    });
                                } else {
                                    self.expanded_rooms.insert(network.id.clone());
                                    self.backend.send(BackendCmd::ConnectRoom {
                                        id: network.id.clone(),
                                        use_tun,
                                    });
                                }
                            }
                            RoomAction::Forget => {
                                self.forget_id = Some(network.id.clone());
                                self.forget_name = network.name.clone();
                                self.modal = Modal::Forget;
                            }
                            RoomAction::CopyAddress => {
                                self.copy_room_address(ui.ctx(), &network.address);
                            }
                            RoomAction::ShowInfo => {
                                self.modal = Modal::RoomInfo(network.id.clone());
                            }
                            RoomAction::ShowTopology => {
                                self.open_topology(ui.ctx(), network.id.clone());
                            }
                            RoomAction::RetryP2p => {
                                if self.room_active(&network.id) {
                                    self.backend.send(BackendCmd::RetryP2p {
                                        id: network.id.clone(),
                                    });
                                    self.toast_tone(
                                        ToastTone::Info,
                                        "Запрошена повторная проверка P2P",
                                    );
                                } else {
                                    self.toast_tone(ToastTone::Warning, "Комната не подключена");
                                }
                            }
                        }
                    }
                    ui.add_space(8.0);
                }
                ui.add_space(1.0);
            });
        let remaining = ui.available_height();
        if remaining > bottom_space {
            ui.add_space(remaining - bottom_space);
        }
        ui.add_space(6.0);
        let width = ui.available_width();
        if painted_button(
            ui,
            width,
            40.0,
            "+ Добавить сеть",
            ACCENT,
            ACCENT_HOVER,
            Color32::WHITE,
            semibold_font(13.5),
            None,
            true,
        )
        .clicked()
        {
            self.open_add();
        }
        ui.add_space(8.0);
        if can_tun {
            let enabled = self.model.store.use_tun;
            ui.horizontal(|ui| {
                ui.add_space(2.0);
                let (dot, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                ui.painter().circle_filled(
                    dot.center(),
                    3.0,
                    if enabled { SUCCESS } else { TEXT_MUTED },
                );
                let text = if enabled {
                    "Wintun включён: адаптер получит первая подключённая комната"
                } else {
                    "Wintun выключен: доступны участники без IP-трафика"
                };
                ui.label(label_regular(
                    text,
                    11.5,
                    if enabled { TEXT_SECONDARY } else { TEXT_MUTED },
                ));
            });
        } else {
            Frame::new().fill(SURFACE_RAISED).corner_radius(RADIUS_MEDIUM).inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let text = if !self.model.elevated {
                    "Запущено без прав администратора: доступны участники без IP-трафика. Для полноценного VPN перезапустите EXE от имени администратора."
                } else {
                    "wintun.dll не найден рядом с EXE: доступны участники без IP-трафика."
                };
                ui.horizontal(|ui| {
                    ui.label(label_semi("!", 13.0, WARNING));
                    ui.add(egui::Label::new(label_regular(text, 11.5, TEXT_SECONDARY)).wrap());
                });
            });
        }
    }

    fn welcome_empty(&mut self, ui: &mut Ui) {
        ui.add_space(20.0);
        ui.vertical_centered(|ui| {
            let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(64.0), Sense::hover());
            let painter = ui.painter();
            painter.circle_filled(icon_rect.center(), 30.0, SURFACE_RAISED);
            let c = icon_rect.center();
            let nodes = [c + Vec2::new(-11.0, 2.0), c + Vec2::new(9.0, -9.0), c + Vec2::new(8.0, 10.0)];
            let line = Stroke::new(1.5_f32, TEXT_MUTED);
            painter.line_segment([nodes[0], nodes[1]], line);
            painter.line_segment([nodes[0], nodes[2]], line);
            painter.line_segment([nodes[1], nodes[2]], line);
            for node in &nodes {
                painter.circle_filled(*node, 3.5, TEXT_SECONDARY);
            }
            ui.add_space(12.0);
            ui.label(label_semi("Добавьте сеть-комнату", 17.0, TEXT_PRIMARY));
            ui.add_space(6.0);
            ui.add(egui::Label::new(label_regular(
                "Комнату создаёт администратор на VPS или другом компьютере с помощью CLI-сервера radrust-hub. Он сообщает вам IP или домен — введите его здесь. Один адрес — одна комната; комнат может быть сколько угодно.",
                12.0,
                TEXT_SECONDARY,
            )).wrap());
            ui.add_space(10.0);
            ui.label(label_regular("Одна комната — друзья, другая — работа. Подключайтесь к одной или ко всем сразу.", 11.0, TEXT_MUTED));
        });
    }

    fn paint_room_chevron(ui: &Ui, rect: Rect, expanded: bool, color: Color32) {
        let c = rect.center();
        let points = if expanded {
            vec![
                c + Vec2::new(-5.0, -2.0),
                c + Vec2::new(0.0, 3.5),
                c + Vec2::new(5.0, -2.0),
            ]
        } else {
            vec![
                c + Vec2::new(-2.0, -5.0),
                c + Vec2::new(3.5, 0.0),
                c + Vec2::new(-2.0, 5.0),
            ]
        };
        ui.painter()
            .add(Shape::line(points, Stroke::new(1.8_f32, color)));
    }

    fn room_card(&mut self, ui: &mut Ui, network: &SavedNetwork) -> Option<RoomAction> {
        let snapshot = self.model.snapshots.get(&network.id).cloned();
        let state = snapshot
            .as_ref()
            .map(|s| s.state.as_str())
            .unwrap_or("offline");
        let expanded = self.expanded_rooms.contains(&network.id);
        let online_people = snapshot
            .as_ref()
            .map(|s| s.peers.len() + usize::from(s.assigned_ip.is_some()))
            .unwrap_or(0);
        let (status_text, status_color) = match state {
            "connected" => (
                format!(
                    "в сети · {online_people} {word}",
                    word = peers_word(online_people)
                ),
                SUCCESS,
            ),
            "starting" | "connecting" => ("подключение…".to_string(), WARNING),
            "reconnecting" => ("переподключение…".to_string(), WARNING),
            "error" => ("ошибка подключения".to_string(), DANGER),
            _ => ("не подключена".to_string(), TEXT_MUTED),
        };
        let mut action: Option<RoomAction> = None;
        Frame::new()
            .fill(SURFACE)
            .corner_radius(RADIUS_MEDIUM)
            .inner_margin(Margin::same(0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 0.0;
                Frame::new()
                    .inner_margin(Margin {
                        left: 12,
                        right: 12,
                        top: ROOM_HEADER_PAD_Y as i8,
                        bottom: ROOM_HEADER_PAD_Y as i8,
                    })
                    .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 0.0;
                    // Fixed rectangles keep the action cluster pinned to the
                    // right edge and give the text column all remaining width.
                    let (row_rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROOM_HEADER_H), Sense::hover());
                    let right_rect = Rect::from_min_max(
                        Pos2::new(row_rect.right() - 108.0, row_rect.top()),
                        row_rect.max,
                    );
                    let left_rect = Rect::from_min_max(
                        row_rect.min,
                        Pos2::new(row_rect.right() - 114.0, row_rect.bottom()),
                    );
                    ui.scope_builder(
                        egui::UiBuilder::new().max_rect(left_rect).layout(Layout::left_to_right(Align::Center)),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            let (chev_rect, _) = ui.allocate_exact_size(Vec2::splat(25.0), Sense::hover());
                            Self::paint_room_chevron(ui, chev_rect, expanded, if expanded { TEXT_SECONDARY } else { TEXT_MUTED });
                            ui.add_space(1.0);
                            let (avatar_rect, _) = ui.allocate_exact_size(Vec2::splat(ROOM_AVATAR_D), Sense::hover());
                            ui.painter().circle_filled(avatar_rect.center(), ROOM_AVATAR_D * 0.5, AVATAR_BG);
                            ui.painter().text(
                                avatar_rect.center(),
                                Align2::CENTER_CENTER,
                                initial_letters(&network.name),
                                semibold_font(11.5),
                                TEXT_SECONDARY,
                            );
                            ui.add_space(1.0);
                            let text_w = ui.available_width().max(120.0);
                            let name_font = semibold_font(14.0);
                            let address_font = FontId::monospace(10.5);
                            let status_font = FontId::proportional(10.5);
                            let (name_h, address_h, status_h) = ui.fonts(|fonts| {
                                (
                                    fonts.row_height(&name_font),
                                    fonts.row_height(&address_font),
                                    fonts.row_height(&status_font),
                                )
                            });
                            let block_h = name_h + 1.0 + address_h + 1.0 + status_h;
                            let text_pos = Pos2::new(
                                ui.cursor().min.x,
                                row_rect.center().y - block_h * 0.5,
                            );
                            ui.scope_builder(
                                egui::UiBuilder::new()
                                    .max_rect(Rect::from_min_size(text_pos, Vec2::new(text_w, block_h)))
                                    .layout(Layout::top_down(Align::LEFT)),
                                |ui| {
                                    ui.spacing_mut().item_spacing.y = 1.0;
                                    ui.set_max_width(text_w);
                                    ui.add(egui::Label::new(label_semi(network.name.clone(), 14.0, TEXT_PRIMARY)).truncate())
                                        .on_hover_text(&network.name);
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(network.address.clone())
                                                .monospace()
                                                .size(10.5)
                                                .color(TEXT_MUTED),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(&network.address);
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 5.0;
                                        let (dot, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                                        ui.painter().circle_filled(dot.center(), 2.7, status_color);
                                        ui.label(label_regular(
                                            status_text.clone(),
                                            10.5,
                                            if state == "connected" { TEXT_SECONDARY } else { status_color },
                                        ));
                                    });
                                },
                            );
                        },
                    );
                    ui.scope_builder(
                        egui::UiBuilder::new().max_rect(right_rect).layout(Layout::right_to_left(Align::Center)),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 3.0;
                            ui.scope(|ui| {
                                let visuals = ui.visuals_mut();
                                visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                                visuals.widgets.inactive.bg_fill = Color32::TRANSPARENT;
                                visuals.widgets.inactive.bg_stroke = Stroke::NONE;
                                visuals.widgets.hovered.weak_bg_fill = SURFACE_HOVER;
                                visuals.widgets.hovered.bg_fill = SURFACE_HOVER;
                                visuals.widgets.hovered.bg_stroke = Stroke::NONE;
                                visuals.widgets.active.weak_bg_fill = SURFACE_HOVER;
                                visuals.widgets.active.bg_fill = SURFACE_HOVER;
                                visuals.widgets.active.bg_stroke = Stroke::NONE;
                                visuals.widgets.open.weak_bg_fill = SURFACE_HOVER;
                                visuals.widgets.open.bg_fill = SURFACE_HOVER;
                                visuals.widgets.open.bg_stroke = Stroke::NONE;
                                egui::menu::menu_custom_button(
                                    ui,
                                    egui::Button::new(label_semi("•••", 15.0, TEXT_MUTED))
                                        .frame(false)
                                        .min_size(Vec2::new(28.0, 29.0)),
                                    |ui| {
                                        ui.set_min_width(190.0);
                                        let topology_ready = state == "connected"
                                            && snapshot.as_ref().is_some_and(|s| s.assigned_ip.is_some());
                                        if ui
                                            .add_enabled(topology_ready, egui::Button::new("Топология сети"))
                                            .on_hover_text("Кто с кем связан напрямую и через relay, RTT и jitter")
                                            .on_disabled_hover_text("Сначала подключите комнату")
                                            .clicked()
                                        {
                                            action = Some(RoomAction::ShowTopology);
                                            ui.close_menu();
                                        }
                                        ui.separator();
                                        if ui.button("Скопировать адрес").clicked() {
                                            action = Some(RoomAction::CopyAddress);
                                            ui.close_menu();
                                        }
                                        if ui.button("Сведения о комнате").clicked() {
                                            action = Some(RoomAction::ShowInfo);
                                            ui.close_menu();
                                        }
                                        if ui
                                            .add_enabled(state == "connected", egui::Button::new("Перепроверить P2P"))
                                            .on_hover_text("Сбросить паузу P2P и сразу повторить попытки для участников через relay")
                                            .clicked()
                                        {
                                            action = Some(RoomAction::RetryP2p);
                                            ui.close_menu();
                                        }
                                        ui.separator();
                                        if ui.button("Удалить комнату").clicked() {
                                            action = Some(RoomAction::Forget);
                                            ui.close_menu();
                                        }
                                    },
                                )
                                .response
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text("Действия с комнатой");
                            });
                            let toggle_label = match state {
                                "connected" => "Выйти",
                                "starting" | "connecting" | "reconnecting" => "Отмена",
                                _ => "Войти",
                            };
                            if painted_button(
                                ui,
                                74.0,
                                29.0,
                                toggle_label,
                                SURFACE_RAISED,
                                SURFACE_HOVER,
                                if state == "error" { DANGER } else { TEXT_SECONDARY },
                                semibold_font(11.5),
                                None,
                                true,
                            )
                            .clicked()
                            {
                                action = Some(RoomAction::ToggleConnection);
                            }
                        },
                    );
                    let hover_rect = ui.interact(
                        left_rect,
                        Id::new(("room_header_toggle", network.id.as_str())),
                        Sense::click(),
                    );
                    let hover_response = hover_rect
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(if expanded {
                            "Свернуть участников комнаты"
                        } else {
                            "Показать участников комнаты"
                        });
                    if hover_response.clicked() {
                        action = Some(RoomAction::ToggleExpand);
                    }
                    hover_response.context_menu(|ui| {
                        ui.set_min_width(218.0);
                        let topology_ready = state == "connected"
                            && snapshot.as_ref().is_some_and(|s| s.assigned_ip.is_some());
                        if ui
                            .add_enabled(topology_ready, egui::Button::new("Топология сети"))
                            .on_hover_text("Открыть живой граф маршрутов комнаты")
                            .on_disabled_hover_text("Сначала подключите комнату")
                            .clicked()
                        {
                            action = Some(RoomAction::ShowTopology);
                            ui.close_menu();
                        }
                        ui.separator();
                        if ui.button("Скопировать адрес").clicked() {
                            action = Some(RoomAction::CopyAddress);
                            ui.close_menu();
                        }
                        if ui.button("Сведения о комнате").clicked() {
                            action = Some(RoomAction::ShowInfo);
                            ui.close_menu();
                        }
                        if state == "connected" && ui.button("Перепроверить P2P").clicked() {
                            action = Some(RoomAction::RetryP2p);
                            ui.close_menu();
                        }
                        ui.separator();
                        if ui.button("Удалить комнату").clicked() {
                            action = Some(RoomAction::Forget);
                            ui.close_menu();
                        }
                    });
                });
                if expanded {
                    let sep_width = ui.available_width();
                    let (sep_rect, _) = ui.allocate_exact_size(Vec2::new(sep_width, 1.0), Sense::hover());
                    ui.painter().rect_filled(sep_rect, CornerRadius::ZERO, HAIRLINE);
                    let body = Frame::new()
                        .inner_margin(Margin {
                            left: PEER_LIST_INSET_LEFT as i8,
                            right: PEER_LIST_INSET_RIGHT as i8,
                            top: 6,
                            bottom: 8,
                        })
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.spacing_mut().item_spacing.y = 0.0;
                            self.expanded_room_body(ui, network, snapshot.as_ref());
                        });
                    let _ = body;
                }
            });
        action
    }

    fn expanded_room_body(
        &mut self,
        ui: &mut Ui,
        network: &SavedNetwork,
        snapshot: Option<&Snapshot>,
    ) {
        let state = snapshot.map(|s| s.state.as_str()).unwrap_or("offline");
        if state == "connected" {
            let Some(snapshot) = snapshot else { return };
            if let Some(ip) = &snapshot.assigned_ip {
                self.peer_row(
                    ui,
                    PeerRow {
                        room_id: &network.id,
                        name: &snapshot.display_name,
                        ip,
                        is_self: true,
                        mode: "",
                        latency_ms: None,
                        history: &[],
                        p2p_attempts: 0,
                        p2p_next_retry_at_ms: None,
                        diagnostic: None,
                        ping_diagnostic: None,
                        forwarding_diagnostic: None,
                        probe_outcomes: &[],
                    },
                );
            }
            for peer in &snapshot.peers {
                let (sep_rect, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
                let sep_left = sep_rect.left() + PEER_AVATAR_D + PEER_AVATAR_GAP;
                let sep_right = (sep_rect.right() - PEER_ROW_EDGE_PAD).max(sep_left);
                let sep_line = Rect::from_min_max(
                    Pos2::new(sep_left, sep_rect.top()),
                    Pos2::new(sep_right, sep_rect.bottom()),
                );
                ui.painter()
                    .rect_filled(sep_line, CornerRadius::ZERO, HAIRLINE);
                self.peer_row(
                    ui,
                    PeerRow {
                        room_id: &network.id,
                        name: &peer.name,
                        ip: &peer.ip,
                        is_self: false,
                        mode: &peer.mode,
                        latency_ms: peer.latency_ms,
                        history: &peer.latency_history,
                        p2p_attempts: peer.p2p_attempts,
                        p2p_next_retry_at_ms: peer.p2p_next_retry_at_ms,
                        diagnostic: peer.diagnostic.as_ref(),
                        ping_diagnostic: peer.ping_diagnostic.as_ref(),
                        forwarding_diagnostic: peer.forwarding_diagnostic.as_ref(),
                        probe_outcomes: &peer.probe_outcomes,
                    },
                );
                if let Some(diagnostic) = peer.diagnostic.as_ref() {
                    self.diagnostic_strip(ui, network, peer, diagnostic);
                }
            }
            if snapshot.peers.is_empty() {
                let (row_rect, _) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), PEER_ROW_H),
                    Sense::hover(),
                );
                let hint_rect = Rect::from_min_max(
                    Pos2::new(
                        row_rect.left() + PEER_AVATAR_D + PEER_AVATAR_GAP,
                        row_rect.top(),
                    ),
                    row_rect.max,
                );
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(hint_rect)
                        .layout(Layout::left_to_right(Align::Center)),
                    |ui| {
                        ui.add(
                            egui::Label::new(label_regular(
                                "Пока только вы. Сообщите участникам адрес комнаты.",
                                11.5,
                                TEXT_MUTED,
                            ))
                            .truncate(),
                        );
                    },
                );
            }
        } else if matches!(state, "starting" | "connecting" | "reconnecting") {
            let text = if state == "reconnecting" {
                "Связь потеряна — переподключаемся автоматически…"
            } else {
                "Устанавливаем защищённое соединение и получаем виртуальный адрес…"
            };
            let (row_rect, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), PEER_ROW_H), Sense::hover());
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(row_rect)
                    .layout(Layout::left_to_right(Align::Center)),
                |ui| {
                    ui.add_space(7.0);
                    ui.add(egui::Spinner::new().size(14.0).color(WARNING));
                    ui.add_space(5.0);
                    ui.add(egui::Label::new(label_regular(text, 12.0, TEXT_SECONDARY)).wrap());
                },
            );
        } else if state == "error" {
            let detail = snapshot.and_then(|s| s.last_error.as_deref()).unwrap_or(
                "Проверьте, что CLI-сервер radrust-hub запущен и доступен по этому адресу.",
            );
            let (header_rect, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 26.0), Sense::hover());
            let dot_center = Pos2::new(header_rect.left() + 8.0, header_rect.center().y);
            ui.painter().circle_filled(dot_center, 3.5, DANGER);
            let title_rect = Rect::from_min_max(
                Pos2::new(header_rect.left() + 19.0, header_rect.top()),
                header_rect.max,
            );
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(title_rect)
                    .layout(Layout::left_to_right(Align::Center)),
                |ui| {
                    ui.label(label_semi("Не удалось подключиться", 12.0, TEXT_PRIMARY));
                },
            );
            ui.add_space(1.0);
            ui.add(egui::Label::new(label_regular(detail, 11.5, TEXT_SECONDARY)).wrap());
            ui.add_space(2.0);
        } else {
            let (row_rect, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), PEER_ROW_H), Sense::hover());
            let icon_center = Pos2::new(row_rect.left() + 14.0, row_rect.center().y);
            ui.painter().circle_filled(icon_center, 3.0, TEXT_MUTED);
            let text_left = row_rect.left() + 38.0;
            let text_w = (row_rect.right() - text_left).max(120.0);
            let title_font = semibold_font(12.5);
            let hint_font = FontId::proportional(10.8);
            let (title_h, hint_h) =
                ui.fonts(|fonts| (fonts.row_height(&title_font), fonts.row_height(&hint_font)));
            let text_top = row_rect.center().y - (title_h + hint_h) * 0.5;
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(Rect::from_min_size(
                        Pos2::new(text_left, text_top),
                        Vec2::new(text_w, title_h),
                    ))
                    .layout(Layout::left_to_right(Align::Center)),
                |ui| {
                    ui.label(label_semi("Комната не подключена", 12.5, TEXT_SECONDARY));
                },
            );
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(Rect::from_min_size(
                        Pos2::new(text_left, text_top + title_h),
                        Vec2::new(text_w, hint_h),
                    ))
                    .layout(Layout::left_to_right(Align::Center)),
                |ui| {
                    ui.add(
                        egui::Label::new(label_regular(
                            "Нажмите «Войти» в шапке, чтобы увидеть участников.",
                            11.5,
                            TEXT_MUTED,
                        ))
                        .truncate(),
                    );
                },
            );
        }
    }

    fn peer_row(&mut self, ui: &mut Ui, row: PeerRow<'_>) {
        let PeerRow {
            room_id,
            name,
            ip,
            is_self,
            mode,
            latency_ms,
            history,
            p2p_attempts,
            p2p_next_retry_at_ms,
            diagnostic,
            ping_diagnostic,
            forwarding_diagnostic,
            probe_outcomes,
        } = row;
        let (row_rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), PEER_ROW_H), Sense::hover());
        let response = ui.interact(row_rect, Id::new(("peer_row", room_id, ip)), Sense::click());
        let hovered = response.hovered();
        let clicked = response.clicked();
        let copy_strength = self
            .copy_feedback
            .as_ref()
            .filter(|feedback| feedback.room_id == room_id && feedback.peer_ip == ip)
            .map(|feedback| {
                let elapsed = feedback.started.elapsed();
                if elapsed <= COPY_FEEDBACK_HOLD {
                    1.0
                } else {
                    1.0 - ((elapsed - COPY_FEEDBACK_HOLD).as_secs_f32()
                        / COPY_FEEDBACK_FADE.as_secs_f32())
                    .clamp(0.0, 1.0)
                }
            })
            .filter(|strength| *strength > 0.0);
        let painter = ui.painter().clone();
        // Flat list rows: only a quiet neutral hover tint. No own-row fill, no outline.
        if hovered {
            painter.rect_filled(row_rect, CornerRadius::same(RADIUS_SMALL), SURFACE_HOVER);
        }
        // Visible keyboard focus only while navigating with Tab; pointer clicks never leave a ring behind.
        if response.has_focus() && ui.input(|input| input.key_down(egui::Key::Tab)) {
            painter.rect_stroke(
                row_rect,
                CornerRadius::same(RADIUS_SMALL),
                Stroke::new(1.0_f32, ACCENT_TEXT),
                StrokeKind::Inside,
            );
        }

        let center_y = row_rect.center().y;
        let avatar_center = Pos2::new(row_rect.left() + PEER_AVATAR_D * 0.5, center_y);
        let avatar_radius = PEER_AVATAR_D * 0.5;
        // Copy feedback deliberately never touches avatar, row background or geometry.
        let avatar_fill = if is_self { ACCENT } else { avatar_color(ip, 0) };
        painter.circle_filled(avatar_center, avatar_radius, avatar_fill);
        painter.text(
            avatar_center,
            Align2::CENTER_CENTER,
            initial_letters(name),
            semibold_font(10.5),
            if is_self {
                Color32::WHITE
            } else {
                TEXT_SECONDARY
            },
        );

        let text_left = row_rect.left() + PEER_AVATAR_D + PEER_AVATAR_GAP;
        let right_rect = Rect::from_min_max(
            Pos2::new(
                row_rect.right() - PEER_ROW_EDGE_PAD - PEER_RIGHT_W,
                row_rect.top(),
            ),
            Pos2::new(row_rect.right() - PEER_ROW_EDGE_PAD, row_rect.bottom()),
        );
        let text_w = (right_rect.left() - 8.0 - text_left).max(90.0);
        let block_h = PEER_LINE_H * 2.0;
        let block_top = center_y - block_h * 0.5;
        let name_rect = Rect::from_min_size(
            Pos2::new(text_left, block_top),
            Vec2::new(text_w, PEER_LINE_H),
        );
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(name_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.add(egui::Label::new(label_semi(name, 13.0, TEXT_PRIMARY)).truncate())
                    .on_hover_text(name);
                if is_self {
                    ui.label(label_regular("это вы", 10.5, TEXT_MUTED));
                }
            },
        );

        let base_ip_color = TEXT_MUTED;
        let ip_color = lerp_color(base_ip_color, SUCCESS, copy_strength.unwrap_or(0.0));
        let second_rect = Rect::from_min_size(
            Pos2::new(text_left, block_top + PEER_LINE_H),
            Vec2::new(text_w, PEER_LINE_H),
        );
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(second_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                let ip_response = ui.add(
                    egui::Label::new(RichText::new(ip).monospace().size(10.8).color(ip_color))
                        .truncate(),
                );
                if let Some(strength) = copy_strength {
                    let (check_rect, _) =
                        ui.allocate_exact_size(Vec2::new(12.0, 12.0), Sense::hover());
                    paint_check_mark(
                        ui.painter(),
                        check_rect.center(),
                        12.0,
                        with_alpha(SUCCESS, strength),
                    );
                    ip_response.on_hover_text("IP скопирован в буфер обмена");
                }
                if !is_self {
                    ui.add_space(2.0);
                    paint_route_badge(ui, mode, p2p_attempts, p2p_next_retry_at_ms);
                    let mut verified_issue: Option<(Color32, String, String)> = None;
                    for diag in [ping_diagnostic, forwarding_diagnostic, diagnostic].into_iter().flatten() {
                        let title = match (diag.kind, diag.phase) {
                            (DiagnosticKind::Ping, DiagnosticPhase::Failed) => Some((DANGER, "Ping не отвечает".to_string(), format!("Активный Ping: получено {} из {} RTT-ответов. Участник может быть онлайн, но не отвечать на прикладные запросы.", diag.received, diag.planned))),
                            (DiagnosticKind::Ping, DiagnosticPhase::Partial) => Some((WARNING, "Ping отвечает не всегда".to_string(), format!("Активный Ping: получено {} из {}, потери {}%. Возможны потери пакетов/перегрузка.", diag.received, diag.planned, diag.loss_percent.unwrap_or(0)))),
                            (DiagnosticKind::Forwarding, DiagnosticPhase::Failed) => Some((DANGER, "Пересылка пакетов не проходит".to_string(), format!("Синтетические IPv4-эхи RadRust: {} из {}. Это контроль data-plane; обычные TCP/UDP могут работать. Подробности — в топологии.", diag.received, diag.planned))),
                            (DiagnosticKind::Forwarding, DiagnosticPhase::Partial) => Some((WARNING, "Потери при пересылке пакетов".to_string(), format!("Синтетические IPv4-эхи RadRust: {} из {}, потери {}%.", diag.received, diag.planned, diag.loss_percent.unwrap_or(0)))),
                            _ => None,
                        };
                        if let Some((color, title, detail)) = title {
                            if verified_issue.is_none() || (color == DANGER && verified_issue.as_ref().is_some_and(|(old,_,_)| *old != DANGER)) { verified_issue = Some((color, title, detail)); }
                        }
                    }
                    if verified_issue.is_none() && probe_outcomes.len() >= 4 {
                        let wanted_route = if mode == "direct" { radrust::topology::TopologyRoute::Direct } else { radrust::topology::TopologyRoute::Relay };
                        let recent: Vec<bool> = probe_outcomes.iter().filter(|o| o.route == Some(wanted_route)).rev().take(24).collect::<Vec<_>>().into_iter().rev().map(|o| o.replied).collect();
                        if recent.len() >= 4 {
                            let total = recent.len();
                            let missed = recent.iter().filter(|replied| !**replied).count();
                            let tail = recent.iter().rev().take_while(|replied| !**replied).count();
                            let loss = (missed * 100 + total / 2) / total;
                            if tail >= 3 { verified_issue = Some((DANGER, "RTT не отвечает".to_string(), format!("{tail} фоновых RTT-проб подряд без ответа на текущем маршруте при свежем присутствии в комнате. Возможны перегрузка, firewall/антивирус или обрыв пути."))); }
                            else if loss >= 10 { verified_issue = Some((WARNING, "Потери фоновых RTT-проб".to_string(), format!("На текущем маршруте не вернулось {missed} из {total} последних проб ({loss}%). Возможны потери пакетов/нестабильный канал."))); }
                        }
                    }
                    if let Some((color, title, detail)) = verified_issue {
                        ui.label(label_semi("!", 10.5, color)).on_hover_text(format!("{title}\n{detail}\nПодробности и рекомендации — в топологии сети."));
                    }
                }
            },
        );
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(right_rect)
                .layout(Layout::right_to_left(Align::Center)),
            |ui| {
                if is_self {
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                    ui.painter().circle_filled(rect.center(), 3.0, SUCCESS);
                    ui.label(label_regular("в сети", 11.0, TEXT_SECONDARY));
                } else {
                    paint_latency_readout(ui, latency_ms, history);
                }
            },
        );

        if clicked {
            self.copy_peer_ip(ui.ctx(), room_id, ip);
        }
        let diagnostic_running = matches!(
            diagnostic.map(|value| value.phase),
            Some(DiagnosticPhase::Running)
        );
        let has_diagnostic = diagnostic.is_some();
        let response = response
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text("ЛКМ — скопировать IP\nПКМ — действия");
        let mut choice: Option<PeerMenuChoice> = None;
        response.context_menu(|ui| {
            ui.set_min_width(220.0);
            ui.spacing_mut().item_spacing.y = 2.0;
            if menu_item(ui, "Скопировать IP", true, Some("ЛКМ")).clicked() {
                choice = Some(PeerMenuChoice::CopyIp);
                ui.close_menu();
            }
            if !is_self {
                ui.separator();
                if menu_item(ui, "Проверить ping", !diagnostic_running, None)
                    .on_hover_text("Активная серия RTT-проверок до участника (не ICMP)")
                    .clicked()
                {
                    choice = Some(PeerMenuChoice::Ping);
                    ui.close_menu();
                }
                if menu_item(ui, "Проверить пересылку пакетов", !diagnostic_running, None)
                    .on_hover_text(
                        "IPv4-эхо через data plane RadRust: P2P или relay; без Wintun/ОС",
                    )
                    .clicked()
                {
                    choice = Some(PeerMenuChoice::Forwarding);
                    ui.close_menu();
                }
                if mode == "relay" || has_diagnostic {
                    ui.separator();
                }
                if mode == "relay"
                    && menu_item(ui, "Перепроверить P2P", true, None)
                        .on_hover_text(
                            "Сбросить паузу и сразу повторить прямое подключение к этому участнику",
                        )
                        .clicked()
                {
                    choice = Some(PeerMenuChoice::RetryP2p);
                    ui.close_menu();
                }
                if has_diagnostic
                    && menu_item(ui, "Скрыть результат проверки", true, None).clicked()
                {
                    choice = Some(PeerMenuChoice::Dismiss);
                    ui.close_menu();
                }
            }
        });
        if let Some(choice) = choice {
            self.apply_peer_menu_choice(ui.ctx(), room_id, name, ip, choice);
        }
    }

    fn apply_peer_menu_choice(
        &mut self,
        ctx: &egui::Context,
        room_id: &str,
        name: &str,
        ip: &str,
        choice: PeerMenuChoice,
    ) {
        match choice {
            PeerMenuChoice::CopyIp => self.copy_peer_ip(ctx, room_id, ip),
            PeerMenuChoice::Ping | PeerMenuChoice::Forwarding => {
                let kind = if matches!(choice, PeerMenuChoice::Ping) {
                    DiagnosticKind::Ping
                } else {
                    DiagnosticKind::Forwarding
                };
                self.backend.send(BackendCmd::RunDiagnostic {
                    id: room_id.to_string(),
                    peer_ip: ip.to_string(),
                    kind,
                });
            }
            PeerMenuChoice::RetryP2p => {
                self.backend.send(BackendCmd::RetryPeerP2p {
                    id: room_id.to_string(),
                    peer_ip: ip.to_string(),
                });
                self.toast_tone(ToastTone::Info, format!("Повторная попытка P2P для {name}"));
            }
            PeerMenuChoice::Dismiss => {
                self.backend.send(BackendCmd::DismissDiagnostic {
                    id: room_id.to_string(),
                    peer_ip: ip.to_string(),
                });
            }
        }
    }

    fn diagnostic_strip(
        &mut self,
        ui: &mut Ui,
        network: &SavedNetwork,
        peer: &PeerView,
        diagnostic: &PeerDiagnostic,
    ) {
        let running = diagnostic.phase == DiagnosticPhase::Running;
        let tone = match diagnostic.phase {
            DiagnosticPhase::Passed => SUCCESS,
            DiagnosticPhase::Partial => WARNING,
            DiagnosticPhase::Failed => DANGER,
            _ => TEXT_MUTED,
        };
        let headline = match (diagnostic.kind, diagnostic.phase) {
            (DiagnosticKind::Ping, DiagnosticPhase::Running) => "Проверка ping",
            (DiagnosticKind::Forwarding, DiagnosticPhase::Running) => "Проверка пересылки пакетов",
            (DiagnosticKind::Ping, DiagnosticPhase::Passed) => "Ping: участник отвечает",
            (DiagnosticKind::Ping, DiagnosticPhase::Partial) => "Ping: часть ответов потеряна",
            (DiagnosticKind::Ping, DiagnosticPhase::Failed) => "Ping: нет ответа",
            (DiagnosticKind::Forwarding, DiagnosticPhase::Passed) => "Пересылка пакетов работает",
            (DiagnosticKind::Forwarding, DiagnosticPhase::Partial) => "Пересылка с потерями",
            (DiagnosticKind::Forwarding, DiagnosticPhase::Failed) => "Пересылка не подтверждена",
            (_, DiagnosticPhase::Cancelled) => "Проверка отменена",
        };
        let mut dismiss = false;
        // A flat tonal inset, not a coloured alert card. Only the semantic glyph
        // carries a vivid success colour; failures use a muted coral glyph.
        Frame::new()
            .fill(SURFACE_RAISED)
            .corner_radius(RADIUS_SMALL)
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width((ui.available_width() - 2.0).max(160.0));
                ui.spacing_mut().item_spacing.y = 3.0;
                ui.horizontal(|ui| {
                    if !running {
                        let (glyph_rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                        paint_completion_glyph(ui.painter(), glyph_rect, diagnostic.phase, tone);
                    }
                    ui.label(label_semi(headline, 12.0, if running { TEXT_SECONDARY } else { TEXT_PRIMARY }));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let (rect, response) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
                        if response.hovered() {
                            ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_SMALL), SURFACE_HOVER);
                        }
                        ui.painter().text(
                            rect.center() - Vec2::new(0.0, 1.0),
                            Align2::CENTER_CENTER,
                            "×",
                            regular_font(15.0),
                            if response.hovered() { TEXT_PRIMARY } else { TEXT_MUTED },
                        );
                        if response.on_hover_cursor(CursorIcon::PointingHand).on_hover_text("Скрыть результат проверки").clicked() {
                            dismiss = true;
                        }
                    });
                });

                if running {
                    // Progress is static text driven only by backend state updates.
                    // No spinner, progress bar, shimmer or continuous repaint.
                    ui.label(label_regular(format!("Отправлено {} из {}", diagnostic.sent, diagnostic.planned), 11.5, TEXT_SECONDARY));
                } else if diagnostic.received > 0 {
                    let count_label = if diagnostic.kind == DiagnosticKind::Ping { "Ответов" } else { "Доставлено" };
                    let mut summary = format!(
                        "{count_label} {}/{} · потери {}%",
                        diagnostic.received,
                        diagnostic.planned,
                        diagnostic.loss_percent.unwrap_or(0)
                    );
                    if let (Some(min), Some(avg), Some(max)) = (diagnostic.min_ms, diagnostic.avg_ms, diagnostic.max_ms) {
                        summary.push_str(&format!(" · RTT мин {} / средн {} / макс {} мс", rtt_text(min), rtt_text(avg), rtt_text(max)));
                    }
                    if let Some(route) = diagnostic.route {
                        summary.push_str(match route {
                            DiagnosticRoute::Direct => " · P2P",
                            DiagnosticRoute::Relay => " · relay",
                            DiagnosticRoute::Mixed => " · P2P + relay",
                        });
                    }
                    ui.add(egui::Label::new(label_regular(summary, 11.5, TEXT_SECONDARY)).wrap());
                    if diagnostic.phase == DiagnosticPhase::Partial {
                        ui.add(egui::Label::new(label_regular("Часть проверочных пакетов не вернулась за отведённое время.", 11.0, WARNING)).wrap());
                    } else if diagnostic.phase == DiagnosticPhase::Cancelled {
                        ui.add(egui::Label::new(label_regular("Проверка прервана до завершения.", 11.0, TEXT_MUTED)).wrap());
                    }
                } else {
                    let hint = if diagnostic.phase == DiagnosticPhase::Cancelled {
                        "Проверка прервана: участник или сессия стали недоступны."
                    } else {
                        match diagnostic.kind {
                            DiagnosticKind::Ping => "Ответа не получено за отведённое время. Возможны потери пакетов или недоступность участника.",
                            DiagnosticKind::Forwarding => "Эхо не вернулось. Возможно, у участника старая версия клиента или путь RadRust не пропускает пакеты.",
                        }
                    };
                    ui.add(egui::Label::new(label_regular(hint, 11.5, TEXT_SECONDARY)).wrap());
                }
                // Honest scope remains visible after every completed check.
                if !running {
                    let note = match diagnostic.kind {
                        DiagnosticKind::Ping => "RTT клиента RadRust по текущему маршруту. Это не ICMP.",
                        DiagnosticKind::Forwarding => "Проверен путь RadRust (P2P/relay). Wintun и сеть ОС не тестируются.",
                    };
                    ui.label(label_regular(note, 10.5, TEXT_MUTED));
                }
            });
        if dismiss {
            self.backend.send(BackendCmd::DismissDiagnostic {
                id: network.id.clone(),
                peer_ip: peer.ip.clone(),
            });
        }
        ui.add_space(6.0);
    }

    fn modal_room_info(&mut self, ui: &mut Ui, id: &str) {
        let Some(network) = self
            .model
            .store
            .networks
            .iter()
            .find(|n| n.id == id)
            .cloned()
        else {
            self.modal = Modal::None;
            return;
        };
        self.modal_header(ui, &network.name, &network.address);
        let snap = self.model.snapshots.get(id).cloned();
        Frame::new()
            .fill(SURFACE_INPUT)
            .stroke(Stroke::new(1.0_f32, HAIRLINE))
            .corner_radius(9)
            .inner_margin(Margin::symmetric(12, 9))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(network.address.clone())
                            .monospace()
                            .size(14.0)
                            .color(ACCENT_TEXT),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if painted_button(
                            ui,
                            158.0,
                            29.0,
                            "Скопировать адрес",
                            SURFACE_RAISED,
                            SURFACE_HOVER,
                            ACCENT_TEXT,
                            semibold_font(11.0),
                            None,
                            true,
                        )
                        .clicked()
                        {
                            self.copy_room_address(ui.ctx(), &network.address);
                        }
                    });
                });
            });
        ui.add_space(9.0);
        let state_label = match self.room_state(id) {
            "connected" => "Подключено",
            "starting" | "connecting" => "Подключение…",
            "reconnecting" => "Переподключение…",
            "error" => "Ошибка",
            _ => "Отключено",
        };
        ui.label(label_semi("СЕТЕВОЕ ПОДКЛЮЧЕНИЕ", 11.0, TEXT_MUTED));
        ui.add_space(2.0);
        let ip = snap
            .as_ref()
            .and_then(|s| match (&s.assigned_ip, s.prefix_len) {
                (Some(ip), Some(prefix)) => Some(format!("{ip}/{prefix}")),
                (Some(ip), None) => Some(ip.clone()),
                _ => None,
            });
        let tun = match snap.as_ref() {
            Some(s) if s.tun.ready => format!("Wintun · {} · MTU {}", s.tun.adapter_name, s.mtu),
            Some(s) if !s.tun.requested => "Отключён (без IP-трафика)".to_string(),
            Some(_) => "Не активен".to_string(),
            None => "Не запущен".to_string(),
        };
        let hub = snap
            .as_ref()
            .map(|s| s.hub_endpoint.clone())
            .unwrap_or_else(|| network.address.clone());
        self.detail_row(
            ui,
            "Состояние",
            state_label,
            if state_label == "Подключено" {
                SUCCESS
            } else {
                WARNING
            },
        );
        self.detail_row(
            ui,
            "Комнат активно",
            &format!(
                "{} из {}",
                self.model.snapshots.len(),
                self.model.store.networks.len()
            ),
            TEXT_PRIMARY,
        );
        self.detail_row(ui, "Сервер комнаты", &hub, TEXT_PRIMARY);
        self.detail_row(
            ui,
            "Ваш виртуальный IP",
            ip.as_deref().unwrap_or("не назначен"),
            TEXT_PRIMARY,
        );
        self.detail_row(
            ui,
            "Виртуальный адаптер",
            &tun,
            if snap.as_ref().is_some_and(|s| s.tun.ready) {
                SUCCESS
            } else {
                WARNING
            },
        );
        if let Some(s) = &snap {
            let direct = s.peers.iter().filter(|p| p.mode == "direct").count();
            let relay = s.peers.len().saturating_sub(direct);
            self.detail_row(
                ui,
                "P2P / relay",
                &format!("{direct} напрямую · {relay} через хаб"),
                if direct > 0 { SUCCESS } else { WARNING },
            );
        }
        ui.add_space(6.0);
        ui.label(label_semi("ТРАФИК ЭТОЙ КОМНАТЫ", 11.0, TEXT_MUTED));
        ui.add_space(2.0);
        let c = snap
            .as_ref()
            .map(|s| s.counters.clone())
            .unwrap_or_else(Counters::default);
        self.detail_row(
            ui,
            "Получено",
            &format!("{} · {} пакетов", format_bytes(c.rx_bytes), c.rx_packets),
            TEXT_PRIMARY,
        );
        self.detail_row(
            ui,
            "Отправлено",
            &format!("{} · {} пакетов", format_bytes(c.tx_bytes), c.tx_packets),
            TEXT_PRIMARY,
        );
        self.detail_row(
            ui,
            "Отброшено защитой",
            &format!("{} пакетов", c.dropped),
            if c.dropped > 0 { WARNING } else { TEXT_PRIMARY },
        );
        self.detail_row(
            ui,
            "Переподключений",
            &snap
                .as_ref()
                .map(|s| s.reconnects.to_string())
                .unwrap_or_else(|| "0".to_string()),
            TEXT_PRIMARY,
        );
        if snap.as_ref().is_some_and(|s| !s.tun.requested) {
            ui.add_space(6.0);
            Frame::new().fill(SURFACE_HOVER).corner_radius(8).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
                ui.add(egui::Label::new(label_regular("В этой комнате Wintun не активен: доступны только участники без IP-трафика. Виртуальный адаптер получает первая подключённая комната (или Wintun выключен в настройках / нет прав администратора).", 11.0, TEXT_SECONDARY)).wrap());
            });
        }
        if let Some(error) = snap.as_ref().and_then(|s| s.last_error.as_deref()) {
            ui.add_space(5.0);
            Frame::new()
                .fill(SURFACE_INPUT)
                .corner_radius(RADIUS_SMALL)
                .inner_margin(Margin::symmetric(10, 7))
                .show(ui, |ui| {
                    ui.add(egui::Label::new(label_regular(error, 11.0, TEXT_SECONDARY)).wrap());
                });
        }
        ui.add_space(12.0);
        if painted_button(
            ui,
            130.0,
            38.0,
            "Закрыть",
            ACCENT,
            ACCENT_HOVER,
            Color32::WHITE,
            semibold_font(13.0),
            None,
            true,
        )
        .clicked()
        {
            self.modal = Modal::None;
        }
    }

    fn detail_row(&self, ui: &mut Ui, key: &str, value: &str, value_color: Color32) {
        ui.horizontal(|ui| {
            ui.set_min_height(22.0);
            ui.label(label_regular(key, 12.0, TEXT_MUTED));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add(egui::Label::new(label_semi(value, 12.0, value_color)).wrap());
            });
        });
    }

    fn render_modal(&mut self, ctx: &egui::Context) {
        if matches!(self.modal, Modal::None | Modal::Topology(_)) {
            return;
        }
        let screen = ctx.screen_rect();
        egui::Area::new(Id::new("modal_backdrop"))
            .order(Order::Foreground)
            .fixed_pos(Pos2::ZERO)
            .show(ctx, |ui| {
                let (rect, _) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter()
                    .rect_filled(rect, CornerRadius::ZERO, Color32::from_black_alpha(170));
            });
        egui::Area::new(Id::new("modal_card"))
            .order(Order::Foreground)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                Frame::new()
                    .fill(SURFACE_RAISED)
                    .stroke(Stroke::new(1.0_f32, BORDER_CONTROL))
                    .corner_radius(15)
                    .inner_margin(Margin::same(21))
                    .show(ui, |ui| {
                        ui.set_width(420.0);
                        match self.modal.clone() {
                            Modal::Add => self.modal_add(ui),
                            Modal::Settings => self.modal_settings(ui),
                            Modal::About => self.modal_about(ui),
                            Modal::WintunLicense => self.modal_wintun_license(ui),
                            Modal::Forget => self.modal_forget(ui),
                            Modal::RoomInfo(id) => self.modal_room_info(ui, &id),
                            Modal::None | Modal::Topology(_) => {}
                        }
                    });
            });
    }

    fn modal_header(&mut self, ui: &mut Ui, title: &str, subtitle: &str) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(label_semi(title, 19.0, TEXT_PRIMARY));
                ui.label(label_regular(subtitle, 12.0, TEXT_MUTED));
            });
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                if painted_button(
                    ui,
                    30.0,
                    28.0,
                    "×",
                    Color32::TRANSPARENT,
                    SURFACE_HOVER,
                    TEXT_MUTED,
                    regular_font(18.0),
                    None,
                    true,
                )
                .clicked()
                {
                    self.modal = Modal::None;
                }
            });
        });
        ui.add_space(11.0);
    }

    fn field_label(ui: &mut Ui, label: &str) {
        ui.label(label_semi(label, 11.5, TEXT_SECONDARY));
        ui.add_space(-4.0);
    }

    fn inline_error(ui: &mut Ui, message: &str) {
        Frame::new()
            .fill(SURFACE_INPUT)
            .corner_radius(RADIUS_SMALL)
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(label_semi("!", 12.5, DANGER));
                    ui.add(
                        egui::Label::new(label_regular(message.to_string(), 11.5, TEXT_SECONDARY))
                            .wrap(),
                    );
                });
            });
    }

    fn tun_option(ui: &mut Ui, use_tun: &mut bool, can_wintun: bool) {
        ui.add_space(3.0);
        if can_wintun {
            ui.checkbox(
                use_tun,
                label_regular(
                    "Использовать Wintun для новых подключений",
                    12.5,
                    TEXT_SECONDARY,
                ),
            );
            ui.label(label_regular("Включено: полноценный виртуальный LAN. Выключено: только участники без IP-трафика.", 10.5, TEXT_MUTED));
        } else {
            *use_tun = false;
            Frame::new()
                .fill(SURFACE_RAISED)
                .corner_radius(RADIUS_MEDIUM)
                .inner_margin(Margin::symmetric(14, 10))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(label_semi("!", 13.0, WARNING));
                        ui.add(egui::Label::new(label_regular(
                            "GUI запущено без прав администратора. Сейчас доступны участники без IP-трафика. Для полноценного VPN закройте окно и запустите EXE от имени администратора.",
                            11.0,
                            TEXT_SECONDARY,
                        )).wrap());
                    });
                });
        }
    }

    fn modal_add(&mut self, ui: &mut Ui) {
        self.modal_header(
            ui,
            "Добавить сеть",
            "Введите IP или домен CLI-сервера radrust-hub",
        );
        let Some(form) = self.add.as_mut() else {
            self.modal = Modal::None;
            return;
        };
        Self::field_label(ui, "Адрес комнаты (IP или домен, можно с портом)");
        ui.add(
            text_input(
                &mut form.address,
                "203.0.113.5  или  vpn.example.com:42801",
                14.0,
            )
            .char_limit(300),
        );
        let trimmed = form.address.trim();
        if !trimmed.is_empty() {
            match normalize_room_address(trimmed) {
                Ok(normalized) => {
                    ui.add_space(1.0);
                    ui.label(label_semi(
                        format!("Сеть будет доступна по адресу {normalized}"),
                        11.0,
                        TEXT_SECONDARY,
                    ));
                }
                Err(err) => {
                    ui.add_space(1.0);
                    ui.label(label_regular(format!("{err}"), 10.8, WARNING));
                }
            }
        } else {
            ui.label(label_regular(
                format!("Без порта используется стандартный UDP-порт {DEFAULT_HUB_PORT}."),
                10.5,
                TEXT_MUTED,
            ));
        }
        ui.add_space(4.0);
        Self::field_label(ui, "Ваше имя в сети");
        ui.add(text_input(&mut form.display_name, "Как вас увидят участники", 13.0).char_limit(32));
        Self::tun_option(ui, &mut form.use_tun, self.model.can_wintun);
        if let Some(error) = &form.error {
            ui.add_space(6.0);
            Self::inline_error(ui, error);
        }
        ui.add_space(11.0);
        let mut submit = false;
        let mut cancel = false;
        ui.horizontal(|ui| {
            let width = ((ui.available_width() - 8.0) * 0.5).floor();
            if painted_button(
                ui,
                width,
                40.0,
                "Отмена",
                SURFACE_HOVER,
                HAIRLINE,
                TEXT_SECONDARY,
                semibold_font(13.0),
                Some(Stroke::new(1.0_f32, HAIRLINE)),
                true,
            )
            .clicked()
            {
                cancel = true;
            }
            if painted_button(
                ui,
                width,
                40.0,
                "Добавить и войти",
                ACCENT,
                ACCENT_HOVER,
                Color32::WHITE,
                semibold_font(13.0),
                None,
                true,
            )
            .clicked()
            {
                submit = true;
            }
        });
        if cancel {
            self.modal = Modal::None;
            return;
        }
        if submit {
            let address = form.address.trim().to_string();
            let display = form.display_name.trim().to_string();
            let error = if display.is_empty() {
                Some("Введите имя в сети".to_string())
            } else if let Err(err) = normalize_room_address(&address) {
                Some(format!("{err:#}"))
            } else {
                None
            };
            if let Some(message) = error {
                form.error = Some(message);
            } else {
                self.backend.send(BackendCmd::AddNetwork {
                    display_name: display,
                    address,
                    use_tun: form.use_tun,
                });
                self.modal = Modal::None;
            }
        }
    }

    fn modal_settings(&mut self, ui: &mut Ui) {
        self.modal_header(
            ui,
            "Настройки",
            "Общие параметры RadRust VPN на этом компьютере",
        );
        Self::field_label(ui, "Ваше имя в сети");
        ui.add(
            text_input(&mut self.settings_name, "Имя для новых подключений", 13.0).char_limit(32),
        );
        ui.label(label_regular("Применяется к новым подключениям. Уже открытые комнаты сохраняют имя до переподключения.", 10.5, TEXT_MUTED));
        ui.add_space(7.0);
        let mut enabled = self.settings_use_tun;
        Self::tun_option(ui, &mut enabled, self.model.can_wintun);
        self.settings_use_tun = enabled;
        if let Some(error) = &self.settings_error {
            ui.add_space(6.0);
            Self::inline_error(ui, error);
        }
        ui.add_space(12.0);
        let mut save = false;
        let mut cancel = false;
        ui.horizontal(|ui| {
            let width = ((ui.available_width() - 8.0) * 0.5).floor();
            if painted_button(
                ui,
                width,
                40.0,
                "Отмена",
                SURFACE_HOVER,
                HAIRLINE,
                TEXT_SECONDARY,
                semibold_font(13.0),
                Some(Stroke::new(1.0_f32, HAIRLINE)),
                true,
            )
            .clicked()
            {
                cancel = true;
            }
            if painted_button(
                ui,
                width,
                40.0,
                "Сохранить",
                ACCENT,
                ACCENT_HOVER,
                Color32::WHITE,
                semibold_font(13.0),
                None,
                true,
            )
            .clicked()
            {
                save = true;
            }
        });
        if cancel {
            self.modal = Modal::None;
            return;
        }
        if save {
            let name = self.settings_name.trim().to_string();
            if name.is_empty() {
                self.settings_error = Some("Имя в сети не может быть пустым".to_string());
            } else {
                self.backend.send(BackendCmd::UpdateSettings {
                    display_name: name,
                    use_tun: self.settings_use_tun,
                });
                self.modal = Modal::None;
                self.toast_tone(ToastTone::Success, "Настройки сохранены");
            }
        }
    }

    fn modal_about(&mut self, ui: &mut Ui) {
        self.modal_header(
            ui,
            "RadRust VPN",
            &format!("Версия {}", env!("CARGO_PKG_VERSION")),
        );
        ui.label(label_regular("Нативный многокомнатный VPN-клиент. Комнаты создаёт только отдельный CLI-сервер radrust-hub.", 12.5, TEXT_SECONDARY));
        ui.add_space(8.0);
        for line in [
            "• Интерфейс: egui / eframe, системный рендерер Windows.",
            "• Комнаты: IP или домен CLI-сервера; можно подключиться к одной или ко всем сразу.",
            "• У каждой комнаты свои участники, виртуальный IP, RTT и статус P2P/relay.",
            "• Транспорт: QUIC + TLS 1.3. IP-трафик идёт напрямую P2P, при недоступности — через relay хаба.",
            "• Сертификат хаба закрепляется при первом добавлении; прямой пир доказывает ключ Ed25519.",
            "• VPN: Wintun L3, IPv4, при запуске от имени администратора.",
        ] {
            ui.label(label_regular(line, 12.0, TEXT_MUTED));
        }
        ui.add_space(9.0);
        Frame::new().fill(SURFACE_HOVER).corner_radius(RADIUS_SMALL).inner_margin(Margin::symmetric(12, 10)).show(ui, |ui| {
            ui.add(egui::Label::new(label_regular(
                "RadRust VPN — независимая clean-room реализация на Rust. Не связана с Famatech и не совместима с оригинальным Radmin VPN, его клиентами и серверами.",
                11.5,
                TEXT_SECONDARY,
            )).wrap());
        });
        ui.add_space(13.0);
        ui.horizontal(|ui| {
            if painted_button(
                ui,
                174.0,
                38.0,
                "Лицензия Wintun",
                SURFACE_HOVER,
                HAIRLINE,
                TEXT_SECONDARY,
                semibold_font(12.5),
                Some(Stroke::new(1.0_f32, HAIRLINE)),
                true,
            )
            .on_hover_text("Официальный Wintun встроен в этот EXE; показать полный текст лицензии")
            .clicked()
            {
                self.modal = Modal::WintunLicense;
            }
            if painted_button(
                ui,
                130.0,
                38.0,
                "Закрыть",
                ACCENT,
                ACCENT_HOVER,
                Color32::WHITE,
                semibold_font(13.0),
                None,
                true,
            )
            .clicked()
            {
                self.modal = Modal::None;
            }
        });
    }

    fn modal_wintun_license(&mut self, ui: &mut Ui) {
        self.modal_header(
            ui,
            "Лицензия Wintun",
            &format!(
                "Официальный Wintun {} amd64 встроен в этот EXE без изменений",
                radrust::wintun_embedded::EMBEDDED_WINTUN_VERSION
            ),
        );
        ui.label(label_regular(
            format!(
                "SHA-256: {}",
                radrust::wintun_embedded::EMBEDDED_WINTUN_SHA256
            ),
            10.8,
            TEXT_MUTED,
        ));
        ui.add_space(7.0);
        Frame::new()
            .fill(SURFACE_INPUT)
            .stroke(Stroke::new(1.0_f32, HAIRLINE))
            .corner_radius(9)
            .inner_margin(Margin::same(11))
            .show(ui, |ui| {
                ScrollArea::vertical()
                    .id_salt("wintun_license_scroll")
                    .max_height(390.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.add(
                            egui::Label::new(label_regular(
                                radrust::wintun_embedded::EMBEDDED_WINTUN_LICENSE,
                                10.8,
                                TEXT_SECONDARY,
                            ))
                            .wrap(),
                        );
                    });
            });
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if painted_button(
                ui,
                130.0,
                38.0,
                "Назад",
                SURFACE_HOVER,
                HAIRLINE,
                TEXT_SECONDARY,
                semibold_font(13.0),
                Some(Stroke::new(1.0_f32, HAIRLINE)),
                true,
            )
            .clicked()
            {
                self.modal = Modal::About;
            }
            if painted_button(
                ui,
                130.0,
                38.0,
                "Закрыть",
                ACCENT,
                ACCENT_HOVER,
                Color32::WHITE,
                semibold_font(13.0),
                None,
                true,
            )
            .clicked()
            {
                self.modal = Modal::None;
            }
        });
    }

    fn modal_forget(&mut self, ui: &mut Ui) {
        self.modal_header(
            ui,
            "Удалить комнату из списка?",
            &format!("«{}»", self.forget_name),
        );
        ui.add(egui::Label::new(label_regular(
            "Сохранённый адрес, профиль и закреплённый сертификат этой комнаты будут удалены с этого компьютера. Если комната подключена, она будет отключена. Сам CLI-сервер и другие участники затронуты не будут.",
            12.5,
            TEXT_SECONDARY,
        )).wrap());
        ui.add_space(13.0);
        let mut confirm = false;
        let mut cancel = false;
        ui.horizontal(|ui| {
            let width = ((ui.available_width() - 8.0) * 0.5).floor();
            if painted_button(
                ui,
                width,
                40.0,
                "Отмена",
                SURFACE_HOVER,
                HAIRLINE,
                TEXT_SECONDARY,
                semibold_font(13.0),
                Some(Stroke::new(1.0_f32, HAIRLINE)),
                true,
            )
            .clicked()
            {
                cancel = true;
            }
            if painted_button(
                ui,
                width,
                40.0,
                "Удалить комнату",
                DANGER_FILL,
                DANGER_FILL_HOVER,
                Color32::WHITE,
                semibold_font(13.0),
                None,
                true,
            )
            .clicked()
            {
                confirm = true;
            }
        });
        if cancel {
            self.forget_id = None;
            self.modal = Modal::None;
            return;
        }
        if confirm {
            if let Some(id) = self.forget_id.take() {
                self.backend.send(BackendCmd::Forget { id });
                self.toast_tone(ToastTone::Success, "Комната удалена из списка");
            }
            self.modal = Modal::None;
        }
    }

    fn render_toast(&mut self, ctx: &egui::Context) {
        let Some(toast) = self.toast.clone() else {
            return;
        };
        let elapsed = toast.started.elapsed();
        let duration = toast.tone.duration();
        if elapsed >= duration {
            self.toast = None;
            return;
        }
        // One wake-up at expiry. No slide, progress bar or 60 Hz repaint loop.
        ctx.request_repaint_after(duration - elapsed);
        egui::Area::new(Id::new("toast"))
            .order(Order::Tooltip)
            .interactable(false)
            .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -20.0))
            .show(ctx, |ui| {
                Frame::new()
                    .fill(SURFACE_RAISED)
                    .corner_radius(RADIUS_MEDIUM)
                    .inner_margin(Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        ui.set_min_width(210.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 7.0;
                            match toast.tone {
                                ToastTone::Success => {
                                    let (rect, _) =
                                        ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                                    paint_check_mark(ui.painter(), rect.center(), 14.0, SUCCESS);
                                }
                                ToastTone::Warning => {
                                    let (rect, _) =
                                        ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                                    ui.painter().text(
                                        rect.center(),
                                        Align2::CENTER_CENTER,
                                        "!",
                                        semibold_font(12.0),
                                        WARNING,
                                    );
                                }
                                ToastTone::Info => {}
                            }
                            ui.add(egui::Label::new(label_regular(
                                toast.message.clone(),
                                12.5,
                                TEXT_PRIMARY,
                            )));
                        });
                    });
            });
    }

    #[cfg(debug_assertions)]
    fn debug_automation(&mut self) {
        let env = |key: &str| std::env::var(key).ok();
        match env("RADRUST_GUI_DEBUG_OPEN").as_deref() {
            Some("add") | Some("join") | Some("create") => self.open_add(),
            Some("settings") => self.open_settings(),
            Some("about") => self.modal = Modal::About,
            Some("licenses") | Some("license") => self.modal = Modal::WintunLicense,
            Some("forget") => {
                if let Some(network) = self.model.store.networks.first() {
                    self.forget_id = Some(network.id.clone());
                    self.forget_name = network.name.clone();
                    self.modal = Modal::Forget;
                }
            }
            _ => {}
        }
        self.debug_force_collapsed = env("RADRUST_GUI_DEBUG_COLLAPSED").as_deref() == Some("1");
        let display = env("RADRUST_GUI_DEBUG_NAME").unwrap_or_else(|| "Алексей".to_string());
        if let Some(list) = env("RADRUST_GUI_DEBUG_ADDS") {
            let use_tun = self.model.can_wintun;
            for address in list.split('|').map(str::trim).filter(|s| !s.is_empty()) {
                self.backend.send(BackendCmd::AddNetwork {
                    display_name: display.clone(),
                    address: address.to_string(),
                    use_tun,
                });
            }
        }
        if env("RADRUST_GUI_DEBUG_CONNECT_ALL").as_deref() == Some("1") {
            self.backend.send(BackendCmd::ConnectAll { use_tun: false });
        }
    }

    #[cfg(debug_assertions)]
    fn debug_topology_hook(&mut self, ctx: &egui::Context) {
        if self.topology_ui.is_some() || self.modal != Modal::None {
            return;
        }
        let Ok(spec) = std::env::var("RADRUST_GUI_DEBUG_TOPOLOGY") else {
            return;
        };
        let delay = std::env::var("RADRUST_GUI_DEBUG_TOPOLOGY_DELAY_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(3000);
        if spec.is_empty()
            || spec == "0"
            || self.debug_started.elapsed() < Duration::from_millis(delay)
        {
            return;
        }
        let target = std::env::var("RADRUST_GUI_DEBUG_TOPOLOGY_ROOM").unwrap_or_default();
        for (id, snapshot) in &self.model.snapshots {
            if snapshot.state == "connected"
                && snapshot.assigned_ip.is_some()
                && (target.is_empty() || target == *id)
            {
                let id = id.clone();
                self.open_topology(ctx, id);
                break;
            }
        }
    }

    #[cfg(debug_assertions)]
    fn debug_tick(&mut self) {
        if !self.debug_disconnect_requested {
            if let Some(ms) = std::env::var("RADRUST_GUI_DEBUG_DISCONNECT_MS")
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
            {
                if self.debug_started.elapsed() >= Duration::from_millis(ms)
                    && self.active_count() > 0
                {
                    self.backend.send(BackendCmd::DisconnectAll);
                    self.debug_disconnect_requested = true;
                }
            }
        }
        if !self.debug_forget_requested && self.active_count() == 0 {
            if let Some(ms) = std::env::var("RADRUST_GUI_DEBUG_FORGET_MS")
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
            {
                if self.debug_started.elapsed() >= Duration::from_millis(ms) {
                    if let Some(network) = self.model.store.networks.first() {
                        self.backend.send(BackendCmd::Forget {
                            id: network.id.clone(),
                        });
                        self.debug_forget_requested = true;
                    }
                }
            }
        }
        if self.modal == Modal::None
            && std::env::var("RADRUST_GUI_DEBUG_OPEN").as_deref() == Ok("info")
        {
            if let Some(network) = self.model.store.networks.first() {
                self.modal = Modal::RoomInfo(network.id.clone());
            }
        }
        if !self.debug_diag_requested {
            if let Ok(spec) = std::env::var("RADRUST_GUI_DEBUG_DIAGNOSTIC") {
                let delay = std::env::var("RADRUST_GUI_DEBUG_DIAG_DELAY_MS")
                    .ok()
                    .and_then(|value| value.parse::<u64>().ok())
                    .unwrap_or(1_800);
                if self.debug_started.elapsed() >= Duration::from_millis(delay) {
                    let target = std::env::var("RADRUST_GUI_DEBUG_DIAG_TARGET").unwrap_or_default();
                    let kind = match spec.as_str() {
                        "ping" => Some(DiagnosticKind::Ping),
                        "forwarding" | "forward" => Some(DiagnosticKind::Forwarding),
                        _ => None,
                    };
                    if let Some(kind) = kind {
                        'rooms: for (room_id, snapshot) in &self.model.snapshots {
                            if snapshot.state != "connected" {
                                continue;
                            }
                            for peer in &snapshot.peers {
                                if target.is_empty()
                                    || target == "first"
                                    || target == peer.ip
                                    || target == peer.name
                                        && !matches!(
                                            peer.diagnostic.as_ref().map(|value| value.phase),
                                            Some(DiagnosticPhase::Running)
                                        )
                                {
                                    self.backend.send(BackendCmd::RunDiagnostic {
                                        id: room_id.clone(),
                                        peer_ip: peer.ip.clone(),
                                        kind,
                                    });
                                    self.debug_diag_requested = true;
                                    break 'rooms;
                                }
                            }
                        }
                    }
                }
            }
        }
        if !self.debug_diag_logged {
            for (room_id, snapshot) in &self.model.snapshots {
                for peer in &snapshot.peers {
                    let Some(diag) = peer.diagnostic.as_ref() else {
                        continue;
                    };
                    if diag.phase == DiagnosticPhase::Running {
                        continue;
                    }
                    let line = format!(
                        "[debug-diag] room={room_id} peer={} kind={:?} phase={:?} sent={} received={} planned={} loss={:?} min={:?} avg={:?} max={:?} route={:?} code={:?}",
                        peer.ip,
                        diag.kind,
                        diag.phase,
                        diag.sent,
                        diag.received,
                        diag.planned,
                        diag.loss_percent,
                        diag.min_ms,
                        diag.avg_ms,
                        diag.max_ms,
                        diag.route,
                        diag.detail_code
                    );
                    eprintln!("{line}");
                    if let Ok(path) = std::env::var("RADRUST_GUI_DEBUG_DIAG_OUT") {
                        if let Ok(mut file) = std::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(path)
                        {
                            use std::io::Write as _;
                            let _ = writeln!(file, "{line}");
                        }
                    }
                    self.debug_diag_logged = true;
                }
            }
        }
    }
}

enum RoomAction {
    ToggleExpand,
    ToggleConnection,
    Forget,
    CopyAddress,
    ShowInfo,
    RetryP2p,
    ShowTopology,
}

impl eframe::App for RadRustApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.sync_model();
        #[cfg(debug_assertions)]
        self.debug_tick();
        #[cfg(debug_assertions)]
        self.debug_topology_hook(ctx);
        if let Some(feedback) = &self.copy_feedback {
            let elapsed = feedback.started.elapsed();
            if elapsed >= COPY_FX_DURATION {
                self.copy_feedback = None;
            } else if elapsed < COPY_FEEDBACK_HOLD {
                // No frames are needed while the copied address simply stays green.
                ctx.request_repaint_after(COPY_FEEDBACK_HOLD - elapsed);
            } else {
                // Only the final 120 ms colour return eases back.
                ctx.request_repaint_after(Duration::from_millis(16));
            }
        }
        // Backend state polling only; running diagnostics have no animation timer.
        ctx.request_repaint_after(Duration::from_millis(100));
        self.paint_title_bar(ctx);
        if matches!(self.modal, Modal::Topology(_)) {
            self.render_topology(ctx);
        } else {
            egui::CentralPanel::default()
                .frame(Frame::new().fill(CANVAS).inner_margin(Margin {
                    left: 9,
                    right: 9,
                    top: 2,
                    bottom: 10,
                }))
                .show(ctx, |ui| {
                    self.paint_menu_row(ui);
                    ui.add_space(1.0);
                    self.paint_user_card(ui);
                    ui.add_space(6.0);
                    self.rooms_ui(ui);
                });
            self.render_modal(ctx);
        }
        self.render_toast(ctx);
    }
}

#[link(name = "user32")]
extern "system" {
    fn MessageBoxW(hwnd: *mut c_void, text: *const u16, caption: *const u16, flags: u32) -> i32;
}

fn show_startup_error(message: &str) {
    let text: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
    let caption: Vec<u16> = "RadRust VPN"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            0x00000010,
        );
    }
}

fn main() -> eframe::Result<()> {
    let backend = match GuiBackend::start() {
        Ok(backend) => backend,
        Err(err) => {
            show_startup_error(&format!("Не удалось запустить RadRust VPN:\n{err:#}"));
            return Ok(());
        }
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("RadRust VPN")
            .with_icon(std::sync::Arc::new(egui::IconData {
                rgba: include_bytes!("../../assets/radrust-icon-64.rgba").to_vec(),
                width: 64,
                height: 64,
            }))
            .with_inner_size([WINDOW_W, WINDOW_H])
            .with_min_inner_size([WINDOW_W, WINDOW_H])
            .with_resizable(true)
            .with_decorations(false)
            .with_transparent(false)
            .with_taskbar(true),
        ..Default::default()
    };
    let result = eframe::run_native(
        "RadRust VPN",
        options,
        Box::new(move |cc| Ok(Box::new(RadRustApp::new(cc, backend)))),
    );
    if let Err(err) = &result {
        show_startup_error(&format!("Не удалось открыть окно RadRust VPN:\n{err}"));
    }
    result
}

#[cfg(test)]
include!("radrust_gui/theme_tests.rs");
