// Mandatory startup update gate. The backend is created only after UpToDate.
// Экран обновления в стиле «Список» v5: 440×660 под общим titlebar,
// шапка-страница, карточка состояния и действия внизу. Цвета — только theme.rs.

use radrust::updater::{CheckOutcome, HttpsTransport, UpdateInfo, Version};

const UPDATER_KICKER: &str = "RadRust VPN · обновление";
const UPDATER_FOOTNOTE: &str =
    "Проверка выполняется при каждом запуске. RadRust не передаёт данные ваших комнат GitHub.";

enum GateEvent {
    Progress(u64, u64, &'static str),
    CheckDone(Result<CheckOutcome, String>),
    InstallDone(Result<(), String>),
}

#[derive(Clone)]
enum GateView {
    Checking,
    Required(UpdateInfo),
    Working {
        received: u64,
        total: u64,
        label: &'static str,
    },
    Installing {
        received: u64,
        total: u64,
    },
    Failed(String),
}

enum UpdaterAction {
    None,
    Close,
    Retry,
    Install(UpdateInfo),
}

impl GateView {
    fn header(&self) -> (&'static str, String, Color32) {
        match self {
            Self::Checking => (
                "Проверяем обновления…",
                "Перед запуском RadRust VPN проверяет последний официальный релиз GitHub. Подключения и VPN ещё не запущены.".to_string(),
                TEXT_PRIMARY,
            ),
            Self::Required(info) => (
                "Доступно обязательное обновление",
                format!(
                    "Установлена {} · последняя версия {}",
                    info.current.display(),
                    info.latest.display()
                ),
                TEXT_PRIMARY,
            ),
            Self::Working { label, .. } => ("Обновляем RadRust VPN", (*label).to_string(), TEXT_PRIMARY),
            Self::Installing { .. } => (
                "Устанавливаем обновление…",
                format!(
                    "RadRust VPN v{} · текущая версия останется до успешной замены",
                    env!("CARGO_PKG_VERSION")
                ),
                TEXT_PRIMARY,
            ),
            Self::Failed(_) => (
                "Не удалось обновить или проверить версию",
                "RadRust VPN не запускает обычный интерфейс без подтверждения последней версии.".to_string(),
                DANGER,
            ),
        }
    }
}

struct UpdaterApp {
    view: GateView,
    events: std::sync::mpsc::Receiver<GateEvent>,
    tx: std::sync::mpsc::Sender<GateEvent>,
    ready: bool,
}

impl UpdaterApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_fonts(&cc.egui_ctx);
        let (tx, events) = std::sync::mpsc::channel();
        let mut app = Self {
            view: GateView::Checking,
            events,
            tx,
            ready: false,
        };
        #[cfg(debug_assertions)]
        let debug_fixture = app.apply_debug_fixture();
        #[cfg(not(debug_assertions))]
        let debug_fixture = false;
        if !debug_fixture {
            app.start_check();
        }
        app
    }

    // Только debug: фиксирует экран без сетевого запроса для визуальной проверки.
    #[cfg(debug_assertions)]
    fn apply_debug_fixture(&mut self) -> bool {
        let Ok(mode) = std::env::var("RADRUST_GUI_DEBUG_UPDATER") else {
            return false;
        };
        match mode.trim().to_ascii_lowercase().as_str() {
            "checking" => self.view = GateView::Checking,
            "required" => self.view = GateView::Required(debug_update_info()),
            "downloading" => {
                let total = debug_update_info().asset_size;
                self.view = GateView::Working {
                    received: total * 43 / 100,
                    total,
                    label: "Скачиваем и проверяем обновление…",
                };
            }
            "installing" => {
                let total = debug_update_info().asset_size;
                self.view = GateView::Installing {
                    received: total * 286 / 384,
                    total,
                };
            }
            "failed" => {
                self.view = GateView::Failed(
                    "Не удалось проверить последнюю версию: GitHub недоступен или превышен таймаут. Проверьте подключение к интернету, настройки прокси и системное время, затем повторите попытку. Если ошибка повторяется, скачайте официальный EXE и SHA256SUMS вручную со страницы GitHub Releases и сверьте SHA-256 перед запуском."
                        .to_string(),
                );
            }
            _ => return false,
        }
        true
    }

    fn start_check(&mut self) {
        self.view = GateView::Checking;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = Version::current().and_then(|current| {
                let mut transport = HttpsTransport::new()?;
                radrust::updater::check_latest(&mut transport, current)
            });
            let _ = tx.send(GateEvent::CheckDone(result));
        });
    }

    fn start_install(&mut self, info: UpdateInfo) {
        self.view = GateView::Working {
            received: 0,
            total: info.asset_size,
            label: "Скачиваем обновление…",
        };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = (|| {
                let mut transport = HttpsTransport::new()?;
                let mut last = 255u64;
                let path = radrust::updater::download_verified(
                    &mut transport,
                    &info,
                    &mut |received, total| {
                        let percent = received.saturating_mul(100).checked_div(total).unwrap_or(0);
                        if percent != last {
                            last = percent;
                            let _ = tx.send(GateEvent::Progress(
                                received,
                                total,
                                "Скачиваем и проверяем обновление…",
                            ));
                        }
                    },
                )?;
                let _ = tx.send(GateEvent::Progress(
                    info.asset_size,
                    info.asset_size,
                    "Проверяем SHA-256 и запускаем установку…",
                ));
                radrust::updater::launch_installer(&path, &info.expected_sha256)
            })();
            let _ = tx.send(GateEvent::InstallDone(result));
        });
    }

    fn poll(&mut self, ctx: &egui::Context) {
        while let Ok(event) = self.events.try_recv() {
            match event {
                GateEvent::Progress(received, total, label) => {
                    self.view = GateView::Working {
                        received,
                        total,
                        label,
                    };
                }
                GateEvent::CheckDone(Ok(CheckOutcome::UpToDate { .. })) => self.ready = true,
                GateEvent::CheckDone(Ok(CheckOutcome::Required(info))) => {
                    self.view = GateView::Required(info);
                }
                GateEvent::CheckDone(Err(e)) => self.view = GateView::Failed(e),
                GateEvent::InstallDone(Ok(())) => {
                    let (received, total) = match &self.view {
                        GateView::Working {
                            received, total, ..
                        } => (*received, *total),
                        _ => (1, 1),
                    };
                    self.view = GateView::Installing { received, total };
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
                GateEvent::InstallDone(Err(e)) => self.view = GateView::Failed(e),
            }
        }
        ctx.request_repaint_after(Duration::from_millis(80));
    }

    fn paint_page(&self, ui: &mut Ui) -> UpdaterAction {
        ui.spacing_mut().item_spacing.y = 0.0;
        let (title, description, title_color) = self.view.header();
        paint_updater_header(ui, title, &description, title_color);
        ui.add_space(14.0);

        // Нижний блок фиксированной высоты: ряд действий (34) + отступ (12) + сноска.
        let footer_h = 76.0;
        let body_h = (ui.available_height() - footer_h).max(140.0);
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), body_h),
            Layout::top_down(Align::LEFT),
            |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 0.0;
                paint_updater_card(ui, &self.view, body_h);
            },
        );
        let leftover = ui.available_height();
        if leftover > footer_h {
            ui.add_space(leftover - footer_h);
        }
        let action = paint_updater_actions(ui, &self.view);
        ui.add_space(12.0);
        ui.add(egui::Label::new(label_regular(UPDATER_FOOTNOTE, 10.3, TEXT_MUTED)).wrap());
        action
    }
}

