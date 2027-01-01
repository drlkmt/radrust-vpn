// Компоненты и иконки нативного дизайна «Список» v5.
// Все цвета — семантические токены theme.rs; размеры — в logical px.

use eframe::egui::Key;

#[derive(Clone, Copy, PartialEq, Eq)]
enum RosterIcon { Plus, Network, Sliders, Back, Motion, Info, Copy, More, Close, Minimize, Power, Shield }

// Approved icon metrics from design/penpot (revision 1). Components use these
// slots/centres instead of ad-hoc drawing sizes.
const TITLEBAR_MARK_SIZE: f32 = 28.0;
const TITLEBAR_BOLT_SIZE: f32 = 18.0;
const TITLEBAR_CONTROL_SIZE: f32 = 16.0;
const PROFILE_POWER_SIZE: f32 = 16.0;
const WARNING_INFO_SIZE: f32 = 15.0;
const TOOL_ICON_SIZE: f32 = 16.0;
const ROOM_ICON_SIZE: f32 = 16.0;
const PARTICIPANT_COPY_SIZE: f32 = 14.0;
const PARTICIPANT_MORE_SIZE: f32 = 16.0;
const HEALTH_ICON_SIZE: f32 = 14.0;
const MOTION_ICON_SIZE: f32 = 16.0;
const FILTER_CHEVRON_SIZE: f32 = 12.0;
const MODAL_CHECK_CIRCLE_SIZE: f32 = 26.0;
const MODAL_CHECK_SIZE: f32 = 16.0;
#[cfg_attr(not(windows), allow(dead_code))]
const UPDATER_ORBIT_SIZE: f32 = 32.0;
#[cfg_attr(not(windows), allow(dead_code))]
const UPDATER_SHIELD_SIZE: f32 = 18.0;
#[cfg_attr(not(windows), allow(dead_code))]
const UPDATER_STATUS_CHECK_SIZE: f32 = 16.0;
const UPDATER_WARNING_INFO_SIZE: f32 = 14.0;
const HUB_BOLT_SIZE: f32 = 28.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum RosterButtonKind { Primary, Ghost, Danger, QuietDanger }

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RosterSeverity { Error, Warning, Restriction, Ok, Info }

fn roster_clicked(ui: &Ui, response: &Response) -> bool {
    response.clicked()
        || (response.has_focus()
            && ui.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Space)))
}

fn roster_keyboard_nav(ui: &Ui) -> bool {
    let id = Id::new("roster_keyboard_navigation");
    let ctx = ui.ctx();
    if ctx.input(|i| i.pointer.any_pressed() || i.pointer.any_click()) {
        ctx.data_mut(|d| d.insert_temp(id, false));
    }
    if ctx.input(|i| i.key_pressed(Key::Tab)) {
        ctx.data_mut(|d| d.insert_temp(id, true));
    }
    ctx.data(|d| d.get_temp::<bool>(id).unwrap_or(false))
}

fn roster_focus_ring(ui: &Ui, rect: Rect, response: &Response) {
    roster_focus_ring_with(ui, rect, response, ACCENT_TEXT, 1.0);
}

fn roster_focus_ring_with(ui: &Ui, rect: Rect, response: &Response, color: Color32, width: f32) {
    if response.has_focus() && roster_keyboard_nav(ui) {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(RADIUS_SMALL),
            Stroke::new(width, color),
            StrokeKind::Inside,
        );
    }
}

/// Видимый фокус для встроенной полосы прокрутки egui: она сама фокусируется по Tab,
/// но не рисует кольцо. Перетаскивание содержимого отключено (drag_to_scroll(false)),
/// поэтому из внутренних элементов ScrollArea фокусируемой остаётся только полоса (id.with(1)).
fn roster_scroll_focus_ring(ui: &Ui, scroll_id: Id, rect: Rect) {
    if roster_keyboard_nav(ui) && ui.ctx().memory(|m| m.has_focus(scroll_id.with(1usize))) {
        ui.painter().rect_stroke(
            rect.expand(2.0),
            CornerRadius::same(RADIUS_SMALL),
            Stroke::new(1.0_f32, ACCENT_TEXT),
            StrokeKind::Inside,
        );
    }
}

