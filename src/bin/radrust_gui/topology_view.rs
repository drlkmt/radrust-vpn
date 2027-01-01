// Live room graph rendered in its own deferred OS window per room.
// Data is truthful self-report aggregation from topology.rs; rendering here
// only visualises it, never invents an edge or a latency sample.

#[derive(Clone, Debug, PartialEq, Eq)]
enum TopologySelection { Node(String), Edge(String, String), Hub }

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
    health_menu_open: bool,
    port: Option<PortProbeUi>,
    port_input: String,
    port_error: Option<String>,
    auto_fit: bool,
    /// True once the initial selection was chosen. Clearing it by clicking empty
    /// space must not re-select the self node.
    auto_selected: bool,
}

impl TopologyUi {
    fn new(room_id: String, animate: bool) -> Self {
        Self {
            room_id,
            snapshot: None,
            selection: None,
            last_update: None,
            zoom: 1.0,
            pan: Vec2::ZERO,
            animate,
            health_filter: HealthFilter::All,
            health_menu_open: false,
            port: None,
            port_input: "25565".to_string(),
            port_error: None,
            auto_fit: true,
            auto_selected: false,
        }
    }
}

struct TopologyWindow {
    room_id: String,
    viewport_id: ViewportId,
    state: Arc<Mutex<TopologyUi>>,
    closed: Arc<AtomicBool>,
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

fn topo_confirmed_edges_label(n: usize) -> &'static str {
    let n10 = n % 10;
    let n100 = n % 100;
    if n10 == 1 && n100 != 11 {
        "подтверждённое ребро"
    } else if (2..=4).contains(&n10) && !(12..=14).contains(&n100) {
        "подтверждённых ребра"
    } else {
        "подтверждённых рёбер"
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
        let u = 1.0 - t;
        Pos2::new(
            u * u * a.x + 2.0 * u * t * control.x + t * t * b.x,
            u * u * a.y + 2.0 * u * t * control.y + t * t * b.y,
        )
    }).collect()
}

fn catmull_rom(points: &[Pos2], samples: usize) -> Vec<Pos2> {
    if points.len() < 2 { return points.to_vec(); }
    let mut out = Vec::new();
    for i in 0..points.len() - 1 {
        let p0 = points[i.saturating_sub(1)];
        let p1 = points[i];
        let p2 = points[i + 1];
        let p3 = points[(i + 2).min(points.len() - 1)];
        for s in 0..samples {
            let t = s as f32 / samples as f32;
            let t2 = t * t;
            let t3 = t2 * t;
            out.push(Pos2::new(
                0.5 * ((2.0 * p1.x) + (-p0.x + p2.x) * t + (2.0 * p0.x - 5.0 * p1.x + 4.0 * p2.x - p3.x) * t2 + (-p0.x + 3.0 * p1.x - 3.0 * p2.x + p3.x) * t3),
                0.5 * ((2.0 * p1.y) + (-p0.y + p2.y) * t + (2.0 * p0.y - 5.0 * p1.y + 4.0 * p2.y - p3.y) * t2 + (-p0.y + 3.0 * p1.y - 3.0 * p2.y + p3.y) * t3),
            ));
        }
    }
    out.push(*points.last().unwrap_or(&points[0]));
    out
}

fn polyline_lengths(points: &[Pos2]) -> (Vec<f32>, f32) {
    let mut lengths = Vec::with_capacity(points.len());
    let mut total = 0.0;
    for pair in points.windows(2) {
        total += pair[0].distance(pair[1]);
        lengths.push(total);
    }
    (lengths, total)
}

fn point_at_distance(points: &[Pos2], lengths: &[f32], distance: f32) -> Pos2 {
    if points.len() < 2 || lengths.is_empty() { return points.first().copied().unwrap_or(Pos2::ZERO); }
    let d = distance.max(0.0);
    let mut prev = 0.0_f32;
    for (index, &len) in lengths.iter().enumerate() {
        if d <= len || index + 1 == lengths.len() {
            let seg = (len - prev).max(0.0001);
            let t = ((d - prev) / seg).clamp(0.0, 1.0);
            return points[index] + (points[index + 1] - points[index]) * t;
        }
        prev = len;
    }
    *points.last().unwrap_or(&points[0])
}

fn distance_to_segment(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let denom = ab.length_sq();
    if denom <= f32::EPSILON { return p.distance(a); }
    let t = ((p - a).dot(ab) / denom).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

fn distance_to_polyline(p: Pos2, points: &[Pos2]) -> f32 {
    points.windows(2).map(|pair| distance_to_segment(p, pair[0], pair[1])).fold(f32::INFINITY, f32::min)
}

fn stroke_pattern(painter: &egui::Painter, points: &[Pos2], stroke: Stroke, pattern: &'static str) {
    match pattern {
        "solid" => {
            for pair in points.windows(2) { painter.line_segment([pair[0], pair[1]], stroke); }
        }
        "dashed" => {
            let mut carry = 0.0_f32;
            for pair in points.windows(2) {
                let seg = pair[1] - pair[0];
                let len = seg.length();
                if len <= f32::EPSILON { continue; }
                let dir = seg / len;
                let mut pos = 0.0_f32;
                while pos < len {
                    let cycle = (pos + carry) % 9.0_f32;
                    let visible = cycle < 5.0_f32;
                    let step = if visible { (5.0_f32 - cycle).min(len - pos) } else { (9.0_f32 - cycle).min(len - pos) };
                    if visible {
                        painter.line_segment([pair[0] + dir * pos, pair[0] + dir * (pos + step)], stroke);
                    }
                    pos += step.max(0.01);
                }
                carry = (carry + len) % 9.0_f32;
            }
        }
        _ => {
            for pair in points.windows(2) {
                let seg = pair[1] - pair[0];
                let len = seg.length();
                if len <= f32::EPSILON { continue; }
                let dir = seg / len;
                let mut pos = 0.0_f32;
                while pos <= len {
                    painter.circle_filled(pair[0] + dir * pos, stroke.width.max(1.1), stroke.color);
                    pos += 6.0;
                }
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
    let rect = Rect::from_min_size(pos, Vec2::new(galley.size().x + 10.0, 17.0));
    painter.rect_filled(rect, CornerRadius::same(RADIUS_TAG), bg);
    painter.galley(Pos2::new(rect.center().x - galley.size().x * 0.5, rect.center().y - galley.size().y * 0.5), galley, fg);
    rect
}

fn observations_label(n: usize) -> String {
    let n10 = n % 10;
    let n100 = n % 100;
    let word = if n10 == 1 && n100 != 11 { "наблюдение" } else if (2..=4).contains(&n10) && !(10..=20).contains(&n100) { "наблюдения" } else { "наблюдений" };
    format!("{n} {word}")
}

fn severity_word(severity: HealthSeverity) -> &'static str {
    match severity { HealthSeverity::Error => "Ошибка", HealthSeverity::Warning => "Предупреждение", HealthSeverity::Info => "Ограничение" }
}

fn topo_motion_toggle(ui: &mut Ui, rect: Rect, animate: bool) -> bool {
    let resp = ui.interact(rect, Id::new("topo_motion"), Sense::click());
    let hovered = resp.hovered();
    if hovered { ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_SMALL), SURFACE_HOVER); }
    roster_focus_ring(ui, rect, &resp);
    let fg = if hovered || animate { TEXT_PRIMARY } else { TEXT_MUTED };
    paint_roster_icon(ui.painter(), Pos2::new(rect.left() + 14.0, rect.center().y), MOTION_ICON_SIZE, RosterIcon::Motion, fg);
    let label = if animate { "Движение: вкл" } else { "Движение: выкл" };
    ui.painter().text(Pos2::new(rect.left() + 28.0, rect.center().y), Align2::LEFT_CENTER, label, medium_font(11.0), fg);
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text("Пауза оставляет цвета, пунктир и все данные; отключает только бегущие импульсы");
    roster_clicked(ui, &resp)
}

fn topo_dropdown_button(ui: &mut Ui, rect: Rect, label: &str, open: bool) -> bool {
    let resp = ui.interact(rect, Id::new("topo_health_filter"), Sense::click());
    let hovered = resp.hovered();
    let _ = (hovered, open);
    let bg = SURFACE_HOVER;
    ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_SMALL), bg);
    ui.painter().rect_stroke(rect, CornerRadius::same(RADIUS_SMALL), Stroke::new(1.0_f32, BORDER_CONTROL), StrokeKind::Inside);
    roster_focus_ring(ui, rect, &resp);
    ui.painter().text(Pos2::new(rect.left() + 12.0, rect.center().y), Align2::LEFT_CENTER, label, medium_font(11.0), TEXT_PRIMARY);
    let center = Pos2::new(rect.right() - 14.0, rect.center().y);
    let stroke = Stroke::new(1.5_f32, TEXT_SECONDARY);
    let w = FILTER_CHEVRON_SIZE * 0.33;
    let h = FILTER_CHEVRON_SIZE * 0.21;
    if open {
        ui.painter().line_segment([center + Vec2::new(-w, h * 0.8), center + Vec2::new(0.0, -h)], stroke);
        ui.painter().line_segment([center + Vec2::new(0.0, -h), center + Vec2::new(w, h * 0.8)], stroke);
    } else {
        ui.painter().line_segment([center + Vec2::new(-w, -h * 0.8), center + Vec2::new(0.0, h)], stroke);
        ui.painter().line_segment([center + Vec2::new(0.0, h), center + Vec2::new(w, -h * 0.8)], stroke);
    }
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    roster_clicked(ui, &resp)
}