impl eframe::App for UpdaterApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll(ctx);
        paint_roster_titlebar(ctx, None);
        let mut action = UpdaterAction::None;
        egui::CentralPanel::default()
            .frame(Frame::new().fill(SURFACE).inner_margin(Margin {
                left: 14,
                right: 14,
                top: 10,
                bottom: 14,
            }))
            .show(ctx, |ui| {
                ui.set_width(ui.available_width());
                action = self.paint_page(ui);
            });
        match action {
            UpdaterAction::None => {}
            UpdaterAction::Close => ctx.send_viewport_cmd(ViewportCommand::Close),
            UpdaterAction::Retry => self.start_check(),
            UpdaterAction::Install(info) => self.start_install(info),
        }
    }
}

fn paint_updater_header(ui: &mut Ui, title: &str, description: &str, title_color: Color32) {
    roster_kicker(ui, UPDATER_KICKER);
    ui.add_space(5.0);
    ui.add(egui::Label::new(label_semi(title, 20.0, title_color)).wrap());
    ui.add_space(4.0);
    ui.add(egui::Label::new(label_regular(description, 12.0, TEXT_SECONDARY)).wrap());
}

fn paint_updater_card(ui: &mut Ui, view: &GateView, body_h: f32) {
    match view {
        GateView::Checking => paint_checking_body(ui),
        GateView::Required(info) => paint_required_body(ui, info),
        GateView::Working {
            received, total, ..
        } => paint_working_body(ui, *received, *total),
        GateView::Installing { received, total } => {
            paint_installing_body(ui, *received, *total)
        }
        GateView::Failed(error) => paint_failed_body(ui, error, body_h),
    }
}

