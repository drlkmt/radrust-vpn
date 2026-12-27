// Live room graph. Kept in its own include to leave the main window readable.
// Data is truthful self-report aggregation from topology.rs; rendering here
// only visualises it, never invents an edge or a latency sample.

#[derive(Clone, Debug, PartialEq, Eq)]
enum TopologySelection { Node(String), Edge(String, String) }

struct TopologyUi {
    room_id: String,
    snapshot: Option<TopologySnapshot>,
    selection: Option<TopologySelection>,
    last_update: Option<Instant>,
    zoom: f32,
    pan: Vec2,
    animate: bool,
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
    let mut nodes = vec![TopologyNode { ip: own_ip.to_string(), name: snap.display_name.clone(), connected_at_ms: snap.connected_since_ms.unwrap_or(0), telemetry: true, report_age_ms: Some(0) }];
    let mut edges = Vec::new();
    for peer in &snap.peers {
        nodes.push(TopologyNode { ip: peer.ip.clone(), name: peer.name.clone(), connected_at_ms: peer.connected_at_ms, telemetry: false, report_age_ms: None });
        let direct = peer.mode == "direct";
        let route = if direct { TopologyRoute::Direct } else { TopologyRoute::Relay };
        let latency = if peer.latency_route == Some(route) { peer.latency_ms } else { None };
        let sample = TopologyEdgeSample { route, latency_ms: latency, jitter_ms: latency.and_then(|_| jitter_from_history(&peer.latency_history)), report_age_ms: 0 };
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

impl RadRustApp {
    fn open_topology(&mut self, ctx: &egui::Context, room_id: String) {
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
            });
        }
        self.modal = Modal::Topology(room_id.clone());
        self.backend.send(BackendCmd::WatchTopology { id: room_id, enabled: true });
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(Vec2::new(920.0, WINDOW_H)));
        ctx.request_repaint();
    }

    fn close_topology(&mut self, ctx: &egui::Context) {
        if let Some(ui) = self.topology_ui.take() {
            if self.model.snapshots.contains_key(&ui.room_id) {
                self.backend.send(BackendCmd::WatchTopology { id: ui.room_id, enabled: false });
            }
        }
        if matches!(self.modal, Modal::Topology(_)) { self.modal = Modal::None; }
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(Vec2::new(WINDOW_W, WINDOW_H)));
        ctx.request_repaint();
    }
}

