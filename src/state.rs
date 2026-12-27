use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, RwLock};

use crate::diagnostics::{DiagnosticKind, PeerDiagnostic};
use crate::invite::Invite;
use crate::ports::PortListenerState;
use crate::protocol::{PeerInfo, DEFAULT_MTU};
use crate::storage::ClientProfile;
use crate::topology::{TopologyRoute, TopologySnapshot};
use crate::tun::ADAPTER_NAME;
use crate::util::{hex_encode, now_ms, random_bytes};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Counters {
    pub tx_packets: u64,
    pub tx_bytes: u64,
    pub rx_packets: u64,
    pub rx_bytes: u64,
    pub dropped: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PeerView {
    pub ip: String,
    pub name: String,
    pub connected_at_ms: u64,
    /// "relay" until an authenticated direct P2P link is established.
    #[serde(default = "default_peer_mode")]
    pub mode: String,
    /// Latest round-trip latency to this participant in milliseconds.
    #[serde(default)]
    pub latency_ms: Option<u32>,
    /// Recent RTT samples (oldest -> newest) for the connection-quality sparkline.
    #[serde(default)]
    pub latency_history: Vec<u16>,
    /// Recent background RTT probe outcomes, oldest -> newest: 1 reply, 0 timeout.
    #[serde(default)]
    pub probe_outcomes: Vec<u8>,
    /// Outgoing direct-P2P attempts already made in the current retry series.
    #[serde(default)]
    pub p2p_attempts: u32,
    /// Epoch milliseconds of the next scheduled P2P retry; `None` while a
    /// handshake is in flight, when direct is established, or when P2P is off.
    #[serde(default)]
    pub p2p_next_retry_at_ms: Option<u64>,
    /// Route on which the latest background RTT sample was measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_route: Option<TopologyRoute>,
    /// Ephemeral result of the latest on-demand diagnostic to this peer.
    /// Never persisted in client profiles; omitted from JSON while absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<PeerDiagnostic>,
}

fn default_peer_mode() -> String {
    "relay".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TunView {
    pub requested: bool,
    pub ready: bool,
    pub adapter_name: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub product_version: String,
    pub role: String,
    /// starting | connecting | connected | reconnecting | error | disconnected
    pub state: String,
    pub network_name: String,
    pub network_id: String,
    pub display_name: String,
    pub hub_endpoint: String,
    pub hub_name: Option<String>,
    pub assigned_ip: Option<String>,
    pub prefix_len: Option<u8>,
    pub mtu: u16,
    pub connected_since_ms: Option<u64>,
    pub peers: Vec<PeerView>,
    pub counters: Counters,
    pub tun: TunView,
    pub last_error: Option<String>,
    pub reconnects: u64,
    pub updated_at_ms: u64,
    /// Last opt-in room topology snapshot; never persisted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topology: Option<TopologySnapshot>,
    /// Whether the currently connected hub negotiated topology_v1.
    #[serde(default)]
    pub topology_supported: bool,
    /// Whether the current hub negotiated health_v1 (v0.4 port diagnostics).
    #[serde(default)]
    pub health_supported: bool,
    /// Ephemeral replies to explicit TCP port checks while the graph is open.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub port_check_results: Vec<PortCheckResult>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct PortCheckResult {
    pub from_ip: String,
    pub request_id: u64,
    pub listener: PortListenerState,
    pub received_at_ms: u64,
}

#[derive(Debug)]
pub enum ClientCommand {
    Shutdown,
    /// Reset outgoing P2P backoff and retry relay peers immediately.
    RetryP2p,
    /// Reset backoff and retry only this relay peer.
    RetryPeerP2p(Ipv4Addr),
    /// Run an on-demand latency or forwarding diagnostic to one peer.
    RunDiagnostic {
        peer_ip: Ipv4Addr,
        kind: DiagnosticKind,
    },
    /// Dismiss the stored diagnostic result for one peer.
    DismissDiagnostic {
        peer_ip: Ipv4Addr,
    },
    /// Ask the session to keep the room topology subscription active.
    WatchTopology(bool),
    /// Route one explicit TCP listener query to a health_v1 participant.
    CheckPort {
        to_ip: String,
        request_id: u64,
        port: u16,
    },
}

#[derive(Clone)]
pub struct ClientState {
    inner: Arc<Inner>,
}

struct Inner {
    snapshot: RwLock<Snapshot>,
    commands: mpsc::UnboundedSender<ClientCommand>,
    ui_token: String,
    invite_token: String,
    state_dir: PathBuf,
    topology_watch: AtomicBool,
}

impl ClientState {
    pub fn new(
        profile: &ClientProfile,
        invite: &Invite,
        state_dir: &Path,
    ) -> (Self, mpsc::UnboundedReceiver<ClientCommand>) {
        let (commands, cmd_rx) = mpsc::unbounded_channel();
        let no_tun = profile.no_tun;
        let snapshot = Snapshot {
            product_version: env!("CARGO_PKG_VERSION").to_string(),
            role: "client".to_string(),
            state: "starting".to_string(),
            network_name: invite.network_name.clone(),
            network_id: invite.network_id.clone(),
            display_name: profile.display_name.clone(),
            hub_endpoint: invite.hub_endpoint.clone(),
            hub_name: None,
            assigned_ip: None,
            prefix_len: None,
            mtu: DEFAULT_MTU,
            connected_since_ms: None,
            peers: Vec::new(),
            counters: Counters::default(),
            tun: TunView {
                requested: !no_tun,
                ready: false,
                adapter_name: ADAPTER_NAME.to_string(),
                error: None,
            },
            last_error: None,
            reconnects: 0,
            updated_at_ms: now_ms(),
            topology: None,
            topology_supported: false,
            health_supported: false,
            port_check_results: Vec::new(),
        };
        let state = Self {
            inner: Arc::new(Inner {
                snapshot: RwLock::new(snapshot),
                commands,
                ui_token: hex_encode(&random_bytes::<16>()),
                invite_token: profile.invite.clone(),
                state_dir: state_dir.to_path_buf(),
                topology_watch: AtomicBool::new(false),
            }),
        };
        (state, cmd_rx)
    }

    pub fn ui_token(&self) -> &str {
        &self.inner.ui_token
    }

    pub fn invite_token(&self) -> &str {
        &self.inner.invite_token
    }

    pub fn state_dir(&self) -> &Path {
        &self.inner.state_dir
    }

    pub async fn snapshot(&self) -> Snapshot {
        self.inner.snapshot.read().await.clone()
    }

    pub async fn mutate<F>(&self, change: F)
    where
        F: FnOnce(&mut Snapshot),
    {
        let mut guard = self.inner.snapshot.write().await;
        change(&mut guard);
        guard.updated_at_ms = now_ms();
    }

    pub async fn set_state(&self, phase: &str, error: Option<String>) {
        self.mutate(|s| {
            s.state = phase.to_string();
            s.last_error = error;
        })
        .await;
    }

    pub fn request_shutdown(&self) {
        let _ = self.inner.commands.send(ClientCommand::Shutdown);
    }

    pub fn retry_p2p(&self) -> Result<(), String> {
        self.inner
            .commands
            .send(ClientCommand::RetryP2p)
            .map_err(|_| "VPN-клиент уже остановлен".to_string())
    }

    pub fn retry_peer_p2p(&self, peer_ip: Ipv4Addr) -> Result<(), String> {
        self.inner
            .commands
            .send(ClientCommand::RetryPeerP2p(peer_ip))
            .map_err(|_| "VPN-клиент уже остановлен".to_string())
    }

    pub fn start_diagnostic(&self, peer_ip: Ipv4Addr, kind: DiagnosticKind) -> Result<(), String> {
        self.inner
            .commands
            .send(ClientCommand::RunDiagnostic { peer_ip, kind })
            .map_err(|_| "VPN-клиент уже остановлен".to_string())
    }

    pub fn dismiss_diagnostic(&self, peer_ip: Ipv4Addr) -> Result<(), String> {
        self.inner
            .commands
            .send(ClientCommand::DismissDiagnostic { peer_ip })
            .map_err(|_| "VPN-клиент уже остановлен".to_string())
    }

    pub async fn mark_connected(
        &self,
        assigned_ip: &str,
        prefix_len: u8,
        mtu: u16,
        hub_name: &str,
        tun_ready: bool,
    ) {
        self.mutate(|s| {
            let now = now_ms();
            s.state = "connected".into();
            s.assigned_ip = Some(assigned_ip.to_string());
            s.prefix_len = Some(prefix_len);
            s.mtu = mtu;
            s.hub_name = Some(hub_name.to_string());
            s.connected_since_ms = Some(now);
            s.tun.ready = tun_ready;
            s.tun.error = None;
            s.last_error = None;
            s.peers.clear();
            s.counters = Counters::default();
        })
        .await;
    }

    pub async fn mark_disconnected(&self, phase: &str, reason: Option<String>) {
        self.mutate(|s| {
            s.state = phase.into();
            s.tun.ready = false;
            s.connected_since_ms = None;
            s.peers.clear();
            if reason.is_some() {
                s.last_error = reason;
            }
        })
        .await;
    }

    pub async fn set_peers(&self, peers: Vec<PeerInfo>) {
        let mut guard = self.inner.snapshot.write().await;
        let own = guard.assigned_ip.clone();
        let previous: std::collections::HashMap<String, PeerView> =
            std::mem::take(&mut guard.peers)
                .into_iter()
                .map(|view| (view.ip.clone(), view))
                .collect();
        let mut views: Vec<PeerView> = peers
            .into_iter()
            .filter(|p| Some(&p.ip) != own.as_ref())
            .map(|p| match previous.get(&p.ip) {
                // Periodic roster refreshes are idempotent: never wipe a
                // measured direct mode, RTT history or retry state.
                Some(old) if old.connected_at_ms == p.connected_at_ms => PeerView {
                    name: p.name,
                    ..old.clone()
                },
                _ => PeerView {
                    ip: p.ip,
                    name: p.name,
                    connected_at_ms: p.connected_at_ms,
                    mode: "relay".to_string(),
                    latency_ms: None,
                    latency_route: None,
                    latency_history: Vec::new(),
                    probe_outcomes: Vec::new(),
                    p2p_attempts: 0,
                    p2p_next_retry_at_ms: None,
                    diagnostic: None,
                },
            })
            .collect();
        views.sort_by_key(|p| p.ip.parse::<u32>().unwrap_or(u32::MAX));
        guard.peers = views;
        guard.updated_at_ms = now_ms();
    }

    pub async fn upsert_peer(&self, peer: PeerInfo) {
        let mut guard = self.inner.snapshot.write().await;
        if guard.assigned_ip.as_deref() == Some(peer.ip.as_str()) {
            return;
        }
        if let Some(existing) = guard.peers.iter_mut().find(|p| p.ip == peer.ip) {
            // Re-announcement of the same participant must not wipe measured
            // route quality or kick the row from P2P back to relay.
            if existing.connected_at_ms != peer.connected_at_ms {
                *existing = PeerView {
                    ip: peer.ip,
                    name: peer.name,
                    connected_at_ms: peer.connected_at_ms,
                    mode: "relay".to_string(),
                    latency_ms: None,
                    latency_route: None,
                    latency_history: Vec::new(),
                    probe_outcomes: Vec::new(),
                    p2p_attempts: 0,
                    p2p_next_retry_at_ms: None,
                    diagnostic: None,
                };
            } else {
                existing.name = peer.name;
            }
        } else {
            guard.peers.push(PeerView {
                ip: peer.ip,
                name: peer.name,
                connected_at_ms: peer.connected_at_ms,
                mode: "relay".to_string(),
                latency_ms: None,
                latency_route: None,
                latency_history: Vec::new(),
                probe_outcomes: Vec::new(),
                p2p_attempts: 0,
                p2p_next_retry_at_ms: None,
                diagnostic: None,
            });
        }
        guard
            .peers
            .sort_by_key(|p| p.ip.parse::<u32>().unwrap_or(u32::MAX));
        guard.updated_at_ms = now_ms();
    }

    pub async fn remove_peer(&self, ip: &str) {
        let mut guard = self.inner.snapshot.write().await;
        guard.peers.retain(|p| p.ip != ip);
        guard.updated_at_ms = now_ms();
    }

    /// Update how locally originated traffic to this peer is currently sent.
    pub async fn set_peer_mode(&self, ip: &str, mode: &str) {
        let mut guard = self.inner.snapshot.write().await;
        if let Some(peer) = guard.peers.iter_mut().find(|p| p.ip == ip) {
            if peer.mode != mode {
                peer.mode = mode.to_string();
                if mode == "direct" {
                    peer.p2p_attempts = 0;
                    peer.p2p_next_retry_at_ms = None;
                }
                guard.updated_at_ms = now_ms();
            }
        }
    }

    /// Publish the current outgoing P2P retry state for the relay badge tooltip.
    pub async fn set_peer_p2p_retry(&self, ip: &str, attempts: u32, next_retry_at_ms: Option<u64>) {
        let mut guard = self.inner.snapshot.write().await;
        if let Some(peer) = guard.peers.iter_mut().find(|p| p.ip == ip) {
            if peer.mode == "direct" {
                return;
            }
            if peer.p2p_attempts != attempts || peer.p2p_next_retry_at_ms != next_retry_at_ms {
                peer.p2p_attempts = attempts;
                peer.p2p_next_retry_at_ms = next_retry_at_ms;
                guard.updated_at_ms = now_ms();
            }
        }
    }

    pub async fn clear_peer_p2p_retry(&self, ip: &str) {
        let mut guard = self.inner.snapshot.write().await;
        if let Some(peer) = guard.peers.iter_mut().find(|p| p.ip == ip) {
            if peer.p2p_attempts != 0 || peer.p2p_next_retry_at_ms.is_some() {
                peer.p2p_attempts = 0;
                peer.p2p_next_retry_at_ms = None;
                guard.updated_at_ms = now_ms();
            }
        }
    }

    /// Publish diagnostic progress/result without disturbing latency history or
    /// traffic counters. Returns true when the peer exists and the value changed.
    pub async fn set_peer_diagnostic(&self, ip: &str, diagnostic: Option<PeerDiagnostic>) -> bool {
        let mut guard = self.inner.snapshot.write().await;
        let Some(peer) = guard.peers.iter_mut().find(|p| p.ip == ip) else {
            return false;
        };
        if peer.diagnostic == diagnostic {
            return false;
        }
        peer.diagnostic = diagnostic;
        guard.updated_at_ms = now_ms();
        true
    }

    /// Store a fresh RTT sample for a participant, keeping a short history for
    /// the native GUI latency graph. History survives a temporary timeout so
    /// the user can still see recent quality; `latency_ms = None` means stale.
    pub async fn record_peer_latency(
        &self,
        ip: &str,
        latency_ms: u32,
        route: Option<TopologyRoute>,
    ) {
        let mut guard = self.inner.snapshot.write().await;
        if let Some(peer) = guard.peers.iter_mut().find(|p| p.ip == ip) {
            peer.latency_ms = Some(latency_ms);
            peer.latency_route = route;
            peer.probe_outcomes.push(1);
            let excess = peer.probe_outcomes.len().saturating_sub(24);
            if excess > 0 {
                peer.probe_outcomes.drain(0..excess);
            }
            peer.latency_history
                .push(latency_ms.min(u16::MAX as u32) as u16);
            let excess = peer.latency_history.len().saturating_sub(24);
            if excess > 0 {
                peer.latency_history.drain(0..excess);
            }
            guard.updated_at_ms = now_ms();
        }
    }

    /// Record one timed-out background probe without touching diagnostic results.
    pub async fn record_peer_probe_miss(&self, ip: &str) {
        self.mutate(|s| {
            if let Some(peer) = s.peers.iter_mut().find(|peer| peer.ip == ip) {
                peer.probe_outcomes.push(0);
                if peer.probe_outcomes.len() > 24 {
                    let excess = peer.probe_outcomes.len() - 24;
                    peer.probe_outcomes.drain(0..excess);
                }
            }
        })
        .await;
    }

    /// Mark latency as stale after several unanswered probes. The numeric value
    /// is removed; the previous sparkline remains visible in a neutral colour.
    pub async fn clear_peer_latency(&self, ip: &str) {
        let mut guard = self.inner.snapshot.write().await;
        if let Some(peer) = guard.peers.iter_mut().find(|p| p.ip == ip) {
            if peer.latency_ms.take().is_some() {
                peer.latency_route = None;
                guard.updated_at_ms = now_ms();
            }
        }
    }

    pub fn watch_topology(&self, enabled: bool) -> Result<(), String> {
        self.inner.topology_watch.store(enabled, Ordering::Relaxed);
        self.inner
            .commands
            .send(ClientCommand::WatchTopology(enabled))
            .map_err(|_| "VPN-клиент уже остановлен".to_string())
    }

    pub fn topology_watch_requested(&self) -> bool {
        self.inner.topology_watch.load(Ordering::Relaxed)
    }

    pub async fn set_health_supported(&self, supported: bool) {
        self.mutate(|s| s.health_supported = supported).await;
    }

    pub fn request_port_check(
        &self,
        to_ip: String,
        request_id: u64,
        port: u16,
    ) -> Result<(), String> {
        self.inner
            .commands
            .send(ClientCommand::CheckPort {
                to_ip,
                request_id,
                port,
            })
            .map_err(|_| "VPN-клиент уже остановлен".to_string())
    }

    pub async fn record_port_check_result(
        &self,
        from_ip: String,
        request_id: u64,
        listener: PortListenerState,
    ) {
        self.mutate(|s| {
            s.port_check_results.push(PortCheckResult {
                from_ip,
                request_id,
                listener,
                received_at_ms: now_ms(),
            });
            let excess = s.port_check_results.len().saturating_sub(64);
            if excess > 0 {
                s.port_check_results.drain(0..excess);
            }
        })
        .await;
    }

    pub async fn set_topology_supported(&self, supported: bool) {
        self.mutate(|s| s.topology_supported = supported).await;
    }

    /// Replace or clear the ephemeral topology snapshot without touching
    /// per-peer traffic counters or diagnostic results.
    pub async fn set_topology(&self, topology: Option<TopologySnapshot>) {
        let mut guard = self.inner.snapshot.write().await;
        if guard.topology != topology {
            guard.topology = topology;
            guard.updated_at_ms = now_ms();
        }
    }

    pub async fn record_tx(&self, bytes: usize) {
        let mut guard = self.inner.snapshot.write().await;
        guard.counters.tx_packets += 1;
        guard.counters.tx_bytes += bytes as u64;
        guard.updated_at_ms = now_ms();
    }

    pub async fn record_rx(&self, bytes: usize) {
        let mut guard = self.inner.snapshot.write().await;
        guard.counters.rx_packets += 1;
        guard.counters.rx_bytes += bytes as u64;
        guard.updated_at_ms = now_ms();
    }

    pub async fn record_drop(&self) {
        let mut guard = self.inner.snapshot.write().await;
        guard.counters.dropped += 1;
        guard.updated_at_ms = now_ms();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn invite() -> Invite {
        Invite {
            version: 1,
            network_name: "Test".to_string(),
            network_id: hex_encode(&[0u8; 16]),
            network_key: hex_encode(&[0u8; 32]),
            hub_endpoint: "127.0.0.1:42801".to_string(),
            hub_cert_der: "AA".to_string(),
        }
    }

    fn profile() -> ClientProfile {
        ClientProfile {
            version: 1,
            invite: String::new(),
            display_name: "Tester".to_string(),
            ui_port: 0,
            no_tun: true,
            last_ip: None,
        }
    }

    fn peer(connected_at_ms: u64) -> PeerInfo {
        PeerInfo {
            ip: "10.66.0.2".to_string(),
            name: "Peer".to_string(),
            connected_at_ms,
            p2p_addr: None,
            p2p_pubkey: None,
            p2p_cert_der: None,
        }
    }

    #[tokio::test]
    async fn periodic_roster_preserves_route_rtt_and_retry_state() {
        let invite = invite();
        let profile = profile();
        let (state, mut commands) = ClientState::new(&profile, &invite, Path::new("."));
        state.set_peers(vec![peer(100)]).await;
        state.set_peer_mode("10.66.0.2", "direct").await;
        state
            .record_peer_latency("10.66.0.2", 17, Some(TopologyRoute::Direct))
            .await;
        state
            .set_peer_p2p_retry("10.66.0.2", 4, Some(123_456))
            .await;
        // Direct mode must clear/suppress retry presentation.
        let direct = state.snapshot().await;
        assert_eq!(direct.peers[0].mode, "direct");
        assert_eq!(direct.peers[0].latency_ms, Some(17));
        assert_eq!(direct.peers[0].latency_history, vec![17]);
        assert_eq!(direct.peers[0].p2p_attempts, 0);
        assert_eq!(direct.peers[0].p2p_next_retry_at_ms, None);

        // Same connected_at_ms: idempotent roster leaves measured state intact.
        state.set_peers(vec![peer(100)]).await;
        let after = state.snapshot().await;
        assert_eq!(after.peers[0].mode, "direct");
        assert_eq!(after.peers[0].latency_ms, Some(17));
        assert_eq!(after.peers[0].latency_history, vec![17]);

        // Relay retry state survives periodic refreshes too.
        state.set_peer_mode("10.66.0.2", "relay").await;
        state
            .set_peer_p2p_retry("10.66.0.2", 7, Some(987_654))
            .await;
        state.set_peers(vec![peer(100)]).await;
        let relayed = state.snapshot().await;
        assert_eq!(relayed.peers[0].mode, "relay");
        assert_eq!(relayed.peers[0].p2p_attempts, 7);
        assert_eq!(relayed.peers[0].p2p_next_retry_at_ms, Some(987_654));
        assert_eq!(relayed.peers[0].latency_history, vec![17]);

        // A new session for the same virtual IP is a fresh participant state.
        state.set_peers(vec![peer(200)]).await;
        let fresh = state.snapshot().await;
        assert_eq!(fresh.peers[0].mode, "relay");
        assert_eq!(fresh.peers[0].latency_ms, None);
        assert!(fresh.peers[0].latency_history.is_empty());
        assert_eq!(fresh.peers[0].p2p_attempts, 0);
        assert_eq!(fresh.peers[0].p2p_next_retry_at_ms, None);

        state.retry_p2p().unwrap();
        assert!(matches!(
            commands.recv().await,
            Some(ClientCommand::RetryP2p)
        ));
    }

    #[tokio::test]
    async fn diagnostics_are_ephemeral_per_peer_and_command_routing_is_typed() {
        use crate::diagnostics::{DiagnosticPhase, DiagnosticRoute, DiagnosticSamples};

        let (state, mut commands) = ClientState::new(&profile(), &invite(), Path::new("."));
        let peer_ip = "10.66.0.2".parse::<Ipv4Addr>().unwrap();
        state.set_peers(vec![peer(100)]).await;
        // No diagnostic field is emitted when no check has been requested.
        let plain = serde_json::to_value(&state.snapshot().await.peers[0]).unwrap();
        assert!(plain.get("diagnostic").is_none());

        state
            .start_diagnostic(peer_ip, DiagnosticKind::Ping)
            .unwrap();
        assert!(matches!(
            commands.recv().await,
            Some(ClientCommand::RunDiagnostic { peer_ip: ip, kind: DiagnosticKind::Ping }) if ip == peer_ip
        ));
        state.retry_peer_p2p(peer_ip).unwrap();
        assert!(matches!(
            commands.recv().await,
            Some(ClientCommand::RetryPeerP2p(ip)) if ip == peer_ip
        ));
        state.dismiss_diagnostic(peer_ip).unwrap();
        assert!(matches!(
            commands.recv().await,
            Some(ClientCommand::DismissDiagnostic { peer_ip: ip }) if ip == peer_ip
        ));

        let mut samples = DiagnosticSamples::new(DiagnosticKind::Ping);
        samples.record_attempt();
        samples.record_reply(DiagnosticRoute::Direct, 4);
        let running = samples.running(123);
        assert!(
            state
                .set_peer_diagnostic("10.66.0.2", Some(running.clone()))
                .await
        );
        assert!(!state.set_peer_diagnostic("10.66.0.2", Some(running)).await);
        assert!(
            !state
                .set_peer_diagnostic("10.66.0.99", Some(samples.running(1)))
                .await
        );

        // Periodic roster refresh for the same session keeps in-flight state.
        state.set_peers(vec![peer(100)]).await;
        let kept = state.snapshot().await;
        let shown = kept.peers[0].diagnostic.as_ref().unwrap();
        assert_eq!(shown.phase, DiagnosticPhase::Running);
        assert_eq!(shown.received, 1);
        assert_eq!(shown.route, Some(DiagnosticRoute::Direct));
        // RTT diagnostics do not pollute the normal traffic counters/history.
        assert!(kept.peers[0].latency_history.is_empty());
        assert_eq!(kept.counters.tx_packets + kept.counters.rx_packets, 0);

        let finished = samples.finish(123, 456, Some("timeout"));
        assert!(
            state
                .set_peer_diagnostic("10.66.0.2", Some(finished.clone()))
                .await
        );
        state.set_peers(vec![peer(100)]).await;
        assert_eq!(
            state.snapshot().await.peers[0].diagnostic,
            Some(finished.clone())
        );
        assert!(state.set_peer_diagnostic("10.66.0.2", None).await);
        assert_eq!(state.snapshot().await.peers[0].diagnostic, None);

        // A new session for the same IP starts without a stale result.
        state.set_peer_diagnostic("10.66.0.2", Some(finished)).await;
        state.set_peers(vec![peer(200)]).await;
        assert_eq!(state.snapshot().await.peers[0].diagnostic, None);
    }
}