fn updater_card<R>(ui: &mut Ui, body: impl FnOnce(&mut Ui) -> R) -> R {
    Frame::new()
        .fill(SURFACE_RAISED)
        .stroke(Stroke::new(1.0_f32, HAIRLINE))
        .corner_radius(CornerRadius::same(RADIUS_LARGE))
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            body(ui)
        })
        .inner
}

fn paint_status_line(ui: &mut Ui, text: &str, severity: RosterSeverity) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 7.0;
        let (icon, _) = ui.allocate_exact_size(Vec2::splat(UPDATER_STATUS_CHECK_SIZE), Sense::hover());
        if severity == RosterSeverity::Ok {
            paint_check_mark(ui.painter(), icon.center(), UPDATER_STATUS_CHECK_SIZE, SUCCESS);
        } else {
            paint_roster_severity(ui.painter(), icon.center(), UPDATER_STATUS_CHECK_SIZE, severity, SURFACE_RAISED);
        }
        let color = if severity == RosterSeverity::Ok {
            TEXT_SECONDARY
        } else {
            TEXT_PRIMARY
        };
        ui.add(egui::Label::new(label_medium(text, 11.5, color)).wrap());
    });
}

fn paint_checking_body(ui: &mut Ui) {
    updater_card(ui, |ui| {
        paint_status_line(
            ui,
            "Сверяем версию с официальным релизом GitHub",
            RosterSeverity::Info,
        );
        ui.add_space(8.0);
        ui.add(
            egui::Label::new(label_regular(
                "Сверяются тег последнего стабильного релиза, наличие официального EXE и SHA-256 с файлом SHA256SUMS. Если GitHub недоступен или данные не совпадают, появится ошибка с возможностью повторить проверку.",
                11.5,
                TEXT_MUTED,
            ))
            .wrap(),
        );
    });
}

