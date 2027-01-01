#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
//! Native multi-room desktop client for RadRust VPN.
//!
//! Hosting is intentionally absent here: only radrust-hub.exe on a VPS or
//! other reachable machine creates a room. The interface follows the approved
//! compact «Список» v5 design: 440×660 for regular screens and a 920×660 focus
//! view for the live room topology.

use std::collections::HashSet;
#[cfg(windows)]
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(windows)]
use eframe::egui::ScrollArea;
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, CursorIcon, FontData, FontDefinitions, FontFamily,
    FontId, Frame, Id, Layout, Margin, Order, Painter, Pos2, Rect, Response, RichText, Sense,
    Shape, Stroke, StrokeKind, TextEdit, Ui, Vec2, ViewportBuilder, ViewportCommand, ViewportId,
};
use radrust::client::{normalize_room_address, DEFAULT_HUB_PORT};
use radrust::diagnostics::{DiagnosticKind, DiagnosticPhase, DiagnosticRoute, PeerDiagnostic};
use radrust::gui_backend::{BackendCmd, GuiBackend, GuiBackendHandle, GuiModel, SavedNetwork};
use radrust::health::{
    evaluate_health, evaluate_port, listener_label, port_positive, Finding, HealthFilter,
    HealthSeverity, LocalDiagnostic, TcpProbeOutcome,
};
use radrust::ports::{parse_tcp_port_input, PortListenerState};
use radrust::state::{PeerView, Snapshot};
use radrust::topology::{
    jitter_from_history, radial_layout, TopologyEdge, TopologyEdgeSample, TopologyEdgeState,
    TopologyNode, TopologyRoute, TopologySnapshot,
};

