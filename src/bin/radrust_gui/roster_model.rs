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

fn topology_target_room(
    model: &GuiModel,
    room_order: &[String],
    expanded_room: Option<&str>,
) -> Option<String> {
    if let Some(id) = expanded_room {
        if model.store.networks.iter().any(|n| n.id == id) {
            return Some(id.to_string());
        }
    }
    if let Some(id) = room_order.iter().find(|id| {
        model.snapshots.get(*id).is_some_and(|s| s.state == "connected")
    }) {
        return Some(id.clone());
    }
    room_order
        .iter()
        .find(|id| model.store.networks.iter().any(|n| &n.id == *id))
        .cloned()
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
    fn topology_target_prefers_expanded_then_connected_then_first() {
        let model = GuiModel {
            store: radrust::gui_backend::GuiStore {
                version: 1,
                display_name: "Алексей".into(),
                networks: vec![
                    SavedNetwork { id: "a".into(), name: "A".into(), address: "a:1".into(), created_at_ms: 0, last_used_ms: 0 },
                    SavedNetwork { id: "b".into(), name: "B".into(), address: "b:1".into(), created_at_ms: 0, last_used_ms: 0 },
                ],
                use_tun: false,
            },
            snapshots: Default::default(),
            last_error: None,
            can_wintun: false,
            elevated: false,
            generation: 0,
        };
        let order = vec!["a".to_string(), "b".to_string()];
        assert_eq!(topology_target_room(&model, &order, Some("b")), Some("b".into()));
        assert_eq!(topology_target_room(&model, &order, None), Some("a".into()));
        assert_eq!(topology_target_room(&model, &[], None), None);
    }
}