fn roster_bolt_points(rect: Rect) -> Vec<Vec<Pos2>> {
    let map = |p: (f32, f32)| rect.left_top() + Vec2::new(p.0 * rect.width(), p.1 * rect.height());
    let tris: [[(f32, f32); 3]; 4] = [
        [(0.50, 0.43), (0.57, 0.14), (0.13, 0.57)],
        [(0.50, 0.43), (0.13, 0.57), (0.50, 0.57)],
        [(0.50, 0.57), (0.43, 0.86), (0.87, 0.43)],
        [(0.50, 0.57), (0.87, 0.43), (0.50, 0.43)],
    ];
    tris.iter().map(|tri| tri.iter().map(|p| map(*p)).collect()).collect()
}

fn paint_roster_brand_mark(painter: &Painter, rect: Rect) {
    let radius = (rect.width().min(rect.height()) * 0.27).round() as u8;
    painter.rect_filled(rect, CornerRadius::same(radius), SURFACE_RAISED);
    painter.rect_stroke(
        rect,
        CornerRadius::same(radius),
        Stroke::new(1.0_f32, HAIRLINE),
        StrokeKind::Inside,
    );
    let inner_size = if (rect.width() - TITLEBAR_MARK_SIZE).abs() < 0.01 {
        TITLEBAR_BOLT_SIZE
    } else {
        rect.width() * 0.64
    };
    let inner = Rect::from_center_size(rect.center(), Vec2::splat(inner_size));
    for pts in roster_bolt_points(inner) {
        painter.add(Shape::convex_polygon(pts, ACCENT_TEXT, Stroke::NONE));
    }
}

