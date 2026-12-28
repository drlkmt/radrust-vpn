// Главный экран «Списка»: профиль, тулбар, комнаты, участники и инлайн-действия.

fn paint_room_chevron(painter: &Painter, center: Pos2, expanded: bool, color: Color32) {
    let stroke = Stroke::new(1.5_f32, color);
    if expanded {
        painter.line_segment([center + Vec2::new(-4.0, -2.0), center + Vec2::new(0.0, 2.5)], stroke);
        painter.line_segment([center + Vec2::new(0.0, 2.5), center + Vec2::new(4.0, -2.0)], stroke);
    } else {
        painter.line_segment([center + Vec2::new(-2.0, -4.0), center + Vec2::new(2.5, 0.0)], stroke);
        painter.line_segment([center + Vec2::new(2.5, 0.0), center + Vec2::new(-2.0, 4.0)], stroke);
    }
}

fn roster_hairline(ui: &mut Ui, width: f32, alpha: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width.max(0.0), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::ZERO, with_alpha(HAIRLINE, alpha));
}

impl RadRustApp {
    fn profile_room_ip(&self) -> Option<String> {
        if let Some(id) = self.expanded_room.as_deref() {
            if let Some(s) = self.model.snapshots.get(id) {
                if s.state == "connected" {
                    if let Some(ip) = &s.assigned_ip {
                        return Some(ip.clone());
                    }
                }
            }
        }
        self.room_order
            .iter()
            .filter_map(|id| self.model.snapshots.get(id))
            .find(|s| s.state == "connected")
            .and_then(|s| s.assigned_ip.clone())
    }

    fn profile_note(&self) -> String {
        if !self.model.can_wintun {
            if !self.model.elevated {
                "Запущено без прав администратора: доступны участники без IP-трафика. Для полноценного VPN перезапустите EXE от имени администратора.".to_string()
            } else {
                "wintun.dll не найден рядом с EXE: доступны участники без IP-трафика.".to_string()
            }
        } else if !self.use_tun() {
            "Wintun выключен в настройках: доступны участники без IP-трафика.".to_string()
        } else {
            "Wintun включён: адаптер получит первая подключённая комната.".to_string()
        }
    }

