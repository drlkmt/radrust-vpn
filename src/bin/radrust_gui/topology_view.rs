// Live room graph. Kept in its own include to leave the main window readable.
// Data is truthful self-report aggregation from topology.rs; rendering here
// only visualises it, never invents an edge or a latency sample.

#[derive(Clone, Debug, PartialEq, Eq)]
enum TopologySelection { Node(String), Edge(String, String), Hub }

#[derive(Default)]
struct AuditState {
    active: bool,
    /// 0 = Ping pending, 1 = Forwarding pending, 2 = peer finished.
    stages: std::collections::HashMap<String, u8>,
    in_flight: std::collections::HashMap<String, (DiagnosticKind, Instant, u64)>,
    stopping: bool,
    completed_peers: usize,
    total_peers: usize,
}

struct PortProbeUi {
    peer_ip: String,
    port: u16,
    request_id: u64,
    started: Instant,
    listener: Option<PortListenerState>,
    listener_done: bool,
    tcp: Option<TcpProbeOutcome>,
    tcp_rx: Option<std::sync::mpsc::Receiver<TcpProbeOutcome>>,
}

struct TopologyUi {
    room_id: String,
    snapshot: Option<TopologySnapshot>,
    selection: Option<TopologySelection>,
    last_update: Option<Instant>,
    zoom: f32,
    pan: Vec2,
    animate: bool,
    health_filter: HealthFilter,
    audit: AuditState,
    port: Option<PortProbeUi>,
    port_input: String,
    port_error: Option<String>,
    auto_fit: bool,
    /// True once the initial selection was chosen (or forced by a debug spec);
    /// clearing the selection by clicking empty space must not re-select the self node.
    auto_selected: bool,
}

struct EdgeDraw {
    a: String,
    b: String,
    points: Vec<Pos2>,
    lengths: Vec<f32>,
    total: f32,
    color: Color32,
    state: TopologyEdgeState,
}

fn topo_truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars { text.to_string() } else {
        let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn topo_initials(name: &str) -> String {
    initial_letters(name)
}

fn topo_nodes_word(n: usize) -> &'static str {
    let n10 = n % 10;
    let n100 = n % 100;
    if n10 == 1 && n100 != 11 { "узел" } else if (2..=4).contains(&n10) && !(10..=20).contains(&n100) { "узла" } else { "узлов" }
}

fn topo_edges_word(n: usize) -> &'static str {
    let n10 = n % 10;
    let n100 = n % 100;
    if n10 == 1 && n100 != 11 { "ребро" } else if (2..=4).contains(&n10) && !(10..=20).contains(&n100) { "ребра" } else { "рёбер" }
}

fn sample_ms(value: Option<u32>) -> String {
    match value { Some(v) => format!("{} мс", rtt_text(v)), None => "—".to_string() }
}

fn topology_state_label(state: TopologyEdgeState) -> &'static str {
    match state {
        TopologyEdgeState::P2p => "P2P подтверждён обеими сторонами",
        TopologyEdgeState::Relay => "Relay через хаб подтверждён обеими сторонами",
        TopologyEdgeState::Switching => "Маршрут переключается: стороны сообщают разное",
        TopologyEdgeState::DirectUnconfirmed => "P2P по данным одной стороны; вторая не подтвердила",
        TopologyEdgeState::RelayUnconfirmed => "Relay по данным одной стороны; вторая не подтвердила",
        TopologyEdgeState::Unknown => "Нет свежих данных о маршруте",
    }
}

fn topology_state_color(state: TopologyEdgeState) -> Color32 {
    match state {
        TopologyEdgeState::P2p | TopologyEdgeState::DirectUnconfirmed => TOPO_P2P,
        TopologyEdgeState::Relay | TopologyEdgeState::RelayUnconfirmed => TOPO_RELAY,
        TopologyEdgeState::Switching => TOPO_PENDING,
        TopologyEdgeState::Unknown => TOPO_UNKNOWN,
    }
}

fn topology_state_alpha(state: TopologyEdgeState) -> f32 {
    match state {
        TopologyEdgeState::P2p => 0.86,
        TopologyEdgeState::Relay => 0.68,
        TopologyEdgeState::Switching => 0.84,
        TopologyEdgeState::DirectUnconfirmed => 0.46,
        TopologyEdgeState::RelayUnconfirmed => 0.38,
        TopologyEdgeState::Unknown => 0.26,
    }
}

fn edge_tag_info(state: TopologyEdgeState) -> (&'static str, Color32) {
    match state {
        TopologyEdgeState::P2p => ("P2P подтверждён", SUCCESS),
        TopologyEdgeState::Relay => ("relay через хаб", TOPO_RELAY),
        TopologyEdgeState::Switching => ("переключается", TOPO_PENDING),
        TopologyEdgeState::DirectUnconfirmed => ("P2P не подтверждён", TOPO_P2P),
        TopologyEdgeState::RelayUnconfirmed => ("relay не подтверждён", TOPO_RELAY),
        TopologyEdgeState::Unknown => ("нет данных", TEXT_SECONDARY),
    }
}

fn roster_health_severity(severity: HealthSeverity) -> RosterSeverity {
    match severity {
        HealthSeverity::Error => RosterSeverity::Error,
        HealthSeverity::Warning => RosterSeverity::Warning,
        HealthSeverity::Info => RosterSeverity::Restriction,
    }
}

fn quadratic_points(a: Pos2, control: Pos2, b: Pos2, count: usize) -> Vec<Pos2> {
    (0..=count).map(|i| {
        let t = i as f32 / count as f32;
        let q = |x: f32, y: f32, z: f32| (1.0 - t) * (1.0 - t) * x + 2.0 * (1.0 - t) * t * y + t * t * z;
        Pos2::new(q(a.x, control.x, b.x), q(a.y, control.y, b.y))
    }).collect()
}

fn catmull_rom(points: &[Pos2], samples: usize) -> Vec<Pos2> {
    let mut out = Vec::with_capacity(points.len() * samples + 1);
    for i in 0..points.len().saturating_sub(1) {
        let p0 = points[i.saturating_sub(1)];
        let p1 = points[i];
        let p2 = points[i + 1];
        let p3 = points[(i + 2).min(points.len() - 1)];
        for s in 0..samples {
            let t = s as f32 / samples as f32;
            let t2 = t * t;
            let t3 = t2 * t;
            let x = 0.5 * ((2.0 * p1.x) + (-p0.x + p2.x) * t + (2.0 * p0.x - 5.0 * p1.x + 4.0 * p2.x - p3.x) * t2 + (-p0.x + 3.0 * p1.x - 3.0 * p2.x + p3.x) * t3);
            let y = 0.5 * ((2.0 * p1.y) + (-p0.y + p2.y) * t + (2.0 * p0.y - 5.0 * p1.y + 4.0 * p2.y - p3.y) * t2 + (-p0.y + 3.0 * p1.y - 3.0 * p2.y + p3.y) * t3);
            out.push(Pos2::new(x, y));
        }
    }
    if let Some(last) = points.last() { out.push(*last); }
    out
}

fn polyline_lengths(points: &[Pos2]) -> (Vec<f32>, f32) {
    let mut lengths = Vec::with_capacity(points.len());
    let mut total = 0.0;
    for i in 0..points.len() {
        if i > 0 { total += points[i - 1].distance(points[i]); }
        lengths.push(total);
    }
    (lengths, total)
}

fn point_at_distance(points: &[Pos2], lengths: &[f32], distance: f32) -> Pos2 {
    if points.is_empty() { return Pos2::ZERO; }
    let d = distance.clamp(0.0, *lengths.last().unwrap_or(&0.0));
    match lengths.binary_search_by(|x| x.total_cmp(&d)) {
        Ok(i) => points[i],
        Err(i) if i >= points.len() => *points.last().unwrap_or(&points[0]),
        Err(i) => {
            let span = lengths[i] - lengths[i - 1];
            let t = if span > 0.0 { (d - lengths[i - 1]) / span } else { 0.0 };
            points[i - 1] + (points[i] - points[i - 1]) * t
        }
    }
}

fn distance_to_segment(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let denom = ab.length_sq();
    if denom <= f32::EPSILON { return p.distance(a); }
    let t = ((p - a).dot(ab) / denom).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

fn distance_to_polyline(p: Pos2, points: &[Pos2]) -> f32 {
    if points.len() < 2 { return f32::INFINITY; }
    points.windows(2).map(|w| distance_to_segment(p, w[0], w[1])).fold(f32::INFINITY, f32::min)
}

fn stroke_pattern(painter: &egui::Painter, points: &[Pos2], stroke: Stroke, pattern: &'static str) {
    if points.len() < 2 { return; }
    match pattern {
        "solid" => { painter.add(Shape::line(points.to_vec(), stroke)); }
        "dashed" => {
            let mut i = 0;
            while i + 2 < points.len() {
                painter.line_segment([points[i], points[i + 2]], stroke);
                i += 3;
            }
        }
        _ => {
            let mut i = 0;
            while i + 1 < points.len() {
                if points[i].distance(points[i + 1]) > 0.01 { painter.line_segment([points[i], points[i + 1]], stroke); }
                i += 4;
            }
        }
    }
}

fn local_topology_snapshot(snap: &Snapshot) -> Option<TopologySnapshot> {
    let own_ip = snap.assigned_ip.as_deref()?;
    let mut nodes = vec![TopologyNode { ip: own_ip.to_string(), name: snap.display_name.clone(), connected_at_ms: snap.connected_since_ms.unwrap_or(0), telemetry: true, report_age_ms: Some(0), p2p_enabled: None, wintun_ready: Some(snap.tun.ready) }];
    let mut edges = Vec::new();
    for peer in &snap.peers {
        nodes.push(TopologyNode { ip: peer.ip.clone(), name: peer.name.clone(), connected_at_ms: peer.connected_at_ms, telemetry: false, report_age_ms: None, p2p_enabled: None, wintun_ready: None });
        let direct = peer.mode == "direct";
        let route = if direct { TopologyRoute::Direct } else { TopologyRoute::Relay };
        let latency = if peer.latency_route == Some(route) { peer.latency_ms } else { None };
        let sample = TopologyEdgeSample { route, latency_ms: latency, jitter_ms: latency.and_then(|_| jitter_from_history(&peer.latency_history)), report_age_ms: 0, loss_percent: None, consecutive_misses: None, p2p_attempts: None };
        let (a_ip, b_ip, a_to_b, b_to_a) = if own_ip < peer.ip.as_str() {
            (own_ip.to_string(), peer.ip.clone(), Some(sample), None)
        } else {
            (peer.ip.clone(), own_ip.to_string(), None, Some(sample))
        };
        edges.push(TopologyEdge { a_ip, b_ip, state: if direct { TopologyEdgeState::DirectUnconfirmed } else { TopologyEdgeState::RelayUnconfirmed }, a_to_b, b_to_a });
    }
    nodes.sort_by_key(|n| n.ip.parse::<u32>().unwrap_or(u32::MAX));
    Some(TopologySnapshot { revision: 0, generated_at_ms: snap.updated_at_ms, nodes, edges })
}

fn paint_topo_tag(painter: &Painter, pos: Pos2, text: &str, fg: Color32, bg: Color32) -> Rect {
    let font = mono_medium_font(9.5);
    let galley = painter.layout_no_wrap(text.to_string(), font, fg);
    let rect = Rect::from_min_size(pos, Vec2::new(galley.size().x + 10.0, 18.0));
    painter.rect_filled(rect, CornerRadius::same(RADIUS_TAG), bg);
    painter.galley(Pos2::new(rect.center().x - galley.size().x * 0.5, rect.center().y - galley.size().y * 0.5), galley, fg);
    rect
}

fn topo_back_button(ui: &mut Ui, rect: Rect) -> bool {
    let resp = ui.interact(rect, Id::new("topo_back"), Sense::click());
    let hovered = resp.hovered();
    if hovered { ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_SMALL), SURFACE_HOVER); }
    roster_focus_ring(ui, rect, &resp);
    paint_roster_icon(ui.painter(), rect.center(), 16.0, RosterIcon::Back, if hovered { TEXT_PRIMARY } else { TEXT_SECONDARY });
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text("Назад (Esc)");
    roster_clicked(ui, &resp)
}