fn paint_roster_icon(painter: &Painter, center: Pos2, size: f32, icon: RosterIcon, color: Color32) {
    let s = size;
    let stroke = Stroke::new((s * 0.115).clamp(1.25, 1.6), color);
    let line = |a: Pos2, b: Pos2| painter.line_segment([a, b], stroke);
    match icon {
        RosterIcon::Plus => {
            line(center + Vec2::new(-s * 0.28, 0.0), center + Vec2::new(s * 0.28, 0.0));
            line(center + Vec2::new(0.0, -s * 0.28), center + Vec2::new(0.0, s * 0.28));
        }
        RosterIcon::Network => {
            let a = center + Vec2::new(-s * 0.28, s * 0.22);
            let b = center + Vec2::new(s * 0.05, -s * 0.28);
            let c = center + Vec2::new(s * 0.30, s * 0.16);
            line(a, b);
            line(b, c);
            line(a, c);
            for p in [a, b, c] {
                painter.circle_filled(p, s * 0.105, color);
            }
        }
        RosterIcon::Sliders => {
            for (y, x) in [(0.24_f32, -0.13_f32), (0.0, 0.17), (-0.24, -0.04)].iter() {
                let yy = center.y + y * s;
                let x0 = center.x - s * 0.34;
                let x1 = center.x + s * 0.34;
                line(Pos2::new(x0, yy), Pos2::new(x1, yy));
                let knob = Pos2::new(center.x + x * s, yy);
                let r = s * 0.095;
                painter.circle_filled(knob, r, CANVAS);
                painter.circle_stroke(knob, r, stroke);
            }
        }
        RosterIcon::Back => {
            line(center + Vec2::new(-s * 0.30, 0.0), center + Vec2::new(s * 0.32, 0.0));
            line(center + Vec2::new(-s * 0.30, 0.0), center + Vec2::new(-s * 0.06, -s * 0.24));
            line(center + Vec2::new(-s * 0.30, 0.0), center + Vec2::new(-s * 0.06, s * 0.24));
        }
        RosterIcon::Motion => {
            for dy in [-0.16_f32, 0.16] {
                let y = center.y + dy * s;
                let mut pts = Vec::new();
                for i in 0..=12 {
                    let t = i as f32 / 12.0;
                    let x = center.x - s * 0.36 + t * s * 0.72;
                    let yy = y + (t * std::f32::consts::TAU).sin() * s * 0.085;
                    pts.push(Pos2::new(x, yy));
                }
                painter.add(Shape::line(pts, stroke));
            }
        }
        RosterIcon::Info => {
            painter.circle_stroke(center, s * 0.36, stroke);
            painter.circle_filled(center + Vec2::new(0.0, -s * 0.17), s * 0.06, color);
            line(center + Vec2::new(0.0, -s * 0.03), center + Vec2::new(0.0, s * 0.19));
        }
        RosterIcon::Copy => {
            let a = Rect::from_min_size(center + Vec2::new(-s * 0.30, -s * 0.14), Vec2::splat(s * 0.38));
            let b = Rect::from_min_size(center + Vec2::new(-s * 0.08, -s * 0.32), Vec2::splat(s * 0.38));
            painter.rect_stroke(a, CornerRadius::same(2), stroke, StrokeKind::Middle);
            painter.rect_stroke(b, CornerRadius::same(2), stroke, StrokeKind::Middle);
        }
        RosterIcon::More => {
            for dx in [-0.28_f32, 0.0, 0.28] {
                painter.circle_filled(center + Vec2::new(dx * s, 0.0), s * 0.105, color);
            }
        }
        RosterIcon::Close => {
            line(center + Vec2::new(-s * 0.25, -s * 0.25), center + Vec2::new(s * 0.25, s * 0.25));
            line(center + Vec2::new(s * 0.25, -s * 0.25), center + Vec2::new(-s * 0.25, s * 0.25));
        }
        RosterIcon::Minimize => {
            line(center + Vec2::new(-s * 0.28, 0.0), center + Vec2::new(s * 0.28, 0.0));
        }
        RosterIcon::Power => {
            let r = s * 0.32;
            let mut pts = Vec::new();
            for i in 0..=20 {
                let angle = (-54.0_f32 + 288.0 * i as f32 / 20.0).to_radians();
                pts.push(center + Vec2::new(angle.cos() * r, angle.sin() * r + s * 0.03));
            }
            painter.add(Shape::line(pts, stroke));
            line(center + Vec2::new(0.0, -s * 0.38), center + Vec2::new(0.0, s * 0.03));
        }
        RosterIcon::Shield => {
            let pts = vec![
                center + Vec2::new(-0.30 * s, -0.32 * s),
                center + Vec2::new(0.30 * s, -0.32 * s),
                center + Vec2::new(0.30 * s, 0.02 * s),
                center + Vec2::new(0.19 * s, 0.25 * s),
                center + Vec2::new(0.0, 0.38 * s),
                center + Vec2::new(-0.19 * s, 0.25 * s),
                center + Vec2::new(-0.30 * s, 0.02 * s),
                center + Vec2::new(-0.30 * s, -0.32 * s),
            ];
            painter.add(Shape::line(pts, stroke));
            line(
                center + Vec2::new(-0.14 * s, 0.0),
                center + Vec2::new(-0.03 * s, 0.12 * s),
            );
            line(
                center + Vec2::new(-0.03 * s, 0.12 * s),
                center + Vec2::new(0.17 * s, -0.12 * s),
            );
        }
    }
}

fn roster_severity_color(severity: RosterSeverity) -> Color32 {
    match severity {
        RosterSeverity::Error => DANGER,
        RosterSeverity::Warning => WARNING,
        RosterSeverity::Restriction => TOPO_UNKNOWN,
        RosterSeverity::Ok => SUCCESS,
        RosterSeverity::Info => TEXT_MUTED,
    }
}