fn topo_primary_button(ui: &mut Ui, rect: Rect, id: Id, label: &str) -> bool {
    let resp = ui.interact(rect, id, Sense::click());
    let hovered = resp.hovered();
    let pressed = resp.is_pointer_button_down_on();
    let bg = if pressed { ACCENT_PRESSED } else if hovered { ACCENT_HOVER } else { ACCENT };
    ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_SMALL), bg);
    roster_focus_ring_with(ui, rect, &resp, TEXT_PRIMARY, 2.0);
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, label, medium_font(12.0), Color32::WHITE);
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    roster_clicked(ui, &resp)
}

fn paint_topology_legend(ui: &Ui, rect: Rect) {
    let painter = ui.painter_at(rect);
    painter.line_segment(
        [Pos2::new(rect.left(), rect.top()), Pos2::new(rect.right(), rect.top())],
        Stroke::new(1.0_f32, with_alpha(HAIRLINE, 0.8)),
    );
    let cy = rect.top() + 20.0;
    let mut x = rect.left() + 16.0;
    let font = regular_font(10.0);
    let items: [(Color32, &'static str, &'static str); 3] = [
        (TOPO_P2P, "solid", "P2P"),
        (TOPO_RELAY, "dashed", "relay"),
        (TOPO_UNKNOWN, "dotted", "не подтверждено"),
    ];
    for (color, pattern, label) in items {
        let x0 = x;
        let x1 = x + 24.0;
        match pattern {
            "solid" => { painter.line_segment([Pos2::new(x0, cy), Pos2::new(x1, cy)], Stroke::new(1.9_f32, color)); }
            "dashed" => { for dx in [0.0_f32, 12.0] { painter.line_segment([Pos2::new(x0 + dx, cy), Pos2::new(x0 + dx + 8.0, cy)], Stroke::new(1.6_f32, color)); } }
            _ => { for dx in [2.0_f32, 8.0, 14.0, 20.0] { painter.circle_filled(Pos2::new(x0 + dx, cy), 1.3, color); } }
        }
        let galley = painter.layout_no_wrap(label.to_string(), font.clone(), TEXT_MUTED);
        let w = galley.size().x;
        if x1 + 8.0 + w > rect.right() - 150.0 { break; }
        painter.galley(Pos2::new(x1 + 8.0, cy - galley.size().y * 0.5), galley, TEXT_MUTED);
        x = x1 + 8.0 + w + 16.0;
    }
    let hint = "подтверждённые рёбра";
    let hint_fit = roster_fit_text(ui, hint, regular_font(10.0), 150.0);
    painter.text(Pos2::new(rect.right() - 16.0, cy), Align2::RIGHT_CENTER, hint_fit, regular_font(10.0), TEXT_MUTED);
}