    fn render_main(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(Frame::new().fill(SURFACE).inner_margin(Margin::ZERO))
            .show(ctx, |ui| {
                let full = ui.available_rect_before_wrap();
                self.paint_roster_profile(ui);
                self.paint_roster_toolbar(ui);
                self.paint_main_error(ui);
                self.paint_rooms_head(ui);
                let footer_h = 32.0;
                let body_top = ui.cursor().top();
                let body_rect = Rect::from_min_max(
                    Pos2::new(full.left(), body_top),
                    Pos2::new(full.right(), (full.bottom() - footer_h).max(body_top + 120.0)),
                );
                ui.scope_builder(
                    egui::UiBuilder::new().max_rect(body_rect).layout(Layout::top_down(Align::LEFT)),
                    |ui| {
                        let rooms: Vec<(SavedNetwork, Option<Snapshot>)> = self
                            .room_order
                            .iter()
                            .filter_map(|id| {
                                let network = self.model.store.networks.iter().find(|n| &n.id == id).cloned()?;
                                let snapshot = self.model.snapshots.get(id).cloned();
                                Some((network, snapshot))
                            })
                            .collect();
                        if rooms.is_empty() {
                            self.paint_welcome_empty(ui);
                            return;
                        }
                        egui::ScrollArea::vertical()
                            .id_salt("roster_rooms_scroll")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                Frame::new()
                                    .inner_margin(Margin { left: 12, right: 12, top: 0, bottom: 0 })
                                    .show(ui, |ui| {
                                        ui.spacing_mut().item_spacing.y = 0.0;
                                        ui.set_width(ui.available_width());
                                        for (network, snapshot) in &rooms {
                                            self.paint_room_block(ui, network, snapshot.as_ref());
                                        }
                                        roster_hairline(ui, ui.available_width(), 0.7);
                                        ui.add_space(4.0);
                                    });
                            });
                    },
                );
                let footer_rect = Rect::from_min_max(
                    Pos2::new(full.left(), full.bottom() - footer_h),
                    Pos2::new(full.right(), full.bottom()),
                );
                ui.scope_builder(
                    egui::UiBuilder::new().max_rect(footer_rect).layout(Layout::top_down(Align::LEFT)),
                    |ui| self.paint_roster_footer(ui),
                );
            });
        self.render_room_menu(ctx);
    }

    fn paint_roster_profile(&mut self, ui: &mut Ui) {
        Frame::new()
            .inner_margin(Margin { left: 14, right: 14, top: 12, bottom: 8 })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let width = ui.available_width();
                let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 30.0), Sense::hover());
                let cy = rect.center().y;
                let painter = ui.painter().clone();
                let avatar_center = Pos2::new(rect.left() + 14.0, cy);
                let name = self.model.store.display_name.clone();
                paint_roster_avatar(&painter, avatar_center, 28.0, &initial_letters(&name), true);

                let total = self.model.store.networks.len();
                let active = self.active_count();
                let connected = self.connected_count();
                let (state_label, state_color) = match self.aggregate_state() {
                    "connected" => ("в сети", SUCCESS),
                    "connecting" => ("подключение…", WARNING),
                    "error" => ("ошибка", DANGER),
                    _ => ("не в сети", TEXT_MUTED),
                };
                let status_text = if connected > 0 && total > 1 {
                    format!("{state_label} · {connected} из {total}")
                } else {
                    state_label.to_string()
                };

                let power_rect = Rect::from_center_size(Pos2::new(rect.right() - 15.0, cy), Vec2::splat(30.0));
                let power_enabled = total > 0;
                let power_resp = ui.interact(power_rect, Id::new("roster_profile_power"), if power_enabled { Sense::click() } else { Sense::hover() });
                let power_hovered = power_enabled && power_resp.hovered();
                if power_hovered {
                    painter.rect_filled(power_rect, CornerRadius::same(RADIUS_SMALL), SURFACE_HOVER);
                }
                roster_focus_ring(ui, power_rect, &power_resp);
                paint_roster_icon(
                    &painter,
                    power_rect.center(),
                    15.0,
                    RosterIcon::Power,
                    if !power_enabled { TEXT_MUTED } else if power_hovered { TEXT_PRIMARY } else { TEXT_SECONDARY },
                );
                let power_tip = if total == 0 {
                    "Нет сохранённых комнат"
                } else if active > 0 {
                    "Отключить все комнаты"
                } else {
                    "Подключить все комнаты"
                };
                let power_resp = if power_enabled { power_resp.on_hover_cursor(CursorIcon::PointingHand) } else { power_resp };
                let power_clicked = roster_clicked(ui, &power_resp.on_hover_text(power_tip));

                let ip_text = self.profile_room_ip().unwrap_or_else(|| "IP не назначен".to_string());
                let ip_font = mono_font(10.5);
                let ip_w = ui.fonts(|f| f.layout_no_wrap(ip_text.clone(), ip_font.clone(), TEXT_PRIMARY).size().x);
                let ip_right = power_rect.left() - 8.0;
                painter.text(
                    Pos2::new(ip_right, cy),
                    Align2::RIGHT_CENTER,
                    ip_text.clone(),
                    ip_font,
                    if ip_text == "IP не назначен" { TEXT_MUTED } else { TEXT_SECONDARY },
                );

                let status_font = regular_font(10.5);
                let status_w = ui.fonts(|f| f.layout_no_wrap(status_text.clone(), status_font.clone(), TEXT_PRIMARY).size().x);
                let status_right = (ip_right - ip_w - 10.0).max(rect.left() + 70.0);
                painter.text(
                    Pos2::new(status_right, cy),
                    Align2::RIGHT_CENTER,
                    status_text.clone(),
                    status_font,
                    if state_label == "в сети" { TEXT_SECONDARY } else { state_color },
                );
                let dot_center = Pos2::new(status_right - status_w - 8.0, cy);
                if matches!(state_label, "в сети" | "подключение…" | "ошибка") {
                    painter.circle_filled(dot_center, 3.0, if state_label == "в сети" { SUCCESS } else { state_color });
                } else {
                    painter.circle_stroke(dot_center, 2.7, Stroke::new(1.0_f32, TEXT_MUTED));
                }

                let name_left = avatar_center.x + 14.0 + 8.0;
                let name_max = (dot_center.x - 6.0 - 6.0 - name_left).max(40.0);
                let name_font = semibold_font(13.5);
                let shown_name = roster_fit_text(ui, &name, name_font.clone(), name_max);
                painter.text(Pos2::new(name_left, cy), Align2::LEFT_CENTER, shown_name, name_font, TEXT_PRIMARY);
                let name_rect = Rect::from_min_max(Pos2::new(name_left, cy - 10.0), Pos2::new(name_left + name_max, cy + 10.0));
                let name_resp = ui.interact(name_rect, Id::new("roster_profile_name"), Sense::hover());
                let _ = name_resp.on_hover_text(&name);

                if power_clicked {
                    if active > 0 {
                        self.backend.send(BackendCmd::DisconnectAll);
                    } else {
                        if self.expanded_room.is_none() {
                            self.expanded_room = self.room_order.first().cloned();
                        }
                        self.backend.send(BackendCmd::ConnectAll { use_tun: self.use_tun() });
                    }
                }

                let note = self.profile_note();
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(13.0), Sense::hover());
                    paint_roster_icon(ui.painter(), icon_rect.center(), 13.0, RosterIcon::Info, TEXT_MUTED);
                    ui.add(egui::Label::new(label_regular(note, 10.5, TEXT_MUTED)).wrap());
                });
            });
    }

    fn paint_roster_toolbar(&mut self, ui: &mut Ui) {
        Frame::new()
            .inner_margin(Margin { left: 14, right: 14, top: 2, bottom: 6 })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 0.0);
                    let add = roster_tool_button(ui, RosterIcon::Plus, "Добавить сеть", true, true);
                    if roster_clicked(ui, &add) {
                        self.open_add();
                    }
                    let target = topology_target_room(&self.model, &self.room_order, self.expanded_room.as_deref());
                    let topo_enabled = target.is_some();
                    let topo = roster_tool_button(ui, RosterIcon::Network, "Топология", false, topo_enabled);
                    let topo = if let Some(id) = &target {
                        let room_name = self.model.store.networks.iter().find(|n| &n.id == id).map(|n| n.name.clone()).unwrap_or_default();
                        topo.on_hover_text(format!("Топология комнаты «{room_name}»"))
                    } else {
                        topo.on_hover_text("Сначала добавьте комнату")
                    };
                    if topo_enabled && roster_clicked(ui, &topo) {
                        if let Some(id) = target {
                            self.open_topology(ui.ctx(), id);
                        }
                    }
                    let settings = roster_tool_button(ui, RosterIcon::Sliders, "Настройки", false, true);
                    if roster_clicked(ui, &settings) {
                        self.open_settings();
                    }
                });
            });
    }

    fn paint_main_error(&mut self, ui: &mut Ui) {
        let Some(error) = self.model.last_error.clone() else {
            return;
        };
        Frame::new()
            .inner_margin(Margin { left: 14, right: 14, top: 0, bottom: 6 })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                Frame::new()
                    .fill(lerp_color(SURFACE, DANGER, 0.10))
                    .stroke(Stroke::new(1.0_f32, lerp_color(HAIRLINE, DANGER, 0.38)))
                    .corner_radius(CornerRadius::same(RADIUS_SMALL))
                    .inner_margin(Margin::symmetric(10, 7))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(label_semi("!", 12.0, DANGER));
                            ui.add(egui::Label::new(label_regular(error, 11.5, TEXT_SECONDARY)).wrap());
                        });
                    });
            });
    }

    fn paint_rooms_head(&mut self, ui: &mut Ui) {
        Frame::new()
            .inner_margin(Margin { left: 14, right: 14, top: 0, bottom: 0 })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 24.0), Sense::hover());
                let painter = ui.painter().clone();
                painter.text(
                    Pos2::new(rect.left(), rect.center().y + 2.0),
                    Align2::LEFT_CENTER,
                    "КОМНАТЫ",
                    mono_medium_font(9.5),
                    TEXT_MUTED,
                );
                let total = self.model.store.networks.len();
                let connected = self.connected_count();
                let count = if total == 0 {
                    "0 комнат".to_string()
                } else {
                    format!("{connected} из {total} в сети")
                };
                painter.text(
                    Pos2::new(rect.right(), rect.center().y + 2.0),
                    Align2::RIGHT_CENTER,
                    count,
                    regular_font(10.0),
                    TEXT_MUTED,
                );
            });
    }

    fn paint_welcome_empty(&mut self, ui: &mut Ui) {
        ui.add_space(34.0);
        ui.vertical_centered(|ui| {
            let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(52.0), Sense::hover());
            paint_roster_icon(ui.painter(), icon_rect.center(), 42.0, RosterIcon::Network, TEXT_MUTED);
            ui.add_space(6.0);
            ui.label(label_medium("Пока нет комнат", 13.5, TEXT_PRIMARY));
            ui.add_space(4.0);
            ui.add(egui::Label::new(label_regular(
                "Добавьте адрес CLI-сервера radrust-hub — участники и их статус появятся здесь.",
                11.5,
                TEXT_MUTED,
            )).wrap());
            ui.add_space(14.0);
            let add = roster_button(ui, 170.0, 34.0, "Добавить сеть", RosterButtonKind::Primary, true);
            if roster_clicked(ui, &add) {
                self.open_add();
            }
        });
    }

    fn paint_roster_footer(&mut self, ui: &mut Ui) {
        let width = ui.available_width();
        let (line, _) = ui.allocate_exact_size(Vec2::new(width, 1.0), Sense::hover());
        let margin_line = Rect::from_min_max(Pos2::new(line.left() + 14.0, line.top()), Pos2::new(line.right() - 14.0, line.bottom()));
        ui.painter().rect_filled(margin_line, CornerRadius::ZERO, with_alpha(HAIRLINE, 0.65));
        let remaining = ui.available_height();
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, remaining.max(30.0)), Sense::hover());
        let painter = ui.painter().clone();
        painter.text(
            Pos2::new(rect.left() + 14.0, rect.center().y + 1.0),
            Align2::LEFT_CENTER,
            format!("RadRust VPN {}", env!("CARGO_PKG_VERSION")),
            mono_font(9.5),
            TEXT_MUTED,
        );
        painter.text(
            Pos2::new(rect.right() - 14.0, rect.center().y + 1.0),
            Align2::RIGHT_CENTER,
            "ЛКМ по IP — копировать · ПКМ — действия",
            regular_font(9.5),
            TEXT_MUTED,
        );
    }

    fn paint_room_block(&mut self, ui: &mut Ui, network: &SavedNetwork, snapshot: Option<&Snapshot>) {
        let width = ui.available_width();
        roster_hairline(ui, width, 0.7);
        let (row_rect, _) = ui.allocate_exact_size(Vec2::new(width, 40.0), Sense::hover());
        let cy = row_rect.center().y;
        let more_rect = Rect::from_center_size(Pos2::new(row_rect.right() - 2.0 - 14.0, cy), Vec2::splat(28.0));
        let conn_rect = Rect::from_center_size(Pos2::new(more_rect.left() - 2.0 - 15.0, cy), Vec2::splat(30.0));
        let header_rect = Rect::from_min_max(row_rect.min, Pos2::new(conn_rect.left() - 2.0, row_rect.bottom()));
        let expanded = self.expanded_room.as_deref() == Some(network.id.as_str());
        let state = snapshot.map(|s| s.state.as_str()).unwrap_or("offline");
        let online_people = snapshot.map(|s| s.peers.len() + usize::from(s.assigned_ip.is_some())).unwrap_or(0);
        let (status_text, status_color) = match state {
            "connected" => (format!("в сети · {} {}", online_people, peers_word(online_people)), SUCCESS),
            "starting" | "connecting" => ("подключение…".to_string(), WARNING),
            "reconnecting" => ("переподключение…".to_string(), WARNING),
            "error" => ("ошибка подключения".to_string(), DANGER),
            _ => ("не подключена".to_string(), TEXT_MUTED),
        };
        let menu_open_at_frame_start = self.room_menu.as_deref() == Some(network.id.as_str());
        let header_resp = ui.interact(header_rect, Id::new(("roster_room_header", &network.id)), Sense::click());
        let header_hovered = header_resp.hovered();
        roster_focus_ring(ui, header_rect, &header_resp);
        let painter = ui.painter().clone();

        paint_room_chevron(&painter, Pos2::new(header_rect.left() + 9.0, cy), expanded, if expanded { TEXT_SECONDARY } else { TEXT_MUTED });

        let name_left = header_rect.left() + 20.0;
        let addr_font = mono_font(10.5);
        let addr_measured = ui.fonts(|f| f.layout_no_wrap(network.address.clone(), addr_font.clone(), TEXT_PRIMARY).size().x);
        let addr_max = (header_rect.width() * 0.38).min(addr_measured);
        let shown_addr = roster_fit_text(ui, &network.address, addr_font.clone(), addr_max);
        let shown_addr_w = ui.fonts(|f| f.layout_no_wrap(shown_addr.clone(), addr_font.clone(), TEXT_PRIMARY).size().x);
        let addr_right = header_rect.right() - 2.0;
        if shown_addr_w > 0.0 {
            painter.text(Pos2::new(addr_right, cy), Align2::RIGHT_CENTER, shown_addr, addr_font, TEXT_MUTED);
        }
        let status_font = regular_font(10.5);
        let status_w = ui.fonts(|f| f.layout_no_wrap(status_text.clone(), status_font.clone(), TEXT_PRIMARY).size().x);
        let name_font = semibold_font(13.0);
        let available_text = (addr_right - shown_addr_w - 12.0 - name_left).max(60.0);
        let full_name_w = ui.fonts(|f| f.layout_no_wrap(network.name.clone(), name_font.clone(), TEXT_PRIMARY).size().x);
        let name_max = (available_text - status_w - 16.0 - 4.0).max(36.0);
        let shown_name = roster_fit_text(ui, &network.name, name_font.clone(), name_max.min(full_name_w.max(36.0)));
        let name_w = ui.fonts(|f| f.layout_no_wrap(shown_name.clone(), name_font.clone(), TEXT_PRIMARY).size().x);
        painter.text(
            Pos2::new(name_left, cy),
            Align2::LEFT_CENTER,
            shown_name,
            name_font,
            if header_hovered { ACCENT_TEXT } else { TEXT_PRIMARY },
        );
        let status_room_left = name_left + name_w + 8.0;
        let show_status = status_room_left + 6.0 + status_w <= addr_right - shown_addr_w - 8.0;
        if show_status {
            let dot = Pos2::new(status_room_left + 3.0, cy);
            if state == "connected" {
                painter.circle_filled(dot, 2.6, SUCCESS);
            } else if matches!(state, "starting" | "connecting" | "reconnecting" | "error") {
                painter.circle_stroke(dot, 2.5, Stroke::new(1.0_f32, status_color));
            }
            painter.text(
                Pos2::new(status_room_left + 11.0, cy),
                Align2::LEFT_CENTER,
                status_text.clone(),
                status_font.clone(),
                if state == "connected" { TEXT_SECONDARY } else { status_color },
            );
        }

        let header_click = roster_clicked(ui, &header_resp);
        let header_tip = format!("{}\n{}", network.name, network.address);
        let header_resp = header_resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(header_tip);
        let right_clicked = header_resp.secondary_clicked();
        if header_click {
            self.expanded_room = if expanded { None } else { Some(network.id.clone()) };
            if self.peer_panel.as_ref().is_some_and(|p| p.room_id != network.id) {
                self.peer_panel = None;
            }
        }
        if right_clicked {
            self.room_menu = if self.room_menu.as_deref() == Some(network.id.as_str()) { None } else { Some(network.id.clone()) };
            if self.room_menu.is_some() {
                self.room_menu_opener = header_rect;
            }
        }

        let conn_resp = ui.interact(conn_rect, Id::new(("roster_room_conn", &network.id)), Sense::click());
        let conn_hover = conn_resp.hovered();
        if conn_hover {
            painter.rect_filled(conn_rect, CornerRadius::same(RADIUS_SMALL), SURFACE_HOVER);
        }
        roster_focus_ring(ui, conn_rect, &conn_resp);
        paint_roster_icon(&painter, conn_rect.center(), 15.0, RosterIcon::Power, if conn_hover { TEXT_PRIMARY } else { TEXT_SECONDARY });
        let active = self.room_active(&network.id);
        let conn_tip = if active { "Отключить комнату" } else { "Подключить комнату" };
        let conn_resp = conn_resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(conn_tip);
        if roster_clicked(ui, &conn_resp) {
            if active {
                self.backend.send(BackendCmd::DisconnectRoom { id: network.id.clone() });
            } else {
                self.expanded_room = Some(network.id.clone());
                self.backend.send(BackendCmd::ConnectRoom { id: network.id.clone(), use_tun: self.use_tun() });
            }
        }

        let more_resp = ui.interact(more_rect, Id::new(("roster_room_more", &network.id)), Sense::click());
        let more_hover = more_resp.hovered() || self.room_menu.as_deref() == Some(network.id.as_str());
        if more_hover {
            painter.rect_filled(more_rect, CornerRadius::same(RADIUS_SMALL), SURFACE_HOVER);
        }
        roster_focus_ring(ui, more_rect, &more_resp);
        paint_roster_icon(&painter, more_rect.center(), 15.0, RosterIcon::More, if more_hover { TEXT_PRIMARY } else { TEXT_SECONDARY });
        let more_resp = more_resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text("Действия комнаты");
        if roster_clicked(ui, &more_resp) || more_resp.secondary_clicked() {
            self.room_menu = if self.room_menu.as_deref() == Some(network.id.as_str()) { None } else { Some(network.id.clone()) };
            if self.room_menu.is_some() {
                self.room_menu_opener = more_rect;
            }
        }

        if menu_open_at_frame_start && self.room_menu.as_deref() == Some(network.id.as_str()) {
            self.room_menu_opener = more_rect;
        }
        if expanded {
            self.expanded_room_body(ui, network, snapshot);
        }
    }

    fn expanded_room_body(&mut self, ui: &mut Ui, network: &SavedNetwork, snapshot: Option<&Snapshot>) {
        let state = snapshot.map(|s| s.state.as_str()).unwrap_or("offline");
        if state == "connected" {
            let Some(snapshot) = snapshot else { return };
            if let Some(ip) = snapshot.assigned_ip.clone() {
                self.paint_self_row(ui, network, snapshot, &ip);
            }
            let peers = snapshot.peers.clone();
            for peer in &peers {
                self.paint_peer_block(ui, network, peer);
            }
            if peers.is_empty() {
                let width = ui.available_width();
                let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 40.0), Sense::hover());
                let painter = ui.painter().clone();
                painter.text(
                    Pos2::new(rect.left() + 39.0, rect.center().y),
                    Align2::LEFT_CENTER,
                    "Пока только вы. Сообщите участникам адрес комнаты.",
                    regular_font(11.5),
                    TEXT_MUTED,
                );
            }
        } else if matches!(state, "starting" | "connecting" | "reconnecting") {
            let text = if state == "reconnecting" {
                "Связь потеряна — переподключаемся автоматически…"
            } else {
                "Устанавливаем защищённое соединение и получаем виртуальный адрес…"
            };
            let width = ui.available_width();
            let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 44.0), Sense::hover());
            let painter = ui.painter().clone();
            painter.circle_stroke(Pos2::new(rect.left() + 14.0, rect.center().y), 3.0, Stroke::new(1.2_f32, WARNING));
            painter.text(
                Pos2::new(rect.left() + 28.0, rect.center().y),
                Align2::LEFT_CENTER,
                text,
                regular_font(11.5),
                TEXT_SECONDARY,
            );
        } else if state == "error" {
            let detail = snapshot.and_then(|s| s.last_error.as_deref()).unwrap_or(
                "Проверьте, что CLI-сервер radrust-hub запущен и доступен по этому адресу.",
            );
            Frame::new()
                .inner_margin(Margin { left: 12, right: 12, top: 6, bottom: 8 })
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let (dot, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                        ui.painter().circle_filled(dot.center(), 3.0, DANGER);
                        ui.label(label_semi("Не удалось подключиться", 12.0, TEXT_PRIMARY));
                    });
                    ui.add(egui::Label::new(label_regular(detail, 11.5, TEXT_SECONDARY)).wrap());
                });
        } else {
            let width = ui.available_width();
            let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 48.0), Sense::hover());
            let painter = ui.painter().clone();
            painter.text(
                Pos2::new(rect.left() + 39.0, rect.center().y - 8.0),
                Align2::LEFT_CENTER,
                "Комната не подключена",
                medium_font(12.0),
                TEXT_SECONDARY,
            );
            painter.text(
                Pos2::new(rect.left() + 39.0, rect.center().y + 8.0),
                Align2::LEFT_CENTER,
                "Нажмите кнопку подключения в шапке, чтобы увидеть участников.",
                regular_font(11.0),
                TEXT_MUTED,
            );
        }
    }

    fn paint_self_row(&mut self, ui: &mut Ui, network: &SavedNetwork, snapshot: &Snapshot, ip: &str) {
        let width = ui.available_width();
        roster_hairline_at_inset(ui, width, 0.42);
        let (row_rect, _) = ui.allocate_exact_size(Vec2::new(width, 44.0), Sense::hover());
        let cy = row_rect.center().y;
        let hovered = ui.rect_contains_pointer(row_rect);
        let painter = ui.painter().clone();
        if hovered {
            painter.rect_filled(row_rect, CornerRadius::ZERO, lerp_color(SURFACE, SURFACE_HOVER, 0.48));
        }
        let avatar_center = Pos2::new(row_rect.left() + 3.0 + 14.0, cy);
        paint_roster_avatar(&painter, avatar_center, 28.0, &initial_letters(&snapshot.display_name), true);
        let info_left = avatar_center.x + 14.0 + 8.0;
        let ip_font = mono_font(10.5);
        let ip_w = ui.fonts(|f| f.layout_no_wrap(ip.to_string(), ip_font.clone(), TEXT_PRIMARY).size().x);
        let chip_w = ip_w + 28.0;
        let chip_rect = Rect::from_min_size(Pos2::new(row_rect.right() - 2.0 - chip_w, cy - 14.0), Vec2::new(chip_w, 28.0));
        let info_rect = Rect::from_min_max(Pos2::new(row_rect.left(), row_rect.top()), Pos2::new(chip_rect.left() - 6.0, row_rect.bottom()));
        let resp = ui.interact(info_rect, Id::new(("roster_self_row", &network.id, ip)), Sense::click());
        roster_focus_ring(ui, info_rect, &resp);
        let resp = resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text("ЛКМ — скопировать IP");
        let copy_strength = self.copy_strength(&network.id, ip);

        let name_font = medium_font(12.5);
        let name_max = (info_rect.right() - info_left - 42.0 - 12.0).max(40.0);
        let shown_name = roster_fit_text(ui, &snapshot.display_name, name_font.clone(), name_max);
        let name_w = ui.fonts(|f| f.layout_no_wrap(shown_name.clone(), name_font.clone(), TEXT_PRIMARY).size().x);
        let line1_y = cy - 9.0;
        let line2_y = cy + 9.0;
        painter.text(Pos2::new(info_left, line1_y), Align2::LEFT_CENTER, &shown_name, name_font, TEXT_PRIMARY);
        let tag_x = (info_left + name_w + 6.0).min(info_rect.right() - 42.0);
        let tag_rect = Rect::from_min_size(Pos2::new(tag_x, line1_y - 8.5), Vec2::new(42.0, 17.0));
        painter.rect_filled(tag_rect, CornerRadius::same(RADIUS_TAG), with_alpha(ACCENT, 0.26));
        painter.text(tag_rect.center(), Align2::CENTER_CENTER, "это вы", mono_medium_font(9.5), ACCENT_TEXT);
        painter.text(Pos2::new(info_left, line2_y), Align2::LEFT_CENTER, "RTT не измеряется", mono_font(10.0), TEXT_MUTED);

        let chip_clicked = self.paint_ip_chip(ui, &network.id, chip_rect, ip, copy_strength);
        if roster_clicked(ui, &resp) || chip_clicked {
            self.copy_peer_ip(ui.ctx(), &network.id, ip);
        }
    }

    fn copy_strength(&self, room_id: &str, ip: &str) -> Option<f32> {
        self.copy_feedback
            .as_ref()
            .filter(|feedback| feedback.room_id == room_id && feedback.peer_ip == ip)
            .map(|feedback| {
                let elapsed = feedback.started.elapsed();
                if elapsed <= COPY_FEEDBACK_HOLD {
                    1.0
                } else {
                    1.0 - ((elapsed - COPY_FEEDBACK_HOLD).as_secs_f32() / COPY_FEEDBACK_FADE.as_secs_f32()).clamp(0.0, 1.0)
                }
            })
            .filter(|strength| *strength > 0.0)
    }

    fn paint_ip_chip(&mut self, ui: &mut Ui, room_id: &str, rect: Rect, ip: &str, copy_strength: Option<f32>) -> bool {
        let chip_resp = ui.interact(rect, Id::new(("roster_ip_chip", room_id, ip)), Sense::click());
        let hovered = chip_resp.hovered();
        let painter = ui.painter_at(rect);
        if hovered {
            painter.rect_filled(rect, CornerRadius::same(RADIUS_SMALL), SURFACE_HOVER);
            painter.rect_stroke(rect, CornerRadius::same(RADIUS_SMALL), Stroke::new(1.0_f32, HAIRLINE), StrokeKind::Inside);
        }
        roster_focus_ring(ui, rect, &chip_resp);
        let strength = copy_strength.unwrap_or(0.0);
        let ip_color = lerp_color(if hovered { TEXT_PRIMARY } else { TEXT_SECONDARY }, SUCCESS, strength);
        let ip_font = mono_font(10.5);
        painter.text(Pos2::new(rect.left() + 6.0, rect.center().y), Align2::LEFT_CENTER, ip, ip_font, ip_color);
        let icon_center = Pos2::new(rect.right() - 12.0, rect.center().y);
        if let Some(strength) = copy_strength {
            paint_check_mark(&painter, icon_center, 12.0, with_alpha(SUCCESS, strength));
        } else {
            paint_roster_icon(&painter, icon_center, 12.0, RosterIcon::Copy, if hovered { ACCENT_TEXT } else { TEXT_MUTED });
        }
        let chip_resp = chip_resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(if copy_strength.is_some() { "IP скопирован в буфер обмена" } else { "Скопировать IP" });
        roster_clicked(ui, &chip_resp)
    }

    fn paint_peer_block(&mut self, ui: &mut Ui, network: &SavedNetwork, peer: &PeerView) {
        let width = ui.available_width();
        roster_hairline_at_inset(ui, width, 0.42);
        let (row_rect, _) = ui.allocate_exact_size(Vec2::new(width, 44.0), Sense::hover());
        let cy = row_rect.center().y;
        let display = peer_display(peer);
        let more_rect = Rect::from_center_size(Pos2::new(row_rect.right() - 2.0 - 14.0, cy), Vec2::splat(28.0));
        let ip_font = mono_font(10.5);
        let ip_w = ui.fonts(|f| f.layout_no_wrap(peer.ip.clone(), ip_font, TEXT_PRIMARY).size().x);
        let chip_w = ip_w + 28.0;
        let chip_rect = Rect::from_min_size(Pos2::new(more_rect.left() - 2.0 - chip_w, cy - 14.0), Vec2::new(chip_w, 28.0));
        let info_left = row_rect.left() + 3.0 + 28.0 + 8.0;
        let info_rect = Rect::from_min_max(Pos2::new(row_rect.left(), row_rect.top()), Pos2::new(chip_rect.left() - 6.0, row_rect.bottom()));
        let hovered = ui.rect_contains_pointer(row_rect);
        let painter = ui.painter().clone();
        if hovered {
            painter.rect_filled(row_rect, CornerRadius::ZERO, lerp_color(SURFACE, SURFACE_HOVER, 0.48));
        }
        let avatar_center = Pos2::new(row_rect.left() + 3.0 + 14.0, cy);
        paint_roster_avatar(&painter, avatar_center, 28.0, &initial_letters(&peer.name), false);

        let info_resp = ui.interact(info_rect, Id::new(("roster_peer_info", &network.id, &peer.ip)), Sense::click());
        roster_focus_ring(ui, info_rect, &info_resp);

        let line1_y = cy - 9.0;
        let line2_y = cy + 9.0;
        let name_font = medium_font(12.5);
        let name_w = ui.fonts(|f| f.layout_no_wrap(peer.name.clone(), name_font.clone(), TEXT_PRIMARY).size().x);
        let name_max = (info_rect.width() - 60.0).max(40.0);
        let shown_name = roster_fit_text(ui, &peer.name, name_font.clone(), name_max.min(name_w.max(40.0)));
        let shown_w = ui.fonts(|f| f.layout_no_wrap(shown_name.clone(), name_font.clone(), TEXT_PRIMARY).size().x);
        painter.text(Pos2::new(info_left, line1_y), Align2::LEFT_CENTER, shown_name, name_font, TEXT_PRIMARY);
        let mut x = info_left + shown_w + 6.0;
        let tag_text = display.route.tag_label();
        let tag_w = ui.fonts(|f| f.layout_no_wrap(tag_text.to_string(), mono_medium_font(9.5), TEXT_PRIMARY).size().x) + 10.0;
        if x + tag_w <= info_rect.right() {
            let tag_rect = Rect::from_min_size(Pos2::new(x, line1_y - 8.5), Vec2::new(tag_w, 17.0));
            let (fg, bg) = match display.route {
                DisplayRoute::P2p => (SUCCESS, with_alpha(SUCCESS, 0.12)),
                DisplayRoute::Relay => (TOPO_RELAY, with_alpha(TOPO_RELAY, 0.15)),
            };
            painter.rect_filled(tag_rect, CornerRadius::same(RADIUS_TAG), bg);
            painter.text(tag_rect.center(), Align2::CENTER_CENTER, tag_text, mono_medium_font(9.5), fg);
            x += tag_w + 4.0;
        }
        if let Some(issue) = &display.issue {
            if x + 16.0 <= info_rect.right() {
                let glyph_center = Pos2::new(x + 8.0, line1_y);
                paint_roster_severity(&painter, glyph_center, 16.0, issue.severity, CANVAS);
                let tip = format!("{}\n{}\nПодробности и рекомендации — в топологии сети.", issue.title, issue.detail);
                let glyph_rect = Rect::from_center_size(glyph_center, Vec2::splat(16.0));
                let issue_resp = ui.interact(glyph_rect, Id::new(("roster_issue", &network.id, &peer.ip)), Sense::hover());
                let _ = issue_resp.on_hover_text(tip);
            }
        }

        let metrics = display.metrics_line(false);
        let metrics_font = mono_font(10.0);
        let shown_metrics = roster_fit_text(ui, &metrics, metrics_font.clone(), info_rect.width());
        painter.text(Pos2::new(info_left, line2_y), Align2::LEFT_CENTER, &shown_metrics, metrics_font, TEXT_MUTED);
        let metrics_rect = Rect::from_min_max(Pos2::new(info_left, cy + 1.0), Pos2::new(info_rect.right(), row_rect.bottom()));
        let metrics_resp = ui.interact(metrics_rect, Id::new(("roster_metrics", &network.id, &peer.ip)), Sense::hover());
        let _ = metrics_resp.on_hover_text(&metrics);

        let copy_strength = self.copy_strength(&network.id, &peer.ip);
        let chip_rect_copy = chip_rect;
        let ip_font = mono_font(10.5);
        let chip_resp = ui.interact(chip_rect_copy, Id::new(("roster_peer_ip", &network.id, &peer.ip)), Sense::click());
        let chip_hovered = chip_resp.hovered();
        if chip_hovered {
            let p = ui.painter_at(chip_rect_copy);
            p.rect_filled(chip_rect_copy, CornerRadius::same(RADIUS_SMALL), SURFACE_HOVER);
            p.rect_stroke(chip_rect_copy, CornerRadius::same(RADIUS_SMALL), Stroke::new(1.0_f32, HAIRLINE), StrokeKind::Inside);
        }
        roster_focus_ring(ui, chip_rect_copy, &chip_resp);
        let strength = copy_strength.unwrap_or(0.0);
        let ip_color = lerp_color(if chip_hovered { TEXT_PRIMARY } else { TEXT_SECONDARY }, SUCCESS, strength);
        let chip_painter = ui.painter_at(chip_rect_copy);
        chip_painter.text(Pos2::new(chip_rect_copy.left() + 6.0, cy), Align2::LEFT_CENTER, &peer.ip, ip_font, ip_color);
        let icon_center = Pos2::new(chip_rect_copy.right() - 12.0, cy);
        if let Some(strength) = copy_strength {
            paint_check_mark(&chip_painter, icon_center, 12.0, with_alpha(SUCCESS, strength));
        } else {
            paint_roster_icon(&chip_painter, icon_center, 12.0, RosterIcon::Copy, if chip_hovered { ACCENT_TEXT } else { TEXT_MUTED });
        }
        let chip_resp = chip_resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(if copy_strength.is_some() { "IP скопирован в буфер обмена" } else { "Скопировать IP" });

        let more_resp = ui.interact(more_rect, Id::new(("roster_peer_more", &network.id, &peer.ip)), Sense::click());
        let panel_open = self.peer_panel.as_ref().is_some_and(|p| p.room_id == network.id && p.peer_ip == peer.ip);
        let more_hovered = more_resp.hovered() || panel_open;
        if more_hovered {
            let p = ui.painter_at(more_rect);
            p.rect_filled(more_rect, CornerRadius::same(RADIUS_SMALL), SURFACE_HOVER);
        }
        roster_focus_ring(ui, more_rect, &more_resp);
        paint_roster_icon(ui.painter(), more_rect.center(), 15.0, RosterIcon::More, if more_hovered { TEXT_PRIMARY } else { TEXT_SECONDARY });
        let more_resp = more_resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text("Действия участника");

        let info_resp = info_resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text("ЛКМ — скопировать IP\nПКМ — действия");
        let row_clicked = roster_clicked(ui, &info_resp);
        let row_secondary = info_resp.secondary_clicked();
        let chip_clicked = roster_clicked(ui, &chip_resp);
        let more_clicked = roster_clicked(ui, &more_resp) || more_resp.secondary_clicked();
        if row_clicked || chip_clicked {
            self.copy_peer_ip(ui.ctx(), &network.id, &peer.ip);
        }
        if row_secondary || more_clicked {
            self.peer_panel = if panel_open { None } else { Some(PeerPanelState { room_id: network.id.clone(), peer_ip: peer.ip.clone() }) };
            self.peer_panel_opener = if more_clicked { more_rect } else { row_rect };
        }

        if panel_open {
            self.peer_panel_opener = row_rect;
            self.paint_peer_panel(ui, network, peer, &display);
        }
        if let Some(diagnostic) = peer.diagnostic.as_ref() {
            self.render_diagnostic_strip(ui, network, peer, diagnostic);
        }
    }

    fn paint_peer_panel(&mut self, ui: &mut Ui, network: &SavedNetwork, peer: &PeerView, display: &PeerDisplay) {
        let available = ui.available_width();
        let panel_w = (available - 36.0).max(160.0);
        let diagnostic_running = matches!(peer.diagnostic.as_ref().map(|d| d.phase), Some(DiagnosticPhase::Running));
        let has_diagnostic = peer.diagnostic.is_some();
        let mut action: Option<PeerMenuChoice> = None;
        let inner = Frame::new()
            .outer_margin(Margin { left: 36, right: 0, top: 2, bottom: 4 })
            .fill(SURFACE_INPUT)
            .stroke(Stroke::new(1.0_f32, HAIRLINE))
            .corner_radius(CornerRadius::same(RADIUS_MEDIUM))
            .inner_margin(Margin::same(4))
            .show(ui, |ui| {
                ui.set_width((panel_w - 8.0).max(120.0));
                ui.spacing_mut().item_spacing.y = 1.0;
                let copy = roster_menu_item(ui, "Скопировать IP", Some("ЛКМ"), true, false);
                if roster_clicked(ui, &copy) {
                    action = Some(PeerMenuChoice::CopyIp);
                }
                roster_menu_separator(ui);
                let ping = roster_menu_item(
                    ui,
                    "Проверить ping",
                    if diagnostic_running { Some("идёт проверка") } else { None },
                    !diagnostic_running,
                    false,
                );
                if roster_clicked(ui, &ping) {
                    action = Some(PeerMenuChoice::Ping);
                }
                let _ = ping.on_hover_text("Активная серия RTT-проверок до участника (не ICMP)");
                let forward = roster_menu_item(
                    ui,
                    "Проверить пересылку пакетов",
                    if diagnostic_running { Some("идёт проверка") } else { None },
                    !diagnostic_running,
                    false,
                );
                if roster_clicked(ui, &forward) {
                    action = Some(PeerMenuChoice::Forwarding);
                }
                let _ = forward.on_hover_text("IPv4-эхо через data plane RadRust: P2P или relay; без Wintun/ОС");
                if display.route == DisplayRoute::Relay {
                    roster_menu_separator(ui);
                    let retry = roster_menu_item(ui, "Перепроверить P2P", None, true, false);
                    if roster_clicked(ui, &retry) {
                        action = Some(PeerMenuChoice::RetryP2p);
                    }
                    let _ = retry.on_hover_text("Сбросить паузу и сразу повторить прямое подключение к этому участнику");
                }
                if has_diagnostic {
                    roster_menu_separator(ui);
                    let hide = roster_menu_item(ui, "Скрыть результат проверки", None, true, false);
                    if roster_clicked(ui, &hide) {
                        action = Some(PeerMenuChoice::Dismiss);
                    }
                }
            });
        self.peer_panel_rect = inner.response.rect;
        if let Some(choice) = action {
            self.apply_peer_menu_choice(ui.ctx(), &network.id, &peer.name, &peer.ip, choice);
            self.peer_panel = None;
        }
    }

    fn render_room_menu(&mut self, ctx: &egui::Context) {
        if self.screen != Screen::Main {
            return;
        }
        let Some(id) = self.room_menu.clone() else { return };
        let Some(network) = self.model.store.networks.iter().find(|n| n.id == id).cloned() else {
            self.room_menu = None;
            return;
        };
        let active = self.room_active(&id);
        let opener = self.room_menu_opener;
        let width = 300.0;
        let x = (opener.right() - width + 2.0).clamp(8.0, WINDOW_W - width - 8.0);
        let y = (opener.bottom() + 4.0).clamp(TITLEBAR_H + 4.0, WINDOW_H - 250.0);
        let mut action: Option<RoomMenuAction> = None;
        let inner = egui::Area::new(Id::new("roster_room_menu"))
            .order(Order::Foreground)
            .fixed_pos(Pos2::new(x, y))
            .show(ctx, |ui| {
                let frame = Frame::new()
                    .fill(SURFACE_RAISED)
                    .stroke(Stroke::new(1.0_f32, BORDER_CONTROL))
                    .corner_radius(CornerRadius::same(RADIUS_MEDIUM))
                    .inner_margin(Margin::same(4));
                let resp = frame.show(ui, |ui| {
                    ui.set_width(width - 8.0);
                    ui.spacing_mut().item_spacing.y = 1.0;
                    if roster_menu_item_clicked(ui, "Скопировать адрес", None, true, false) {
                        action = Some(RoomMenuAction::Copy);
                    }
                    if roster_menu_item_clicked(ui, "Сведения о комнате", None, true, false) {
                        action = Some(RoomMenuAction::Info);
                    }
                    if roster_menu_item_clicked(ui, if active { "Отключить комнату" } else { "Подключить комнату" }, None, true, false) {
                        action = Some(if active { RoomMenuAction::Disconnect } else { RoomMenuAction::Connect });
                    }
                    let retry = roster_menu_item(ui, "Перепроверить P2P", if active { None } else { Some("не подключена") }, active, false);
                    if roster_clicked(ui, &retry) {
                        action = Some(RoomMenuAction::Retry);
                    }
                    if roster_menu_item_clicked(ui, "Топология сети", None, true, false) {
                        action = Some(RoomMenuAction::Topology);
                    }
                    roster_menu_separator(ui);
                    let delete = roster_menu_item(ui, "Удалить комнату", None, true, true);
                    if roster_clicked(ui, &delete) {
                        action = Some(RoomMenuAction::Delete);
                    }
                });
                resp.response.rect
            });
        self.room_menu_rect = inner.inner;
        if let Some(action) = action {
            self.close_menus();
            match action {
                RoomMenuAction::Copy => self.copy_room_address(ctx, &network.address),
                RoomMenuAction::Info => self.screen = Screen::RoomInfo(id.clone()),
                RoomMenuAction::Connect => {
                    self.expanded_room = Some(id.clone());
                    self.backend.send(BackendCmd::ConnectRoom { id: id.clone(), use_tun: self.use_tun() });
                }
                RoomMenuAction::Disconnect => {
                    self.backend.send(BackendCmd::DisconnectRoom { id });
                }
                RoomMenuAction::Retry => {
                    self.backend.send(BackendCmd::RetryP2p { id });
                    self.toast_tone(ToastTone::Info, "Запрошена повторная проверка P2P");
                }
                RoomMenuAction::Topology => self.open_topology(ctx, id),
                RoomMenuAction::Delete => {
                    self.close_menus();
                    self.screen = Screen::DeleteRoom {
                        room_id: id.clone(),
                        name: network.name.clone(),
                        stage: DeleteStage::Confirm,
                        return_to: DeleteReturn::Main,
                    };
                }
            }
        }
    }

    fn apply_peer_menu_choice(&mut self, ctx: &egui::Context, room_id: &str, name: &str, ip: &str, choice: PeerMenuChoice) {
        match choice {
            PeerMenuChoice::CopyIp => self.copy_peer_ip(ctx, room_id, ip),
            PeerMenuChoice::Ping | PeerMenuChoice::Forwarding => {
                let kind = if matches!(choice, PeerMenuChoice::Ping) { DiagnosticKind::Ping } else { DiagnosticKind::Forwarding };
                self.backend.send(BackendCmd::RunDiagnostic {
                    id: room_id.to_string(),
                    peer_ip: ip.to_string(),
                    kind,
                });
            }
            PeerMenuChoice::RetryP2p => {
                self.backend.send(BackendCmd::RetryPeerP2p { id: room_id.to_string(), peer_ip: ip.to_string() });
                self.toast_tone(ToastTone::Info, format!("Повторная попытка P2P для {name}"));
            }
            PeerMenuChoice::Dismiss => {
                self.backend.send(BackendCmd::DismissDiagnostic { id: room_id.to_string(), peer_ip: ip.to_string() });
            }
        }
    }

    fn render_diagnostic_strip(&mut self, ui: &mut Ui, network: &SavedNetwork, peer: &PeerView, diagnostic: &PeerDiagnostic) {
        let running = diagnostic.phase == DiagnosticPhase::Running;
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
        let severity = match diagnostic.phase {
            DiagnosticPhase::Passed => RosterSeverity::Ok,
            DiagnosticPhase::Partial => RosterSeverity::Warning,
            DiagnosticPhase::Failed => RosterSeverity::Error,
            _ => RosterSeverity::Info,
        };
        let mut dismiss = false;
        let width = ui.available_width();
        let panel_w = (width - 36.0).max(160.0);
        Frame::new()
            .outer_margin(Margin { left: 36, right: 0, top: 2, bottom: 4 })
            .fill(SURFACE_INPUT)
                .stroke(Stroke::new(1.0_f32, HAIRLINE))
                .corner_radius(CornerRadius::same(RADIUS_MEDIUM))
                .inner_margin(Margin::symmetric(10, 9))
                .show(ui, |ui| {
                    ui.set_width((panel_w - 22.0).max(120.0));
                    ui.spacing_mut().item_spacing.y = 3.0;
                    ui.horizontal(|ui| {
                        let (glyph, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                        if running {
                            paint_roster_icon(ui.painter(), glyph.center(), 15.0, RosterIcon::Info, TEXT_MUTED);
                        } else {
                            paint_roster_severity(ui.painter(), glyph.center(), 16.0, severity, SURFACE_INPUT);
                        }
                        ui.add(egui::Label::new(label_semi(headline, 11.5, if running { TEXT_SECONDARY } else { TEXT_PRIMARY })).truncate());
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let (rect, response) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
                            if response.hovered() {
                                ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_SMALL), SURFACE_HOVER);
                            }
                            roster_focus_ring(ui, rect, &response);
                            paint_roster_icon(ui.painter(), rect.center(), 12.0, RosterIcon::Close, if response.hovered() { TEXT_PRIMARY } else { TEXT_MUTED });
                            if roster_clicked(ui, &response.on_hover_cursor(CursorIcon::PointingHand).on_hover_text("Скрыть результат проверки")) {
                                dismiss = true;
                            }
                        });
                    });
                    if running {
                        ui.add(egui::Label::new(label_regular(
                            format!("Отправлено {} из {}", diagnostic.sent, diagnostic.planned),
                            11.0,
                            TEXT_SECONDARY,
                        )).wrap());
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
                        ui.add(egui::Label::new(RichText::new(summary).font(semibold_font(11.5)).color(if diagnostic.phase == DiagnosticPhase::Passed { SUCCESS } else { TEXT_PRIMARY })).wrap());
                        if diagnostic.phase == DiagnosticPhase::Partial {
                            ui.add(egui::Label::new(label_regular("Часть проверочных пакетов не вернулась за отведённое время.", 10.8, WARNING)).wrap());
                        } else if diagnostic.phase == DiagnosticPhase::Cancelled {
                            ui.add(egui::Label::new(label_regular("Проверка прервана до завершения.", 10.8, TEXT_MUTED)).wrap());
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
                        ui.add(egui::Label::new(label_regular(hint, 11.0, TEXT_SECONDARY)).wrap());
                    }
                    if !running {
                        let note = match diagnostic.kind {
                            DiagnosticKind::Ping => "RTT клиента RadRust по текущему маршруту. Это не ICMP.",
                            DiagnosticKind::Forwarding => "Проверен путь RadRust (P2P/relay). Wintun и сеть ОС не тестируются.",
                        };
                        ui.add(egui::Label::new(label_regular(note, 10.2, TEXT_MUTED)).wrap());
                    }
            });
        if dismiss {
            self.backend.send(BackendCmd::DismissDiagnostic { id: network.id.clone(), peer_ip: peer.ip.clone() });
        }
        ui.add_space(4.0);
    }
}

fn roster_hairline_at_inset(ui: &mut Ui, width: f32, alpha: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 1.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::ZERO, with_alpha(HAIRLINE, alpha));
}

enum RoomMenuAction {
    Copy,
    Info,
    Connect,
    Disconnect,
    Retry,
    Topology,
    Delete,
}
