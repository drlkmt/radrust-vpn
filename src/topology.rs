//! Ephemeral, opt-in network topology telemetry.
//!
//! Clients report only their own observed routes and RTT samples. The hub
//! authenticates the reporter, validates targets against its live roster and
//! aggregates directional reports into truthful per-pair edge states. Nothing
//! here is persisted; older peers without telemetry remain visible as nodes.

use std::collections::{HashMap, HashSet};
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

pub const TOPOLOGY_FRESH: Duration = Duration::from_millis(3_500);
pub const TOPOLOGY_REPORT_INTERVAL_MS: u64 = 1_000;
pub const TOPOLOGY_MAX_METRIC_MS: u32 = 60_000;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum TopologyRoute {
    Direct,
    Relay,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TopologyNeighbor {
    pub peer_ip: String,
    pub connected_at_ms: u64,
    pub route: TopologyRoute,
    #[serde(default)]
    pub latency_ms: Option<u32>,
    #[serde(default)]
    pub latency_route: Option<TopologyRoute>,
    #[serde(default)]
    pub jitter_ms: Option<u32>,
    /// Percentage of timed-out background RTT probes in the recent window.
    #[serde(default)]
    pub loss_percent: Option<u8>,
    #[serde(default)]
    pub consecutive_misses: Option<u8>,
    #[serde(default)]
    pub p2p_attempts: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TopologyReport {
    pub seq: u64,
    pub neighbors: Vec<TopologyNeighbor>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopologyRosterEntry {
    pub ip: Ipv4Addr,
    pub name: String,
    pub connected_at_ms: u64,
    pub telemetry: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TopologyNode {
    pub ip: String,
    pub name: String,
    pub connected_at_ms: u64,
    pub telemetry: bool,
    #[serde(default)]
    pub report_age_ms: Option<u64>,
    #[serde(default)]
    pub p2p_enabled: Option<bool>,
    #[serde(default)]
    pub wintun_ready: Option<bool>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TopologyEdgeState {
    P2p,
    Relay,
    Switching,
    DirectUnconfirmed,
    RelayUnconfirmed,
    Unknown,
}

impl TopologyEdgeState {
    pub fn is_confirmed(self) -> bool {
        matches!(self, Self::P2p | Self::Relay)
    }
    pub fn is_relay(self) -> bool {
        matches!(self, Self::Relay | Self::RelayUnconfirmed)
    }
    pub fn route(self) -> Option<TopologyRoute> {
        match self {
            Self::P2p | Self::DirectUnconfirmed => Some(TopologyRoute::Direct),
            Self::Relay | Self::RelayUnconfirmed => Some(TopologyRoute::Relay),
            Self::Switching | Self::Unknown => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TopologyEdgeSample {
    pub route: TopologyRoute,
    #[serde(default)]
    pub latency_ms: Option<u32>,
    #[serde(default)]
    pub jitter_ms: Option<u32>,
    pub report_age_ms: u64,
    #[serde(default)]
    pub loss_percent: Option<u8>,
    #[serde(default)]
    pub consecutive_misses: Option<u8>,
    #[serde(default)]
    pub p2p_attempts: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TopologyEdge {
    pub a_ip: String,
    pub b_ip: String,
    pub state: TopologyEdgeState,
    #[serde(default)]
    pub a_to_b: Option<TopologyEdgeSample>,
    #[serde(default)]
    pub b_to_a: Option<TopologyEdgeSample>,
}

impl TopologyEdge {
    pub fn involves(&self, ip: &str) -> bool {
        self.a_ip == ip || self.b_ip == ip
    }
    pub fn other(&self, ip: &str) -> Option<&str> {
        if self.a_ip == ip {
            Some(&self.b_ip)
        } else if self.b_ip == ip {
            Some(&self.a_ip)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct TopologySnapshot {
    pub revision: u64,
    pub generated_at_ms: u64,
    pub nodes: Vec<TopologyNode>,
    pub edges: Vec<TopologyEdge>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TopologyCounts {
    pub nodes: usize,
    pub p2p: usize,
    pub relay: usize,
    pub switching: usize,
    pub unconfirmed: usize,
    pub unknown: usize,
}

impl TopologyCounts {
    pub fn total_edges(self) -> usize {
        self.p2p + self.relay + self.switching + self.unconfirmed + self.unknown
    }
}

impl TopologySnapshot {
    pub fn counts(&self) -> TopologyCounts {
        let mut counts = TopologyCounts {
            nodes: self.nodes.len(),
            ..Default::default()
        };
        for edge in &self.edges {
            match edge.state {
                TopologyEdgeState::P2p => counts.p2p += 1,
                TopologyEdgeState::Relay => counts.relay += 1,
                TopologyEdgeState::Switching => counts.switching += 1,
                TopologyEdgeState::DirectUnconfirmed | TopologyEdgeState::RelayUnconfirmed => {
                    counts.unconfirmed += 1
                }
                TopologyEdgeState::Unknown => counts.unknown += 1,
            }
        }
        counts
    }

    pub fn node(&self, ip: &str) -> Option<&TopologyNode> {
        self.nodes.iter().find(|node| node.ip == ip)
    }
    pub fn edge(&self, a: &str, b: &str) -> Option<&TopologyEdge> {
        self.edges
            .iter()
            .find(|edge| (edge.a_ip == a && edge.b_ip == b) || (edge.a_ip == b && edge.b_ip == a))
    }

    pub fn median_confirmed_rtt_ms(&self) -> Option<u32> {
        let mut samples = Vec::new();
        for edge in &self.edges {
            if !edge.state.is_confirmed() {
                continue;
            }
            for sample in [&edge.a_to_b, &edge.b_to_a].into_iter().flatten() {
                if let Some(ms) = sample.latency_ms {
                    samples.push(ms);
                }
            }
        }
        if samples.is_empty() {
            return None;
        }
        samples.sort_unstable();
        let mid = samples.len() / 2;
        if samples.len() % 2 == 0 {
            Some(((u64::from(samples[mid - 1]) + u64::from(samples[mid])) / 2) as u32)
        } else {
            Some(samples[mid])
        }
    }
}

pub fn jitter_from_history(history: &[u16]) -> Option<u32> {
    if history.len() < 2 {
        return None;
    }
    let mut sum = 0u64;
    for pair in history.windows(2) {
        sum += u64::from(pair[0].abs_diff(pair[1]));
    }
    let count = (history.len() - 1) as u64;
    Some(((sum + count / 2) / count).min(u64::from(u32::MAX)) as u32)
}

#[derive(Debug, Clone)]
struct StoredReport {
    seq: u64,
    received_at: Instant,
    neighbors: HashMap<Ipv4Addr, StoredNeighbor>,
    p2p_enabled: Option<bool>,
    wintun_ready: Option<bool>,
}
#[derive(Debug, Clone)]
struct StoredNeighbor {
    route: TopologyRoute,
    latency_ms: Option<u32>,
    jitter_ms: Option<u32>,
    loss_percent: Option<u8>,
    consecutive_misses: Option<u8>,
    p2p_attempts: Option<u32>,
}

#[derive(Debug, Default)]
pub struct TopologyAggregator {
    reports: HashMap<Ipv4Addr, StoredReport>,
}

impl TopologyAggregator {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn clear(&mut self) {
        self.reports.clear();
    }
    pub fn is_empty(&self) -> bool {
        self.reports.is_empty()
    }
    pub fn report_count(&self) -> usize {
        self.reports.len()
    }

    pub fn remove_peer(&mut self, ip: Ipv4Addr) {
        self.reports.remove(&ip);
        for report in self.reports.values_mut() {
            report.neighbors.remove(&ip);
        }
    }

    pub fn accept_report(
        &mut self,
        sender: Ipv4Addr,
        seq: u64,
        neighbors: &[TopologyNeighbor],
        roster: &[TopologyRosterEntry],
        received_at: Instant,
    ) -> bool {
        self.accept_report_with_health(sender, seq, neighbors, roster, received_at, None, None)
    }

    /// Validate and store a report including optional v0.4 client health metadata.
    #[allow(clippy::too_many_arguments)]
    pub fn accept_report_with_health(
        &mut self,
        sender: Ipv4Addr,
        seq: u64,
        neighbors: &[TopologyNeighbor],
        roster: &[TopologyRosterEntry],
        received_at: Instant,
        p2p_enabled: Option<bool>,
        wintun_ready: Option<bool>,
    ) -> bool {
        if roster.iter().all(|entry| entry.ip != sender) {
            return false;
        }
        if let Some(previous) = self.reports.get(&sender) {
            if seq <= previous.seq {
                return false;
            }
        }
        let by_ip: HashMap<Ipv4Addr, &TopologyRosterEntry> =
            roster.iter().map(|entry| (entry.ip, entry)).collect();
        let mut seen = HashSet::new();
        let mut clean = HashMap::new();
        for row in neighbors {
            let Ok(target) = row.peer_ip.parse::<Ipv4Addr>() else {
                continue;
            };
            if target == sender || seen.contains(&target) {
                continue;
            }
            let Some(record) = by_ip.get(&target) else {
                continue;
            };
            if record.connected_at_ms != row.connected_at_ms {
                continue;
            }
            seen.insert(target);
            let valid_latency = row
                .latency_ms
                .filter(|value| *value <= TOPOLOGY_MAX_METRIC_MS);
            let route_matches = valid_latency.is_some() && row.latency_route == Some(row.route);
            let latency_ms = if route_matches { valid_latency } else { None };
            let jitter_ms = row
                .jitter_ms
                .filter(|value| *value <= TOPOLOGY_MAX_METRIC_MS)
                .filter(|_| latency_ms.is_some());
            clean.insert(
                target,
                StoredNeighbor {
                    route: row.route,
                    latency_ms,
                    jitter_ms,
                    // Health counters describe the current route even when the last RTT
                    // has already expired; do not gate them on raw latency_ms.
                    loss_percent: row.loss_percent.filter(|value| *value <= 100),
                    consecutive_misses: row.consecutive_misses,
                    p2p_attempts: row.p2p_attempts.filter(|value| *value <= 1_000_000),
                },
            );
        }
        self.reports.insert(
            sender,
            StoredReport {
                seq,
                received_at,
                neighbors: clean,
                p2p_enabled,
                wintun_ready,
            },
        );
        true
    }

    pub fn snapshot(
        &self,
        roster: &[TopologyRosterEntry],
        now: Instant,
        revision: u64,
        generated_at_ms: u64,
    ) -> TopologySnapshot {
        let mut ordered: Vec<&TopologyRosterEntry> = roster.iter().collect();
        ordered.sort_by_key(|entry| u32::from(entry.ip));
        let nodes: Vec<TopologyNode> = ordered
            .iter()
            .map(|entry| TopologyNode {
                ip: entry.ip.to_string(),
                name: entry.name.clone(),
                connected_at_ms: entry.connected_at_ms,
                telemetry: entry.telemetry,
                report_age_ms: self
                    .reports
                    .get(&entry.ip)
                    .map(|report| elapsed_ms(report.received_at, now)),
                p2p_enabled: self
                    .reports
                    .get(&entry.ip)
                    .and_then(|report| report.p2p_enabled),
                wintun_ready: self
                    .reports
                    .get(&entry.ip)
                    .and_then(|report| report.wintun_ready),
            })
            .collect();
        let sample = |from: Ipv4Addr, to: Ipv4Addr| -> Option<TopologyEdgeSample> {
            let report = self.reports.get(&from)?;
            if elapsed_ms(report.received_at, now) > TOPOLOGY_FRESH.as_millis() as u64 {
                return None;
            }
            let neighbor = report.neighbors.get(&to)?;
            Some(TopologyEdgeSample {
                route: neighbor.route,
                latency_ms: neighbor.latency_ms,
                jitter_ms: neighbor.jitter_ms,
                report_age_ms: elapsed_ms(report.received_at, now),
                loss_percent: neighbor.loss_percent,
                consecutive_misses: neighbor.consecutive_misses,
                p2p_attempts: neighbor.p2p_attempts,
            })
        };
        let mut edges = Vec::new();
        for (index, a) in ordered.iter().enumerate() {
            for b in ordered.iter().skip(index + 1) {
                let a_to_b = sample(a.ip, b.ip);
                let b_to_a = sample(b.ip, a.ip);
                let state = match (&a_to_b, &b_to_a) {
                    (Some(left), Some(right)) => match (left.route, right.route) {
                        (TopologyRoute::Direct, TopologyRoute::Direct) => TopologyEdgeState::P2p,
                        (TopologyRoute::Relay, TopologyRoute::Relay) => TopologyEdgeState::Relay,
                        _ => TopologyEdgeState::Switching,
                    },
                    (Some(left), None) => {
                        if left.route == TopologyRoute::Direct {
                            TopologyEdgeState::DirectUnconfirmed
                        } else {
                            TopologyEdgeState::RelayUnconfirmed
                        }
                    }
                    (None, Some(right)) => {
                        if right.route == TopologyRoute::Direct {
                            TopologyEdgeState::DirectUnconfirmed
                        } else {
                            TopologyEdgeState::RelayUnconfirmed
                        }
                    }
                    (None, None) => TopologyEdgeState::Unknown,
                };
                edges.push(TopologyEdge {
                    a_ip: a.ip.to_string(),
                    b_ip: b.ip.to_string(),
                    state,
                    a_to_b,
                    b_to_a,
                });
            }
        }
        TopologySnapshot {
            revision,
            generated_at_ms,
            nodes,
            edges,
        }
    }
}

fn elapsed_ms(from: Instant, now: Instant) -> u64 {
    now.saturating_duration_since(from)
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}

pub fn radial_layout(
    count: usize,
    width: f32,
    height: f32,
    hub_y_fraction: f32,
) -> Vec<(f32, f32)> {
    if count == 0 {
        return Vec::new();
    }
    let cx = width * 0.5;
    let cy = height * hub_y_fraction;
    let max_radius = ((width.min(height) * 0.5) - 44.0).max(36.0);
    let min_step = 58.0_f32;
    let mut rings: Vec<usize> = Vec::new();
    let mut remaining = count;
    let mut radius = max_radius;
    while remaining > 0 {
        let capacity = (((2.0 * std::f32::consts::PI * radius) / min_step).floor() as usize).max(1);
        let take = remaining.min(capacity);
        rings.push(take);
        remaining -= take;
        radius *= 0.62;
    }
    if rings.len() == 1 {
        let fill = (0.58 + 0.04 * count as f32).min(0.86);
        let r = max_radius * fill;
        let start = -std::f32::consts::FRAC_PI_2;
        return (0..count)
            .map(|index| {
                let angle = start + std::f32::consts::TAU * index as f32 / count as f32;
                (cx + r * angle.cos(), cy + r * angle.sin())
            })
            .collect();
    }
    let inward_min = (0..rings.len()).fold(max_radius, |r, _| r * 0.62).max(0.1);
    let overflow = rings.len() > 2 && inward_min < 58.0;
    let (counts, radii): (Vec<usize>, Vec<f32>) = if overflow {
        let mut counts = Vec::new();
        let mut radii = Vec::new();
        let mut remaining = count;
        let mut ring_radius = 84.0_f32;
        while remaining > 0 {
            let capacity =
                (((2.0 * std::f32::consts::PI * ring_radius) / 66.0).floor() as usize).max(1);
            let take = remaining.min(capacity);
            counts.push(take);
            radii.push(ring_radius);
            remaining -= take;
            ring_radius += 68.0;
        }
        (counts, radii)
    } else {
        let mut radii = Vec::new();
        let mut r = max_radius;
        for _ in &rings {
            radii.push(r);
            r *= 0.62;
        }
        (rings, radii)
    };
    let mut points = Vec::with_capacity(count);
    for (ring_count, ring_radius) in counts.into_iter().zip(radii) {
        for index in 0..ring_count {
            let angle = -std::f32::consts::FRAC_PI_2
                + std::f32::consts::TAU * index as f32 / ring_count as f32;
            points.push((
                cx + ring_radius * angle.cos(),
                cy + ring_radius * angle.sin(),
            ));
        }
    }
    points
}
#[cfg(test)]
mod tests {
    use super::*;

    fn ip(last: u8) -> Ipv4Addr {
        Ipv4Addr::new(10, 66, 0, last)
    }
    fn roster(n: u8, telemetry: bool) -> Vec<TopologyRosterEntry> {
        (1..=n)
            .map(|i| TopologyRosterEntry {
                ip: ip(i),
                name: format!("Peer {i}"),
                connected_at_ms: 1000 + u64::from(i),
                telemetry,
            })
            .collect()
    }
    fn row(
        target: u8,
        route: TopologyRoute,
        latency: Option<(u32, Option<TopologyRoute>, Option<u32>)>,
    ) -> TopologyNeighbor {
        TopologyNeighbor {
            peer_ip: ip(target).to_string(),
            connected_at_ms: 1000 + u64::from(target),
            route,
            latency_ms: latency.map(|v| v.0),
            latency_route: latency.and_then(|v| v.1),
            jitter_ms: latency.and_then(|v| v.2),
            loss_percent: None,
            consecutive_misses: None,
            p2p_attempts: None,
        }
    }
    fn only_pair(
        agg: &mut TopologyAggregator,
        from: u8,
        route: TopologyRoute,
        t: Instant,
        r: &[TopologyRosterEntry],
        latency: Option<(u32, Option<TopologyRoute>, Option<u32>)>,
    ) {
        let target = if from == 1 { 2 } else { 1 };
        let seq = agg
            .reports
            .get(&ip(from))
            .map_or(1, |report| report.seq + 1);
        assert!(agg.accept_report(ip(from), seq, &[row(target, route, latency)], r, t));
    }

    #[test]
    fn jitter_is_mean_adjacent_deviation_and_needs_two_samples() {
        assert_eq!(jitter_from_history(&[]), None);
        assert_eq!(jitter_from_history(&[5]), None);
        assert_eq!(jitter_from_history(&[5, 5]), Some(0));
        assert_eq!(jitter_from_history(&[10, 14, 12]), Some(3));
        assert_eq!(jitter_from_history(&[1, 2, 4, 8]), Some(2));
    }

    #[test]
    fn two_fresh_direct_reports_confirm_p2p_with_route_matched_metrics() {
        let r = roster(2, true);
        let mut agg = TopologyAggregator::new();
        let t = Instant::now();
        only_pair(
            &mut agg,
            1,
            TopologyRoute::Direct,
            t,
            &r,
            Some((4, Some(TopologyRoute::Direct), Some(1))),
        );
        only_pair(
            &mut agg,
            2,
            TopologyRoute::Direct,
            t,
            &r,
            Some((6, Some(TopologyRoute::Relay), Some(2))),
        );
        let s = agg.snapshot(&r, t + Duration::from_millis(250), 7, 42);
        assert_eq!(s.revision, 7);
        assert_eq!(s.nodes.len(), 2);
        let edge = &s.edges[0];
        assert_eq!(edge.state, TopologyEdgeState::P2p);
        assert_eq!(edge.a_to_b.as_ref().unwrap().latency_ms, Some(4));
        assert_eq!(edge.a_to_b.as_ref().unwrap().jitter_ms, Some(1));
        assert_eq!(edge.b_to_a.as_ref().unwrap().route, TopologyRoute::Direct);
        assert_eq!(edge.b_to_a.as_ref().unwrap().latency_ms, None);
        assert_eq!(edge.b_to_a.as_ref().unwrap().jitter_ms, None);
        assert_eq!(s.median_confirmed_rtt_ms(), Some(4));
    }

    #[test]
    fn relay_confirmed_switching_and_unconfirmed_states_are_distinct() {
        let r = roster(2, true);
        let t = Instant::now();
        let mut agg = TopologyAggregator::new();
        only_pair(
            &mut agg,
            1,
            TopologyRoute::Relay,
            t,
            &r,
            Some((18, Some(TopologyRoute::Relay), Some(3))),
        );
        only_pair(
            &mut agg,
            2,
            TopologyRoute::Relay,
            t,
            &r,
            Some((22, Some(TopologyRoute::Relay), Some(4))),
        );
        let s = agg.snapshot(&r, t, 1, 1);
        assert_eq!(s.edges[0].state, TopologyEdgeState::Relay);
        assert_eq!(s.edges[0].a_to_b.as_ref().unwrap().latency_ms, Some(18));
        assert_eq!(s.counts().relay, 1);
        assert_eq!(s.median_confirmed_rtt_ms(), Some(20));
        only_pair(
            &mut agg,
            2,
            TopologyRoute::Direct,
            t + Duration::from_millis(500),
            &r,
            None,
        );
        let s = agg.snapshot(&r, t + Duration::from_millis(600), 2, 2);
        assert_eq!(s.edges[0].state, TopologyEdgeState::Switching);
        assert!(s.edges[0].a_to_b.as_ref().unwrap().latency_ms.is_some());
        assert_eq!(s.edges[0].b_to_a.as_ref().unwrap().latency_ms, None);
        assert_eq!(s.counts().switching, 1);
        assert_eq!(s.median_confirmed_rtt_ms(), None);
        agg.remove_peer(ip(2));
        only_pair(
            &mut agg,
            1,
            TopologyRoute::Direct,
            t + Duration::from_millis(700),
            &r,
            None,
        );
        let s = agg.snapshot(&r, t + Duration::from_millis(800), 3, 3);
        assert_eq!(s.edges[0].state, TopologyEdgeState::DirectUnconfirmed);
        assert_eq!(s.counts().unconfirmed, 1);
        assert!(s.node(&ip(2).to_string()).unwrap().telemetry);
        assert_eq!(s.node(&ip(2).to_string()).unwrap().report_age_ms, None);
    }

    #[test]
    fn stale_reports_no_longer_confirm_and_legacy_nodes_remain_unknown() {
        let mut r = roster(3, true);
        let t = Instant::now();
        let mut agg = TopologyAggregator::new();
        only_pair(&mut agg, 1, TopologyRoute::Direct, t, &r, None);
        only_pair(&mut agg, 2, TopologyRoute::Direct, t, &r, None);
        let s = agg.snapshot(&r, t + Duration::from_millis(1_000), 1, 1);
        assert_eq!(s.edges[0].state, TopologyEdgeState::P2p);
        assert_eq!(
            s.edge(&ip(1).to_string(), &ip(3).to_string())
                .unwrap()
                .state,
            TopologyEdgeState::Unknown
        );
        assert_eq!(s.edges.len(), 3);
        let s = agg.snapshot(&r, t + TOPOLOGY_FRESH + Duration::from_millis(1), 2, 2);
        assert_eq!(s.edges[0].state, TopologyEdgeState::Unknown);
        assert_eq!(
            s.node(&ip(1).to_string()).unwrap().report_age_ms,
            Some(3501)
        );
        r[2].telemetry = false;
        let s = agg.snapshot(&r, t, 3, 3);
        assert!(!s.node(&ip(3).to_string()).unwrap().telemetry);
        assert_eq!(s.counts().unknown, 2);
    }

    #[test]
    fn invalid_spoofed_duplicate_and_regressing_rows_are_rejected() {
        let r = roster(3, true);
        let t = Instant::now();
        let mut agg = TopologyAggregator::new();
        let mut spoof = row(2, TopologyRoute::Direct, None);
        spoof.connected_at_ms += 1;
        let rows = vec![
            row(1, TopologyRoute::Relay, None),
            spoof,
            row(9, TopologyRoute::Relay, None),
            row(
                2,
                TopologyRoute::Relay,
                Some((u32::MAX, Some(TopologyRoute::Relay), Some(999_999))),
            ),
            row(2, TopologyRoute::Direct, None),
            TopologyNeighbor {
                peer_ip: "not-an-ip".into(),
                connected_at_ms: 0,
                route: TopologyRoute::Relay,
                latency_ms: None,
                latency_route: None,
                jitter_ms: None,
                loss_percent: None,
                consecutive_misses: None,
                p2p_attempts: None,
            },
        ];
        assert!(agg.accept_report(ip(1), 10, &rows, &r, t));
        assert!(!agg.accept_report(ip(1), 10, &rows, &r, t));
        assert!(!agg.accept_report(ip(1), 9, &rows, &r, t));
        let snap = agg.snapshot(&r, t, 1, 1);
        let edge = snap.edge(&ip(1).to_string(), &ip(2).to_string()).unwrap();
        assert_eq!(edge.state, TopologyEdgeState::RelayUnconfirmed);
        assert_eq!(edge.a_to_b.as_ref().unwrap().latency_ms, None);
        assert_eq!(edge.a_to_b.as_ref().unwrap().jitter_ms, None);
        assert_eq!(snap.node(&ip(3).to_string()).unwrap().report_age_ms, None);
    }

    #[test]
    fn removed_peer_and_empty_report_do_not_resurrect_stale_edges() {
        let mut r = roster(3, true);
        let t = Instant::now();
        let mut agg = TopologyAggregator::new();
        assert!(agg.accept_report(
            ip(1),
            1,
            &[
                row(2, TopologyRoute::Direct, None),
                row(3, TopologyRoute::Direct, None)
            ],
            &r,
            t
        ));
        assert!(agg.accept_report(ip(2), 1, &[row(1, TopologyRoute::Direct, None)], &r, t));
        assert_eq!(agg.report_count(), 2);
        agg.remove_peer(ip(3));
        r.retain(|entry| entry.ip != ip(3));
        assert!(!agg
            .snapshot(&r, t, 1, 1)
            .edges
            .iter()
            .any(|e| e.involves(&ip(3).to_string())));
        assert!(agg.accept_report(ip(1), 2, &[], &r, t));
        let s = agg.snapshot(&r, t, 4, 4);
        assert_eq!(
            s.edge(&ip(1).to_string(), &ip(2).to_string())
                .unwrap()
                .state,
            TopologyEdgeState::DirectUnconfirmed
        );
        assert_eq!(s.edges.len(), 1);
        agg.clear();
        assert!(agg.is_empty());
    }

    #[test]
    fn snapshot_serializes_compactly_and_matches_counts() {
        let r = roster(4, true);
        let t = Instant::now();
        let mut agg = TopologyAggregator::new();
        agg.accept_report(
            ip(1),
            1,
            &[
                row(2, TopologyRoute::Direct, None),
                row(3, TopologyRoute::Relay, None),
                row(4, TopologyRoute::Direct, None),
            ],
            &r,
            t,
        );
        agg.accept_report(
            ip(2),
            1,
            &[
                row(1, TopologyRoute::Direct, None),
                row(3, TopologyRoute::Relay, None),
                row(4, TopologyRoute::Direct, None),
            ],
            &r,
            t,
        );
        agg.accept_report(
            ip(3),
            1,
            &[
                row(1, TopologyRoute::Relay, None),
                row(2, TopologyRoute::Relay, None),
                row(4, TopologyRoute::Relay, None),
            ],
            &r,
            t,
        );
        let s = agg.snapshot(&r, t, 42, 1234);
        let c = s.counts();
        assert_eq!(
            (
                c.nodes,
                c.p2p,
                c.relay,
                c.unconfirmed,
                c.switching,
                c.unknown
            ),
            (4, 1, 2, 3, 0, 0)
        );
        assert_eq!(c.total_edges(), 6);
        let json = serde_json::to_string(&s).unwrap();
        let back: TopologySnapshot = serde_json::from_str(&json).unwrap();
        assert_eq!(back, s);
        let blank = TopologyAggregator::new().snapshot(&[], t, 0, 0);
        assert!(blank.nodes.is_empty() && blank.edges.is_empty());
        assert_eq!(blank.median_confirmed_rtt_ms(), None);
    }

    #[test]
    fn radial_layout_is_deterministic_finite_and_bounded() {
        for count in [0usize, 1, 2, 6, 12, 20, 40] {
            let a = radial_layout(count, 860.0, 520.0, 0.46);
            let b = radial_layout(count, 860.0, 520.0, 0.46);
            assert_eq!(a, b);
            assert_eq!(a.len(), count);
            for (x, y) in &a {
                assert!(x.is_finite() && y.is_finite());
                assert!(
                    (0.0..=860.0).contains(x) && (0.0..=520.0).contains(y),
                    "out of bounds {x},{y} for {count}"
                );
            }
            for i in 0..a.len() {
                for j in i + 1..a.len() {
                    let d = ((a[i].0 - a[j].0).powi(2) + (a[i].1 - a[j].1).powi(2)).sqrt();
                    assert!(d >= 24.0, "nodes {i}/{j} too close ({d}) at count {count}");
                }
            }
        }
    }

    #[test]
    fn health_counters_are_independent_of_expired_rtt_and_validated() {
        let t = Instant::now();
        let roster = roster(3, true);
        let mut agg = TopologyAggregator::new();
        let mut missing_rtt = row(2, TopologyRoute::Relay, None);
        missing_rtt.loss_percent = Some(40);
        missing_rtt.consecutive_misses = Some(3);
        missing_rtt.p2p_attempts = Some(2);
        assert!(agg.accept_report_with_health(
            ip(1),
            1,
            &[missing_rtt],
            &roster,
            t,
            Some(true),
            Some(false)
        ));
        let snap = agg.snapshot(&roster, t, 1, 1);
        let sample = snap
            .edge(&ip(1).to_string(), &ip(2).to_string())
            .unwrap()
            .a_to_b
            .as_ref()
            .unwrap();
        assert_eq!(sample.latency_ms, None);
        assert_eq!(sample.loss_percent, Some(40));
        assert_eq!(sample.consecutive_misses, Some(3));
        assert_eq!(
            snap.node(&ip(1).to_string()).unwrap().wintun_ready,
            Some(false)
        );
        let mut bad = row(1, TopologyRoute::Relay, None);
        bad.loss_percent = Some(200);
        assert!(agg.accept_report(ip(2), 1, &[bad], &roster, t));
        assert_eq!(
            agg.snapshot(&roster, t, 2, 2)
                .edge(&ip(1).to_string(), &ip(2).to_string())
                .unwrap()
                .b_to_a
                .as_ref()
                .unwrap()
                .loss_percent,
            None
        );
    }

    #[test]
    fn large_world_layout_keeps_nodes_away_from_hub_and_each_other() {
        for count in [80usize, 253, 4096] {
            let points = radial_layout(count, 860.0, 520.0, 0.46);
            assert_eq!(points.len(), count);
            let hub = (430.0_f32, 520.0 * 0.46);
            for (i, p) in points.iter().enumerate() {
                assert!(p.0.is_finite() && p.1.is_finite());
                let r = (p.0 - hub.0).hypot(p.1 - hub.1);
                assert!(r > 60.0, "count {count} index {i} radius {r}");
                if count <= 253 {
                    for q in points.iter().skip(i + 1) {
                        assert!(
                            (p.0 - q.0).hypot(p.1 - q.1) >= 50.0,
                            "overlapping nodes in count {count}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn snapshot_for_default_max_room_is_chunkable_even_when_every_pair_has_metrics() {
        let roster = roster(253, true);
        let now = Instant::now();
        let mut agg = TopologyAggregator::new();
        for from in 1u8..=253 {
            let neighbors: Vec<TopologyNeighbor> = roster
                .iter()
                .filter(|entry| entry.ip != ip(from))
                .map(|entry| TopologyNeighbor {
                    peer_ip: entry.ip.to_string(),
                    connected_at_ms: entry.connected_at_ms,
                    route: TopologyRoute::Relay,
                    latency_ms: Some(35),
                    latency_route: Some(TopologyRoute::Relay),
                    jitter_ms: Some(4),
                    loss_percent: Some(0),
                    consecutive_misses: Some(0),
                    p2p_attempts: Some(3),
                })
                .collect();
            assert!(agg.accept_report_with_health(
                ip(from),
                1,
                &neighbors,
                &roster,
                now,
                Some(true),
                Some(false)
            ));
        }
        let snap = agg.snapshot(&roster, now, 1, 123);
        assert_eq!(snap.nodes.len(), 253);
        assert_eq!(snap.edges.len(), 253 * 252 / 2);
        let raw = serde_json::to_vec(&snap).unwrap();
        assert!(
            raw.len() > crate::protocol::MAX_CONTROL_FRAME,
            "legacy frame must be too large, got {}",
            raw.len()
        );
        assert!(
            raw.len() <= 16 * 1024 * 1024,
            "chunk limit exceeded: {}",
            raw.len()
        );
    }
}