fn paint_topology_health(ui: &mut Ui, area: Rect, state: &mut TopologyUi, health: &radrust::health::HealthReport, room_id: &str) {
    let pp = ui.painter_at(area);
    pp.text(Pos2::new(area.left(), area.top() + 4.0), Align2::LEFT_TOP, "ЗДОРОВЬЕ КОМНАТЫ", mono_medium_font(9.5), TEXT_MUTED);
    pp.text(Pos2::new(area.right(), area.top() + 4.0), Align2::RIGHT_TOP, observations_label(health.findings.len()), regular_font(10.5), TEXT_MUTED);
    let filters = [
        (HealthFilter::All, "Все", health.findings.len()),
        (HealthFilter::Errors, "Ошибки", health.errors),
        (HealthFilter::Warnings, "Предупреждения", health.warnings),
        (HealthFilter::Info, "Ограничения", health.infos),
    ];
    let dropdown = Rect::from_min_size(Pos2::new(area.left(), area.top() + 26.0), Vec2::new(140.0, 28.0));
    let current = filters.iter().find(|(f, _, _)| *f == state.health_filter).copied().unwrap_or(filters[0]);
    let label = format!("{} · {}", current.1, current.2);
    let label_fit = roster_fit_text(ui, &label, medium_font(11.0), 100.0);
    if topo_dropdown_button(ui, dropdown, &label_fit, state.health_menu_open) {
        state.health_menu_open = !state.health_menu_open;
    }
    if state.health_menu_open {
        let mut choose: Option<HealthFilter> = None;
        let popup_width = 220.0_f32;
        let response = egui::Area::new(Id::new(("topo_health_menu", room_id)))
            .order(Order::Foreground)
            .fixed_pos(Pos2::new(dropdown.left(), dropdown.bottom() + 4.0))
            .show(ui.ctx(), |ui| {
                Frame::new()
                    .fill(SURFACE_RAISED)
                    .stroke(Stroke::new(1.0_f32, BORDER_CONTROL))
                    .corner_radius(CornerRadius::same(RADIUS_MEDIUM))
                    .inner_margin(Margin::same(4))
                    .show(ui, |ui| {
                        ui.set_width(popup_width - 8.0);
                        ui.spacing_mut().item_spacing.y = 1.0;
                        for (filter, title, count) in filters {
                            let selected = state.health_filter == filter;
                            let item = format!("{} · {}", title, count);
                            if roster_menu_item_clicked(ui, &item, if selected { Some("выбрано") } else { None }, true, false) {
                                choose = Some(filter);
                            }
                        }
                    });
            });
        let popup_rect = response.response.rect;
        if let Some(filter) = choose {
            state.health_filter = filter;
            state.health_menu_open = false;
        } else if state.health_menu_open {
            let esc = ui.ctx().input(|i| i.key_pressed(egui::Key::Escape));
            let pressed = ui.ctx().input(|i| i.pointer.any_pressed());
            let pos = ui.ctx().input(|i| i.pointer.interact_pos());
            if esc || (pressed && pos.is_some_and(|p| !popup_rect.contains(p) && !dropdown.contains(p))) {
                state.health_menu_open = false;
            }
        }
    }
    pp.line_segment(
        [Pos2::new(area.left(), area.top() + 64.0), Pos2::new(area.right(), area.top() + 64.0)],
        Stroke::new(1.0_f32, with_alpha(HAIRLINE, 0.8)),
    );
    let list_rect = Rect::from_min_max(
        Pos2::new(area.left(), area.top() + 68.0),
        Pos2::new(area.right(), area.bottom()),
    );
    if list_rect.height() < 8.0 { return; }
    let visible = health.visible(state.health_filter);
    if visible.is_empty() {
        pp.text(
            list_rect.center(),
            Align2::CENTER_CENTER,
            "В этой категории наблюдений нет",
            regular_font(11.0),
            TEXT_MUTED,
        );
        return;
    }
    ui.scope_builder(egui::UiBuilder::new().max_rect(list_rect), |ui| {
        ui.set_clip_rect(list_rect);
        egui::ScrollArea::vertical()
            .id_salt(("topo_health_scroll", room_id))
            .max_height(list_rect.height())
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let row_w = ui.available_width();
                ui.spacing_mut().item_spacing.y = 0.0;
                for finding in visible.iter() {
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(row_w, 44.0), Sense::click());
                    let resp = resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(format!("{}: {}\n{}", severity_word(finding.severity), finding.title, finding.detail));
                    let selected = match &state.selection {
                        Some(TopologySelection::Edge(a, b)) => finding.edge.as_ref().is_some_and(|(x, y)| (x == a && y == b) || (x == b && y == a)),
                        Some(TopologySelection::Node(ip)) => finding.target_node_ips().iter().any(|c| c == ip),
                        _ => false,
                    };
                    let hovered = resp.hovered();
                    let bg = if selected { lerp_color(CANVAS, ACCENT, 0.16) } else if hovered { SURFACE_HOVER } else { CANVAS };
                    if selected || hovered { ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_SMALL), bg); }
                    ui.painter().line_segment(
                        [Pos2::new(rect.left(), rect.bottom() - 0.5), Pos2::new(rect.right(), rect.bottom() - 0.5)],
                        Stroke::new(1.0_f32, with_alpha(HAIRLINE, 0.65)),
                    );
                    paint_roster_severity(
                        ui.painter(),
                        Pos2::new(rect.left() + 7.0, rect.top() + 13.0),
                        HEALTH_ICON_SIZE,
                        roster_health_severity(finding.severity),
                        bg,
                    );
                    let title = roster_fit_text(ui, &finding.title, semibold_font(11.0), rect.width() - 26.0);
                    ui.painter().text(
                        Pos2::new(rect.left() + 22.0, rect.top() + 9.0),
                        Align2::LEFT_CENTER,
                        title,
                        semibold_font(11.0),
                        if finding.severity == HealthSeverity::Info { TEXT_SECONDARY } else { TEXT_PRIMARY },
                    );
                    let detail = roster_fit_text(ui, &finding.detail, regular_font(10.0), rect.width() - 26.0);
                    ui.painter().text(
                        Pos2::new(rect.left() + 22.0, rect.top() + 26.0),
                        Align2::LEFT_CENTER,
                        detail,
                        regular_font(10.0),
                        TEXT_MUTED,
                    );
                    if roster_clicked(ui, &resp) {
                        if let Some((a, b)) = &finding.edge {
                            state.selection = Some(TopologySelection::Edge(a.clone(), b.clone()));
                        } else if let Some(ip) = finding.target_node_ips().into_iter().next() {
                            state.selection = Some(TopologySelection::Node(ip));
                        }
                    }
                }
            });
    });
}

