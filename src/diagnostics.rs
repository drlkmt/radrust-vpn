//! Portable, best-effort diagnostics for an individual RadRust participant.
//!
//! Latency diagnostics reuse the existing application-level RTT probes.
//! Forwarding diagnostics exchange small synthetic IPv4 packets through the
//! real P2P/relay data plane. They are intercepted by RadRust before Wintun,
//! so a positive result proves the RadRust path, not the OS network stack.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::time::Instant;

use serde::{Deserialize, Serialize};

/// RFC 3692 experimental/testing IPv4 protocol number used only for
/// RadRust-to-RadRust data-plane echo packets.
pub const DIAGNOSTIC_IP_PROTOCOL: u8 = 253;

pub const PING_PROBES: u8 = 4;
pub const PING_INTERVAL_MS: u64 = 200;
pub const PING_TIMEOUT_MS: u64 = 1_500;

pub const FORWARDING_PROBES: u8 = 3;
pub const FORWARDING_INTERVAL_MS: u64 = 200;
pub const FORWARDING_TIMEOUT_MS: u64 = 2_000;

const IPV4_HEADER_LEN: usize = 20;
const ECHO_PAYLOAD_LEN: usize = 32;
const ECHO_PACKET_LEN: usize = IPV4_HEADER_LEN + ECHO_PAYLOAD_LEN;
const ECHO_MAGIC: [u8; 8] = *b"RRDIAG01";
const ECHO_FORMAT_VERSION: u8 = 1;
const ECHO_TYPE_REQUEST: u8 = 1;
const ECHO_TYPE_REPLY: u8 = 2;
const KIND_PING: u8 = 1;
const KIND_FORWARDING: u8 = 2;
const ECHO_BURST: f64 = 8.0;
const ECHO_REFILL_PER_SECOND: f64 = 8.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticKind {
    Ping,
    Forwarding,
}

impl DiagnosticKind {
    pub fn planned(self) -> u8 {
        match self {
            Self::Ping => PING_PROBES,
            Self::Forwarding => FORWARDING_PROBES,
        }
    }

    pub fn interval_ms(self) -> u64 {
        match self {
            Self::Ping => PING_INTERVAL_MS,
            Self::Forwarding => FORWARDING_INTERVAL_MS,
        }
    }

    pub fn timeout_ms(self) -> u64 {
        match self {
            Self::Ping => PING_TIMEOUT_MS,
            Self::Forwarding => FORWARDING_TIMEOUT_MS,
        }
    }

    fn wire_tag(self) -> u8 {
        match self {
            Self::Ping => KIND_PING,
            Self::Forwarding => KIND_FORWARDING,
        }
    }