fn topo_motion_toggle(ui: &mut Ui, rect: Rect, animate: bool) -> bool {
    let resp = ui.interact(rect, Id::new("topo_motion"), Sense::click());
    let hovered = resp.hovered();
    if hovered { ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_SMALL), SURFACE_HOVER); }
    roster_focus_ring(ui, rect, &resp);
    let fg = if hovered || animate { TEXT_PRIMARY } else { TEXT_MUTED };
    paint_roster_icon(ui.painter(), Pos2::new(rect.left() + 13.0, rect.center().y), 13.0, RosterIcon::Motion, fg);
    let label = if animate { "Движение: вкл" } else { "Движение: выкл" };
    ui.painter().text(Pos2::new(rect.left() + 26.0, rect.center().y), Align2::LEFT_CENTER, label, medium_font(11.0), fg);
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text("Пауза оставляет цвета, пунктир и все данные; отключает только бегущие импульсы");
    roster_clicked(ui, &resp)
}

fn topo_quiet_button(ui: &mut Ui, rect: Rect, id: Id, label: &str) -> bool {
    let resp = ui.interact(rect, id, Sense::click());
    let hovered = resp.hovered();
    if hovered { ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_SMALL), SURFACE_HOVER); }
    roster_focus_ring(ui, rect, &resp);
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, label, medium_font(11.0), if hovered { TEXT_PRIMARY } else { TEXT_SECONDARY });
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    roster_clicked(ui, &resp)
}

fn topo_filter_button(ui: &mut Ui, rect: Rect, index: usize, label: &str, active: bool) -> bool {
    let resp = ui.interact(rect, Id::new(("topo_health_filter", index)), Sense::click());
    let hovered = resp.hovered();
    let (bg, border, fg) = if active {
        (SURFACE_HOVER, BORDER_CONTROL, TEXT_PRIMARY)
    } else if hovered {
        (with_alpha(SURFACE_HOVER, 0.7), HAIRLINE, TEXT_PRIMARY)
    } else {
        (Color32::TRANSPARENT, HAIRLINE, TEXT_SECONDARY)
    };
    if bg != Color32::TRANSPARENT { ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_SMALL), bg); }
    ui.painter().rect_stroke(rect, CornerRadius::same(RADIUS_SMALL), Stroke::new(1.0_f32, border), StrokeKind::Inside);
    roster_focus_ring(ui, rect, &resp);
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, label, medium_font(10.5), fg);
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    roster_clicked(ui, &resp)
}

fn topo_pill_button(ui: &mut Ui, rect: Rect, id: Id, label: &str, accent: bool) -> bool {
    let resp = ui.interact(rect, id, Sense::click());
    let hovered = resp.hovered();
    let (bg, border, fg) = if accent {
        (if hovered { SURFACE_HOVER } else { SURFACE_RAISED }, if hovered { ACCENT_TEXT } else { BORDER_CONTROL }, if hovered { TEXT_PRIMARY } else { ACCENT_TEXT })
    } else {
        (if hovered { SURFACE_HOVER } else { SURFACE_INPUT }, if hovered { BORDER_CONTROL } else { HAIRLINE }, if hovered { TEXT_PRIMARY } else { TEXT_SECONDARY })
    };
    ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_SMALL), bg);
    ui.painter().rect_stroke(rect, CornerRadius::same(RADIUS_SMALL), Stroke::new(1.0_f32, border), StrokeKind::Inside);
    roster_focus_ring(ui, rect, &resp);
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, label, medium_font(11.0), fg);
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    roster_clicked(ui, &resp)
}

fn topo_wrapped(painter: &Painter, pos: Pos2, text: &str, font: FontId, color: Color32, wrap_width: f32) -> f32 {
    let galley = painter.layout(text.to_string(), font, color, wrap_width);
    let height = galley.size().y;
    painter.galley(pos, galley, color);
    height
}

#[allow(clippy::too_many_arguments)]
fn paint_topo_fact(ui: &Ui, painter: &Painter, x: f32, y: f32, width: f32, label: &str, value: &str, value_color: Color32) {
    let label_fit = roster_fit_text(ui, label, regular_font(10.0), width);
    painter.text(Pos2::new(x, y), Align2::LEFT_TOP, label_fit, regular_font(10.0), TEXT_MUTED);
    let value_fit = roster_fit_text(ui, value, medium_font(12.0), width);
    painter.text(Pos2::new(x, y + 15.0), Align2::LEFT_TOP, value_fit, medium_font(12.0), value_color);
}

#[allow(clippy::too_many_arguments)]
fn paint_topo_related(ui: &Ui, painter: &Painter, x: f32, y: f32, width: f32, bottom: f32, related: &[&Finding], empty_note: &str) {
    painter.text(Pos2::new(x, y), Align2::LEFT_TOP, "НАБЛЮДЕНИЯ", mono_medium_font(9.0), TEXT_MUTED);
    let mut cy = y + 17.0;
    if related.is_empty() {
        let note = roster_fit_text(ui, empty_note, regular_font(10.5), width);
        painter.text(Pos2::new(x, cy), Align2::LEFT_CENTER, note, regular_font(10.5), TEXT_MUTED);
        return;
    }
    for finding in related.iter().take(3) {
        if cy > bottom - 8.0 { break; }
        paint_roster_severity(painter, Pos2::new(x + 6.0, cy), 11.5, roster_health_severity(finding.severity), SURFACE);
        let text = roster_fit_text(ui, &finding.title, medium_font(11.0), width - 18.0);
        let color = if finding.severity == HealthSeverity::Info { TEXT_SECONDARY } else { TEXT_PRIMARY };
        painter.text(Pos2::new(x + 18.0, cy), Align2::LEFT_CENTER, text, medium_font(11.0), color);
        cy += 19.0;
    }
}

fn topo_finding_selected(finding: &Finding, selection: &Option<TopologySelection>) -> bool {
    match selection {
        Some(TopologySelection::Edge(a, b)) => finding.edge.as_ref().is_some_and(|(x, y)| (x == a && y == b) || (x == b && y == a)),
        Some(TopologySelection::Node(ip)) => finding.target_node_ips().iter().any(|c| c == ip),
        _ => false,
    }
}

fn paint_topology_legend(ui: &Ui, rect: Rect) {
    let painter = ui.painter_at(rect);
    let cy = rect.center().y;
    let mut x = rect.left();
    let font = regular_font(10.0);
    let line_items: [(Color32, &'static str, &'static str); 3] = [
        (TOPO_P2P, "solid", "P2P"),
        (TOPO_RELAY, "dashed", "relay"),
        (TOPO_UNKNOWN, "dotted", "не подтверждено"),
    ];
    for (color, pattern, label) in line_items {
        let x0 = x;
        let x1 = x + 20.0;
        match pattern {
            "solid" => { painter.line_segment([Pos2::new(x0, cy), Pos2::new(x1, cy)], Stroke::new(1.9_f32, color)); }
            "dashed" => { for dx in [0.0_f32, 7.0] { painter.line_segment([Pos2::new(x0 + dx, cy), Pos2::new(x0 + dx + 4.5, cy)], Stroke::new(1.6_f32, color)); } }
            _ => { for dx in [1.0_f32, 6.0, 11.0, 16.0] { painter.circle_filled(Pos2::new(x0 + dx, cy), 1.25, color); } }
        }
        let galley = painter.layout_no_wrap(label.to_string(), font.clone(), TEXT_MUTED);
        let w = galley.size().x;
        if x1 + 5.0 + w > rect.right() { break; }
        painter.galley(Pos2::new(x1 + 5.0, cy - galley.size().y * 0.5), galley, TEXT_MUTED);
        x = x1 + 5.0 + w + 12.0;
    }
    let sev_items: [(RosterSeverity, &'static str); 3] = [(RosterSeverity::Error, "ошибка"), (RosterSeverity::Warning, "предупреждение"), (RosterSeverity::Restriction, "ограничение")];
    for (severity, label) in sev_items {
        let galley = painter.layout_no_wrap(label.to_string(), font.clone(), TEXT_MUTED);
        let w = galley.size().x;
        if x + 16.0 + w > rect.right() { break; }
        paint_roster_severity(&painter, Pos2::new(x + 6.0, cy), 11.5, severity, CANVAS);
        painter.galley(Pos2::new(x + 16.0, cy - galley.size().y * 0.5), galley, TEXT_MUTED);
        x += 16.0 + w + 12.0;
    }
}

fn paint_topology_health(ui: &mut Ui, area: Rect, ui_state: &mut TopologyUi, health: &radrust::health::HealthReport) {
    let inner_left = area.left() + 14.0;
    let inner_right = area.right();
    let pp = ui.painter_at(area);
    pp.text(Pos2::new(inner_left, area.top() + 16.0), Align2::LEFT_CENTER, "Здоровье сети", semibold_font(13.5), TEXT_PRIMARY);
        pp.text(Pos2::new(inner_right, area.top() + 16.0), Align2::RIGHT_CENTER, observations_label(health.findings.len()), regular_font(10.5), TEXT_MUTED);
    let filters = [(HealthFilter::All, "Все", health.findings.len()), (HealthFilter::Errors, "Ошибки", health.errors), (HealthFilter::Warnings, "Предупреждения", health.warnings), (HealthFilter::Info, "Ограничения", health.infos)];
    let gap = 8.0_f32;
    let cell_w = ((inner_right - inner_left) - gap) * 0.5;
    for (index, (filter, label, count)) in filters.iter().enumerate() {
        let col = index % 2;
        let row = index / 2;
        let rect = Rect::from_min_size(Pos2::new(inner_left + col as f32 * (cell_w + gap), area.top() + 32.0 + row as f32 * 32.0), Vec2::new(cell_w, 26.0));
        let text = format!("{label} · {count}");
        if topo_filter_button(ui, rect, index, &text, ui_state.health_filter == *filter) {
            ui_state.health_filter = *filter;
        }
    }
    pp.line_segment([Pos2::new(inner_left, area.top() + 100.0), Pos2::new(inner_right, area.top() + 100.0)], Stroke::new(1.0_f32, with_alpha(HAIRLINE, 0.8)));
    let list_rect = Rect::from_min_max(Pos2::new(inner_left, area.top() + 108.0), Pos2::new(inner_right, area.bottom() - 2.0));
    if list_rect.height() < 8.0 { return; }
    let visible = health.visible(ui_state.health_filter);
    if visible.is_empty() {
        pp.text(list_rect.center(), Align2::CENTER_CENTER, if health.findings.is_empty() { "Наблюдений пока нет" } else { "В этой категории наблюдений нет" }, regular_font(11.0), TEXT_MUTED);
        return;
    }
    ui.scope_builder(egui::UiBuilder::new().max_rect(list_rect), |ui| {
        ui.set_clip_rect(list_rect);
        egui::ScrollArea::vertical()
            .id_salt("topo_health_scroll")
            .max_height(list_rect.height())
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let row_w = ui.available_width();
                ui.spacing_mut().item_spacing.y = 0.0;
                for finding in visible.iter() {
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(row_w, 43.0), Sense::click());
                    let resp = resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(format!("{}: {}\n{}", severity_word(finding.severity), finding.title, finding.detail));
                    let selected = topo_finding_selected(finding, &ui_state.selection);
                    let hovered = resp.hovered();
                    let bg = if selected { lerp_color(CANVAS, ACCENT, 0.16) } else if hovered { SURFACE_HOVER } else { CANVAS };
                    if selected || hovered { ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_SMALL), bg); }
                    ui.painter().line_segment([Pos2::new(rect.left(), rect.bottom() - 0.5), Pos2::new(rect.right(), rect.bottom() - 0.5)], Stroke::new(1.0_f32, with_alpha(HAIRLINE, 0.65)));
                    paint_roster_severity(ui.painter(), Pos2::new(rect.left() + 9.0, rect.top() + 14.0), 13.0, roster_health_severity(finding.severity), bg);
                    let title = roster_fit_text(ui, &finding.title, semibold_font(11.0), rect.width() - 30.0);
                    ui.painter().text(Pos2::new(rect.left() + 23.0, rect.top() + 12.0), Align2::LEFT_CENTER, title, semibold_font(11.0), if finding.severity == HealthSeverity::Info { TEXT_SECONDARY } else { TEXT_PRIMARY });
                    let detail = roster_fit_text(ui, &finding.detail, regular_font(10.0), rect.width() - 30.0);
                    ui.painter().text(Pos2::new(rect.left() + 23.0, rect.top() + 29.0), Align2::LEFT_CENTER, detail, regular_font(10.0), TEXT_MUTED);
                    if roster_clicked(ui, &resp) {
                        if let Some((a, b)) = &finding.edge { ui_state.selection = Some(TopologySelection::Edge(a.clone(), b.clone())); }
                        else if let Some(ip) = finding.target_node_ips().into_iter().next() { ui_state.selection = Some(TopologySelection::Node(ip)); }
                    }
                }
            });
    });
}