fn paint_roster_severity(painter: &Painter, center: Pos2, size: f32, severity: RosterSeverity, cut: Color32) {
    let color = roster_severity_color(severity);
    let r = size * 0.5;
    match severity {
        RosterSeverity::Error => {
            let mut pts = Vec::new();
            for i in 0..8 {
                let angle = (i as f32 * 45.0 + 22.5).to_radians();
                pts.push(center + Vec2::new(angle.cos(), angle.sin()) * r * 0.92);
            }
            painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
            let stroke = Stroke::new((size * 0.12).max(1.4), cut);
            painter.line_segment([center + Vec2::new(0.0, -r * 0.48), center + Vec2::new(0.0, r * 0.10)], stroke);
            painter.circle_filled(center + Vec2::new(0.0, r * 0.42), (size * 0.075).max(1.0), cut);
        }
        RosterSeverity::Warning => {
            let pts = vec![center + Vec2::new(0.0, -r * 0.84), center + Vec2::new(r * 0.84, r * 0.72), center + Vec2::new(-r * 0.84, r * 0.72)];
            painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
            let stroke = Stroke::new((size * 0.12).max(1.4), cut);
            painter.line_segment([center + Vec2::new(0.0, -r * 0.24), center + Vec2::new(0.0, r * 0.26)], stroke);
            painter.circle_filled(center + Vec2::new(0.0, r * 0.52), (size * 0.07).max(1.0), cut);
        }
        RosterSeverity::Restriction => {
            painter.circle_filled(center, r * 0.82, color);
            painter.line_segment([center + Vec2::new(-r * 0.38, 0.0), center + Vec2::new(r * 0.38, 0.0)], Stroke::new((size * 0.12).max(1.4), cut));
        }
        RosterSeverity::Ok => paint_check_mark(painter, center, size * 0.72, color),
        RosterSeverity::Info => {
            painter.circle_stroke(center, r * 0.72, Stroke::new(1.3_f32, color));
            painter.circle_filled(center + Vec2::new(0.0, -r * 0.34), r * 0.11, color);
            painter.line_segment([center + Vec2::new(0.0, -r * 0.08), center + Vec2::new(0.0, r * 0.36)], Stroke::new(1.4_f32, color));
        }
    }
}

fn paint_roster_titlebar(ctx: &egui::Context, window_title: Option<&str>) {
    egui::TopBottomPanel::top("titlebar")
        .exact_height(TITLEBAR_H)
        .frame(Frame::new().fill(CANVAS).inner_margin(Margin::ZERO))
        .show(ctx, |ui| {
            let full = ui.max_rect();
            // Перетаскивание окна не должно быть остановкой Tab-навигации.
            let drag = ui.interact(full, Id::new("titlebar_drag"), Sense::CLICK | Sense::DRAG);
            if drag.dragged() {
                ctx.send_viewport_cmd(ViewportCommand::StartDrag);
            }
            let cy = full.center().y;
            let mark = Rect::from_min_size(
                Pos2::new(full.left() + 6.0, cy - TITLEBAR_MARK_SIZE * 0.5),
                Vec2::splat(TITLEBAR_MARK_SIZE),
            );
            paint_roster_brand_mark(ui.painter(), mark);
            let brand_font = semibold_font(12.0);
            let brand = "RadRust VPN";
            ui.painter().text(
                Pos2::new(mark.right() + 6.0, cy),
                Align2::LEFT_CENTER,
                brand,
                brand_font.clone(),
                TEXT_PRIMARY,
            );
            let close_center = Pos2::new(full.right() - 19.0, cy);
            let close_rect = Rect::from_center_size(close_center, Vec2::new(38.0, TITLEBAR_H));
            let min_rect = Rect::from_center_size(
                Pos2::new(close_center.x - 46.0, cy),
                Vec2::new(38.0, TITLEBAR_H),
            );
            if let Some(title) = window_title {
                let brand_w = ui.fonts(|f| {
                    f.layout_no_wrap(brand.to_string(), brand_font.clone(), TEXT_PRIMARY)
                        .size()
                        .x
                });
                let sep_x = mark.right() + 6.0 + brand_w + 12.0;
                ui.painter().line_segment(
                    [
                        Pos2::new(sep_x, cy - 7.0),
                        Pos2::new(sep_x, cy + 7.0),
                    ],
                    Stroke::new(1.0_f32, HAIRLINE),
                );
                let title_x = sep_x + 11.0;
                let max_w = (min_rect.left() - 12.0 - title_x).max(40.0);
                let shown = roster_fit_text(ui, &format!("— {title}"), medium_font(12.0), max_w);
                ui.painter().text(
                    Pos2::new(title_x, cy),
                    Align2::LEFT_CENTER,
                    shown,
                    medium_font(12.0),
                    TEXT_SECONDARY,
                );
            }
            for (rect, icon, id, close) in [
                (min_rect, RosterIcon::Minimize, "roster_title_min", false),
                (close_rect, RosterIcon::Close, "roster_title_close", true),
            ] {
                let resp = ui.interact(rect, Id::new(id), Sense::click());
                let hovered = resp.hovered();
                if hovered {
                    ui.painter().rect_filled(
                        rect.shrink(4.0),
                        CornerRadius::same(RADIUS_SMALL),
                        if close { DANGER_TINT } else { SURFACE_HOVER },
                    );
                }
                let color = if hovered {
                    if close { DANGER } else { TEXT_PRIMARY }
                } else {
                    TEXT_MUTED
                };
                paint_roster_icon(ui.painter(), rect.center(), TITLEBAR_CONTROL_SIZE, icon, color);
                roster_focus_ring(ui, rect.shrink(4.0), &resp);
                let resp = resp
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(if close { "Закрыть" } else { "Свернуть" });
                if roster_clicked(ui, &resp) {
                    if close {
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    } else {
                        ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
                    }
                }
            }
        });
}

