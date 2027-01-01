// Вторичные страницы «Списка»: 440×660 внутри общего titlebar.

#[derive(Clone, Copy, PartialEq, Eq)]
enum RosterMessageKind { Error, Success, Info }

fn roster_message(ui: &mut Ui, text: &str, kind: RosterMessageKind) {
    let (fill, border, fg) = match kind {
        RosterMessageKind::Error => (
            lerp_color(SURFACE, DANGER, 0.10),
            lerp_color(HAIRLINE, DANGER, 0.38),
            DANGER,
        ),
        RosterMessageKind::Success => (
            lerp_color(SURFACE, SUCCESS, 0.09),
            lerp_color(HAIRLINE, SUCCESS, 0.34),
            TEXT_PRIMARY,
        ),
        RosterMessageKind::Info => (SURFACE_RAISED, HAIRLINE, TEXT_SECONDARY),
    };
    Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(RADIUS_SMALL))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(egui::Label::new(label_regular(text, 11.5, fg)).wrap());
        });
}

fn roster_segment_button(ui: &mut Ui, label: &str, selected: bool) -> Response {
    let font = medium_font(11.5);
    let w = ui.fonts(|f| f.layout_no_wrap(label.to_string(), font.clone(), TEXT_PRIMARY).size().x) + 20.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::click());
    if selected || resp.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_TAG), if selected { SURFACE_HOVER } else { with_alpha(SURFACE_HOVER, 0.5) });
    }
    roster_focus_ring(ui, rect, &resp);
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, label, font, if selected { TEXT_PRIMARY } else if resp.hovered() { TEXT_SECONDARY } else { TEXT_MUTED });
    resp.on_hover_cursor(CursorIcon::PointingHand)
}

fn roster_field_label(ui: &mut Ui, text: &str) {
    ui.label(label_medium(text, 11.5, TEXT_SECONDARY));
}

fn roster_fact_row(ui: &mut Ui, label: &str, value: &str, value_color: Color32, mono: bool, last: bool) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        ui.label(label_regular(label, 11.0, TEXT_MUTED));
        ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
            let rich = if mono {
                RichText::new(value).font(mono_font(10.5)).color(value_color)
            } else {
                RichText::new(value).font(medium_font(11.5)).color(value_color)
            };
            ui.add(egui::Label::new(rich).wrap());
        });
    });
    if !last {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
        ui.painter().rect_filled(rect, CornerRadius::ZERO, with_alpha(HAIRLINE, 0.55));
    }
    ui.add_space(4.0);
}

/// Non-interactive Wintun status block (CB-004). It never consumes clicks or
/// keyboard focus; Wintun is enabled automatically when the process can use it.
fn paint_wintun_notice(ui: &mut Ui, notice: &WintunNotice) {
    Frame::new()
        .fill(SURFACE_INPUT)
        .stroke(Stroke::new(1.0_f32, HAIRLINE))
        .corner_radius(CornerRadius::same(RADIUS_MEDIUM))
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                match notice.kind {
                    WintunNoticeKind::Warning => {
                        paint_roster_severity(
                            ui.painter(),
                            icon_rect.center(),
                            16.0,
                            RosterSeverity::Warning,
                            SURFACE_INPUT,
                        );
                    }
                    WintunNoticeKind::Auto => {
                        paint_roster_icon(
                            ui.painter(),
                            icon_rect.center(),
                            16.0,
                            RosterIcon::Shield,
                            TEXT_SECONDARY,
                        );
                    }
                }
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let title_color = match notice.kind {
                        WintunNoticeKind::Warning => WARNING,
                        WintunNoticeKind::Auto => TEXT_PRIMARY,
                    };
                    ui.add(egui::Label::new(label_medium(notice.title, 11.5, title_color)).wrap());
                    ui.add(egui::Label::new(label_regular(&notice.body, 10.5, TEXT_MUTED)).wrap());
                });
            });
        });
}

impl RadRustApp {
    fn page_panel(ctx: &egui::Context, body: impl FnOnce(&mut Ui)) {
        egui::CentralPanel::default()
            .frame(Frame::new().fill(SURFACE).inner_margin(Margin { left: 14, right: 14, top: 10, bottom: 14 }))
            .show(ctx, |ui| {
                ui.set_width(ui.available_width());
                body(ui);
            });
    }