fn paint_version_strip(ui: &mut Ui, info: &UpdateInfo) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 52.0), Sense::hover());
    let painter = ui.painter_at(rect);
    let radius = CornerRadius::same(RADIUS_MEDIUM);
    painter.rect_filled(rect, radius, SURFACE_INPUT);
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0_f32, HAIRLINE),
        StrokeKind::Inside,
    );
    let kicker_y = rect.top() + 16.0;
    let value_y = rect.top() + 35.0;
    painter.text(
        Pos2::new(rect.left() + 13.0, kicker_y),
        Align2::LEFT_CENTER,
        "УСТАНОВЛЕНА",
        mono_medium_font(9.0),
        TEXT_MUTED,
    );
    painter.text(
        Pos2::new(rect.left() + 13.0, value_y),
        Align2::LEFT_CENTER,
        info.current.display(),
        mono_medium_font(13.5),
        TEXT_SECONDARY,
    );
    painter.text(
        Pos2::new(rect.right() - 13.0, kicker_y),
        Align2::RIGHT_CENTER,
        "ДОСТУПНА",
        mono_medium_font(9.0),
        TEXT_MUTED,
    );
    painter.text(
        Pos2::new(rect.right() - 13.0, value_y),
        Align2::RIGHT_CENTER,
        info.latest.display(),
        mono_medium_font(13.5),
        ACCENT_TEXT,
    );
    let cy = rect.center().y + 1.0;
    let arrow = Stroke::new(1.5_f32, TEXT_MUTED);
    let tip = Pos2::new(rect.center().x + 12.0, cy);
    painter.line_segment([Pos2::new(rect.center().x - 12.0, cy), tip], arrow);
    painter.line_segment([tip, Pos2::new(tip.x - 7.0, cy - 5.0)], arrow);
    painter.line_segment([tip, Pos2::new(tip.x - 7.0, cy + 5.0)], arrow);
}

fn paint_required_body(ui: &mut Ui, info: &UpdateInfo) {
    updater_card(ui, |ui| {
        paint_version_strip(ui, info);
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let (icon, _) =
                ui.allocate_exact_size(Vec2::splat(UPDATER_WARNING_INFO_SIZE), Sense::hover());
            paint_roster_icon(
                ui.painter(),
                icon.center(),
                UPDATER_WARNING_INFO_SIZE,
                RosterIcon::Info,
                TEXT_MUTED,
            );
            ui.add(
                egui::Label::new(label_regular(
                    format!("Загрузка с GitHub · {}", format_bytes(info.asset_size)),
                    11.0,
                    TEXT_MUTED,
                ))
                .wrap(),
            );
        });
        ui.add_space(10.0);
        ui.add(
            egui::Label::new(label_regular(
                "Новый EXE скачается с официального GitHub Release, будет проверен по SHA-256, заменит текущий файл и программа откроется заново.",
                12.0,
                TEXT_SECONDARY,
            ))
            .wrap(),
        );
        ui.add_space(8.0);
        ui.add(
            egui::Label::new(label_regular(
                "Можно закрыть RadRust VPN без обновления — текущая версия останется на диске.",
                11.3,
                TEXT_MUTED,
            ))
            .wrap(),
        );
    });
}

fn paint_working_body(ui: &mut Ui, received: u64, total: u64) {
    updater_card(ui, |ui| {
        let fraction = if total > 0 {
            (received as f32 / total as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let (track, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 10.0), Sense::hover());
        let radius = CornerRadius::same(5);
        let painter = ui.painter().clone();
        painter.rect_filled(track, radius, SURFACE_INPUT);
        let filled_width = track.width() * fraction;
        if filled_width > 0.0 {
            let filled = Rect::from_min_size(track.min, Vec2::new(filled_width, track.height()));
            painter.rect_filled(filled, radius, ACCENT);
        }
        painter.rect_stroke(
            track,
            radius,
            Stroke::new(1.0_f32, HAIRLINE),
            StrokeKind::Inside,
        );
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("{:.0}%", fraction * 100.0))
                    .font(mono_medium_font(12.0))
                    .color(TEXT_PRIMARY),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let amount = if total > 0 {
                    format!(
                        "{} из {}",
                        format_bytes(received.min(total)),
                        format_bytes(total)
                    )
                } else {
                    format_bytes(received)
                };
                ui.label(
                    RichText::new(amount)
                        .font(mono_font(10.5))
                        .color(TEXT_MUTED),
                );
            });
        });
        ui.add_space(12.0);
        let (line, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
        ui.painter()
            .rect_filled(line, CornerRadius::ZERO, with_alpha(HAIRLINE, 0.7));
        ui.add_space(10.0);
        ui.add(
            egui::Label::new(label_regular(
                "Не закрывайте программу во время замены EXE. При закрытии до установки текущая версия останется на диске.",
                11.3,
                TEXT_MUTED,
            ))
            .wrap(),
        );
    });
}