    fn from_wire_tag(value: u8) -> Option<Self> {
        match value {
            KIND_PING => Some(Self::Ping),
            KIND_FORWARDING => Some(Self::Forwarding),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticPhase {
    Running,
    Passed,
    Partial,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticRoute {
    Direct,
    Relay,
    Mixed,
}

/// Ephemeral per-peer diagnostic state published through the local snapshot.
/// It is never written to saved profiles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerDiagnostic {
    pub kind: DiagnosticKind,
    pub phase: DiagnosticPhase,
    pub planned: u8,
    pub sent: u8,
    pub received: u8,
    #[serde(default)]
    pub loss_percent: Option<u8>,
    #[serde(default)]
    pub min_ms: Option<u32>,
    #[serde(default)]
    pub avg_ms: Option<u32>,
    #[serde(default)]
    pub max_ms: Option<u32>,
    #[serde(default)]
    pub route: Option<DiagnosticRoute>,
    pub started_at_ms: u64,
    #[serde(default)]
    pub finished_at_ms: Option<u64>,
    #[serde(default)]
    pub detail_code: Option<String>,
}

/// Accumulates only replies matched to this diagnostic. Background RTT history
/// and user traffic counters are separate on purpose.
#[derive(Debug, Clone)]
pub struct DiagnosticSamples {
    kind: DiagnosticKind,
    planned: u8,
    sent: u8,
    received: u8,
    total_rtt_ms: u64,
    min_ms: Option<u32>,
    max_ms: Option<u32>,
    direct_replies: u32,
    relay_replies: u32,
}

impl DiagnosticSamples {
    pub fn new(kind: DiagnosticKind) -> Self {
        Self {
            kind,
            planned: kind.planned(),
            sent: 0,
            received: 0,
            total_rtt_ms: 0,
            min_ms: None,
            max_ms: None,
            direct_replies: 0,
            relay_replies: 0,
        }
    }

    pub fn record_attempt(&mut self) {
        self.sent = self.sent.saturating_add(1).min(self.planned);
    }

    pub fn record_reply(&mut self, route: DiagnosticRoute, rtt_ms: u32) {
        self.received = self.received.saturating_add(1).min(self.planned);
        self.total_rtt_ms = self.total_rtt_ms.saturating_add(u64::from(rtt_ms));
        self.min_ms = Some(self.min_ms.map_or(rtt_ms, |old| old.min(rtt_ms)));
        self.max_ms = Some(self.max_ms.map_or(rtt_ms, |old| old.max(rtt_ms)));
        match route {
            DiagnosticRoute::Direct => self.direct_replies += 1,
            DiagnosticRoute::Relay => self.relay_replies += 1,
            DiagnosticRoute::Mixed => {}
        }
    }

    pub fn sent(&self) -> u8 {
        self.sent
    }

    pub fn received(&self) -> u8 {
        self.received
    }

    fn route(&self) -> Option<DiagnosticRoute> {
        match (self.direct_replies > 0, self.relay_replies > 0) {
            (true, true) => Some(DiagnosticRoute::Mixed),
            (true, false) => Some(DiagnosticRoute::Direct),
            (false, true) => Some(DiagnosticRoute::Relay),
            (false, false) => None,
        }
    }

    fn average(&self) -> Option<u32> {
        if self.received == 0 {
            None
        } else {
            // Round to the nearest millisecond.
            let rounded =
                (self.total_rtt_ms + u64::from(self.received) / 2) / u64::from(self.received);
            Some(rounded.min(u64::from(u32::MAX)) as u32)
        }
    }

    fn loss_percent(&self) -> Option<u8> {
        if self.planned == 0 {
            return Some(0);
        }
        let missed = u32::from(self.planned.saturating_sub(self.received));
        let planned = u32::from(self.planned);
        Some(((missed * 100 + planned / 2) / planned).min(100) as u8)
    }

    /// Snapshot while the run is in progress. Loss is not published until the
    /// run reaches a terminal state.
    pub fn running(&self, started_at_ms: u64) -> PeerDiagnostic {
        PeerDiagnostic {
            kind: self.kind,
            phase: DiagnosticPhase::Running,
            planned: self.planned,
            sent: self.sent,
            received: self.received,
            loss_percent: None,
            min_ms: self.min_ms,
            avg_ms: self.average(),
            max_ms: self.max_ms,
            route: self.route(),
            started_at_ms,
            finished_at_ms: None,
            detail_code: None,
        }
    }

    pub fn finish(
        &self,
        started_at_ms: u64,
        finished_at_ms: u64,
        detail_code: Option<&str>,
    ) -> PeerDiagnostic {
        let phase = if self.received == 0 {
            DiagnosticPhase::Failed
        } else if self.received < self.planned {
            DiagnosticPhase::Partial
        } else {
            DiagnosticPhase::Passed
        };
        self.terminal(started_at_ms, finished_at_ms, phase, detail_code)
    }

    pub fn cancel(
        &self,
        started_at_ms: u64,
        finished_at_ms: u64,
        detail_code: Option<&str>,
    ) -> PeerDiagnostic {
        self.terminal(
            started_at_ms,
            finished_at_ms,
            DiagnosticPhase::Cancelled,
            detail_code,
        )
    }

    fn terminal(
        &self,
        started_at_ms: u64,
        finished_at_ms: u64,
        phase: DiagnosticPhase,
        code: Option<&str>,
    ) -> PeerDiagnostic {
        let loss_percent = if phase == DiagnosticPhase::Cancelled {
            None
        } else {
            self.loss_percent()
        };
        PeerDiagnostic {
            kind: self.kind,
            phase,
            planned: self.planned,
            sent: self.sent,
            received: self.received,
            loss_percent,
            min_ms: self.min_ms,
            avg_ms: self.average(),
            max_ms: self.max_ms,
            route: self.route(),
            started_at_ms,
            finished_at_ms: Some(finished_at_ms),
            detail_code: code.map(str::to_string),
        }
    }
}

/// Parsed application payload of a synthetic diagnostics echo packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiagnosticEcho {
    pub kind: DiagnosticKind,
    pub is_reply: bool,
    pub token: u64,
    pub sequence: u32,
}

/// Build a complete IPv4 packet for the RadRust data-plane echo test.
pub fn build_echo_packet(
    source: Ipv4Addr,
    destination: Ipv4Addr,
    kind: DiagnosticKind,
    is_reply: bool,
    token: u64,
    sequence: u32,
) -> Vec<u8> {
    let mut packet = vec![0u8; ECHO_PACKET_LEN];
    packet[0] = 0x45;
    packet[2..4].copy_from_slice(&(ECHO_PACKET_LEN as u16).to_be_bytes());
    let ident = (token as u16) ^ (sequence as u16);
    packet[4..6].copy_from_slice(&ident.to_be_bytes());
    // Don't Fragment; offset zero. RadRust validates the header without
    // fragment reassembly, and diagnostics always fit in one datagram.
    packet[6..8].copy_from_slice(&0x4000u16.to_be_bytes());
    packet[8] = 64;
    packet[9] = DIAGNOSTIC_IP_PROTOCOL;
    packet[12..16].copy_from_slice(&source.octets());
    packet[16..20].copy_from_slice(&destination.octets());
    let checksum = header_checksum(&packet[..IPV4_HEADER_LEN]);
    packet[10..12].copy_from_slice(&checksum.to_be_bytes());

    let payload = &mut packet[IPV4_HEADER_LEN..];
    payload[..8].copy_from_slice(&ECHO_MAGIC);
    payload[8] = ECHO_FORMAT_VERSION;
    payload[9] = if is_reply {
        ECHO_TYPE_REPLY
    } else {
        ECHO_TYPE_REQUEST
    };
    payload[10] = kind.wire_tag();
    // payload[11] reserved, zero
    payload[12..20].copy_from_slice(&token.to_be_bytes());
    payload[20..24].copy_from_slice(&sequence.to_be_bytes());
    packet
}

/// Parse a diagnostics echo only when it is a complete, checksummed IPv4
/// packet from expected_source to expected_destination. The caller must obtain
/// those addresses from already-authenticated session metadata.
pub fn parse_echo_packet(
    packet: &[u8],
    expected_source: Ipv4Addr,
    expected_destination: Ipv4Addr,
) -> Option<DiagnosticEcho> {
    if packet.len() != ECHO_PACKET_LEN || packet[0] != 0x45 {
        return None;
    }
    let total_len = u16::from_be_bytes([packet[2], packet[3]]) as usize;
    if total_len != ECHO_PACKET_LEN || packet[9] != DIAGNOSTIC_IP_PROTOCOL {
        return None;
    }
    // Only unfragmented packets with DF set are produced by our encoder.
    if u16::from_be_bytes([packet[6], packet[7]]) != 0x4000 {
        return None;
    }
    let source = Ipv4Addr::new(packet[12], packet[13], packet[14], packet[15]);
    let destination = Ipv4Addr::new(packet[16], packet[17], packet[18], packet[19]);
    if source != expected_source || destination != expected_destination {
        return None;
    }
    if header_checksum(&packet[..IPV4_HEADER_LEN]) != 0 {
        return None;
    }
    let payload = &packet[IPV4_HEADER_LEN..];
    if payload[..8] != ECHO_MAGIC || payload[8] != ECHO_FORMAT_VERSION || payload[11] != 0 {
        return None;
    }
    let is_reply = match payload[9] {
        ECHO_TYPE_REQUEST => false,
        ECHO_TYPE_REPLY => true,
        _ => return None,
    };
    let kind = DiagnosticKind::from_wire_tag(payload[10])?;
    if payload[24..].iter().any(|byte| *byte != 0) {
        return None;
    }
    let token = u64::from_be_bytes(payload[12..20].try_into().ok()?);
    let sequence = u32::from_be_bytes(payload[20..24].try_into().ok()?);
    Some(DiagnosticEcho {
        kind,
        is_reply,
        token,
        sequence,
    })
}

#[derive(Debug, Clone, Copy)]
struct EchoBucket {
    tokens: f64,
    updated_at: Instant,
}

/// Bounds how often one authenticated peer can make us answer echo requests.
/// Burst 8, refill 8 requests/second; independent for every virtual IPv4.
#[derive(Debug, Default)]
pub struct EchoRateLimiter {
    peers: HashMap<Ipv4Addr, EchoBucket>,
}

impl EchoRateLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn allow(&mut self, peer: Ipv4Addr, now: Instant) -> bool {
        let bucket = self.peers.entry(peer).or_insert(EchoBucket {
            tokens: ECHO_BURST,
            updated_at: now,
        });
        let elapsed = now.saturating_duration_since(bucket.updated_at);
        if !elapsed.is_zero() {
            let refill = elapsed.as_secs_f64() * ECHO_REFILL_PER_SECOND;
            bucket.tokens = (bucket.tokens + refill).min(ECHO_BURST);
            bucket.updated_at = now;
        }
        if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            true
        } else {
            false
        }
    }