impl RadRustApp {
    fn render_topology(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.close_topology(ctx);
            return;
        }
        let Some(mut ui_state) = self.topology_ui.take() else {
            if let Modal::Topology(_) = &self.modal { self.modal = Modal::None; }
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
        #[cfg(debug_assertions)]
        if ui_state.selection.is_none() {
            if let (Ok(spec), Some(snapshot)) = (std::env::var("RADRUST_GUI_DEBUG_TOPOLOGY_SELECT"), topo_snapshot.as_ref()) {
                ui_state.selection = match spec.as_str() {
                    "self" => self_ip.clone().map(TopologySelection::Node),
                    "p2p" | "relay" | "unknown" => {
                        let wanted = match spec.as_str() { "p2p" => TopologyEdgeState::P2p, "relay" => TopologyEdgeState::Relay, _ => TopologyEdgeState::Unknown };
                        snapshot.edges.iter().find(|edge| edge.state == wanted).map(|edge| TopologySelection::Edge(edge.a_ip.clone(), edge.b_ip.clone()))
                    }
                    other => other.strip_prefix("node:").map(|ip| TopologySelection::Node(ip.to_string())),
                };
            }
        }
        let live_data = connected && supported && topo_snapshot.is_some();
        let live_visual = live_data || fallback;
        let mut close_requested = false;
        egui::CentralPanel::default()
            .frame(Frame::new().fill(CANVAS).inner_margin(Margin::symmetric(16, 12)))
            .show(ctx, |ui| {
                let full = ui.available_rect_before_wrap();
                let header = Rect::from_min_size(full.min, Vec2::new(full.width(), 34.0));
                let back_rect = Rect::from_min_size(header.min, Vec2::new(86.0, 32.0));
                let back_resp = ui.interact(back_rect, Id::new("topo_back"), Sense::click());
                if back_resp.hovered() { ui.painter().rect_filled(back_rect, CornerRadius::same(RADIUS_SMALL), SURFACE_HOVER); }
                ui.painter().text(back_rect.center(), Align2::CENTER_CENTER, "← Назад", regular_font(12.5), if back_resp.hovered() { TEXT_PRIMARY } else { TEXT_SECONDARY });
                if back_resp.on_hover_cursor(CursorIcon::PointingHand).clicked() { close_requested = true; }
                let title_pos = Pos2::new(header.left() + 104.0, header.center().y);
                let title_galley = ui.painter().layout_no_wrap("Топология сети".to_string(), semibold_font(18.0), TEXT_PRIMARY);
                let title_w = title_galley.size().x;
                ui.painter().galley(Pos2::new(title_pos.x, title_pos.y - title_galley.size().y / 2.0), title_galley, TEXT_PRIMARY);
                ui.painter().text(Pos2::new(title_pos.x + title_w + 14.0, title_pos.y), Align2::LEFT_CENTER, topo_truncate(&room_name, 30), regular_font(13.0), TEXT_MUTED);
                let mut right = header.right();
                let animate_rect = Rect::from_min_size(Pos2::new(right - 132.0, header.center().y - 15.0), Vec2::new(132.0, 30.0));
                let animate_resp = ui.interact(animate_rect, Id::new("topo_motion"), Sense::click());
                if animate_resp.hovered() { ui.painter().rect_filled(animate_rect, CornerRadius::same(RADIUS_SMALL), SURFACE_HOVER); }
                ui.painter().text(animate_rect.center(), Align2::CENTER_CENTER, if ui_state.animate { "Движение: вкл" } else { "Движение: пауза" }, regular_font(11.0), if animate_resp.hovered() { TEXT_PRIMARY } else { TEXT_SECONDARY });
                if animate_resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text("Пауза оставляет цвета, пунктир и все данные; отключает только бегущие импульсы").clicked() { ui_state.animate = !ui_state.animate; }
                right = animate_rect.left() - 8.0;
                if ui_state.zoom != 1.0 || ui_state.pan != Vec2::ZERO {
                    let fit_rect = Rect::from_min_size(Pos2::new(right - 82.0, header.center().y - 15.0), Vec2::new(82.0, 30.0));
                    let fit_resp = ui.interact(fit_rect, Id::new("topo_fit"), Sense::click());
                    if fit_resp.hovered() { ui.painter().rect_filled(fit_rect, CornerRadius::same(RADIUS_SMALL), SURFACE_HOVER); }
                    ui.painter().text(fit_rect.center(), Align2::CENTER_CENTER, "Поместить", regular_font(11.0), if fit_resp.hovered() { TEXT_PRIMARY } else { TEXT_SECONDARY });
                    if fit_resp.on_hover_cursor(CursorIcon::PointingHand).clicked() { ui_state.zoom = 1.0; ui_state.pan = Vec2::ZERO; }
                    right = fit_rect.left() - 8.0;
                }
                let freshness = match ui_state.last_update {
                    Some(at) if live_visual => format!("обновлено {:.1} с назад", at.elapsed().as_secs_f32()),
                    Some(at) => format!("последние данные {:.0} с назад", at.elapsed().as_secs_f32().max(1.0)),
                    None => "ожидаем данные".to_string(),
                };
                ui.painter().text(Pos2::new(right - 4.0, header.center().y), Align2::RIGHT_CENTER, freshness, regular_font(10.5), if live_visual { TEXT_MUTED } else { TOPO_PENDING });

                let inspector_h = 108.0;
                let inspector = Rect::from_min_max(Pos2::new(full.left(), full.bottom() - inspector_h), full.max);
                let canvas = Rect::from_min_max(Pos2::new(full.left(), header.bottom() + 10.0), Pos2::new(full.right(), inspector.top() - 10.0));
                ui.painter().rect_filled(canvas, CornerRadius::same(RADIUS_MEDIUM), SURFACE_INPUT);
                ui.painter().rect_filled(inspector, CornerRadius::same(RADIUS_MEDIUM), SURFACE);
                let mut gy = canvas.top() + 18.0;
                while gy < canvas.bottom() - 8.0 {
                    let mut gx = canvas.left() + 18.0;
                    while gx < canvas.right() - 8.0 {
                        ui.painter().circle_filled(Pos2::new(gx, gy), 1.0, with_alpha(TEXT_MUTED, 0.12));
                        gx += 24.0;
                    }
                    gy += 24.0;
                }
                let Some(snapshot) = topo_snapshot.as_ref() else {
                    let message = if connected && !supported { "Хаб не поддерживает полную телеметрию" } else if connected { "Собираем данные о связях…" } else { "Комната не подключена" };
                    ui.painter().text(canvas.center(), Align2::CENTER_CENTER, message, semibold_font(15.0), TEXT_SECONDARY);
                    let sub = if connected && !supported { "Обновите хаб RadRust до версии с поддержкой топологии. Локальные данные появятся автоматически." } else if connected { "Клиенты сообщают свои маршруты и RTT. Обычно это занимает меньше секунды." } else { "Откройте топологию подключённой комнаты." };
                    ui.painter().text(canvas.center() + Vec2::new(0.0, 24.0), Align2::CENTER_CENTER, sub, regular_font(11.5), TEXT_MUTED);
                    self.topology_ui = Some(ui_state);
                    if close_requested { self.close_topology(ctx); }
                    return;
                };
                let mut ordered: Vec<&TopologyNode> = snapshot.nodes.iter().collect();
                let self_key = self_ip.clone();
                ordered.sort_by_key(|n| (Some(&n.ip) != self_key.as_ref(), n.ip.parse::<u32>().unwrap_or(u32::MAX)));
                let count = ordered.len();
                let local_positions = radial_layout(count, canvas.width(), canvas.height(), 0.45);
                let hub_world = Vec2::new(canvas.width() * 0.5, canvas.height() * 0.45);
                let hub_screen = canvas.min + hub_world + ui_state.pan;
                let to_screen = |p: (f32, f32)| -> Pos2 {
                    let delta = Vec2::new(p.0, p.1) - hub_world;
                    hub_screen + delta * ui_state.zoom
                };
                let mut node_positions: Vec<(&TopologyNode, Pos2)> = Vec::with_capacity(count);
                for (node, local) in ordered.iter().zip(local_positions.iter()) {
                    node_positions.push((node, to_screen(*local)));
                }
                let canvas_response = ui.interact(canvas, Id::new("topo_canvas"), Sense::click_and_drag());
                let pointer = canvas_response.hover_pos();
                let mut hovered_node: Option<String> = None;
                let mut hovered_edge: Option<(String, String)> = None;
                if let Some(p) = pointer {
                    let mut best = f32::INFINITY;
                    for (node, pos) in &node_positions {
                        let d = p.distance(*pos);
                        if d <= 27.0 && d < best { best = d; hovered_node = Some(node.ip.clone()); }
                    }
                }
                let mut draws: Vec<EdgeDraw> = Vec::with_capacity(snapshot.edges.len());
                for (index, edge) in snapshot.edges.iter().enumerate() {
                    let Some(a_pos) = node_positions.iter().find(|(n, _)| n.ip == edge.a_ip).map(|(_, p)| *p) else { continue };
                    let Some(b_pos) = node_positions.iter().find(|(n, _)| n.ip == edge.b_ip).map(|(_, p)| *p) else { continue };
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
                    if hovered_node.is_none() {
                        let mut best = 8.0_f32;
                        for draw in &draws {
                            let d = distance_to_polyline(p, &draw.points);
                            if d < best { best = d; hovered_edge = Some((draw.a.clone(), draw.b.clone())); }
                        }
                    }
                }
                if canvas_response.clicked() {
                    if let Some(node) = &hovered_node {
                        ui_state.selection = Some(TopologySelection::Node(node.clone()));
                    } else if let Some((a, b)) = &hovered_edge {
                        ui_state.selection = Some(TopologySelection::Edge(a.clone(), b.clone()));
                    } else {
                        ui_state.selection = None;
                    }
                }
                if canvas_response.double_clicked() { ui_state.zoom = 1.0; ui_state.pan = Vec2::ZERO; }
                if canvas_response.dragged() { ui_state.pan += canvas_response.drag_delta(); }
                if canvas_response.hovered() {
                    let scroll = ui.input(|i| i.smooth_scroll_delta.y);
                    if scroll.abs() > 0.01 {
                        let old = ui_state.zoom;
                        let new = (old * (1.0 + scroll * 0.0015)).clamp(0.65, 2.4);
                        if let Some(p) = pointer {
                            let rel = p - hub_screen;
                            ui_state.pan += rel - rel * (new / old);
                        }
                        ui_state.zoom = new;
                    }
                }
                if hovered_node.is_some() || hovered_edge.is_some() { ctx.set_cursor_icon(if canvas_response.dragged() { CursorIcon::Grabbing } else { CursorIcon::PointingHand }); }
                else if canvas_response.dragged() { ctx.set_cursor_icon(CursorIcon::Grabbing); }
                let focus_node: Option<String> = match &ui_state.selection {
                    Some(TopologySelection::Node(ip)) => Some(ip.clone()),
                    _ => hovered_node.clone(),
                };
                let focus_edge: Option<(String, String)> = if focus_node.is_some() { None } else if let Some(e) = &hovered_edge { Some(e.clone()) } else if let Some(TopologySelection::Edge(a, b)) = &ui_state.selection { Some((a.clone(), b.clone())) } else { None };
                let focus_node_ref = focus_node.as_deref();
                let time = ctx.input(|i| i.time) as f32;
                let painter = ui.painter_at(canvas);
                let animated_edge_count = draws.iter().filter(|d| matches!(d.state, TopologyEdgeState::P2p | TopologyEdgeState::Relay)).count();
                for draw in &draws {
                    let incident_node = focus_node_ref.is_none_or(|ip| draw.a == ip || draw.b == ip);
                    let incident_edge = focus_edge.as_ref().is_none_or(|(a, b)| (&draw.a == a && &draw.b == b) || (&draw.a == b && &draw.b == a));
                    let focused = (focus_node.is_some() || focus_edge.is_some()) && incident_node && incident_edge;
                    let dimmed = (focus_node.is_some() || focus_edge.is_some()) && !focused;
                    let mut alpha = topology_state_alpha(draw.state);
                    if dimmed { alpha *= 0.18; }
                    if !live_visual { alpha *= 0.45; }
                    let color = with_alpha(draw.color, alpha);
                    let width: f32 = match draw.state { TopologyEdgeState::P2p | TopologyEdgeState::Relay => 1.7, TopologyEdgeState::Switching => 1.45, _ => 1.2 };
                    let width = if focused { width + 0.8 } else { width };
                    let pattern = match draw.state { TopologyEdgeState::P2p => "solid", TopologyEdgeState::Relay | TopologyEdgeState::Switching => "dashed", _ => "dotted" };
                    if focused { stroke_pattern(&painter, &draw.points, Stroke::new(width + 5.0, with_alpha(draw.color, 0.11)), pattern); }
                    stroke_pattern(&painter, &draw.points, Stroke::new(width, color), pattern);
                    if !live_visual || !ui_state.animate || draw.total <= 1.0 { continue; }
                    let self_incident = draw.a == self_ip.as_deref().unwrap_or("") || draw.b == self_ip.as_deref().unwrap_or("");
                    let ambient_allowed = animated_edge_count <= 16 || self_incident;
                    if !ambient_allowed { continue; }
                    let period = match draw.state { TopologyEdgeState::P2p => 2.8, TopologyEdgeState::Relay => 4.2, TopologyEdgeState::Switching => 3.8, TopologyEdgeState::DirectUnconfirmed => 4.8, TopologyEdgeState::RelayUnconfirmed => 5.4, TopologyEdgeState::Unknown => continue };
                    let offset = ((draw.a.parse::<u32>().unwrap_or(0).wrapping_add(draw.b.parse::<u32>().unwrap_or(0))) % 17) as f32 / 17.0;
                    let strength = if focused { 1.0 } else if focus_node.is_some() || focus_edge.is_some() { 0.22 } else if animated_edge_count > 16 && !self_incident { 0.0 } else { 0.72 };
                    if strength <= 0.0 { continue; }
                    let radius = if draw.state == TopologyEdgeState::P2p { 2.35 } else { 1.9 };
                    let paths: &[f32] = if draw.state == TopologyEdgeState::P2p { &[0.0, 0.5] } else { &[0.0] };
                    for (pi, base) in paths.iter().enumerate() {
                        let phase = (time / period + offset + base).fract();
                        let t = if pi == 1 { 1.0 - phase } else { phase };
                        let pos = point_at_distance(&draw.points, &draw.lengths, draw.total * t);
                        painter.circle_filled(pos, radius * 2.8, with_alpha(draw.color, 0.10 * strength));
                        painter.circle_filled(pos, radius, with_alpha(draw.color, 0.95 * strength));
                    }
                }
                let hub_radius = 24.0_f32;
                painter.circle_filled(hub_screen, hub_radius + 7.0, with_alpha(ACCENT_TEXT, 0.06));
                painter.circle_filled(hub_screen, hub_radius, SURFACE_RAISED);
                painter.circle_stroke(hub_screen, hub_radius, Stroke::new(1.2_f32, BORDER_CONTROL));
                let bolt = [hub_screen + Vec2::new(1.0, -11.0), hub_screen + Vec2::new(-7.0, 2.0), hub_screen + Vec2::new(-1.0, 2.0), hub_screen + Vec2::new(-2.0, 11.0), hub_screen + Vec2::new(8.0, -3.0), hub_screen + Vec2::new(2.0, -3.0)];
                let mut outline = bolt.to_vec(); outline.push(bolt[0]); painter.add(Shape::line(outline, Stroke::new(1.6_f32, ACCENT_TEXT)));
                let hub_label = live_snapshot.as_ref().and_then(|s| s.hub_name.clone()).unwrap_or_else(|| "Хаб".into());
                let hub_label = topo_truncate(&hub_label, 20);
                let name_galley = painter.layout_no_wrap(hub_label, semibold_font(11.0), TEXT_SECONDARY);
                let role_galley = painter.layout_no_wrap("relay-узел".to_string(), regular_font(9.8), TEXT_MUTED);
                let badge_w = name_galley.size().x.max(role_galley.size().x) + 18.0;
                let badge = Rect::from_center_size(hub_screen + Vec2::new(0.0, hub_radius + 16.0), Vec2::new(badge_w, 36.0));
                painter.rect_filled(badge, CornerRadius::same(RADIUS_SMALL), SURFACE_INPUT);
                let name_pos = Pos2::new(badge.center().x - name_galley.size().x * 0.5, badge.top() + 10.5 - name_galley.size().y * 0.5);
                painter.galley(name_pos, name_galley, TEXT_SECONDARY);
                let role_pos = Pos2::new(badge.center().x - role_galley.size().x * 0.5, badge.top() + 25.0 - role_galley.size().y * 0.5);
                painter.galley(role_pos, role_galley, TEXT_MUTED);
                for (node, pos) in &node_positions {
                    let is_self = self_ip.as_deref() == Some(node.ip.as_str());
                    let selected = matches!(&ui_state.selection, Some(TopologySelection::Node(ip)) if ip == &node.ip) || hovered_node.as_deref() == Some(node.ip.as_str());
                    let radius = if is_self { 21.0 } else { 18.0 };
                    let dim = (focus_node.is_some() && focus_node.as_deref() != Some(node.ip.as_str())) || (focus_edge.is_some() && !draws.iter().any(|d| (d.a == node.ip || d.b == node.ip) && focus_edge.as_ref().is_some_and(|(a,b)| (&d.a==a && &d.b==b)||(&d.a==b && &d.b==a))));
                    let node_alpha = if dim { 0.42 } else { 1.0 } * if live_visual { 1.0 } else { 0.55 };
                    if selected {
                        painter.circle_filled(*pos, radius + 9.0, with_alpha(ACCENT_TEXT, 0.10));
                        painter.circle_stroke(*pos, radius + 4.0, Stroke::new(1.5_f32, with_alpha(ACCENT_TEXT, 0.95)));
                    }
                    painter.circle_filled(*pos, radius, with_alpha(if is_self { ACCENT } else { SURFACE_HOVER }, node_alpha));
                    if !is_self { painter.circle_stroke(*pos, radius, Stroke::new(1.0_f32, with_alpha(BORDER_CONTROL, 0.55 * node_alpha))); }
                    painter.text(*pos, Align2::CENTER_CENTER, topo_initials(&node.name), semibold_font(if is_self { 11.5 } else { 10.5 }), with_alpha(Color32::WHITE, node_alpha));
                    let dot = *pos + Vec2::new(radius * 0.72, radius * 0.72);
                    painter.circle_filled(dot, 4.3, SURFACE_INPUT);
                    painter.circle_filled(dot, 3.0, with_alpha(if node.telemetry { SUCCESS } else { TOPO_UNKNOWN }, node_alpha));
                    let show_label = count <= 16 || is_self || selected;
                    if show_label {
                        let mut label = topo_truncate(&node.name, if count <= 12 { 18 } else { 12 });
                        if is_self { label.push_str(" · вы"); }
                        painter.text(*pos + Vec2::new(0.0, radius + 15.0), Align2::CENTER_CENTER, label, if is_self { semibold_font(11.5) } else { regular_font(11.5) }, with_alpha(if is_self { TEXT_PRIMARY } else { TEXT_SECONDARY }, node_alpha));
                    }
                }
                let mut lx = canvas.left() + 14.0;
                let ly = canvas.top() + 16.0;
                for (color, pattern, label) in [(TOPO_P2P, "solid", "P2P подтверждён"), (TOPO_RELAY, "dashed", "relay через хаб"), (TOPO_PENDING, "dashed", "переключение"), (TOPO_UNKNOWN, "dotted", "нет данных")] {
                    let pts = vec![Pos2::new(lx, ly), Pos2::new(lx + 24.0, ly)];
                    if pattern == "solid" {
                        painter.add(Shape::line(pts, Stroke::new(1.8_f32, with_alpha(color, 0.9))));
                    } else if pattern == "dotted" {
                        for dx in [0.0, 8.0, 16.0, 24.0] { painter.circle_filled(Pos2::new(lx + dx, ly), 1.25, with_alpha(color, 0.9)); }
                    } else {
                        stroke_pattern(&painter, &pts, Stroke::new(1.4_f32, with_alpha(color, 0.9)), pattern);
                    }
                    let galley = painter.layout_no_wrap(label.to_string(), regular_font(10.0), TEXT_SECONDARY);
                    let w = galley.size().x;
                    painter.galley(Pos2::new(lx + 30.0, ly - galley.size().y / 2.0), galley, TEXT_SECONDARY);
                    lx += 30.0 + w + 17.0;
                }
                if fallback { painter.text(canvas.left_top() + Vec2::new(14.0, 40.0), Align2::LEFT_TOP, "Только ваши соединения · хаб не поддерживает полную телеметрию", regular_font(11.0), TOPO_PENDING); }
                if !live_visual {
                    painter.rect_filled(canvas, CornerRadius::same(RADIUS_MEDIUM), Color32::from_black_alpha(135));
                    let message = if connected { "Связь потеряна · данные могут быть устаревшими" } else { "Комната отключена · показаны последние полученные данные" };
                    painter.text(canvas.center(), Align2::CENTER_CENTER, message, semibold_font(14.0), TOPO_PENDING);
                }
                let detail: Option<TopologySelection> = match (&hovered_node, &hovered_edge, &ui_state.selection) {
                    (Some(ip), _, _) => Some(TopologySelection::Node(ip.clone())),
                    (_, Some((a, b)), _) => Some(TopologySelection::Edge(a.clone(), b.clone())),
                    (_, _, sel) => sel.clone(),
                };
                let ipaint = ui.painter_at(inspector);
                let left = inspector.left() + 16.0;
                let mut line_y = inspector.top() + 21.0;
                let name_of = |ip: &str| snapshot.node(ip).map(|n| n.name.clone()).unwrap_or_else(|| ip.to_string());
                let has_detail = detail.is_some();
                match detail {
                    Some(TopologySelection::Node(ip)) => {
                        let node = snapshot.node(&ip);
                        let title = format!("{}{}", topo_truncate(&name_of(&ip), 30), if self_ip.as_deref() == Some(ip.as_str()) { " · это вы" } else { "" });
                        ipaint.text(Pos2::new(left, line_y), Align2::LEFT_CENTER, title, semibold_font(13.5), TEXT_PRIMARY);
                        ipaint.text(Pos2::new(inspector.right() - 16.0, line_y), Align2::RIGHT_CENTER, &ip, FontId::monospace(11.5), TEXT_SECONDARY);
                        line_y += 23.0;
                        let incident: Vec<&TopologyEdge> = snapshot.edges.iter().filter(|e| e.involves(&ip)).collect();
                        let p2p = incident.iter().filter(|e| e.state == TopologyEdgeState::P2p).count();
                        let relay = incident.iter().filter(|e| e.state == TopologyEdgeState::Relay).count();
                        let pending = incident.len().saturating_sub(p2p + relay);
                        let mut samples = Vec::new();
                        let mut jitters = Vec::new();
                        for edge in &incident {
                            if !edge.state.is_confirmed() { continue; }
                            for sample in [&edge.a_to_b, &edge.b_to_a].into_iter().flatten() {
                                if let Some(v) = sample.latency_ms { samples.push(v); }
                                if let Some(v) = sample.jitter_ms { jitters.push(v); }
                            }
                        }
                        let stats = match node {
                            Some(n) if !n.telemetry => "Старый клиент · телеметрия недоступна".to_string(),
                            Some(n) if n.report_age_ms.is_none() => "Отчёт ещё не получен".to_string(),
                            Some(n) => format!("P2P подтверждено: {p2p} · relay: {relay} · без подтверждения: {pending} · отчёт {:.1} с назад", n.report_age_ms.unwrap_or(0) as f32 / 1000.0),
                            None => "Узел уже покинул комнату".to_string(),
                        };
                        ipaint.text(Pos2::new(left, line_y), Align2::LEFT_CENTER, stats, regular_font(11.8), TEXT_SECONDARY);
                        line_y += 21.0;
                        let rtt = if let (Some(min), Some(max)) = (samples.iter().min(), samples.iter().max()) {
                            format!("RTT подтверждённых связей: {}–{} мс · jitter до {} мс", rtt_text(*min), rtt_text(*max), jitters.iter().copied().max().unwrap_or(0))
                        } else { "RTT: пока нет подтверждённых выборок".to_string() };
                        ipaint.text(Pos2::new(left, line_y), Align2::LEFT_CENTER, rtt, regular_font(11.5), TEXT_SECONDARY);
                        line_y += 21.0;
                        ipaint.text(Pos2::new(left, line_y), Align2::LEFT_CENTER, "Нажмите узел, чтобы закрепить выбор · клик по фону снимает", regular_font(10.5), TEXT_MUTED);
                    }
                    Some(TopologySelection::Edge(a, b)) => {
                        let state = snapshot.edge(&a, &b).map(|e| e.state).unwrap_or(TopologyEdgeState::Unknown);
                        let color = topology_state_color(state);
                        let title = format!("{} ↔ {}", topo_truncate(&name_of(&a), 22), topo_truncate(&name_of(&b), 22));
                        ipaint.circle_filled(Pos2::new(left + 4.0, line_y), 3.5, color);
                        ipaint.text(Pos2::new(left + 16.0, line_y), Align2::LEFT_CENTER, title, semibold_font(13.5), TEXT_PRIMARY);
                        ipaint.text(Pos2::new(inspector.right() - 16.0, line_y), Align2::RIGHT_CENTER, topology_state_label(state), regular_font(11.2), if state == TopologyEdgeState::Unknown { TEXT_SECONDARY } else { color });
                        line_y += 23.0;
                        if let Some(edge) = snapshot.edge(&a, &b) {
                            for (from, to, sample) in [(&a, &b, &edge.a_to_b), (&b, &a, &edge.b_to_a)] {
                                let text = match sample {
                                    Some(s) => {
                                        let route = if s.route == TopologyRoute::Direct { "P2P" } else { "relay" };
                                        format!("{} → {}: {} · RTT {} · jitter {} · отчёт {:.1} с", topo_truncate(&name_of(from), 16), topo_truncate(&name_of(to), 16), route, sample_ms(s.latency_ms), sample_ms(s.jitter_ms), s.report_age_ms as f32 / 1000.0)
                                    }
                                    None => format!("{} → {}: нет свежих данных", topo_truncate(&name_of(from), 16), topo_truncate(&name_of(to), 16)),
                                };
                                ipaint.text(Pos2::new(left, line_y), Align2::LEFT_CENTER, text, regular_font(11.5), TEXT_SECONDARY);
                                line_y += 20.0;
                            }
                        } else {
                            ipaint.text(Pos2::new(left, line_y), Align2::LEFT_CENTER, "Эта связь больше не присутствует в снимке", regular_font(11.5), TEXT_SECONDARY);
                            line_y += 20.0;
                        }
                        ipaint.text(Pos2::new(left, line_y), Align2::LEFT_CENTER, "Самоотчёт клиентов RadRust · relay RTT включает оба плеча до хаба", regular_font(10.5), TEXT_MUTED);
                    }
                    None => {
                        let counts = snapshot.counts();
                        let peer_count = counts.nodes.saturating_sub(1);
                        let headline = if fallback { "Ваши соединения · полный граф недоступен со старым хабом".to_string() } else { format!("{} {} · {} P2P · {} relay", peer_count, peers_word(peer_count), counts.p2p, counts.relay) };
                        ipaint.text(Pos2::new(left, line_y), Align2::LEFT_CENTER, headline, semibold_font(13.5), TEXT_PRIMARY);
                        line_y += 23.0;
                        let mut extras = Vec::new();
                        if counts.switching > 0 { extras.push(format!("{} переключается", counts.switching)); }
                        if counts.unconfirmed > 0 { extras.push(format!("{} без подтверждения", counts.unconfirmed)); }
                        if counts.unknown > 0 { extras.push(format!("{} без данных", counts.unknown)); }
                        let median = snapshot.median_confirmed_rtt_ms().map(|ms| format!("{} мс", rtt_text(ms))).unwrap_or_else(|| "—".into());
                        let stats = format!("Медиана RTT подтверждённых связей: {median}{}", if extras.is_empty() { String::new() } else { format!(" · {}", extras.join(" · ")) });
                        ipaint.text(Pos2::new(left, line_y), Align2::LEFT_CENTER, stats, regular_font(11.8), TEXT_SECONDARY);
                        line_y += 21.0;
                        let hint = if fallback { "Обновите хаб для графа всей комнаты. Показаны только ваши маршруты." } else { "Наведите или нажмите узел/связь для подробностей · колесо — масштаб · перетаскивание — сдвиг" };
                        ipaint.text(Pos2::new(left, line_y), Align2::LEFT_CENTER, hint, regular_font(10.5), TEXT_MUTED);
                    }
                }
                if has_detail {
                    ipaint.text(Pos2::new(inspector.right() - 16.0, inspector.bottom() - 14.0), Align2::RIGHT_CENTER, "Данные клиентов RadRust · P2P подтверждается с обеих сторон", regular_font(9.8), TEXT_MUTED);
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