impl RadRustApp {
    fn open_topology(&mut self, ctx: &egui::Context, room_id: String) {
        self.close_menus();
        if self.topology_ui.is_none() {
            let reduce = std::env::var("RADRUST_REDUCE_MOTION").is_ok_and(|v| !v.is_empty() && v != "0");
            self.topology_ui = Some(TopologyUi {
                room_id: room_id.clone(),
                snapshot: None,
                selection: None,
                last_update: None,
                zoom: 1.0,
                pan: Vec2::ZERO,
                animate: !reduce,
                health_filter: HealthFilter::All,
                audit: AuditState::default(),
                port: None,
                port_input: "25565".to_string(),
                port_error: None,
                auto_fit: true,
                auto_selected: false,
            });
        }
        #[cfg(debug_assertions)]
        if std::env::var("RADRUST_GUI_DEBUG_HEALTH_AUDIT").is_ok() {
            if let (Some(ui), Some(snapshot)) = (self.topology_ui.as_mut(), self.model.snapshots.get(&room_id)) {
                let stages: std::collections::HashMap<String, u8> = snapshot.peers.iter().map(|peer| (peer.ip.clone(), 0u8)).collect();
                let total = stages.len();
                ui.audit = AuditState { active: total > 0, stages, in_flight: std::collections::HashMap::new(), stopping: false, completed_peers: 0, total_peers: total };
            }
        }
        self.screen = Screen::Topology(room_id.clone());
        apply_window_mode(ctx, WindowMode::Topology);
        self.backend.send(BackendCmd::WatchTopology { id: room_id, enabled: true });
        ctx.request_repaint();
    }

    fn close_topology(&mut self, ctx: &egui::Context) {
        if let Some(ui) = self.topology_ui.take() {
            if self.model.snapshots.contains_key(&ui.room_id) {
                self.backend.send(BackendCmd::WatchTopology { id: ui.room_id, enabled: false });
            }
        }
        if matches!(self.screen, Screen::Topology(_)) { self.screen = Screen::Main; }
        apply_window_mode(ctx, WindowMode::Narrow);
        ctx.request_repaint();
    }
}

fn observations_label(n: usize) -> String {
    let n10 = n % 10;
    let n100 = n % 100;
    let word = if n10 == 1 && n100 != 11 {
        "наблюдение"
    } else if (2..=4).contains(&n10) && !(10..=20).contains(&n100) {
        "наблюдения"
    } else {
        "наблюдений"
    };
    format!("{n} {word}")
}

