use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use quinn::{Connection, Endpoint, SendStream, VarInt};
use subtle::ConstantTimeEq as _;
use tokio::sync::mpsc::{self, Receiver, Sender};
use tokio::task::JoinHandle;
use tokio::time::{interval, timeout, MissedTickBehavior};

use crate::invite::Invite;
use crate::protocol::{
    is_usable_host_ip, read_frame, validate_forwarded_packet, write_frame, ClientControl, PeerInfo,
    ServerControl, DEFAULT_MTU, MAX_NAME_CHARS, PROTOCOL_VERSION,
};
use crate::tls::{self, TlsIdentity};
use crate::topology::{TopologyAggregator, TopologyNeighbor, TopologyRosterEntry};
use crate::util::{hex_decode, hex_encode, now_ms, sanitize_name};

const REGISTER_TIMEOUT: Duration = Duration::from_secs(12);
const MAX_PENDING_HANDSHAKES: usize = 4096;
/// Bounded per-peer outbound control queue. A slow reader can miss roster
/// notifications, but cannot grow hub memory without bound.
const PEER_CONTROL_QUEUE: usize = 1280;
const TOPOLOGY_CHUNK_RAW: usize = 32 * 1024;
const TOPOLOGY_MAX_SERIALIZED: usize = 16 * 1024 * 1024;

/// Outcome of reserving a peer slot while holding the hub roster lock.
type Admission = std::result::Result<
    (Ipv4Addr, u64, PeerInfo, Receiver<ServerControl>),
    (&'static str, &'static str),
>;

#[derive(Clone)]
pub struct HubConfig {
    pub network_name: String,
    pub network_id: [u8; 16],
    pub network_key: [u8; 32],
    pub hub_cert_der: Vec<u8>,
    pub hub_key_der: Vec<u8>,
    pub subnet_base: Ipv4Addr,
    pub prefix_len: u8,
    pub mtu: u16,
    pub max_peers: usize,
    /// Address-room mode used by the hosting CLI: knowing the hub endpoint is
    /// sufficient to enroll. Invite-mode hubs keep the network key check.
    pub open_join: bool,
    /// How often the hub refreshes P2P candidates and pushes an idempotent
    /// roster to clients that opted into `roster_refresh`.
    pub roster_refresh_interval: Duration,
}

impl HubConfig {
    pub fn new(
        network_name: impl Into<String>,
        network_id: [u8; 16],
        network_key: [u8; 32],
        identity: &TlsIdentity,
    ) -> Self {
        Self {
            network_name: network_name.into(),
            network_id,
            network_key,
            hub_cert_der: identity.cert_der.clone(),
            hub_key_der: identity.key_der.clone(),
            subnet_base: Ipv4Addr::new(10, 66, 0, 0),
            prefix_len: 16,
            mtu: DEFAULT_MTU,
            max_peers: 253,
            open_join: false,
            roster_refresh_interval: Duration::from_secs(30),
        }
    }

    /// Build a server config from an invite plus the private key stored by
    /// `radrust server init`.
    pub fn from_invite(invite: &Invite, hub_key_der: Vec<u8>) -> Result<Self> {
        invite.validate()?;
        Ok(Self {
            network_name: invite.network_name.clone(),
            network_id: invite.network_id_bytes()?,
            network_key: invite.network_key_bytes()?,
            hub_cert_der: invite.certificate_bytes()?,
            hub_key_der,
            subnet_base: Ipv4Addr::new(10, 66, 0, 0),
            prefix_len: 16,
            mtu: DEFAULT_MTU,
            max_peers: 253,
            open_join: false,
            roster_refresh_interval: Duration::from_secs(30),
        })
    }

    pub fn invite_token(&self, endpoint: &str) -> Result<String> {
        use base64::engine::general_purpose::URL_SAFE_NO_PAD;
        use base64::Engine as _;
        Invite {
            version: 1,
            network_name: self.network_name.clone(),
            network_id: hex_encode(&self.network_id),
            network_key: hex_encode(&self.network_key),
            hub_endpoint: endpoint.to_string(),
            hub_cert_der: URL_SAFE_NO_PAD.encode(&self.hub_cert_der),
        }
        .encode()
    }
}

