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
use std::net::UdpSocket;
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
use radrust::state::{Counters, PeerView, Snapshot};

include!("radrust_gui/theme.rs");

// Hierarchy through geometry: the room is the primary container, while
// participants live in a shorter, borderless and indented list inside it.
const ROOM_HEADER_H: f32 = 52.0;
const ROOM_HEADER_PAD_Y: f32 = 7.0;
const ROOM_AVATAR_D: f32 = 32.0;
const PEER_LIST_INSET_LEFT: f32 = 30.0;
const PEER_LIST_INSET_RIGHT: f32 = 12.0;
const PEER_RAIL_X: f32 = 18.0;
const PEER_ROW_H: f32 = 44.0;
const PEER_AVATAR_D: f32 = 26.0;
const PEER_AVATAR_GAP: f32 = 9.0;
const PEER_LINE_H: f32 = 19.0;
const PEER_RIGHT_W: f32 = 136.0;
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
}

struct AddForm {
    address: String,
    display_name: String,
    use_tun: bool,
    error: Option<String>,
}

const COPY_FX_DURATION: Duration = Duration::from_millis(950);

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
    fn accent(self) -> Color32 {
        match self {
            Self::Info => CYAN_HI,
            Self::Success => GREEN,
            Self::Warning => AMBER,
        }
    }

    fn background(self) -> Color32 {
        match self {
            Self::Info => Color32::from_rgb(40, 30, 68),
            Self::Success => Color32::from_rgb(17, 46, 46),
            Self::Warning => Color32::from_rgb(55, 42, 22),
        }
    }

    fn duration(self) -> Duration {
        match self {
            Self::Success | Self::Info => Duration::from_millis(3_100),
            Self::Warning => Duration::from_millis(4_600),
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
enum MenuIcon {
    Copy,
    Pulse,
    Packets,
    Bolt,
    EyeOff,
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
}

/// Four ascending signal bars + colour scale, inspired by the ping_1bar…
/// ping_4bar widgets found in Radmin VPN's CNodeWidget. Thresholds are our own
/// modern latency bands rather than a claim about Radmin's private constants.
fn latency_quality(latency_ms: Option<u32>) -> (usize, Color32) {
    match latency_ms {
        None => (0, FAINT),
        Some(ms) if ms <= 35 => (4, GREEN),
        Some(ms) if ms <= 75 => (3, Color32::from_rgb(103, 201, 255)),
        Some(ms) if ms <= 140 => (2, AMBER),
        Some(_) => (1, DANGER),
    }
}

fn smoothstep(edge0: f32, edge1: f32, value: f32) -> f32 {
    let t = ((value - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

fn with_alpha(color: Color32, alpha: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(
        color.r(),
        color.g(),
        color.b(),
        (alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
    )
}

/// Draw a compact check whose two strokes can be revealed with progress 0..1.
fn paint_check_mark(
    painter: &egui::Painter,
    center: Pos2,
    size: f32,
    progress: f32,
    color: Color32,
) {
    let first = center + Vec2::new(-0.42 * size, 0.02 * size);
    let elbow = center + Vec2::new(-0.10 * size, 0.33 * size);
    let end = center + Vec2::new(0.46 * size, -0.32 * size);
    let stroke = Stroke::new((size * 0.17).max(1.5), color);
    let first_p = (progress / 0.42).clamp(0.0, 1.0);
    if first_p > 0.0 {
        painter.line_segment([first, first + (elbow - first) * first_p], stroke);
    }
    let second_p = ((progress - 0.42) / 0.58).clamp(0.0, 1.0);
    if second_p > 0.0 {
        painter.line_segment([elbow, elbow + (end - elbow) * second_p], stroke);
    }
}

fn paint_menu_icon(painter: &egui::Painter, rect: Rect, icon: MenuIcon, color: Color32) {
    let c = rect.center();
    let stroke = Stroke::new(1.5_f32, color);
    match icon {
        MenuIcon::Copy => {
            let back = Rect::from_center_size(c + Vec2::new(-2.6, -2.6), Vec2::splat(8.5));
            let front = Rect::from_center_size(c + Vec2::new(2.4, 2.4), Vec2::splat(8.5));
            painter.rect_stroke(back, CornerRadius::same(2), stroke, StrokeKind::Inside);
            painter.rect_filled(front, CornerRadius::same(2), CARD);
            painter.rect_stroke(front, CornerRadius::same(2), stroke, StrokeKind::Inside);
        }
        MenuIcon::Pulse => {
            painter.circle_stroke(c, 6.2, stroke);
            painter.circle_filled(c, 1.7, color);
            painter.line_segment([c, c + Vec2::new(3.5, -4.5)], stroke);
            painter.circle_stroke(c, 2.8, Stroke::new(1.0_f32, with_alpha(color, 0.55)));
        }
        MenuIcon::Packets => {
            for (y, w) in [(-4.5_f32, 7.5_f32), (0.0, 10.5), (4.5, 6.0)] {
                let left = c + Vec2::new(-7.0, y);
                painter.line_segment([left, left + Vec2::new(w, 0.0)], stroke);
                painter.circle_filled(left, 1.5, color);
            }
            painter.line_segment(
                [c + Vec2::new(2.0, 4.5), c + Vec2::new(6.0, 4.5)],
                Stroke::new(1.2_f32, with_alpha(color, 0.55)),
            );
        }
        MenuIcon::Bolt => {
            let points = vec![
                c + Vec2::new(-1.2, -7.0),
                c + Vec2::new(3.6, -1.0),
                c + Vec2::new(0.6, -1.0),
                c + Vec2::new(1.6, 7.0),
                c + Vec2::new(-3.8, 0.3),
                c + Vec2::new(-0.4, 0.3),
                c + Vec2::new(-1.2, -7.0),
            ];
            painter.add(Shape::line(points, Stroke::new(1.45_f32, color)));
        }
        MenuIcon::EyeOff => {
            let eye = Rect::from_center_size(c, Vec2::new(14.0, 8.5));
            painter.rect_stroke(eye, CornerRadius::same(4), stroke, StrokeKind::Inside);
            painter.circle_filled(c, 1.8, color);
            painter.line_segment([c + Vec2::new(-6.5, 6.0), c + Vec2::new(6.5, -6.0)], stroke);
        }
    }
}

fn paint_completion_glyph(
    painter: &egui::Painter,
    rect: Rect,
    phase: DiagnosticPhase,
    tone: Color32,
) {
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.34;
    let dark = Color32::from_rgb(17, 15, 24);
    painter.circle_filled(c, r, tone);
    let stroke = Stroke::new((r * 0.21).max(1.35), dark);
    match phase {
        DiagnosticPhase::Passed => paint_check_mark(painter, c, r * 1.25, 1.0, dark),
        DiagnosticPhase::Partial => {
            painter.line_segment(
                [c + Vec2::new(0.0, -r * 0.55), c + Vec2::new(0.0, r * 0.12)],
                stroke,
            );
            painter.circle_filled(c + Vec2::new(0.0, r * 0.48), stroke.width * 0.58, dark);
        }
        DiagnosticPhase::Failed => {
            let s = r * 0.42;
            painter.line_segment([c + Vec2::new(-s, -s), c + Vec2::new(s, s)], stroke);
            painter.line_segment([c + Vec2::new(s, -s), c + Vec2::new(-s, s)], stroke);
        }
        DiagnosticPhase::Cancelled => {
            painter.line_segment(
                [c + Vec2::new(-r * 0.42, 0.0), c + Vec2::new(r * 0.42, 0.0)],
                stroke,
            );
        }
        DiagnosticPhase::Running => {}
    }
}

fn paint_toast_icon(painter: &egui::Painter, rect: Rect, tone: ToastTone, alpha: f32) {
    let accent = tone.accent();
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.36;
    let dark = Color32::from_rgb(17, 15, 24);
    painter.circle_filled(c, r, with_alpha(accent, alpha));
    match tone {
        ToastTone::Info => {
            painter.circle_filled(
                c - Vec2::new(0.0, r * 0.38),
                r * 0.12,
                with_alpha(dark, alpha),
            );
            painter.line_segment(
                [c + Vec2::new(0.0, -r * 0.12), c + Vec2::new(0.0, r * 0.48)],
                Stroke::new((r * 0.25).max(1.5), with_alpha(dark, alpha)),
            );
        }
        ToastTone::Success => {
            paint_check_mark(painter, c, r * 1.28, 1.0, with_alpha(dark, alpha));
        }
        ToastTone::Warning => {
            let stroke = Stroke::new((r * 0.23).max(1.4), with_alpha(dark, alpha));
            painter.line_segment(
                [c + Vec2::new(0.0, -r * 0.52), c + Vec2::new(0.0, r * 0.12)],
                stroke,
            );
            painter.circle_filled(
                c + Vec2::new(0.0, r * 0.48),
                stroke.width * 0.58,
                with_alpha(dark, alpha),
            );
        }
    }
}

fn menu_item(
    ui: &mut Ui,
    label: &str,
    icon: MenuIcon,
    enabled: bool,
    shortcut: Option<&str>,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(230.0, 29.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let hovered = enabled && response.hovered();
    let color = if !enabled {
        FAINT
    } else if hovered {
        Color32::WHITE
    } else {
        MENU_TEXT
    };
    let painter = ui.painter();
    if hovered {
        painter.rect_filled(rect, CornerRadius::same(7), Color32::from_rgb(51, 38, 80));
        let accent = Rect::from_min_size(
            Pos2::new(rect.left() + 1.0, rect.top() + 6.0),
            Vec2::new(2.5, rect.height() - 12.0),
        );
        painter.rect_filled(accent, CornerRadius::same(1), GREEN);
    }
    let icon_rect = Rect::from_center_size(
        Pos2::new(rect.left() + 18.0, rect.center().y),
        Vec2::splat(18.0),
    );
    let icon_color = if !enabled {
        FAINT
    } else if hovered {
        CYAN_HI
    } else {
        CYAN
    };
    paint_menu_icon(painter, icon_rect, icon, icon_color);
    painter.text(
        Pos2::new(rect.left() + 36.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        regular_font(12.5),
        color,
    );
    if let Some(shortcut) = shortcut {
        painter.text(
            Pos2::new(rect.right() - 10.0, rect.center().y),
            Align2::RIGHT_CENTER,
            shortcut,
            FontId::monospace(9.5),
            FAINT,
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

fn paint_diagnostic_route(ui: &mut Ui, route: Option<DiagnosticRoute>) {
    let Some(route) = route else { return };
    let (label, fill, stroke, color) = match route {
        DiagnosticRoute::Direct => (
            "P2P",
            Color32::from_rgb(68, 38, 120),
            Color32::from_rgb(169, 112, 255),
            Color32::from_rgb(218, 190, 255),
        ),
        DiagnosticRoute::Relay => (
            "relay",
            Color32::from_rgb(44, 41, 58),
            Color32::from_rgb(91, 82, 115),
            Color32::from_rgb(180, 171, 200),
        ),
        DiagnosticRoute::Mixed => (
            "P2P + relay",
            Color32::from_rgb(53, 39, 83),
            Color32::from_rgb(145, 70, 255),
            CYAN_HI,
        ),
    };
    let width = if matches!(route, DiagnosticRoute::Mixed) {
        80.0
    } else {
        48.0
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 18.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(6),
        Stroke::new(1.0_f32, stroke),
        StrokeKind::Inside,
    );
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        semibold_font(9.0),
        color,
    );
    response.on_hover_text(match route {
        DiagnosticRoute::Direct => "Ответы пришли по прямому P2P-каналу",
        DiagnosticRoute::Relay => "Ответы пришли через relay хаба",
        DiagnosticRoute::Mixed => "Во время проверки использовались и P2P, и relay",
    });
}

fn paint_route_badge(ui: &mut Ui, mode: &str, attempts: u32, next_retry_at_ms: Option<u64>) {
    let direct = mode == "direct";
    let (badge_rect, badge_resp) = ui.allocate_exact_size(Vec2::new(44.0, 19.0), Sense::hover());
    ui.painter().rect_filled(
        badge_rect,
        CornerRadius::same(6),
        if direct {
            Color32::from_rgb(68, 38, 120)
        } else {
            Color32::from_rgb(44, 41, 58)
        },
    );
    ui.painter().rect_stroke(
        badge_rect,
        CornerRadius::same(6),
        Stroke::new(
            1.0_f32,
            if direct {
                Color32::from_rgb(169, 112, 255)
            } else {
                Color32::from_rgb(91, 82, 115)
            },
        ),
        StrokeKind::Inside,
    );
    ui.painter().text(
        badge_rect.center(),
        Align2::CENTER_CENTER,
        if direct { "P2P" } else { "relay" },
        semibold_font(9.5),
        if direct {
            Color32::from_rgb(218, 190, 255)
        } else {
            Color32::from_rgb(180, 171, 200)
        },
    );
    let hint = if direct {
        "Прямое зашифрованное соединение с участником, минуя хаб".to_string()
    } else if attempts == 0 {
        "Трафик идёт через хаб комнаты: прямой P2P-канал пока не установлен".to_string()
    } else if let Some(next_at) = next_retry_at_ms {
        let remaining_ms = next_at.saturating_sub(radrust::util::now_ms());
        let seconds = remaining_ms.div_ceil(1000).max(1);
        format!(
            "P2P пока недоступен: попытка №{attempts}, следующая примерно через {seconds} с. Трафик идёт через relay хаба."
        )
    } else {
        format!(
            "Идёт попытка прямого P2P-соединения №{attempts}; трафик пока идёт через relay хаба."
        )
    };
    badge_resp.on_hover_text(hint);
}

fn paint_latency_bars(ui: &mut Ui, latency_ms: Option<u32>) -> Response {
    let (bars, response) = ui.allocate_exact_size(Vec2::new(23.0, 21.0), Sense::hover());
    let (lit, color) = latency_quality(latency_ms);
    let heights = [6.0_f32, 10.0, 14.0, 18.0];
    for (index, height) in heights.iter().enumerate() {
        let x = bars.left() + index as f32 * 6.0;
        let bar = Rect::from_min_max(
            Pos2::new(x, bars.bottom() - height),
            Pos2::new(x + 4.0, bars.bottom()),
        );
        ui.painter().rect_filled(
            bar,
            CornerRadius::same(2),
            if index < lit {
                color
            } else {
                Color32::from_rgb(48, 44, 64)
            },
        );
    }
    response
}

fn paint_latency_sparkline(ui: &mut Ui, latency_ms: Option<u32>, history: &[u16]) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(62.0, 25.0), Sense::hover());
    let painter = ui.painter();
    let stale = latency_ms.is_none();
    let (_, quality_color) = latency_quality(latency_ms);
    let line_color = if stale {
        Color32::from_rgb(96, 86, 118)
    } else {
        quality_color
    };
    painter.rect_filled(rect, CornerRadius::same(6), Color32::from_rgb(10, 9, 16));
    painter.rect_stroke(
        rect,
        CornerRadius::same(6),
        Stroke::new(1.0_f32, Color32::from_rgb(53, 45, 72)),
        StrokeKind::Inside,
    );
    if history.is_empty() {
        let mid = rect.center().y;
        let mut x = rect.left() + 7.0;
        while x < rect.right() - 6.0 {
            painter.line_segment(
                [
                    Pos2::new(x, mid),
                    Pos2::new((x + 2.5).min(rect.right() - 6.0), mid),
                ],
                Stroke::new(1.0_f32, Color32::from_rgb(58, 50, 78)),
            );
            x += 5.0;
        }
    } else {
        let inner = rect.shrink2(Vec2::new(6.0, 5.0));
        // Auto-scale for visibility: local/LAN RTTs of 1–5 ms still produce a
        // readable curve instead of sticking to the bottom axis.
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
                .map(|(i, value)| to_point(i, *value))
                .collect();
            // Faint baseline and crisp RTT curve.
            painter.line_segment(
                [
                    Pos2::new(inner.left(), inner.bottom()),
                    Pos2::new(inner.right(), inner.bottom()),
                ],
                Stroke::new(0.7_f32, Color32::from_rgb(48, 39, 66)),
            );
            painter.add(Shape::line(points, Stroke::new(1.5_f32, line_color)));
        }
        let last = to_point(count - 1, history[count - 1]);
        painter.circle_filled(last, 2.2, line_color);
    }
    response
}

/// Right-to-left layout: [sparkline] [4 signal bars] [numeric ms].
fn paint_latency_readout(ui: &mut Ui, latency_ms: Option<u32>, history: &[u16]) {
    let (_, color) = latency_quality(latency_ms);
    let text = match latency_ms {
        Some(0) => "<1 мс".to_string(),
        Some(ms) => format!("{ms} мс"),
        None => "…".to_string(),
    };
    let detail = match latency_ms {
        Some(ms) => format!("Задержка ответа до участника: {ms} мс (RTT). Шкала: ≤35 мс — отлично, ≤75 — хорошо, ≤140 — средне, выше — плохо."),
        None => "Ожидаем ответ на проверку задержки (RTT) до участника…".to_string(),
    };
    ui.label(label_semi(text, 11.5, color))
        .on_hover_text(&detail);
    ui.add_space(3.0);
    paint_latency_bars(ui, latency_ms).on_hover_text(&detail);
    ui.add_space(4.0);
    paint_latency_sparkline(ui, latency_ms, history).on_hover_text(format!(
        "{detail}\nГрафик: последние {} измерений.",
        history.len().min(24)
    ));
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
        self.toast_tone(ToastTone::Success, format!("IP {peer_ip} скопирован"));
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
            "connected" => ("В сети", GREEN_DARK),
            "connecting" => ("Подключение…", Color32::from_rgb(155, 103, 32)),
            "error" => ("Ошибка", Color32::from_rgb(154, 42, 66)),
            _ => ("Не в сети", TEAL_DARK),
        }
    }

    fn use_tun(&self) -> bool {
        self.model.store.use_tun && self.model.can_wintun
    }

    fn paint_title_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("titlebar")
            .exact_height(51.0)
            .frame(
                Frame::new()
                    .fill(TITLE_BG)
                    .inner_margin(Margin::symmetric(12, 0)),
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
                    ui.add_space(49.0);
                    let (logo_rect, _) = ui.allocate_exact_size(Vec2::splat(35.0), Sense::hover());
                    paint_brand_logo(ui.painter(), logo_rect.shrink(1.0));
                    ui.add_space(5.0);
                    ui.label(label_bold("RADRUST", 23.0, CYAN));
                    ui.label(label_bold(" VPN", 23.0, Color32::from_rgb(139, 117, 168)));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let (rect_close, resp_close) =
                            ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
                        let close_hover = resp_close.hovered();
                        if close_hover {
                            ui.painter()
                                .rect_filled(rect_close, CornerRadius::same(7), DANGER_BG);
                        }
                        let c = rect_close.center();
                        let col = if close_hover {
                            Color32::WHITE
                        } else {
                            TEXT_SOFT
                        };
                        let s = 5.5;
                        ui.painter().line_segment(
                            [c + Vec2::new(-s, -s), c + Vec2::new(s, s)],
                            Stroke::new(1.7_f32, col),
                        );
                        ui.painter().line_segment(
                            [c + Vec2::new(s, -s), c + Vec2::new(-s, s)],
                            Stroke::new(1.7_f32, col),
                        );
                        if resp_close
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .clicked()
                        {
                            ctx.send_viewport_cmd(ViewportCommand::Close);
                        }
                        ui.add_space(1.0);
                        let (rect_min, resp_min) =
                            ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
                        let min_hover = resp_min.hovered();
                        if min_hover {
                            ui.painter()
                                .rect_filled(rect_min, CornerRadius::same(7), CARD_HOVER);
                        }
                        let c = rect_min.center();
                        let col = if min_hover { Color32::WHITE } else { TEXT_SOFT };
                        ui.painter().line_segment(
                            [c + Vec2::new(-5.5, 0.0), c + Vec2::new(5.5, 0.0)],
                            Stroke::new(1.7_f32, col),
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
            visuals.widgets.hovered.weak_bg_fill = CARD_HOVER;
            visuals.widgets.hovered.bg_fill = CARD_HOVER;
            visuals.widgets.hovered.bg_stroke = Stroke::NONE;
            visuals.widgets.active.weak_bg_fill = CARD_HOVER;
            visuals.widgets.active.bg_fill = CARD_HOVER;
            visuals.widgets.active.bg_stroke = Stroke::NONE;
            visuals.widgets.open.weak_bg_fill = CARD_HOVER;
            visuals.widgets.open.bg_fill = CARD_HOVER;
            visuals.widgets.open.bg_stroke = Stroke::NONE;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(2.0, 2.0);
                ui.menu_button(label_regular("Система", 14.0, MENU_TEXT), |ui| {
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
                ui.menu_button(label_regular("Сеть", 14.0, MENU_TEXT), |ui| {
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
                ui.menu_button(label_regular("Справка", 14.0, MENU_TEXT), |ui| {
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
        let ip_line = if connected_count > 0 {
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
        let (status, pill_color) = self.status_info();
        Frame::new()
            .fill(CARD)
            .corner_radius(12)
            .inner_margin(Margin::symmetric(14, 13))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let (power_rect, power_resp) =
                        ui.allocate_exact_size(Vec2::splat(88.0), Sense::click());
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
                    ui.add_space(11.0);
                    ui.vertical(|ui| {
                        ui.add_space(5.0);
                        ui.label(label_bold(alias, 23.0, CYAN));
                        ui.add_space(1.0);
                        if ip_line.chars().count() > 24 {
                            ui.label(label_semi(ip_line, 16.0, TEXT));
                        } else {
                            ui.label(label_bold(ip_line, 18.0, TEXT));
                        }
                        ui.add_space(7.0);
                        Frame::new()
                            .fill(pill_color)
                            .corner_radius(8)
                            .inner_margin(Margin::symmetric(12, 4))
                            .show(ui, |ui| {
                                ui.label(label_bold(
                                    status,
                                    14.0,
                                    Color32::from_rgb(250, 248, 255),
                                ));
                            });
                    });
                });
            });
    }

    fn rooms_ui(&mut self, ui: &mut Ui) {
        if let Some(error) = self.model.last_error.clone() {
            Frame::new()
                .fill(DANGER_BG)
                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(159, 54, 82)))
                .corner_radius(10)
                .inner_margin(Margin::symmetric(12, 9))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(label_bold("!", 15.0, DANGER));
                        ui.add(
                            egui::Label::new(label_regular(
                                error,
                                12.5,
                                Color32::from_rgb(255, 190, 204),
                            ))
                            .wrap(),
                        );
                    });
                });
            ui.add_space(4.0);
        }
        let can_tun = self.model.can_wintun;
        let bottom_space = if can_tun { 120.0 } else { 166.0 };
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
                    ui.label(label_semi("МОИ КОМНАТЫ", 11.0, MUTED));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(label_regular(
                            format!("{} подкл. из {}", self.connected_count(), ordered.len()),
                            11.0,
                            FAINT,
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
                    ui.add_space(7.0);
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
            46.0,
            "+  Добавить сеть",
            Color32::from_rgb(145, 70, 255),
            TEAL_HI,
            Color32::WHITE,
            semibold_font(15.0),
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
                ui.painter()
                    .circle_filled(dot.center(), 3.0, if enabled { GREEN } else { FAINT });
                let text = if enabled {
                    "Wintun включён: адаптер получит первая подключённая комната"
                } else {
                    "Wintun выключен: доступны участники без IP-трафика"
                };
                ui.label(label_regular(
                    text,
                    11.5,
                    if enabled {
                        Color32::from_rgb(103, 226, 179)
                    } else {
                        MUTED
                    },
                ));
            });
        } else {
            Frame::new().fill(AMBER_BG).stroke(Stroke::new(1.0_f32, Color32::from_rgb(124, 92, 42))).corner_radius(9).inner_margin(Margin::symmetric(11, 8)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let text = if !self.model.elevated {
                    "Запущено без прав администратора: доступны участники без IP-трафика. Для полноценного VPN перезапустите EXE от имени администратора."
                } else {
                    "wintun.dll не найден рядом с EXE: доступны участники без IP-трафика."
                };
                ui.add(egui::Label::new(label_regular(text, 11.5, Color32::from_rgb(255, 220, 168))).wrap());
            });
        }
    }

    fn welcome_empty(&mut self, ui: &mut Ui) {
        ui.add_space(16.0);
        ui.vertical_centered(|ui| {
            let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(82.0), Sense::hover());
            let painter = ui.painter();
            painter.circle_filled(icon_rect.center(), 40.0, Color32::from_rgb(33, 24, 54));
            painter.circle_stroke(icon_rect.center(), 40.0, Stroke::new(1.0_f32, Color32::from_rgb(100, 76, 150)));
            let c = icon_rect.center();
            let nodes = [c + Vec2::new(-15.0, 2.0), c + Vec2::new(11.0, -12.0), c + Vec2::new(10.0, 14.0)];
            let line = Stroke::new(1.8_f32, Color32::from_rgb(169, 112, 255));
            painter.line_segment([nodes[0], nodes[1]], line);
            painter.line_segment([nodes[0], nodes[2]], line);
            painter.line_segment([nodes[1], nodes[2]], line);
            for (i, node) in nodes.iter().enumerate() {
                painter.circle_filled(*node, if i == 0 { 6.0 } else { 5.0 }, if i == 0 { CYAN } else { Color32::from_rgb(190, 150, 255) });
            }
            ui.add_space(12.0);
            ui.label(label_semi("Добавьте сеть-комнату", 20.0, TEXT));
            ui.add_space(6.0);
            ui.add(egui::Label::new(label_regular(
                "Комнату создаёт администратор на VPS или другом компьютере с помощью CLI-сервера radrust-hub. Он сообщает вам IP или домен — введите его здесь. Один адрес — одна комната; комнат может быть сколько угодно.",
                12.5,
                MUTED,
            )).wrap());
            ui.add_space(13.0);
            ui.label(label_regular("Одна комната — друзья  ·  другая — работа  ·  подключайтесь к одной или ко всем сразу", 10.5, MUTED));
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
        let active = snapshot.is_some();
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
                GREEN,
            ),
            "starting" | "connecting" => ("подключение…".to_string(), AMBER),
            "reconnecting" => ("переподключение…".to_string(), AMBER),
            "error" => ("ошибка подключения".to_string(), DANGER),
            _ => ("не подключена".to_string(), FAINT),
        };
        let mut action: Option<RoomAction> = None;
        Frame::new()
            .fill(if active { Color32::from_rgb(29, 24, 43) } else { CARD })
            .stroke(Stroke::new(
                1.0_f32,
                if active { Color32::from_rgb(100, 74, 150) } else { Color32::from_rgb(52, 46, 68) },
            ))
            .corner_radius(12)
            .inner_margin(Margin::same(0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 0.0;
                Frame::new()
                    .inner_margin(Margin {
                        left: 11,
                        right: 11,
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
                            Self::paint_room_chevron(ui, chev_rect, expanded, if expanded { CYAN_HI } else { MUTED });
                            ui.add_space(1.0);
                            let (avatar_rect, _) = ui.allocate_exact_size(Vec2::splat(ROOM_AVATAR_D), Sense::hover());
                            let avatar = avatar_color(&network.address, network.name.len());
                            ui.painter().circle_filled(avatar_rect.center(), ROOM_AVATAR_D * 0.5, avatar);
                            ui.painter().text(
                                avatar_rect.center(),
                                Align2::CENTER_CENTER,
                                initial_letters(&network.name),
                                semibold_font(11.5),
                                Color32::WHITE,
                            );
                            ui.add_space(1.0);
                            let text_w = ui.available_width().max(120.0);
                            let name_font = semibold_font(14.5);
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
                                    ui.add(egui::Label::new(label_semi(network.name.clone(), 14.5, TEXT)).truncate())
                                        .on_hover_text(&network.name);
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(network.address.clone())
                                                .monospace()
                                                .size(10.5)
                                                .color(Color32::from_rgb(174, 158, 204)),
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
                                            if active { Color32::from_rgb(0, 226, 160) } else { MUTED },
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
                                visuals.widgets.hovered.weak_bg_fill = CARD_HOVER;
                                visuals.widgets.hovered.bg_fill = CARD_HOVER;
                                visuals.widgets.hovered.bg_stroke = Stroke::NONE;
                                visuals.widgets.active.weak_bg_fill = CARD_HOVER;
                                visuals.widgets.active.bg_fill = CARD_HOVER;
                                visuals.widgets.active.bg_stroke = Stroke::NONE;
                                visuals.widgets.open.weak_bg_fill = CARD_HOVER;
                                visuals.widgets.open.bg_fill = CARD_HOVER;
                                visuals.widgets.open.bg_stroke = Stroke::NONE;
                                egui::menu::menu_custom_button(
                                    ui,
                                    egui::Button::new(label_semi("•••", 15.0, MUTED))
                                        .frame(false)
                                        .min_size(Vec2::new(28.0, 29.0)),
                                    |ui| {
                                        ui.set_min_width(190.0);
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
                                if active { Color32::from_rgb(53, 27, 39) } else { TEAL_DARK },
                                if active { Color32::from_rgb(87, 37, 56) } else { TEAL_HI },
                                if active { Color32::from_rgb(255, 188, 203) } else { Color32::WHITE },
                                semibold_font(11.5),
                                if active { Some(Stroke::new(1.0_f32, Color32::from_rgb(139, 58, 85))) } else { None },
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
                    if hover_rect
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(if expanded {
                            "Свернуть участников комнаты"
                        } else {
                            "Показать участников комнаты"
                        })
                        .clicked()
                    {
                        action = Some(RoomAction::ToggleExpand);
                    }
                });
                if expanded {
                    let sep_width = ui.available_width();
                    let (sep_rect, _) = ui.allocate_exact_size(Vec2::new(sep_width, 1.0), Sense::hover());
                    ui.painter().rect_filled(sep_rect, CornerRadius::ZERO, Color32::from_rgba_unmultiplied(180, 140, 255, 28));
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
                    // A quiet guide sits in the gap between the room edge and
                    // the inset rows; it never crosses content or hit areas.
                    let guide_x = ui.max_rect().left() + PEER_RAIL_X;
                    let guide_top = body.response.rect.top() + 2.0;
                    let guide_bottom = body.response.rect.bottom() - 2.0;
                    if guide_bottom > guide_top {
                        ui.painter().line_segment(
                            [Pos2::new(guide_x, guide_top), Pos2::new(guide_x, guide_bottom)],
                            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(180, 140, 255, 40)),
                        );
                    }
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
                ui.painter().rect_filled(
                    sep_line,
                    CornerRadius::ZERO,
                    Color32::from_rgba_unmultiplied(180, 140, 255, 16),
                );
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
                                11.0,
                                MUTED,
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
                    ui.add(egui::Spinner::new().size(16.0).color(AMBER));
                    ui.add_space(5.0);
                    ui.add(egui::Label::new(label_regular(text, 11.5, TEXT_SOFT)).wrap());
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
                    ui.label(label_semi(
                        "Не удалось подключиться",
                        12.0,
                        Color32::from_rgb(255, 190, 204),
                    ));
                },
            );
            ui.add_space(1.0);
            ui.add(egui::Label::new(label_regular(detail, 11.0, MUTED)).wrap());
            ui.add_space(2.0);
        } else {
            let (row_rect, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), PEER_ROW_H), Sense::hover());
            let icon_center = Pos2::new(row_rect.left() + 14.0, row_rect.center().y);
            ui.painter()
                .circle_filled(icon_center, 14.0, Color32::from_rgb(37, 26, 61));
            ui.painter().circle_stroke(
                icon_center,
                14.0,
                Stroke::new(1.0_f32, Color32::from_rgb(104, 77, 153)),
            );
            ui.painter().circle_filled(icon_center, 3.2, MUTED);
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
                    ui.label(label_semi("Комната не подключена", 12.5, TEXT_SOFT));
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
                            10.8,
                            MUTED,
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
        } = row;
        let (row_rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), PEER_ROW_H), Sense::hover());
        let response = ui.interact(row_rect, Id::new(("peer_row", room_id, ip)), Sense::click());
        let hovered = response.hovered();
        let clicked = response.clicked();
        let copy_age = self
            .copy_feedback
            .as_ref()
            .filter(|feedback| feedback.room_id == room_id && feedback.peer_ip == ip)
            .map(|feedback| feedback.started.elapsed())
            .filter(|elapsed| *elapsed < COPY_FX_DURATION);
        let copy_t = copy_age.map(|elapsed| elapsed.as_secs_f32() / COPY_FX_DURATION.as_secs_f32());

        // Borderless low-contrast rows read as list items inside the room.
        let (row_fill, hover_fill) = if is_self {
            (Color32::from_rgb(37, 29, 57), Color32::from_rgb(47, 37, 72))
        } else {
            (Color32::from_rgb(34, 30, 50), Color32::from_rgb(44, 38, 65))
        };
        let painter = ui.painter().clone();
        painter.rect_filled(
            row_rect,
            CornerRadius::same(7),
            if hovered { hover_fill } else { row_fill },
        );
        if hovered {
            painter.rect_stroke(
                row_rect,
                CornerRadius::same(7),
                Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(169, 112, 255, 56)),
                StrokeKind::Inside,
            );
        }
        if let Some(t) = copy_t {
            let flash = (1.0 - t).powi(2) * smoothstep(0.0, 0.10, t);
            painter.rect_filled(
                row_rect,
                CornerRadius::same(7),
                with_alpha(Color32::from_rgb(0, 245, 157), 0.10 * flash),
            );
            painter.rect_stroke(
                row_rect,
                CornerRadius::same(7),
                Stroke::new(1.0_f32, with_alpha(GREEN, 0.62 * flash)),
                StrokeKind::Inside,
            );
        }

        let center_y = row_rect.center().y;
        let avatar_center = Pos2::new(row_rect.left() + PEER_AVATAR_D * 0.5, center_y);
        let avatar_radius = PEER_AVATAR_D * 0.5;
        let color = if is_self { TEAL } else { avatar_color(ip, 0) };
        painter.circle_filled(avatar_center, avatar_radius, color);
        painter.text(
            avatar_center,
            Align2::CENTER_CENTER,
            initial_letters(name),
            semibold_font(10.8),
            Color32::WHITE,
        );
        if let Some(t) = copy_t {
            // The avatar briefly blooms into a neon-mint confirmation with a
            // drawn check, then dissolves back to the participant's colour.
            let envelope = smoothstep(0.0, 0.16, t) * (1.0 - smoothstep(0.68, 0.95, t));
            if envelope > 0.0 {
                painter.circle_filled(
                    avatar_center,
                    avatar_radius,
                    lerp_color(color, GREEN, envelope),
                );
                let progress = ((t - 0.08) / 0.40).clamp(0.0, 1.0);
                let check_alpha = 1.0 - smoothstep(0.74, 0.95, t);
                paint_check_mark(
                    &painter,
                    avatar_center,
                    avatar_radius * 1.28,
                    progress,
                    with_alpha(Color32::WHITE, check_alpha),
                );
            }
            let ring_t = ease_out_cubic(t);
            painter.circle_stroke(
                avatar_center,
                avatar_radius + 2.0 + 13.0 * ring_t,
                Stroke::new(1.7_f32, with_alpha(GREEN, (1.0 - t).powi(2) * 0.72)),
            );
        }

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
                ui.spacing_mut().item_spacing.x = 5.0;
                ui.add(egui::Label::new(label_semi(name, 12.5, TEXT)).truncate())
                    .on_hover_text(name);
                if is_self {
                    Frame::new()
                        .fill(Color32::from_rgb(68, 40, 112))
                        .corner_radius(6)
                        .inner_margin(Margin::symmetric(7, 1))
                        .show(ui, |ui| {
                            ui.label(label_semi("это вы", 9.8, CYAN_HI));
                        });
                }
            },
        );

        let ip_font = FontId::monospace(10.8);
        let base_ip_color = Color32::from_rgb(189, 169, 218);
        let ip_width = painter
            .layout_no_wrap(ip.to_string(), ip_font.clone(), base_ip_color)
            .size()
            .x;
        let copy_glow = copy_t
            .map(|t| smoothstep(0.0, 0.16, t) * (1.0 - smoothstep(0.56, 0.90, t)))
            .unwrap_or(0.0);
        let ip_color = lerp_color(base_ip_color, Color32::from_rgb(224, 255, 239), copy_glow);
        if let Some(t) = copy_t {
            let pill = Rect::from_min_size(
                Pos2::new(text_left - 4.0, center_y - 10.0),
                Vec2::new(ip_width + 8.0, 20.0),
            );
            painter.rect_filled(
                pill,
                CornerRadius::same(6),
                with_alpha(GREEN, 0.06 + 0.11 * copy_glow),
            );
            painter.rect_stroke(
                pill,
                CornerRadius::same(6),
                Stroke::new(1.0_f32, with_alpha(GREEN, 0.16 + 0.64 * copy_glow)),
                StrokeKind::Inside,
            );
            let ripple = pill.expand(1.5 + 4.5 * ease_out_cubic(t));
            painter.rect_stroke(
                ripple,
                CornerRadius::same(9),
                Stroke::new(1.0_f32, with_alpha(GREEN, (1.0 - t).powi(2) * 0.38)),
                StrokeKind::Inside,
            );
        }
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
                ui.add(
                    egui::Label::new(RichText::new(ip).monospace().size(10.8).color(ip_color))
                        .truncate(),
                );
                if !is_self {
                    paint_route_badge(ui, mode, p2p_attempts, p2p_next_retry_at_ms);
                }
            },
        );
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(right_rect)
                .layout(Layout::right_to_left(Align::Center)),
            |ui| {
                if is_self {
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                    ui.painter().circle_filled(rect.center(), 3.5, GREEN);
                    ui.add_space(1.0);
                    ui.label(label_regular(
                        "в сети",
                        10.8,
                        Color32::from_rgb(45, 230, 170),
                    ));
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
            ui.set_min_width(230.0);
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.add(egui::Label::new(label_semi(name, 12.5, TEXT)));
            ui.add(egui::Label::new(
                RichText::new(ip)
                    .monospace()
                    .size(10.5)
                    .color(Color32::from_rgb(189, 169, 218)),
            ));
            ui.add_space(3.0);
            ui.separator();
            if menu_item(ui, "Скопировать IP", MenuIcon::Copy, true, Some("ЛКМ")).clicked()
            {
                choice = Some(PeerMenuChoice::CopyIp);
                ui.close_menu();
            }
            if !is_self {
                if menu_item(
                    ui,
                    "Проверить ping",
                    MenuIcon::Pulse,
                    !diagnostic_running,
                    None,
                )
                .on_hover_text("Активная серия RTT-проверок до участника (не ICMP)")
                .clicked()
                {
                    choice = Some(PeerMenuChoice::Ping);
                    ui.close_menu();
                }
                if menu_item(
                    ui,
                    "Проверить пересылку пакетов",
                    MenuIcon::Packets,
                    !diagnostic_running,
                    None,
                )
                .on_hover_text("IPv4-эхо через data plane RadRust: P2P или relay; без Wintun/ОС")
                .clicked()
                {
                    choice = Some(PeerMenuChoice::Forwarding);
                    ui.close_menu();
                }
                if mode == "relay" {
                    ui.separator();
                    if menu_item(ui, "Перепроверить P2P", MenuIcon::Bolt, true, None)
                        .on_hover_text(
                            "Сбросить паузу и сразу повторить прямое подключение к этому участнику",
                        )
                        .clicked()
                    {
                        choice = Some(PeerMenuChoice::RetryP2p);
                        ui.close_menu();
                    }
                }
                if has_diagnostic
                    && menu_item(
                        ui,
                        "Скрыть результат проверки",
                        MenuIcon::EyeOff,
                        true,
                        None,
                    )
                    .clicked()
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
            DiagnosticPhase::Running => CYAN_HI,
            DiagnosticPhase::Passed => GREEN,
            DiagnosticPhase::Partial => AMBER,
            DiagnosticPhase::Failed => DANGER,
            DiagnosticPhase::Cancelled => MUTED,
        };
        let fill = match diagnostic.phase {
            DiagnosticPhase::Running => Color32::from_rgb(29, 25, 48),
            DiagnosticPhase::Passed => Color32::from_rgb(18, 41, 41),
            DiagnosticPhase::Partial => Color32::from_rgb(49, 38, 20),
            DiagnosticPhase::Failed => Color32::from_rgb(48, 26, 38),
            DiagnosticPhase::Cancelled => Color32::from_rgb(31, 29, 43),
        };
        let border = match diagnostic.phase {
            DiagnosticPhase::Running => Color32::from_rgb(94, 70, 151),
            DiagnosticPhase::Passed => Color32::from_rgb(24, 122, 96),
            DiagnosticPhase::Partial => Color32::from_rgb(133, 99, 42),
            DiagnosticPhase::Failed => Color32::from_rgb(142, 54, 80),
            DiagnosticPhase::Cancelled => Color32::from_rgb(79, 72, 98),
        };
        let title_color = match diagnostic.phase {
            DiagnosticPhase::Running => CYAN_HI,
            DiagnosticPhase::Passed => Color32::from_rgb(120, 250, 205),
            DiagnosticPhase::Partial => AMBER,
            DiagnosticPhase::Failed => Color32::from_rgb(255, 158, 174),
            DiagnosticPhase::Cancelled => TEXT_SOFT,
        };
        let headline = match (diagnostic.kind, diagnostic.phase) {
            (DiagnosticKind::Ping, DiagnosticPhase::Running) => format!("Ping · {}", peer.name),
            (DiagnosticKind::Forwarding, DiagnosticPhase::Running) => {
                format!("Проверка пересылки · {}", peer.name)
            }
            (DiagnosticKind::Ping, DiagnosticPhase::Passed) => {
                format!("Ping — участник отвечает · {}", peer.name)
            }
            (DiagnosticKind::Ping, DiagnosticPhase::Partial) => {
                format!("Ping — часть ответов потеряна · {}", peer.name)
            }
            (DiagnosticKind::Ping, DiagnosticPhase::Failed) => {
                format!("Ping — нет ответа · {}", peer.name)
            }
            (DiagnosticKind::Forwarding, DiagnosticPhase::Passed) => {
                format!("Пересылка пакетов работает · {}", peer.name)
            }
            (DiagnosticKind::Forwarding, DiagnosticPhase::Partial) => {
                format!("Пересылка с потерями · {}", peer.name)
            }
            (DiagnosticKind::Forwarding, DiagnosticPhase::Failed) => {
                format!("Пересылка не подтверждена · {}", peer.name)
            }
            (_, DiagnosticPhase::Cancelled) => {
                format!("Проверка отменена · {}", peer.name)
            }
        };
        let mut dismiss = false;
        Frame::new()
            .fill(fill)
            .stroke(Stroke::new(1.0_f32, border))
            .corner_radius(8)
            .inner_margin(Margin::symmetric(10, 8))
            .show(ui, |ui| {
                ui.set_width((ui.available_width() - 2.0).max(160.0));
                ui.spacing_mut().item_spacing.y = 3.0;
                ui.horizontal(|ui| {
                    if running {
                        ui.add(egui::Spinner::new().size(15.0).color(CYAN_HI));
                    } else {
                        let (glyph_rect, _) =
                            ui.allocate_exact_size(Vec2::splat(17.0), Sense::hover());
                        paint_completion_glyph(ui.painter(), glyph_rect, diagnostic.phase, tone);
                    }
                    ui.add_space(1.0);
                    ui.add(egui::Label::new(label_semi(headline, 11.8, title_color)).truncate());
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let (rect, response) =
                            ui.allocate_exact_size(Vec2::splat(20.0), Sense::click());
                        let hovered = response.hovered();
                        if hovered {
                            ui.painter().rect_filled(
                                rect,
                                CornerRadius::same(5),
                                Color32::from_rgb(57, 45, 80),
                            );
                        }
                        ui.painter().text(
                            rect.center() - Vec2::new(0.0, 1.0),
                            Align2::CENTER_CENTER,
                            "×",
                            regular_font(15.0),
                            if hovered { TEXT } else { MUTED },
                        );
                        if response
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .on_hover_text("Скрыть результат проверки")
                            .clicked()
                        {
                            dismiss = true;
                        }
                    });
                });

                if running {
                    let detail = match diagnostic.kind {
                        DiagnosticKind::Ping => format!(
                            "Отправлено {} из {} · получено ответов: {}",
                            diagnostic.sent, diagnostic.planned, diagnostic.received
                        ),
                        DiagnosticKind::Forwarding => format!(
                            "Отправлено {} из {} · доставлено: {}",
                            diagnostic.sent, diagnostic.planned, diagnostic.received
                        ),
                    };
                    ui.label(label_regular(detail, 11.0, TEXT_SOFT));
                    let width = ui.available_width().max(80.0);
                    let (bar, _) =
                        ui.allocate_exact_size(Vec2::new(width, 4.0), Sense::hover());
                    let painter = ui.painter();
                    painter.rect_filled(bar, CornerRadius::same(2), Color32::from_rgb(42, 35, 66));
                    let planned = f32::from(diagnostic.planned.max(1));
                    let fraction = (f32::from(diagnostic.sent) / planned).clamp(0.08, 1.0);
                    let filled = Rect::from_min_size(
                        bar.min,
                        Vec2::new((bar.width() * fraction).max(4.0), bar.height()),
                    );
                    painter.rect_filled(filled, CornerRadius::same(2), CYAN_HI);
                    let time = ui.input(|input| input.time) as f32;
                    let glide = (time * 0.95).fract();
                    let shimmer = Pos2::new(
                        filled.left() + filled.width() * glide.clamp(0.08, 0.92),
                        filled.center().y,
                    );
                    painter.circle_filled(
                        shimmer,
                        2.3,
                        with_alpha(GREEN, 0.55 + 0.35 * (time * 6.0).sin().abs()),
                    );
                } else {
                    if diagnostic.received > 0 {
                        let summary = match diagnostic.kind {
                            DiagnosticKind::Ping => format!(
                                "Ответов: {}/{} · потери: {}%",
                                diagnostic.received,
                                diagnostic.planned,
                                diagnostic.loss_percent.unwrap_or(0)
                            ),
                            DiagnosticKind::Forwarding => format!(
                                "Доставлено: {}/{} · потери: {}%",
                                diagnostic.received,
                                diagnostic.planned,
                                diagnostic.loss_percent.unwrap_or(0)
                            ),
                        };
                        ui.horizontal(|ui| {
                            ui.label(label_semi(summary, 11.3, TEXT_SOFT));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                paint_diagnostic_route(ui, diagnostic.route);
                            });
                        });
                        if let (Some(min), Some(avg), Some(max)) =
                            (diagnostic.min_ms, diagnostic.avg_ms, diagnostic.max_ms)
                        {
                            ui.add(egui::Label::new(label_regular(
                                format!(
                                    "RTT: мин {} · средн {} · макс {} мс",
                                    rtt_text(min),
                                    rtt_text(avg),
                                    rtt_text(max)
                                ),
                                10.8,
                                MUTED,
                            )).wrap());
                        }
                        if diagnostic.phase == DiagnosticPhase::Partial {
                            ui.add(egui::Label::new(label_regular(
                                "Часть проверочных пакетов не вернулась за отведённое время.",
                                10.8,
                                Color32::from_rgb(255, 220, 168),
                            )).wrap());
                        } else if diagnostic.phase == DiagnosticPhase::Cancelled {
                            ui.add(egui::Label::new(label_regular(
                                "Проверка прервана до завершения.",
                                10.8,
                                MUTED,
                            )).wrap());
                        }
                    } else {
                        let hint = if diagnostic.phase == DiagnosticPhase::Cancelled {
                            "Проверка прервана: участник или сессия стали недоступны."
                        } else {
                            match diagnostic.kind {
                                DiagnosticKind::Ping => {
                                    "Ответа не получено за отведённое время. Возможны потери пакетов или недоступность участника."
                                }
                                DiagnosticKind::Forwarding => {
                                    "Эхо не вернулось. Возможно, у участника старая версия клиента или путь RadRust не пропускает пакеты."
                                }
                            }
                        };
                        ui.add(egui::Label::new(label_regular(
                            hint,
                            11.0,
                            if diagnostic.phase == DiagnosticPhase::Failed {
                                Color32::from_rgb(255, 190, 204)
                            } else {
                                TEXT_SOFT
                            },
                        )).wrap());
                    }
                    ui.add_space(1.0);
                    ui.add(egui::Label::new(label_regular(
                        match diagnostic.kind {
                            DiagnosticKind::Ping => {
                                "RTT ответа клиента RadRust по текущему маршруту; это не ICMP и не ping ОС."
                            }
                            DiagnosticKind::Forwarding => {
                                "Проверен data plane RadRust (P2P/relay); Wintun и сетевой стек ОС не тестируются."
                            }
                        },
                        9.8,
                        FAINT,
                    )).wrap());
                }
            });
        if dismiss {
            self.backend.send(BackendCmd::DismissDiagnostic {
                id: network.id.clone(),
                peer_ip: peer.ip.clone(),
            });
        }
        ui.add_space(5.0);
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
            .fill(PANEL_DARK)
            .stroke(Stroke::new(1.0_f32, BORDER))
            .corner_radius(9)
            .inner_margin(Margin::symmetric(12, 9))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(network.address.clone())
                            .monospace()
                            .size(14.0)
                            .color(CYAN_HI),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if painted_button(
                            ui,
                            158.0,
                            29.0,
                            "Скопировать адрес",
                            Color32::from_rgb(63, 38, 105),
                            Color32::from_rgb(74, 45, 122),
                            CYAN_HI,
                            semibold_font(11.0),
                            Some(Stroke::new(1.0_f32, Color32::from_rgb(169, 112, 255))),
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
        ui.label(label_semi("СЕТЕВОЕ ПОДКЛЮЧЕНИЕ", 11.0, MUTED));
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
                GREEN
            } else {
                AMBER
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
            TEXT,
        );
        self.detail_row(ui, "Сервер комнаты", &hub, TEXT);
        self.detail_row(
            ui,
            "Ваш виртуальный IP",
            ip.as_deref().unwrap_or("не назначен"),
            TEXT,
        );
        self.detail_row(
            ui,
            "Виртуальный адаптер",
            &tun,
            if snap.as_ref().is_some_and(|s| s.tun.ready) {
                GREEN
            } else {
                AMBER
            },
        );
        if let Some(s) = &snap {
            let direct = s.peers.iter().filter(|p| p.mode == "direct").count();
            let relay = s.peers.len().saturating_sub(direct);
            self.detail_row(
                ui,
                "P2P / relay",
                &format!("{direct} напрямую · {relay} через хаб"),
                if direct > 0 { GREEN } else { AMBER },
            );
        }
        ui.add_space(6.0);
        ui.label(label_semi("ТРАФИК ЭТОЙ КОМНАТЫ", 11.0, MUTED));
        ui.add_space(2.0);
        let c = snap
            .as_ref()
            .map(|s| s.counters.clone())
            .unwrap_or_else(Counters::default);
        self.detail_row(
            ui,
            "Получено",
            &format!("{} · {} пакетов", format_bytes(c.rx_bytes), c.rx_packets),
            TEXT,
        );
        self.detail_row(
            ui,
            "Отправлено",
            &format!("{} · {} пакетов", format_bytes(c.tx_bytes), c.tx_packets),
            TEXT,
        );
        self.detail_row(
            ui,
            "Отброшено защитой",
            &format!("{} пакетов", c.dropped),
            if c.dropped > 0 { AMBER } else { TEXT },
        );
        self.detail_row(
            ui,
            "Переподключений",
            &snap
                .as_ref()
                .map(|s| s.reconnects.to_string())
                .unwrap_or_else(|| "0".to_string()),
            TEXT,
        );
        if snap.as_ref().is_some_and(|s| !s.tun.requested) {
            ui.add_space(6.0);
            Frame::new().fill(AMBER_BG).corner_radius(8).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
                ui.add(egui::Label::new(label_regular("В этой комнате Wintun не активен: доступны только участники без IP-трафика. Виртуальный адаптер получает первая подключённая комната (или Wintun выключен в настройках / нет прав администратора).", 11.0, Color32::from_rgb(255, 220, 168))).wrap());
            });
        }
        if let Some(error) = snap.as_ref().and_then(|s| s.last_error.as_deref()) {
            ui.add_space(5.0);
            Frame::new()
                .fill(DANGER_BG)
                .corner_radius(8)
                .inner_margin(Margin::symmetric(10, 7))
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(label_regular(
                            error,
                            11.0,
                            Color32::from_rgb(255, 186, 201),
                        ))
                        .wrap(),
                    );
                });
        }
        ui.add_space(12.0);
        if painted_button(
            ui,
            130.0,
            38.0,
            "Закрыть",
            Color32::from_rgb(145, 70, 255),
            TEAL_HI,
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
            ui.label(label_regular(key, 12.0, MUTED));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add(egui::Label::new(label_semi(value, 12.0, value_color)).wrap());
            });
        });
    }

    fn render_modal(&mut self, ctx: &egui::Context) {
        if self.modal == Modal::None {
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
                    .fill(MODAL_BG)
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(108, 82, 154)))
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
                            Modal::None => {}
                        }
                    });
            });
    }

    fn modal_header(&mut self, ui: &mut Ui, title: &str, subtitle: &str) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(label_semi(title, 19.0, TEXT));
                ui.label(label_regular(subtitle, 12.0, MUTED));
            });
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                if painted_button(
                    ui,
                    30.0,
                    28.0,
                    "×",
                    Color32::TRANSPARENT,
                    CARD_HOVER,
                    MUTED,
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
        ui.label(label_semi(label, 11.5, TEXT_SOFT));
        ui.add_space(-4.0);
    }

    fn inline_error(ui: &mut Ui, message: &str) {
        Frame::new()
            .fill(DANGER_BG)
            .corner_radius(8)
            .inner_margin(Margin::symmetric(10, 7))
            .show(ui, |ui| {
                ui.add(
                    egui::Label::new(label_regular(
                        message.to_string(),
                        11.5,
                        Color32::from_rgb(255, 186, 201),
                    ))
                    .wrap(),
                );
            });
    }

    fn tun_option(ui: &mut Ui, use_tun: &mut bool, can_wintun: bool) {
        ui.add_space(3.0);
        if can_wintun {
            ui.checkbox(
                use_tun,
                label_regular("Использовать Wintun для новых подключений", 12.5, TEXT_SOFT),
            );
            ui.label(label_regular("Включено: полноценный виртуальный LAN. Выключено: только участники без IP-трафика.", 10.5, FAINT));
        } else {
            *use_tun = false;
            Frame::new().fill(AMBER_BG).stroke(Stroke::new(1.0_f32, Color32::from_rgb(119, 89, 43))).corner_radius(8).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
                ui.add(egui::Label::new(label_regular(
                    "GUI запущено без прав администратора. Сейчас доступны участники без IP-трафика. Для полноценного VPN закройте окно и запустите EXE от имени администратора.",
                    11.0,
                    Color32::from_rgb(255, 220, 168),
                )).wrap());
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
                        Color32::from_rgb(86, 235, 187),
                    ));
                }
                Err(err) => {
                    ui.add_space(1.0);
                    ui.label(label_regular(format!("{err}"), 10.8, AMBER));
                }
            }
        } else {
            ui.label(label_regular(
                format!("Без порта используется стандартный UDP-порт {DEFAULT_HUB_PORT}."),
                10.5,
                FAINT,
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
                Color32::from_rgb(45, 38, 62),
                CARD_HOVER,
                TEXT_SOFT,
                semibold_font(13.0),
                Some(Stroke::new(1.0_f32, BORDER)),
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
                Color32::from_rgb(145, 70, 255),
                TEAL_HI,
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
        ui.label(label_regular("Применяется к новым подключениям. Уже открытые комнаты сохраняют имя до переподключения.", 10.5, FAINT));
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
                Color32::from_rgb(45, 38, 62),
                CARD_HOVER,
                TEXT_SOFT,
                semibold_font(13.0),
                Some(Stroke::new(1.0_f32, BORDER)),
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
                Color32::from_rgb(145, 70, 255),
                TEAL_HI,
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
        ui.label(label_regular("Нативный многокомнатный VPN-клиент. Комнаты создаёт только отдельный CLI-сервер radrust-hub.", 12.5, TEXT_SOFT));
        ui.add_space(8.0);
        for line in [
            "• Интерфейс: egui / eframe, системный рендерер Windows.",
            "• Комнаты: IP или домен CLI-сервера; можно подключиться к одной или ко всем сразу.",
            "• У каждой комнаты свои участники, виртуальный IP, RTT и статус P2P/relay.",
            "• Транспорт: QUIC + TLS 1.3. IP-трафик идёт напрямую P2P, при недоступности — через relay хаба.",
            "• Сертификат хаба закрепляется при первом добавлении; прямой пир доказывает ключ Ed25519.",
            "• VPN: Wintun L3, IPv4, при запуске от имени администратора.",
        ] {
            ui.label(label_regular(line, 12.0, MUTED));
        }
        ui.add_space(9.0);
        Frame::new().fill(Color32::from_rgb(37, 31, 54)).corner_radius(8).inner_margin(Margin::symmetric(11, 9)).show(ui, |ui| {
            ui.add(egui::Label::new(label_regular(
                "RadRust VPN — независимая clean-room реализация на Rust. Не связана с Famatech и не совместима с оригинальным Radmin VPN, его клиентами и серверами.",
                11.5,
                TEXT_SOFT,
            )).wrap());
        });
        ui.add_space(13.0);
        ui.horizontal(|ui| {
            if painted_button(
                ui,
                174.0,
                38.0,
                "Лицензия Wintun",
                Color32::from_rgb(45, 38, 62),
                CARD_HOVER,
                TEXT_SOFT,
                semibold_font(12.5),
                Some(Stroke::new(1.0_f32, BORDER)),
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
                Color32::from_rgb(145, 70, 255),
                TEAL_HI,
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
            MUTED,
        ));
        ui.add_space(7.0);
        Frame::new()
            .fill(PANEL_DARK)
            .stroke(Stroke::new(1.0_f32, BORDER))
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
                                TEXT_SOFT,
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
                Color32::from_rgb(45, 38, 62),
                CARD_HOVER,
                TEXT_SOFT,
                semibold_font(13.0),
                Some(Stroke::new(1.0_f32, BORDER)),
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
                Color32::from_rgb(145, 70, 255),
                TEAL_HI,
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
            TEXT_SOFT,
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
                Color32::from_rgb(45, 38, 62),
                CARD_HOVER,
                TEXT_SOFT,
                semibold_font(13.0),
                Some(Stroke::new(1.0_f32, BORDER)),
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
                Color32::from_rgb(153, 38, 65),
                Color32::from_rgb(201, 49, 84),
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
        ctx.request_repaint_after(Duration::from_millis(16));
        let elapsed_s = elapsed.as_secs_f32();
        let total_s = duration.as_secs_f32();
        let enter = ease_out_cubic((elapsed_s / 0.20).min(1.0));
        let visible = ((total_s - elapsed_s) / 0.30).clamp(0.0, 1.0);
        let alpha = enter * visible;
        let rise = (1.0 - enter) * 18.0;
        let accent = toast.tone.accent();
        let background = toast.tone.background();
        let text_color = with_alpha(Color32::from_rgb(247, 245, 252), alpha);
        let remaining = (1.0 - elapsed_s / total_s).clamp(0.0, 1.0);
        egui::Area::new(Id::new("toast"))
            .order(Order::Tooltip)
            .interactable(false)
            .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -24.0 + rise))
            .show(ctx, |ui| {
                Frame::new()
                    .fill(with_alpha(background, alpha * 0.98))
                    .stroke(Stroke::new(1.0_f32, with_alpha(accent, alpha * 0.78)))
                    .corner_radius(11)
                    .inner_margin(Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        ui.set_min_width(226.0);
                        ui.spacing_mut().item_spacing.y = 5.0;
                        ui.horizontal(|ui| {
                            let (icon_rect, _) =
                                ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
                            paint_toast_icon(ui.painter(), icon_rect, toast.tone, alpha);
                            ui.add(egui::Label::new(
                                RichText::new(&toast.message)
                                    .size(12.5)
                                    .color(text_color)
                                    .family(semibold()),
                            ));
                        });
                        let width = ui.available_width().max(226.0);
                        let (track, _) =
                            ui.allocate_exact_size(Vec2::new(width, 2.0), Sense::hover());
                        let painter = ui.painter();
                        painter.rect_filled(
                            track,
                            CornerRadius::same(1),
                            with_alpha(Color32::from_rgb(58, 49, 82), alpha),
                        );
                        if remaining > 0.0 {
                            let fill = Rect::from_min_size(
                                track.min,
                                Vec2::new((track.width() * remaining).max(1.0), track.height()),
                            );
                            painter.rect_filled(
                                fill,
                                CornerRadius::same(1),
                                with_alpha(accent, alpha * 0.9),
                            );
                        }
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
}

impl eframe::App for RadRustApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.sync_model();
        #[cfg(debug_assertions)]
        self.debug_tick();
        if self
            .copy_feedback
            .as_ref()
            .is_some_and(|feedback| feedback.started.elapsed() >= COPY_FX_DURATION)
        {
            self.copy_feedback = None;
        }
        let diagnostic_running = self.model.snapshots.values().any(|snapshot| {
            snapshot.peers.iter().any(|peer| {
                matches!(
                    peer.diagnostic.as_ref().map(|value| value.phase),
                    Some(DiagnosticPhase::Running)
                )
            })
        });
        let frame_delay = if self.copy_feedback.is_some() || diagnostic_running {
            16
        } else {
            100
        };
        ctx.request_repaint_after(Duration::from_millis(frame_delay));
        self.paint_title_bar(ctx);
        egui::CentralPanel::default()
            .frame(Frame::new().fill(BG).inner_margin(Margin {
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
            .with_resizable(false)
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