    fn render_roster_page(&mut self, ctx: &egui::Context) {
        match self.screen.clone() {
            Screen::Add => self.render_add_page(ctx),
            Screen::RoomInfo(id) => self.render_room_info_page(ctx, &id),
            Screen::Settings => self.render_settings_page(ctx),
            Screen::About => self.render_about_page(ctx),
            Screen::WintunLicense => self.render_wintun_license_page(ctx),
            _ => {}
        }
    }

    fn render_add_page(&mut self, ctx: &egui::Context) {
        let Some(mut form) = self.add.clone() else {
            self.screen = Screen::Main;
            return;
        };
        let mut back = false;
        let mut cancel = false;
        let mut submit = false;
        let original_address = form.address.clone();
        let original_name = form.display_name.clone();
        Self::page_panel(ctx, |ui| {
            if roster_page_header(ui, "Добавить сеть") { back = true; }
            ui.add(egui::Label::new(label_regular("Введите IP или домен CLI-сервера radrust-hub", 12.0, TEXT_SECONDARY)).wrap());
            ui.add_space(2.0);
            ui.add(egui::Label::new(label_regular("Сервер создаёт комнату отдельно; GUI только подключается к ней.", 10.5, TEXT_MUTED)).wrap());
            ui.add_space(12.0);
            roster_field_label(ui, "Адрес комнаты (IP или домен, можно с портом)");
            ui.add_space(4.0);
            let address_resp = roster_text_input(ui, &mut form.address, "203.0.113.5 или vpn.example.com:42801", true, 12.5, 300);
            if self.focus_input_pending {
                address_resp.request_focus();
                self.focus_input_pending = false;
            }
            ui.add_space(4.0);
            let trimmed = form.address.trim();
            if trimmed.is_empty() {
                ui.label(label_regular(format!("Без порта используется стандартный UDP-порт {DEFAULT_HUB_PORT}."), 10.5, TEXT_MUTED));
            } else {
                match normalize_room_address(trimmed) {
                    Ok(normalized) => {
                        ui.label(label_regular(format!("Сеть будет доступна по адресу {normalized}"), 10.5, TEXT_SECONDARY));
                    }
                    Err(err) => {
                        ui.add(egui::Label::new(label_regular(format!("{err}"), 10.5, WARNING)).wrap());
                    }
                }
            }
            ui.add_space(10.0);
            roster_field_label(ui, "Ваше имя в сети");
            ui.add_space(4.0);
            roster_text_input(ui, &mut form.display_name, "Как вас увидят участники", false, 12.5, 32);
            ui.add_space(4.0);
            ui.add(egui::Label::new(label_regular("Имя увидят участники комнаты. Его можно изменить в настройках.", 10.5, TEXT_MUTED)).wrap());
            ui.add_space(10.0);
            let notice = wintun_page_notice(
                &self.model.tun_backend,
                &self.model.tun_detail,
                self.model.can_wintun,
                self.model.elevated,
                false,
            );
            paint_wintun_notice(ui, &notice);
            if let Some(error) = &form.error {
                ui.add_space(8.0);
                roster_message(ui, error, RosterMessageKind::Error);
            }
            let bottom = 34.0 + 16.0;
            let remaining = ui.available_height();
            ui.add_space((remaining - bottom - 4.0).max(8.0));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let width = ((ui.available_width() - 8.0) * 0.5).floor();
                if roster_button_clicked(ui, width, 34.0, "Отмена", RosterButtonKind::Ghost, true) { cancel = true; }
                if roster_button_clicked(ui, width, 34.0, "Добавить и войти", RosterButtonKind::Primary, true) { submit = true; }
            });
        });
        let changed = form.address != original_address || form.display_name != original_name;
        if changed { form.error = None; }
        if back || cancel {
            self.add = None;
            self.screen = Screen::Main;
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
                self.add = Some(form);
            } else {
                self.backend.send(BackendCmd::AddNetwork {
                    display_name: display,
                    address,
                    use_tun: self.model.can_wintun,
                });
                self.add = None;
                self.screen = Screen::Main;
            }
        } else {
            self.add = Some(form);
        }
    }

    fn render_room_info_page(&mut self, ctx: &egui::Context, id: &str) {
        let Some(mut network) = self.model.store.networks.iter().find(|n| n.id == id).cloned() else {
            self.screen = Screen::Main;
            return;
        };
        let mut selected = network.id.clone();
        let mut back = false;
        let mut close = false;
        let mut copy = false;
        let mut delete = false;
        let networks = self.model.store.networks.clone();
        let snapshots = self.model.snapshots.clone();
        let active_rooms = snapshots.len();
        let total_rooms = networks.len();
        let can_wintun = self.model.can_wintun;
        let tun_backend = self.model.tun_backend.clone();
        Self::page_panel(ctx, |ui| {
            if roster_page_header(ui, "Сведения о комнате") { back = true; }
            if networks.len() > 1 {
                Frame::new()
                    .fill(SURFACE_INPUT)
                    .stroke(Stroke::new(1.0_f32, HAIRLINE))
                    .corner_radius(CornerRadius::same(RADIUS_SMALL))
                    .inner_margin(Margin::symmetric(2, 2))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(2.0, 2.0);
                            for n in &networks {
                                let label = roster_fit_text(ui, &n.name, medium_font(11.5), 132.0);
                                let resp = roster_segment_button(ui, &label, n.id == selected)
                                    .on_hover_text(&n.name);
                                if roster_clicked(ui, &resp) {
                                    selected = n.id.clone();
                                }
                            }
                        });
                    });
                ui.add_space(6.0);
            }
                        let snap = snapshots.get(&selected).cloned();
            let state_text = match snap.as_ref().map(|s| s.state.as_str()) {
                Some("connected") => "Подключено",
                Some("starting") | Some("connecting") => "Подключение…",
                Some("reconnecting") => "Переподключение…",
                Some("error") => "Ошибка",
                _ => "Отключено",
            };
            let state_color = if state_text == "Подключено" { SUCCESS } else if state_text == "Отключено" { TEXT_MUTED } else { WARNING };
            let ip = snap.as_ref().and_then(|s| match (&s.assigned_ip, s.prefix_len) {
                (Some(ip), Some(prefix)) => Some(format!("{ip}/{prefix}")),
                (Some(ip), None) => Some(ip.clone()),
                _ => None,
            });
            let tun = match snap.as_ref() {
                Some(s) if s.tun.ready => {
                    format!("{} · {} · MTU {}", tun_backend, s.tun.adapter_name, s.mtu)
                }
                Some(s) if !s.tun.requested => "Отключён (без IP-трафика)".to_string(),
                Some(_) => "Не активен".to_string(),
                None => "Не запущен".to_string(),
            };
            let hub = snap.as_ref().map(|s| s.hub_endpoint.clone()).unwrap_or_else(|| network.address.clone());
            let (direct, relay) = snap.as_ref().map(|s| {
                let direct = s.peers.iter().filter(|p| p.mode == "direct").count();
                (direct, s.peers.len().saturating_sub(direct))
            }).unwrap_or((0, 0));
            let counters = snap.as_ref().map(|s| s.counters.clone()).unwrap_or_default();
            let reconnects = snap.as_ref().map(|s| s.reconnects).unwrap_or(0);
            let scroll_h = (ui.available_height() - 54.0).max(120.0);
            let scroll_w = ui.available_width();
            let scroll = egui::ScrollArea::vertical()
                .id_salt("roster_room_info_scroll")
                .max_height(scroll_h)
                .auto_shrink([false, false])
                .drag_to_scroll(false)
                .show(ui, |ui| {
                    // Резервируем полосу прокрутки, чтобы значения не уходили под неё.
                    ui.set_width((scroll_w - 12.0).max(120.0));
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let (dot, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                        let c = if state_text == "Подключено" { SUCCESS } else { state_color };
                        if state_text == "Отключено" { ui.painter().circle_stroke(dot.center(), 2.7, Stroke::new(1.0_f32, c)); } else { ui.painter().circle_filled(dot.center(), 3.0, c); }
                        ui.label(label_semi(&network.name, 13.0, TEXT_PRIMARY));
                        ui.label(label_regular(format!("· {}", network.address), 11.0, TEXT_MUTED));
                    });
                    ui.add_space(6.0);
                    let rows: [(&str, String, Color32, bool); 10] = [
                        ("Состояние", state_text.to_string(), state_color, false),
                        ("Комнат активно", format!("{active_rooms} из {total_rooms}"), TEXT_PRIMARY, false),
                        ("Сервер комнаты", hub.clone(), TEXT_PRIMARY, true),
                        ("Ваш виртуальный IP", ip.clone().unwrap_or_else(|| "не назначен".to_string()), if ip.is_some() { TEXT_PRIMARY } else { TEXT_MUTED }, true),
                        ("Виртуальный адаптер", tun, if snap.as_ref().is_some_and(|s| s.tun.ready) { SUCCESS } else if snap.is_some() { WARNING } else { TEXT_MUTED }, false),
                        ("P2P / relay", if snap.is_some() { format!("{direct} напрямую · {relay} через хаб") } else { "—".to_string() }, if direct > 0 { SUCCESS } else if snap.is_some() { TEXT_SECONDARY } else { TEXT_MUTED }, false),
                        ("Получено", format!("{} · {} пакетов", format_bytes(counters.rx_bytes), counters.rx_packets), TEXT_PRIMARY, true),
                        ("Отправлено", format!("{} · {} пакетов", format_bytes(counters.tx_bytes), counters.tx_packets), TEXT_PRIMARY, true),
                        ("Отброшено защитой", format!("{} пакетов", counters.dropped), if counters.dropped > 0 { WARNING } else { TEXT_PRIMARY }, false),
                        ("Переподключений", reconnects.to_string(), TEXT_PRIMARY, true),
                    ];
                    for (idx, (label, value, color, mono)) in rows.iter().enumerate() {
                        roster_fact_row(ui, label, value, *color, *mono, idx + 1 == rows.len());
                    }
                    if let Some(s) = &snap {
                        if !s.tun.requested {
                            let message = if tun_backend == "Wintun" {
                                "В этой комнате Wintun не активен: доступны только участники без IP-трафика. Виртуальный адаптер получает первая подключённая комната (или нет прав администратора)."
                            } else {
                                "В этой комнате VPN-адаптер не активен: доступны только участники без IP-трафика. Виртуальный адаптер получает первая подключённая комната (или нет прав/helper)."
                            };
                            roster_message(ui, message, RosterMessageKind::Info);
                            ui.add_space(6.0);
                        }
                        if let Some(error) = s.last_error.as_deref() {
                            roster_message(ui, error, RosterMessageKind::Info);
                            ui.add_space(6.0);
                        }
                    }
                    if !can_wintun {
                        ui.add_space(2.0);
                        let message = if tun_backend == "Wintun" {
                            "Wintun недоступен в текущем запуске: доступны только участники без IP-трафика."
                        } else {
                            "VPN-адаптер недоступен в текущем запуске: доступны только участники без IP-трафика."
                        };
                        roster_message(ui, message, RosterMessageKind::Info);
                    }
                });
            roster_scroll_focus_ring(ui, scroll.id, scroll.inner_rect);
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if roster_button_clicked(ui, 116.0, 34.0, "Удалить комнату", RosterButtonKind::QuietDanger, true) { delete = true; }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if roster_button_clicked(ui, 72.0, 34.0, "Закрыть", RosterButtonKind::Primary, true) { close = true; }
                    if roster_button_clicked(ui, 126.0, 34.0, "Скопировать адрес", RosterButtonKind::Ghost, true) { copy = true; }
                });
            });
        });
        if selected != network.id && self.model.store.networks.iter().any(|n| n.id == selected) {
            self.screen = Screen::RoomInfo(selected.clone());
            network.id = selected;
        }
        if back || close {
            self.screen = Screen::Main;
            return;
        }
        if copy {
            let address = network.address.clone();
            self.copy_room_address(ctx, &address);
        }
        if delete {
            self.screen = Screen::DeleteRoom {
                room_id: network.id.clone(),
                name: network.name.clone(),
                stage: DeleteStage::Confirm,
                return_to: DeleteReturn::RoomInfo,
            };
        }
    }

    fn render_settings_page(&mut self, ctx: &egui::Context) {
        let mut name = self.settings_name.clone();
        let mut back = false;
        let mut save = false;
        let mut open_about = false;
        let original_name = name.clone();
        Self::page_panel(ctx, |ui| {
            if roster_page_header(ui, "Настройки") { back = true; }
            roster_field_label(ui, "Имя в сети");
            ui.add_space(4.0);
            let name_resp = roster_text_input(ui, &mut name, "Имя для новых подключений", false, 12.5, 32);
            if self.focus_input_pending {
                name_resp.request_focus();
                self.focus_input_pending = false;
            }
            ui.add_space(4.0);
            ui.add(egui::Label::new(label_regular("Применяется к новым подключениям. Уже открытые комнаты сохраняют имя до переподключения.", 10.5, TEXT_MUTED)).wrap());
            ui.add_space(10.0);
            let notice = wintun_page_notice(
                &self.model.tun_backend,
                &self.model.tun_detail,
                self.model.can_wintun,
                self.model.elevated,
                true,
            );
            paint_wintun_notice(ui, &notice);
            ui.add_space(12.0);
            let changed = name != original_name;
            if let Some(error) = &self.settings_error {
                roster_message(ui, error, RosterMessageKind::Error);
                ui.add_space(8.0);
            } else if self.settings_saved && !changed {
                roster_message(ui, "Настройки сохранены", RosterMessageKind::Success);
                ui.add_space(8.0);
            }
            let width = ui.available_width();
            let about = roster_button(ui, width, 34.0, &format!("О программе · RadRust VPN {}", env!("CARGO_PKG_VERSION")), RosterButtonKind::Ghost, true);
            if roster_clicked(ui, &about) { open_about = true; }
            let bottom = 34.0 + 16.0;
            let remaining = ui.available_height();
            ui.add_space((remaining - bottom - 4.0).max(8.0));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let w = ((ui.available_width() - 8.0) * 0.5).floor();
                if roster_button_clicked(ui, w, 34.0, "Отмена", RosterButtonKind::Ghost, true) { back = true; }
                if roster_button_clicked(ui, w, 34.0, "Сохранить", RosterButtonKind::Primary, true) { save = true; }
            });
        });
        if save {
            let trimmed = name.trim().to_string();
            if trimmed.is_empty() {
                self.settings_error = Some("Имя в сети не может быть пустым".to_string());
                self.settings_saved = false;
            } else {
                self.backend.send(BackendCmd::UpdateSettings {
                    display_name: trimmed,
                    use_tun: self.model.can_wintun,
                });
                self.settings_error = None;
                self.settings_saved = true;
            }
        }
        let changed = name != original_name;
        if changed && !save {
            self.settings_saved = false;
            self.settings_error = None;
        }
        // Сохраняем введённые значения, чтобы вернуться к ним при ошибке/навигации.
        self.settings_name = name;
        if open_about {
            self.screen = Screen::About;
            return;
        }
        if back {
            self.screen = Screen::Main;
        }
    }

    fn render_about_page(&mut self, ctx: &egui::Context) {
        let mut back = false;
        let mut close = false;
        let mut license = false;
        let tun_backend = self.model.tun_backend.clone();
        let license_label = if tun_backend == "Wintun" {
            "Лицензия Wintun"
        } else {
            "Лицензии компонентов"
        };
        let license_width = if tun_backend == "Wintun" { 152.0 } else { 180.0 };
        Self::page_panel(ctx, |ui| {
            if roster_page_header(ui, "О программе") { back = true; }
            let scroll_h = (ui.available_height() - 54.0).max(120.0);
            let scroll_w = ui.available_width();
            let scroll = egui::ScrollArea::vertical()
                .id_salt("roster_about_scroll")
                .max_height(scroll_h)
                .auto_shrink([false, false])
                .drag_to_scroll(false)
                .show(ui, |ui| {
                    // Резервируем полосу прокрутки, чтобы рамка и текст не уходили под неё.
                    ui.set_width((scroll_w - 12.0).max(120.0));
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        let (rect, _) = ui.allocate_exact_size(Vec2::splat(44.0), Sense::hover());
                        paint_roster_brand_mark(ui.painter(), rect);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.label(label_semi("RadRust VPN", 16.0, TEXT_PRIMARY));
                            ui.label(label_mono(format!("Версия {}", env!("CARGO_PKG_VERSION")), 10.5, TEXT_MUTED));
                        });
                    });
                    ui.add_space(8.0);
                    ui.add(egui::Label::new(label_regular("Нативный многокомнатный VPN-клиент. Комнаты создаёт только отдельный CLI-сервер radrust-hub.", 11.5, TEXT_SECONDARY)).wrap());
                    ui.add_space(10.0);
                    let interface_fact = if tun_backend == "Wintun" {
                        "Интерфейс: egui / eframe, системный рендерер Windows."
                    } else {
                        "Интерфейс: egui / eframe, системный рендерер ОС."
                    };
                    let vpn_fact = if tun_backend == "Wintun" {
                        "VPN: Wintun L3, IPv4, при запуске от имени администратора."
                    } else {
                        "VPN: системный TUN L3, IPv4 через helper или права root."
                    };
                    let facts = [
                        interface_fact,
                        "Комнаты: IP или домен CLI-сервера; можно подключиться к одной или ко всем сразу.",
                        "У каждой комнаты свои участники, виртуальный IP, RTT и статус P2P/relay.",
                        "Транспорт: QUIC + TLS 1.3. IP-трафик идёт напрямую P2P, при недоступности — через relay хаба.",
                        "Сертификат хаба закрепляется при первом добавлении; прямой пир доказывает ключ Ed25519.",
                        vpn_fact,
                    ];
                    for (i, line) in facts.iter().enumerate() {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            let (num, _) = ui.allocate_exact_size(Vec2::new(20.0, 18.0), Sense::hover());
                            ui.painter().text(num.left_top(), Align2::LEFT_TOP, format!("{:02}", i + 1), mono_medium_font(9.5), TEXT_MUTED);
                            ui.add(egui::Label::new(label_regular(*line, 11.5, TEXT_MUTED)).wrap());
                        });
                        ui.add_space(4.0);
                    }
                    ui.add_space(6.0);
                    Frame::new()
                        .fill(SURFACE_INPUT)
                        .stroke(Stroke::new(1.0_f32, HAIRLINE))
                        .corner_radius(CornerRadius::same(RADIUS_MEDIUM))
                        .inner_margin(Margin::symmetric(12, 10))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(label_mono("НЕЗАВИСИМАЯ РЕАЛИЗАЦИЯ", 9.5, TEXT_MUTED));
                            ui.add_space(4.0);
                            ui.add(egui::Label::new(label_regular("RadRust VPN — независимая clean-room реализация на Rust. Не связана с Famatech и не совместима с оригинальным Radmin VPN, его клиентами и серверами.", 11.5, TEXT_SECONDARY)).wrap());
                        });
                    ui.add_space(8.0);
                    ui.add(egui::Label::new(label_regular("Шрифты Onest и IBM Plex Mono используются по лицензии SIL Open Font License 1.1.", 10.2, TEXT_MUTED)).wrap());
                });
            roster_scroll_focus_ring(ui, scroll.id, scroll.inner_rect);
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if roster_button_clicked(ui, license_width, 34.0, license_label, RosterButtonKind::Ghost, true) { license = true; }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if roster_button_clicked(ui, 104.0, 34.0, "Закрыть", RosterButtonKind::Primary, true) { close = true; }
                });
            });
        });
        if license {
            self.screen = Screen::WintunLicense;
        } else if back {
            self.screen = Screen::Settings;
        } else if close {
            self.screen = Screen::Main;
        }
    }

    fn render_wintun_license_page(&mut self, ctx: &egui::Context) {
        let mut back = false;
        let mut close = false;
        Self::page_panel(ctx, |ui| {
            let heading = if cfg!(windows) {
                "Лицензия Wintun"
            } else {
                "Лицензии компонентов"
            };
            if roster_page_header(ui, heading) { back = true; }
            #[cfg(windows)]
            {
            ui.add(egui::Label::new(label_regular(
                format!("Официальный Wintun {} amd64 встроен в этот EXE без изменений", radrust::wintun_embedded::EMBEDDED_WINTUN_VERSION),
                11.5,
                TEXT_SECONDARY,
            )).wrap());
            ui.add_space(8.0);
            Frame::new()
                .fill(SURFACE_INPUT)
                .stroke(Stroke::new(1.0_f32, HAIRLINE))
                .corner_radius(CornerRadius::same(RADIUS_MEDIUM))
                .inner_margin(Margin::symmetric(10, 9))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(label_mono("SHA-256 ВСТРОЕННОГО WINTUN.DLL", 9.5, TEXT_MUTED));
                    ui.add_space(4.0);
                    ui.add(egui::Label::new(RichText::new(radrust::wintun_embedded::EMBEDDED_WINTUN_SHA256).font(mono_font(10.0)).color(TEXT_PRIMARY)).wrap());
                });
            ui.add_space(8.0);
            Frame::new()
                .fill(SURFACE_INPUT)
                .stroke(Stroke::new(1.0_f32, HAIRLINE))
                .corner_radius(CornerRadius::same(RADIUS_MEDIUM))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let scroll_w = ui.available_width();
                    let scroll = egui::ScrollArea::vertical()
                        .id_salt("wintun_license_scroll")
                        .max_height(230.0)
                        .auto_shrink([false, true])
                        .drag_to_scroll(false)
                        .show(ui, |ui| {
                            ui.set_width((scroll_w - 12.0).max(120.0));
                            ui.add(egui::Label::new(label_regular(radrust::wintun_embedded::EMBEDDED_WINTUN_LICENSE, 10.5, TEXT_SECONDARY)).wrap());
                        });
                    roster_scroll_focus_ring(ui, scroll.id, scroll.inner_rect);
                });
            }
            #[cfg(not(windows))]
            {
                let probe = radrust::tun::probe();
                ui.add(egui::Label::new(label_regular(
                    format!(
                        "Платформенный TUN-адаптер ({}) использует системный интерфейс ОС; встроенных сторонних драйверов нет.",
                        probe.backend.name()
                    ),
                    11.5,
                    TEXT_SECONDARY,
                )).wrap());
                ui.add_space(8.0);
                Frame::new()
                    .fill(SURFACE_INPUT)
                    .stroke(Stroke::new(1.0_f32, HAIRLINE))
                    .corner_radius(CornerRadius::same(RADIUS_MEDIUM))
                    .inner_margin(Margin::symmetric(10, 9))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(label_mono("TUN BACKEND", 9.5, TEXT_MUTED));
                        ui.add_space(4.0);
                        ui.add(egui::Label::new(
                            RichText::new(probe.backend.name()).font(mono_font(10.0)).color(TEXT_PRIMARY)
                        ).wrap());
                    });
                ui.add_space(8.0);
                Frame::new()
                    .fill(SURFACE_INPUT)
                    .stroke(Stroke::new(1.0_f32, HAIRLINE))
                    .corner_radius(CornerRadius::same(RADIUS_MEDIUM))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let scroll_w = ui.available_width();
                        let scroll = egui::ScrollArea::vertical()
                            .id_salt("wintun_license_scroll")
                            .max_height(230.0)
                            .auto_shrink([false, true])
                            .drag_to_scroll(false)
                            .show(ui, |ui| {
                                ui.set_width((scroll_w - 12.0).max(120.0));
                                ui.add(egui::Label::new(label_regular(include_str!("../../../LICENSE"), 10.5, TEXT_SECONDARY)).wrap());
                            });
                        roster_scroll_focus_ring(ui, scroll.id, scroll.inner_rect);
                    });
            }
            let bottom = 34.0 + 16.0;
            let remaining = ui.available_height();
            ui.add_space((remaining - bottom - 4.0).max(8.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if roster_button_clicked(ui, 110.0, 34.0, "Закрыть", RosterButtonKind::Primary, true) { close = true; }
            });
        });
        if back || close { self.screen = Screen::About; }
    }

    fn render_delete_room_modal(&mut self, ctx: &egui::Context) {
        let Screen::DeleteRoom { room_id, name, stage, return_to } = self.screen.clone() else { return; };
        let screen = ctx.screen_rect();
        let mut scrim_clicked = false;
        egui::Area::new(Id::new("roster_delete_scrim"))
            // Затемнение всегда ниже карточки: иначе после клика по фону оно всплывает над ней.
            .order(Order::Middle)
            .fixed_pos(Pos2::ZERO)
            .show(ctx, |ui| {
                // Клик по затемнению закрывает окно; фокус остаётся на кнопках модального окна.
                let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::CLICK);
                let scrim = Rect::from_min_max(Pos2::new(rect.left(), rect.top() + TITLEBAR_H), rect.max);
                ui.painter().rect_filled(scrim, CornerRadius::ZERO, Color32::from_black_alpha(178));
                scrim_clicked = resp.clicked();
            });
        let mut cancel = false;
        let mut confirm = false;
        let mut finish = false;
        let card_width = 352.0_f32.min(screen.width() - 28.0);
        let response = egui::Area::new(Id::new("roster_delete_card"))
            .order(Order::Foreground)
            .anchor(Align2::CENTER_CENTER, Vec2::new(0.0, TITLEBAR_H * 0.5))
            .show(ctx, |ui| {
                Frame::new()
                    .fill(SURFACE_RAISED)
                    .stroke(Stroke::new(1.0_f32, BORDER_CONTROL))
                    .corner_radius(CornerRadius::same(RADIUS_LARGE))
                    .inner_margin(Margin::same(18))
                    .show(ui, |ui| {
                        ui.set_width(card_width - 36.0);
                        ui.spacing_mut().item_spacing.y = 4.0;
                        match stage {
                            DeleteStage::Confirm => {
                                ui.label(label_semi("Удалить комнату из списка?", 18.0, TEXT_PRIMARY));
                                ui.add_space(6.0);
                                let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 30.0), Sense::hover());
                                ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_TAG), SURFACE_INPUT);
                                ui.painter().text(Pos2::new(rect.left() + 9.0, rect.center().y), Align2::LEFT_CENTER, "Комната", regular_font(10.5), TEXT_MUTED);
                                ui.painter().text(Pos2::new(rect.right() - 9.0, rect.center().y), Align2::RIGHT_CENTER, &name, mono_medium_font(10.5), TEXT_PRIMARY);
                                ui.add_space(6.0);
                                ui.add(egui::Label::new(label_regular(
                                    "Сохранённый адрес, профиль и закреплённый сертификат этой комнаты будут удалены с этого компьютера. Если комната подключена, она будет отключена. Сам CLI-сервер и другие участники затронуты не будут.",
                                    11.5,
                                    TEXT_SECONDARY,
                                )).wrap());
                                ui.add_space(12.0);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    let w = ((ui.available_width() - 8.0) * 0.5).floor();
                                    if roster_button_clicked(ui, w, 34.0, "Отмена", RosterButtonKind::Ghost, true) { cancel = true; }
                                    if roster_button_clicked(ui, w, 34.0, "Удалить комнату", RosterButtonKind::Danger, true) { confirm = true; }
                                });
                            }
                            DeleteStage::Done => {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    let (glyph, _) = ui.allocate_exact_size(Vec2::splat(MODAL_CHECK_CIRCLE_SIZE), Sense::hover());
                                    ui.painter().circle_filled(
                                        glyph.center(),
                                        MODAL_CHECK_CIRCLE_SIZE * 0.5,
                                        with_alpha(SUCCESS, 0.12),
                                    );
                                    paint_check_mark(
                                        ui.painter(),
                                        glyph.center(),
                                        MODAL_CHECK_SIZE,
                                        SUCCESS,
                                    );
                                    ui.label(label_semi("Комната удалена из списка", 15.5, TEXT_PRIMARY));
                                });
                                ui.add_space(6.0);
                                ui.add(egui::Label::new(label_regular(
                                    format!("«{name}» больше не отображается в списке. Если она была подключена, соединение остановлено."),
                                    11.5,
                                    TEXT_SECONDARY,
                                )).wrap());
                                ui.add_space(12.0);
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if roster_button_clicked(ui, 176.0, 34.0, "Вернуться к списку", RosterButtonKind::Primary, true) { finish = true; }
                                });
                            }
                        }
                    });
            });
        let card_rect = response.response.rect;
        if scrim_clicked {
            let pointer = ctx.input(|i| i.pointer.interact_pos());
            if pointer.is_some_and(|p| !card_rect.contains(p)) {
                if stage == DeleteStage::Confirm { cancel = true; } else { finish = true; }
            }
        }
        if cancel {
            match return_to {
                DeleteReturn::RoomInfo if self.model.store.networks.iter().any(|n| n.id == room_id) => self.screen = Screen::RoomInfo(room_id),
                _ => self.screen = Screen::Main,
            }
        } else if confirm {
            self.backend.send(BackendCmd::Forget { id: room_id.clone() });
            self.screen = Screen::DeleteRoom { room_id, name, stage: DeleteStage::Done, return_to };
        } else if finish {
            self.screen = Screen::Main;
        }
    }
}