fn roster_button(ui: &mut Ui, width: f32, height: f32, label: &str, kind: RosterButtonKind, enabled: bool) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), if enabled { Sense::click() } else { Sense::hover() });
    let hovered = enabled && response.hovered();
    let pressed = enabled && response.is_pointer_button_down_on();
    let radius = CornerRadius::same(RADIUS_SMALL);
    let (bg, border, fg) = match kind {
        RosterButtonKind::Primary => (
            if !enabled { SURFACE_RAISED } else if pressed { ACCENT_PRESSED } else if hovered { ACCENT_HOVER } else { ACCENT },
            Stroke::NONE,
            if enabled { Color32::WHITE } else { TEXT_MUTED },
        ),
        RosterButtonKind::Ghost => (
            if !enabled { Color32::TRANSPARENT } else if hovered { SURFACE_HOVER } else { Color32::TRANSPARENT },
            Stroke::new(1.0_f32, if hovered && enabled { BORDER_CONTROL } else { HAIRLINE }),
            if !enabled { TEXT_MUTED } else if hovered { TEXT_PRIMARY } else { TEXT_SECONDARY },
        ),
        RosterButtonKind::Danger => (
            if !enabled { SURFACE_RAISED } else if pressed { DANGER_FILL } else if hovered { DANGER_FILL_HOVER } else { DANGER_FILL },
            Stroke::NONE,
            if enabled { Color32::WHITE } else { TEXT_MUTED },
        ),
        RosterButtonKind::QuietDanger => (
            if !enabled { Color32::TRANSPARENT } else if hovered { lerp_color(SURFACE, DANGER, 0.12) } else { Color32::TRANSPARENT },
            Stroke::NONE,
            if enabled { DANGER } else { TEXT_MUTED },
        ),
    };
    let painter = ui.painter_at(rect);
    if bg != Color32::TRANSPARENT {
        painter.rect_filled(rect, radius, bg);
    }
    if border != Stroke::NONE {
        painter.rect_stroke(rect, radius, border, StrokeKind::Inside);
    }
    // На залитых акцентных кнопках фиолетовое кольцо сливается с фоном — используем светлое.
    if enabled && matches!(kind, RosterButtonKind::Primary | RosterButtonKind::Danger) {
        roster_focus_ring_with(ui, rect, &response, TEXT_PRIMARY, 2.0);
    } else {
        roster_focus_ring(ui, rect, &response);
    }
    let size = if height <= 30.0 { 11.0 } else if height <= 34.0 { 12.0 } else { 13.0 };
    painter.text(rect.center(), Align2::CENTER_CENTER, label, medium_font(size), fg);
    if enabled { response.on_hover_cursor(CursorIcon::PointingHand) } else { response }
}

fn roster_button_clicked(ui: &mut Ui, width: f32, height: f32, label: &str, kind: RosterButtonKind, enabled: bool) -> bool {
    let resp = roster_button(ui, width, height, label, kind, enabled);
    roster_clicked(ui, &resp)
}