    pub fn forget(&mut self, peer: Ipv4Addr) {
        self.peers.remove(&peer);
    }
}

fn header_checksum(header: &[u8]) -> u16 {
    let mut sum = 0u32;
    for chunk in header.as_chunks::<2>().0 {
        sum += u32::from(u16::from_be_bytes(*chunk));
    }
    while (sum >> 16) != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const ALICE: Ipv4Addr = Ipv4Addr::new(10, 66, 0, 2);
    const BOB: Ipv4Addr = Ipv4Addr::new(10, 66, 0, 3);

    #[test]
    fn echo_packet_round_trip_and_reply() {
        let packet = build_echo_packet(
            ALICE,
            BOB,
            DiagnosticKind::Forwarding,
            false,
            0x0123_4567_89ab_cdef,
            2,
        );
        assert_eq!(packet.len(), ECHO_PACKET_LEN);
        assert_eq!(packet[9], DIAGNOSTIC_IP_PROTOCOL);
        assert_eq!(
            parse_echo_packet(&packet, ALICE, BOB),
            Some(DiagnosticEcho {
                kind: DiagnosticKind::Forwarding,
                is_reply: false,
                token: 0x0123_4567_89ab_cdef,
                sequence: 2,
            })
        );
        let reply = build_echo_packet(
            BOB,
            ALICE,
            DiagnosticKind::Forwarding,
            true,
            0x0123_4567_89ab_cdef,
            2,
        );
        assert_eq!(
            parse_echo_packet(&reply, BOB, ALICE),
            Some(DiagnosticEcho {
                kind: DiagnosticKind::Forwarding,
                is_reply: true,
                token: 0x0123_4567_89ab_cdef,
                sequence: 2,
            })
        );
    }

    #[test]
    fn echo_parser_rejects_wrong_context_or_damage() {
        let packet = build_echo_packet(ALICE, BOB, DiagnosticKind::Forwarding, false, 77, 0);
        assert!(parse_echo_packet(&packet, BOB, ALICE).is_none());
        assert!(parse_echo_packet(&packet[..ECHO_PACKET_LEN - 1], ALICE, BOB).is_none());
        let mut extended = packet.clone();
        extended.push(0);
        assert!(parse_echo_packet(&extended, ALICE, BOB).is_none());

        // Header corruption breaks the checksum; magic/version/type/kind and
        // reserved payload bytes must match exactly.
        for offset in [0, 2, 6, 9, 10, 16, 20, 28, 29, 30, 31, ECHO_PACKET_LEN - 1] {
            let mut damaged = packet.clone();
            damaged[offset] ^= 0x01;
            assert!(
                parse_echo_packet(&damaged, ALICE, BOB).is_none(),
                "offset {offset} must be rejected"
            );
        }
        // Token and sequence are opaque identifiers, so both values survive.
        let mut changed_ids = packet.clone();
        changed_ids[32] ^= 0x55;
        changed_ids[43] ^= 0x33;
        let parsed = parse_echo_packet(&changed_ids, ALICE, BOB).unwrap();
        assert_ne!(parsed.token, 77);
        assert_ne!(parsed.sequence, 0);
    }

    #[test]
    fn kind_limits_and_intervals_are_stable() {
        assert_eq!(DiagnosticKind::Ping.planned(), 4);
        assert_eq!(DiagnosticKind::Forwarding.planned(), 3);
        assert_eq!(DiagnosticKind::Ping.interval_ms(), 200);
        assert_eq!(DiagnosticKind::Forwarding.interval_ms(), 200);
        assert_eq!(DiagnosticKind::Ping.timeout_ms(), 1_500);
        assert_eq!(DiagnosticKind::Forwarding.timeout_ms(), 2_000);
    }

    #[test]
    fn aggregator_computes_stats_routes_and_outcomes() {
        let mut samples = DiagnosticSamples::new(DiagnosticKind::Ping);
        let running = samples.running(100);
        assert_eq!(running.phase, DiagnosticPhase::Running);
        assert_eq!(running.received, 0);
        assert_eq!(running.loss_percent, None);

        for (route, rtt) in [
            (DiagnosticRoute::Direct, 1),
            (DiagnosticRoute::Relay, 2),
            (DiagnosticRoute::Direct, 2),
            (DiagnosticRoute::Relay, 4),
        ] {
            samples.record_attempt();
            samples.record_reply(route, rtt);
        }
        let passed = samples.finish(100, 500, None);
        assert_eq!(passed.phase, DiagnosticPhase::Passed);
        assert_eq!((passed.sent, passed.received, passed.planned), (4, 4, 4));
        assert_eq!(passed.loss_percent, Some(0));
        assert_eq!(
            (passed.min_ms, passed.avg_ms, passed.max_ms),
            (Some(1), Some(2), Some(4))
        );
        assert_eq!(passed.route, Some(DiagnosticRoute::Mixed));

        let mut partial = DiagnosticSamples::new(DiagnosticKind::Forwarding);
        partial.record_attempt();
        partial.record_attempt();
        partial.record_attempt();
        partial.record_reply(DiagnosticRoute::Direct, 7);
        partial.record_reply(DiagnosticRoute::Direct, 8);
        let result = partial.finish(200, 900, Some("timeout"));
        assert_eq!(result.phase, DiagnosticPhase::Partial);
        assert_eq!(result.loss_percent, Some(33));
        assert_eq!(result.route, Some(DiagnosticRoute::Direct));
        assert_eq!(result.avg_ms, Some(8));

        let mut failed = DiagnosticSamples::new(DiagnosticKind::Ping);
        for _ in 0..4 {
            failed.record_attempt();
        }
        let result = failed.finish(300, 1000, Some("timeout"));
        assert_eq!(result.phase, DiagnosticPhase::Failed);
        assert_eq!(result.loss_percent, Some(100));
        assert_eq!(result.route, None);
        assert_eq!(result.avg_ms, None);

        let mut cancelled = DiagnosticSamples::new(DiagnosticKind::Forwarding);
        cancelled.record_attempt();
        cancelled.record_reply(DiagnosticRoute::Relay, 3);
        let result = cancelled.cancel(400, 1100, Some("peer_left"));
        assert_eq!(result.phase, DiagnosticPhase::Cancelled);
        assert_eq!(result.loss_percent, None);
        assert_eq!(result.route, Some(DiagnosticRoute::Relay));
    }

    #[test]
    fn diagnostic_state_serialization_round_trip() {
        let mut samples = DiagnosticSamples::new(DiagnosticKind::Ping);
        samples.record_attempt();
        samples.record_reply(DiagnosticRoute::Relay, 9);
        let running = samples.running(123);
        let json = serde_json::to_string(&running).unwrap();
        assert!(json.contains("\"phase\":\"running\""));
        assert!(json.contains("\"kind\":\"ping\""));
        assert_eq!(
            serde_json::from_str::<PeerDiagnostic>(&json).unwrap(),
            running
        );
    }

    #[test]
    fn echo_answers_are_rate_limited_per_peer() {
        let mut limiter = EchoRateLimiter::new();
        let start = Instant::now();
        for _ in 0..8 {
            assert!(limiter.allow(ALICE, start));
        }
        assert!(!limiter.allow(ALICE, start));
        assert!(limiter.allow(BOB, start), "bucket is per peer");
        assert!(limiter.allow(ALICE, start + Duration::from_millis(125)));
        assert!(!limiter.allow(ALICE, start + Duration::from_millis(125)));
        limiter.forget(ALICE);
        assert!(limiter.allow(ALICE, start + Duration::from_millis(125)));
        assert!(limiter.allow(ALICE, start + Duration::from_secs(3)));
        assert!(limiter.allow(ALICE, start + Duration::from_secs(3)));
    }
}
