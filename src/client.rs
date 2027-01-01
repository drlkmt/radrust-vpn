use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use base64::engine::general_purpose::{STANDARD as BASE64_STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use bytes::Bytes;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use quinn::{Connection, Endpoint, RecvStream, SendDatagramError, SendStream};
use serde::{Deserialize, Serialize};
use tokio::net::lookup_host;
use tokio::sync::{mpsc, Semaphore};
use tokio::time::{sleep_until, timeout, Instant};

use crate::diagnostics::{
    build_echo_packet, parse_echo_packet, DiagnosticKind, DiagnosticRoute, DiagnosticSamples,
    EchoRateLimiter,
};
use crate::invite::Invite;
use crate::ports::inspect_tcp_listener;
use crate::protocol::{
    read_frame, validate_forwarded_packet, validate_incoming_packet, write_frame, ClientControl,
    ServerControl, PROTOCOL_VERSION,
};
use crate::state::{ClientCommand, ClientState};
use crate::storage::{load_profile, save_profile, ClientProfile, RuntimeFile};
use crate::tls::{self, QUIC_SERVER_NAME};
use crate::topology::{
    jitter_from_history, TopologyNeighbor, TopologyRoute, TOPOLOGY_REPORT_INTERVAL_MS,
};
use crate::tun::{TunDevice, ADAPTER_NAME};
use crate::util::now_ms;
use crate::web;

const SUBNET_BASE: Ipv4Addr = Ipv4Addr::new(10, 66, 0, 0);
const PACKET_QUEUE: usize = 2048;
const DIAL_TIMEOUT: Duration = Duration::from_secs(10);
pub const DEFAULT_HUB_PORT: u16 = 42801;

const P2P_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(5);
/// Number of quick retries after a failed outgoing attempt.
const P2P_FAST_RETRIES: u32 = 6;
const P2P_FAST_MIN_MS: u64 = 500;
const P2P_FAST_JITTER_SPAN_MS: u64 = 1000;
const P2P_BACKOFF_BASE_MS: u64 = 2_000;
const P2P_BACKOFF_MAX_MS: u64 = 300_000;
const P2P_BACKOFF_MAX_SHIFT: u32 = 8;
/// Maximum concurrent outgoing P2P handshakes per room engine.
const P2P_MAX_CONCURRENT_DIALS: usize = 8;

/// Delay before the next outgoing P2P attempt. `jitter` is in `0.0..=1.0`.
/// Quick retries keep both sides roughly synchronized for hole punching;
/// later failures back off exponentially up to a 4–6 minute maintenance
/// probe. Relay carries traffic during every wait.
fn p2p_retry_delay(failed_attempts: u32, jitter: f64) -> Duration {
    let jitter = jitter.clamp(0.0, 1.0);
    if failed_attempts < P2P_FAST_RETRIES {
        let extra = (jitter * P2P_FAST_JITTER_SPAN_MS as f64).round() as u64;
        Duration::from_millis(P2P_FAST_MIN_MS + extra)
    } else {
        let shift = failed_attempts
            .saturating_sub(P2P_FAST_RETRIES)
            .min(P2P_BACKOFF_MAX_SHIFT);
        let base = P2P_BACKOFF_BASE_MS
            .saturating_mul(1u64 << shift)
            .min(P2P_BACKOFF_MAX_MS);
        let factor = 0.8 + 0.4 * jitter;
        Duration::from_millis((base as f64 * factor).round() as u64)
    }
}

/// Accept an IP address or DNS name with an optional `:port`. Bare hosts use
/// the standard RadRust port. The returned form is suitable for `lookup_host`
/// and for storing as the stable address of a room.
pub fn normalize_room_address(raw: &str) -> Result<String> {
    let mut value = raw.trim();
    for prefix in ["udp://", "quic://", "radrust://"] {
        if let Some(rest) = value.strip_prefix(prefix) {
            value = rest;
        }
    }
    if value.is_empty() {
        bail!("Введите IP-адрес или домен сервера сети");
    }
    if value.starts_with("rrv1.") {
        bail!("Введите IP или домен сервера. Инвайт-коды больше не требуются: адрес хаба — это и есть комната.");
    }
    if value.starts_with('[')
        || value.contains('@')
        || value.contains('/')
        || value.contains('?')
        || value.contains('#')
    {
        bail!("Адрес должен иметь вид 203.0.113.5, vpn.example.com или 203.0.113.5:42801");
    }
    if value.chars().any(|c| c.is_whitespace() || c.is_control()) {
        bail!("Адрес не должен содержать пробелы или управляющие символы");
    }
    let (host, port) = if let Ok(addr) = value.parse::<SocketAddr>() {
        match addr.ip() {
            std::net::IpAddr::V4(ip) => (ip.to_string(), addr.port()),
            std::net::IpAddr::V6(_) => {
                bail!("IPv6 пока не поддерживается, укажите IPv4-адрес или домен")
            }
        }
    } else if let Ok(ip) = value.parse::<Ipv4Addr>() {
        (ip.to_string(), DEFAULT_HUB_PORT)
    } else if let Some((host, port_text)) = value.rsplit_once(':') {
        if host.contains(':') {
            bail!("IPv6 пока не поддерживается, укажите IPv4-адрес или домен");
        }
        let port = port_text
            .parse::<u16>()
            .ok()
            .filter(|p| *p != 0)
            .context("Порт должен быть числом от 1 до 65535")?;
        (host.to_string(), port)
    } else {
        (value.to_string(), DEFAULT_HUB_PORT)
    };
    let host = host.to_ascii_lowercase();
    if host.is_empty() || host.len() > 253 {
        bail!("Некорректная длина имени хоста");
    }
    if host != "localhost" {
        for label in host.trim_end_matches('.').split('.') {
            if label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            {
                bail!("Некорректное имя хоста: {host}");
            }
        }
    }
    Ok(format!("{host}:{port}"))
}

/// A registered control stream plus the QUIC connection it belongs to.
/// Keeping `endpoint` alive is required for the connection to keep running.
pub struct ClientConnection {
    pub endpoint: Endpoint,
    pub connection: Connection,
    pub send: SendStream,
    pub recv: RecvStream,
}

impl ClientConnection {
    pub async fn next_control(&mut self) -> Result<ServerControl> {
        read_frame(&mut self.recv).await
    }

    /// Send one raw IPv4 packet as an unreliable QUIC datagram.
    pub fn send_ipv4(&self, packet: &[u8]) -> std::result::Result<(), SendDatagramError> {
        self.connection
            .send_datagram(Bytes::copy_from_slice(packet))
    }

    pub async fn read_ipv4(&self) -> std::result::Result<Bytes, quinn::ConnectionError> {
        self.connection.read_datagram().await
    }

    pub fn close(&self) {
        self.connection
            .close(quinn::VarInt::from_u32(0), b"client done");
    }
}

/// Resolve the invite endpoint, pin its certificate, connect over QUIC and put
/// the Register frame on the wire. Returns before the hub's answer arrives.
pub async fn dial(
    invite: &Invite,
    display_name: &str,
    requested_ip: Option<&str>,
) -> Result<ClientConnection> {
    dial_with_p2p(invite, display_name, requested_ip, None, None, false).await
}

async fn dial_with_p2p(
    invite: &Invite,
    display_name: &str,
    requested_ip: Option<&str>,
    p2p_pubkey: Option<String>,
    p2p_cert_der: Option<String>,
    topology_v1: bool,
) -> Result<ClientConnection> {
    let cert = invite.certificate_bytes()?;
    let config = tls::quic_client_config(&cert)?;
    let addrs: Vec<SocketAddr> = lookup_host(&invite.hub_endpoint)
        .await
        .with_context(|| format!("resolving hub endpoint {}", invite.hub_endpoint))?
        .collect();
    let remote = addrs
        .iter()
        .copied()
        .find(SocketAddr::is_ipv4)
        .ok_or_else(|| anyhow!("hub endpoint did not resolve to an IPv4 address"))?;
    let mut endpoint = Endpoint::client(SocketAddr::from(([0, 0, 0, 0], 0)))
        .context("opening client UDP socket")?;
    endpoint.set_default_client_config(config);
    let connecting = endpoint
        .connect(remote, QUIC_SERVER_NAME)
        .context("starting QUIC connection")?;
    let connection = timeout(DIAL_TIMEOUT, connecting)
        .await
        .context("QUIC handshake timed out")?
        .map_err(|e| anyhow!("QUIC handshake failed: {e}"))?;
    let (mut send, recv) = timeout(DIAL_TIMEOUT, connection.open_bi())
        .await
        .context("opening control stream timed out")?
        .context("opening control stream")?;
    let register = ClientControl::Register {
        protocol: PROTOCOL_VERSION,
        network_id: invite.network_id.clone(),
        network_key: invite.network_key.clone(),
        display_name: display_name.to_string(),
        requested_ip: requested_ip.map(str::to_string),
        p2p_pubkey,
        p2p_cert_der,
        roster_refresh: true,
        topology_v1,
        topology_chunked_v1: topology_v1,
        health_v1: topology_v1,
    };
    write_frame(&mut send, &register).await?;
    Ok(ClientConnection {
        endpoint,
        connection,
        send,
        recv,
    })
}

/// First-contact enrollment of an address-based hosting room.
///
/// The user supplies only an IP/domain. We connect with trust-on-first-use,
/// verify the TLS server signature, capture the self-signed certificate, and
/// return a synthetic invite whose certificate is the permanent pin. The room
/// runs `radrust-hub` in open address mode, so the zero network key is ignored.
pub async fn probe_open_room(address: &str, display_name: &str) -> Result<Invite> {
    let normalized = normalize_room_address(address)?;
    let (config, seen_cert) = tls::quic_client_config_tofu()?;
    let addrs: Vec<SocketAddr> = lookup_host(&normalized)
        .await
        .with_context(|| format!("не удалось разрешить адрес сети {normalized}"))?
        .collect();
    let remote = addrs
        .iter()
        .copied()
        .find(SocketAddr::is_ipv4)
        .ok_or_else(|| anyhow!("адрес {normalized} не разрешился в IPv4"))?;
    let mut endpoint = Endpoint::client(SocketAddr::from(([0, 0, 0, 0], 0)))
        .context("открытие локального UDP-сокета")?;
    endpoint.set_default_client_config(config);
    let connecting = endpoint
        .connect(remote, QUIC_SERVER_NAME)
        .context("запуск QUIC-подключения")?;
    let connection = timeout(DIAL_TIMEOUT, connecting)
        .await
        .context("сервер сети не ответил вовремя")?
        .map_err(|e| anyhow!("не удалось установить защищённое соединение: {e}"))?;
    let (mut send, mut recv) = timeout(DIAL_TIMEOUT, connection.open_bi())
        .await
        .context("таймаут открытия управляющего потока")?
        .context("открытие управляющего потока")?;
    write_frame(
        &mut send,
        &ClientControl::Register {
            protocol: PROTOCOL_VERSION,
            network_id: crate::util::hex_encode(&[0u8; 16]),
            network_key: crate::util::hex_encode(&[0u8; 32]),
            display_name: display_name.to_string(),
            requested_ip: None,
            p2p_pubkey: None,
            p2p_cert_der: None,
            roster_refresh: false,
            topology_v1: false,
            topology_chunked_v1: false,
            health_v1: false,
        },
    )
    .await?;
    let first = timeout(DIAL_TIMEOUT, read_frame::<_, ServerControl>(&mut recv))
        .await
        .context("сервер не ответил на регистрацию")?
        .context("сервер закрыл соединение до регистрации")?;
    let hub_name = match first {
        ServerControl::RegisterOk { hub_name, .. } => hub_name,
        ServerControl::RegisterError { code, message } => {
            if code == "unauthorized" {
                bail!(
                    "сервер {normalized} работает в закрытом режиме и требует инвайт. Для добавления по IP/домену запустите на нём radrust-hub.exe."
                );
            }
            bail!("сервер отклонил подключение [{code}]: {message}");
        }
        other => bail!("неожиданный ответ сервера при добавлении сети: {other:?}"),
    };
    let cert = seen_cert
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .context("сервер не предъявил сертификат TLS")?;
    connection.close(quinn::VarInt::from_u32(0), b"enrolled");
    let network_name = {
        let cleaned = crate::util::sanitize_name(&hub_name, 64);
        if cleaned.is_empty() {
            format!("Сеть {normalized}")
        } else {
            cleaned
        }
    };
    let synthetic = Invite {
        version: 1,
        network_name,
        network_id: crate::util::hex_encode(&[0u8; 16]),
        network_key: crate::util::hex_encode(&[0u8; 32]),
        hub_endpoint: normalized,
        hub_cert_der: URL_SAFE_NO_PAD.encode(cert),
    };
    // Validate the synthesized profile through the same strict codec used for
    // persisted invites, then return the struct for the backend to store.
    Invite::decode(&synthetic.encode()?)?;
    Ok(synthetic)
}

enum SessionEvent {
    Control(ServerControl),
    Datagram(Bytes),
    HubClosed,
    /// An authenticated direct QUIC link is ready. `dialer` is the lower-level
    /// role used to deterministically keep one link when both peers dialled.
    DirectUp {
        dialer: Ipv4Addr,
        peer_ip: Ipv4Addr,
        connection: Connection,
    },
    DirectPacket {
        from: Ipv4Addr,
        packet: Bytes,
    },
    DirectDown {
        peer_ip: Ipv4Addr,
    },
    /// Outgoing dial progress for the relay-badge tooltip. `next_retry_at_ms`
    /// is `Some` only while sleeping between failed attempts.
    P2pRetry {
        peer_ip: Ipv4Addr,
        attempts: u32,
        next_retry_at_ms: Option<u64>,
    },
    DirectPing {
        peer_ip: Ipv4Addr,
        is_reply: bool,
        nonce: u64,
    },
}

const DIRECT_PROBE_MAGIC: [u8; 2] = *b"RP";
const DIRECT_PROBE_REQUEST: u8 = 1;
const DIRECT_PROBE_REPLY: u8 = 2;

fn direct_probe_datagram(is_reply: bool, nonce: u64) -> Bytes {
    let mut bytes = Vec::with_capacity(11);
    bytes.extend_from_slice(&DIRECT_PROBE_MAGIC);
    bytes.push(if is_reply {
        DIRECT_PROBE_REPLY
    } else {
        DIRECT_PROBE_REQUEST
    });
    bytes.extend_from_slice(&nonce.to_be_bytes());
    Bytes::from(bytes)
}

fn parse_direct_probe(packet: &[u8]) -> Option<(bool, u64)> {
    if packet.len() != 11 || packet[0..2] != DIRECT_PROBE_MAGIC {
        return None;
    }
    let nonce = u64::from_be_bytes(packet[3..11].try_into().ok()?);
    match packet[2] {
        DIRECT_PROBE_REQUEST => Some((false, nonce)),
        DIRECT_PROBE_REPLY => Some((true, nonce)),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProbePurpose {
    Background,
    Diagnostic(DiagnosticKind),
}

struct PendingProbe {
    peer: Ipv4Addr,
    sent_at: Instant,
    purpose: ProbePurpose,
    route: Option<DiagnosticRoute>,
}

struct ActiveDiagnostic {
    kind: DiagnosticKind,
    started_at_ms: u64,
    next_sequence: u32,
    next_send_at: Instant,
    pending: u16,
    samples: DiagnosticSamples,
}

/// Send one payload through the same preferred path as ordinary tunnel data:
/// authenticated direct P2P first, then immediate relay fallback. The caller
/// decides whether user counters or diagnostic accounting should be updated.
fn send_routed_payload(
    direct_links: &HashMap<Ipv4Addr, Connection>,
    hub: &Connection,
    destination: Ipv4Addr,
    datagram: Bytes,
) -> Option<DiagnosticRoute> {
    let cap = direct_links
        .get(&destination)
        .and_then(Connection::max_datagram_size)
        .or_else(|| hub.max_datagram_size());
    if cap.is_some_and(|cap| datagram.len() > cap) {
        return None;
    }
    if let Some(direct) = direct_links.get(&destination) {
        if direct.send_datagram(datagram.clone()).is_ok() {
            return Some(DiagnosticRoute::Direct);
        }
    }
    hub.send_datagram(datagram)
        .ok()
        .map(|_| DiagnosticRoute::Relay)
}

fn next_diagnostic_nonce(pending: &HashMap<u64, PendingProbe>) -> u64 {
    loop {
        let nonce = rand::random::<u64>();
        if nonce != 0 && !pending.contains_key(&nonce) {
            return nonce;
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn on_probe_reply(
    nonce: u64,
    from_ip: Ipv4Addr,
    pending: &mut HashMap<u64, PendingProbe>,
    active_diagnostics: &mut HashMap<Ipv4Addr, ActiveDiagnostic>,
    last_reply: &mut HashMap<Ipv4Addr, Instant>,
    state: &ClientState,
) {
    let Some(probe) = pending.get(&nonce) else {
        return;
    };
    if probe.peer != from_ip {
        return;
    }
    let Some(probe) = pending.remove(&nonce) else {
        return;
    };
    let rtt_ms = probe
        .sent_at
        .elapsed()
        .as_millis()
        .min(u128::from(u32::MAX)) as u32;
    match probe.purpose {
        ProbePurpose::Background => {
            last_reply.insert(from_ip, Instant::now());
            let route = match probe.route {
                Some(DiagnosticRoute::Direct) => Some(TopologyRoute::Direct),
                Some(DiagnosticRoute::Relay) => Some(TopologyRoute::Relay),
                _ => None,
            };
            state
                .record_peer_latency(&from_ip.to_string(), rtt_ms, route)
                .await;
        }
        ProbePurpose::Diagnostic(kind) => {
            let Some(route) = probe.route else { return };
            let Some(active) = active_diagnostics.get_mut(&from_ip) else {
                return;
            };
            if active.kind != kind {
                return;
            }
            active.pending = active.pending.saturating_sub(1);
            active.samples.record_reply(route, rtt_ms);
            let running = active.samples.running(active.started_at_ms);
            state
                .set_peer_diagnostic(&from_ip.to_string(), Some(running))
                .await;
        }
    }
}

struct ChunkAssembly {
    transfer_id: u64,
    revision: u64,
    generated_at_ms: u64,
    total: u32,
    total_bytes: usize,
    next_index: u32,
    bytes: Vec<u8>,
}

/// Build and send one ephemeral self-report. Route comes from the actual
/// authenticated direct connection set; RTT is retained only if it was
/// measured on that same route. The hub validates targets against its roster.
async fn send_topology_report(
    send: &mut SendStream,
    state: &ClientState,
    assigned_ip: Ipv4Addr,
    direct_links: &HashMap<Ipv4Addr, Connection>,
    p2p_enabled: bool,
    seq: &mut u64,
) -> bool {
    let snapshot = state.snapshot().await;
    let neighbors: Vec<TopologyNeighbor> = snapshot
        .peers
        .iter()
        .filter_map(|peer| {
            let target = peer.ip.parse::<Ipv4Addr>().ok()?;
            if target == assigned_ip {
                return None;
            }
            let route = if direct_links.contains_key(&target) {
                TopologyRoute::Direct
            } else {
                TopologyRoute::Relay
            };
            let latency_matches_route =
                peer.latency_ms.is_some() && peer.latency_route == Some(route);
            let latency_ms = if latency_matches_route {
                peer.latency_ms
            } else {
                None
            };
            let jitter_ms = if latency_ms.is_some() {
                jitter_from_history(&peer.latency_history)
            } else {
                None
            };
            let route_outcomes: Vec<bool> = peer
                .probe_outcomes
                .iter()
                .filter(|outcome| outcome.route == Some(route))
                .map(|outcome| outcome.replied)
                .collect();
            let (loss_percent, consecutive_misses) = if route_outcomes.is_empty() {
                (None, None)
            } else {
                let total = route_outcomes.len();
                let missed = route_outcomes.iter().filter(|replied| !**replied).count();
                let tail = route_outcomes
                    .iter()
                    .rev()
                    .take_while(|replied| !**replied)
                    .count();
                (
                    Some(((missed * 100 + total / 2) / total) as u8),
                    Some(tail.min(255) as u8),
                )
            };
            Some(TopologyNeighbor {
                peer_ip: peer.ip.clone(),
                connected_at_ms: peer.connected_at_ms,
                route,
                latency_ms,
                latency_route: latency_ms.and(peer.latency_route),
                jitter_ms,
                loss_percent,
                consecutive_misses,
                p2p_attempts: Some(peer.p2p_attempts),
            })
        })
        .collect();
    *seq = seq.wrapping_add(1).max(1);
    write_frame(
        send,
        &ClientControl::TopologyReport {
            seq: *seq,
            neighbors,
            p2p_enabled: Some(p2p_enabled),
            wintun_ready: Some(snapshot.tun.ready),
        },
    )
    .await
    .is_ok()
}

enum SessionExit {
    Shutdown,
    Disconnected { reason: String, was_connected: bool },
}

async fn control_reader(mut recv: RecvStream, tx: mpsc::UnboundedSender<SessionEvent>) {
    loop {
        match read_frame::<_, ServerControl>(&mut recv).await {
            Ok(message) => {
                if tx.send(SessionEvent::Control(message)).is_err() {
                    break;
                }
            }
            Err(_) => {
                let _ = tx.send(SessionEvent::HubClosed);
                break;
            }
        }
    }
}

async fn datagram_reader(conn: Connection, tx: mpsc::UnboundedSender<SessionEvent>) {
    while let Ok(packet) = conn.read_datagram().await {
        if tx.send(SessionEvent::Datagram(packet)).is_err() {
            break;
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DirectAuth {
    vip: String,
    pubkey: String,
    nonce: String,
    signature: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DirectAuthAck {
    ok: bool,
    error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct P2pCandidate {
    addr: SocketAddr,
    pubkey: String,
    cert_der: Vec<u8>,
}

fn direct_auth_payload(vip: &str, peer_vip: &str, nonce: &str) -> Vec<u8> {
    format!("radrust-p2p-auth-v1|{vip}|{peer_vip}|{nonce}").into_bytes()
}

fn generate_p2p_signing_key() -> SigningKey {
    use rand::RngCore;
    let mut seed = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut seed);
    SigningKey::from_bytes(&seed)
}

fn p2p_candidate_from_peer(
    peer: &crate::protocol::PeerInfo,
    own_ip: Ipv4Addr,
) -> Option<(Ipv4Addr, P2pCandidate)> {
    let ip: Ipv4Addr = peer.ip.parse().ok()?;
    if ip == own_ip {
        return None;
    }
    let addr: SocketAddr = peer.p2p_addr.as_deref()?.parse().ok()?;
    let pubkey = peer.p2p_pubkey.clone()?;
    if pubkey.len() != 64 {
        return None;
    }
    let cert_der = URL_SAFE_NO_PAD.decode(peer.p2p_cert_der.as_deref()?).ok()?;
    Some((
        ip,
        P2pCandidate {
            addr,
            pubkey,
            cert_der,
        },
    ))
}

/// One outgoing direct attempt. TLS is pinned to the exact ephemeral
/// certificate the peer published through the trusted room hub.
async fn direct_dial_once(
    endpoint: &Endpoint,
    candidate: &P2pCandidate,
    own_ip: Ipv4Addr,
    target_ip: Ipv4Addr,
    own_key: &SigningKey,
) -> Result<Connection> {
    let config = tls::quic_client_config(&candidate.cert_der)?;
    let connecting = endpoint
        .connect_with(config, candidate.addr, QUIC_SERVER_NAME)
        .context("starting direct QUIC connection")?;
    let connection = timeout(Duration::from_secs(3), connecting)
        .await
        .context("direct QUIC handshake timed out")?
        .map_err(|e| anyhow!("direct QUIC handshake failed: {e}"))?;
    let (mut send, mut recv) = timeout(Duration::from_secs(3), connection.open_bi())
        .await
        .context("opening direct auth stream timed out")?
        .context("opening direct auth stream")?;
    let nonce = crate::util::hex_encode(&crate::util::random_bytes::<16>());
    let vip = own_ip.to_string();
    let target = target_ip.to_string();
    let payload = direct_auth_payload(&vip, &target, &nonce);
    let signature = own_key.sign(&payload);
    write_frame(
        &mut send,
        &DirectAuth {
            vip,
            pubkey: crate::util::hex_encode(own_key.verifying_key().as_bytes()),
            nonce,
            signature: crate::util::hex_encode(&signature.to_bytes()),
        },
    )
    .await?;
    let ack: DirectAuthAck = timeout(Duration::from_secs(3), read_frame(&mut recv))
        .await
        .context("direct peer did not confirm authentication")??;
    if !ack.ok {
        connection.close(quinn::VarInt::from_u32(1), b"p2p auth rejected");
        bail!(
            "direct peer rejected authentication: {}",
            ack.error.unwrap_or_default()
        );
    }
    Ok(connection)
}

async fn direct_dial_loop(
    endpoint: Endpoint,
    own_ip: Ipv4Addr,
    target_ip: Ipv4Addr,
    own_key: Arc<SigningKey>,
    candidate: P2pCandidate,
    permits: Arc<Semaphore>,
    tx: mpsc::UnboundedSender<SessionEvent>,
) {
    let mut attempts: u32 = 0;
    loop {
        let Ok(permit) = permits.clone().acquire_owned().await else {
            return;
        };
        attempts = attempts.saturating_add(1);
        let _ = tx.send(SessionEvent::P2pRetry {
            peer_ip: target_ip,
            attempts,
            next_retry_at_ms: None,
        });
        // Debug-only verification hook: simulate an unreachable direct path so
        // relay fallback/backoff can be observed on one machine. Never present
        // in release builds.
        #[cfg(debug_assertions)]
        if std::env::var_os("RADRUST_DEBUG_P2P_FORCE_RELAY").is_some() {
            drop(permit);
            let delay = p2p_retry_delay(attempts, rand::random::<f64>());
            let next_retry_at_ms = crate::util::now_ms().saturating_add(delay.as_millis() as u64);
            let _ = tx.send(SessionEvent::P2pRetry {
                peer_ip: target_ip,
                attempts,
                next_retry_at_ms: Some(next_retry_at_ms),
            });
            tokio::time::sleep(delay).await;
            continue;
        }
        match timeout(
            P2P_ATTEMPT_TIMEOUT,
            direct_dial_once(&endpoint, &candidate, own_ip, target_ip, &own_key),
        )
        .await
        {
            Ok(Ok(connection)) => {
                drop(permit);
                let accepted = tx
                    .send(SessionEvent::DirectUp {
                        dialer: own_ip,
                        peer_ip: target_ip,
                        connection: connection.clone(),
                    })
                    .is_ok();
                if !accepted {
                    connection.close(quinn::VarInt::from_u32(0), b"session ended");
                }
                return;
            }
            _ => {
                drop(permit);
                // Relay remains active while we keep trying UDP hole punching
                // with quick retries at first and exponential maintenance
                // probes later. Small jitter avoids a synchronized storm.
                let delay = p2p_retry_delay(attempts, rand::random::<f64>());
                let next_retry_at_ms =
                    crate::util::now_ms().saturating_add(delay.as_millis() as u64);
                let _ = tx.send(SessionEvent::P2pRetry {
                    peer_ip: target_ip,
                    attempts,
                    next_retry_at_ms: Some(next_retry_at_ms),
                });
                if std::env::var_os("RADRUST_DEBUG").is_some()
                    && (attempts == P2P_FAST_RETRIES || delay >= Duration::from_secs(60))
                {
                    eprintln!(
                        "[p2p] retry backoff peer={target_ip} attempt={attempts} next_in={:.1}s",
                        delay.as_secs_f64()
                    );
                }
                tokio::time::sleep(delay).await;
            }
        }
    }
}

async fn direct_accept_loop(
    endpoint: Endpoint,
    own_ip: Ipv4Addr,
    candidates: Arc<Mutex<HashMap<Ipv4Addr, P2pCandidate>>>,
    tx: mpsc::UnboundedSender<SessionEvent>,
) {
    while let Some(incoming) = endpoint.accept().await {
        let candidates = candidates.clone();
        let tx = tx.clone();
        tokio::spawn(async move {
            let connection = match timeout(Duration::from_secs(4), incoming).await {
                Ok(Ok(connection)) => connection,
                _ => return,
            };
            let result: Result<()> = async {
                let (mut send, mut recv) = timeout(Duration::from_secs(4), connection.accept_bi())
                    .await
                    .context("direct auth stream timeout")?
                    .context("accepting direct auth stream")?;
                let auth: DirectAuth = timeout(Duration::from_secs(4), read_frame(&mut recv))
                    .await
                    .context("direct auth frame timeout")??;
                let peer_ip: Ipv4Addr = auth.vip.parse().context("invalid peer virtual IP")?;
                let expected_pubkey = candidates
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&peer_ip)
                    .map(|candidate| candidate.pubkey.clone())
                    .with_context(|| format!("unexpected direct peer {peer_ip}"))?;
                if expected_pubkey != auth.pubkey {
                    bail!("direct peer key does not match the roster");
                }
                let key_bytes: [u8; 32] = crate::util::hex_decode(&auth.pubkey)
                    .map_err(|e| anyhow!("invalid peer public key: {e}"))?
                    .try_into()
                    .map_err(|_| anyhow!("invalid peer public key length"))?;
                let verifying = VerifyingKey::from_bytes(&key_bytes)
                    .map_err(|e| anyhow!("invalid peer public key: {e}"))?;
                let sig_bytes: [u8; 64] = crate::util::hex_decode(&auth.signature)
                    .map_err(|e| anyhow!("invalid peer signature: {e}"))?
                    .try_into()
                    .map_err(|_| anyhow!("invalid peer signature length"))?;
                let signature = Signature::from_bytes(&sig_bytes);
                let own = own_ip.to_string();
                verifying
                    .verify(
                        &direct_auth_payload(&auth.vip, &own, &auth.nonce),
                        &signature,
                    )
                    .map_err(|_| anyhow!("direct peer signature verification failed"))?;
                write_frame(
                    &mut send,
                    &DirectAuthAck {
                        ok: true,
                        error: None,
                    },
                )
                .await?;
                let _ = tx.send(SessionEvent::DirectUp {
                    dialer: peer_ip,
                    peer_ip,
                    connection: connection.clone(),
                });
                Ok(())
            }
            .await;
            if let Err(err) = result {
                connection.close(quinn::VarInt::from_u32(1), b"p2p auth failed");
                eprintln!("[p2p] rejected incoming direct peer: {err:#}");
            }
        });
    }
}

async fn direct_datagram_reader(
    peer_ip: Ipv4Addr,
    connection: Connection,
    tx: mpsc::UnboundedSender<SessionEvent>,
) {
    loop {
        match connection.read_datagram().await {
            Ok(packet) => {
                if let Some((is_reply, nonce)) = parse_direct_probe(&packet) {
                    if tx
                        .send(SessionEvent::DirectPing {
                            peer_ip,
                            is_reply,
                            nonce,
                        })
                        .is_err()
                    {
                        break;
                    }
                    continue;
                }
                if tx
                    .send(SessionEvent::DirectPacket {
                        from: peer_ip,
                        packet,
                    })
                    .is_err()
                {
                    break;
                }
            }
            Err(_) => {
                let _ = tx.send(SessionEvent::DirectDown { peer_ip });
                break;
            }
        }
    }
}

// The dependencies are long-lived session resources; passing them explicitly
// keeps ownership and task lifetimes obvious at the small number of call sites.
#[allow(clippy::too_many_arguments)]
fn spawn_dial_task(
    endpoint: &Endpoint,
    own_ip: Ipv4Addr,
    target_ip: Ipv4Addr,
    own_key: &Arc<SigningKey>,
    candidate: &P2pCandidate,
    permits: &Arc<Semaphore>,
    tx: &mpsc::UnboundedSender<SessionEvent>,
    dial_tasks: &mut HashMap<Ipv4Addr, tokio::task::JoinHandle<()>>,
) {
    if dial_tasks
        .get(&target_ip)
        .is_some_and(|task| !task.is_finished())
    {
        return;
    }
    if let Some(old) = dial_tasks.remove(&target_ip) {
        old.abort();
    }
    let task = tokio::spawn(direct_dial_loop(
        endpoint.clone(),
        own_ip,
        target_ip,
        own_key.clone(),
        candidate.clone(),
        permits.clone(),
        tx.clone(),
    ));
    dial_tasks.insert(target_ip, task);
}

async fn run_session(
    invite: &Invite,
    profile: &ClientProfile,
    state: &ClientState,
    cmd_rx: &mut mpsc::UnboundedReceiver<ClientCommand>,
) -> Result<SessionExit> {
    let p2p_enabled = std::env::var("RADRUST_P2P")
        .map(|v| v != "off")
        .unwrap_or(true);
    // Debug-only fault injection for exercising the diagnostic timeout path.
    #[cfg(debug_assertions)]
    let mute_echo_replies = std::env::var_os("RADRUST_DEBUG_DIAG_MUTE").is_some();
    #[cfg(not(debug_assertions))]
    let mute_echo_replies = false;
    // Ephemeral direct-link identity: Ed25519 proves room membership to the
    // responder, self-signed TLS certificate authenticates the responder to us.
    let direct_identity = tls::TlsIdentity::generate().context("generating P2P TLS identity")?;
    let direct_key = Arc::new(generate_p2p_signing_key());
    let offered_pubkey =
        p2p_enabled.then(|| crate::util::hex_encode(direct_key.verifying_key().as_bytes()));
    let offered_cert = p2p_enabled.then(|| URL_SAFE_NO_PAD.encode(&direct_identity.cert_der));
    let mut link = match dial_with_p2p(
        invite,
        &profile.display_name,
        profile.last_ip.as_deref().filter(|s| !s.is_empty()),
        offered_pubkey,
        offered_cert,
        true,
    )
    .await
    {
        Ok(link) => link,
        Err(err) => {
            return Ok(SessionExit::Disconnected {
                reason: format!("{err:#}"),
                was_connected: false,
            })
        }
    };

    let first = match timeout(DIAL_TIMEOUT, link.next_control()).await {
        Ok(Ok(message)) => message,
        Ok(Err(err)) => {
            return Ok(SessionExit::Disconnected {
                reason: format!("hub closed the control stream before registration: {err:#}"),
                was_connected: false,
            })
        }
        Err(_) => {
            return Ok(SessionExit::Disconnected {
                reason: "hub did not answer registration in time".into(),
                was_connected: false,
            })
        }
    };
    let (
        assigned_text,
        prefix_len,
        mtu,
        hub_name,
        topology_negotiated,
        health_negotiated,
        chunked_negotiated,
    ) = match first {
        ServerControl::RegisterOk {
            assigned_ip,
            prefix_len,
            mtu,
            hub_name,
            topology_v1,
            health_v1,
            topology_chunked_v1,
            ..
        } => (
            assigned_ip,
            prefix_len,
            mtu,
            hub_name,
            topology_v1,
            health_v1,
            topology_chunked_v1 && topology_v1,
        ),
        ServerControl::RegisterError { code, message } => {
            return Err(anyhow!(
                "hub rejected registration [{code}]: {message}. Проверьте инвайт и его срок действия."
            ));
        }
        _ => {
            return Ok(SessionExit::Disconnected {
                reason: "hub sent an unexpected first control frame".into(),
                was_connected: false,
            })
        }
    };
    let assigned_ip: Ipv4Addr = assigned_text.parse().with_context(|| {
        format!("hub returned an invalid virtual IPv4 address: {assigned_text}")
    })?;
    if !(8..=30).contains(&prefix_len) || !(576..=9000).contains(&mtu) {
        return Err(anyhow!(
            "hub returned an unusable tunnel configuration: /{prefix_len}, MTU {mtu}"
        ));
    }
    if prefix_len != 16 || !crate::protocol::is_usable_host_ip(assigned_ip, SUBNET_BASE, 16) {
        return Err(anyhow!(
            "hub assigned {assigned_ip}, which is outside this client's supported 10.66.0.0/16 virtual LAN"
        ));
    }
    let hub_name = hub_name.trim().to_string();

    // Remember the last address so a reconnect asks the hub for the same IP.
    if let Ok(mut saved) = load_profile(state.state_dir()) {
        if saved.last_ip.as_deref() != Some(assigned_ip.to_string().as_str()) {
            saved.last_ip = Some(assigned_ip.to_string());
            let _ = save_profile(state.state_dir(), &saved);
        }
    }

    let (packets_tx, mut packets_rx) = mpsc::channel::<Vec<u8>>(PACKET_QUEUE);
    let mut tun: Option<TunDevice> = None;
    if !profile.no_tun {
        let setup = tokio::task::spawn_blocking(move || {
            TunDevice::create(assigned_ip, prefix_len, mtu.min(2000), packets_tx)
        })
        .await
        .map_err(|join| anyhow!("TUN setup task failed: {join}"));
        match setup {
            Ok(Ok(device)) => {
                let adapter_name = device.adapter_name().to_string();
                state.mutate(|s| s.tun.adapter_name = adapter_name).await;
                tun = Some(device);
            }
            Ok(Err(err)) => {
                let message = format!("{err:#}");
                state
                    .mutate(|s| {
                        s.state = "error".into();
                        s.tun.error = Some(message.clone());
                        s.last_error = Some(message);
                    })
                    .await;
                return Err(err.context("creating virtual TUN adapter"));
            }
            Err(err) => {
                let message = format!("{err:#}");
                state
                    .mutate(|s| {
                        s.state = "error".into();
                        s.tun.error = Some(message.clone());
                        s.last_error = Some(message);
                    })
                    .await;
                return Err(err);
            }
        }
    } else {
        drop(packets_tx);
    }
    let tun_ready = tun.is_some();
    state
        .mark_connected(&assigned_text, prefix_len, mtu, &hub_name, tun_ready)
        .await;
    state.set_topology_supported(topology_negotiated).await;
    state.set_health_supported(health_negotiated).await;
    state.set_topology_transfer_error(None).await;
    state.set_topology(None).await;
    if tun_ready {
        let adapter_name = tun
            .as_ref()
            .map(|device| device.adapter_name().to_string())
            .unwrap_or_else(|| ADAPTER_NAME.to_string());
        eprintln!(
            "[client] connected as {} ({assigned_ip}/{prefix_len}) - adapter {adapter_name}, MTU {mtu}",
            profile.display_name
        );
    } else {
        eprintln!(
            "[client] connected as {} ({assigned_ip}/{prefix_len}) in --no-tun control-only mode",
            profile.display_name
        );
    }

    let ClientConnection {
        endpoint: direct_endpoint,
        connection,
        mut send,
        recv,
    } = link;
    let (event_tx, mut event_rx) = mpsc::unbounded_channel();
    let ctrl_task = tokio::spawn(control_reader(recv, event_tx.clone()));
    let dgram_task = tokio::spawn(datagram_reader(connection.clone(), event_tx.clone()));
    let candidates: Arc<Mutex<HashMap<Ipv4Addr, P2pCandidate>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let mut direct_links: HashMap<Ipv4Addr, Connection> = HashMap::new();
    let mut direct_readers: HashMap<Ipv4Addr, tokio::task::JoinHandle<()>> = HashMap::new();
    let mut dial_tasks: HashMap<Ipv4Addr, tokio::task::JoinHandle<()>> = HashMap::new();
    let p2p_permits = Arc::new(Semaphore::new(P2P_MAX_CONCURRENT_DIALS));
    let mut probe_pending: HashMap<u64, PendingProbe> = HashMap::new();
    let mut probe_last_reply: HashMap<Ipv4Addr, Instant> = HashMap::new();
    let mut active_diagnostics: HashMap<Ipv4Addr, ActiveDiagnostic> = HashMap::new();
    let mut echo_limiter = EchoRateLimiter::new();
    let mut next_probe_nonce: u64 = 1;
    let mut probe_tick = tokio::time::interval(Duration::from_millis(900));
    probe_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut diagnostic_tick = tokio::time::interval(Duration::from_millis(25));
    diagnostic_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut topology_reporting = false;
    let mut topology_seq = 0u64;
    let mut topology_chunks: Option<ChunkAssembly> = None;
    let mut topology_tick =
        tokio::time::interval(Duration::from_millis(TOPOLOGY_REPORT_INTERVAL_MS));
    topology_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    topology_tick.tick().await;
    if topology_negotiated && state.topology_watch_requested() {
        let _ = write_frame(&mut send, &ClientControl::TopologyWatch { enabled: true }).await;
    }
    let accept_task = if p2p_enabled {
        direct_endpoint.set_server_config(Some(tls::quic_server_config(&direct_identity)?));
        Some(tokio::spawn(direct_accept_loop(
            direct_endpoint.clone(),
            assigned_ip,
            candidates.clone(),
            event_tx.clone(),
        )))
    } else {
        None
    };
    let exit = loop {
        tokio::select! {
            maybe_event = event_rx.recv() => {
                match maybe_event {
                    Some(SessionEvent::Control(message)) => match message {
                        ServerControl::PeerList { peers } => {
                            let mut fresh = HashMap::new();
                            for peer in &peers {
                                if let Some((ip, candidate)) = p2p_candidate_from_peer(peer, assigned_ip) {
                                    fresh.insert(ip, candidate);
                                }
                            }
                            let previous = {
                                let mut guard = candidates.lock().unwrap_or_else(|e| e.into_inner());
                                std::mem::replace(&mut *guard, fresh.clone())
                            };
                            if p2p_enabled {
                                // A changed observed address/key/certificate starts
                                // a fresh fast phase; an unchanged periodic
                                // roster refresh leaves the backoff task alone.
                                for (ip, candidate) in &fresh {
                                    if previous.get(ip) != Some(candidate) {
                                        if let Some(task) = dial_tasks.remove(ip) {
                                            task.abort();
                                        }
                                        state.clear_peer_p2p_retry(&ip.to_string()).await;
                                    }
                                }
                                for ip in previous.keys() {
                                    if !fresh.contains_key(ip) {
                                        if let Some(task) = dial_tasks.remove(ip) {
                                            task.abort();
                                        }
                                    }
                                }
                                for (ip, candidate) in &fresh {
                                    if !direct_links.contains_key(ip) {
                                        spawn_dial_task(&direct_endpoint, assigned_ip, *ip, &direct_key, candidate, &p2p_permits, &event_tx, &mut dial_tasks);
                                    }
                                }
                            }
                            state.set_peers(peers).await;
                        }
                        ServerControl::PeerJoined { peer } => {
                            let candidate = p2p_candidate_from_peer(&peer, assigned_ip);
                            if let Some((ip, candidate)) = candidate {
                                let previous = candidates.lock().unwrap_or_else(|e| e.into_inner()).insert(ip, candidate.clone());
                                if p2p_enabled {
                                    if previous.as_ref() != Some(&candidate) {
                                        if let Some(task) = dial_tasks.remove(&ip) {
                                            task.abort();
                                        }
                                        state.clear_peer_p2p_retry(&ip.to_string()).await;
                                    }
                                    if !direct_links.contains_key(&ip) {
                                        spawn_dial_task(&direct_endpoint, assigned_ip, ip, &direct_key, &candidate, &p2p_permits, &event_tx, &mut dial_tasks);
                                    }
                                }
                            }
                            state.upsert_peer(peer).await;
                        }
                        ServerControl::PeerLeft { ip, .. } => {
                            if let Ok(peer_ip) = ip.parse::<Ipv4Addr>() {
                                candidates.lock().unwrap_or_else(|e| e.into_inner()).remove(&peer_ip);
                                active_diagnostics.remove(&peer_ip);
                                probe_pending.retain(|_, probe| probe.peer != peer_ip);
                                echo_limiter.forget(peer_ip);
                                if let Some(task) = dial_tasks.remove(&peer_ip) {
                                    task.abort();
                                }
                                if let Some(task) = direct_readers.remove(&peer_ip) {
                                    task.abort();
                                }
                                if let Some(connection) = direct_links.remove(&peer_ip) {
                                    connection.close(quinn::VarInt::from_u32(0), b"peer left");
                                }
                            }
                            state.remove_peer(&ip).await;
                        }
                        ServerControl::Ping { from_ip, nonce } => {
                            // Hub-relayed probe: answer on the same control path.
                            // Direct links use a separate datagram marker below.
                            if let Err(err) = write_frame(
                                &mut send,
                                &ClientControl::PingReply {
                                    to_ip: from_ip,
                                    nonce,
                                },
                            )
                            .await
                            {
                                break SessionExit::Disconnected {
                                    reason: format!("control stream write failed: {err:#}"),
                                    was_connected: true,
                                };
                            }
                        }
                        ServerControl::PingReply { from_ip, nonce } => {
                            if let Ok(peer_ip) = from_ip.parse::<Ipv4Addr>() {
                                on_probe_reply(
                                    nonce,
                                    peer_ip,
                                    &mut probe_pending,
                                    &mut active_diagnostics,
                                    &mut probe_last_reply,
                                    state,
                                )
                                .await;
                            }
                        }
                        ServerControl::TopologyWatch { enabled } => {
                            if topology_negotiated {
                                topology_reporting = enabled;
                                if enabled {
                                    let _ = send_topology_report(
                                        &mut send,
                                        state,
                                        assigned_ip,
                                        &direct_links,
                                        p2p_enabled,
                                        &mut topology_seq,
                                    )
                                    .await;
                                } else if !state.topology_watch_requested() {
                                    state.set_topology(None).await;
                                }
                            }
                        }
                        ServerControl::TopologySnapshotChunk { transfer_id, revision, generated_at_ms, index, total, total_bytes, data } => {
                            if topology_negotiated && state.topology_watch_requested() {
                                let total_bytes = total_bytes as usize;
                                let valid_shape = chunked_negotiated && total > 0 && total <= 1024 && total_bytes > 0 && total_bytes <= 16 * 1024 * 1024 && (total as usize) * (32 * 1024) >= total_bytes;
                                let mut reset = !valid_shape;
                                let mut error = None;
                                if valid_shape {
                                    if index == 0 {
                                        topology_chunks = Some(ChunkAssembly { transfer_id, revision, generated_at_ms, total, total_bytes, next_index: 0, bytes: Vec::with_capacity(total_bytes) });
                                    }
                                    if topology_chunks.is_none() { reset = true; error = Some("Получен фрагмент без начала снимка".to_string()); }
                                    if let Some(assembly) = topology_chunks.as_mut() {
                                        if !reset && (assembly.transfer_id != transfer_id || assembly.revision != revision || assembly.total != total || assembly.total_bytes != total_bytes || assembly.next_index != index) {
                                            reset = true; error = Some("Передача снимка нарушена: неожиданный порядок фрагментов".to_string());
                                        }
                                        if !reset {
                                            match BASE64_STANDARD.decode(data.as_bytes()) {
                                                Ok(decoded) if decoded.len() <= 32 * 1024 && assembly.bytes.len().saturating_add(decoded.len()) <= assembly.total_bytes => {
                                                    assembly.bytes.extend_from_slice(&decoded);
                                                    assembly.next_index += 1;
                                                    if assembly.next_index == assembly.total {
                                                        if assembly.bytes.len() != assembly.total_bytes {
                                                            error = Some("Передача снимка оборвана: неверная длина".to_string());
                                                        } else {
                                                            match serde_json::from_slice::<crate::topology::TopologySnapshot>(&assembly.bytes) {
                                                                Ok(snapshot) if snapshot.revision == assembly.revision && snapshot.generated_at_ms == assembly.generated_at_ms => state.set_topology(Some(snapshot)).await,
                                                                _ => error = Some("Не удалось декодировать переданный снимок топологии".to_string()),
                                                            }
                                                        }
                                                        topology_chunks = None;
                                                    }
                                                }
                                                _ => { reset = true; error = Some("Повреждён фрагмент снимка топологии".to_string()); }
                                            }
                                        }
                                    }
                                } else { error = Some("Хаб предложил неподдерживаемый формат снимка топологии".to_string()); }
                                if reset { topology_chunks = None; }
                                if let Some(message) = error {
                                    let _ = reset;
                                    topology_chunks = None;
                                    state.set_topology(None).await;
                                    state.set_topology_transfer_error(Some(message)).await;
                                }
                            }
                        }
                        ServerControl::TopologyTransferError { message } => {
                            if topology_negotiated && state.topology_watch_requested() {
                                topology_chunks = None;
                                state.set_topology(None).await;
                                state.set_topology_transfer_error(Some(message)).await;
                            }
                        }
                        ServerControl::TopologySnapshot { snapshot } => {
                            if topology_negotiated && state.topology_watch_requested() {
                                state.set_topology(Some(snapshot)).await;
                            }
                        }
                        ServerControl::PortCheckRequest { from_ip, request_id, port } => {
                            if health_negotiated && port != 0 {
                                let listener = inspect_tcp_listener(port, assigned_ip);
                                let _ = write_frame(&mut send, &ClientControl::PortCheckReply { to_ip: from_ip, request_id, listener }).await;
                            }
                        }
                        ServerControl::PortCheckReply { from_ip, request_id, listener } => {
                            if health_negotiated {
                                state.record_port_check_result(from_ip, request_id, listener).await;
                            }
                        }
                        ServerControl::RegisterOk { .. } | ServerControl::RegisterError { .. } => {}
                    },
                    Some(SessionEvent::Datagram(packet)) => {
                        // Only deliver valid IPv4 addressed to our virtual NIC.
                        if let Ok(source) = validate_incoming_packet(
                            &packet,
                            assigned_ip,
                            SUBNET_BASE,
                            prefix_len,
                        ) {
                            let echo = parse_echo_packet(&packet, source, assigned_ip)
                                .filter(|echo| echo.kind == DiagnosticKind::Forwarding);
                            if let Some(echo) = echo {
                                if echo.is_reply {
                                    on_probe_reply(
                                        echo.token,
                                        source,
                                        &mut probe_pending,
                                        &mut active_diagnostics,
                                        &mut probe_last_reply,
                                        state,
                                    )
                                    .await;
                                } else if !mute_echo_replies
                                    && echo_limiter.allow(source, std::time::Instant::now())
                                {
                                    let reply = build_echo_packet(
                                        assigned_ip,
                                        source,
                                        DiagnosticKind::Forwarding,
                                        true,
                                        echo.token,
                                        echo.sequence,
                                    );
                                    let _ = send_routed_payload(
                                        &direct_links,
                                        &connection,
                                        source,
                                        Bytes::from(reply),
                                    );
                                }
                            } else {
                                match tun.as_ref() {
                                    Some(device) => match device.send(&packet) {
                                        Ok(()) => state.record_rx(packet.len()).await,
                                        Err(_) => state.record_drop().await,
                                    },
                                    None => state.record_drop().await,
                                }
                            }
                        } else {
                            state.record_drop().await;
                        }
                    }
                    Some(SessionEvent::DirectUp { dialer, peer_ip, connection: direct }) => {
                        // Both sides may dial simultaneously for NAT hole punching.
                        // Deterministically prefer the link initiated by the lower IP;
                        // fall back to any working link if only the other direction succeeds.
                        let prefer_new = if assigned_ip < peer_ip { dialer == assigned_ip } else { dialer == peer_ip };
                        if prefer_new || !direct_links.contains_key(&peer_ip) {
                            if let Some(old) = direct_links.remove(&peer_ip) {
                                old.close(quinn::VarInt::from_u32(0), b"replaced by preferred p2p link");
                            }
                            if let Some(task) = direct_readers.remove(&peer_ip) {
                                task.abort();
                            }
                            direct_links.insert(peer_ip, direct.clone());
                            let reader = tokio::spawn(direct_datagram_reader(peer_ip, direct, event_tx.clone()));
                            direct_readers.insert(peer_ip, reader);
                            state.set_peer_mode(&peer_ip.to_string(), "direct").await;
                            if topology_reporting {
                                let _ = send_topology_report(&mut send, state, assigned_ip, &direct_links, p2p_enabled, &mut topology_seq).await;
                            }
                            if prefer_new {
                                if let Some(task) = dial_tasks.remove(&peer_ip) {
                                    task.abort();
                                }
                            }
                            eprintln!("[p2p] direct link ready with {peer_ip} (dialer {dialer}, own {assigned_ip})");
                        } else {
                            direct.close(quinn::VarInt::from_u32(0), b"duplicate p2p link");
                        }
                    }
                    Some(SessionEvent::DirectPacket { from, packet }) => {
                        let valid = validate_incoming_packet(&packet, assigned_ip, SUBNET_BASE, prefix_len)
                            .is_ok_and(|source| source == from);
                        if valid {
                            let echo = parse_echo_packet(&packet, from, assigned_ip)
                                .filter(|echo| echo.kind == DiagnosticKind::Forwarding);
                            if let Some(echo) = echo {
                                if echo.is_reply {
                                    on_probe_reply(
                                        echo.token,
                                        from,
                                        &mut probe_pending,
                                        &mut active_diagnostics,
                                        &mut probe_last_reply,
                                        state,
                                    )
                                    .await;
                                } else if !mute_echo_replies
                                    && echo_limiter.allow(from, std::time::Instant::now())
                                {
                                    let reply = build_echo_packet(
                                        assigned_ip,
                                        from,
                                        DiagnosticKind::Forwarding,
                                        true,
                                        echo.token,
                                        echo.sequence,
                                    );
                                    let _ = send_routed_payload(
                                        &direct_links,
                                        &connection,
                                        from,
                                        Bytes::from(reply),
                                    );
                                }
                            } else {
                                match tun.as_ref() {
                                    Some(device) => match device.send(&packet) {
                                        Ok(()) => state.record_rx(packet.len()).await,
                                        Err(_) => state.record_drop().await,
                                    },
                                    None => state.record_drop().await,
                                }
                            }
                        } else {
                            state.record_drop().await;
                        }
                    }
                    Some(SessionEvent::DirectDown { peer_ip }) => {
                        if direct_links.remove(&peer_ip).is_some() {
                            if let Some(task) = direct_readers.remove(&peer_ip) {
                                task.abort();
                            }
                            state.set_peer_mode(&peer_ip.to_string(), "relay").await;
                            if topology_reporting {
                                let _ = send_topology_report(&mut send, state, assigned_ip, &direct_links, p2p_enabled, &mut topology_seq).await;
                            }
                            state.clear_peer_p2p_retry(&peer_ip.to_string()).await;
                            eprintln!("[p2p] direct link with {peer_ip} lost; falling back to relay");
                            if p2p_enabled {
                                let candidate = candidates.lock().unwrap_or_else(|e| e.into_inner()).get(&peer_ip).cloned();
                                if let Some(candidate) = candidate {
                                    spawn_dial_task(&direct_endpoint, assigned_ip, peer_ip, &direct_key, &candidate, &p2p_permits, &event_tx, &mut dial_tasks);
                                }
                            }
                        }
                    }
                    Some(SessionEvent::P2pRetry {
                        peer_ip,
                        attempts,
                        next_retry_at_ms,
                    }) => {
                        // A non-preferred temporary direct link may coexist
                        // with our own still-running faster dial; never show
                        // retry state for a peer that already has direct.
                        if !direct_links.contains_key(&peer_ip) {
                            state
                                .set_peer_p2p_retry(&peer_ip.to_string(), attempts, next_retry_at_ms)
                                .await;
                        }
                    }
                    Some(SessionEvent::DirectPing { peer_ip, is_reply, nonce }) => {
                        if !is_reply {
                            // Answer an incoming direct P2P latency probe on the
                            // same authenticated link, not through the hub.
                            if let Some(direct) = direct_links.get(&peer_ip) {
                                let _ = direct.send_datagram(direct_probe_datagram(true, nonce));
                            }
                        } else {
                            on_probe_reply(
                                nonce,
                                peer_ip,
                                &mut probe_pending,
                                &mut active_diagnostics,
                                &mut probe_last_reply,
                                state,
                            )
                            .await;
                        }
                    }
                    Some(SessionEvent::HubClosed) | None => break SessionExit::Disconnected {
                        reason: "connection to the hub was closed".into(),
                        was_connected: true,
                    },
                }
            }
            maybe_packet = packets_rx.recv(), if tun.is_some() => {
                match maybe_packet {
                    Some(packet) => {
                        let len = packet.len();
                        match validate_forwarded_packet(&packet, assigned_ip, SUBNET_BASE, prefix_len) {
                            Err(_) => state.record_drop().await,
                            Ok(destination) => {
                                let datagram = Bytes::from(packet);
                                match send_routed_payload(
                                    &direct_links,
                                    &connection,
                                    destination,
                                    datagram,
                                ) {
                                    Some(DiagnosticRoute::Direct) => state.record_tx(len).await,
                                    Some(DiagnosticRoute::Relay) => {
                                        // No direct link yet, or it failed just now:
                                        // the same packet went through the hub.
                                        state
                                            .set_peer_mode(&destination.to_string(), "relay")
                                            .await;
                                        state.record_tx(len).await;
                                    }
                                    _ => state.record_drop().await,
                                }
                            }
                        }
                    }
                    None => {
                        // The adapter reader stopped on its own. Keep the
                        // control connection alive for roster/latency, but stop IP I/O.
                        state.mutate(|s| s.tun.ready = false).await;
                        tun = None;
                    }
                }
            }
            _ = probe_tick.tick() => {
                let now = Instant::now();
                let missed: Vec<(Ipv4Addr, Option<TopologyRoute>)> = probe_pending
                    .iter()
                    .filter(|(_, probe)| probe.purpose == ProbePurpose::Background && now.saturating_duration_since(probe.sent_at) >= Duration::from_secs(4))
                    .map(|(_, probe)| {
                        let route = match probe.route {
                            Some(DiagnosticRoute::Direct) => Some(TopologyRoute::Direct),
                            Some(DiagnosticRoute::Relay) => Some(TopologyRoute::Relay),
                            _ => None,
                        };
                        (probe.peer, route)
                    })
                    .collect();
                probe_pending.retain(|_, probe| {
                    matches!(probe.purpose, ProbePurpose::Diagnostic(_))
                        || now.saturating_duration_since(probe.sent_at) < Duration::from_secs(4)
                });
                for (ip, route) in missed {
                    if let Some(route) = route {
                        state.record_peer_probe_miss(&ip.to_string(), route).await;
                    }
                }
                let stale: Vec<Ipv4Addr> = probe_last_reply
                    .iter()
                    .filter(|(_, last)| now.duration_since(**last) > Duration::from_secs(5))
                    .map(|(ip, _)| *ip)
                    .collect();
                for ip in stale {
                    probe_last_reply.remove(&ip);
                    state.clear_peer_latency(&ip.to_string()).await;
                }
                let peers = state.snapshot().await.peers;
                for peer in peers {
                    let Ok(ip) = peer.ip.parse::<Ipv4Addr>() else { continue };
                    let nonce = next_probe_nonce;
                    next_probe_nonce = next_probe_nonce.wrapping_add(1).max(1);
                    let sent_at = Instant::now();
                    if let Some(direct) = direct_links.get(&ip) {
                        // Direct path probe travels as a marked QUIC datagram
                        // over the authenticated P2P link and never reaches hub.
                        if direct.send_datagram(direct_probe_datagram(false, nonce)).is_ok() {
                            probe_pending.insert(nonce, PendingProbe {
                                peer: ip,
                                sent_at,
                                purpose: ProbePurpose::Background,
                                route: Some(DiagnosticRoute::Direct),
                            });
                            continue;
                        }
                    }
                    // Relay path probe (or direct send just failed): full
                    // client -> hub -> peer -> hub -> client RTT.
                    if write_frame(&mut send, &ClientControl::Ping { to_ip: peer.ip.clone(), nonce }).await.is_ok() {
                        probe_pending.insert(nonce, PendingProbe {
                            peer: ip,
                            sent_at,
                            purpose: ProbePurpose::Background,
                            route: Some(DiagnosticRoute::Relay),
                        });
                    }
                }
            }
            _ = diagnostic_tick.tick(), if !active_diagnostics.is_empty() => {
                let now = Instant::now();
                // Retire diagnostic requests whose individual deadline elapsed.
                let expired: Vec<u64> = probe_pending
                    .iter()
                    .filter_map(|(&nonce, probe)| match probe.purpose {
                        ProbePurpose::Diagnostic(kind)
                            if now.saturating_duration_since(probe.sent_at)
                                >= Duration::from_millis(kind.timeout_ms()) => Some(nonce),
                        _ => None,
                    })
                    .collect();
                for nonce in expired {
                    if let Some(probe) = probe_pending.remove(&nonce) {
                        if let Some(active) = active_diagnostics.get_mut(&probe.peer) {
                            active.pending = active.pending.saturating_sub(1);
                        }
                    }
                }

                // Send at most one scheduled probe per active peer on this tick.
                let due: Vec<Ipv4Addr> = active_diagnostics
                    .iter()
                    .filter(|(_, active)| {
                        active.next_sequence < u32::from(active.kind.planned())
                            && now >= active.next_send_at
                    })
                    .map(|(ip, _)| *ip)
                    .collect();
                for peer_ip in due {
                    let Some((kind, sequence, nonce, started_at_ms)) = active_diagnostics
                        .get_mut(&peer_ip)
                        .and_then(|active| {
                            if active.next_sequence >= u32::from(active.kind.planned())
                                || now < active.next_send_at
                            {
                                return None;
                            }
                            let kind = active.kind;
                            let sequence = active.next_sequence;
                            let nonce = next_diagnostic_nonce(&probe_pending);
                            active.next_sequence += 1;
                            active.next_send_at =
                                now + Duration::from_millis(kind.interval_ms());
                            active.samples.record_attempt();
                            Some((kind, sequence, nonce, active.started_at_ms))
                        })
                    else {
                        continue;
                    };
                    let _ = started_at_ms;
                    let sent_at = Instant::now();
                    let route = match kind {
                        DiagnosticKind::Ping => {
                            let mut route = None;
                            if let Some(direct) = direct_links.get(&peer_ip) {
                                if direct
                                    .send_datagram(direct_probe_datagram(false, nonce))
                                    .is_ok()
                                {
                                    route = Some(DiagnosticRoute::Direct);
                                }
                            }
                            if route.is_none()
                                && write_frame(
                                    &mut send,
                                    &ClientControl::Ping {
                                        to_ip: peer_ip.to_string(),
                                        nonce,
                                    },
                                )
                                .await
                                .is_ok()
                            {
                                route = Some(DiagnosticRoute::Relay);
                            }
                            route
                        }
                        DiagnosticKind::Forwarding => {
                            let packet = build_echo_packet(
                                assigned_ip,
                                peer_ip,
                                DiagnosticKind::Forwarding,
                                false,
                                nonce,
                                sequence,
                            );
                            send_routed_payload(
                                &direct_links,
                                &connection,
                                peer_ip,
                                Bytes::from(packet),
                            )
                        }
                    };
                    if let Some(route) = route {
                        if route == DiagnosticRoute::Relay {
                            state.set_peer_mode(&peer_ip.to_string(), "relay").await;
                        }
                        probe_pending.insert(
                            nonce,
                            PendingProbe {
                                peer: peer_ip,
                                sent_at,
                                purpose: ProbePurpose::Diagnostic(kind),
                                route: Some(route),
                            },
                        );
                        if let Some(active) = active_diagnostics.get_mut(&peer_ip) {
                            active.pending = active.pending.saturating_add(1);
                        }
                    }
                    if let Some(active) = active_diagnostics.get(&peer_ip) {
                        let running = active.samples.running(active.started_at_ms);
                        state
                            .set_peer_diagnostic(&peer_ip.to_string(), Some(running))
                            .await;
                    }
                }

                // A run is terminal only after every planned attempt was sent
                // and every outstanding request got a reply or timed out.
                let finished: Vec<Ipv4Addr> = active_diagnostics
                    .iter()
                    .filter(|(_, active)| {
                        active.next_sequence >= u32::from(active.kind.planned())
                            && active.pending == 0
                    })
                    .map(|(ip, _)| *ip)
                    .collect();
                for peer_ip in finished {
                    let Some(active) = active_diagnostics.remove(&peer_ip) else {
                        continue;
                    };
                    let code = if active.samples.received() < active.kind.planned() {
                        Some("timeout")
                    } else {
                        None
                    };
                    let result = active.samples.finish(active.started_at_ms, now_ms(), code);
                    state
                        .set_peer_diagnostic(&peer_ip.to_string(), Some(result))
                        .await;
                }
            }
            _ = topology_tick.tick() => {
                if topology_reporting
                    && !send_topology_report(&mut send, state, assigned_ip, &direct_links, p2p_enabled, &mut topology_seq).await
                {
                    break SessionExit::Disconnected {
                        reason: "topology report control write failed".into(),
                        was_connected: true,
                    };
                }
            }
            command = cmd_rx.recv() => {
                match command {
                    Some(ClientCommand::Shutdown) | None => break SessionExit::Shutdown,
                    Some(ClientCommand::WatchTopology(enabled)) => {
                        if topology_negotiated {
                            if write_frame(&mut send, &ClientControl::TopologyWatch { enabled }).await.is_err() {
                                break SessionExit::Disconnected {
                                    reason: "topology watch control write failed".into(),
                                    was_connected: true,
                                };
                            }
                            if !enabled {
                                topology_reporting = false;
                            }
                        }
                    }
                    Some(ClientCommand::CheckPort { to_ip, request_id, port }) => {
                        if health_negotiated && port != 0 && write_frame(&mut send, &ClientControl::PortCheckRequest { to_ip, request_id, port }).await.is_err() {
                            break SessionExit::Disconnected { reason: "port check control write failed".into(), was_connected: true };
                        }
                    }
                    Some(ClientCommand::RetryP2p) => {
                        if p2p_enabled {
                            // Manual retry: cancel sleeps/handshakes and restart
                            // every relayed peer's schedule from attempt one.
                            for (_, task) in dial_tasks.drain() {
                                task.abort();
                            }
                            let current: Vec<(Ipv4Addr, P2pCandidate)> = candidates
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .iter()
                                .map(|(ip, candidate)| (*ip, candidate.clone()))
                                .collect();
                            for (ip, _) in &current {
                                state.clear_peer_p2p_retry(&ip.to_string()).await;
                            }
                            for (ip, candidate) in &current {
                                if !direct_links.contains_key(ip) {
                                    spawn_dial_task(&direct_endpoint, assigned_ip, *ip, &direct_key, candidate, &p2p_permits, &event_tx, &mut dial_tasks);
                                }
                            }
                        }
                    }
                    Some(ClientCommand::RetryPeerP2p(peer_ip)) => {
                        if p2p_enabled && !direct_links.contains_key(&peer_ip) {
                            let candidate = candidates
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .get(&peer_ip)
                                .cloned();
                            if let Some(candidate) = candidate {
                                if let Some(task) = dial_tasks.remove(&peer_ip) {
                                    task.abort();
                                }
                                state.clear_peer_p2p_retry(&peer_ip.to_string()).await;
                                spawn_dial_task(&direct_endpoint, assigned_ip, peer_ip, &direct_key, &candidate, &p2p_permits, &event_tx, &mut dial_tasks);
                            }
                        }
                    }
                    Some(ClientCommand::RunDiagnostic { peer_ip, kind }) => {
                        let peer_text = peer_ip.to_string();
                        let exists = state
                            .snapshot()
                            .await
                            .peers
                            .iter()
                            .any(|peer| peer.ip == peer_text);
                        if exists
                            && peer_ip != assigned_ip
                            && !active_diagnostics.contains_key(&peer_ip)
                        {
                            let started_at_ms = now_ms();
                            let samples = DiagnosticSamples::new(kind);
                            let running = samples.running(started_at_ms);
                            if state
                                .set_peer_diagnostic(&peer_text, Some(running))
                                .await
                            {
                                active_diagnostics.insert(peer_ip, ActiveDiagnostic {
                                    kind,
                                    started_at_ms,
                                    next_sequence: 0,
                                    next_send_at: Instant::now(),
                                    pending: 0,
                                    samples,
                                });
                            }
                        }
                    }
                    Some(ClientCommand::DismissDiagnostic { peer_ip }) => {
                        active_diagnostics.remove(&peer_ip);
                        probe_pending.retain(|_, probe| {
                            !(probe.peer == peer_ip
                                && matches!(probe.purpose, ProbePurpose::Diagnostic(_)))
                        });
                        state
                            .set_peer_diagnostic(&peer_ip.to_string(), None)
                            .await;
                    }
                }
            }
        }
    };

    ctrl_task.abort();
    dgram_task.abort();
    if let Some(task) = accept_task {
        task.abort();
        let _ = task.await;
    }
    for (_, task) in dial_tasks.drain() {
        task.abort();
    }
    for (_, task) in direct_readers.drain() {
        task.abort();
    }
    for (_, direct) in direct_links.drain() {
        direct.close(quinn::VarInt::from_u32(0), b"session stopped");
    }
    let _ = ctrl_task.await;
    let _ = dgram_task.await;
    drop(tun.take());
    drop(direct_endpoint);
    Ok(exit)
}

async fn engine_loop(
    invite: &Invite,
    profile: &ClientProfile,
    state: &ClientState,
    cmd_rx: &mut mpsc::UnboundedReceiver<ClientCommand>,
) -> Result<()> {
    let mut backoff_secs: u64 = 1;
    loop {
        state
            .mutate(|s| {
                if s.state != "starting" {
                    s.state = "reconnecting".into();
                }
                s.tun.requested = !profile.no_tun;
                s.tun.ready = false;
            })
            .await;
        match run_session(invite, profile, state, cmd_rx).await {
            Ok(SessionExit::Shutdown) => return Ok(()),
            Ok(SessionExit::Disconnected {
                reason,
                was_connected,
            }) => {
                state
                    .mark_disconnected("reconnecting", Some(reason.clone()))
                    .await;
                state.clear_ephemeral_session().await;
                if was_connected {
                    backoff_secs = 1;
                }
                eprintln!("[client] disconnected: {reason}; reconnecting in {backoff_secs}s");
                let deadline = Instant::now() + Duration::from_secs(backoff_secs);
                loop {
                    tokio::select! {
                        _ = sleep_until(deadline) => break,
                        command = cmd_rx.recv() => match command {
                            Some(ClientCommand::Shutdown) | None => return Ok(()),
                            Some(ClientCommand::RetryP2p) => {}
                            Some(ClientCommand::RetryPeerP2p(_))
                            | Some(ClientCommand::RunDiagnostic { .. })
                            | Some(ClientCommand::DismissDiagnostic { .. })
                            | Some(ClientCommand::WatchTopology(_))
                            | Some(ClientCommand::CheckPort { .. }) => {}
                        }
                    }
                }
                backoff_secs = (backoff_secs * 2).min(8);
                state.mutate(|s| s.reconnects += 1).await;
            }
            Err(err) => {
                let message = format!("{err:#}");
                state
                    .mutate(|s| {
                        s.state = "error".into();
                        s.last_error = Some(message);
                        s.tun.ready = false;
                        s.connected_since_ms = None;
                    })
                    .await;
                state.clear_ephemeral_session().await;
                return Err(err);
            }
        }
    }
}

/// Run the client engine with caller-owned state and command channel.
///
/// This is the headless integration point used by the native desktop GUI. The
/// caller can observe `state.snapshot()` and control the session through
/// `ClientState::request_shutdown` and the command
/// receiver. No web server, runtime file, or Ctrl+C handler is installed here.
pub async fn run_client_core(
    profile: ClientProfile,
    state: ClientState,
    mut cmd_rx: mpsc::UnboundedReceiver<ClientCommand>,
) -> Result<()> {
    let invite = Invite::decode(&profile.invite)
        .context("saved profile does not contain a valid RadRust invite")?;
    let result = engine_loop(&invite, &profile, &state, &mut cmd_rx).await;
    if result.is_ok() {
        state.mark_disconnected("disconnected", None).await;
    } else {
        state.mutate(|s| s.tun.ready = false).await;
    }
    result
}

/// Run the client daemon: embedded dashboard, hub tunnel, optional platform TUN
/// adapter and automatic reconnects. Returns after shutdown or a fatal error.
pub async fn run_client(profile: ClientProfile, state_dir: PathBuf) -> Result<()> {
    let invite = Invite::decode(&profile.invite)
        .context("saved profile does not contain a valid RadRust invite")?;
    let (state, mut cmd_rx) = ClientState::new(&profile, &invite, &state_dir);

    let ui = if profile.ui_port == 0 {
        None
    } else {
        let handle = web::start_ui(state.clone(), profile.ui_port)
            .await
            .context("starting local dashboard")?;
        println!(
            "RadRust VPN {} | dashboard: http://127.0.0.1:{}/",
            env!("CARGO_PKG_VERSION"),
            handle.local_addr.port()
        );
        println!("Session token is kept in the local runtime file; press Ctrl+C to stop.");
        let runtime = RuntimeFile {
            pid: std::process::id(),
            ui_port: handle.local_addr.port(),
            ui_token: state.ui_token().to_string(),
        };
        if let Err(err) =
            crate::storage::write_json(&crate::storage::runtime_file(&state_dir), &runtime)
        {
            handle.shutdown().await;
            return Err(err.context("writing local runtime file"));
        }
        Some(handle)
    };

    let engine = engine_loop(&invite, &profile, &state, &mut cmd_rx);
    tokio::pin!(engine);
    let result = tokio::select! {
        result = &mut engine => result,
        signal = tokio::signal::ctrl_c() => {
            match signal {
                Ok(()) => {
                    println!("\nStopping RadRust VPN...");
                    state.request_shutdown();
                    match timeout(Duration::from_secs(4), &mut engine).await {
                        Ok(result) => result,
                        Err(_) => Ok(()),
                    }
                }
                Err(err) => Err(anyhow!("listening for Ctrl+C failed: {err}")),
            }
        }
    };
    if result.is_ok() {
        state.mark_disconnected("disconnected", None).await;
    } else {
        state.mutate(|s| s.tun.ready = false).await;
    }
    if let Some(ui) = ui {
        ui.shutdown().await;
    }
    let _ = std::fs::remove_file(crate::storage::runtime_file(&state_dir));
    result
}

#[cfg(test)]
mod room_address_tests {
    use super::*;

    #[test]
    fn bare_ipv4_and_hosts_get_default_port() {
        assert_eq!(
            normalize_room_address("203.0.113.5").unwrap(),
            "203.0.113.5:42801"
        );
        assert_eq!(
            normalize_room_address("  Vpn.Example.COM  ").unwrap(),
            "vpn.example.com:42801"
        );
        assert_eq!(
            normalize_room_address("localhost").unwrap(),
            "localhost:42801"
        );
    }

    #[test]
    fn explicit_ports_and_schemes_are_normalized() {
        assert_eq!(
            normalize_room_address("192.0.2.10:4433").unwrap(),
            "192.0.2.10:4433"
        );
        assert_eq!(
            normalize_room_address("udp://hub.example.org:50000").unwrap(),
            "hub.example.org:50000"
        );
        assert_eq!(
            normalize_room_address("quic://LOCALHOST:42802").unwrap(),
            "localhost:42802"
        );
    }

    #[test]
    fn invites_and_invalid_addresses_are_rejected() {
        for bad in [
            "",
            "rrv1.abc",
            "host name",
            "host:0",
            "host:99999",
            "host/path",
            "user@host",
            "http://host",
            "[::1]:42801",
            "-bad.example",
        ] {
            assert!(normalize_room_address(bad).is_err(), "must reject {bad:?}");
        }
    }

    #[test]
    fn p2p_signature_binds_identity_addresses_and_nonce() {
        let key = generate_p2p_signing_key();
        let payload = direct_auth_payload("10.66.0.2", "10.66.0.1", "nonce-123");
        let signature = key.sign(&payload);
        assert!(key.verifying_key().verify(&payload, &signature).is_ok());
        // Replaying the proof for another destination or nonce must fail.
        assert!(key
            .verifying_key()
            .verify(
                &direct_auth_payload("10.66.0.2", "10.66.0.3", "nonce-123"),
                &signature
            )
            .is_err());
        assert!(key
            .verifying_key()
            .verify(
                &direct_auth_payload("10.66.0.2", "10.66.0.1", "nonce-124"),
                &signature
            )
            .is_err());
    }

    #[test]
    fn direct_latency_probes_are_distinct_from_ipv4_tunnel_packets() {
        let request = direct_probe_datagram(false, 0x0102_0304_0506_0708);
        assert_eq!(
            parse_direct_probe(&request),
            Some((false, 0x0102_0304_0506_0708))
        );
        let reply = direct_probe_datagram(true, 42);
        assert_eq!(parse_direct_probe(&reply), Some((true, 42)));
        assert_eq!(reply[0], b'R'); // never starts with IPv4 version nibble 4
        assert_eq!(parse_direct_probe(&reply[..10]), None);
        assert_eq!(parse_direct_probe(&[0x45; 11]), None);
    }

    #[test]
    fn p2p_retry_has_short_jittered_fast_phase() {
        for failed in 0..P2P_FAST_RETRIES {
            let low = p2p_retry_delay(failed, 0.0).as_millis() as u64;
            let mid = p2p_retry_delay(failed, 0.5).as_millis() as u64;
            let high = p2p_retry_delay(failed, 1.0).as_millis() as u64;
            assert_eq!(low, P2P_FAST_MIN_MS);
            assert_eq!(mid, 1_000);
            assert_eq!(high, 1_500);
            assert!(low >= 500 && high <= 1_500);
        }
    }

    #[test]
    fn p2p_retry_backs_off_exponentially_then_caps() {
        let expected_base_ms = [
            2_000u64, 4_000, 8_000, 16_000, 32_000, 64_000, 128_000, 256_000, 300_000, 300_000,
        ];
        for (index, base) in expected_base_ms.into_iter().enumerate() {
            let attempt = P2P_FAST_RETRIES + index as u32;
            let low = p2p_retry_delay(attempt, 0.0).as_millis() as u64;
            let mid = p2p_retry_delay(attempt, 0.5).as_millis() as u64;
            let high = p2p_retry_delay(attempt, 1.0).as_millis() as u64;
            assert_eq!(mid, base, "attempt {attempt}");
            assert!(
                (low as f64 - base as f64 * 0.8).abs() <= 1.0,
                "attempt {attempt} low={low}"
            );
            assert!(
                (high as f64 - base as f64 * 1.2).abs() <= 1.0,
                "attempt {attempt} high={high}"
            );
            assert!(low <= mid && mid <= high);
        }
        let bases: Vec<u64> = (0..10)
            .map(|index| p2p_retry_delay(P2P_FAST_RETRIES + index, 0.5).as_millis() as u64)
            .collect();
        assert!(bases.windows(2).all(|pair| pair[0] <= pair[1]));
        for attempt in [P2P_FAST_RETRIES + 9, 50, 10_000] {
            let low = p2p_retry_delay(attempt, 0.0).as_millis() as u64;
            let high = p2p_retry_delay(attempt, 1.0).as_millis() as u64;
            assert!(
                low >= 240_000 && high <= 360_000,
                "attempt {attempt}: {low}..{high}"
            );
        }
        // Out-of-range jitter values are clamped, never producing zero/invalid delays.
        assert_eq!(p2p_retry_delay(50, -5.0), p2p_retry_delay(50, 0.0));
        assert_eq!(p2p_retry_delay(50, 5.0), p2p_retry_delay(50, 1.0));
        assert!(p2p_retry_delay(u32::MAX, 0.5) >= Duration::from_secs(240));
    }

    #[tokio::test]
    async fn diagnostic_replies_require_matching_nonce_and_peer_and_keep_counters_clean() {
        use crate::diagnostics::{DiagnosticPhase, DiagnosticSamples, PeerDiagnostic};

        let invite = Invite {
            version: 1,
            network_name: "Diagnostics".into(),
            network_id: crate::util::hex_encode(&[0u8; 16]),
            network_key: crate::util::hex_encode(&[0u8; 32]),
            hub_endpoint: "127.0.0.1:42801".into(),
            hub_cert_der: "AA".into(),
        };
        let profile = ClientProfile {
            version: 1,
            invite: String::new(),
            display_name: "Tester".into(),
            ui_port: 0,
            no_tun: true,
            last_ip: None,
        };
        let (state, _commands) = ClientState::new(&profile, &invite, std::path::Path::new("."));
        let peer_ip: Ipv4Addr = "10.66.0.2".parse().unwrap();
        let other_ip: Ipv4Addr = "10.66.0.3".parse().unwrap();
        state
            .set_peers(vec![crate::protocol::PeerInfo {
                ip: peer_ip.to_string(),
                name: "Peer".into(),
                connected_at_ms: 10,
                p2p_addr: None,
                p2p_pubkey: None,
                p2p_cert_der: None,
            }])
            .await;
        let samples = DiagnosticSamples::new(DiagnosticKind::Ping);
        state
            .set_peer_diagnostic("10.66.0.2", Some(samples.running(1)))
            .await;
        let mut active = HashMap::new();
        active.insert(
            peer_ip,
            ActiveDiagnostic {
                kind: DiagnosticKind::Ping,
                started_at_ms: 1,
                next_sequence: 1,
                next_send_at: Instant::now(),
                pending: 1,
                samples,
            },
        );
        let mut pending = HashMap::new();
        let mut last_reply = HashMap::new();

        // A reply with the right nonce but from another peer must not count.
        pending.insert(
            41,
            PendingProbe {
                peer: peer_ip,
                sent_at: Instant::now(),
                purpose: ProbePurpose::Diagnostic(DiagnosticKind::Ping),
                route: Some(DiagnosticRoute::Direct),
            },
        );
        on_probe_reply(
            41,
            other_ip,
            &mut pending,
            &mut active,
            &mut last_reply,
            &state,
        )
        .await;
        let PeerDiagnostic { received, .. } =
            state.snapshot().await.peers[0].diagnostic.clone().unwrap();
        assert_eq!(received, 0);
        assert!(
            pending.contains_key(&41),
            "wrong-peer reply must leave the pending probe for its real peer or timeout"
        );
        pending.remove(&41);

        // The matching diagnostic reply updates only on-demand accounting.
        pending.insert(
            42,
            PendingProbe {
                peer: peer_ip,
                sent_at: Instant::now(),
                purpose: ProbePurpose::Diagnostic(DiagnosticKind::Ping),
                route: Some(DiagnosticRoute::Direct),
            },
        );
        on_probe_reply(
            42,
            peer_ip,
            &mut pending,
            &mut active,
            &mut last_reply,
            &state,
        )
        .await;
        let snapshot = state.snapshot().await;
        let diagnostic = snapshot.peers[0].diagnostic.as_ref().unwrap();
        assert_eq!(diagnostic.phase, DiagnosticPhase::Running);
        assert_eq!(diagnostic.received, 1);
        assert_eq!(diagnostic.route, Some(DiagnosticRoute::Direct));
        assert_eq!(active[&peer_ip].pending, 0);
        assert!(snapshot.peers[0].latency_history.is_empty());
        assert_eq!(
            snapshot.counters.tx_packets + snapshot.counters.rx_packets,
            0
        );

        // Background replies keep feeding the normal RTT graph, not diagnostics.
        pending.insert(
            43,
            PendingProbe {
                peer: peer_ip,
                sent_at: Instant::now(),
                purpose: ProbePurpose::Background,
                route: Some(DiagnosticRoute::Relay),
            },
        );
        on_probe_reply(
            43,
            peer_ip,
            &mut pending,
            &mut active,
            &mut last_reply,
            &state,
        )
        .await;
        let snapshot = state.snapshot().await;
        assert_eq!(snapshot.peers[0].latency_history.len(), 1);
        assert_eq!(snapshot.peers[0].diagnostic.as_ref().unwrap().received, 1);
        assert!(last_reply.contains_key(&peer_ip));
    }
}