fn paint_installing_body(ui: &mut Ui, received: u64, total: u64) {
    updater_card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            let (orbit, _) =
                ui.allocate_exact_size(Vec2::splat(UPDATER_ORBIT_SIZE), Sense::hover());
            ui.painter()
                .circle_filled(orbit.center(), UPDATER_ORBIT_SIZE * 0.5, SURFACE_INPUT);
            ui.painter().circle_stroke(
                orbit.center(),
                UPDATER_ORBIT_SIZE * 0.5 - 1.0,
                Stroke::new(1.5_f32, TOPO_RELAY),
            );
            paint_roster_icon(
                ui.painter(),
                orbit.center(),
                UPDATER_SHIELD_SIZE,
                RosterIcon::Shield,
                ACCENT_TEXT,
            );
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.add(
                    egui::Label::new(label_semi(
                        "Проверяем SHA-256 и заменяем EXE",
                        13.0,
                        TEXT_PRIMARY,
                    ))
                    .wrap(),
                );
                ui.add(
                    egui::Label::new(label_regular(
                        "Программа будет закрыта и открыта заново. Не выключайте компьютер.",
                        11.0,
                        TEXT_SECONDARY,
                    ))
                    .wrap(),
                );
            });
        });
        ui.add_space(16.0);
        let fraction = if total > 0 {
            (received as f32 / total as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let (track, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 10.0), Sense::hover());
        let radius = CornerRadius::same(5);
        let painter = ui.painter().clone();
        painter.rect_filled(track, radius, SURFACE_INPUT);
        let filled_width = track.width() * fraction;
        if filled_width > 0.0 {
            let filled =
                Rect::from_min_size(track.min, Vec2::new(filled_width, track.height()));
            painter.rect_filled(filled, radius, ACCENT);
        }
        painter.rect_stroke(
            track,
            radius,
            Stroke::new(1.0_f32, HAIRLINE),
            StrokeKind::Inside,
        );
        ui.add_space(12.0);
        paint_status_line(ui, "SHA-256 проверен · записываем новый файл", RosterSeverity::Ok);
        ui.add_space(12.0);
        Frame::new()
            .fill(SURFACE_INPUT)
            .stroke(Stroke::new(1.0_f32, HAIRLINE))
            .corner_radius(CornerRadius::same(RADIUS_MEDIUM))
            .inner_margin(Margin::symmetric(12, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let (icon, _) = ui.allocate_exact_size(
                        Vec2::splat(UPDATER_WARNING_INFO_SIZE),
                        Sense::hover(),
                    );
                    paint_roster_icon(
                        ui.painter(),
                        icon.center(),
                        UPDATER_WARNING_INFO_SIZE,
                        RosterIcon::Info,
                        TEXT_MUTED,
                    );
                    ui.add(
                        egui::Label::new(label_regular(
                            "Не запускайте новый EXE вручную во время установки. При ошибке текущая версия останется на диске.",
                            10.5,
                            TEXT_MUTED,
                        ))
                        .wrap(),
                    );
                });
            });
    });
}

fn paint_failed_body(ui: &mut Ui, error: &str, body_h: f32) {
    updater_card(ui, |ui| {
        ui.label(
            RichText::new("ТЕКСТ ОШИБКИ")
                .font(mono_medium_font(9.0))
                .color(DANGER),
        );
        ui.add_space(6.0);
        // Длинный текст ошибки прокручивается внутри карточки и не распирает окно 440×660.
        let scroll_max = (body_h - 200.0).max(72.0);
        Frame::new()
            .fill(lerp_color(SURFACE_INPUT, DANGER, 0.07))
            .stroke(Stroke::new(1.0_f32, lerp_color(HAIRLINE, DANGER, 0.34)))
            .corner_radius(CornerRadius::same(RADIUS_MEDIUM))
            .inner_margin(Margin::symmetric(12, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 0.0;
                ScrollArea::vertical()
                    .id_salt("updater_error_scroll")
                    .max_height(scroll_max)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.add(egui::Label::new(label_regular(error, 12.0, TEXT_PRIMARY)).wrap());
                    });
            });
        ui.add_space(10.0);
        ui.add(
            egui::Label::new(label_regular(
                "Проверьте доступ к GitHub и повторите либо закройте программу.",
                11.3,
                TEXT_MUTED,
            ))
            .wrap(),
        );
    });
}

