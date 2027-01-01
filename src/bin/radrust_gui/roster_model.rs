// Чистые вычисления для «Списка»: без egui-отрисовки, покрываются unit-тестами.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DisplayRoute { P2p, Relay }

impl DisplayRoute {
    fn from_mode(mode: &str) -> Self {
        if mode == "direct" { Self::P2p } else { Self::Relay }
    }
    fn tag_label(self) -> &'static str {
        match self { Self::P2p => "P2P", Self::Relay => "relay" }
    }
    fn topology_route(self) -> TopologyRoute {
        match self { Self::P2p => TopologyRoute::Direct, Self::Relay => TopologyRoute::Relay }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PeerIssue {
    severity: RosterSeverity,
    title: String,
    detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PeerDisplay {
    route: DisplayRoute,
    rtt_ms: Option<u32>,
    jitter_ms: Option<u32>,
    loss_percent: Option<u8>,
    issue: Option<PeerIssue>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ParticipantColumns {
    avatar_center_x: f32,
    info_left: f32,
    ip_left: f32,
    ip_width: f32,
    copy_center_x: f32,
    more_center_x: f32,
    chip_left: f32,
    chip_right: f32,
}

/// Approved nested participant grid (CB-001/CB-009). Both self and peer rows
/// share one geometry; the action zone is reserved even when self has no menu.
fn participant_columns(row_left: f32, row_right: f32) -> ParticipantColumns {
    let chip_right = row_right - 47.0;
    let chip_left = chip_right - 177.0;
    ParticipantColumns {
        avatar_center_x: row_left + 28.0,
        info_left: row_left + 50.0,
        ip_left: chip_left + 6.0,
        ip_width: 144.0,
        copy_center_x: chip_right - 12.0,
        more_center_x: row_right - 23.0,
        chip_left,
        chip_right,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DiagnosticTone {
    Neutral,
    Muted,
    Success,
    Warning,
    Danger,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DiagnosticMetricRow {
    label: &'static str,
    value: String,
    tone: DiagnosticTone,
}

fn diagnostic_tone_color(tone: DiagnosticTone) -> Color32 {
    match tone {
        DiagnosticTone::Neutral => TEXT_PRIMARY,
        DiagnosticTone::Muted => TEXT_MUTED,
        DiagnosticTone::Success => SUCCESS,
        DiagnosticTone::Warning => WARNING,
        DiagnosticTone::Danger => DANGER,
    }
}

fn diagnostic_metric_rows(
    kind: DiagnosticKind,
    diagnostic: &PeerDiagnostic,
) -> Vec<DiagnosticMetricRow> {
    let phase = diagnostic.phase;
    let partial = phase == DiagnosticPhase::Partial;
    let failed = phase == DiagnosticPhase::Failed;
    let passed = phase == DiagnosticPhase::Passed;
    let count_label = if kind == DiagnosticKind::Ping {
        "Ответов"
    } else {
        "Доставлено"
    };
    let shortfall = diagnostic.received < diagnostic.planned;
    let count_tone = if shortfall && failed {
        DiagnosticTone::Danger
    } else if shortfall && partial {
        DiagnosticTone::Warning
    } else {
        DiagnosticTone::Neutral
    };
    let loss_value = diagnostic
        .loss_percent
        .map(|value| format!("{value}%"))
        .unwrap_or_else(|| "—".to_string());
    let loss_tone = match diagnostic.loss_percent {
        None => DiagnosticTone::Muted,
        Some(value) if failed && value > 0 => DiagnosticTone::Danger,
        Some(value) if partial && value > 0 => DiagnosticTone::Warning,
        Some(_) => DiagnosticTone::Neutral,
    };
    let rtt_value = if diagnostic.min_ms.is_none()
        && diagnostic.avg_ms.is_none()
        && diagnostic.max_ms.is_none()
    {
        "—".to_string()
    } else {
        let part = |value: Option<u32>| value.map(rtt_text).unwrap_or_else(|| "—".to_string());
        format!(
            "мин {} · средн {} · макс {} мс",
            part(diagnostic.min_ms),
            part(diagnostic.avg_ms),
            part(diagnostic.max_ms)
        )
    };
    let rtt_missing = diagnostic.min_ms.is_none()
        || diagnostic.avg_ms.is_none()
        || diagnostic.max_ms.is_none();
    let rtt_tone = if rtt_missing && failed {
        DiagnosticTone::Danger
    } else if rtt_missing && partial {
        DiagnosticTone::Warning
    } else if rtt_value == "—" {
        DiagnosticTone::Muted
    } else {
        DiagnosticTone::Neutral
    };
    let (route_value, route_tone) = match diagnostic.route {
        Some(DiagnosticRoute::Direct) if passed => ("P2P".to_string(), DiagnosticTone::Success),
        Some(DiagnosticRoute::Direct) => ("P2P".to_string(), DiagnosticTone::Neutral),
        Some(DiagnosticRoute::Relay) => ("relay".to_string(), DiagnosticTone::Neutral),
        Some(DiagnosticRoute::Mixed) => ("P2P + relay".to_string(), DiagnosticTone::Neutral),
        None if failed => ("—".to_string(), DiagnosticTone::Danger),
        None if partial => ("—".to_string(), DiagnosticTone::Warning),
        None => ("—".to_string(), DiagnosticTone::Muted),
    };
    vec![
        DiagnosticMetricRow {
            label: count_label,
            value: format!("{} / {}", diagnostic.received, diagnostic.planned),
            tone: count_tone,
        },
        DiagnosticMetricRow {
            label: "Потери",
            value: loss_value,
            tone: loss_tone,
        },
        DiagnosticMetricRow {
            label: "RTT",
            value: rtt_value,
            tone: rtt_tone,
        },
        DiagnosticMetricRow {
            label: "Маршрут",
            value: route_value,
            tone: route_tone,
        },
    ]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WintunNoticeKind {
    Warning,
    Auto,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct WintunNotice {
    kind: WintunNoticeKind,
    title: &'static str,
    body: String,
}

fn wintun_page_notice(
    backend: &str,
    detail: &str,
    can_tun: bool,
    elevated: bool,
    settings: bool,
) -> WintunNotice {
    let windows = backend == "Wintun";
    if can_tun {
        let (title, body) = if windows {
            (
                "Wintun будет использован автоматически",
                "Запущено с правами администратора — доступен полноценный виртуальный LAN.",
            )
        } else {
            (
                "VPN-адаптер будет использован автоматически",
                "VPN-адаптер готов — доступен полноценный виртуальный LAN.",
            )
        };
        WintunNotice {
            kind: WintunNoticeKind::Auto,
            title,
            body: body.to_string(),
        }
    } else if elevated {
        let (title, body) = if windows {
            (
                "Wintun недоступен",
                "wintun.dll не найден рядом с EXE: сейчас доступны участники без IP-трафика."
                    .to_string(),
            )
        } else {
            (
                "VPN-адаптер недоступен",
                format!("{detail}: сейчас доступны участники без IP-трафика."),
            )
        };
        WintunNotice {
            kind: WintunNoticeKind::Warning,
            title,
            body,
        }
    } else if settings {
        let (title, body) = if windows {
            (
                "Wintun недоступен без прав администратора",
                "Wintun включается автоматически при запуске от имени администратора. Сейчас доступны участники и диагностика без IP-трафика; для полноценного VPN перезапустите EXE от имени администратора.".to_string(),
            )
        } else {
            (
                "VPN-адаптер недоступен без прав",
                "VPN-адаптер включается автоматически после установки radrust-tun-helper или запуска с правами root. Сейчас доступны участники и диагностика без IP-трафика; для полноценного VPN установите helper (пакет RadRust) или запустите с правами root.".to_string(),
            )
        };
        WintunNotice {
            kind: WintunNoticeKind::Warning,
            title,
            body,
        }
    } else {
        let (title, body) = if windows {
            (
                "Wintun недоступен без прав администратора",
                "RadRust VPN запущено без прав администратора. Доступны участники и диагностика без IP-трафика. Для полноценного VPN закройте окно и запустите EXE от имени администратора.".to_string(),
            )
        } else {
            (
                "VPN-адаптер недоступен без прав",
                "RadRust VPN запущено без прав для TUN. Доступны участники и диагностика без IP-трафика. Для полноценного VPN установите radrust-tun-helper (пакет RadRust) или запустите с правами root.".to_string(),
            )
        };
        WintunNotice {
            kind: WintunNoticeKind::Warning,
            title,
            body,
        }
    }
}

impl PeerDisplay {
    fn metrics_line(&self, is_self: bool) -> String {
        if is_self {
            return "RTT не измеряется".to_string();
        }
        let rtt = match self.rtt_ms {
            Some(0) => "<1".to_string(),
            Some(ms) => ms.to_string(),
            None => "…".to_string(),
        };
        let jitter = self.jitter_ms.map(|v| format!("{v} мс")).unwrap_or_else(|| "—".to_string());
        let loss = self.loss_percent.map(|v| format!("{v}%")).unwrap_or_else(|| "—".to_string());
        format!("RTT {rtt} мс · jitter {jitter} · потери {loss}")
    }
}

fn route_probe_loss(peer: &PeerView, route: TopologyRoute) -> Option<u8> {
    let mut recent: Vec<bool> = peer
        .probe_outcomes
        .iter()
        .filter(|o| o.route == Some(route))
        .rev()
        .take(24)
        .map(|o| o.replied)
        .collect();
    if recent.len() < 4 {
        return None;
    }
    recent.reverse();
    let total = recent.len();
    let missed = recent.iter().filter(|replied| !**replied).count();
    Some(((missed * 100 + total / 2) / total) as u8)
}

fn peer_issue(peer: &PeerView, display_route: DisplayRoute) -> Option<PeerIssue> {
    let mut verified: Option<PeerIssue> = None;
    for diag in [
        peer.ping_diagnostic.as_ref(),
        peer.forwarding_diagnostic.as_ref(),
        peer.diagnostic.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        let candidate = match (diag.kind, diag.phase) {
            (DiagnosticKind::Ping, DiagnosticPhase::Failed) => Some(PeerIssue {
                severity: RosterSeverity::Error,
                title: "Ping не отвечает".to_string(),
                detail: format!(
                    "Активный Ping: получено {} из {} RTT-ответов. Участник может быть онлайн, но не отвечать на прикладные запросы.",
                    diag.received, diag.planned
                ),
            }),
            (DiagnosticKind::Ping, DiagnosticPhase::Partial) => Some(PeerIssue {
                severity: RosterSeverity::Warning,
                title: "Ping отвечает не всегда".to_string(),
                detail: format!(
                    "Активный Ping: получено {} из {}, потери {}%. Возможны потери пакетов/перегрузка.",
                    diag.received, diag.planned, diag.loss_percent.unwrap_or(0)
                ),
            }),
            (DiagnosticKind::Forwarding, DiagnosticPhase::Failed) => Some(PeerIssue {
                severity: RosterSeverity::Error,
                title: "Пересылка пакетов не проходит".to_string(),
                detail: format!(
                    "Синтетические IPv4-эхи RadRust: {} из {}. Это контроль data-plane; обычные TCP/UDP могут работать. Подробности — в топологии.",
                    diag.received, diag.planned
                ),
            }),
            (DiagnosticKind::Forwarding, DiagnosticPhase::Partial) => Some(PeerIssue {
                severity: RosterSeverity::Warning,
                title: "Потери при пересылке пакетов".to_string(),
                detail: format!(
                    "Синтетические IPv4-эхи RadRust: {} из {}, потери {}%.",
                    diag.received, diag.planned, diag.loss_percent.unwrap_or(0)
                ),
            }),
            _ => None,
        };
        if let Some(candidate) = candidate {
            let replace = verified.as_ref().is_none_or(|old| {
                old.severity != RosterSeverity::Error && candidate.severity == RosterSeverity::Error
            });
            if replace { verified = Some(candidate); }
        }
    }
    if verified.is_some() {
        return verified;
    }
    let wanted = display_route.topology_route();
    let recent: Vec<bool> = peer
        .probe_outcomes
        .iter()
        .filter(|o| o.route == Some(wanted))
        .rev()
        .take(24)
        .map(|o| o.replied)
        .collect();
    if recent.len() < 4 {
        return None;
    }
    let total = recent.len();
    let missed = recent.iter().filter(|replied| !**replied).count();
    let tail = recent.iter().take_while(|replied| !**replied).count();
    let loss = (missed * 100 + total / 2) / total;
    if tail >= 3 {
        Some(PeerIssue {
            severity: RosterSeverity::Error,
            title: "RTT не отвечает".to_string(),
            detail: format!(
                "{tail} фоновых RTT-проб подряд без ответа на текущем маршруте при свежем присутствии в комнате. Возможны перегрузка, firewall/антивирус или обрыв пути."
            ),
        })
    } else if loss >= 10 {
        Some(PeerIssue {
            severity: RosterSeverity::Warning,
            title: "Потери фоновых RTT-проб".to_string(),
            detail: format!(
                "На текущем маршруте не вернулось {missed} из {total} последних проб ({loss}%). Возможны потери пакетов/нестабильный канал."
            ),
        })
    } else {
        None
    }
}

fn peer_display(peer: &PeerView) -> PeerDisplay {
    let route = DisplayRoute::from_mode(&peer.mode);
    PeerDisplay {
        route,
        rtt_ms: peer.latency_ms,
        jitter_ms: jitter_from_history(&peer.latency_history),
        loss_percent: route_probe_loss(peer, route.topology_route()),
        issue: peer_issue(peer, route),
    }
}

fn reconcile_expanded_room(current: Option<String>, order: &[String]) -> Option<String> {
    match current {
        Some(id) => {
            if order.iter().any(|known| known == &id) {
                Some(id)
            } else {
                order.first().cloned()
            }
        }
        None => None,
    }
}

#[cfg(test)]
mod roster_model_tests {
    use super::*;
    use radrust::state::ProbeOutcome;

    fn peer(mode: &str, latency: Option<u32>, history: Vec<u16>, outcomes: Vec<ProbeOutcome>) -> PeerView {
        PeerView {
            ip: "10.66.0.2".into(),
            name: "Борис".into(),
            connected_at_ms: 0,
            mode: mode.into(),
            latency_ms: latency,
            latency_history: history,
            probe_outcomes: outcomes,
            p2p_attempts: 0,
            p2p_next_retry_at_ms: None,
            latency_route: None,
            diagnostic: None,
            ping_diagnostic: None,
            forwarding_diagnostic: None,
        }
    }

    #[test]
    fn metrics_are_honest_when_telemetry_is_missing() {
        let p = peer("relay", None, vec![], vec![]);
        let d = peer_display(&p);
        assert_eq!(d.route, DisplayRoute::Relay);
        assert_eq!(d.metrics_line(false), "RTT … мс · jitter — · потери —");
        assert!(d.issue.is_none());
        let self_line = d.metrics_line(true);
        assert_eq!(self_line, "RTT не измеряется");
    }

    #[test]
    fn jitter_and_loss_use_current_route_only() {
        let mut outcomes = vec![ProbeOutcome { route: Some(TopologyRoute::Direct), replied: false }; 8];
        outcomes.extend(vec![ProbeOutcome { route: Some(TopologyRoute::Relay), replied: true }; 6]);
        let p = peer("relay", Some(11), vec![10, 12, 14, 12], outcomes);
        let d = peer_display(&p);
        assert_eq!(d.jitter_ms, jitter_from_history(&p.latency_history));
        assert_eq!(d.loss_percent, Some(0));
        assert!(d.metrics_line(false).contains("RTT 11 мс"));
    }

    #[test]
    fn missing_rtt_tail_is_an_error_and_partial_loss_is_a_warning() {
        let mut tail = vec![ProbeOutcome { route: Some(TopologyRoute::Relay), replied: true }];
        tail.extend(vec![ProbeOutcome { route: Some(TopologyRoute::Relay), replied: false }; 3]);
        let p = peer("relay", None, vec![], tail);
        let issue = peer_display(&p).issue.expect("issue");
        assert_eq!(issue.severity, RosterSeverity::Error);
        assert_eq!(issue.title, "RTT не отвечает");
        let mut mixed = vec![ProbeOutcome { route: Some(TopologyRoute::Relay), replied: false }];
        mixed.extend(vec![ProbeOutcome { route: Some(TopologyRoute::Relay), replied: true }; 7]);
        let p2 = peer("relay", Some(20), vec![], mixed);
        let issue2 = peer_display(&p2).issue.expect("issue");
        assert_eq!(issue2.severity, RosterSeverity::Warning);
        assert!(issue2.title.contains("Потери"));
    }

    #[test]
    fn user_collapsed_room_stays_collapsed_and_removed_room_falls_back() {
        let order = vec!["a".to_string(), "b".to_string()];
        assert_eq!(reconcile_expanded_room(None, &order), None);
        assert_eq!(reconcile_expanded_room(Some("b".into()), &order), Some("b".into()));
        assert_eq!(reconcile_expanded_room(Some("gone".into()), &order), Some("a".into()));
        assert_eq!(reconcile_expanded_room(Some("gone".into()), &[]), None);
    }

    #[test]
    fn participant_columns_reserve_same_right_zone_for_self_and_peer() {
        let cols = participant_columns(12.0, 428.0);
        assert_eq!(cols.avatar_center_x, 40.0);
        assert_eq!(cols.info_left, 62.0);
        assert_eq!(cols.ip_left, 210.0);
        assert_eq!(cols.ip_width, 144.0);
        assert_eq!(cols.chip_left + 6.0, cols.ip_left);
        assert_eq!(cols.chip_right - 12.0, cols.copy_center_x);
        assert_eq!(cols.copy_center_x, 369.0);
        assert_eq!(cols.more_center_x, 405.0);
        assert_eq!(cols.chip_left, 204.0);
        assert_eq!(cols.chip_right, 381.0);
        // The approved grid is identical no matter which row asks for it.
        assert_eq!(cols, participant_columns(12.0, 428.0));
    }

    fn diagnostic(
        kind: DiagnosticKind,
        phase: DiagnosticPhase,
        received: u8,
        planned: u8,
        loss: Option<u8>,
        rtt: Option<(Option<u32>, Option<u32>, Option<u32>)>,
        route: Option<DiagnosticRoute>,
    ) -> PeerDiagnostic {
        let (min_ms, avg_ms, max_ms) = rtt.unwrap_or((None, None, None));
        PeerDiagnostic {
            kind,
            phase,
            sent: received,
            received,
            planned,
            loss_percent: loss,
            min_ms,
            avg_ms,
            max_ms,
            route,
            detail_code: None,
            started_at_ms: 0,
            finished_at_ms: None,
        }
    }

    #[test]
    fn diagnostic_rows_format_passed_ping_and_forwarding() {
        let ping = diagnostic(
            DiagnosticKind::Ping,
            DiagnosticPhase::Passed,
            4,
            4,
            Some(0),
            Some((Some(0), Some(1), Some(2))),
            Some(DiagnosticRoute::Direct),
        );
        let rows = diagnostic_metric_rows(DiagnosticKind::Ping, &ping);
        let values: Vec<_> = rows.iter().map(|r| (r.label, r.value.as_str(), r.tone)).collect();
        assert_eq!(values[0], ("Ответов", "4 / 4", DiagnosticTone::Neutral));
        assert_eq!(values[1], ("Потери", "0%", DiagnosticTone::Neutral));
        assert_eq!(values[2].0, "RTT");
        assert_eq!(values[2].1, "мин <1 · средн 1 · макс 2 мс");
        assert_eq!(values[3], ("Маршрут", "P2P", DiagnosticTone::Success));

        let forwarding = diagnostic(
            DiagnosticKind::Forwarding,
            DiagnosticPhase::Passed,
            3,
            3,
            Some(0),
            Some((Some(1), Some(2), Some(3))),
            Some(DiagnosticRoute::Mixed),
        );
        let rows = diagnostic_metric_rows(DiagnosticKind::Forwarding, &forwarding);
        assert_eq!(rows[0].label, "Доставлено");
        assert_eq!(rows[3].value, "P2P + relay");
    }

    #[test]
    fn diagnostic_rows_keep_missing_values_honest_and_highlight_problems() {
        let partial = diagnostic(
            DiagnosticKind::Forwarding,
            DiagnosticPhase::Partial,
            2,
            3,
            Some(33),
            Some((Some(1), Some(2), None)),
            Some(DiagnosticRoute::Relay),
        );
        let rows = diagnostic_metric_rows(DiagnosticKind::Forwarding, &partial);
        assert_eq!(rows[0].tone, DiagnosticTone::Warning);
        assert_eq!(rows[1].tone, DiagnosticTone::Warning);
        assert_eq!(rows[1].value, "33%");
        assert_eq!(rows[2].value, "мин 1 · средн 2 · макс — мс");
        assert_eq!(rows[2].tone, DiagnosticTone::Warning);
        assert_eq!(rows[3].tone, DiagnosticTone::Neutral);

        let failed = diagnostic(
            DiagnosticKind::Ping,
            DiagnosticPhase::Failed,
            0,
            4,
            None,
            None,
            None,
        );
        let rows = diagnostic_metric_rows(DiagnosticKind::Ping, &failed);
        assert_eq!(rows[0].tone, DiagnosticTone::Danger);
        assert_eq!(rows[1].value, "—");
        assert_eq!(rows[1].tone, DiagnosticTone::Muted);
        assert_eq!(rows[2].value, "—");
        assert_eq!(rows[2].tone, DiagnosticTone::Danger);
        assert_eq!(rows[3].tone, DiagnosticTone::Danger);
    }

    #[test]
    fn wintun_page_notices_match_the_approved_copy() {
        let auto = wintun_page_notice("Wintun", "", true, true, false);
        assert_eq!(auto.kind, WintunNoticeKind::Auto);
        assert_eq!(auto.title, "Wintun будет использован автоматически");
        assert!(auto.body.contains("полноценный виртуальный LAN"));
        let add = wintun_page_notice("Wintun", "", false, false, false);
        assert_eq!(add.kind, WintunNoticeKind::Warning);
        assert_eq!(add.title, "Wintun недоступен без прав администратора");
        assert!(add.body.contains("закройте окно"));
        let settings = wintun_page_notice("Wintun", "", false, false, true);
        assert!(settings.body.contains("перезапустите EXE"));
        let linux_auto = wintun_page_notice(
            "Linux TUN",
            "готов через radrust-tun-helper",
            true,
            false,
            false,
        );
        assert_eq!(linux_auto.kind, WintunNoticeKind::Auto);
        assert_eq!(linux_auto.title, "VPN-адаптер будет использован автоматически");
        let linux_warning = wintun_page_notice(
            "Linux TUN",
            "нужны права root",
            false,
            false,
            false,
        );
        assert_eq!(linux_warning.title, "VPN-адаптер недоступен без прав");
        assert!(linux_warning.body.contains("radrust-tun-helper"));
        assert!(!linux_warning.title.contains("Wintun"));
        let mac_settings = wintun_page_notice(
            "macOS utun",
            "нужен root",
            false,
            false,
            true,
        );
        assert_eq!(mac_settings.title, "VPN-адаптер недоступен без прав");
        assert!(mac_settings.body.contains("root"));
    }
}