impl RadRustApp {
    fn render_topology(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.close_topology(ctx);
            return;
        }
        let Some(mut ui_state) = self.topology_ui.take() else {
            if let Screen::Topology(_) = &self.screen { self.screen = Screen::Main; }
            return;
        };
        let room_id = ui_state.room_id.clone();
        let live_snapshot = self.model.snapshots.get(&room_id).cloned();
        let connected = live_snapshot.as_ref().is_some_and(|s| s.state == "connected");
        let supported = connected && live_snapshot.as_ref().is_some_and(|s| s.topology_supported);
        let mut fallback = false;
        if connected {
            if supported {
                if let Some(top) = live_snapshot.as_ref().and_then(|s| s.topology.clone()) {
                    let changed = ui_state.snapshot.as_ref().is_none_or(|old| old.revision != top.revision || old.generated_at_ms != top.generated_at_ms);
                    ui_state.snapshot = Some(top);
                    if changed { ui_state.last_update = Some(Instant::now()); }
                }
            } else if let Some(snap) = &live_snapshot {
                ui_state.snapshot = local_topology_snapshot(snap);
                ui_state.last_update = Some(Instant::now());
                fallback = true;
            }
        }
        let room_name = self.model.store.networks.iter().find(|n| n.id == room_id).map(|n| n.name.clone()).unwrap_or_else(|| "Комната".into());
        let topo_snapshot = ui_state.snapshot.clone();
        let self_ip = live_snapshot.as_ref().and_then(|s| s.assigned_ip.clone());
        if !ui_state.auto_selected {
            if let Some(snapshot) = topo_snapshot.as_ref() {
                #[cfg(debug_assertions)]
                let debug_spec = std::env::var("RADRUST_GUI_DEBUG_TOPOLOGY_SELECT").ok();
                #[cfg(not(debug_assertions))]
                let debug_spec: Option<String> = None;
                if let Some(spec) = debug_spec.as_deref() {
                    ui_state.selection = match spec {
                        "self" => self_ip.clone().map(TopologySelection::Node),
                        "hub" => Some(TopologySelection::Hub),
                        "p2p" | "relay" | "unknown" => {
                            let wanted = match spec { "p2p" => TopologyEdgeState::P2p, "relay" => TopologyEdgeState::Relay, _ => TopologyEdgeState::Unknown };
                            snapshot.edges.iter().find(|edge| edge.state == wanted).map(|edge| TopologySelection::Edge(edge.a_ip.clone(), edge.b_ip.clone()))
                        }
                        other => other.strip_prefix("node:").map(|ip| TopologySelection::Node(ip.to_string())),
                    };
                    ui_state.auto_selected = true;
                } else {
                    // Approved v5 layout: the viewer's own node is inspected right away.
                    // Fall back to the first node when the own IP is not in the snapshot yet.
                    let chosen = self_ip.as_deref().and_then(|ip| snapshot.nodes.iter().find(|node| node.ip == ip).map(|node| node.ip.clone()))
                        .or_else(|| snapshot.nodes.first().map(|node| node.ip.clone()));
                    if let Some(ip) = chosen {
                        ui_state.selection = Some(TopologySelection::Node(ip));
                        ui_state.auto_selected = true;
                    }
                }
            }
        }
        let live_data = connected && supported && topo_snapshot.is_some();
        if connected {
            if let Some(live) = &live_snapshot { self.drive_health_audit(&room_id, &mut ui_state.audit, live); }
            if let Some(probe) = ui_state.port.as_mut() {
                if !probe.listener_done {
                    if let Some(result) = live_snapshot.as_ref().and_then(|live| live.port_check_results.iter().find(|r| r.request_id == probe.request_id && r.from_ip == probe.peer_ip)) {
                        probe.listener = Some(result.listener);
                        probe.listener_done = true;
                    } else {
                        if probe.started.elapsed() > Duration::from_millis(1500) {
                            // Provisional uncertainty only: keep matching a late reply until TTL.
                            probe.listener = Some(PortListenerState::Unknown);
                        }
                        if probe.started.elapsed() > Duration::from_millis(5000) { probe.listener_done = true; }
                    }
                }
                if probe.tcp.is_none() {
                    let mut received = None;
                    if let Some(rx) = probe.tcp_rx.as_ref() {
                        match rx.try_recv() {
                            Ok(outcome) => received = Some(outcome),
                            Err(std::sync::mpsc::TryRecvError::Disconnected) => received = Some(TcpProbeOutcome::Error("поток проверки завершился без результата".into())),
                            Err(std::sync::mpsc::TryRecvError::Empty) => {}
                        }
                    }
                    if let Some(outcome) = received { probe.tcp = Some(outcome); probe.tcp_rx = None; }
                }
                if !probe.listener_done || probe.tcp.is_none() { ctx.request_repaint_after(Duration::from_millis(80)); }
            }
        }
        let local_diags: Vec<LocalDiagnostic> = live_snapshot.as_ref().map(|live| live.peers.iter().flat_map(|peer| peer.ping_diagnostic.clone().into_iter().chain(peer.forwarding_diagnostic.clone()).map(move |diagnostic| LocalDiagnostic { peer_ip: peer.ip.clone(), diagnostic })).collect()).unwrap_or_default();
        let mut health = topo_snapshot.as_ref().map(|snapshot| evaluate_health(snapshot, self_ip.as_deref(), &local_diags)).unwrap_or_default();
        if let (Some(probe), Some(snapshot)) = (ui_state.port.as_ref(), topo_snapshot.as_ref()) {
            if probe.listener_done || probe.started.elapsed() > Duration::from_millis(1500) {
                if let Some(tcp) = probe.tcp.as_ref() {
                    let name = snapshot.node(&probe.peer_ip).map(|n| n.name.clone()).unwrap_or_else(|| probe.peer_ip.clone());
                    health.add_finding(evaluate_port(&probe.peer_ip, &name, probe.port, probe.listener, tcp));
                }
            }
        }
        let live_visual = live_data || fallback;
        let mut close_requested = false;
        egui::CentralPanel::default()
            .frame(Frame::new().fill(CANVAS).inner_margin(Margin::ZERO))
            .show(ctx, |ui| {
                let full = ui.available_rect_before_wrap();
                let pad_x = 16.0_f32;
                let header = Rect::from_min_max(Pos2::new(full.left() + pad_x, full.top() + 10.0), Pos2::new(full.right() - pad_x, full.top() + 66.0));
                let title_y = header.top() + 16.0;
                let subtitle_y = header.top() + 40.0;
                let back_rect = Rect::from_center_size(Pos2::new(header.left() + 13.0, title_y), Vec2::splat(30.0));
                if topo_back_button(ui, back_rect) { close_requested = true; }
                let title_x = back_rect.right() + 8.0;
                ui.painter().text(Pos2::new(title_x, title_y), Align2::LEFT_CENTER, "Топология", semibold_font(20.0), TEXT_PRIMARY);
                let motion_rect = Rect::from_min_size(Pos2::new(header.right() - 132.0, title_y - 14.0), Vec2::new(132.0, 28.0));
                if topo_motion_toggle(ui, motion_rect, ui_state.animate) { ui_state.animate = !ui_state.animate; }
                let show_fit = !ui_state.auto_fit && (ui_state.zoom != 1.0 || ui_state.pan != Vec2::ZERO);
                let mut subtitle_right = motion_rect.left() - 12.0;
                if show_fit {
                    let fit_rect = Rect::from_min_size(Pos2::new(motion_rect.left() - 8.0 - 88.0, title_y - 14.0), Vec2::new(88.0, 28.0));
                    if topo_quiet_button(ui, fit_rect, Id::new("topo_fit"), "Поместить") { ui_state.auto_fit = true; }
                    subtitle_right = fit_rect.left() - 12.0;
                }
                let freshness = match ui_state.last_update {
                    Some(at) if live_visual => format!("обновлено {:.1} с назад", at.elapsed().as_secs_f32()),
                    Some(at) => format!("последние данные {:.0} с назад", at.elapsed().as_secs_f32().max(1.0)),
                    None => "ожидаем данные".to_string(),
                };
                let subtitle = match topo_snapshot.as_ref().map(|s| s.counts()) {
                    Some(counts) => {
                        let edges = counts.total_edges();
                        format!("{} · {} {} · {} {} · {}", topo_truncate(&room_name, 24), counts.nodes, topo_nodes_word(counts.nodes), edges, topo_edges_word(edges), freshness)
                    }
                    None => format!("{} · {}", topo_truncate(&room_name, 24), freshness),
                };
                let subtitle_fit = roster_fit_text(ui, &subtitle, regular_font(12.0), (subtitle_right - title_x).max(60.0));
                ui.painter().text(Pos2::new(title_x, subtitle_y), Align2::LEFT_CENTER, subtitle_fit, regular_font(12.0), if live_visual { TEXT_SECONDARY } else { TOPO_PENDING });

                let inspector = Rect::from_min_max(Pos2::new(full.left(), full.bottom() - 188.0), full.max);
                let main_top = header.bottom() + 8.0;
                let main_bottom = inspector.top() - 10.0;
                let health_left = full.right() - pad_x - 304.0;
                let health_area = Rect::from_min_max(Pos2::new(health_left, main_top), Pos2::new(full.right() - pad_x, main_bottom));
                let graph = Rect::from_min_max(Pos2::new(full.left() + pad_x, main_top), Pos2::new(health_left - 18.0, main_bottom - 22.0));
                let legend_rect = Rect::from_min_max(Pos2::new(graph.left() + 4.0, graph.bottom() + 2.0), Pos2::new(health_left - 18.0, graph.bottom() + 22.0));
                {
                    let p = ui.painter();
                    p.rect_filled(graph, CornerRadius::same(RADIUS_LARGE), SURFACE_INPUT);
                    p.rect_stroke(graph, CornerRadius::same(RADIUS_LARGE), Stroke::new(1.0_f32, HAIRLINE), StrokeKind::Inside);
                    p.line_segment([Pos2::new(health_left, main_top), Pos2::new(health_left, main_bottom)], Stroke::new(1.0_f32, HAIRLINE));
                    p.rect_filled(inspector, CornerRadius::ZERO, SURFACE);
                    p.line_segment([Pos2::new(inspector.left(), inspector.top()), Pos2::new(inspector.right(), inspector.top())], Stroke::new(1.0_f32, HAIRLINE));
                }
                paint_topology_legend(ui, legend_rect);
                paint_topology_health(ui, health_area, &mut ui_state, &health);

                if let Some(snapshot) = topo_snapshot.as_ref() {
                    let mut ordered: Vec<&TopologyNode> = snapshot.nodes.iter().collect();
                    let self_key = self_ip.clone();
                    ordered.sort_by_key(|n| (Some(&n.ip) != self_key.as_ref(), n.ip.parse::<u32>().unwrap_or(u32::MAX)));
                    let count = ordered.len();
                    // Small rooms use the approved v5 mockup: the hub sits above the
                    // participants so the hub badge can never cover the edge or labels.
                    // Larger rooms keep the radial layout, shrunk around its hub.
                    let small_layout = (1..=2).contains(&count);
                    let hub_world = if small_layout {
                        Vec2::new(graph.width() * 0.5, graph.height() * 0.24)
                    } else {
                        Vec2::new(graph.width() * 0.5, graph.height() * 0.45)
                    };
                    let local_positions: Vec<(f32, f32)> = if small_layout {
                        let node_y = graph.height() * 0.68;
                        if count == 1 {
                            vec![(graph.width() * 0.5, node_y)]
                        } else {
                            vec![(graph.width() * 0.30, node_y), (graph.width() * 0.70, node_y)]
                        }
                    } else {
                        radial_layout(count, graph.width(), graph.height(), 0.45)
                    };
                    if ui_state.auto_fit {
                        if small_layout {
                            ui_state.zoom = 1.0;
                            ui_state.pan = Vec2::ZERO;
                        } else {
                            let mut max_x = 1.0_f32;
                            let mut max_up = 1.0_f32;
                            let mut max_down = 1.0_f32;
                            for (x, y) in &local_positions {
                                max_x = max_x.max((*x - graph.width() * 0.5).abs());
                                max_up = max_up.max(hub_world.y - *y);
                                max_down = max_down.max(*y - hub_world.y);
                            }
                            let fit_x = (graph.width() * 0.5 - 26.0) / (max_x + 30.0);
                            let fit_y = ((hub_world.y - 30.0).min(graph.height() - hub_world.y - 30.0)) / (max_up.max(max_down) + 30.0);
                            ui_state.zoom = fit_x.min(fit_y).clamp(0.12, 1.0);
                            ui_state.pan = Vec2::ZERO;
                        }
                    }
                    let hub_screen = graph.min + hub_world + ui_state.pan;
                    let to_screen = |p: (f32, f32)| -> Pos2 {
                        let delta = Vec2::new(p.0, p.1) - hub_world;
                        hub_screen + delta * ui_state.zoom
                    };
                    let mut node_positions: Vec<(&TopologyNode, Pos2)> = Vec::with_capacity(count);
                    for (node, local) in ordered.iter().zip(local_positions.iter()) {
                        node_positions.push((node, to_screen(*local)));
                    }
                    let hub_radius = if small_layout { 28.0_f32 } else { (28.0 * ui_state.zoom.clamp(0.45, 1.0)).clamp(12.0, 28.0) };
                    let canvas_response = ui.interact(graph, Id::new("topo_canvas"), Sense::click_and_drag());
                    let pointer = canvas_response.hover_pos();
                    let zoom_clamped = ui_state.zoom.clamp(0.35, 1.30);
                    let mut hovered_node: Option<String> = None;
                    let mut hovered_edge: Option<(String, String)> = None;
                    let mut hovered_hub = false;
                    if let Some(p) = pointer {
                        let mut best = f32::INFINITY;
                        for (node, pos) in &node_positions {
                            let base_r = if node.ip == self_ip.as_deref().unwrap_or("") { 24.0 } else { 20.0 };
                            let d = p.distance(*pos);
                            if d <= base_r * zoom_clamped + 12.0 && d < best { best = d; hovered_node = Some(node.ip.clone()); }
                        }
                        if hovered_node.is_none() && p.distance(hub_screen) <= hub_radius + 7.0 { hovered_hub = true; }
                    }
                    let mut draws: Vec<EdgeDraw> = Vec::with_capacity(snapshot.edges.len());
                    for (index, edge) in snapshot.edges.iter().enumerate() {
                        let Some(a_pos) = node_positions.iter().find(|(n, _)| n.ip == edge.a_ip).map(|(_, p)| *p) else { continue };
                        let Some(b_pos) = node_positions.iter().find(|(n, _)| n.ip == edge.b_ip).map(|(_, p)| *p) else { continue };
                        // Dense overview LOD: don't even allocate curve geometry for edges
                        // that would be hidden. Selecting a node brings all its incident
                        // edges into the rendered subset deterministically.
                        if count > 32 && ui_state.zoom < 0.58 {
                            let self_incident = edge.involves(self_ip.as_deref().unwrap_or(""));
                            let problem = health.edge_severity(&edge.a_ip, &edge.b_ip).is_some_and(|severity| severity != HealthSeverity::Info);
                            let selected_incident = match &ui_state.selection {
                                Some(TopologySelection::Node(ip)) => edge.involves(ip),
                                Some(TopologySelection::Edge(a, b)) => (&edge.a_ip == a && &edge.b_ip == b) || (&edge.a_ip == b && &edge.b_ip == a),
                                _ => false,
                            };
                            if !self_incident && !problem && !selected_incident { continue; }
                        }
                        let points = if edge.state.is_relay() || edge.state == TopologyEdgeState::Switching {
                            let chord = (b_pos - a_pos).normalized();
                            let perp = Vec2::new(-chord.y, chord.x);
                            let fan = (((index % 7) as f32) - 3.0) * 3.0;
                            let waypoint = hub_screen + perp * (fan * ui_state.zoom.min(1.4));
                            catmull_rom(&[a_pos, waypoint, b_pos], 14)
                        } else {
                            let mid = a_pos + (b_pos - a_pos) * 0.5;
                            let outward = mid - hub_screen;
                            let dist = outward.length();
                            let direction = if dist > 4.0 { outward / dist } else {
                                let chord = (b_pos - a_pos).normalized();
                                Vec2::new(-chord.y, chord.x)
                            };
                            let bend = ((a_pos.distance(b_pos)) * 0.16).clamp(22.0, 92.0) * ui_state.zoom.min(1.6);
                            quadratic_points(a_pos, mid + direction * bend, b_pos, 24)
                        };
                        let (lengths, total) = polyline_lengths(&points);
                        draws.push(EdgeDraw { a: edge.a_ip.clone(), b: edge.b_ip.clone(), points, lengths, total, color: topology_state_color(edge.state), state: edge.state });
                    }
                    if let Some(p) = pointer {
                        if hovered_node.is_none() && !hovered_hub {
                            let mut best = 11.0_f32;
                            for draw in &draws {
                                let d = distance_to_polyline(p, &draw.points);
                                if d < best { best = d; hovered_edge = Some((draw.a.clone(), draw.b.clone())); }
                            }
                        }
                    }
                    if canvas_response.clicked() {
                        if let Some(node) = &hovered_node {
                            ui_state.selection = Some(TopologySelection::Node(node.clone()));
                        } else if hovered_hub {
                            ui_state.selection = Some(TopologySelection::Hub);
                        } else if let Some((a, b)) = &hovered_edge {
                            ui_state.selection = Some(TopologySelection::Edge(a.clone(), b.clone()));
                        } else {
                            ui_state.selection = None;
                        }
                    }
                    if canvas_response.double_clicked() { ui_state.auto_fit = true; }
                    if canvas_response.dragged() { ui_state.pan += canvas_response.drag_delta(); ui_state.auto_fit = false; }
                    if canvas_response.hovered() {
                        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
                        if scroll.abs() > 0.01 {
                            let old = ui_state.zoom;
                            let new = (old * (1.0 + scroll * 0.0015)).clamp(0.12, 2.4);
                            if let Some(p) = pointer {
                                let rel = p - hub_screen;
                                ui_state.pan += rel - rel * (new / old);
                            }
                            ui_state.zoom = new;
                            ui_state.auto_fit = false;
                        }
                    }
                    if hovered_node.is_some() || hovered_edge.is_some() || hovered_hub {
                        ctx.set_cursor_icon(if canvas_response.dragged() { CursorIcon::Grabbing } else { CursorIcon::PointingHand });
                    } else if canvas_response.dragged() { ctx.set_cursor_icon(CursorIcon::Grabbing); }
                    let focus_node: Option<String> = match &ui_state.selection {
                        Some(TopologySelection::Node(ip)) => Some(ip.clone()),
                        _ => hovered_node.clone(),
                    };
                    let focus_edge: Option<(String, String)> = if focus_node.is_some() { None } else if let Some(e) = &hovered_edge { Some(e.clone()) } else if let Some(TopologySelection::Edge(a, b)) = &ui_state.selection { Some((a.clone(), b.clone())) } else { None };
                    let focus_node_ref = focus_node.as_deref();
                    let time = ctx.input(|i| i.time) as f32;
                    let painter = ui.painter_at(graph);
                    let animated_edge_count = draws.iter().filter(|d| matches!(d.state, TopologyEdgeState::P2p | TopologyEdgeState::Relay)).count();
                    for draw in &draws {
                        let incident_node = focus_node_ref.is_none_or(|ip| draw.a == ip || draw.b == ip);
                        let incident_edge = focus_edge.as_ref().is_none_or(|(a, b)| (&draw.a == a && &draw.b == b) || (&draw.a == b && &draw.b == a));
                        let self_incident_for_lod = draw.a == self_ip.as_deref().unwrap_or("") || draw.b == self_ip.as_deref().unwrap_or("");
                        let dense_lod = count > 32 && ui_state.zoom < 0.58;
                        let problem_edge = health.edge_severity(&draw.a, &draw.b).is_some_and(|severity| severity != HealthSeverity::Info);
                        if dense_lod && !self_incident_for_lod && !problem_edge && !((focus_node.is_some() || focus_edge.is_some()) && incident_node && incident_edge) { continue; }
                        let focused = (focus_node.is_some() || focus_edge.is_some()) && incident_node && incident_edge;
                        let dimmed = (focus_node.is_some() || focus_edge.is_some()) && !focused;
                        let mut alpha = topology_state_alpha(draw.state);
                        if dimmed { alpha *= 0.18; }
                        if !live_visual { alpha *= 0.45; }
                        let color = with_alpha(draw.color, alpha);
                        let width: f32 = match draw.state { TopologyEdgeState::P2p | TopologyEdgeState::Relay => 2.0, TopologyEdgeState::Switching => 1.7, _ => 1.4 };
                        let width = if focused { width + 0.8 } else { width };
                        let pattern = match draw.state { TopologyEdgeState::P2p => "solid", TopologyEdgeState::Relay | TopologyEdgeState::Switching => "dashed", _ => "dotted" };
                        if focused { stroke_pattern(&painter, &draw.points, Stroke::new(width + 5.0, with_alpha(draw.color, 0.11)), pattern); }
                        stroke_pattern(&painter, &draw.points, Stroke::new(width, color), pattern);
                        if let Some(severity) = health.edge_severity(&draw.a, &draw.b) {
                            if severity != HealthSeverity::Info && draw.total > 1.0 {
                                let badge_pos = point_at_distance(&draw.points, &draw.lengths, draw.total * 0.5);
                                painter.circle_filled(badge_pos, 9.5, SURFACE_INPUT);
                                paint_roster_severity(&painter, badge_pos, 15.0, roster_health_severity(severity), SURFACE_INPUT);
                            }
                        }
                        if !live_visual || !ui_state.animate || draw.total <= 1.0 { continue; }
                        let self_incident = draw.a == self_ip.as_deref().unwrap_or("") || draw.b == self_ip.as_deref().unwrap_or("");
                        let ambient_allowed = animated_edge_count <= 16 || self_incident;
                        if !ambient_allowed { continue; }
                        let period = match draw.state { TopologyEdgeState::P2p => 2.8, TopologyEdgeState::Relay => 4.2, TopologyEdgeState::Switching => 3.8, TopologyEdgeState::DirectUnconfirmed => 4.8, TopologyEdgeState::RelayUnconfirmed => 5.4, TopologyEdgeState::Unknown => continue };
                        let offset = ((draw.a.parse::<u32>().unwrap_or(0).wrapping_add(draw.b.parse::<u32>().unwrap_or(0))) % 17) as f32 / 17.0;
                        let strength = if focused { 1.0 } else if focus_node.is_some() || focus_edge.is_some() { 0.22 } else if animated_edge_count > 16 && !self_incident { 0.0 } else { 0.72 };
                        if strength <= 0.0 { continue; }
                        let radius = if draw.state == TopologyEdgeState::P2p { 2.6 } else { 2.1 };
                        let paths: &[f32] = if draw.state == TopologyEdgeState::P2p { &[0.0, 0.5] } else { &[0.0] };
                        for (pi, base) in paths.iter().enumerate() {
                            let phase = (time / period + offset + base).fract();
                            let t = if pi == 1 { 1.0 - phase } else { phase };
                            let pos = point_at_distance(&draw.points, &draw.lengths, draw.total * t);
                            painter.circle_filled(pos, radius * 2.8, with_alpha(draw.color, 0.10 * strength));
                            painter.circle_filled(pos, radius, with_alpha(draw.color, 0.95 * strength));
                        }
                    }
                    let hub_hot = matches!(&ui_state.selection, Some(TopologySelection::Hub)) || hovered_hub;
                    if hub_hot {
                        painter.circle_filled(hub_screen, hub_radius + 10.0, with_alpha(ACCENT_TEXT, 0.10));
                        painter.circle_stroke(hub_screen, hub_radius + 4.0, Stroke::new(1.6_f32, with_alpha(ACCENT_TEXT, 0.95)));
                    }
                    painter.circle_filled(hub_screen, hub_radius + 7.0, with_alpha(ACCENT_TEXT, 0.06));
                    painter.circle_filled(hub_screen, hub_radius, SURFACE_RAISED);
                    painter.circle_stroke(hub_screen, hub_radius, Stroke::new(1.2_f32, BORDER_CONTROL));
                    let bolt_scale = hub_radius / 24.0;
                    let bolt: Vec<Pos2> = [(1.0_f32, -11.0_f32), (-7.0, 2.0), (-1.0, 2.0), (-2.0, 11.0), (8.0, -3.0), (2.0, -3.0)].iter().map(|(x, y)| hub_screen + Vec2::new(x * bolt_scale, y * bolt_scale)).collect();
                    let mut outline = bolt.clone(); outline.push(bolt[0]); painter.add(Shape::line(outline, Stroke::new(1.7_f32, ACCENT_TEXT)));
                    let hub_label = live_snapshot.as_ref().and_then(|s| s.hub_name.clone()).unwrap_or_else(|| "Хаб".into());
                    let hub_label = topo_truncate(&hub_label, 20);
                    let name_galley = painter.layout_no_wrap(hub_label, semibold_font(12.0), TEXT_SECONDARY);
                    let role_galley = painter.layout_no_wrap("relay-узел".to_string(), regular_font(10.0), TEXT_MUTED);
                    let badge_w = name_galley.size().x.max(role_galley.size().x) + 18.0;
                    let badge_below = Rect::from_center_size(hub_screen + Vec2::new(0.0, hub_radius + 18.0), Vec2::new(badge_w, 36.0));
                    let badge_above = Rect::from_center_size(hub_screen - Vec2::new(0.0, hub_radius + 18.0), Vec2::new(badge_w, 36.0));
                    let badge_conflicts = |rect: Rect| node_positions.iter().any(|(node, pos)| {
                        let is_self = self_ip.as_deref() == Some(node.ip.as_str());
                        let r = (if is_self { 24.0 } else { 20.0 }) * zoom_clamped;
                        let circle = Rect::from_center_size(*pos, Vec2::splat(r * 2.0 + 10.0));
                        let label = Rect::from_center_size(*pos + Vec2::new(0.0, r + 16.0), Vec2::new(120.0, 22.0));
                        rect.intersects(circle) || rect.intersects(label)
                    });
                    let badge_rect = if small_layout || !badge_conflicts(badge_below) {
                        Some(badge_below)
                    } else if !badge_conflicts(badge_above) {
                        Some(badge_above)
                    } else {
                        None
                    };
                    if let Some(badge) = badge_rect {
                        painter.rect_filled(badge, CornerRadius::same(RADIUS_SMALL), SURFACE_INPUT);
                        painter.rect_stroke(badge, CornerRadius::same(RADIUS_SMALL), Stroke::new(1.0_f32, with_alpha(HAIRLINE, 0.9)), StrokeKind::Inside);
                        let name_pos = Pos2::new(badge.center().x - name_galley.size().x * 0.5, badge.top() + 10.5 - name_galley.size().y * 0.5);
                        painter.galley(name_pos, name_galley, TEXT_SECONDARY);
                        let role_pos = Pos2::new(badge.center().x - role_galley.size().x * 0.5, badge.top() + 25.0 - role_galley.size().y * 0.5);
                        painter.galley(role_pos, role_galley, TEXT_MUTED);
                    }
                    for (node, pos) in &node_positions {
                        let is_self = self_ip.as_deref() == Some(node.ip.as_str());
                        let selected = matches!(&ui_state.selection, Some(TopologySelection::Node(ip)) if ip == &node.ip) || hovered_node.as_deref() == Some(node.ip.as_str());
                        let radius = (if is_self { 24.0 } else { 20.0 }) * zoom_clamped;
                        let dim = (focus_node.is_some() && focus_node.as_deref() != Some(node.ip.as_str())) || (focus_edge.is_some() && !draws.iter().any(|d| (d.a == node.ip || d.b == node.ip) && focus_edge.as_ref().is_some_and(|(a, b)| (&d.a == a && &d.b == b) || (&d.a == b && &d.b == a))));
                        let node_alpha = if dim { 0.42 } else { 1.0 } * if live_visual { 1.0 } else { 0.55 };
                        if selected {
                            painter.circle_filled(*pos, radius + 10.0, with_alpha(ACCENT_TEXT, 0.10));
                            painter.circle_stroke(*pos, radius + 4.5, Stroke::new(1.6_f32, with_alpha(ACCENT_TEXT, 0.95)));
                        }
                        painter.circle_filled(*pos, radius, with_alpha(if is_self { ACCENT } else { SURFACE_HOVER }, node_alpha));
                        if !is_self { painter.circle_stroke(*pos, radius, Stroke::new(1.0_f32, with_alpha(BORDER_CONTROL, 0.65 * node_alpha))); }
                        if radius >= 9.0 { painter.text(*pos, Align2::CENTER_CENTER, topo_initials(&node.name), semibold_font(if is_self { 13.0 } else { 11.8 }), with_alpha(Color32::WHITE, node_alpha)); }
                        if let Some(severity) = health.node_severity(&node.ip) {
                            if severity != HealthSeverity::Info {
                                let badge_pos = *pos + Vec2::new(-radius * 0.74, -radius * 0.74);
                                painter.circle_filled(badge_pos, 9.5, SURFACE_INPUT);
                                paint_roster_severity(&painter, badge_pos, 14.0, roster_health_severity(severity), SURFACE_INPUT);
                            }
                        }
                        let dot = *pos + Vec2::new(radius * 0.74, radius * 0.74);
                        painter.circle_filled(dot, 4.8, SURFACE_INPUT);
                        painter.circle_filled(dot, 3.2, with_alpha(if node.telemetry { SUCCESS } else { TOPO_UNKNOWN }, node_alpha));
                        let show_label = (count <= 40 && ui_state.zoom >= 0.58) || selected || (is_self && ui_state.zoom >= 0.42);
                        if show_label {
                            let mut label = topo_truncate(&node.name, if count <= 12 { 22 } else { 14 });
                            if is_self { label.push_str(" · вы"); }
                            painter.text(*pos + Vec2::new(0.0, radius + 16.0), Align2::CENTER_CENTER, label, if is_self { semibold_font(12.5) } else { regular_font(12.5) }, with_alpha(if is_self { TEXT_PRIMARY } else { TEXT_SECONDARY }, node_alpha));
                        }
                    }
                    if fallback {
                        let message = "Только ваши соединения · хаб не поддерживает полную телеметрию";
                        let galley = painter.layout_no_wrap(message.to_string(), regular_font(10.5), TOPO_PENDING);
                        let banner = Rect::from_min_size(graph.left_top() + Vec2::new(12.0, 12.0), Vec2::new(galley.size().x + 16.0, 22.0));
                        painter.rect_filled(banner, CornerRadius::same(RADIUS_SMALL), SURFACE_RAISED);
                        painter.rect_stroke(banner, CornerRadius::same(RADIUS_SMALL), Stroke::new(1.0_f32, HAIRLINE), StrokeKind::Inside);
                        painter.galley(Pos2::new(banner.left() + 8.0, banner.center().y - galley.size().y * 0.5), galley, TOPO_PENDING);
                    }
                    if !live_visual {
                        painter.rect_filled(graph, CornerRadius::same(RADIUS_LARGE), Color32::from_black_alpha(135));
                        let message = if connected { "Связь потеряна · данные могут быть устаревшими" } else { "Комната отключена · показаны последние полученные данные" };
                        painter.text(graph.center(), Align2::CENTER_CENTER, message, semibold_font(14.0), TOPO_PENDING);
                    }

                    let detail: Option<TopologySelection> = if let Some(ip) = &hovered_node {
                        Some(TopologySelection::Node(ip.clone()))
                    } else if let Some((a, b)) = &hovered_edge {
                        Some(TopologySelection::Edge(a.clone(), b.clone()))
                    } else if hovered_hub {
                        Some(TopologySelection::Hub)
                    } else {
                        ui_state.selection.clone()
                    };
                    let content_left = inspector.left() + 16.0;
                    let content_right = inspector.right() - 16.0;
                    let content_top = inspector.top() + 14.0;
                    let content_bottom = inspector.bottom() - 12.0;
                    let lead_w = 198.0_f32;
                    let sep_x = content_left + lead_w + 10.0;
                    let detail_left = sep_x + 14.0;
                    let tcp_node: Option<String> = match &detail {
                        Some(TopologySelection::Node(ip)) if connected && snapshot.node(ip).is_some() && self_ip.as_deref() != Some(ip.as_str()) => Some(ip.clone()),
                        _ => None,
                    };
                    let side_x = content_right - 250.0;
                    let detail_right = if tcp_node.is_some() { side_x - 12.0 } else { content_right };
                    let detail_w = (detail_right - detail_left).max(60.0);
                    let ipaint = ui.painter_at(inspector);
                    ipaint.line_segment([Pos2::new(sep_x, inspector.top() + 12.0), Pos2::new(sep_x, inspector.bottom() - 12.0)], Stroke::new(1.0_f32, with_alpha(HAIRLINE, 0.75)));
                    if tcp_node.is_some() {
                        ipaint.line_segment([Pos2::new(side_x - 12.0, inspector.top() + 12.0), Pos2::new(side_x - 12.0, inspector.bottom() - 12.0)], Stroke::new(1.0_f32, with_alpha(HAIRLINE, 0.75)));
                    }
                    let lead_paint = ui.painter_at(Rect::from_min_max(Pos2::new(content_left, content_top), Pos2::new(sep_x - 4.0, content_bottom)));
                    lead_paint.text(Pos2::new(content_left, content_top + 5.0), Align2::LEFT_CENTER, "ИНСПЕКТОР", mono_medium_font(9.5), TEXT_MUTED);
                    let name_of = |ip: &str| snapshot.node(ip).map(|n| n.name.clone()).unwrap_or_else(|| ip.to_string());
                    match detail.clone() {
                        Some(TopologySelection::Node(ip)) => {
                            let node = snapshot.node(&ip);
                            let is_self = self_ip.as_deref() == Some(ip.as_str());
                            let name = name_of(&ip);
                            let name_fit = roster_fit_text(ui, &name, semibold_font(16.0), sep_x - 4.0 - content_left);
                            lead_paint.text(Pos2::new(content_left, content_top + 24.0), Align2::LEFT_CENTER, "Узел", regular_font(11.0), TEXT_SECONDARY);
                            lead_paint.text(Pos2::new(content_left, content_top + 44.0), Align2::LEFT_CENTER, name_fit, semibold_font(16.0), TEXT_PRIMARY);
                            let incident: Vec<&TopologyEdge> = snapshot.edges.iter().filter(|e| e.involves(&ip)).collect();
                            let p2p = incident.iter().filter(|e| e.state == TopologyEdgeState::P2p).count();
                            let relay = incident.iter().filter(|e| e.state == TopologyEdgeState::Relay).count();
                            let pending = incident.len().saturating_sub(p2p + relay);
                            let (tag_text, tag_fg, tag_bg) = if is_self {
                                ("это вы".to_string(), ACCENT_TEXT, with_alpha(ACCENT, 0.26))
                            } else if p2p > 0 {
                                ("P2P".to_string(), SUCCESS, with_alpha(SUCCESS, 0.12))
                            } else if relay > 0 {
                                ("relay".to_string(), TOPO_RELAY, with_alpha(TOPO_RELAY, 0.15))
                            } else if incident.is_empty() {
                                ("без связей".to_string(), TEXT_SECONDARY, with_alpha(TOPO_UNKNOWN, 0.26))
                            } else {
                                ("не подтверждён".to_string(), TOPO_PENDING, with_alpha(TOPO_PENDING, 0.14))
                            };
                            paint_topo_tag(&lead_paint, Pos2::new(content_left, content_top + 61.0), &tag_text, tag_fg, tag_bg);
                            let ip_fit = roster_fit_text(ui, &ip, mono_font(10.5), sep_x - 4.0 - content_left);
                            lead_paint.text(Pos2::new(content_left, content_bottom - 6.0), Align2::LEFT_CENTER, ip_fit, mono_font(10.5), TEXT_MUTED);
                            let dpaint = ui.painter_at(Rect::from_min_max(Pos2::new(detail_left, content_top), Pos2::new(detail_right, content_bottom)));
                            let col_w = (detail_w - 16.0) * 0.5;
                            let report_value = match node {
                                Some(n) if !n.telemetry => "старый клиент".to_string(),
                                Some(n) if n.report_age_ms.is_none() => "ещё не получен".to_string(),
                                Some(n) => format!("{:.1} с назад", n.report_age_ms.unwrap_or(0) as f32 / 1000.0),
                                None => "узел покинул комнату".to_string(),
                            };
                            let report_color = match node { Some(n) if n.telemetry && n.report_age_ms.is_some() => TEXT_PRIMARY, _ => TEXT_SECONDARY };
                            paint_topo_fact(ui, &dpaint, detail_left, content_top, col_w, "Отчёт", &report_value, report_color);
                            let route_value = if incident.is_empty() { "нет связей".to_string() } else if pending > 0 { format!("P2P {p2p} · relay {relay} · без подтв. {pending}") } else { format!("P2P {p2p} · relay {relay}") };
                            paint_topo_fact(ui, &dpaint, detail_left + col_w + 16.0, content_top, col_w, "Маршруты по связям", &route_value, TEXT_PRIMARY);
                            let mut samples = Vec::new();
                            let mut jitters = Vec::new();
                            for edge in &incident {
                                if !edge.state.is_confirmed() { continue; }
                                for sample in [&edge.a_to_b, &edge.b_to_a].into_iter().flatten() {
                                    if let Some(v) = sample.latency_ms { samples.push(v); }
                                    if let Some(v) = sample.jitter_ms { jitters.push(v); }
                                }
                            }
                            let rtt_value = if let (Some(min), Some(max)) = (samples.iter().min(), samples.iter().max()) {
                                if min == max { format!("{} мс", rtt_text(*min)) } else { format!("{}–{} мс", rtt_text(*min), rtt_text(*max)) }
                            } else { "—".to_string() };
                            let jitter_value = jitters.iter().copied().max().map(|v| format!("до {} мс", rtt_text(v))).unwrap_or_else(|| "—".to_string());
                            paint_topo_fact(ui, &dpaint, detail_left, content_top + 42.0, col_w, "RTT подтверждённых связей", &rtt_value, TEXT_PRIMARY);
                            paint_topo_fact(ui, &dpaint, detail_left + col_w + 16.0, content_top + 42.0, col_w, "Jitter", &jitter_value, TEXT_PRIMARY);
                            let related: Vec<&Finding> = health.findings.iter().filter(|f| f.target_node_ips().iter().any(|c| c == &ip)).collect();
                            paint_topo_related(ui, &dpaint, detail_left, content_top + 84.0, detail_w, content_bottom - 16.0, &related, "Наблюдений по этому узлу нет");
                            let foot = if is_self { "Это ваш клиент · активные проверки выполняются на выбранном участнике" } else { "Данные самоотчёта клиентов RadRust · P2P подтверждается с обеих сторон" };
                            let foot_fit = roster_fit_text(ui, foot, regular_font(9.5), detail_w);
                            dpaint.text(Pos2::new(detail_left, content_bottom - 6.0), Align2::LEFT_CENTER, foot_fit, regular_font(9.5), TEXT_MUTED);
                        }
                        Some(TopologySelection::Edge(a, b)) => {
                            let state = snapshot.edge(&a, &b).map(|e| e.state).unwrap_or(TopologyEdgeState::Unknown);
                            let title = format!("{} ↔ {}", name_of(&a), name_of(&b));
                            let title_fit = roster_fit_text(ui, &title, semibold_font(16.0), sep_x - 4.0 - content_left);
                            lead_paint.text(Pos2::new(content_left, content_top + 24.0), Align2::LEFT_CENTER, "Ребро", regular_font(11.0), TEXT_SECONDARY);
                            lead_paint.text(Pos2::new(content_left, content_top + 44.0), Align2::LEFT_CENTER, title_fit, semibold_font(16.0), TEXT_PRIMARY);
                            let (tag_text, tag_fg) = edge_tag_info(state);
                            paint_topo_tag(&lead_paint, Pos2::new(content_left, content_top + 61.0), tag_text, tag_fg, with_alpha(tag_fg, 0.14));
                            let ip_line = format!("{a} ↔ {b}");
                            let ip_fit = roster_fit_text(ui, &ip_line, mono_font(10.0), sep_x - 4.0 - content_left);
                            lead_paint.text(Pos2::new(content_left, content_bottom - 6.0), Align2::LEFT_CENTER, ip_fit, mono_font(10.0), TEXT_MUTED);
                            let dpaint = ui.painter_at(Rect::from_min_max(Pos2::new(detail_left, content_top), Pos2::new(detail_right, content_bottom)));
                            let col_w = (detail_w - 16.0) * 0.5;
                            let edge_opt = snapshot.edge(&a, &b);
                            let paint_side = |x: f32, from: &str, to: &str, sample: Option<&TopologyEdgeSample>| {
                                let pair = format!("{} → {}", topo_truncate(&name_of(from), 22), topo_truncate(&name_of(to), 22));
                                let fit = roster_fit_text(ui, &pair, regular_font(10.0), col_w);
                                dpaint.text(Pos2::new(x, content_top), Align2::LEFT_TOP, fit, regular_font(10.0), TEXT_MUTED);
                                match sample {
                                    Some(s) => {
                                        let route = if s.route == TopologyRoute::Direct { "P2P" } else { "relay" };
                                        let v1 = format!("{route} · RTT {} · jitter {}", sample_ms(s.latency_ms), sample_ms(s.jitter_ms));
                                        let fit1 = roster_fit_text(ui, &v1, medium_font(12.0), col_w);
                                        dpaint.text(Pos2::new(x, content_top + 15.0), Align2::LEFT_TOP, fit1, medium_font(12.0), TEXT_PRIMARY);
                                        dpaint.text(Pos2::new(x, content_top + 32.0), Align2::LEFT_TOP, format!("отчёт {:.1} с назад", s.report_age_ms as f32 / 1000.0), regular_font(10.0), TEXT_MUTED);
                                    }
                                    None => { dpaint.text(Pos2::new(x, content_top + 15.0), Align2::LEFT_TOP, "нет свежих данных", regular_font(11.5), TEXT_SECONDARY); }
                                }
                            };
                            let (a2b, b2a) = match edge_opt { Some(e) => (e.a_to_b.as_ref(), e.b_to_a.as_ref()), None => (None, None) };
                            paint_side(detail_left, &a, &b, a2b);
                            paint_side(detail_left + col_w + 16.0, &b, &a, b2a);
                            dpaint.text(Pos2::new(detail_left, content_top + 56.0), Align2::LEFT_TOP, "Состояние", regular_font(10.0), TEXT_MUTED);
                            let st_color = if state == TopologyEdgeState::Unknown { TEXT_SECONDARY } else { topology_state_color(state) };
                            let st_fit = roster_fit_text(ui, topology_state_label(state), medium_font(12.0), detail_w);
                            dpaint.text(Pos2::new(detail_left, content_top + 71.0), Align2::LEFT_TOP, st_fit, medium_font(12.0), st_color);
                            let related: Vec<&Finding> = health.findings.iter().filter(|f| f.edge.as_ref().is_some_and(|(x, y)| (x == &a && y == &b) || (x == &b && y == &a))).collect();
                            paint_topo_related(ui, &dpaint, detail_left, content_top + 92.0, detail_w, content_bottom - 16.0, &related, "Связанных наблюдений нет");
                            let foot = "P2P подтверждается только обоими свежими отчётами · relay RTT включает оба плеча до хаба";
                            let foot_fit = roster_fit_text(ui, foot, regular_font(9.5), detail_w);
                            dpaint.text(Pos2::new(detail_left, content_bottom - 6.0), Align2::LEFT_CENTER, foot_fit, regular_font(9.5), TEXT_MUTED);
                        }
                        Some(TopologySelection::Hub) => {
                            let hub_label = live_snapshot.as_ref().and_then(|s| s.hub_name.clone()).unwrap_or_else(|| "Хаб".into());
                            let hub_fit = roster_fit_text(ui, &topo_truncate(&hub_label, 24), semibold_font(16.0), sep_x - 4.0 - content_left);
                            lead_paint.text(Pos2::new(content_left, content_top + 24.0), Align2::LEFT_CENTER, "Хаб", regular_font(11.0), TEXT_SECONDARY);
                            lead_paint.text(Pos2::new(content_left, content_top + 44.0), Align2::LEFT_CENTER, hub_fit, semibold_font(16.0), TEXT_PRIMARY);
                            paint_topo_tag(&lead_paint, Pos2::new(content_left, content_top + 61.0), "relay-узел", TOPO_RELAY, with_alpha(TOPO_RELAY, 0.15));
                            let role_fit = roster_fit_text(ui, "точка relay и сигналинга", regular_font(10.0), sep_x - 4.0 - content_left);
                            lead_paint.text(Pos2::new(content_left, content_bottom - 6.0), Align2::LEFT_CENTER, role_fit, regular_font(10.0), TEXT_MUTED);
                            let dpaint = ui.painter_at(Rect::from_min_max(Pos2::new(detail_left, content_top), Pos2::new(detail_right, content_bottom)));
                            let col_w = (detail_w - 16.0) * 0.5;
                            let c = snapshot.counts();
                            let peer_count = c.nodes.saturating_sub(1);
                            paint_topo_fact(ui, &dpaint, detail_left, content_top, col_w, "Участники", &format!("{peer_count} {}", peers_word(peer_count)), TEXT_PRIMARY);
                            paint_topo_fact(ui, &dpaint, detail_left + col_w + 16.0, content_top, col_w, "Relay-связей", &c.relay.to_string(), TEXT_PRIMARY);
                            paint_topo_fact(ui, &dpaint, detail_left, content_top + 42.0, col_w, "P2P-связей", &c.p2p.to_string(), TEXT_PRIMARY);
                            paint_topo_fact(ui, &dpaint, detail_left + col_w + 16.0, content_top + 42.0, col_w, "Ревизия снимка", &snapshot.revision.to_string(), TEXT_PRIMARY);
                            dpaint.text(Pos2::new(detail_left, content_top + 84.0), Align2::LEFT_TOP, "ПРИМЕЧАНИЕ", mono_medium_font(9.0), TEXT_MUTED);
                            let note = "Хаб передаёт relay-трафик и сигналинг между участниками. Прямые P2P-соединения идут мимо него и подтверждаются только отчётами обоих клиентов.";
                            let _ = topo_wrapped(&dpaint, Pos2::new(detail_left, content_top + 101.0), note, regular_font(10.5), TEXT_SECONDARY, detail_w);
                        }
                        None => {
                            lead_paint.text(Pos2::new(content_left, content_top + 24.0), Align2::LEFT_CENTER, "—", regular_font(11.0), TEXT_MUTED);
                            lead_paint.text(Pos2::new(content_left, content_top + 44.0), Align2::LEFT_CENTER, "Ничего не выбрано", semibold_font(16.0), TEXT_SECONDARY);
                            let dpaint = ui.painter_at(Rect::from_min_max(Pos2::new(detail_left, content_top), Pos2::new(detail_right, content_bottom)));
                            let col_w = (detail_w - 16.0) * 0.5;
                            let c = snapshot.counts();
                            let peer_count = c.nodes.saturating_sub(1);
                            paint_topo_fact(ui, &dpaint, detail_left, content_top, col_w, "Участники", &format!("{peer_count} {}", peers_word(peer_count)), TEXT_PRIMARY);
                            let edge_total = c.total_edges();
                            paint_topo_fact(ui, &dpaint, detail_left + col_w + 16.0, content_top, col_w, "Связи", &format!("{edge_total} {}", topo_edges_word(edge_total)), TEXT_PRIMARY);
                            paint_topo_fact(ui, &dpaint, detail_left, content_top + 42.0, col_w, "P2P", &c.p2p.to_string(), if c.p2p > 0 { SUCCESS } else { TEXT_PRIMARY });
                            paint_topo_fact(ui, &dpaint, detail_left + col_w + 16.0, content_top + 42.0, col_w, "Relay", &c.relay.to_string(), if c.relay > 0 { TOPO_RELAY } else { TEXT_PRIMARY });
                            let mut extras = Vec::new();
                            if c.switching > 0 { extras.push(format!("{} переключается", c.switching)); }
                            if c.unconfirmed > 0 { extras.push(format!("{} без подтверждения", c.unconfirmed)); }
                            if c.unknown > 0 { extras.push(format!("{} без данных", c.unknown)); }
                            let median = snapshot.median_confirmed_rtt_ms().map(|ms| format!("{} мс", rtt_text(ms))).unwrap_or_else(|| "—".into());
                            let stats = format!("Медиана RTT подтверждённых связей: {median}{}", if extras.is_empty() { String::new() } else { format!(" · {}", extras.join(" · ")) });
                            let stats_fit = roster_fit_text(ui, &stats, regular_font(11.5), detail_w);
                            dpaint.text(Pos2::new(detail_left, content_top + 84.0), Align2::LEFT_TOP, stats_fit, regular_font(11.5), TEXT_SECONDARY);
                            let hint = if fallback { "Обновите хаб для графа всей комнаты. Показаны только ваши маршруты." } else { "Наведите или нажмите узел, ребро или хаб · колесо — масштаб · перетаскивание — сдвиг · двойной клик — поместить" };
                            let hint_fit = roster_fit_text(ui, hint, regular_font(10.5), detail_w);
                            dpaint.text(Pos2::new(detail_left, content_top + 110.0), Align2::LEFT_TOP, hint_fit, regular_font(10.5), TEXT_MUTED);
                        }
                    }
                    if let Some(ip) = tcp_node {
                        let side_rect = Rect::from_min_max(Pos2::new(side_x, content_top), Pos2::new(content_right, content_bottom));
                        let spaint = ui.painter_at(side_rect);
                        spaint.text(Pos2::new(side_x, content_top + 6.0), Align2::LEFT_CENTER, "TCP-порт", regular_font(11.5), TEXT_SECONDARY);
                        let input_rect = Rect::from_min_size(Pos2::new(side_x, content_top + 18.0), Vec2::new(86.0, 32.0));
                        let check_rect = Rect::from_min_size(Pos2::new(side_x + 94.0, content_top + 18.0), Vec2::new(104.0, 32.0));
                        let before = ui_state.port_input.clone();
                        let port_response = ui.scope_builder(egui::UiBuilder::new().max_rect(input_rect), |ui| {
                            roster_text_input(ui, &mut ui_state.port_input, "25565", true, 12.0, 5)
                        }).inner;
                        let mut port_changed = port_response.changed() || ui_state.port_input != before;
                        if !ui_state.port_input.is_empty() && !ui_state.port_input.chars().all(|c| c.is_ascii_digit()) {
                            ui_state.port_input.retain(|c| c.is_ascii_digit());
                            port_changed = true;
                        }
                        let _ = port_response.on_hover_text("Один TCP-порт на выбранном клиенте (1–65535). Например 25565 для Minecraft Java. UDP-порты так не проверяются.");
                        if port_changed {
                            ui_state.port = None;
                            ui_state.port_error = parse_tcp_port_input(&ui_state.port_input).err().map(str::to_string);
                        }
                        if topo_pill_button(ui, check_rect, Id::new("topo_port_go"), "Проверить", true) {
                            let parsed_port = parse_tcp_port_input(&ui_state.port_input);
                            ui_state.port_error = parsed_port.err().map(str::to_string);
                            if let Ok(port) = parsed_port {
                                let node = snapshot.node(&ip);
                                let request_id = u64::from_le_bytes(radrust::util::random_bytes::<8>()).max(1);
                                let room_live = live_snapshot.as_ref();
                                let health_supported = room_live.is_some_and(|live| live.health_supported);
                                let (listener, listener_done) = if health_supported { (None, false) } else { (Some(PortListenerState::Unknown), true) };
                                if health_supported {
                                    self.backend.send(BackendCmd::CheckPort { id: room_id.clone(), peer_ip: ip.clone(), port, request_id });
                                }
                                let local_tun = room_live.is_some_and(|live| live.tun.ready);
                                let remote_tun = node.and_then(|n| n.wintun_ready);
                                let (tcp, tcp_rx) = if !connected {
                                    (Some(TcpProbeOutcome::NotRun("Комната не подключена; активная TCP-проверка не выполнялась.".into())), None)
                                } else if !local_tun {
                                    (Some(TcpProbeOutcome::NotRun("Локальный Wintun не активен: нужны права администратора и подключение комнаты с туннелем.".into())), None)
                                } else if remote_tun != Some(true) {
                                    (Some(TcpProbeOutcome::NotRun(if node.is_some_and(|n| n.telemetry) { "Удалённый клиент сообщает, что Wintun не активен (control-only, нет прав или адаптер занят); реальный TCP через туннель не проверялся.".into() } else { "Удалённый клиент старой версии не сообщает готовность Wintun; реальный TCP через туннель не проверялся.".into() })), None)
                                } else {
                                    (None, Some(spawn_tcp_probe(ip.clone(), port)))
                                };
                                ui_state.port = Some(PortProbeUi { peer_ip: ip.clone(), port, request_id, started: Instant::now(), listener, listener_done, tcp, tcp_rx });
                                ctx.request_repaint();
                            } else {
                                ui_state.port = None;
                            }
                        }
                        let res_rect = Rect::from_min_max(Pos2::new(side_x, content_top + 58.0), Pos2::new(content_right, content_bottom - 38.0));
                        let rp = ui.painter_at(res_rect);
                        let mut ry = res_rect.top();
                        if let Some(message) = ui_state.port_error.clone() {
                            ry += topo_wrapped(&rp, Pos2::new(side_x, ry), &message, regular_font(10.8), DANGER, 250.0) + 5.0;
                        }
                        if let Some(probe) = ui_state.port.as_ref().filter(|p| p.peer_ip == ip) {
                            if probe.listener_done && probe.tcp.is_some() {
                                let not_run = TcpProbeOutcome::NotRun(String::new());
                                let tcp = probe.tcp.as_ref().unwrap_or(&not_run);
                                let (status, color) = if port_positive(probe.listener, tcp) {
                                    (format!("TCP {} доступен: {}; TCP-handshake через RadRust прошёл.", probe.port, listener_label(probe.listener)), SUCCESS)
                                } else if let TcpProbeOutcome::NotRun(reason) = tcp {
                                    (format!("TCP {}: {reason}", probe.port), TEXT_SECONDARY)
                                } else {
                                    let detail = match tcp {
                                        TcpProbeOutcome::Open => "TCP-handshake прошёл".to_string(),
                                        TcpProbeOutcome::Refused => "TCP-подключение отклонено (RST)".to_string(),
                                        TcpProbeOutcome::Timeout => "TCP-подключение не ответило (таймаут)".to_string(),
                                        TcpProbeOutcome::Unreachable => "нет маршрута до узла".to_string(),
                                        TcpProbeOutcome::Error(message) => format!("ошибка TCP-подключения: {message}"),
                                        TcpProbeOutcome::NotRun(_) => String::new(),
                                    };
                                    let color = match tcp { TcpProbeOutcome::Open => WARNING, TcpProbeOutcome::NotRun(_) => TEXT_SECONDARY, _ => DANGER };
                                    (format!("TCP {}: {} · {detail}", probe.port, listener_label(probe.listener)), color)
                                };
                                let _ = topo_wrapped(&rp, Pos2::new(side_x, ry), &status, regular_font(10.8), color, 250.0);
                            } else {
                                let _ = topo_wrapped(&rp, Pos2::new(side_x, ry), &format!("Проверяем TCP {}: listener и реальное подключение…", probe.port), regular_font(10.8), TEXT_SECONDARY, 250.0);
                            }
                        } else if ui_state.port_error.is_none() {
                            let hint = "Проверит локальный listener по данным хаба и реальное TCP-подключение через RadRust. UDP-порты не проверяются.";
                            let _ = topo_wrapped(&rp, Pos2::new(side_x, ry), hint, regular_font(10.5), TEXT_MUTED, 250.0);
                        }
                        let audit_rect = Rect::from_min_size(Pos2::new(side_x, content_bottom - 30.0), Vec2::new(250.0, 30.0));
                        let audit_resp = ui.interact(audit_rect, Id::new("topo_audit_all"), Sense::click());
                        let audit_hovered = audit_resp.hovered();
                        let audit_active = ui_state.audit.active;
                        let audit_fg = if audit_active { WARNING } else if audit_hovered { TEXT_PRIMARY } else { ACCENT_TEXT };
                        let audit_bg = if audit_active { with_alpha(WARNING, 0.12) } else if audit_hovered { SURFACE_HOVER } else { SURFACE_INPUT };
                        let audit_border = if audit_active { with_alpha(WARNING, 0.45) } else if audit_hovered { BORDER_CONTROL } else { HAIRLINE };
                        spaint.rect_filled(audit_rect, CornerRadius::same(RADIUS_SMALL), audit_bg);
                        spaint.rect_stroke(audit_rect, CornerRadius::same(RADIUS_SMALL), Stroke::new(1.0_f32, audit_border), StrokeKind::Inside);
                        roster_focus_ring(ui, audit_rect, &audit_resp);
                        let audit_label = if audit_active && ui_state.audit.stopping { "Останавливаем…".to_string() } else if audit_active { format!("Проверка {} / {} · Стоп", ui_state.audit.completed_peers, ui_state.audit.total_peers) } else { "Проверить все связи".to_string() };
                        spaint.text(audit_rect.center(), Align2::CENTER_CENTER, audit_label, medium_font(11.0), audit_fg);
                        let audit_resp = audit_resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text("Активно проверить Ping (4 запроса) и пересылку (3 эха) до каждого участника. До 4 участников одновременно; связи между другими клиентами остаются пассивными.");
                        if roster_clicked(ui, &audit_resp) {
                            if ui_state.audit.active {
                                ui_state.audit.stopping = true;
                            } else {
                                let mut stages = std::collections::HashMap::new();
                                for participant in &snapshot.nodes {
                                    if Some(participant.ip.as_str()) != self_ip.as_deref() { stages.insert(participant.ip.clone(), 0u8); }
                                }
                                let total = stages.len();
                                ui_state.audit = AuditState { active: total > 0, stages, in_flight: std::collections::HashMap::new(), stopping: false, completed_peers: 0, total_peers: total };
                            }
                            ctx.request_repaint();
                        }
                    }
                } else {
                    let transfer_error = live_snapshot.as_ref().and_then(|live| live.topology_transfer_error.as_deref());
                    let message = if connected && !supported { "Хаб не поддерживает полную телеметрию" } else if let Some(error) = transfer_error { error } else if connected { "Собираем данные о связях…" } else { "Комната не подключена" };
                    let mp = ui.painter_at(graph);
                    mp.text(graph.center(), Align2::CENTER_CENTER, message, semibold_font(15.0), TEXT_SECONDARY);
                    let sub = if connected && !supported { "Обновите хаб RadRust до версии с поддержкой топологии. Локальные данные появятся автоматически." } else if connected { "Клиенты сообщают свои маршруты и RTT. Обычно это занимает меньше секунды." } else { "Откройте топологию подключённой комнаты." };
                    let sub_galley = mp.layout(sub.to_string(), regular_font(11.5), TEXT_MUTED, graph.width() - 80.0);
                    mp.galley(Pos2::new(graph.center().x - sub_galley.size().x * 0.5, graph.center().y + 18.0), sub_galley, TEXT_MUTED);
                    let ipaint = ui.painter_at(inspector);
                    let content_left = inspector.left() + 16.0;
                    let content_top = inspector.top() + 14.0;
                    let sep_x = content_left + 208.0;
                    ipaint.line_segment([Pos2::new(sep_x, inspector.top() + 12.0), Pos2::new(sep_x, inspector.bottom() - 12.0)], Stroke::new(1.0_f32, with_alpha(HAIRLINE, 0.75)));
                    ipaint.text(Pos2::new(content_left, content_top + 5.0), Align2::LEFT_CENTER, "ИНСПЕКТОР", mono_medium_font(9.5), TEXT_MUTED);
                    ipaint.text(Pos2::new(content_left, content_top + 24.0), Align2::LEFT_CENTER, "—", regular_font(11.0), TEXT_MUTED);
                    ipaint.text(Pos2::new(content_left, content_top + 44.0), Align2::LEFT_CENTER, "Нет данных для инспектора", semibold_font(16.0), TEXT_SECONDARY);
                    let _ = topo_wrapped(&ipaint, Pos2::new(sep_x + 14.0, content_top + 8.0), "Наведите или нажмите узел, ребро или хаб на графе, чтобы увидеть подробности.", regular_font(11.5), TEXT_MUTED, inspector.right() - 16.0 - (sep_x + 14.0));
                }
                if ui_state.animate && live_visual && ctx.input(|i| i.focused) {
                    ctx.request_repaint_after(Duration::from_millis(16));
                } else {
                    ctx.request_repaint_after(Duration::from_millis(200));
                }
                self.topology_ui = Some(ui_state);
                if close_requested { self.close_topology(ctx); }
            });
    }
}