fn paint_updater_actions(ui: &mut Ui, view: &GateView) -> UpdaterAction {
    let mut action = UpdaterAction::None;
    ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width(), 34.0),
        Layout::right_to_left(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            match view {
                GateView::Checking => {
                    if roster_button_clicked(
                        ui,
                        104.0,
                        34.0,
                        "Закрыть",
                        RosterButtonKind::Primary,
                        true,
                    ) {
                        action = UpdaterAction::Close;
                    }
                }
                GateView::Required(info) => {
                    if roster_button_clicked(
                        ui,
                        132.0,
                        34.0,
                        "Обновить",
                        RosterButtonKind::Primary,
                        true,
                    ) {
                        action = UpdaterAction::Install(info.clone());
                    }
                    if roster_button_clicked(
                        ui,
                        104.0,
                        34.0,
                        "Закрыть",
                        RosterButtonKind::Ghost,
                        true,
                    ) {
                        action = UpdaterAction::Close;
                    }
                }
                GateView::Failed(_) => {
                    if roster_button_clicked(
                        ui,
                        132.0,
                        34.0,
                        "Повторить",
                        RosterButtonKind::Primary,
                        true,
                    ) {
                        action = UpdaterAction::Retry;
                    }
                    if roster_button_clicked(
                        ui,
                        104.0,
                        34.0,
                        "Закрыть",
                        RosterButtonKind::Ghost,
                        true,
                    ) {
                        action = UpdaterAction::Close;
                    }
                }
                GateView::Installing { .. } => {
                    let _ = roster_button(
                        ui,
                        124.0,
                        34.0,
                        "Устанавливаем…",
                        RosterButtonKind::Ghost,
                        false,
                    );
                    let _ = roster_button(
                        ui,
                        114.0,
                        34.0,
                        "Закрыть",
                        RosterButtonKind::Ghost,
                        false,
                    );
                }
                GateView::Working { .. } => {}
            }
        },
    );
    action
}

#[cfg(debug_assertions)]
fn debug_update_info() -> UpdateInfo {
    let current = Version::current().unwrap_or(Version {
        major: 0,
        minor: 7,
        patch: 1,
    });
    UpdateInfo {
        current,
        latest: Version {
            major: current.major,
            minor: current.minor + 1,
            patch: 0,
        },
        asset_url: String::new(),
        asset_size: 18_743_296,
        expected_sha256: String::new(),
        manifest_url: String::new(),
    }
}

struct RootApp {
    gate: Option<UpdaterApp>,
    main: Option<RadRustApp>,
}

impl RootApp {
    fn new(gate: UpdaterApp) -> Self {
        Self {
            gate: Some(gate),
            main: None,
        }
    }
}

impl eframe::App for RootApp {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if let Some(main) = self.main.as_mut() {
            main.update(ctx, frame);
            return;
        }
        let ready = self.gate.as_ref().is_some_and(|g| g.ready);
        if ready {
            self.gate = None;
            match GuiBackend::start() {
                Ok(backend) => {
                    self.main = Some(RadRustApp::from_context(ctx, backend));
                    ctx.request_repaint();
                }
                Err(e) => {
                    show_startup_error(&format!("Не удалось запустить RadRust VPN:\n{e:#}"));
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
            }
        } else if let Some(gate) = self.gate.as_mut() {
            gate.update(ctx, frame);
        }
    }
}