include!("radrust_gui/theme.rs");
include!("radrust_gui/roster_widgets.rs");
include!("radrust_gui/roster_model.rs");
include!("radrust_gui/topology_view.rs");
include!("radrust_gui/roster_main.rs");
include!("radrust_gui/roster_pages.rs");
#[cfg(windows)]
include!("radrust_gui/updater_view.rs");
#[cfg(not(windows))]
include!("radrust_gui/root_app.rs");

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
enum Screen {
    Main,
    Add,
    RoomInfo(String),
    Settings,
    About,
    WintunLicense,
    DeleteRoom {
        room_id: String,
        name: String,
        stage: DeleteStage,
        return_to: DeleteReturn,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DeleteStage {
    Confirm,
    Done,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DeleteReturn {
    Main,
    RoomInfo,
}

#[derive(Clone, PartialEq, Eq)]
struct PeerPanelState {
    room_id: String,
    peer_ip: String,
}

#[derive(Clone)]
struct AddForm {
    address: String,
    display_name: String,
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
}

impl ToastTone {
    fn duration(self) -> Duration {
        match self {
            Self::Success | Self::Info => Duration::from_millis(2_400),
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

fn rtt_text(ms: u32) -> String {
    if ms == 0 {
        "<1".to_string()
    } else {
        ms.to_string()
    }
}

struct RadRustApp {
    backend: GuiBackend,
    backend_handle: GuiBackendHandle,
    model: GuiModel,
    screen: Screen,
    add: Option<AddForm>,
    settings_name: String,
    settings_error: Option<String>,
    settings_saved: bool,
    toast: Option<Toast>,
    copy_feedback: Option<CopyFeedback>,
    topology_windows: Vec<TopologyWindow>,
    expanded_room: Option<String>,
    room_order: Vec<String>,
    known_rooms: HashSet<String>,
    peer_panel: Option<PeerPanelState>,
    room_menu: Option<String>,
    peer_panel_rect: Rect,
    peer_panel_opener: Rect,
    room_menu_rect: Rect,
    room_menu_opener: Rect,
    focus_input_pending: bool,
    #[cfg(debug_assertions)]
    debug_started: Instant,
    #[cfg(debug_assertions)]
    debug_disconnect_requested: bool,
    #[cfg(debug_assertions)]
    debug_forget_requested: bool,
    #[cfg(debug_assertions)]
    debug_force_collapsed: bool,
    #[cfg(debug_assertions)]
    debug_topology_closed: bool,
    #[cfg(debug_assertions)]
    debug_diag_requested: bool,
    #[cfg(debug_assertions)]
    debug_diag_logged: bool,
}

impl RadRustApp {
    fn from_context(ctx: &egui::Context, backend: GuiBackend) -> Self {
        install_fonts(ctx);
        let model = backend.model();
        let known_rooms = model.store.networks.iter().map(|n| n.id.clone()).collect();
        let mut ordered: Vec<&SavedNetwork> = model.store.networks.iter().collect();
        ordered.sort_by_key(|n| std::cmp::Reverse(n.last_used_ms));
        let room_order: Vec<String> = ordered.iter().map(|n| n.id.clone()).collect();
        let initial_expanded = room_order.first().cloned();
        let backend_handle = backend.handle();
        #[allow(unused_mut)]
        let mut app = Self {
            backend,
            backend_handle,
            model,
            screen: Screen::Main,
            add: None,
            settings_name: String::new(),
            settings_error: None,
            settings_saved: false,
            toast: None,
            copy_feedback: None,
            topology_windows: Vec::new(),
            expanded_room: initial_expanded,
            room_order,
            known_rooms,
            peer_panel: None,
            room_menu: None,
            peer_panel_rect: Rect::NOTHING,
            peer_panel_opener: Rect::NOTHING,
            room_menu_rect: Rect::NOTHING,
            room_menu_opener: Rect::NOTHING,
            focus_input_pending: false,
            #[cfg(debug_assertions)]
            debug_started: Instant::now(),
            #[cfg(debug_assertions)]
            debug_disconnect_requested: false,
            #[cfg(debug_assertions)]
            debug_forget_requested: false,
            #[cfg(debug_assertions)]
            debug_force_collapsed: false,
            #[cfg(debug_assertions)]
            debug_topology_closed: false,
            #[cfg(debug_assertions)]
            debug_diag_requested: false,
            #[cfg(debug_assertions)]
            debug_diag_logged: false,
        };
        #[cfg(debug_assertions)]
        {
            app.debug_automation();
            if app.debug_force_collapsed {
                app.expanded_room = None;
            }
        }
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

    fn close_menus(&mut self) {
        self.peer_panel = None;
        self.room_menu = None;
        self.peer_panel_rect = Rect::NOTHING;
        self.peer_panel_opener = Rect::NOTHING;
        self.room_menu_rect = Rect::NOTHING;
        self.room_menu_opener = Rect::NOTHING;
    }

    fn close_menus_if_click_outside(&mut self, ctx: &egui::Context) {
        let pressed = ctx.input(|i| i.pointer.any_pressed() && !i.pointer.secondary_pressed());
        let secondary = ctx.input(|i| i.pointer.secondary_pressed());
        if !(pressed || secondary) {
            return;
        }
        let Some(pos) = ctx.input(|i| i.pointer.interact_pos()) else {
            return;
        };
        if self.peer_panel.is_some()
            && !self.peer_panel_rect.contains(pos)
            && !self.peer_panel_opener.contains(pos)
        {
            self.peer_panel = None;
        }
        if self.room_menu.is_some()
            && !self.room_menu_rect.contains(pos)
            && !self.room_menu_opener.contains(pos)
        {
            self.room_menu = None;
        }
    }

    fn open_add(&mut self) {
        self.close_menus();
        self.add = Some(AddForm {
            address: String::new(),
            display_name: self.model.store.display_name.clone(),
            error: None,
        });
        self.screen = Screen::Add;
        self.focus_input_pending = true;
    }

    fn open_settings(&mut self) {
        self.close_menus();
        self.settings_name = self.model.store.display_name.clone();
        self.settings_error = None;
        self.settings_saved = false;
        self.screen = Screen::Settings;
        self.focus_input_pending = true;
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
                    self.expanded_room = Some(network.id.clone());
                }
            }
        }
        self.room_order.retain(|id| current_ids.contains(id));
        self.expanded_room = reconcile_expanded_room(self.expanded_room.take(), &self.room_order);
        if let Some(panel) = self.peer_panel.clone() {
            let peer_exists = self
                .model
                .snapshots
                .get(&panel.room_id)
                .is_some_and(|s| s.peers.iter().any(|p| p.ip == panel.peer_ip));
            if !peer_exists {
                self.peer_panel = None;
            }
        }
        if self
            .room_menu
            .as_ref()
            .is_some_and(|id| !current_ids.contains(id))
        {
            self.room_menu = None;
        }
        match &mut self.screen {
            Screen::RoomInfo(id) if !current_ids.contains(id) => {
                self.screen = Screen::Main;
            }
            Screen::DeleteRoom { room_id, stage, .. }
                if matches!(*stage, DeleteStage::Confirm) && !current_ids.contains(room_id) =>
            {
                *stage = DeleteStage::Done;
            }
            _ => {}
        }
        let mut kept = Vec::with_capacity(self.topology_windows.len());
        for window in self.topology_windows.drain(..) {
            if current_ids.contains(&window.room_id) {
                kept.push(window);
            } else {
                self.backend.send(BackendCmd::WatchTopology {
                    id: window.room_id,
                    enabled: false,
                });
            }
        }
        self.topology_windows = kept;
        self.known_rooms = current_ids;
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

    fn handle_escape(&mut self, ctx: &egui::Context) {
        if !ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            return;
        }
        match self.screen.clone() {
            Screen::Add => {
                self.add = None;
                self.screen = Screen::Main;
            }
            Screen::Settings => {
                self.screen = Screen::Main;
            }
            Screen::RoomInfo(_) => {
                self.screen = Screen::Main;
            }
            Screen::About => {
                self.screen = Screen::Settings;
            }
            Screen::WintunLicense => {
                self.screen = Screen::About;
            }
            Screen::DeleteRoom {
                room_id,
                name,
                stage,
                return_to,
            } => match stage {
                DeleteStage::Confirm => {
                    self.screen = match return_to {
                        DeleteReturn::RoomInfo
                            if self.model.store.networks.iter().any(|n| n.id == room_id) =>
                        {
                            Screen::RoomInfo(room_id)
                        }
                        _ => Screen::Main,
                    };
                }
                DeleteStage::Done => {
                    let _ = (room_id, name);
                    self.screen = Screen::Main;
                }
            },
            Screen::Main => {
                if self.peer_panel.is_some() {
                    self.peer_panel = None;
                } else if self.room_menu.is_some() {
                    self.room_menu = None;
                }
            }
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
        ctx.request_repaint_after(duration - elapsed);
        egui::Area::new(Id::new("toast"))
            .order(Order::Tooltip)
            .interactable(false)
            .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -18.0))
            .show(ctx, |ui| {
                Frame::new()
                    .fill(SURFACE_RAISED)
                    .stroke(Stroke::new(1.0_f32, BORDER_CONTROL))
                    .corner_radius(CornerRadius::same(RADIUS_MEDIUM))
                    .inner_margin(Margin::symmetric(14, 9))
                    .show(ui, |ui| {
                        ui.set_min_width(180.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 7.0;
                            match toast.tone {
                                ToastTone::Success => {
                                    let (rect, _) =
                                        ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                                    paint_check_mark(ui.painter(), rect.center(), 14.0, SUCCESS);
                                }
                                ToastTone::Info => {}
                            }
                            ui.add(
                                egui::Label::new(label_regular(
                                    toast.message.clone(),
                                    12.0,
                                    TEXT_PRIMARY,
                                ))
                                .wrap(),
                            );
                        });
                    });
            });
    }

    #[cfg(debug_assertions)]
    fn debug_automation(&mut self) {
        let env = |key: &str| std::env::var(key).ok();
        match env("RADRUST_GUI_DEBUG_OPEN").as_deref() {
            Some("add") | Some("join") | Some("create") => {
                self.open_add();
                if let Some(form) = self.add.as_mut() {
                    if let Ok(address) = std::env::var("RADRUST_GUI_DEBUG_ADD_ADDRESS") {
                        form.address = address;
                    }
                    if let Ok(name) = std::env::var("RADRUST_GUI_DEBUG_ADD_NAME") {
                        form.display_name = name;
                    }
                }
            }
            Some("settings") => self.open_settings(),
            Some("about") => self.screen = Screen::About,
            Some("licenses") | Some("license") => self.screen = Screen::WintunLicense,
            Some("forget") => {
                if let Some(network) = self.model.store.networks.first() {
                    self.screen = Screen::DeleteRoom {
                        room_id: network.id.clone(),
                        name: network.name.clone(),
                        stage: DeleteStage::Confirm,
                        return_to: DeleteReturn::Main,
                    };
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
            self.backend.send(BackendCmd::ConnectAll {
                use_tun: self.model.can_wintun,
            });
        }
    }

    #[cfg(debug_assertions)]
    fn debug_topology_hook(&mut self, ctx: &egui::Context) {
        if !self.topology_windows.is_empty() {
            if let Some(ms) = std::env::var("RADRUST_GUI_DEBUG_TOPOLOGY_CLOSE_MS")
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
            {
                let delay = std::env::var("RADRUST_GUI_DEBUG_TOPOLOGY_DELAY_MS")
                    .ok()
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(3000);
                if ms > 0
                    && !self.debug_topology_closed
                    && self.debug_started.elapsed() >= Duration::from_millis(delay + ms)
                {
                    self.debug_topology_closed = true;
                    let ids: Vec<ViewportId> = self
                        .topology_windows
                        .iter()
                        .map(|window| window.viewport_id)
                        .collect();
                    for id in ids {
                        ctx.send_viewport_cmd_to(id, ViewportCommand::Close);
                    }
                }
            }
            return;
        }
        if self.screen != Screen::Main || self.debug_topology_closed {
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
        if self.screen == Screen::Main
            && std::env::var("RADRUST_GUI_DEBUG_OPEN").as_deref() == Ok("info")
        {
            if let Some(network) = self.model.store.networks.first() {
                self.screen = Screen::RoomInfo(network.id.clone());
            }
        }
        if self.screen == Screen::Main
            && std::env::var("RADRUST_GUI_DEBUG_OPEN").as_deref() == Ok("forget")
        {
            if let Some(network) = self.model.store.networks.first() {
                self.screen = Screen::DeleteRoom {
                    room_id: network.id.clone(),
                    name: network.name.clone(),
                    stage: DeleteStage::Confirm,
                    return_to: DeleteReturn::Main,
                };
            }
        }
        if self.screen == Screen::Main {
            let flag = |key: &str| std::env::var(key).is_ok_and(|v| !v.is_empty() && v != "0");
            if flag("RADRUST_GUI_DEBUG_ROOM_MENU") && self.room_menu.is_none() {
                if let Some(network) = self.model.store.networks.first() {
                    self.room_menu = Some(network.id.clone());
                }
            }
            if flag("RADRUST_GUI_DEBUG_PEER_MENU") && self.peer_panel.is_none() {
                let target = self
                    .model
                    .snapshots
                    .iter()
                    .filter(|(_, snapshot)| snapshot.state == "connected")
                    .find_map(|(room_id, snapshot)| {
                        snapshot
                            .peers
                            .first()
                            .map(|peer| (room_id.clone(), peer.ip.clone()))
                    });
                if let Some((room_id, peer_ip)) = target {
                    self.peer_panel = Some(PeerPanelState { room_id, peer_ip });
                }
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
                                let target_matches = target.is_empty()
                                    || target == "first"
                                    || target == peer.ip
                                    || target == peer.name;
                                let running = matches!(
                                    peer.diagnostic.as_ref().map(|value| value.phase),
                                    Some(DiagnosticPhase::Running)
                                );
                                if target_matches && !running {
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
                        peer.ip, diag.kind, diag.phase, diag.sent, diag.received, diag.planned, diag.loss_percent,
                        diag.min_ms, diag.avg_ms, diag.max_ms, diag.route, diag.detail_code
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

impl eframe::App for RadRustApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.sync_model();
        #[cfg(debug_assertions)]
        {
            self.debug_tick();
            self.debug_topology_hook(ctx);
        }
        if let Some(feedback) = &self.copy_feedback {
            let elapsed = feedback.started.elapsed();
            if elapsed >= COPY_FX_DURATION {
                self.copy_feedback = None;
            } else if elapsed < COPY_FEEDBACK_HOLD {
                ctx.request_repaint_after(COPY_FEEDBACK_HOLD - elapsed);
            } else {
                ctx.request_repaint_after(Duration::from_millis(16));
            }
        }
        ctx.request_repaint_after(Duration::from_millis(100));
        self.close_menus_if_click_outside(ctx);
        self.handle_escape(ctx);
        paint_roster_titlebar(ctx, None);
        match self.screen.clone() {
            Screen::Add
            | Screen::RoomInfo(_)
            | Screen::Settings
            | Screen::About
            | Screen::WintunLicense => {
                self.render_roster_page(ctx);
            }
            Screen::DeleteRoom { .. } => {
                self.render_main(ctx);
                self.render_delete_room_modal(ctx);
            }
            Screen::Main => {
                self.render_main(ctx);
            }
        }
        self.sync_topology_windows(ctx);
        self.render_toast(ctx);
    }
}

#[cfg(windows)]
#[link(name = "user32")]
extern "system" {
    fn MessageBoxW(hwnd: *mut c_void, text: *const u16, caption: *const u16, flags: u32) -> i32;
}

#[cfg(windows)]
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

#[cfg(not(windows))]
fn show_startup_error(message: &str) {
    eprintln!("{message}");
}

fn radrust_icon() -> Arc<egui::IconData> {
    Arc::new(egui::IconData {
        rgba: include_bytes!("../../assets/radrust-icon-64.rgba").to_vec(),
        width: 64,
        height: 64,
    })
}

fn main() -> eframe::Result<()> {
    #[cfg(windows)]
    if radrust::updater::is_helper_invocation() {
        std::process::exit(radrust::updater::run_helper_cli());
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("RadRust VPN")
            .with_icon(radrust_icon())
            .with_inner_size([WINDOW_W, WINDOW_H])
            .with_min_inner_size([WINDOW_W, WINDOW_H])
            .with_resizable(false)
            .with_maximize_button(false)
            .with_decorations(false)
            .with_transparent(false)
            .with_taskbar(true),
        ..Default::default()
    };
    let result = eframe::run_native(
        "RadRust VPN",
        options,
        Box::new(move |cc| {
            #[cfg(windows)]
            let app = RootApp::new(UpdaterApp::new(cc));
            #[cfg(not(windows))]
            let app = RootApp::new(cc);
            Ok(Box::new(app))
        }),
    );
    if let Err(err) = &result {
        show_startup_error(&format!("Не удалось открыть окно RadRust VPN:\n{err}"));
    }
    result
}

#[cfg(test)]
include!("radrust_gui/theme_tests.rs");