fn roster_menu_item_clicked(ui: &mut Ui, label: &str, hint: Option<&str>, enabled: bool, danger: bool) -> bool {
    let resp = roster_menu_item(ui, label, hint, enabled, danger);
    roster_clicked(ui, &resp)
}

fn roster_tool_button(ui: &mut Ui, icon: RosterIcon, label: &str, primary: bool, enabled: bool) -> Response {
    let font = medium_font(12.0);
    let galley = ui.fonts(|f| f.layout_no_wrap(label.to_string(), font.clone(), TEXT_PRIMARY));
    let width = 12.0 + TOOL_ICON_SIZE + 8.0 + galley.size().x + 12.0;
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(width, 34.0),
        if enabled { Sense::click() } else { Sense::hover() },
    );
    let hovered = enabled && response.hovered();
    let pressed = enabled && response.is_pointer_button_down_on();
    let radius = CornerRadius::same(RADIUS_SMALL);
    let (bg, border, fg) = if primary {
        (
            if !enabled { SURFACE_RAISED } else if pressed { ACCENT_PRESSED } else if hovered { ACCENT_HOVER } else { ACCENT },
            Stroke::NONE,
            if enabled { Color32::WHITE } else { TEXT_MUTED },
        )
    } else {
        (
            if !enabled { Color32::TRANSPARENT } else if hovered { SURFACE_HOVER } else { Color32::TRANSPARENT },
            Stroke::new(1.0_f32, if hovered && enabled { BORDER_CONTROL } else { HAIRLINE }),
            if !enabled { TEXT_MUTED } else if hovered { TEXT_PRIMARY } else { TEXT_SECONDARY },
        )
    };
    let painter = ui.painter_at(rect);
    if bg != Color32::TRANSPARENT { painter.rect_filled(rect, radius, bg); }
    if border != Stroke::NONE { painter.rect_stroke(rect, radius, border, StrokeKind::Inside); }
    if enabled && primary {
        roster_focus_ring_with(ui, rect, &response, TEXT_PRIMARY, 2.0);
    } else {
        roster_focus_ring(ui, rect, &response);
    }
    paint_roster_icon(
        &painter,
        Pos2::new(rect.left() + 12.0 + TOOL_ICON_SIZE * 0.5, rect.center().y),
        TOOL_ICON_SIZE,
        icon,
        fg,
    );
    painter.text(
        Pos2::new(rect.left() + 12.0 + TOOL_ICON_SIZE + 8.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        fg,
    );
    if enabled { response.on_hover_cursor(CursorIcon::PointingHand) } else { response }
}

fn roster_text_input(ui: &mut Ui, value: &mut String, hint: &str, mono: bool, size: f32, char_limit: usize) -> Response {
    let width = ui.available_width();
    let frame = Frame::new()
        .fill(SURFACE_INPUT)
        .stroke(Stroke::new(1.0_f32, HAIRLINE))
        .corner_radius(CornerRadius::same(RADIUS_SMALL))
        .inner_margin(Margin::symmetric(10, 8));
    let inner = frame.show(ui, |ui| {
        ui.set_width((width - 20.0).max(40.0));
        let font = if mono { mono_font(size) } else { regular_font(size) };
        ui.add(
            TextEdit::singleline(value)
                .hint_text(RichText::new(hint).size(size).color(TEXT_MUTED))
                .font(font)
                .text_color(TEXT_PRIMARY)
                .frame(false)
                .margin(Margin::ZERO)
                .char_limit(char_limit)
                .desired_width(f32::INFINITY),
        )
    });
    let outer = inner.response.rect;
    let response = inner.inner;
    if response.has_focus() {
        ui.painter().rect_stroke(
            outer,
            CornerRadius::same(RADIUS_SMALL),
            Stroke::new(2.0_f32, ACCENT_TEXT),
            StrokeKind::Outside,
        );
    }
    response
}