impl RadRustApp {
    fn drive_health_audit(&self, room_id: &str, audit: &mut AuditState, snapshot: &Snapshot) {
        if !audit.active { return; }
        for (peer, (kind, sent_at, issued_at_ms)) in audit.in_flight.clone() {
            let Some(view) = snapshot.peers.iter().find(|p| p.ip == peer) else {
                audit.in_flight.remove(&peer);
                if let Some(stage) = audit.stages.get_mut(&peer) { if *stage < 2 { *stage = 2; audit.completed_peers += 1; } }
                continue;
            };
            let terminal = view.diagnostic.as_ref().filter(|d| d.kind == kind && d.started_at_ms >= issued_at_ms).and_then(|d| match d.phase {
                radrust::diagnostics::DiagnosticPhase::Running => None,
                phase => Some(phase),
            });
            if let Some(phase) = terminal {
                audit.in_flight.remove(&peer);
                if kind == DiagnosticKind::Ping && phase != radrust::diagnostics::DiagnosticPhase::Cancelled && !audit.stopping {
                    audit.stages.insert(peer, 1);
                } else if let Some(stage) = audit.stages.get_mut(&peer) {
                    if *stage < 2 { *stage = 2; audit.completed_peers += 1; }
                }
            } else if sent_at.elapsed() > Duration::from_secs(9) && !view.diagnostic.as_ref().is_some_and(|d| d.kind == kind && d.phase == radrust::diagnostics::DiagnosticPhase::Running) {
                audit.in_flight.remove(&peer);
                if let Some(stage) = audit.stages.get_mut(&peer) { if *stage < 2 { *stage = 2; audit.completed_peers += 1; } }
            }
        }
        let mut peers: Vec<String> = audit.stages.keys().cloned().collect();
        peers.sort();
        for peer in peers {
            if audit.stopping { break; }
            if audit.in_flight.len() >= 4 { break; }
            let stage = audit.stages.get(&peer).copied().unwrap_or(2);
            if stage >= 2 || audit.in_flight.contains_key(&peer) { continue; }
            let kind = if stage == 0 { DiagnosticKind::Ping } else { DiagnosticKind::Forwarding };
            let manual_running = snapshot.peers.iter().find(|p| p.ip == peer).and_then(|p| p.diagnostic.as_ref()).is_some_and(|d| d.phase == radrust::diagnostics::DiagnosticPhase::Running);
            if manual_running { continue; }
            if peer.parse::<std::net::Ipv4Addr>().is_ok() {
                self.backend.send(BackendCmd::RunDiagnostic { id: room_id.to_string(), peer_ip: peer.clone(), kind });
                let issued_at_ms = radrust::util::now_ms();
                audit.in_flight.insert(peer, (kind, Instant::now(), issued_at_ms));
            } else if let Some(stage) = audit.stages.get_mut(&peer) {
                *stage = 2;
                audit.completed_peers += 1;
            }
        }
        if audit.stopping && audit.in_flight.is_empty() {
            audit.active = false;
            audit.stopping = false;
        } else if !audit.stopping && audit.stages.values().all(|stage| *stage >= 2) && audit.in_flight.is_empty() {
            audit.active = false;
        }
    }
}

