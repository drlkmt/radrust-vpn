//! Evidence-based network health heuristics for the room topology.
//!
//! A finding always describes an observed fact and a probable class of cause.
//! It never claims to identify a specific antivirus, firewall, NAT device or
//! ISP policy, and protocol-253 echo failure is not proof that ordinary TCP
//! traffic is broken.

use crate::diagnostics::{DiagnosticKind, DiagnosticPhase, DiagnosticRoute, PeerDiagnostic};
use crate::ports::PortListenerState;
use crate::topology::{TopologyEdge, TopologyEdgeSample, TopologyEdgeState, TopologySnapshot};

pub const RTT_ELEVATED_MS: u32 = 75;
pub const RTT_POOR_MS: u32 = 140;
pub const JITTER_WARNING_MS: u32 = 30;
pub const JITTER_ERROR_MS: u32 = 80;
pub const LOSS_WARNING_PERCENT: u8 = 10;
pub const LOSS_ERROR_PERCENT: u8 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HealthSeverity {
    Error,
    Warning,
    Info,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FindingCode {
    LegacyTelemetry,
    P2pDisabled,
    WintunUnavailable,
    P2pNotEstablished,
    P2pTransition,
    RouteUnconfirmed,
    RouteUnknown,
    RttElevatedDirect,
    RttElevatedRelay,
    RttPoorDirect,
    RttPoorRelay,
    RttNoReply,
    JitterHigh,
    LossModerate,
    LossHigh,
    PingFailed,
    PingPartial,
    ForwardingFailed,
    ForwardingPartial,
    PortServiceNotListening,
    PortLoopbackOnly,
    PortOtherInterface,
    PortRefused,
    PortFiltered,
    PortNoRoute,
    PortTcpError,
    PortOpenUnconfirmed,
    PortNotTested,
    PortListenerUnknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub id: String,
    pub code: FindingCode,
    pub severity: HealthSeverity,
    /// Short headline, e.g. "P2P не установлен — связь через relay".
    pub title: String,
    /// Observed values and uncertainty, never a definite external diagnosis.
    pub detail: String,
    pub suggestions: Vec<&'static str>,
    /// Display labels for people; never used for node lookup.
    pub clients: Vec<String>,
    pub edge: Option<(String, String)>,
}

impl Finding {
    /// Authoritative IPv4 targets are derived from typed finding IDs, never from display names.
    pub fn target_node_ips(&self) -> Vec<String> {
        if let Some((a, b)) = &self.edge {
            return vec![a.clone(), b.clone()];
        }
        let parts: Vec<&str> = self.id.split(':').collect();
        match parts.first().copied() {
            Some("node") | Some("port")
                if parts.len() >= 2 && parts[1].parse::<std::net::Ipv4Addr>().is_ok() =>
            {
                vec![parts[1].to_string()]
            }
            Some("diag") if parts.len() >= 3 && parts[2].parse::<std::net::Ipv4Addr>().is_ok() => {
                vec![parts[2].to_string()]
            }
            _ => Vec::new(),
        }
    }
    pub fn is_problem(&self) -> bool {
        self.severity != HealthSeverity::Info
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HealthReport {
    pub findings: Vec<Finding>,
    pub errors: usize,
    pub warnings: usize,
    pub infos: usize,
}

impl HealthReport {
    /// Insert a local finding (for example a TCP port observation) and refresh counts.
    pub fn add_finding(&mut self, finding: Option<Finding>) {
        if let Some(finding) = finding {
            if !self
                .findings
                .iter()
                .any(|existing| existing.id == finding.id)
            {
                self.findings.push(finding);
                self.findings
                    .sort_by(|a, b| a.severity.cmp(&b.severity).then_with(|| a.id.cmp(&b.id)));
            }
        }
        self.errors = self
            .findings
            .iter()
            .filter(|f| f.severity == HealthSeverity::Error)
            .count();
        self.warnings = self
            .findings
            .iter()
            .filter(|f| f.severity == HealthSeverity::Warning)
            .count();
        self.infos = self.findings.len() - self.errors - self.warnings;
    }

    pub fn node_severity(&self, ip: &str) -> Option<HealthSeverity> {
        self.findings
            .iter()
            .filter(|f| f.target_node_ips().iter().any(|c| c == ip))
            .map(|f| f.severity)
            .min()
    }
    pub fn edge_severity(&self, a: &str, b: &str) -> Option<HealthSeverity> {
        self.findings
            .iter()
            .filter(|f| {
                f.edge
                    .as_ref()
                    .is_some_and(|(x, y)| (x == a && y == b) || (x == b && y == a))
            })
            .map(|f| f.severity)
            .min()
    }
    pub fn visible(&self, filter: HealthFilter) -> Vec<&Finding> {
        self.findings.iter().filter(|f| filter.matches(f)).collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealthFilter {
    All,
    Errors,
    Warnings,
    Info,
}
impl HealthFilter {
    pub fn matches(self, finding: &Finding) -> bool {
        match self {
            Self::All => true,
            Self::Errors => finding.severity == HealthSeverity::Error,
            Self::Warnings => finding.severity == HealthSeverity::Warning,
            Self::Info => finding.severity == HealthSeverity::Info,
        }
    }
}

/// Local on-demand diagnostic associated with its peer.
#[derive(Debug, Clone)]
pub struct LocalDiagnostic {
    pub peer_ip: String,
    pub diagnostic: PeerDiagnostic,
}

/// Evaluate passive topology telemetry plus local on-demand diagnostics.
/// Remote-to-remote active diagnostics are deliberately unavailable: those
/// pairs are judged only from their fresh self-reports.
pub fn evaluate_health(
    snapshot: &TopologySnapshot,
    _self_ip: Option<&str>,
    diagnostics: &[LocalDiagnostic],
) -> HealthReport {
    let mut findings = Vec::new();
    let name_of = |ip: &str| {
        snapshot
            .node(ip)
            .map(|n| n.name.clone())
            .unwrap_or_else(|| ip.to_string())
    };
    for node in &snapshot.nodes {
        if !node.telemetry {
            findings.push(Finding {
                id: format!("node:{}:legacy", node.ip), code: FindingCode::LegacyTelemetry, severity: HealthSeverity::Info,
                title: "Нет телеметрии".into(),
                detail: format!("{} — старый клиент или телеметрия не согласована. Его маршруты и качество неизвестны; активные Ping/пересылка на него могут не работать.", node.name),
                suggestions: vec!["Обновите клиент RadRust для получения телеметрии этого участника."], clients: vec![node.name.clone(), node.ip.clone()], edge: None,
            });
        } else {
            if node.p2p_enabled == Some(false) {
                findings.push(Finding {
                    id: format!("node:{}:p2p_disabled", node.ip), code: FindingCode::P2pDisabled, severity: HealthSeverity::Info,
                    title: "P2P отключён на клиенте".into(),
                    detail: format!("{} сообщает, что прямые подключения отключены настройкой (например, RADRUST_P2P=off). Это не диагностика firewall.", node.name),
                    suggestions: vec!["Включите P2P на этом клиенте, если хотите прямой канал вместо relay."], clients: vec![node.name.clone(), node.ip.clone()], edge: None,
                });
            }
            if node.wintun_ready == Some(false) {
                findings.push(Finding {
                    id: format!("node:{}:no_tunnel", node.ip), code: FindingCode::WintunUnavailable, severity: HealthSeverity::Info,
                    title: "Виртуальный адаптер не активен".into(),
                    detail: format!("{} работает без активного Wintun (нет прав, адаптер выключен или занят другой комнатой). Доступны рост, relay и RTT, но реальный IP-трафик и TCP-проверка портов через туннель недоступны.", node.name),
                    suggestions: vec!["Запустите GUI от администратора и подключите эту комнату с включённым Wintun на обоих концах."], clients: vec![node.name.clone(), node.ip.clone()], edge: None,
                });
            }
        }
    }
    for edge in &snapshot.edges {
        let a_name = name_of(&edge.a_ip);
        let b_name = name_of(&edge.b_ip);
        let clients = vec![
            a_name.clone(),
            b_name.clone(),
            edge.a_ip.clone(),
            edge.b_ip.clone(),
        ];
        let pair = Some((edge.a_ip.clone(), edge.b_ip.clone()));
        let edge_id = format!("edge:{}:{}", edge.a_ip, edge.b_ip);
        let a_node = snapshot.node(&edge.a_ip);
        let b_node = snapshot.node(&edge.b_ip);
        match edge.state {
            TopologyEdgeState::Relay => {
                let p2p_disabled = a_node.and_then(|n| n.p2p_enabled) == Some(false) || b_node.and_then(|n| n.p2p_enabled) == Some(false);
                if p2p_disabled {
                    let who = if a_node.and_then(|n| n.p2p_enabled) == Some(false) { &a_name } else { &b_name };
                    findings.push(Finding {
                        id: format!("{edge_id}:p2p_disabled"), code: FindingCode::P2pDisabled, severity: HealthSeverity::Info,
                        title: format!("{} ↔ {}: P2P отключён", a_name, b_name),
                        detail: format!("Обе стороны свежие, подтверждён relay. Прямой канал не используется, потому что P2P отключён у {who}; это настройка, не обязательно сетевая блокировка."),
                        suggestions: vec!["Для прямого канала включите P2P на обоих клиентах и разрешите RadRust входящий UDP/QUIC в firewall/антивирусе."], clients, edge: pair,
                    });
                } else if a_node.and_then(|n| n.p2p_enabled) == Some(true) && b_node.and_then(|n| n.p2p_enabled) == Some(true) {
                    let attempts = [edge.a_to_b.as_ref(), edge.b_to_a.as_ref()].into_iter().flatten().filter_map(|s| s.p2p_attempts).max().unwrap_or(0);
                    findings.push(Finding {
                        id: format!("{edge_id}:relay_only"), code: FindingCode::P2pNotEstablished, severity: HealthSeverity::Warning,
                        title: format!("{} ↔ {}: P2P не установлен — relay", a_name, b_name),
                        detail: format!("Обе стороны включили P2P и подтверждают relay. Зафиксировано попыток прямого подключения: {attempts}. Вероятные причины: NAT/CGNAT или firewall/антивирус блокируют входящий UDP/QUIC хотя бы у одного участника. Конкретную программу по телеметрии определить нельзя."),
                        suggestions: vec!["Разрешите RadRust входящий и исходящий UDP в Windows Firewall и стороннем антивирусе/файрволе на обоих клиентах.", "Проверьте роутер/CGNAT: прямому RadRust нужен доступный входящий UDP; symmetric NAT часто оставляет только relay.", "Если у участника включён VPN/прокси или строгий школьный/корпоративный firewall, попробуйте другую сеть."], clients, edge: pair,
                    });
                }
            }
            TopologyEdgeState::Switching => findings.push(Finding {
                id: format!("{edge_id}:switching"), code: FindingCode::P2pTransition, severity: HealthSeverity::Warning,
                title: format!("{} ↔ {}: маршрут переключается", a_name, b_name),
                detail: "Стороны временно сообщают разные маршруты (direct и relay) или одна сторона ещё не подтвердила новый. Возможен обрыв/восстановление P2P или задержка отчёта.".into(),
                suggestions: vec!["Подождите несколько секунд и выберите ребро/узел для свежих отчётов.", "Если состояние сохраняется, проверьте стабильность Wi‑Fi/канала и активные попытки P2P."], clients, edge: pair,
            }),
            TopologyEdgeState::DirectUnconfirmed | TopologyEdgeState::RelayUnconfirmed => findings.push(Finding {
                id: format!("{edge_id}:unconfirmed"), code: FindingCode::RouteUnconfirmed, severity: HealthSeverity::Warning,
                title: format!("{} ↔ {}: маршрут подтверждён одной стороной", a_name, b_name),
                detail: "Есть свежий самоотчёт только одной стороны. Это не подтверждённый P2P/relay: вторая сторона устарела, потеряла отчёт или видит другой маршрут.".into(),
                suggestions: vec!["Проверьте статус второй стороны и повторите через несколько секунд.", "Для старого клиента обновите RadRust."], clients, edge: pair,
            }),
            TopologyEdgeState::Unknown => {
                if edge.a_to_b.is_none() && edge.b_to_a.is_none() {
                    findings.push(Finding {
                        id: format!("{edge_id}:unknown"), code: FindingCode::RouteUnknown, severity: HealthSeverity::Info,
                        title: format!("{} ↔ {}: нет свежих данных", a_name, b_name),
                        detail: "Маршрут этой пары не подтверждён: один из клиентов старый, отчёт не получен или устарел. Это ограничение наблюдаемости, а не доказанная ошибка маршрута.".into(),
                        suggestions: vec!["Обновите клиентов и дождитесь следующего отчёта."], clients, edge: pair,
                    });
                }
            }
            TopologyEdgeState::P2p => {}
        }
        if edge.state.is_confirmed() {
            let relay = edge.state == TopologyEdgeState::Relay;
            for (from_ip, to_ip, sample) in [
                (&edge.a_ip, &edge.b_ip, &edge.a_to_b),
                (&edge.b_ip, &edge.a_ip, &edge.b_to_a),
            ] {
                if let Some(sample) = sample {
                    evaluate_sample(
                        snapshot,
                        edge,
                        from_ip,
                        to_ip,
                        sample,
                        relay,
                        &name_of(from_ip),
                        &name_of(to_ip),
                        &mut findings,
                    );
                }
            }
        }
    }
    for local in diagnostics {
        let d = &local.diagnostic;
        let peer_name = name_of(&local.peer_ip);
        let route = match d.route {
            Some(DiagnosticRoute::Direct) => "напрямую P2P",
            Some(DiagnosticRoute::Relay) => "через relay",
            Some(DiagnosticRoute::Mixed) => "смешанный P2P/relay",
            None => "маршрут неизвестен",
        };
        match (d.kind, d.phase) {
            (DiagnosticKind::Ping, DiagnosticPhase::Failed) => findings.push(Finding {
                id: format!("diag:ping:{}:failed", local.peer_ip), code: FindingCode::PingFailed, severity: HealthSeverity::Error,
                title: format!("Ping не отвечает: {peer_name}"),
                detail: format!("Активных RTT-запросов: отправлено {}, получено {} из {}. Маршрут: {route}. Участник может быть онлайн в комнате, но не отвечать на прикладные Ping-пробы.", d.sent, d.received, d.planned),
                suggestions: vec!["Повторите проверку и сравните с фоновым RTT.", "Проверьте загрузку клиента, firewall/антивирус и стабильность канала участника.", "Если Ping не проходит и через relay, а пересылка тоже не проходит — возможна общая недоступность клиента."], clients: vec![peer_name, local.peer_ip.clone()], edge: None,
            }),
            (DiagnosticKind::Ping, DiagnosticPhase::Partial) => findings.push(Finding {
                id: format!("diag:ping:{}:partial", local.peer_ip), code: FindingCode::PingPartial, severity: HealthSeverity::Warning,
                title: format!("Ping отвечает не всегда: {peer_name}"),
                detail: format!("Получено {} из {} RTT-ответов, потери {}%. Маршрут: {route}. Возможны потери пакетов, перегрузка канала или нестабильный Wi‑Fi/relay.", d.received, d.planned, d.loss_percent.unwrap_or(0)),
                suggestions: vec!["Повторите проверку и посмотрите jitter/loss в графе.", "При relay-маршруте проверьте канал до хаба и нагрузку на сервер."], clients: vec![peer_name, local.peer_ip.clone()], edge: None,
            }),
            (DiagnosticKind::Forwarding, DiagnosticPhase::Failed) => findings.push(Finding {
                id: format!("diag:forwarding:{}:failed", local.peer_ip), code: FindingCode::ForwardingFailed, severity: HealthSeverity::Error,
                title: format!("Пересылка пакетов не проходит: {peer_name}"),
                detail: format!("Синтетические IPv4-эхи RadRust: получено {} из {} отправленных. Маршрут: {route}. Если Ping при этом проходит, это расхождение control/data-plane: возможна фильтрация protocol 253 firewall/антивирусом, проблема обработки эха/Wintun или сетевого стека. Это не доказывает, что обычные TCP/UDP полностью не работают.", d.received, d.planned),
                suggestions: vec!["Проверьте TCP-порт сервиса: успешный handshake подтвердит реальный data-plane.", "Разрешите RadRust/protocol 253 в firewall/антивирусе на обоих концах.", "Убедитесь, что Wintun активен и драйвер не заблокирован; для relay также проверьте оба плеча до хаба."], clients: vec![peer_name, local.peer_ip.clone()], edge: None,
            }),
            (DiagnosticKind::Forwarding, DiagnosticPhase::Partial) => findings.push(Finding {
                id: format!("diag:forwarding:{}:partial", local.peer_ip), code: FindingCode::ForwardingPartial, severity: HealthSeverity::Warning,
                title: format!("Потери при пересылке пакетов: {peer_name}"),
                detail: format!("Синтетические IPv4-эхи RadRust: получено {} из {} (потери {}%). Маршрут: {route}. Возможны потери на пути, перегрузка, нестабильный Wi‑Fi или выборочная фильтрация.", d.received, d.planned, d.loss_percent.unwrap_or(0)),
                suggestions: vec!["Повторите проверку и сравните Ping/jitter/потери в health-панели.", "Переключите нагрузку или проверьте стабильность канала/relay."], clients: vec![peer_name, local.peer_ip.clone()], edge: None,
            }),
            _ => {}
        }
    }
    findings.sort_by(|a, b| a.severity.cmp(&b.severity).then_with(|| a.id.cmp(&b.id)));
    findings.dedup_by(|a, b| a.id == b.id);
    let errors = findings
        .iter()
        .filter(|f| f.severity == HealthSeverity::Error)
        .count();
    let warnings = findings
        .iter()
        .filter(|f| f.severity == HealthSeverity::Warning)
        .count();
    let infos = findings.len() - errors - warnings;
    HealthReport {
        findings,
        errors,
        warnings,
        infos,
    }
}

#[allow(clippy::too_many_arguments)]
fn evaluate_sample(
    snapshot: &TopologySnapshot,
    edge: &TopologyEdge,
    from_ip: &str,
    to_ip: &str,
    sample: &TopologyEdgeSample,
    relay: bool,
    from_name: &str,
    to_name: &str,
    findings: &mut Vec<Finding>,
) {
    let _ = snapshot;
    let clients = vec![
        from_name.to_string(),
        to_name.to_string(),
        from_ip.to_string(),
        to_ip.to_string(),
    ];
    let pair = Some((edge.a_ip.clone(), edge.b_ip.clone()));
    let base = format!("edge:{}:{}:{}->{}", edge.a_ip, edge.b_ip, from_ip, to_ip);
    let route_name = if relay {
        "relay через хаб"
    } else {
        "прямой P2P"
    };
    let no_reply = sample.consecutive_misses.unwrap_or(0) >= 3;
    if let Some(ms) = sample.latency_ms.filter(|_| !no_reply) {
        if ms > RTT_POOR_MS {
            let code = if relay {
                FindingCode::RttPoorRelay
            } else {
                FindingCode::RttPoorDirect
            };
            findings.push(Finding {
                id: format!("{base}:rtt_poor"), code, severity: HealthSeverity::Error,
                title: format!("Очень высокий RTT: {from_name} → {to_name} — {ms} мс"),
                detail: format!("Последняя фоновая RTT-проба на маршруте {route_name}: {ms} мс (порог >{RTT_POOR_MS} мс). {}", if relay { "RTT включает оба плеча до хаба; возможна перегрузка сервера/канала или удалённость." } else { "Прямой канал установлен, но деградирует: возможны Wi‑Fi, загрузка канала, проблемы роутера/клиента." }),
                suggestions: if relay { vec!["Проверьте нагрузку и сеть хостинга/канала до него.", "Сравните RTT других relay-пар: если плохо у многих — вероятна общая проблема хаба или вашего uplink."] } else { vec!["Проверьте Wi‑Fi/локальную сеть и загрузку канала на обоих концах.", "Сравните с relay-маршрутом для той же пары."] }, clients: clients.clone(), edge: pair.clone(),
            });
        } else if ms > RTT_ELEVATED_MS {
            let code = if relay {
                FindingCode::RttElevatedRelay
            } else {
                FindingCode::RttElevatedDirect
            };
            findings.push(Finding {
                id: format!("{base}:rtt_elevated"), code, severity: HealthSeverity::Warning,
                title: format!("Повышенный RTT: {from_name} → {to_name} — {ms} мс"),
                detail: format!("Последняя проба на маршруте {route_name}: {ms} мс (порог >{RTT_ELEVATED_MS} мс). {}", if relay { "Возможна удалённость или нагрузка на путь через хаб." } else { "Возможны задержки Wi‑Fi/локальной сети или загрузка канала." }),
                suggestions: vec!["Проверьте стабильность канала и загрузку на концах.", "Сравните Ping и пересылку с других клиентов."], clients: clients.clone(), edge: pair.clone(),
            });
        }
    } else if no_reply {
        findings.push(Finding {
            id: format!("{base}:rtt_no_reply"), code: FindingCode::RttNoReply, severity: HealthSeverity::Error,
            title: format!("Ping/RTT не отвечает: {from_name} → {to_name}"),
            detail: format!("{} фоновых RTT-проб подряд без ответа на маршруте {route_name}. Клиент ещё в комнате, но его прикладной отклик недоступен. Возможны перегрузка, firewall/антивирус, зависание или обрыв пути.", sample.consecutive_misses.unwrap_or(0)),
            suggestions: vec!["Запустите активный Ping/пересылку для уточнения.", "Проверьте нагрузку и сеть участника, firewall/антивирус и relay-плечи."], clients: clients.clone(), edge: pair.clone(),
        });
    }
    if let Some(jitter) = sample.jitter_ms {
        if jitter > JITTER_WARNING_MS {
            let severity = if jitter > JITTER_ERROR_MS {
                HealthSeverity::Error
            } else {
                HealthSeverity::Warning
            };
            findings.push(Finding {
                id: format!("{base}:jitter"), code: FindingCode::JitterHigh, severity,
                title: format!("Высокий jitter: {from_name} → {to_name} — {jitter} мс"),
                detail: format!("Среднее абсолютное изменение соседних RTT на маршруте {route_name}: {jitter} мс. «Дёрганая» задержка ухудшает игры/голос/интерактивные сессии сильнее, чем стабильный RTT."),
                suggestions: vec!["Проверьте Wi‑Fi/загрузку канала и фоновые передачи на обоих концах.", "При relay проверьте стабильность обоих плеч до хаба."], clients: clients.clone(), edge: pair.clone(),
            });
        }
    }
    if let Some(loss) = sample.loss_percent {
        if loss >= LOSS_WARNING_PERCENT {
            let severity = if loss >= LOSS_ERROR_PERCENT {
                HealthSeverity::Error
            } else {
                HealthSeverity::Warning
            };
            findings.push(Finding {
                id: format!("{base}:loss"), code: if severity == HealthSeverity::Error { FindingCode::LossHigh } else { FindingCode::LossModerate }, severity,
                title: format!("Потери RTT-проб: {from_name} → {to_name} — {loss}%"),
                detail: format!("В последнем окне фоновых проб на маршруте {route_name} не вернулось {loss}% ответов. Возможны потери пакетов, перегрузка или временная недоступность."),
                suggestions: vec!["Повторите наблюдение и проверьте активный Ping.", "Проверьте Wi‑Fi/канал и relay/хаб при наличии потерь."], clients: clients.clone(), edge: pair.clone(),
            });
        }
    }
}

/// Result of the real OS TCP connect performed by the viewer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TcpProbeOutcome {
    Open,
    Refused,
    Timeout,
    Unreachable,
    Error(String),
    NotRun(String),
}

pub fn port_positive(listener: Option<PortListenerState>, tcp: &TcpProbeOutcome) -> bool {
    *tcp == TcpProbeOutcome::Open
        && matches!(
            listener,
            Some(PortListenerState::Any | PortListenerState::Virtual)
        )
}

/// Classify one explicitly requested TCP port check. Returns None only for a
/// clean positive (real TCP handshake + reachable listener binding).
pub fn evaluate_port(
    peer_ip: &str,
    peer_name: &str,
    port: u16,
    listener: Option<PortListenerState>,
    tcp: &TcpProbeOutcome,
) -> Option<Finding> {
    let title_port = format!("TCP {port}");
    let push = |code: FindingCode,
                severity: HealthSeverity,
                title: String,
                detail: String,
                suggestions: Vec<&'static str>|
     -> Option<Finding> {
        Some(Finding {
            id: format!("port:{peer_ip}:{port}:{code:?}"),
            code,
            severity,
            title,
            detail,
            suggestions,
            clients: vec![peer_name.to_string(), peer_ip.to_string()],
            edge: None,
        })
    };
    match tcp {
        TcpProbeOutcome::Open => match listener {
            Some(PortListenerState::Any | PortListenerState::Virtual) => None,
            Some(PortListenerState::LoopbackOnly | PortListenerState::OtherOnly) => push(FindingCode::PortOpenUnconfirmed, HealthSeverity::Warning, format!("{title_port}: соединение прошло, но противоречит привязке слушателя"), "TCP-handshake через туннель завершился, однако удалённый снимок показывает listener только на loopback/другом интерфейсе. Возможны смена привязки между проверками, dual-stack/IPv6 listener или другой процесс на виртуальном адресе.".into(), vec!["Повторите проверку; сверьте адрес привязки сервиса на удалённом клиенте."]),
            Some(PortListenerState::None) => push(FindingCode::PortOpenUnconfirmed, HealthSeverity::Warning, format!("{title_port}: соединение прошло, но слушатель не найден"), "Реальный TCP-handshake успешен, однако локальная таблица IPv4 listeners удалённого клиента не показывает этот порт. Возможно, сервис слушает только IPv6/dual-stack или порт изменился между проверками.".into(), vec!["Повторите проверку. Для IPv4-only сервисов подтвердите привязку 0.0.0.0 или виртуального IP."]),
            _ => push(FindingCode::PortOpenUnconfirmed, HealthSeverity::Warning, format!("{title_port}: TCP проходит, слушатель не подтверждён"), "Реальное TCP-подключение через RadRust успешно, но удалённый клиент не смог подтвердить локальный listener (старый клиент, нет health_v1 или API недоступен). Это положительный признак доступности порта с оговоркой.".into(), vec!["Обновите клиент RadRust для подтверждения локального listener."]),
        },
        TcpProbeOutcome::Refused | TcpProbeOutcome::Timeout => {
            let refused = *tcp == TcpProbeOutcome::Refused;
            match listener {
                Some(PortListenerState::None) => push(FindingCode::PortServiceNotListening, HealthSeverity::Error, format!("{title_port}: сервис не слушает порт у {peer_name}"), format!("Локальный listener не найден; TCP-проверка завершилась {}. Обычно это означает, что сервер не запущен, слушает другой порт или привязан только к невидимому здесь адресу. Это проблема сервиса, а не RadRust.", if refused { "отказом (RST)" } else { "таймаутом" }), vec!["Запустите сервис и убедитесь, что он слушает нужный порт.", "Проверьте журнал сервера и настройку порта/привязки."]),
                Some(PortListenerState::LoopbackOnly) => push(FindingCode::PortLoopbackOnly, HealthSeverity::Error, format!("{title_port}: сервис слушает только localhost"), format!("На удалённом клиенте порт {port} привязан только к loopback (127.0.0.1/::1), поэтому через виртуальную сеть RadRust недоступен. TCP-результат: {}.", if refused { "отказ" } else { "таймаут" }), vec!["Измените bind address сервера на 0.0.0.0 или виртуальный IP RadRust, а не 127.0.0.1.", "Для Minecraft Java оставьте server-ip пустым или укажите виртуальный IP, затем перезапустите сервер."]),
                Some(PortListenerState::OtherOnly) => push(FindingCode::PortOtherInterface, HealthSeverity::Error, format!("{title_port}: сервис слушает другой интерфейс"), "Listener привязан только к не-loopback адресу, отличному от виртуального IP RadRust. Через туннель он недоступен.".into(), vec!["Привяжите сервис к 0.0.0.0/:: или виртуальному IP RadRust."]),
                Some(PortListenerState::Any | PortListenerState::Virtual) => {
                    if refused {
                        push(FindingCode::PortRefused, HealthSeverity::Error, format!("{title_port}: слушатель есть, но соединение отклонено"), format!("{} слушает порт {port} на подходящем адресе, однако TCP-проверка через RadRust получила RST/отказ. Возможны правило firewall/антивируса с активным отклонением, отказ сервиса или фильтр на пути. Это не просто «порт закрыт».", peer_name), vec!["Проверьте журнал сервиса: доходит ли до него подключение.", "Разрешите входящий TCP на этот порт для RadRust в Windows Firewall и стороннем firewall/антивирусе.", "Проверьте, не ограничивает ли сервис/античит неожиданные TCP-подключения."])
                    } else {
                        push(FindingCode::PortFiltered, HealthSeverity::Error, format!("{title_port}: порт слушается, но через RadRust не отвечает"), format!("{} слушает порт {port} на 0.0.0.0/виртуальном IP, но SYN через туннель не получил SYN-ACK/RST за отведённый таймаут. Вероятные причины: входящий TCP заблокирован Windows Firewall/сторонним firewall/антивирусом, сетевой профиль «Общедоступный», либо реальный data-plane/маршрут не работает. Конкретный антивирус не определяется.", peer_name), vec!["Разрешите TCP-порт в firewall/антивирусе на удалённом клиенте для частной и/или общедоступной сети RadRust.", "Сравните с активными Ping и пересылкой: если они тоже не проходят — проверяйте общий туннель/маршрут и Wintun.", "Убедитесь, что сервис не отклоняет подключения по ACL/белому списку."])
                    }
                }
                Some(PortListenerState::Unknown) | None => push(FindingCode::PortListenerUnknown, HealthSeverity::Warning, format!("{title_port}: не удалось подтвердить слушателя"), format!("TCP-проверка завершилась {}. Удалённый клиент не сообщил локальный listener (старый клиент или неизвестная платформа), поэтому нельзя отличить неработающий сервис от блокировки firewall по одному этому результату.", if refused { "отказом" } else { "таймаутом" }), vec!["Обновите клиент RadRust v0.4.0 для диагностики локального listener.", "Проверьте, запущен ли сервис и разрешён ли порт firewall."]),
            }
        }
        TcpProbeOutcome::Unreachable => push(FindingCode::PortNoRoute, HealthSeverity::Error, format!("{title_port}: нет маршрута до {peer_name}"), "Операционная система сообщила host/network unreachable при подключении к виртуальному IP. Вероятна проблема Wintun-адаптера, маршрута виртуальной сети, драйвера или доступности узла; это не диагноз конкретного порта.".into(), vec!["Проверьте, что Wintun активен на обоих концах.", "Проверьте, что комната подключена с включённым туннелем и узел онлайн."]),
        TcpProbeOutcome::Error(message) => push(FindingCode::PortTcpError, HealthSeverity::Error, format!("{title_port}: ошибка TCP-проверки"), format!("Локальная попытка подключения завершилась ошибкой: {message}. Это может быть отказ сети, драйвера или сокета, а не состояние сервиса."), vec!["Повторите проверку и проверьте журнал RadRust/сетевого адаптера."]),
        TcpProbeOutcome::NotRun(reason) => {
            let useful = matches!(listener, Some(PortListenerState::Any | PortListenerState::Virtual));
            let title = if useful { format!("{title_port}: сервис слушается локально; TCP через RadRust не проверялся") } else { format!("{title_port}: проверка недоступна") };
            let detail = format!("{reason} Состояние локального listener: {}.", listener_label(listener));
            push(if listener.is_none() || listener == Some(PortListenerState::Unknown) { FindingCode::PortListenerUnknown } else { FindingCode::PortNotTested }, HealthSeverity::Info, title, detail, vec!["Для реальной проверки TCP нужны права администратора и активный Wintun на обоих концах."])
        }
    }
}

pub fn listener_label(listener: Option<PortListenerState>) -> &'static str {
    match listener {
        Some(PortListenerState::Any) => "слушает 0.0.0.0 — потенциально доступен через VPN",
        Some(PortListenerState::Virtual) => "слушает виртуальный IP RadRust",
        Some(PortListenerState::LoopbackOnly) => "только loopback — через VPN недоступен",
        Some(PortListenerState::OtherOnly) => {
            "только другой сетевой интерфейс — через VPN недоступен"
        }
        Some(PortListenerState::None) => "никто не слушает порт",
        Some(PortListenerState::Unknown) | None => "неизвестно",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostics::DiagnosticRoute;
    use crate::topology::{TopologyEdge, TopologyEdgeSample, TopologyNode, TopologyRoute};
    fn node(ip: &str, p2p: Option<bool>, tun: Option<bool>) -> TopologyNode {
        TopologyNode {
            ip: ip.into(),
            name: format!("Клиент {ip}"),
            connected_at_ms: 1,
            telemetry: true,
            report_age_ms: Some(200),
            p2p_enabled: p2p,
            wintun_ready: tun,
        }
    }
    fn sample(
        route: TopologyRoute,
        latency: Option<u32>,
        jitter: Option<u32>,
        loss: Option<u8>,
        misses: Option<u8>,
        attempts: Option<u32>,
    ) -> TopologyEdgeSample {
        TopologyEdgeSample {
            route,
            latency_ms: latency,
            jitter_ms: jitter,
            report_age_ms: 200,
            loss_percent: loss,
            consecutive_misses: misses,
            p2p_attempts: attempts,
        }
    }
    fn edge(
        a: &str,
        b: &str,
        state: TopologyEdgeState,
        left: Option<TopologyEdgeSample>,
        right: Option<TopologyEdgeSample>,
    ) -> TopologyEdge {
        TopologyEdge {
            a_ip: a.into(),
            b_ip: b.into(),
            state,
            a_to_b: left,
            b_to_a: right,
        }
    }
    fn snap(nodes: Vec<TopologyNode>, edges: Vec<TopologyEdge>) -> TopologySnapshot {
        TopologySnapshot {
            revision: 1,
            generated_at_ms: 2,
            nodes,
            edges,
        }
    }
    fn diag(
        peer: &str,
        kind: DiagnosticKind,
        phase: DiagnosticPhase,
        received: u8,
        planned: u8,
    ) -> LocalDiagnostic {
        LocalDiagnostic {
            peer_ip: peer.into(),
            diagnostic: PeerDiagnostic {
                kind,
                phase,
                planned,
                sent: planned,
                received,
                loss_percent: Some(
                    (u32::from(planned - received) * 100 / u32::from(planned)) as u8,
                ),
                min_ms: None,
                avg_ms: None,
                max_ms: None,
                route: Some(DiagnosticRoute::Relay),
                started_at_ms: 1,
                finished_at_ms: Some(2),
                detail_code: None,
            },
        }
    }
    #[test]
    fn healthy_direct_pair_has_no_findings() {
        let s = snap(
            vec![
                node("10.66.0.1", Some(true), Some(true)),
                node("10.66.0.2", Some(true), Some(true)),
            ],
            vec![edge(
                "10.66.0.1",
                "10.66.0.2",
                TopologyEdgeState::P2p,
                Some(sample(
                    TopologyRoute::Direct,
                    Some(12),
                    Some(2),
                    Some(0),
                    Some(0),
                    Some(0),
                )),
                Some(sample(
                    TopologyRoute::Direct,
                    Some(14),
                    Some(3),
                    Some(0),
                    Some(0),
                    Some(0),
                )),
            )],
        );
        let r = evaluate_health(
            &s,
            Some("10.66.0.1"),
            &[
                diag(
                    "10.66.0.2",
                    DiagnosticKind::Ping,
                    DiagnosticPhase::Passed,
                    4,
                    4,
                ),
                diag(
                    "10.66.0.2",
                    DiagnosticKind::Forwarding,
                    DiagnosticPhase::Passed,
                    3,
                    3,
                ),
            ],
        );
        assert!(r.findings.is_empty(), "{:?}", r.findings);
        assert_eq!(r.node_severity("10.66.0.2"), None);
    }
    #[test]
    fn relay_only_is_probable_p2p_warning_but_disabled_is_information() {
        let e = || {
            edge(
                "10.66.0.1",
                "10.66.0.2",
                TopologyEdgeState::Relay,
                Some(sample(
                    TopologyRoute::Relay,
                    Some(20),
                    Some(1),
                    Some(0),
                    Some(0),
                    Some(3),
                )),
                Some(sample(
                    TopologyRoute::Relay,
                    Some(25),
                    Some(2),
                    Some(0),
                    Some(0),
                    Some(3),
                )),
            )
        };
        let r = evaluate_health(
            &snap(
                vec![
                    node("10.66.0.1", Some(true), Some(true)),
                    node("10.66.0.2", Some(true), Some(true)),
                ],
                vec![e()],
            ),
            Some("10.66.0.1"),
            &[],
        );
        let f = r
            .findings
            .iter()
            .find(|f| f.code == FindingCode::P2pNotEstablished)
            .unwrap();
        assert_eq!(f.severity, HealthSeverity::Warning);
        assert!(f.detail.contains("антивирус"));
        assert_eq!(r.warnings, 1);
        let r = evaluate_health(
            &snap(
                vec![
                    node("10.66.0.1", Some(true), Some(true)),
                    node("10.66.0.2", Some(false), Some(true)),
                ],
                vec![e()],
            ),
            Some("10.66.0.1"),
            &[],
        );
        assert!(r
            .findings
            .iter()
            .any(|f| f.code == FindingCode::P2pDisabled && f.severity == HealthSeverity::Info));
        assert_eq!(r.errors + r.warnings, 0);
    }
    #[test]
    fn rtt_jitter_loss_thresholds_are_directional_and_route_specific() {
        let s = snap(
            vec![
                node("10.66.0.1", Some(true), Some(true)),
                node("10.66.0.2", Some(true), Some(true)),
            ],
            vec![edge(
                "10.66.0.1",
                "10.66.0.2",
                TopologyEdgeState::P2p,
                Some(sample(
                    TopologyRoute::Direct,
                    Some(150),
                    Some(35),
                    Some(12),
                    Some(0),
                    Some(0),
                )),
                Some(sample(
                    TopologyRoute::Direct,
                    Some(80),
                    Some(5),
                    Some(0),
                    Some(0),
                    Some(0),
                )),
            )],
        );
        let r = evaluate_health(&s, Some("10.66.0.1"), &[]);
        assert!(r
            .findings
            .iter()
            .any(|f| f.id.contains("10.66.0.1->10.66.0.2")
                && f.code == FindingCode::RttPoorDirect
                && f.severity == HealthSeverity::Error));
        assert!(r
            .findings
            .iter()
            .any(|f| f.code == FindingCode::RttElevatedDirect
                && f.severity == HealthSeverity::Warning
                && f.id.contains("10.66.0.2->10.66.0.1")));
        assert!(r
            .findings
            .iter()
            .any(|f| f.code == FindingCode::JitterHigh && f.severity == HealthSeverity::Warning));
        assert!(r
            .findings
            .iter()
            .any(|f| f.code == FindingCode::LossModerate));
        let relay = edge(
            "10.66.0.1",
            "10.66.0.2",
            TopologyEdgeState::Relay,
            Some(sample(
                TopologyRoute::Relay,
                Some(90),
                None,
                None,
                None,
                Some(1),
            )),
            None,
        );
        let r = evaluate_health(
            &snap(
                vec![node("10.66.0.1", None, None), node("10.66.0.2", None, None)],
                vec![relay],
            ),
            Some("10.66.0.1"),
            &[],
        );
        assert!(r
            .findings
            .iter()
            .any(|f| f.code == FindingCode::RttElevatedRelay));
    }
    #[test]
    fn unanswered_rtt_and_transition_states_are_reported() {
        let p2p = edge(
            "10.66.0.1",
            "10.66.0.2",
            TopologyEdgeState::P2p,
            Some(sample(
                TopologyRoute::Direct,
                None,
                None,
                None,
                Some(3),
                Some(0),
            )),
            Some(sample(
                TopologyRoute::Direct,
                Some(4),
                Some(0),
                Some(0),
                Some(0),
                Some(0),
            )),
        );
        let switch = edge(
            "10.66.0.2",
            "10.66.0.3",
            TopologyEdgeState::Switching,
            Some(sample(
                TopologyRoute::Direct,
                Some(5),
                None,
                None,
                None,
                None,
            )),
            Some(sample(
                TopologyRoute::Relay,
                Some(9),
                None,
                None,
                None,
                None,
            )),
        );
        let r = evaluate_health(
            &snap(
                vec![
                    node("10.66.0.1", None, None),
                    node("10.66.0.2", None, None),
                    node("10.66.0.3", None, None),
                ],
                vec![p2p, switch],
            ),
            Some("10.66.0.1"),
            &[],
        );
        assert!(r
            .findings
            .iter()
            .any(|f| f.code == FindingCode::RttNoReply && f.severity == HealthSeverity::Error));
        assert!(
            r.findings
                .iter()
                .any(|f| f.code == FindingCode::P2pTransition
                    && f.severity == HealthSeverity::Warning)
        );
    }
    #[test]
    fn legacy_and_control_only_are_observability_limits_not_errors() {
        let mut old = node("10.66.0.2", None, None);
        old.telemetry = false;
        let r = evaluate_health(
            &snap(
                vec![node("10.66.0.1", Some(true), Some(false)), old],
                vec![edge(
                    "10.66.0.1",
                    "10.66.0.2",
                    TopologyEdgeState::Unknown,
                    None,
                    None,
                )],
            ),
            Some("10.66.0.1"),
            &[],
        );
        assert!(r
            .findings
            .iter()
            .any(|f| f.code == FindingCode::LegacyTelemetry && f.severity == HealthSeverity::Info));
        assert!(r.findings.iter().any(
            |f| f.code == FindingCode::WintunUnavailable && f.severity == HealthSeverity::Info
        ));
        assert!(r
            .findings
            .iter()
            .any(|f| f.code == FindingCode::RouteUnknown));
        assert_eq!(r.errors + r.warnings, 0);
    }
    #[test]
    fn active_diagnostics_distinguish_ping_and_forwarding_failure_and_preserve_caveat() {
        let s = snap(
            vec![
                node("10.66.0.1", Some(true), Some(true)),
                node("10.66.0.2", Some(true), Some(true)),
            ],
            vec![],
        );
        let r = evaluate_health(
            &s,
            Some("10.66.0.1"),
            &[
                diag(
                    "10.66.0.2",
                    DiagnosticKind::Ping,
                    DiagnosticPhase::Passed,
                    4,
                    4,
                ),
                diag(
                    "10.66.0.2",
                    DiagnosticKind::Forwarding,
                    DiagnosticPhase::Failed,
                    0,
                    3,
                ),
            ],
        );
        let f = r
            .findings
            .iter()
            .find(|f| f.code == FindingCode::ForwardingFailed)
            .unwrap();
        assert_eq!(f.severity, HealthSeverity::Error);
        assert!(f.detail.contains("protocol 253") && f.detail.contains("не доказывает"));
        let r = evaluate_health(
            &s,
            Some("10.66.0.1"),
            &[
                diag(
                    "10.66.0.2",
                    DiagnosticKind::Ping,
                    DiagnosticPhase::Failed,
                    0,
                    4,
                ),
                diag(
                    "10.66.0.2",
                    DiagnosticKind::Forwarding,
                    DiagnosticPhase::Partial,
                    2,
                    3,
                ),
            ],
        );
        assert!(r
            .findings
            .iter()
            .any(|f| f.code == FindingCode::PingFailed && f.severity == HealthSeverity::Error));
        assert!(r
            .findings
            .iter()
            .any(|f| f.code == FindingCode::ForwardingPartial
                && f.severity == HealthSeverity::Warning));
        assert_eq!(r.node_severity("10.66.0.2"), Some(HealthSeverity::Error));
    }
    #[test]
    fn tcp_port_matrix_separates_service_binding_firewall_and_positive() {
        let evaluate = |listener, tcp| evaluate_port("10.66.0.2", "Борис", 25565, listener, &tcp);
        assert!(evaluate_port(
            "10.66.0.2",
            "Борис",
            25565,
            Some(PortListenerState::Any),
            &TcpProbeOutcome::Open
        )
        .is_none());
        assert!(port_positive(
            Some(PortListenerState::Virtual),
            &TcpProbeOutcome::Open
        ));
        let f = evaluate(Some(PortListenerState::None), TcpProbeOutcome::Refused).unwrap();
        assert_eq!(f.code, FindingCode::PortServiceNotListening);
        let f = evaluate(
            Some(PortListenerState::LoopbackOnly),
            TcpProbeOutcome::Timeout,
        )
        .unwrap();
        assert_eq!(f.code, FindingCode::PortLoopbackOnly);
        assert!(f.detail.contains("127.0.0.1"));
        let f = evaluate(Some(PortListenerState::Any), TcpProbeOutcome::Timeout).unwrap();
        assert_eq!(f.code, FindingCode::PortFiltered);
        assert!(f.suggestions.iter().any(|s| s.contains("антивирус")));
        let f = evaluate(Some(PortListenerState::Any), TcpProbeOutcome::Refused).unwrap();
        assert_eq!(f.code, FindingCode::PortRefused);
        let f = evaluate(Some(PortListenerState::Unknown), TcpProbeOutcome::Timeout).unwrap();
        assert_eq!(f.severity, HealthSeverity::Warning);
        let f = evaluate(None, TcpProbeOutcome::NotRun("нет прав Wintun".into())).unwrap();
        assert_eq!(f.severity, HealthSeverity::Info);
        assert!(f.title.contains("недоступна"));
        let f = evaluate(
            Some(PortListenerState::Any),
            TcpProbeOutcome::NotRun("нет прав Wintun".into()),
        )
        .unwrap();
        assert_eq!(f.code, FindingCode::PortNotTested);
        assert!(f.title.contains("не проверялся"));
        let f = evaluate(Some(PortListenerState::None), TcpProbeOutcome::Open).unwrap();
        assert_eq!(f.code, FindingCode::PortOpenUnconfirmed);
        let f = evaluate(Some(PortListenerState::Any), TcpProbeOutcome::Unreachable).unwrap();
        assert_eq!(f.code, FindingCode::PortNoRoute);
        let mut r = HealthReport::default();
        r.add_finding(Some(f));
        assert_eq!(r.errors, 1);
    }
    #[test]
    fn report_filters_and_local_port_merge_update_counts() {
        let s = snap(
            vec![
                node("10.66.0.1", Some(true), Some(true)),
                node("10.66.0.2", Some(true), Some(true)),
            ],
            vec![edge(
                "10.66.0.1",
                "10.66.0.2",
                TopologyEdgeState::Relay,
                Some(sample(
                    TopologyRoute::Relay,
                    Some(200),
                    Some(90),
                    Some(90),
                    Some(0),
                    Some(0),
                )),
                Some(sample(
                    TopologyRoute::Relay,
                    Some(5),
                    None,
                    None,
                    None,
                    None,
                )),
            )],
        );
        let mut r = evaluate_health(&s, Some("10.66.0.1"), &[]);
        let before = r.clone();
        r.add_finding(Some(
            evaluate_port(
                "10.66.0.2",
                "Клиент 10.66.0.2",
                25565,
                Some(PortListenerState::Any),
                &TcpProbeOutcome::Timeout,
            )
            .unwrap(),
        ));
        assert_eq!(r.errors, before.errors + 1);
        assert_eq!(r.visible(HealthFilter::Errors).len(), r.errors);
        assert!(r
            .visible(HealthFilter::All)
            .iter()
            .all(|f| f.is_problem() || f.severity == HealthSeverity::Info));
        assert_eq!(r.node_severity("10.66.0.2"), Some(HealthSeverity::Error));
        assert_eq!(
            r.edge_severity("10.66.0.2", "10.66.0.1"),
            Some(HealthSeverity::Error)
        );
    }

    #[test]
    fn port_outcome_cartesian_matrix_has_single_positive_and_no_panics() {
        let listeners = [
            None,
            Some(PortListenerState::Any),
            Some(PortListenerState::Virtual),
            Some(PortListenerState::LoopbackOnly),
            Some(PortListenerState::OtherOnly),
            Some(PortListenerState::None),
            Some(PortListenerState::Unknown),
        ];
        let outcomes = [
            TcpProbeOutcome::Open,
            TcpProbeOutcome::Refused,
            TcpProbeOutcome::Timeout,
            TcpProbeOutcome::Unreachable,
            TcpProbeOutcome::Error("x".into()),
            TcpProbeOutcome::NotRun("no tun".into()),
        ];
        let mut positives = 0;
        for listener in listeners {
            for tcp in &outcomes {
                let finding =
                    evaluate_port("10.66.0.2", "Имя-как-IP-10.66.0.9", 25565, listener, tcp);
                let positive = port_positive(listener, tcp);
                assert_eq!(
                    positive,
                    finding.is_none(),
                    "listener={listener:?} tcp={tcp:?}"
                );
                if positive {
                    positives += 1;
                    assert!(matches!(
                        listener,
                        Some(PortListenerState::Any | PortListenerState::Virtual)
                    ));
                }
                if let Some(finding) = finding {
                    assert!(finding.id.starts_with("port:10.66.0.2:25565:"));
                    assert_eq!(finding.target_node_ips(), vec!["10.66.0.2"]);
                    if matches!(tcp, TcpProbeOutcome::NotRun(_)) {
                        assert_eq!(finding.severity, HealthSeverity::Info);
                        let expected =
                            if matches!(listener, None | Some(PortListenerState::Unknown)) {
                                FindingCode::PortListenerUnknown
                            } else {
                                FindingCode::PortNotTested
                            };
                        assert_eq!(finding.code, expected);
                    }
                    assert!(!finding.detail.contains("обнаружен антивирус"));
                }
            }
        }
        assert_eq!(positives, 2);
        let mut report = HealthReport::default();
        for listener in listeners {
            for tcp in &outcomes {
                report.add_finding(evaluate_port("10.66.0.2", "X", 25565, listener, tcp));
            }
        }
        assert!(report.errors + report.warnings + report.infos <= listeners.len() * outcomes.len());
        assert_eq!(
            report.visible(HealthFilter::All).len(),
            report.findings.len()
        );
        assert!(report
            .findings
            .windows(2)
            .all(|pair| pair[0].severity <= pair[1].severity));
    }
}