fn paint_roster_avatar(painter: &Painter, center: Pos2, diameter: f32, initials: &str, is_self: bool) {
    let r = diameter * 0.5;
    if is_self {
        painter.circle_filled(center, r, ACCENT);
        painter.circle_stroke(center, r, Stroke::new(1.0_f32, ACCENT_HOVER));
    } else {
        painter.circle_filled(center, r, AVATAR_BG);
        painter.circle_stroke(center, r, Stroke::new(1.0_f32, HAIRLINE));
    }
    let color = if is_self { Color32::WHITE } else { TEXT_SECONDARY };
    let size = if diameter >= 40.0 { 14.0 } else { 9.5 };
    painter.text(center, Align2::CENTER_CENTER, initials, mono_medium_font(size), color);
}

#[cfg_attr(not(windows), allow(dead_code))]
fn roster_kicker(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text.to_uppercase()).font(mono_medium_font(9.5)).color(TEXT_MUTED));
}

fn roster_fit_text(ui: &Ui, text: &str, font: FontId, max_width: f32) -> String {
    if max_width <= 0.0 {
        return String::new();
    }
    if ui.fonts(|f| f.layout_no_wrap(text.to_string(), font.clone(), TEXT_PRIMARY).size().x) <= max_width {
        return text.to_string();
    }
    let mut out = String::new();
    for ch in text.chars() {
        let candidate = format!("{out}{ch}…");
        if ui.fonts(|f| f.layout_no_wrap(candidate, font.clone(), TEXT_PRIMARY).size().x) > max_width {
            break;
        }
        out.push(ch);
    }
    if out.is_empty() {
        "…".to_string()
    } else {
        format!("{out}…")
    }
}

fn roster_menu_separator(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 5.0), Sense::hover());
    let line = Rect::from_center_size(rect.center(), Vec2::new(rect.width() - 8.0, 1.0));
    ui.painter().rect_filled(line, CornerRadius::ZERO, with_alpha(HAIRLINE, 0.75));
}

fn roster_page_header(ui: &mut Ui, title: &str) -> bool {
    let mut back = false;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 36.0), Sense::hover());
    let back_rect = Rect::from_min_size(Pos2::new(rect.left() - 4.0, rect.center().y - 15.0), Vec2::splat(30.0));
    let resp = ui.interact(back_rect, Id::new(("roster_back", title)), Sense::click());
    let hovered = resp.hovered();
    if hovered {
        ui.painter().rect_filled(back_rect, CornerRadius::same(RADIUS_SMALL), SURFACE_HOVER);
    }
    roster_focus_ring(ui, back_rect, &resp);
    paint_roster_icon(ui.painter(), back_rect.center(), 16.0, RosterIcon::Back, if hovered { TEXT_PRIMARY } else { TEXT_SECONDARY });
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text("Назад");
    if roster_clicked(ui, &resp) { back = true; }
    ui.painter().text(
        Pos2::new(back_rect.right() + 10.0, rect.center().y - 1.0),
        Align2::LEFT_CENTER,
        title,
        semibold_font(20.0),
        TEXT_PRIMARY,
    );
    ui.add_space(4.0);
    back
}

fn roster_menu_item(ui: &mut Ui, label: &str, hint: Option<&str>, enabled: bool, danger: bool) -> Response {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 30.0), if enabled { Sense::click() } else { Sense::hover() });
    let hovered = enabled && response.hovered();
    if hovered {
        ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_TAG), SURFACE_HOVER);
    }
    let fg = if !enabled { TEXT_MUTED } else if danger { DANGER } else if hovered { TEXT_PRIMARY } else { TEXT_SECONDARY };
    let painter = ui.painter_at(rect);
    painter.text(Pos2::new(rect.left() + 8.0, rect.center().y), Align2::LEFT_CENTER, label, medium_font(11.5), fg);
    if let Some(hint) = hint {
        painter.text(Pos2::new(rect.right() - 8.0, rect.center().y), Align2::RIGHT_CENTER, hint, mono_font(10.0), TEXT_MUTED);
    }
    roster_focus_ring(ui, rect, &response);
    if enabled { response.on_hover_cursor(CursorIcon::PointingHand) } else { response }
}