fn paint_topology_inspector(
    ui: &Ui,
    card: Rect,
    snapshot: Option<&TopologySnapshot>,
    selection: &Option<TopologySelection>,
    self_ip: Option<&str>,
    health: &radrust::health::HealthReport,
) {
    let p = ui.painter_at(card);
    p.rect_filled(card, CornerRadius::same(RADIUS_MEDIUM), SURFACE_INPUT);
    p.rect_stroke(card, CornerRadius::same(RADIUS_MEDIUM), Stroke::new(1.0_f32, HAIRLINE), StrokeKind::Inside);
    let left = card.left() + 16.0;
    let right = card.right() - 16.0;
    p.text(Pos2::new(left, card.top() + 12.0), Align2::LEFT_TOP, "ВЫБРАННЫЙ УЧАСТНИК", mono_medium_font(9.5), TEXT_MUTED);
    let selected = match selection {
        Some(TopologySelection::Node(ip)) => snapshot.and_then(|s| s.node(ip).map(|node| (ip.as_str(), node))),
        _ => None,
    };
    let Some((ip, node)) = selected else {
        p.text(Pos2::new(left, card.top() + 42.0), Align2::LEFT_TOP, "Выберите участника", semibold_font(16.0), TEXT_SECONDARY);
        p.text(Pos2::new(left, card.top() + 72.0), Align2::LEFT_TOP, "Нажмите на участника или строку наблюдения слева.", regular_font(11.0), TEXT_MUTED);
        return;
    };
    let Some(snapshot) = snapshot else { return };
    let is_self = self_ip == Some(ip);
    let name = roster_fit_text(ui, &node.name, semibold_font(16.0), card.width() - 130.0);
    p.text(Pos2::new(left, card.top() + 28.0), Align2::LEFT_TOP, name, semibold_font(16.0), TEXT_PRIMARY);
    let ip_fit = roster_fit_text(ui, ip, mono_font(10.5), 138.0);
    p.text(Pos2::new(right, card.top() + 32.0), Align2::RIGHT_TOP, ip_fit, mono_font(10.5), TEXT_SECONDARY);
    let incident: Vec<&TopologyEdge> = snapshot.edges.iter().filter(|e| e.involves(ip)).collect();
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
    paint_topo_tag(&p, Pos2::new(left, card.top() + 56.0), &tag_text, tag_fg, tag_bg);
    p.line_segment(
        [Pos2::new(left, card.top() + 80.0), Pos2::new(right, card.top() + 80.0)],
        Stroke::new(1.0_f32, with_alpha(HAIRLINE, 0.8)),
    );
    let report_value = match node {
        n if !n.telemetry => "старый клиент".to_string(),
        n if n.report_age_ms.is_none() => "ещё не получен".to_string(),
        n => format!("{:.1} с назад", n.report_age_ms.unwrap_or(0) as f32 / 1000.0),
    };
    let route_value = if incident.is_empty() {
        "нет связей".to_string()
    } else if pending > 0 {
        format!("P2P {p2p} · relay {relay} · без подтв. {pending}")
    } else {
        format!("P2P {p2p} · relay {relay}")
    };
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
    let rows = [
        ("Отчёт", report_value),
        ("RTT подтверждённых связей", rtt_value),
        ("Маршруты по связям", route_value),
        ("Jitter", jitter_value),
    ];
    for (index, (label, value)) in rows.iter().enumerate() {
        let y = card.top() + 90.0 + index as f32 * 20.0;
        let label_fit = roster_fit_text(ui, label, regular_font(11.0), 160.0);
        p.text(Pos2::new(left, y), Align2::LEFT_TOP, label_fit, regular_font(11.0), TEXT_MUTED);
        let value_fit = roster_fit_text(ui, value, medium_font(11.5), 128.0);
        p.text(Pos2::new(right, y), Align2::RIGHT_TOP, value_fit, medium_font(11.5), TEXT_PRIMARY);
    }
    let related: Vec<&Finding> = health.findings.iter().filter(|f| f.target_node_ips().iter().any(|c| c == ip)).collect();
    let obs_y = card.top() + 181.0;
    if let Some(finding) = related.first() {
        paint_roster_severity(&p, Pos2::new(left + 7.0, obs_y), HEALTH_ICON_SIZE, roster_health_severity(finding.severity), SURFACE_INPUT);
        let obs = roster_fit_text(ui, &finding.title, regular_font(11.0), card.width() - 48.0);
        p.text(Pos2::new(left + 20.0, obs_y), Align2::LEFT_CENTER, obs, regular_font(11.0), TEXT_SECONDARY);
    } else {
        let obs = roster_fit_text(ui, "Наблюдений по этому узлу нет", regular_font(11.0), card.width() - 32.0);
        p.text(Pos2::new(left, obs_y), Align2::LEFT_CENTER, obs, regular_font(11.0), TEXT_MUTED);
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_topology_tcp(
    ui: &mut Ui,
    card: Rect,
    state: &mut TopologyUi,
    room_id: &str,
    peer_ip: &str,
    node: Option<&TopologyNode>,
    live_snapshot: Option<&Snapshot>,
    handle: &GuiBackendHandle,
) {
    let tun_backend = handle.model().tun_backend;
    let p = ui.painter_at(card);
    p.rect_filled(card, CornerRadius::same(RADIUS_MEDIUM), SURFACE_INPUT);
    p.rect_stroke(card, CornerRadius::same(RADIUS_MEDIUM), Stroke::new(1.0_f32, HAIRLINE), StrokeKind::Inside);
    let left = card.left() + 16.0;
    p.text(Pos2::new(left, card.top() + 10.0), Align2::LEFT_TOP, "TCP-порт участника", regular_font(11.0), TEXT_SECONDARY);
    let input_rect = Rect::from_min_size(Pos2::new(left, card.top() + 30.0), Vec2::new(104.0, 34.0));
    let button_rect = Rect::from_min_size(Pos2::new(left + 112.0, card.top() + 30.0), Vec2::new(160.0, 34.0));
    let before = state.port_input.clone();
    let port_edit = ui.scope_builder(egui::UiBuilder::new().max_rect(input_rect), |ui| {
        Frame::new()
            .fill(SURFACE)
            .stroke(Stroke::new(1.0_f32, BORDER_CONTROL))
            .corner_radius(CornerRadius::same(RADIUS_SMALL))
            .inner_margin(Margin::symmetric(10, 7))
            .show(ui, |ui| {
                ui.set_width((input_rect.width() - 20.0).max(20.0));
                ui.add(
                    TextEdit::singleline(&mut state.port_input)
                        .hint_text(RichText::new("25565").size(12.0).color(TEXT_MUTED))
                        .font(mono_font(12.0))
                        .text_color(TEXT_PRIMARY)
                        .frame(false)
                        .margin(Margin::ZERO)
                        .char_limit(5)
                        .desired_width(f32::INFINITY),
                )
            }).inner
    }).inner;
    let port_focused = port_edit.has_focus();
    let mut port_changed = port_edit.changed() || state.port_input != before;
    let _ = port_edit.on_hover_text("Один TCP-порт на выбранном клиенте (1–65535). Например 25565 для Minecraft Java. UDP-порты так не проверяются.");
    if port_focused {
        ui.painter().rect_stroke(input_rect, CornerRadius::same(RADIUS_SMALL), Stroke::new(2.0_f32, ACCENT_TEXT), StrokeKind::Outside);
    }
    if !state.port_input.is_empty() && !state.port_input.chars().all(|c| c.is_ascii_digit()) {
        state.port_input.retain(|c| c.is_ascii_digit());
        port_changed = true;
    }
    if port_changed {
        state.port = None;
        state.port_error = parse_tcp_port_input(&state.port_input).err().map(str::to_string);
    }
    if topo_primary_button(ui, button_rect, Id::new("topo_port_go"), "Проверить") {
        let parsed_port = parse_tcp_port_input(&state.port_input);
        state.port_error = parsed_port.err().map(str::to_string);
        if let Ok(port) = parsed_port {
            let request_id = u64::from_le_bytes(radrust::util::random_bytes::<8>()).max(1);
            let room_live = live_snapshot;
            let health_supported = room_live.is_some_and(|live| live.health_supported);
            let (listener, listener_done) = if health_supported {
                (None, false)
            } else {
                (Some(PortListenerState::Unknown), true)
            };
            if health_supported {
                handle.send(BackendCmd::CheckPort { id: room_id.to_string(), peer_ip: peer_ip.to_string(), port, request_id });
            }
            let connected = room_live.is_some_and(|live| live.state == "connected");
            let local_tun = room_live.is_some_and(|live| live.tun.ready);
            let remote_tun = node.and_then(|n| n.wintun_ready);
            let (tcp, tcp_rx) = if !connected {
                (Some(TcpProbeOutcome::NotRun("Комната не подключена.".into())), None)
            } else if !local_tun {
                let reason = if tun_backend == "Wintun" {
                    "Нужен активный адаптер Wintun."
                } else {
                    "Нужен активный VPN-адаптер."
                };
                (Some(TcpProbeOutcome::NotRun(reason.into())), None)
            } else if remote_tun != Some(true) {
                (Some(TcpProbeOutcome::NotRun(if node.is_some_and(|n| n.telemetry) {
                    if tun_backend == "Wintun" {
                        "Удалённый клиент не подтвердил активный Wintun."
                    } else {
                        "Удалённый клиент не подтвердил активный VPN-адаптер."
                    }
                    .into()
                } else {
                    if tun_backend == "Wintun" {
                        "Удалённый клиент не сообщает готовность Wintun."
                    } else {
                        "Удалённый клиент не сообщает готовность VPN-адаптера."
                    }
                    .into()
                })), None)
            } else {
                (None, Some(spawn_tcp_probe(peer_ip.to_string(), port)))
            };
            state.port = Some(PortProbeUi { peer_ip: peer_ip.to_string(), port, request_id, started: Instant::now(), listener, listener_done, tcp, tcp_rx });
            ui.ctx().request_repaint();
        } else {
            state.port = None;
        }
    }
    let result_rect = Rect::from_min_size(Pos2::new(left, card.top() + 72.0), Vec2::new(272.0, 44.0));
    let rp = ui.painter_at(result_rect);
    rp.rect_filled(result_rect, CornerRadius::same(RADIUS_SMALL), SURFACE);
    rp.rect_stroke(result_rect, CornerRadius::same(RADIUS_SMALL), Stroke::new(1.0_f32, HAIRLINE), StrokeKind::Inside);
    let title: String;
    let body: String;
    let tone: Color32;
    let mut severity: Option<RosterSeverity> = None;
    if let Some(message) = state.port_error.clone() {
        title = "Проверка не запущена".to_string();
        body = message;
        tone = DANGER;
        severity = Some(RosterSeverity::Error);
    } else if let Some(probe) = state.port.as_ref().filter(|p| p.peer_ip == peer_ip) {
        if probe.listener_done && probe.tcp.is_some() {
            let not_run = TcpProbeOutcome::NotRun(String::new());
            let tcp = probe.tcp.as_ref().unwrap_or(&not_run);
            if let TcpProbeOutcome::NotRun(reason) = tcp {
                title = format!("TCP {}: проверка недоступна", probe.port);
                body = reason.clone();
                tone = TEXT_SECONDARY;
                severity = Some(RosterSeverity::Restriction);
            } else if port_positive(probe.listener, tcp) {
                title = format!("TCP {} доступен", probe.port);
                body = format!("{}; TCP-handshake через RadRust прошёл.", listener_label(probe.listener));
                tone = SUCCESS;
                severity = Some(RosterSeverity::Ok);
            } else {
                let detail = match tcp {
                    TcpProbeOutcome::Open => "TCP-handshake прошёл".to_string(),
                    TcpProbeOutcome::Refused => "TCP-подключение отклонено (RST)".to_string(),
                    TcpProbeOutcome::Timeout => "TCP-подключение не ответило (таймаут)".to_string(),
                    TcpProbeOutcome::Unreachable => "нет маршрута до узла".to_string(),
                    TcpProbeOutcome::Error(message) => format!("ошибка TCP-подключения: {message}"),
                    TcpProbeOutcome::NotRun(_) => String::new(),
                };
                title = format!("TCP {}: {}", probe.port, listener_label(probe.listener));
                body = detail;
                let open = matches!(tcp, TcpProbeOutcome::Open);
                tone = if open { WARNING } else { DANGER };
                severity = Some(if open { RosterSeverity::Warning } else { RosterSeverity::Error });
            }
        } else {
            title = format!("Проверяем TCP {}…", probe.port);
            body = "listener и реальное подключение".to_string();
            tone = TEXT_SECONDARY;
            severity = Some(RosterSeverity::Info);
        }
    } else {
        title = "Проверка TCP-порта".to_string();
        body = "Проверит локальный listener по данным хаба и TCP-подключение через RadRust. UDP не проверяются.".to_string();
        tone = TEXT_MUTED;
    }
    let title_left = if let Some(sev) = severity {
        if sev == RosterSeverity::Ok {
            paint_check_mark(&rp, Pos2::new(result_rect.left() + 12.0, result_rect.top() + 15.0), HEALTH_ICON_SIZE, tone);
        } else {
            paint_roster_severity(&rp, Pos2::new(result_rect.left() + 12.0, result_rect.top() + 15.0), UPDATER_WARNING_INFO_SIZE, sev, SURFACE);
        }
        result_rect.left() + 30.0
    } else {
        result_rect.left() + 12.0
    };
    let title_fit = roster_fit_text(ui, &title, medium_font(11.0), result_rect.width() - (title_left - result_rect.left()) - 12.0);
    rp.text(Pos2::new(title_left, result_rect.top() + 7.0), Align2::LEFT_TOP, title_fit, medium_font(11.0), tone);
    let body_fit = roster_fit_text(ui, &body, regular_font(10.0), result_rect.width() - 24.0);
    rp.text(Pos2::new(result_rect.left() + 12.0, result_rect.top() + 24.0), Align2::LEFT_TOP, body_fit, regular_font(10.0), TEXT_MUTED);
}

#[allow(clippy::too_many_arguments)]
fn paint_topology_graph(
    ui: &mut Ui,
    state: &mut TopologyUi,
    card: Rect,
    snapshot: Option<&TopologySnapshot>,
    self_ip: Option<&str>,
    fallback: bool,
    live_visual: bool,
    connected: bool,
    room_name: &str,
) {
    let painter_card = ui.painter_at(card);
    painter_card.rect_filled(card, CornerRadius::same(RADIUS_LARGE), SURFACE_INPUT);
    painter_card.rect_stroke(card, CornerRadius::same(RADIUS_LARGE), Stroke::new(1.0_f32, HAIRLINE), StrokeKind::Inside);
    let boundary = Rect::from_min_size(card.min + Vec2::new(28.0, 22.0), Vec2::new(512.0, 354.0));
    ui.painter().rect_filled(boundary, CornerRadius::same(RADIUS_LARGE), SURFACE_RAISED);
    ui.painter().rect_stroke(boundary, CornerRadius::same(RADIUS_LARGE), Stroke::new(1.0_f32, HAIRLINE), StrokeKind::Inside);
    let room_kicker = Pos2::new(boundary.left() + 18.0, boundary.top() + 16.0);
    let room_name_pos = Pos2::new(boundary.left() + 18.0, boundary.top() + 32.0);
    ui.painter().text(room_kicker, Align2::LEFT_TOP, "КОМНАТА", mono_medium_font(9.5), TEXT_MUTED);
    let count = snapshot.map(|s| s.nodes.len()).unwrap_or(0);
    let count_text = format!("{} {}", count, peers_word(count));
    ui.painter().text(Pos2::new(boundary.right() - 18.0, boundary.top() + 20.0), Align2::RIGHT_TOP, count_text, regular_font(10.5), TEXT_SECONDARY);
    let room_name_fit = roster_fit_text(ui, room_name, semibold_font(16.0), boundary.width() - 140.0);
    ui.painter().text(room_name_pos, Align2::LEFT_TOP, room_name_fit, semibold_font(16.0), TEXT_PRIMARY);
    let legend_rect = Rect::from_min_max(
        Pos2::new(card.left() + 16.0, card.top() + 424.0),
        Pos2::new(card.right() - 16.0, card.bottom()),
    );
    paint_topology_legend(ui, legend_rect);
    let Some(snapshot) = snapshot else {
        return;
    };
    let mut ordered: Vec<&TopologyNode> = snapshot.nodes.iter().collect();
    ordered.sort_by_key(|n| (Some(n.ip.as_str()) != self_ip, n.ip.parse::<u32>().unwrap_or(u32::MAX)));
    let count = ordered.len();
    let small_layout = (1..=2).contains(&count);
    let content = Rect::from_min_max(
        Pos2::new(boundary.left() + 8.0, boundary.top() + 52.0),
        Pos2::new(boundary.right() - 8.0, boundary.bottom() - 8.0),
    );
    let (hub_base, bases): (Pos2, Vec<Pos2>) = if small_layout {
        let hub = Pos2::new(card.left() + 284.0, card.top() + 138.0);
        let mut positions = Vec::new();
        if count == 1 {
            positions.push(Pos2::new(card.left() + 284.0, card.top() + 270.0));
        } else {
            positions.push(Pos2::new(card.left() + 162.0, card.top() + 272.0));
            positions.push(Pos2::new(card.left() + 416.0, card.top() + 270.0));
        }
        (hub, positions)
    } else {
        let hub_local = Vec2::new(content.width() * 0.5, content.height() * 0.36);
        let hub = content.min + hub_local;
        let local_positions = radial_layout(count, content.width(), content.height(), 0.36);
        let positions = local_positions.iter().map(|(x, y)| content.min + Vec2::new(*x, *y)).collect();
        (hub, positions)
    };
    if state.auto_fit {
        state.zoom = 1.0;
        state.pan = Vec2::ZERO;
    }
    let hub_screen_base = hub_base;
    let hub_screen = hub_screen_base + state.pan;
    let zoom = state.zoom.clamp(0.35, 1.8);
    let to_screen = |base: Pos2| hub_screen + (base - hub_screen_base) * zoom;
    let node_positions: Vec<(&TopologyNode, Pos2)> = ordered.iter().zip(bases.iter()).map(|(node, base)| (*node, to_screen(*base))).collect();
    let radius_for = |node: &TopologyNode| -> f32 {
        let is_self = self_ip == Some(node.ip.as_str());
        if small_layout {
            (if is_self { 38.0 } else { 34.0 }) * zoom.clamp(0.65, 1.35)
        } else {
            (if is_self { 26.0 } else { 22.0 }) * zoom.clamp(0.45, 1.25)
        }
    };
    let hub_radius = if small_layout { 38.0 * zoom.clamp(0.65, 1.35) } else { 30.0 * zoom.clamp(0.45, 1.25) };
    let canvas_response = ui.interact(card, Id::new("topo_canvas"), Sense::click_and_drag());
    let pointer = canvas_response.hover_pos();
    let mut hovered_node: Option<String> = None;
    let mut hovered_edge: Option<(String, String)> = None;
    let mut hovered_hub = false;
    if let Some(pos) = pointer {
        let mut best = f32::INFINITY;
        for (node, node_pos) in &node_positions {
            let radius = radius_for(node);
            let d = pos.distance(*node_pos);
            if d <= radius + 8.0 && d < best {
                best = d;
                hovered_node = Some(node.ip.clone());
            }
        }
        if hovered_node.is_none() && pos.distance(hub_screen) <= hub_radius + 6.0 {
            hovered_hub = true;
        }
    }
    let focus_node = match &state.selection {
        Some(TopologySelection::Node(ip)) => Some(ip.clone()),
        _ => None,
    };
    let focus_edge = match &state.selection {
        Some(TopologySelection::Edge(a, b)) => Some((a.clone(), b.clone())),
        _ => None,
    };
    let mut draws: Vec<EdgeDraw> = Vec::with_capacity(snapshot.edges.len());
    for (index, edge) in snapshot.edges.iter().enumerate() {
        let Some(a_pos) = node_positions.iter().find(|(n, _)| n.ip == edge.a_ip).map(|(_, p)| *p) else { continue };
        let Some(b_pos) = node_positions.iter().find(|(n, _)| n.ip == edge.b_ip).map(|(_, p)| *p) else { continue };
        let points = if edge.state.is_relay() || edge.state == TopologyEdgeState::Switching {
            let chord = (b_pos - a_pos).normalized();
            let perp = Vec2::new(-chord.y, chord.x);
            let fan = (((index % 7) as f32) - 3.0) * 3.0;
            let waypoint = hub_screen + perp * (fan * zoom.min(1.4));
            catmull_rom(&[a_pos, waypoint, b_pos], 14)
        } else {
            let mid = a_pos + (b_pos - a_pos) * 0.5;
            let outward = mid - hub_screen;
            let dist = outward.length();
            let direction = if dist > 4.0 { outward / dist } else {
                let chord = (b_pos - a_pos).normalized();
                Vec2::new(-chord.y, chord.x)
            };
            let bend = (a_pos.distance(b_pos) * 0.16).clamp(22.0, 92.0) * zoom.min(1.6);
            quadratic_points(a_pos, mid + direction * bend, b_pos, 24)
        };
        let (lengths, total) = polyline_lengths(&points);
        draws.push(EdgeDraw { a: edge.a_ip.clone(), b: edge.b_ip.clone(), points, lengths, total, color: topology_state_color(edge.state), state: edge.state });
    }
    if let Some(pos) = pointer {
        if hovered_node.is_none() && !hovered_hub {
            let mut best = 11.0_f32;
            for draw in &draws {
                let d = distance_to_polyline(pos, &draw.points);
                if d < best { best = d; hovered_edge = Some((draw.a.clone(), draw.b.clone())); }
            }
        }
    }
    if canvas_response.clicked() {
        if let Some(node) = &hovered_node {
            state.selection = Some(TopologySelection::Node(node.clone()));
        } else if hovered_hub {
            state.selection = Some(TopologySelection::Hub);
        } else if let Some((a, b)) = &hovered_edge {
            state.selection = Some(TopologySelection::Edge(a.clone(), b.clone()));
        } else {
            state.selection = None;
        }
    }
    if canvas_response.double_clicked() { state.auto_fit = true; }
    if canvas_response.dragged() {
        state.pan += canvas_response.drag_delta();
        state.auto_fit = false;
    }
    if canvas_response.hovered() {
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        if scroll.abs() > 0.01 {
            let old = state.zoom;
            let new = (old * (1.0 + scroll * 0.0015)).clamp(0.35, 1.8);
            if let Some(p) = pointer {
                let rel = p - hub_screen_base;
                state.pan += rel - rel * (new / old);
            }
            state.zoom = new;
            state.auto_fit = false;
        }
    }
    if hovered_node.is_some() || hovered_edge.is_some() || hovered_hub {
        ui.ctx().set_cursor_icon(if canvas_response.dragged() { CursorIcon::Grabbing } else { CursorIcon::PointingHand });
    } else if canvas_response.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    }
    let painter = ui.painter_at(card);
    let focus_node_ref = focus_node.as_deref();
    let time = ui.input(|i| i.time) as f32;
    let focused_for_animation = ui.ctx().input(|i| i.focused);
    let focus_active = focus_node.is_some() || focus_edge.is_some() || hovered_node.is_some() || hovered_edge.is_some() || hovered_hub;
    for draw in &draws {
        let incident_node = focus_node_ref.is_none_or(|ip| draw.a == ip || draw.b == ip);
        let incident_edge = focus_edge.as_ref().is_none_or(|(a, b)| (&draw.a == a && &draw.b == b) || (&draw.a == b && &draw.b == a));
        let focused = (focus_node.is_some() || focus_edge.is_some()) && incident_node && incident_edge;
        let dimmed = (focus_node.is_some() || focus_edge.is_some()) && !focused;
        let mut alpha = topology_state_alpha(draw.state);
        if dimmed { alpha *= 0.18; }
        if !live_visual { alpha *= 0.45; }
        let color = with_alpha(draw.color, alpha);
        let width: f32 = match draw.state {
            TopologyEdgeState::P2p | TopologyEdgeState::Relay => if small_layout { 2.6 } else { 2.0 },
            TopologyEdgeState::Switching => 1.7,
            _ => 1.4,
        };
        let width = if focused { width + 0.8 } else { width };
        let pattern = match draw.state {
            TopologyEdgeState::P2p => "solid",
            TopologyEdgeState::Relay | TopologyEdgeState::Switching => "dashed",
            _ => "dotted",
        };
        if focused {
            stroke_pattern(&painter, &draw.points, Stroke::new(width + 5.0, with_alpha(draw.color, 0.11)), pattern);
        }
        stroke_pattern(&painter, &draw.points, Stroke::new(width, color), pattern);
        let pulse_allowed = matches!(draw.state, TopologyEdgeState::P2p | TopologyEdgeState::Relay)
            && live_visual
            && state.animate
            && focused_for_animation
            && draw.total > 1.0;
        if pulse_allowed {
            let self_incident = draw.a == self_ip.unwrap_or("") || draw.b == self_ip.unwrap_or("");
            let total_animated = draws.iter().filter(|d| matches!(d.state, TopologyEdgeState::P2p | TopologyEdgeState::Relay)).count();
            let ambient_allowed = total_animated <= 16 || self_incident;
            if ambient_allowed {
                let period = if draw.state == TopologyEdgeState::P2p { 2.8 } else { 4.2 };
                let offset = ((draw.a.parse::<u32>().unwrap_or(0).wrapping_add(draw.b.parse::<u32>().unwrap_or(0))) % 17) as f32 / 17.0;
                let strength = if focused { 1.0 } else if focus_active { 0.22 } else if total_animated > 16 && !self_incident { 0.0 } else { 0.72 };
                if strength > 0.0 {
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
            }
        }
    }
    let hub_hot = matches!(&state.selection, Some(TopologySelection::Hub)) || hovered_hub;
    if hub_hot {
        painter.circle_filled(hub_screen, hub_radius + 10.0, with_alpha(ACCENT_TEXT, 0.10));
        painter.circle_stroke(hub_screen, hub_radius + 4.0, Stroke::new(1.6_f32, with_alpha(ACCENT_TEXT, 0.95)));
    }
    painter.circle_filled(hub_screen, hub_radius + 7.0, with_alpha(ACCENT_TEXT, 0.06));
    painter.circle_filled(hub_screen, hub_radius, SURFACE_RAISED);
    painter.circle_stroke(hub_screen, hub_radius, Stroke::new(1.2_f32, BORDER_CONTROL));
    let bolt_rect = Rect::from_center_size(hub_screen, Vec2::splat(HUB_BOLT_SIZE * if small_layout { zoom.clamp(0.7, 1.3) } else { zoom.clamp(0.5, 1.2) }));
    for pts in roster_bolt_points(bolt_rect) {
        painter.add(Shape::convex_polygon(pts, ACCENT_TEXT, Stroke::NONE));
    }
    let hub_label = Rect::from_center_size(
        Pos2::new(hub_screen.x, hub_screen.y + hub_radius + 23.0),
        Vec2::new(112.0, 38.0),
    );
    painter.rect_filled(hub_label, CornerRadius::same(RADIUS_SMALL), SURFACE_RAISED);
    painter.rect_stroke(hub_label, CornerRadius::same(RADIUS_SMALL), Stroke::new(1.0_f32, HAIRLINE), StrokeKind::Inside);
    painter.text(Pos2::new(hub_label.center().x, hub_label.center().y - 8.0), Align2::CENTER_CENTER, "Хаб комнаты", semibold_font(12.0), TEXT_SECONDARY);
    painter.text(Pos2::new(hub_label.center().x, hub_label.center().y + 8.0), Align2::CENTER_CENTER, "relay-узел", regular_font(10.0), TEXT_MUTED);
    for (node, pos) in &node_positions {
        let is_self = self_ip == Some(node.ip.as_str());
        let selected = matches!(&state.selection, Some(TopologySelection::Node(ip)) if ip == &node.ip) || hovered_node.as_deref() == Some(node.ip.as_str());
        let radius = radius_for(node);
        let dim = focus_node.as_deref().is_some_and(|ip| ip != node.ip.as_str());
        let node_alpha = if dim { 0.45 } else { 1.0 } * if live_visual { 1.0 } else { 0.55 };
        if selected {
            painter.circle_filled(*pos, radius + 10.0, with_alpha(ACCENT_TEXT, 0.10));
            painter.circle_stroke(*pos, radius + 4.5, Stroke::new(1.6_f32, with_alpha(ACCENT_TEXT, 0.95)));
        }
        painter.circle_filled(*pos, radius, with_alpha(if is_self { ACCENT } else { SURFACE_HOVER }, node_alpha));
        if !is_self {
            painter.circle_stroke(*pos, radius, Stroke::new(1.0_f32, with_alpha(BORDER_CONTROL, 0.65 * node_alpha)));
        }
        if radius >= 9.0 {
            painter.text(*pos, Align2::CENTER_CENTER, topo_initials(&node.name), semibold_font(if small_layout { 13.0 } else { 11.0 }), with_alpha(Color32::WHITE, node_alpha));
        }
        let dot = *pos + Vec2::new(radius * 0.72, radius * 0.72);
        painter.circle_filled(dot, 5.0, SURFACE_INPUT);
        painter.circle_filled(dot, 3.2, with_alpha(if node.telemetry { SUCCESS } else { TOPO_UNKNOWN }, node_alpha));
        let show_label = small_layout || (count <= 40 && zoom >= 0.58) || selected;
        if show_label {
            let mut label = topo_truncate(&node.name, if count <= 12 { 22 } else { 14 });
            if is_self { label.push_str(" · вы"); }
            painter.text(
                *pos + Vec2::new(0.0, radius + 16.0),
                Align2::CENTER_CENTER,
                label,
                if is_self { semibold_font(12.5) } else { regular_font(12.5) },
                with_alpha(if is_self { TEXT_PRIMARY } else { TEXT_SECONDARY }, node_alpha),
            );
        }
    }
    if fallback {
        let message = "Только ваши соединения · хаб не поддерживает полную телеметрию";
        let galley = painter.layout_no_wrap(message.to_string(), regular_font(10.5), TOPO_PENDING);
        let banner = Rect::from_min_size(card.left_top() + Vec2::new(34.0, 12.0), Vec2::new(galley.size().x + 16.0, 22.0));
        painter.rect_filled(banner, CornerRadius::same(RADIUS_SMALL), SURFACE_RAISED);
        painter.rect_stroke(banner, CornerRadius::same(RADIUS_SMALL), Stroke::new(1.0_f32, HAIRLINE), StrokeKind::Inside);
        painter.galley(Pos2::new(banner.left() + 8.0, banner.center().y - galley.size().y * 0.5), galley, TOPO_PENDING);
    }
    if !live_visual {
        painter.rect_filled(boundary, CornerRadius::same(RADIUS_LARGE), Color32::from_black_alpha(135));
        let message = if connected { "Связь потеряна · данные могут быть устаревшими" } else { "Комната отключена · показаны последние полученные данные" };
        painter.text(boundary.center(), Align2::CENTER_CENTER, message, semibold_font(14.0), TOPO_PENDING);
    }
}

impl RadRustApp {
    fn open_topology(&mut self, ctx: &egui::Context, room_id: String) {
        self.close_menus();
        let Some(_network) = self.model.store.networks.iter().find(|n| n.id == room_id).cloned() else {
            return;
        };
        let open_ids: Vec<String> = self
            .topology_windows
            .iter()
            .map(|window| window.room_id.clone())
            .collect();
        if topology_open_decision(&open_ids, &room_id) == TopologyOpenDecision::Focus {
            if let Some(existing) = self.topology_windows.iter().find(|window| window.room_id == room_id) {
                ctx.send_viewport_cmd_to(existing.viewport_id, ViewportCommand::Focus);
            }
            return;
        }
        let reduce = std::env::var("RADRUST_REDUCE_MOTION").is_ok_and(|v| !v.is_empty() && v != "0");
        let viewport_id = ViewportId::from_hash_of(("radrust_topology", room_id.as_str()));
        self.topology_windows.push(TopologyWindow {
            room_id: room_id.clone(),
            viewport_id,
            state: Arc::new(Mutex::new(TopologyUi::new(room_id.clone(), !reduce))),
            closed: Arc::new(AtomicBool::new(false)),
        });
        self.backend.send(BackendCmd::WatchTopology { id: room_id, enabled: true });
        ctx.request_repaint();
    }

    fn sync_topology_windows(&mut self, ctx: &egui::Context) {
        self.topology_windows.retain(|window| {
            let closed = window.closed.load(Ordering::SeqCst);
            if closed {
                return false;
            }
            let exists = self.model.store.networks.iter().any(|n| n.id == window.room_id);
            if !exists {
                self.backend.send(BackendCmd::WatchTopology {
                    id: window.room_id.clone(),
                    enabled: false,
                });
                return false;
            }
            let room_name = self
                .model
                .store
                .networks
                .iter()
                .find(|n| n.id == window.room_id)
                .map(|n| n.name.clone())
                .unwrap_or_else(|| "Комната".to_string());
            let title = format!("RadRust VPN — Топология комнаты «{room_name}»");
            let builder = ViewportBuilder::default()
                .with_title(title)
                .with_icon(radrust_icon())
                .with_inner_size([TOPOLOGY_W, WINDOW_H])
                .with_min_inner_size([TOPOLOGY_W, WINDOW_H])
                .with_resizable(false)
                .with_maximize_button(false)
                .with_decorations(false)
                .with_transparent(false)
                .with_taskbar(true);
            let handle = self.backend_handle.clone();
            let state = window.state.clone();
            let closed_flag = window.closed.clone();
            ctx.show_viewport_deferred(window.viewport_id, builder, move |child_ctx, _class| {
                render_topology_viewport(child_ctx, &handle, &state, &closed_flag);
            });
            true
        });
    }
}

fn render_topology_viewport(
    ctx: &egui::Context,
    handle: &GuiBackendHandle,
    state: &Arc<Mutex<TopologyUi>>,
    closed: &Arc<AtomicBool>,
) {
    let mut ui_state = match state.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    let room_id = ui_state.room_id.clone();
    let model = handle.model();
    if !model.store.networks.iter().any(|n| n.id == room_id) {
        if !closed.swap(true, Ordering::SeqCst) {
            handle.send(BackendCmd::WatchTopology { id: room_id, enabled: false });
        }
        ctx.send_viewport_cmd(ViewportCommand::Close);
        return;
    }
    if ctx.input(|i| i.viewport().close_requested()) {
        let already_closed = closed.swap(true, Ordering::SeqCst);
        if should_disable_topology_watch(true, already_closed, model.snapshots.contains_key(&room_id)) {
            handle.send(BackendCmd::WatchTopology { id: room_id, enabled: false });
        }
        return;
    }
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) && !ui_state.health_menu_open {
        ctx.send_viewport_cmd(ViewportCommand::Close);
        return;
    }
    let live_snapshot = model.snapshots.get(&room_id).cloned();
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
    let room_name = model.store.networks.iter().find(|n| n.id == room_id).map(|n| n.name.clone()).unwrap_or_else(|| "Комната".into());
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
        if let Some(probe) = ui_state.port.as_mut() {
            if !probe.listener_done {
                if let Some(result) = live_snapshot.as_ref().and_then(|live| live.port_check_results.iter().find(|r| r.request_id == probe.request_id && r.from_ip == probe.peer_ip)) {
                    probe.listener = Some(result.listener);
                    probe.listener_done = true;
                } else {
                    if probe.started.elapsed() > Duration::from_millis(1500) {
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
    paint_roster_titlebar(ctx, Some(&format!("Топология комнаты «{room_name}»")));
    egui::CentralPanel::default()
        .frame(Frame::new().fill(CANVAS).inner_margin(Margin::ZERO))
        .show(ctx, |ui| {
            let full = ui.available_rect_before_wrap();
            let wy = |absolute_y: f32| full.top() - TITLEBAR_H + absolute_y;
            let title_x = 20.0_f32;
            let title_y = wy(52.0);
            let subtitle_y = wy(84.0);
            let motion_rect = Rect::from_min_size(Pos2::new(full.right() - 140.0, wy(50.0)), Vec2::new(124.0, 28.0));
            if topo_motion_toggle(ui, motion_rect, ui_state.animate) {
                ui_state.animate = !ui_state.animate;
            }
            let title_text = format!("Топология комнаты «{room_name}»");
            let title_fit = roster_fit_text(ui, &title_text, semibold_font(20.0), (motion_rect.left() - 16.0 - title_x).max(120.0));
            ui.painter().text(Pos2::new(title_x, title_y), Align2::LEFT_TOP, title_fit, semibold_font(20.0), TEXT_PRIMARY);
            let freshness = match ui_state.last_update {
                Some(at) if live_visual => format!("обновлено {:.1} с назад", at.elapsed().as_secs_f32()),
                Some(at) => format!("последние данные {:.0} с назад", at.elapsed().as_secs_f32().max(1.0)),
                None => "ожидаем данные".to_string(),
            };
            let subtitle = match topo_snapshot.as_ref().map(|s| s.counts()) {
                Some(counts) => {
                    let confirmed = counts.p2p + counts.relay;
                    format!(
                        "{} {} · {} {} · {}",
                        counts.nodes,
                        peers_word(counts.nodes),
                        confirmed,
                        topo_confirmed_edges_label(confirmed),
                        freshness
                    )
                }
                None => freshness,
            };
            let subtitle_fit = roster_fit_text(ui, &subtitle, regular_font(12.0), (motion_rect.left() - 12.0 - title_x).max(160.0));
            ui.painter().text(Pos2::new(title_x, subtitle_y), Align2::LEFT_TOP, subtitle_fit, regular_font(12.0), if live_visual { TEXT_SECONDARY } else { TOPO_PENDING });
            let header_divider = Rect::from_min_max(Pos2::new(full.left() + 16.0, wy(108.0)), Pos2::new(full.right() - 16.0, wy(108.0) + 1.0));
            ui.painter().rect_filled(header_divider, CornerRadius::ZERO, HAIRLINE);
            let graph_card = Rect::from_min_size(Pos2::new(full.left() + 16.0, wy(124.0)), Vec2::new(568.0, 472.0));
            let health_area = Rect::from_min_max(
                Pos2::new(full.right() - 16.0 - 304.0, wy(124.0)),
                Pos2::new(full.right() - 16.0, wy(286.0)),
            );
            let inspector_card = Rect::from_min_size(Pos2::new(health_area.left(), wy(296.0)), Vec2::new(304.0, 206.0));
            let tcp_card = Rect::from_min_size(Pos2::new(health_area.left(), wy(508.0)), Vec2::new(304.0, 130.0));
            paint_topology_graph(
                ui,
                &mut ui_state,
                graph_card,
                topo_snapshot.as_ref(),
                self_ip.as_deref(),
                fallback,
                live_visual,
                connected,
                &room_name,
            );
            paint_topology_health(ui, health_area, &mut ui_state, &health, &room_id);
            paint_topology_inspector(ui, inspector_card, topo_snapshot.as_ref(), &ui_state.selection, self_ip.as_deref(), &health);
            let tcp_peer: Option<String> = match &ui_state.selection {
                Some(TopologySelection::Node(ip))
                    if connected
                        && topo_snapshot.as_ref().is_some_and(|s| s.node(ip).is_some())
                        && self_ip.as_deref() != Some(ip.as_str()) =>
                {
                    Some(ip.clone())
                }
                _ => None,
            };
            if let Some(ip) = tcp_peer.as_deref() {
                let node = topo_snapshot.as_ref().and_then(|s| s.node(ip));
                paint_topology_tcp(ui, tcp_card, &mut ui_state, &room_id, ip, node, live_snapshot.as_ref(), handle);
            }
            let footer_hint = if tcp_peer.is_some() {
                "Активные проверки выполняются на выбранном участнике"
            } else {
                "Это ваш клиент · активные проверки выполняются на выбранном участнике"
            };
            let footer_fit = roster_fit_text(ui, footer_hint, regular_font(10.0), full.width() - 32.0);
            ui.painter().text(Pos2::new(full.left() + 16.0, wy(642.0)), Align2::LEFT_TOP, footer_fit, regular_font(10.0), TEXT_MUTED);
        });
    if ui_state.animate && live_visual && ctx.input(|i| i.focused) {
        ctx.request_repaint_after(Duration::from_millis(16));
    } else {
        ctx.request_repaint_after(Duration::from_millis(200));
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TopologyOpenDecision {
    Open,
    Focus,
}

fn topology_open_decision(open_room_ids: &[String], room_id: &str) -> TopologyOpenDecision {
    if open_room_ids.iter().any(|id| id == room_id) {
        TopologyOpenDecision::Focus
    } else {
        TopologyOpenDecision::Open
    }
}

fn should_disable_topology_watch(
    close_requested: bool,
    already_closed: bool,
    room_has_snapshot: bool,
) -> bool {
    close_requested && !already_closed && room_has_snapshot
}

#[cfg(test)]
mod topology_tests {
    use super::*;

    #[test]
    fn topology_windows_open_once_per_room_and_focus_existing() {
        let open = vec!["Студия".to_string(), "Работа".to_string()];
        assert_eq!(topology_open_decision(&open, "Студия"), TopologyOpenDecision::Focus);
        assert_eq!(topology_open_decision(&open, "Работа"), TopologyOpenDecision::Focus);
        assert_eq!(topology_open_decision(&open, "Тестовая сеть"), TopologyOpenDecision::Open);
        assert_eq!(topology_open_decision(&[], "Студия"), TopologyOpenDecision::Open);
    }

    #[test]
    fn topology_watch_disables_once_for_an_active_room_on_close() {
        assert!(should_disable_topology_watch(true, false, true));
        assert!(!should_disable_topology_watch(true, true, true));
        assert!(!should_disable_topology_watch(true, false, false));
        assert!(!should_disable_topology_watch(false, false, true));
    }

    #[test]
    fn confirmed_edges_phrase_matches_one_two_and_five_edges() {
        assert_eq!(topo_confirmed_edges_label(1), "подтверждённое ребро");
        assert_eq!(topo_confirmed_edges_label(2), "подтверждённых ребра");
        assert_eq!(topo_confirmed_edges_label(5), "подтверждённых рёбер");
    }
}