struct PeerRecord {
    info: PeerInfo,
    session_id: u64,
    /// New clients understand periodic idempotent PeerList updates; old
    /// protocol-v2 clients do not receive them.
    roster_refresh: bool,
    topology_v1: bool,
    topology_chunked_v1: bool,
    health_v1: bool,
    topology_watch: bool,
    conn: Connection,
    tx: Sender<ServerControl>,
}

struct HubShared {
    config: HubConfig,
    peers: Mutex<HashMap<u32, PeerRecord>>,
    next_session: AtomicU64,
    pending_handshakes: AtomicU64,
    topology: Mutex<TopologyHubState>,
    port_checks: Mutex<HashMap<(u32, u32, u64), Instant>>,
}

const PORT_CHECK_TTL: Duration = Duration::from_secs(5);
const PORT_CHECKS_MAX: usize = 2048;
const PORT_CHECKS_PER_REQUESTER: usize = 16;

#[derive(Default)]
struct TopologyHubState {
    aggregator: TopologyAggregator,
    /// Session IDs currently viewing the graph in this room.
    watchers: HashSet<u64>,
    dirty: bool,
    revision: u64,
    next_transfer: u64,
}

/// A bound hub endpoint and its accept loop. Drop or call `shutdown` to close.
pub struct HubRuntime {
    pub endpoint: Endpoint,
    pub local_addr: SocketAddr,
    task: JoinHandle<()>,
    refresh_task: JoinHandle<()>,
    topology_task: JoinHandle<()>,
    shared: Arc<HubShared>,
}

impl HubRuntime {
    pub fn peer_count(&self) -> usize {
        self.shared.peers.lock().map(|p| p.len()).unwrap_or(0)
    }

    pub fn config(&self) -> &HubConfig {
        &self.shared.config
    }

    pub async fn shutdown(self) {
        self.endpoint
            .close(VarInt::from_u32(0), b"hub shutting down");
        let _ = timeout(Duration::from_secs(3), self.endpoint.wait_idle()).await;
        self.task.abort();
        let _ = self.task.await;
        self.refresh_task.abort();
        let _ = self.refresh_task.await;
        self.topology_task.abort();
        let _ = self.topology_task.await;
    }
}

/// Bind a multi-tenant-unaware (one virtual network per hub) relay endpoint.
/// The caller chooses the listen address, so tests can use `127.0.0.1:0`.
pub async fn bind_hub(config: HubConfig, listen: SocketAddr) -> Result<HubRuntime> {
    if config.prefix_len > 30 || config.prefix_len < 8 {
        bail!("prefix length must be between 8 and 30");
    }
    let identity = TlsIdentity {
        cert_der: config.hub_cert_der.clone(),
        key_der: config.hub_key_der.clone(),
    };
    let server_config = tls::quic_server_config(&identity)?;
    let endpoint = Endpoint::server(server_config, listen)
        .with_context(|| format!("binding hub UDP endpoint {listen}"))?;
    let local_addr = endpoint.local_addr()?;
    let shared = Arc::new(HubShared {
        config,
        peers: Mutex::new(HashMap::new()),
        next_session: AtomicU64::new(1),
        pending_handshakes: AtomicU64::new(0),
        topology: Mutex::new(TopologyHubState::default()),
        port_checks: Mutex::new(HashMap::new()),
    });
    let accept_shared = shared.clone();
    let accept_endpoint = endpoint.clone();
    let task = tokio::spawn(async move {
        while let Some(incoming) = accept_endpoint.accept().await {
            let shared = accept_shared.clone();
            let pending = shared.pending_handshakes.fetch_add(1, Ordering::Relaxed) + 1;
            if pending > MAX_PENDING_HANDSHAKES as u64 {
                shared.pending_handshakes.fetch_sub(1, Ordering::Relaxed);
                incoming.refuse();
                continue;
            }
            tokio::spawn(async move {
                if let Err(err) = handle_connection(shared.clone(), incoming).await {
                    if std::env::var_os("RADRUST_DEBUG").is_some() {
                        eprintln!("[hub] connection ended: {err:#}");
                    }
                }
                shared.pending_handshakes.fetch_sub(1, Ordering::Relaxed);
            });
        }
    });
    let refresh_shared = shared.clone();
    let refresh_interval = shared.config.roster_refresh_interval;
    let refresh_task = tokio::spawn(async move {
        let mut ticker = interval(refresh_interval);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
        // The first tick completes immediately; registration already sends
        // the initial roster, so periodic pushes begin after one interval.
        ticker.tick().await;
        loop {
            ticker.tick().await;
            refresh_roster(&refresh_shared);
        }
    });
    let topology_shared = shared.clone();
    let topology_task = tokio::spawn(async move {
        let mut ticker = interval(Duration::from_millis(250));
        ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
        ticker.tick().await;
        loop {
            ticker.tick().await;
            publish_topology(&topology_shared, false);
        }
    });
    Ok(HubRuntime {
        endpoint,
        local_addr,
        task,
        refresh_task,
        topology_task,
        shared,
    })
}

