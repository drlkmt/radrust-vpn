use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{bail, Context, Result};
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
use crate::util::{hex_decode, hex_encode, now_ms, sanitize_name};

const REGISTER_TIMEOUT: Duration = Duration::from_secs(12);
const MAX_PENDING_HANDSHAKES: usize = 4096;
/// Bounded per-peer outbound control queue. A slow reader can miss roster
/// notifications, but cannot grow hub memory without bound.
const PEER_CONTROL_QUEUE: usize = 256;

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
    conn: Connection,
    tx: Sender<ServerControl>,
}

struct HubShared {
    config: HubConfig,
    peers: Mutex<HashMap<u32, PeerRecord>>,
    next_session: AtomicU64,
    pending_handshakes: AtomicU64,
}

/// A bound hub endpoint and its accept loop. Drop or call `shutdown` to close.
pub struct HubRuntime {
    pub endpoint: Endpoint,
    pub local_addr: SocketAddr,
    task: JoinHandle<()>,
    refresh_task: JoinHandle<()>,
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
    Ok(HubRuntime {
        endpoint,
        local_addr,
        task,
        refresh_task,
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

    let datagram_task = {
        let shared = shared.clone();
        let conn = conn.clone();
        tokio::spawn(async move { datagram_loop(shared, conn, assigned_ip).await })
    };

    // Remaining reliable client frames are P2P latency probes/replies.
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