fn spawn_tcp_probe(peer_ip: String, port: u16) -> std::sync::mpsc::Receiver<TcpProbeOutcome> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let outcome = match peer_ip.parse::<std::net::Ipv4Addr>() {
            Ok(ip) => {
                let address = std::net::SocketAddrV4::new(ip, port);
                match std::net::TcpStream::connect_timeout(&std::net::SocketAddr::V4(address), Duration::from_millis(1800)) {
                    Ok(stream) => { drop(stream); TcpProbeOutcome::Open }
                    Err(error) => match error.kind() {
                        std::io::ErrorKind::ConnectionRefused => TcpProbeOutcome::Refused,
                        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => TcpProbeOutcome::Timeout,
                        std::io::ErrorKind::HostUnreachable | std::io::ErrorKind::NetworkUnreachable => TcpProbeOutcome::Unreachable,
                        _ => TcpProbeOutcome::Error(error.to_string()),
                    },
                }
            }
            Err(error) => TcpProbeOutcome::Error(error.to_string()),
        };
        let _ = tx.send(outcome);
    });
    rx
}

fn severity_word(severity: HealthSeverity) -> &'static str {
    match severity { HealthSeverity::Error => "Ошибка", HealthSeverity::Warning => "Предупреждение", HealthSeverity::Info => "Ограничение" }
}