async fn handle_connection(shared: Arc<HubShared>, incoming: quinn::Incoming) -> Result<()> {
    let conn = timeout(REGISTER_TIMEOUT, incoming)
        .await
        .context("incoming QUIC handshake timed out")??;
    let remote = conn.remote_address();
    let (send, mut recv) = timeout(REGISTER_TIMEOUT, conn.accept_bi())
        .await
        .context("client did not open control stream")??;
    let first: ClientControl = timeout(REGISTER_TIMEOUT, read_frame(&mut recv))
        .await
        .context("client did not register in time")??;

    let ClientControl::Register {
        protocol,
        network_id,
        network_key,
        display_name,
        requested_ip,
        p2p_pubkey,
        p2p_cert_der,
        roster_refresh,
        topology_v1,
        topology_chunked_v1,
        health_v1,
    } = first
    else {
        reject(
            send,
            conn,
            "protocol",
            "first control frame must be register",
        )
        .await;
        return Ok(());
    };

    if protocol != PROTOCOL_VERSION {
        reject(
            send,
            conn,
            "unsupported_protocol",
            "this hub speaks RadRust protocol version 2",
        )
        .await;
        return Ok(());
    }

    let supplied_id = hex_decode(&network_id).unwrap_or_default();
    let id_ok = supplied_id.len() == shared.config.network_id.len()
        && bool::from(supplied_id.ct_eq(&shared.config.network_id));
    let supplied_key = hex_decode(&network_key).unwrap_or_default();
    let key_ok = supplied_key.len() == shared.config.network_key.len()
        && bool::from(supplied_key.ct_eq(&shared.config.network_key));
    if !shared.config.open_join && !(id_ok && key_ok) {
        reject(
            send,
            conn,
            "unauthorized",
            "this invite does not belong to the hub's network",
        )
        .await;
        return Ok(());
    }

    let name = sanitize_name(&display_name, MAX_NAME_CHARS);
    if name.is_empty() {
        reject(send, conn, "invalid_name", "display name must not be empty").await;
        return Ok(());
    }
    let requested = requested_ip.and_then(|s| s.parse::<Ipv4Addr>().ok());
    // Never hold the std::sync::Mutex guard across an await. Admission either
    // yields the registered record or a rejection to send after unlocking.
    let admission: Admission = {
        let mut peers = shared
            .peers
            .lock()
            .map_err(|_| anyhow::anyhow!("hub lock poisoned"))?;
        if peers.len() >= shared.config.max_peers {
            Err(("network_full", "the virtual network is full"))
        } else if let Some(ip) = allocate_ip(&shared.config, &peers, requested) {
            let connected_at_ms = now_ms();
            let info = PeerInfo {
                ip: ip.to_string(),
                name: name.clone(),
                connected_at_ms,
                p2p_addr: if p2p_pubkey.is_some() && p2p_cert_der.is_some() {
                    Some(remote.to_string())
                } else {
                    None
                },
                p2p_pubkey,
                p2p_cert_der,
            };
            let session_id = shared.next_session.fetch_add(1, Ordering::Relaxed);
            let (tx, rx) = mpsc::channel(PEER_CONTROL_QUEUE);
            // Queue the acknowledged state before inserting the peer, so the
            // writer emits RegisterOk -> PeerList -> later events in that order.
            let _ = tx.try_send(ServerControl::RegisterOk {
                assigned_ip: ip.to_string(),
                prefix_len: shared.config.prefix_len,
                mtu: shared.config.mtu,
                hub_name: shared.config.network_name.clone(),
                server_time_ms: connected_at_ms,
                network_id: Some(hex_encode(&shared.config.network_id)),
                subnet_base: Some(shared.config.subnet_base.to_string()),
                topology_v1: true,
                health_v1: true,
                topology_chunked_v1,
            });
            let mut list: Vec<PeerInfo> = peers.values().map(|p| p.info.clone()).collect();
            list.push(info.clone());
            list.sort_by_key(|p| p.ip.parse::<u32>().unwrap_or(0));
            let _ = tx.try_send(ServerControl::PeerList { peers: list });
            peers.insert(
                u32::from(ip),
                PeerRecord {
                    info: info.clone(),
                    session_id,
                    roster_refresh,
                    topology_v1,
                    topology_chunked_v1,
                    health_v1,
                    topology_watch: false,
                    conn: conn.clone(),
                    tx,
                },
            );
            Ok((ip, session_id, info, rx))
        } else {
            Err(("network_full", "no virtual addresses are available"))
        }
    };
    let (assigned_ip, session_id, info, rx) = match admission {
        Ok(admitted) => admitted,
        Err((code, message)) => {
            reject(send, conn, code, message).await;
            return Ok(());
        }
    };
    notify_others(
        &shared,
        u32::from(assigned_ip),
        ServerControl::PeerJoined { peer: info },
    );
    eprintln!("[hub] + {name} ({assigned_ip}) from {remote}");
    tokio::spawn(peer_writer(send, rx, conn.clone()));
    let topology_active = {
        let mut topology = shared.topology.lock().unwrap_or_else(|e| e.into_inner());
        let active = !topology.watchers.is_empty();
        if active {
            topology.dirty = true;
        }
        active
    };
    if topology_v1 && topology_active {
        let tx = shared.peers.lock().ok().and_then(|peers| {
            peers
                .get(&u32::from(assigned_ip))
                .filter(|p| p.session_id == session_id)
                .map(|p| p.tx.clone())
        });
        if let Some(tx) = tx {
            let _ = tx.try_send(ServerControl::TopologyWatch { enabled: true });
        }
    }

    let datagram_task = {
        let shared = shared.clone();
        let conn = conn.clone();
        tokio::spawn(async move { datagram_loop(shared, conn, assigned_ip).await })
    };

    let mut topology_bucket = ReportBucket::new();
    let mut port_bucket = ReportBucket::new();
    // Remaining reliable client frames are P2P latency probes/replies or
    // optional ephemeral topology telemetry from capable clients.
    // Datagrams are handled independently on the same QUIC connection.
    loop {
        match read_frame::<_, ClientControl>(&mut recv).await {
            Ok(ClientControl::Ping { to_ip, nonce }) => {
                if let Ok(target_key) = to_ip.parse::<Ipv4Addr>().map(u32::from) {
                    let target = shared
                        .peers
                        .lock()
                        .ok()
                        .and_then(|peers| peers.get(&target_key).map(|peer| peer.tx.clone()));
                    if let Some(tx) = target {
                        let _ = tx.try_send(ServerControl::Ping {
                            from_ip: assigned_ip.to_string(),
                            nonce,
                        });
                    }
                }
            }
            Ok(ClientControl::PingReply { to_ip, nonce }) => {
                if let Ok(target_key) = to_ip.parse::<Ipv4Addr>().map(u32::from) {
                    let target = shared
                        .peers
                        .lock()
                        .ok()
                        .and_then(|peers| peers.get(&target_key).map(|peer| peer.tx.clone()));
                    if let Some(tx) = target {
                        let _ = tx.try_send(ServerControl::PingReply {
                            from_ip: assigned_ip.to_string(),
                            nonce,
                        });
                    }
                }
            }
            Ok(ClientControl::TopologyWatch { enabled }) => {
                if topology_v1 {
                    handle_topology_watch(&shared, assigned_ip, session_id, enabled);
                }
            }
            Ok(ClientControl::TopologyReport {
                seq,
                neighbors,
                p2p_enabled,
                wintun_ready,
            }) => {
                if topology_v1 && topology_bucket.allow(Instant::now()) {
                    handle_topology_report(
                        &shared,
                        assigned_ip,
                        seq,
                        &neighbors,
                        p2p_enabled,
                        wintun_ready,
                    );
                }
            }
            Ok(ClientControl::PortCheckRequest {
                to_ip,
                request_id,
                port,
            }) if health_v1 => {
                if port != 0 && port_bucket.allow(Instant::now()) {
                    if let Ok(target_ip) = to_ip.parse::<Ipv4Addr>() {
                        if target_ip != assigned_ip {
                            let target = shared.peers.lock().ok().and_then(|peers| {
                                peers
                                    .get(&u32::from(target_ip))
                                    .filter(|peer| peer.health_v1)
                                    .map(|peer| peer.tx.clone())
                            });
                            if let Some(tx) = target {
                                if tx
                                    .try_send(ServerControl::PortCheckRequest {
                                        from_ip: assigned_ip.to_string(),
                                        request_id,
                                        port,
                                    })
                                    .is_ok()
                                {
                                    let now = Instant::now();
                                    let mut pending = shared
                                        .port_checks
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner());
                                    pending.retain(|_, expires| *expires > now);
                                    let requester = u32::from(assigned_ip);
                                    let per_requester = pending
                                        .keys()
                                        .filter(|(from, _, _)| *from == requester)
                                        .count();
                                    if pending.len() < PORT_CHECKS_MAX
                                        && per_requester < PORT_CHECKS_PER_REQUESTER
                                    {
                                        pending.insert(
                                            (requester, u32::from(target_ip), request_id),
                                            now + PORT_CHECK_TTL,
                                        );
                                    } else {
                                        // Bounded registry: a request that could not be tracked gets no reply channel.
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Ok(ClientControl::PortCheckReply {
                to_ip,
                request_id,
                listener,
            }) if health_v1 => {
                if port_bucket.allow(Instant::now()) {
                    if let Ok(requester_ip) = to_ip.parse::<Ipv4Addr>() {
                        let key = (u32::from(requester_ip), u32::from(assigned_ip), request_id);
                        let authorized = {
                            let now = Instant::now();
                            let mut pending =
                                shared.port_checks.lock().unwrap_or_else(|e| e.into_inner());
                            pending.retain(|_, expires| *expires > now);
                            pending.remove(&key).is_some()
                        };
                        if authorized {
                            let target = shared.peers.lock().ok().and_then(|peers| {
                                peers
                                    .get(&u32::from(requester_ip))
                                    .filter(|peer| peer.health_v1)
                                    .map(|peer| peer.tx.clone())
                            });
                            if let Some(tx) = target {
                                let _ = tx.try_send(ServerControl::PortCheckReply {
                                    from_ip: assigned_ip.to_string(),
                                    request_id,
                                    listener,
                                });
                            }
                        }
                    }
                }
            }
            Ok(ClientControl::PortCheckRequest { .. })
            | Ok(ClientControl::PortCheckReply { .. }) => {}
            Ok(ClientControl::Register { .. }) => break,
            Err(_) => break,
        }
    }

    datagram_task.abort();
    let _ = datagram_task.await;

    let removed = {
        let mut peers = shared.peers.lock().ok();
        peers.as_mut().and_then(|peers| {
            let key = u32::from(assigned_ip);
            if peers.get(&key).is_some_and(|p| p.session_id == session_id) {
                peers.remove(&key)
            } else {
                None
            }
        })
    };
    if let Some(record) = removed {
        eprintln!("[hub] - {} ({assigned_ip})", record.info.name);
        let watch_changed = handle_topology_leave(&shared, assigned_ip, session_id, &record);
        if let Some(enabled) = watch_changed {
            notify_topology_capable(&shared, enabled);
        }
        broadcast(
            &shared,
            ServerControl::PeerLeft {
                ip: record.info.ip,
                name: record.info.name,
            },
        );
    }
    conn.close(VarInt::from_u32(0), b"bye");
    Ok(())
}

async fn reject(mut send: SendStream, conn: Connection, code: &'static str, message: &str) {
    let _ = write_frame(
        &mut send,
        &ServerControl::RegisterError {
            code: code.to_string(),
            message: message.to_string(),
        },
    )
    .await;
    let _ = send.finish();
    // Let the reliable error frame leave before closing the connection.
    tokio::time::sleep(Duration::from_millis(120)).await;
    conn.close(VarInt::from_u32(2), code.as_bytes());
}

async fn peer_writer(mut send: SendStream, mut rx: Receiver<ServerControl>, conn: Connection) {
    while let Some(message) = rx.recv().await {
        if write_frame(&mut send, &message).await.is_err() {
            conn.close(VarInt::from_u32(3), b"control stream write failed");
            return;
        }
    }
    let _ = send.finish();
}

fn allocate_ip(
    config: &HubConfig,
    peers: &HashMap<u32, PeerRecord>,
    requested: Option<Ipv4Addr>,
) -> Option<Ipv4Addr> {
    if let Some(ip) = requested {
        if is_usable_host_ip(ip, config.subnet_base, config.prefix_len)
            && !peers.contains_key(&u32::from(ip))
        {
            return Some(ip);
        }
    }
    let host_bits = 32u32 - config.prefix_len as u32;
    let host_count = ((1u64 << host_bits) - 2).min(65534) as u32;
    let base = u32::from(config.subnet_base) & crate::protocol::prefix_mask(config.prefix_len);
    for offset in 1..=host_count {
        let candidate = Ipv4Addr::from(base | offset);
        if !peers.contains_key(&u32::from(candidate)) {
            return Some(candidate);
        }
    }
    None
}

/// Periodic candidate refresh. `conn.remote_address()` is the hub's current
/// observed NAT mapping for this peer's QUIC connection; if it migrated, the
/// refreshed address is included in the next roster. Only clients that
/// advertised `roster_refresh` receive these idempotent pushes, so older
/// protocol-v2 clients keep their exact previous behavior.
fn refresh_roster(shared: &Arc<HubShared>) {
    let (peers, targets) = {
        let Ok(mut guard) = shared.peers.lock() else {
            return;
        };
        for peer in guard.values_mut() {
            if peer.info.p2p_addr.is_some() {
                let current = peer.conn.remote_address().to_string();
                if peer.info.p2p_addr.as_deref() != Some(current.as_str()) {
                    peer.info.p2p_addr = Some(current);
                }
            }
        }
        let mut list: Vec<PeerInfo> = guard.values().map(|p| p.info.clone()).collect();
        list.sort_by_key(|p| p.ip.parse::<u32>().unwrap_or(0));
        let targets: Vec<Sender<ServerControl>> = guard
            .values()
            .filter(|p| p.roster_refresh)
            .map(|p| p.tx.clone())
            .collect();
        (list, targets)
    };
    if targets.is_empty() {
        return;
    }
    let event = ServerControl::PeerList { peers };
    for tx in targets {
        // Bounded try_send: a slow client skips this refresh just like any
        // other roster notification and will be refreshed on the next tick.
        let _ = tx.try_send(event.clone());
    }
}

fn notify_others(shared: &Arc<HubShared>, new_key: u32, event: ServerControl) {
    let targets: Vec<Sender<ServerControl>> = shared
        .peers
        .lock()
        .map(|peers| {
            peers
                .iter()
                .filter(|(key, _)| **key != new_key)
                .map(|(_, p)| p.tx.clone())
                .collect()
        })
        .unwrap_or_default();
    for tx in targets {
        let _ = tx.try_send(event.clone());
    }
}

fn broadcast(shared: &Arc<HubShared>, event: ServerControl) {
    let targets: Vec<Sender<ServerControl>> = shared
        .peers
        .lock()
        .map(|peers| peers.values().map(|p| p.tx.clone()).collect())
        .unwrap_or_default();
    for tx in targets {
        let _ = tx.try_send(event.clone());
    }
}

/// Bounded burst limiter for topology reports on one authenticated connection.
struct ReportBucket {
    tokens: f64,
    last: Instant,
}

impl ReportBucket {
    fn new() -> Self {
        Self {
            tokens: 8.0,
            last: Instant::now(),
        }
    }

    fn allow(&mut self, now: Instant) -> bool {
        let elapsed = now.saturating_duration_since(self.last).as_secs_f64();
        self.last = now;
        self.tokens = (self.tokens + elapsed * 8.0).min(8.0);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

fn topology_roster(shared: &Arc<HubShared>) -> Vec<TopologyRosterEntry> {
    let Ok(peers) = shared.peers.lock() else {
        return Vec::new();
    };
    peers
        .values()
        .filter_map(|peer| {
            Some(TopologyRosterEntry {
                ip: peer.info.ip.parse::<Ipv4Addr>().ok()?,
                name: peer.info.name.clone(),
                connected_at_ms: peer.info.connected_at_ms,
                telemetry: peer.topology_v1,
            })
        })
        .collect()
}

fn notify_topology_capable(shared: &Arc<HubShared>, enabled: bool) {
    let targets: Vec<Sender<ServerControl>> = shared
        .peers
        .lock()
        .map(|peers| {
            peers
                .values()
                .filter(|peer| peer.topology_v1)
                .map(|peer| peer.tx.clone())
                .collect()
        })
        .unwrap_or_default();
    for tx in targets {
        let _ = tx.try_send(ServerControl::TopologyWatch { enabled });
    }
}

fn handle_topology_watch(
    shared: &Arc<HubShared>,
    assigned_ip: Ipv4Addr,
    session_id: u64,
    enabled: bool,
) {
    let change = {
        let mut topology = shared.topology.lock().unwrap_or_else(|e| e.into_inner());
        if enabled {
            let was_idle = topology.watchers.is_empty();
            topology.watchers.insert(session_id);
            if was_idle {
                topology.aggregator.clear();
                topology.dirty = true;
            }
            was_idle.then_some(true)
        } else {
            let removed = topology.watchers.remove(&session_id);
            if removed && topology.watchers.is_empty() {
                topology.aggregator.clear();
                topology.dirty = false;
                Some(false)
            } else {
                None
            }
        }
    };
    if let Ok(mut peers) = shared.peers.lock() {
        if let Some(peer) = peers.get_mut(&u32::from(assigned_ip)) {
            if peer.session_id == session_id {
                peer.topology_watch = enabled;
            }
        }
    }
    if let Some(enabled) = change {
        notify_topology_capable(shared, enabled);
    }
}

fn handle_topology_report(
    shared: &Arc<HubShared>,
    assigned_ip: Ipv4Addr,
    seq: u64,
    neighbors: &[TopologyNeighbor],
    p2p_enabled: Option<bool>,
    wintun_ready: Option<bool>,
) {
    let watched = shared
        .topology
        .lock()
        .map(|topology| !topology.watchers.is_empty())
        .unwrap_or(false);
    if !watched {
        return;
    }
    let roster = topology_roster(shared);
    let mut topology = shared.topology.lock().unwrap_or_else(|e| e.into_inner());
    if topology.watchers.is_empty() {
        return;
    }
    if topology.aggregator.accept_report_with_health(
        assigned_ip,
        seq,
        neighbors,
        &roster,
        Instant::now(),
        p2p_enabled,
        wintun_ready,
    ) {
        topology.dirty = true;
    }
}

fn handle_topology_leave(
    shared: &Arc<HubShared>,
    assigned_ip: Ipv4Addr,
    session_id: u64,
    record: &PeerRecord,
) -> Option<bool> {
    let mut topology = shared.topology.lock().unwrap_or_else(|e| e.into_inner());
    topology.aggregator.remove_peer(assigned_ip);
    let was_watcher = record.topology_watch && topology.watchers.remove(&session_id);
    if topology.watchers.is_empty() {
        topology.aggregator.clear();
        topology.dirty = false;
        was_watcher.then_some(false)
    } else {
        topology.dirty = true;
        None
    }
}

/// Build and fan out a fresh snapshot only when watched state changed. Runs on
/// the hub timer and never holds roster/topology locks while sending frames.
fn publish_topology(shared: &Arc<HubShared>, force: bool) {
    let watchers = shared
        .topology
        .lock()
        .map(|topology| topology.watchers.clone())
        .unwrap_or_default();
    if watchers.is_empty() {
        return;
    }
    let (roster, legacy_targets, chunk_targets) = {
        let Ok(peers) = shared.peers.lock() else {
            return;
        };
        let roster: Vec<TopologyRosterEntry> = peers
            .values()
            .filter_map(|peer| {
                Some(TopologyRosterEntry {
                    ip: peer.info.ip.parse::<Ipv4Addr>().ok()?,
                    name: peer.info.name.clone(),
                    connected_at_ms: peer.info.connected_at_ms,
                    telemetry: peer.topology_v1,
                })
            })
            .collect();
        let mut legacy = Vec::new();
        let mut chunked = Vec::new();
        for peer in peers
            .values()
            .filter(|peer| watchers.contains(&peer.session_id) && peer.topology_v1)
        {
            if peer.topology_chunked_v1 {
                chunked.push(peer.tx.clone());
            } else {
                legacy.push(peer.tx.clone());
            }
        }
        (roster, legacy, chunked)
    };
    if legacy_targets.is_empty() && chunk_targets.is_empty() {
        return;
    }
    let (snapshot, revision, transfer_id) = {
        let mut topology = shared.topology.lock().unwrap_or_else(|e| e.into_inner());
        if !topology.dirty && !force {
            return;
        }
        topology.dirty = false;
        topology.revision = topology.revision.wrapping_add(1).max(1);
        topology.next_transfer = topology.next_transfer.wrapping_add(1).max(1);
        (
            topology
                .aggregator
                .snapshot(&roster, Instant::now(), topology.revision, now_ms()),
            topology.revision,
            topology.next_transfer,
        )
    };
    if !legacy_targets.is_empty() {
        let event = ServerControl::TopologySnapshot {
            snapshot: snapshot.clone(),
        };
        // Legacy viewers cannot reassemble chunks. Never hand the writer a frame
        // it will reject by closing the whole viewer connection.
        if serde_json::to_vec(&event)
            .is_ok_and(|bytes| bytes.len() <= crate::protocol::MAX_CONTROL_FRAME)
        {
            for tx in legacy_targets {
                let _ = tx.try_send(event.clone());
            }
        }
    }
    if chunk_targets.is_empty() {
        return;
    }
    let raw = match serde_json::to_vec(&snapshot) {
        Ok(raw) if raw.len() <= TOPOLOGY_MAX_SERIALIZED => raw,
        Ok(raw) => {
            let message = format!("Снимок комнаты слишком велик для передачи: {} байт (лимит {}). Уменьшите комнату или число участников.", raw.len(), TOPOLOGY_MAX_SERIALIZED);
            for tx in chunk_targets {
                let _ = tx.try_send(ServerControl::TopologyTransferError {
                    message: message.clone(),
                });
            }
            return;
        }
        Err(error) => {
            for tx in chunk_targets {
                let _ = tx.try_send(ServerControl::TopologyTransferError {
                    message: format!("Не удалось сериализовать топологию: {error}"),
                });
            }
            return;
        }
    };
    let total = raw.len().div_ceil(TOPOLOGY_CHUNK_RAW) as u32;
    let total_bytes = raw.len() as u32;
    let mut queue_full = false;
    for (index, chunk) in raw.chunks(TOPOLOGY_CHUNK_RAW).enumerate() {
        let event = ServerControl::TopologySnapshotChunk {
            transfer_id,
            revision,
            generated_at_ms: snapshot.generated_at_ms,
            index: index as u32,
            total,
            total_bytes,
            data: BASE64_STANDARD.encode(chunk),
        };
        let mut delivered = false;
        for tx in &chunk_targets {
            match tx.try_send(event.clone()) {
                Ok(()) => delivered = true,
                Err(mpsc::error::TrySendError::Full(_)) => queue_full = true,
                Err(mpsc::error::TrySendError::Closed(_)) => {}
            }
        }
        if !delivered {
            queue_full = true;
            break;
        }
    }
    if queue_full {
        // A slow viewer misses this revision. Mark dirty so the next tick offers
        // a fresh transfer instead of blocking hub or growing an unbounded queue.
        if let Ok(mut topology) = shared.topology.lock() {
            topology.dirty = true;
        }
    }
}

async fn datagram_loop(shared: Arc<HubShared>, conn: Connection, assigned_ip: Ipv4Addr) {
    loop {
        let packet = match conn.read_datagram().await {
            Ok(packet) => packet,
            Err(_) => break,
        };
        let Ok(destination) = validate_forwarded_packet(
            &packet,
            assigned_ip,
            shared.config.subnet_base,
            shared.config.prefix_len,
        ) else {
            continue;
        };
        let target = shared
            .peers
            .lock()
            .ok()
            .and_then(|peers| peers.get(&u32::from(destination)).map(|p| p.conn.clone()));
        if let Some(target) = target {
            // Unreliable on purpose: a full send buffer or a path-MTU mismatch
            // drops this packet, just like a congested Ethernet NIC.
            let _ = target.send_datagram(packet);
        }
    }
}
