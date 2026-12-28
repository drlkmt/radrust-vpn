use std::net::Ipv4Addr;

use anyhow::{bail, Context, Result};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::ports::PortListenerState;
use crate::topology::{TopologyNeighbor, TopologySnapshot};

/// Version 2 is the roster/P2P/latency-only wire protocol.
pub const PROTOCOL_VERSION: u16 = 2;
pub const DEFAULT_MTU: u16 = 1200;
pub const MAX_CONTROL_FRAME: usize = 64 * 1024;
pub const MAX_NAME_CHARS: usize = 32;
pub const MAX_NETWORK_NAME_CHARS: usize = 64;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientControl {
    Register {
        protocol: u16,
        network_id: String,
        network_key: String,
        display_name: String,
        requested_ip: Option<String>,
        /// Ephemeral Ed25519 public key (hex) used to authenticate direct P2P.
        #[serde(default)]
        p2p_pubkey: Option<String>,
        /// Self-signed TLS certificate for the client's direct QUIC listener.
        #[serde(default)]
        p2p_cert_der: Option<String>,
        /// Opt-in for periodic roster/P2P-candidate refreshes. Old clients
        /// omit this field; old hubs ignore the unknown field.
        #[serde(default)]
        roster_refresh: bool,
        /// Opt-in for ephemeral topology telemetry. Old hubs ignore the field.
        #[serde(default)]
        topology_v1: bool,
        /// v0.5 viewer accepts chunked topology snapshots (never sent to legacy viewers).
        #[serde(default)]
        topology_chunked_v1: bool,
        /// v0.4 health metadata and explicit TCP port requests. Old hubs ignore it.
        #[serde(default)]
        health_v1: bool,
    },
    /// Ask the hub to deliver a latency probe to another virtual IP.
    Ping { to_ip: String, nonce: u64 },
    /// Answer a latency probe received from another participant.
    PingReply { to_ip: String, nonce: u64 },
    /// Viewer asks the hub to collect topology reports while its graph is open.
    TopologyWatch { enabled: bool },
    /// Ephemeral self-report from a topology-capable client while somebody watches.
    TopologyReport {
        seq: u64,
        neighbors: Vec<TopologyNeighbor>,
        #[serde(default)]
        p2p_enabled: Option<bool>,
        #[serde(default)]
        wintun_ready: Option<bool>,
    },
    /// Viewer asks a health_v1 target to inspect one local TCP listening port.
    PortCheckRequest {
        to_ip: String,
        request_id: u64,
        port: u16,
    },
    /// Target returns only the listener state for that port, never PIDs/names.
    PortCheckReply {
        to_ip: String,
        request_id: u64,
        listener: PortListenerState,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PeerInfo {
    pub ip: String,
    pub name: String,
    pub connected_at_ms: u64,
    #[serde(default)]
    pub p2p_addr: Option<String>,
    #[serde(default)]
    pub p2p_pubkey: Option<String>,
    #[serde(default)]
    pub p2p_cert_der: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerControl {
    RegisterOk {
        assigned_ip: String,
        prefix_len: u8,
        mtu: u16,
        hub_name: String,
        server_time_ms: u64,
        /// Actual room identity. Older invite-mode hubs omit these fields.
        #[serde(default)]
        network_id: Option<String>,
        #[serde(default)]
        subnet_base: Option<String>,
        /// Hub accepts topology_v1 frames. Old clients ignore unknown fields;
        /// old hubs omit it and new clients then stay in local-only mode.
        #[serde(default)]
        topology_v1: bool,
        /// Hub routes health_v1 port checks and understands v0.4 health fields.
        #[serde(default)]
        health_v1: bool,
        /// Hub can send chunked snapshots to this viewer when topology_chunked_v1 was offered.
        #[serde(default)]
        topology_chunked_v1: bool,
    },
    RegisterError {
        code: String,
        message: String,
    },
    PeerList {
        peers: Vec<PeerInfo>,
    },
    PeerJoined {
        peer: PeerInfo,
    },
    PeerLeft {
        ip: String,
        name: String,
    },
    /// Relay path latency probe: hub -> target participant.
    Ping {
        from_ip: String,
        nonce: u64,
    },
    /// Relay path latency reply: hub -> original requester.
    PingReply {
        from_ip: String,
        nonce: u64,
    },
    /// Hub tells capable clients to start/stop sending self-reports.
    TopologyWatch {
        enabled: bool,
    },
    /// Aggregated ephemeral topology, delivered only to active viewers.
    TopologySnapshot {
        snapshot: TopologySnapshot,
    },
    /// One bounded base64 chunk of a JSON snapshot. Only chunk-capable viewers receive these.
    TopologySnapshotChunk {
        transfer_id: u64,
        revision: u64,
        generated_at_ms: u64,
        index: u32,
        total: u32,
        total_bytes: u32,
        data: String,
    },
    /// The hub could not prepare a safe snapshot; the viewer keeps its control connection.
    TopologyTransferError {
        message: String,
    },
    /// Hub -> target: inspect one local TCP port for another participant.
    PortCheckRequest {
        from_ip: String,
        request_id: u64,
        port: u16,
    },
    /// Hub -> original requester: target listener state or Unknown if unavailable.
    PortCheckReply {
        from_ip: String,
        request_id: u64,
        listener: PortListenerState,
    },
}

/// Length-prefixed JSON frame on a reliable QUIC stream.
pub async fn read_frame<R, T>(reader: &mut R) -> Result<T>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    let mut header = [0u8; 4];
    reader
        .read_exact(&mut header)
        .await
        .context("reading frame length")?;
    let len = u32::from_be_bytes(header) as usize;
    if len == 0 || len > MAX_CONTROL_FRAME {
        bail!("invalid control frame length: {len}");
    }
    let mut body = vec![0u8; len];
    reader
        .read_exact(&mut body)
        .await
        .context("reading frame body")?;
    serde_json::from_slice(&body).context("decoding control frame")
}

pub async fn write_frame<W, T>(writer: &mut W, message: &T) -> Result<()>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let body = serde_json::to_vec(message)?;
    if body.is_empty() || body.len() > MAX_CONTROL_FRAME {
        bail!("control frame is too large");
    }
    writer.write_all(&(body.len() as u32).to_be_bytes()).await?;
    writer.write_all(&body).await?;
    writer.flush().await?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketDrop {
    TooShort,
    NotIpv4,
    BadHeaderLength,
    BadTotalLength,
    SourceMismatch,
    WrongSubnet,
    IsLoopback,
    DestinationMismatch,
    SourceOutsideSubnet,
}

impl std::fmt::Display for PacketDrop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Self::TooShort => "shorter than an IPv4 header",
            Self::NotIpv4 => "not an IPv4 packet",
            Self::BadHeaderLength => "invalid IPv4 IHL",
            Self::BadTotalLength => "invalid IPv4 total length",
            Self::SourceMismatch => "source address does not match the registered tunnel address",
            Self::WrongSubnet => "destination is outside the virtual network",
            Self::IsLoopback => "packet is addressed to the sender itself",
            Self::DestinationMismatch => "destination does not match our assigned virtual address",
            Self::SourceOutsideSubnet => "source is outside the virtual network",
        };
        f.write_str(text)
    }
}

/// Client-side defense-in-depth check for a packet decrypted from the hub.
/// Only accept IPv4 traffic from another host in our virtual subnet addressed
/// exactly to our assigned address.
pub fn validate_incoming_packet(
    packet: &[u8],
    assigned_destination: Ipv4Addr,
    subnet_base: Ipv4Addr,
    prefix_len: u8,
) -> std::result::Result<Ipv4Addr, PacketDrop> {
    if packet.len() < 20 {
        return Err(PacketDrop::TooShort);
    }
    if packet[0] >> 4 != 4 {
        return Err(PacketDrop::NotIpv4);
    }
    let ihl = ((packet[0] & 0x0f) as usize) * 4;
    if ihl < 20 || ihl > packet.len() {
        return Err(PacketDrop::BadHeaderLength);
    }
    let total_len = u16::from_be_bytes([packet[2], packet[3]]) as usize;
    if total_len < ihl || total_len > packet.len() {
        return Err(PacketDrop::BadTotalLength);
    }
    let source = Ipv4Addr::new(packet[12], packet[13], packet[14], packet[15]);
    let destination = Ipv4Addr::new(packet[16], packet[17], packet[18], packet[19]);
    if destination != assigned_destination {
        return Err(PacketDrop::DestinationMismatch);
    }
    if source == assigned_destination {
        return Err(PacketDrop::IsLoopback);
    }
    let mask = prefix_mask(prefix_len);
    if u32::from(source) & mask != u32::from(subnet_base) & mask {
        return Err(PacketDrop::SourceOutsideSubnet);
    }
    Ok(source)
}

pub fn prefix_mask(prefix_len: u8) -> u32 {
    if prefix_len == 0 {
        0
    } else if prefix_len >= 32 {
        u32::MAX
    } else {
        u32::MAX << (32 - prefix_len)
    }
}

/// Inspect (but never modify) an IPv4 packet before the hub forwards it.
///
/// The hub enforces source-address ownership at the network boundary: a
/// registered peer can only inject packets with its assigned address, and can
/// only reach addresses inside the virtual subnet. The destination still has
/// to be an online registered peer for the packet to leave the hub.
pub fn validate_forwarded_packet(
    packet: &[u8],
    assigned_source: Ipv4Addr,
    subnet_base: Ipv4Addr,
    prefix_len: u8,
) -> std::result::Result<Ipv4Addr, PacketDrop> {
    if packet.len() < 20 {
        return Err(PacketDrop::TooShort);
    }
    if packet[0] >> 4 != 4 {
        return Err(PacketDrop::NotIpv4);
    }
    let ihl = ((packet[0] & 0x0f) as usize) * 4;
    if ihl < 20 || ihl > packet.len() {
        return Err(PacketDrop::BadHeaderLength);
    }
    let total_len = u16::from_be_bytes([packet[2], packet[3]]) as usize;
    if total_len < ihl || total_len > packet.len() {
        return Err(PacketDrop::BadTotalLength);
    }
    let source = Ipv4Addr::new(packet[12], packet[13], packet[14], packet[15]);
    let destination = Ipv4Addr::new(packet[16], packet[17], packet[18], packet[19]);
    if source != assigned_source {
        return Err(PacketDrop::SourceMismatch);
    }
    if destination == assigned_source {
        return Err(PacketDrop::IsLoopback);
    }
    let mask = prefix_mask(prefix_len);
    if u32::from(destination) & mask != u32::from(subnet_base) & mask {
        return Err(PacketDrop::WrongSubnet);
    }
    Ok(destination)
}

pub fn is_usable_host_ip(ip: Ipv4Addr, subnet_base: Ipv4Addr, prefix_len: u8) -> bool {
    let mask = prefix_mask(prefix_len);
    let host_mask = !mask;
    let value = u32::from(ip);
    (value & mask) == (u32::from(subnet_base) & mask)
        && (value & host_mask) != 0
        && (value & host_mask) != host_mask
}

pub fn prefix_to_netmask(prefix_len: u8) -> Ipv4Addr {
    Ipv4Addr::from(prefix_mask(prefix_len))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(src: [u8; 4], dst: [u8; 4], payload: &[u8]) -> Vec<u8> {
        let total = 20 + payload.len();
        let mut p = vec![0u8; total];
        p[0] = 0x45;
        p[2..4].copy_from_slice(&(total as u16).to_be_bytes());
        p[8] = 64;
        p[9] = 17;
        p[12..16].copy_from_slice(&src);
        p[16..20].copy_from_slice(&dst);
        p[20..].copy_from_slice(payload);
        p
    }

    #[test]
    fn validates_source_and_subnet() {
        let base = Ipv4Addr::new(10, 66, 0, 0);
        let alice = Ipv4Addr::new(10, 66, 0, 2);
        let bob = Ipv4Addr::new(10, 66, 0, 3);
        assert_eq!(
            validate_forwarded_packet(
                &packet(alice.octets(), bob.octets(), b"hello"),
                alice,
                base,
                16
            ),
            Ok(bob)
        );
        assert_eq!(
            validate_forwarded_packet(
                &packet(bob.octets(), bob.octets(), b"spoof"),
                alice,
                base,
                16
            ),
            Err(PacketDrop::SourceMismatch)
        );
        assert_eq!(
            validate_forwarded_packet(
                &packet(alice.octets(), [8, 8, 8, 8], b"escape"),
                alice,
                base,
                16
            ),
            Err(PacketDrop::WrongSubnet)
        );
        assert_eq!(
            validate_forwarded_packet(
                &packet(alice.octets(), alice.octets(), b"loop"),
                alice,
                base,
                16
            ),
            Err(PacketDrop::IsLoopback)
        );
        assert_eq!(
            validate_forwarded_packet(&[0x60; 40], alice, base, 16),
            Err(PacketDrop::NotIpv4)
        );
        assert_eq!(
            validate_forwarded_packet(&[0x45; 10], alice, base, 16),
            Err(PacketDrop::TooShort)
        );
        let mut truncated = packet(alice.octets(), bob.octets(), b"hello");
        truncated[2..4].copy_from_slice(&100u16.to_be_bytes());
        assert_eq!(
            validate_forwarded_packet(&truncated, alice, base, 16),
            Err(PacketDrop::BadTotalLength)
        );
        assert_eq!(
            validate_incoming_packet(
                &packet(bob.octets(), alice.octets(), b"reply"),
                alice,
                base,
                16
            ),
            Ok(bob)
        );
        assert_eq!(
            validate_incoming_packet(
                &packet(bob.octets(), bob.octets(), b"reply"),
                alice,
                base,
                16
            ),
            Err(PacketDrop::DestinationMismatch)
        );
        assert_eq!(
            validate_incoming_packet(
                &packet([8, 8, 8, 8], alice.octets(), b"bogus"),
                alice,
                base,
                16
            ),
            Err(PacketDrop::SourceOutsideSubnet)
        );
    }

    #[test]
    fn usable_hosts_exclude_network_and_broadcast() {
        let base = Ipv4Addr::new(10, 66, 0, 0);
        assert!(!is_usable_host_ip(Ipv4Addr::new(10, 66, 0, 0), base, 16));
        assert!(!is_usable_host_ip(
            Ipv4Addr::new(10, 66, 255, 255),
            base,
            16
        ));
        assert!(is_usable_host_ip(Ipv4Addr::new(10, 66, 0, 1), base, 16));
        assert!(is_usable_host_ip(Ipv4Addr::new(10, 66, 12, 34), base, 16));
        assert!(!is_usable_host_ip(Ipv4Addr::new(10, 67, 0, 1), base, 16));
        assert_eq!(prefix_to_netmask(16), Ipv4Addr::new(255, 255, 0, 0));
    }

    #[tokio::test]
    async fn framed_json_round_trip() {
        let (mut a, mut b) = tokio::io::duplex(1024);
        let msg = ServerControl::PeerJoined {
            peer: PeerInfo {
                ip: "10.66.0.2".into(),
                name: "Алиса".into(),
                connected_at_ms: 42,
                p2p_addr: None,
                p2p_pubkey: None,
                p2p_cert_der: None,
            },
        };
        let write = tokio::spawn(async move {
            write_frame(&mut a, &msg).await.unwrap();
        });
        let got: ServerControl = read_frame(&mut b).await.unwrap();
        write.await.unwrap();
        assert!(matches!(got, ServerControl::PeerJoined { peer } if peer.name == "Алиса"));
        let invalid = [0u8, 0, 0, 0];
        let mut cursor = std::io::Cursor::new(invalid);
        assert!(read_frame::<_, ServerControl>(&mut cursor).await.is_err());
    }

    #[test]
    fn register_roster_refresh_is_backward_compatible() {
        // Exact shape sent by protocol-v2 clients before the optional field.
        let old = serde_json::json!({
            "type": "register",
            "protocol": PROTOCOL_VERSION,
            "network_id": "00",
            "network_key": "00",
            "display_name": "Старый клиент",
            "requested_ip": null,
            "p2p_pubkey": null,
            "p2p_cert_der": null
        });
        let old_msg: ClientControl = serde_json::from_value(old).unwrap();
        assert!(matches!(
            old_msg,
            ClientControl::Register {
                roster_refresh: false,
                topology_v1: false,
                health_v1: false,
                ..
            }
        ));

        // A new client may send the opt-in plus a future unknown field; old
        // serde-derived hubs ignore unknown fields, new hubs default missing.
        let new = serde_json::json!({
            "type": "register",
            "protocol": PROTOCOL_VERSION,
            "network_id": "00",
            "network_key": "00",
            "display_name": "Новый клиент",
            "requested_ip": null,
            "p2p_pubkey": null,
            "p2p_cert_der": null,
            "roster_refresh": true,
            "topology_v1": true,
            "health_v1": true,
            "future_extension": 123
        });
        let new_msg: ClientControl = serde_json::from_value(new).unwrap();
        assert!(matches!(
            new_msg,
            ClientControl::Register {
                roster_refresh: true,
                topology_v1: true,
                health_v1: true,
                ..
            }
        ));
        assert_eq!(PROTOCOL_VERSION, 2);
    }

    #[test]
    fn topology_extension_is_opt_in_and_old_registration_replies_stay_valid() {
        use crate::topology::{TopologyReport, TopologySnapshot};
        // Old hub reply (without subnet_base/topology fields) decodes with capability off.
        let old_reply = serde_json::json!({
            "type": "register_ok", "assigned_ip": "10.66.0.2", "prefix_len": 16,
            "mtu": 1200, "hub_name": "Old hub", "server_time_ms": 1
        });
        let decoded: ServerControl = serde_json::from_value(old_reply).unwrap();
        assert!(matches!(
            decoded,
            ServerControl::RegisterOk {
                topology_v1: false,
                ..
            }
        ));
        let new_reply = serde_json::json!({
            "type": "register_ok", "assigned_ip": "10.66.0.2", "prefix_len": 16,
            "mtu": 1200, "hub_name": "New hub", "server_time_ms": 1,
            "subnet_base": "10.66.0.0", "topology_v1": true, "health_v1": true
        });
        assert!(matches!(
            serde_json::from_value::<ServerControl>(new_reply).unwrap(),
            ServerControl::RegisterOk {
                topology_v1: true,
                ..
            }
        ));
        assert_eq!(
            serde_json::to_value(ClientControl::TopologyWatch { enabled: true }).unwrap()["type"],
            "topology_watch"
        );
        let report = TopologyReport {
            seq: 7,
            neighbors: vec![],
        };
        let request = ClientControl::PortCheckRequest {
            to_ip: "10.66.0.2".into(),
            request_id: 99,
            port: 25565,
        };
        assert_eq!(
            serde_json::to_value(&request).unwrap()["type"],
            "port_check_request"
        );
        assert_eq!(
            serde_json::from_value::<ClientControl>(serde_json::to_value(&request).unwrap())
                .unwrap(),
            request
        );
        let routed = ServerControl::PortCheckRequest {
            from_ip: "10.66.0.1".into(),
            request_id: 99,
            port: 25565,
        };
        assert_eq!(
            serde_json::from_value::<ServerControl>(serde_json::to_value(&routed).unwrap())
                .unwrap(),
            routed
        );
        let reply = ClientControl::PortCheckReply {
            to_ip: "10.66.0.1".into(),
            request_id: 99,
            listener: PortListenerState::Any,
        };
        assert_eq!(
            serde_json::from_value::<ClientControl>(serde_json::to_value(&reply).unwrap()).unwrap(),
            reply
        );
        assert_eq!(
            serde_json::to_value(ClientControl::TopologyReport {
                seq: report.seq,
                neighbors: report.neighbors.clone(),
                p2p_enabled: None,
                wintun_ready: None,
            })
            .unwrap()["type"],
            "topology_report"
        );
        let snapshot = TopologySnapshot::default();
        let event = serde_json::to_value(ServerControl::TopologySnapshot {
            snapshot: snapshot.clone(),
        })
        .unwrap();
        assert_eq!(event["type"], "topology_snapshot");
        assert!(
            matches!(serde_json::from_value::<ServerControl>(event).unwrap(), ServerControl::TopologySnapshot { snapshot: decoded } if decoded == snapshot)
        );
        assert_eq!(
            serde_json::to_value(ServerControl::TopologyWatch { enabled: false }).unwrap()["type"],
            "topology_watch"
        );
        assert_eq!(PROTOCOL_VERSION, 2);
    }

    #[test]
    fn chunk_frames_fit_control_limit_and_round_trip_for_worst_raw_block() {
        use base64::engine::general_purpose::STANDARD;
        use base64::Engine as _;
        let raw = vec![0xABu8; 32 * 1024];
        let chunk = ServerControl::TopologySnapshotChunk {
            transfer_id: u64::MAX,
            revision: u64::MAX,
            generated_at_ms: u64::MAX,
            index: 1023,
            total: 1024,
            total_bytes: 16 * 1024 * 1024,
            data: STANDARD.encode(&raw),
        };
        let encoded = serde_json::to_vec(&chunk).unwrap();
        assert!(
            encoded.len() < MAX_CONTROL_FRAME,
            "chunk frame {} bytes",
            encoded.len()
        );
        let decoded: ServerControl = serde_json::from_slice(&encoded).unwrap();
        match decoded {
            ServerControl::TopologySnapshotChunk {
                data,
                total,
                total_bytes,
                ..
            } => {
                assert_eq!(total, 1024);
                assert_eq!(total_bytes, 16 * 1024 * 1024);
                assert_eq!(STANDARD.decode(data).unwrap(), raw);
            }
            _ => panic!("wrong variant"),
        }
        let error = ServerControl::TopologyTransferError {
            message: "x".repeat(256),
        };
        assert!(serde_json::to_vec(&error).unwrap().len() < MAX_CONTROL_FRAME);
    }

    #[test]
    fn framing_boundaries_and_malformed_json_never_panic() {
        for length in [
            0u32,
            1,
            MAX_CONTROL_FRAME as u32,
            MAX_CONTROL_FRAME as u32 + 1,
            u32::MAX,
        ] {
            let bytes = length.to_be_bytes();
            let decoded = futures_lite_block_on_read(&bytes);
            if length == 0 || length as usize > MAX_CONTROL_FRAME {
                assert!(decoded.is_err(), "length {length}");
            } else if length == 1 {
                assert!(decoded.is_err());
            }
        }
        let mut bad = Vec::new();
        bad.extend_from_slice(&10u32.to_be_bytes());
        bad.extend_from_slice(b"{\"type\":\"");
        assert!(futures_lite_block_on_read(&bad).is_err());
        let valid = serde_json::to_vec(&ServerControl::TopologyWatch { enabled: true }).unwrap();
        let mut two = Vec::new();
        for _ in 0..2 {
            two.extend_from_slice(&(valid.len() as u32).to_be_bytes());
            two.extend_from_slice(&valid);
        }
        let mut cursor = std::io::Cursor::new(two);
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        rt.block_on(async {
            assert!(read_frame::<_, ServerControl>(&mut cursor).await.is_ok());
            assert!(read_frame::<_, ServerControl>(&mut cursor).await.is_ok());
            assert!(read_frame::<_, ServerControl>(&mut cursor).await.is_err());
        });
        let mut state = 0xA5A5_1234_u32;
        for iteration in 0..2000 {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let len = (state as usize) % 192;
            let bytes: Vec<u8> = (0..len)
                .map(|index| {
                    ((state.rotate_left(index as u32 % 31) >> ((index % 4) * 8)) & 0xff) as u8
                })
                .collect();
            let _ = serde_json::from_slice::<ServerControl>(&bytes);
            let _ = serde_json::from_slice::<ClientControl>(&bytes);
            assert!(iteration < 2000);
        }
    }

    fn futures_lite_block_on_read(bytes: &[u8]) -> Result<ServerControl> {
        let mut cursor = std::io::Cursor::new(bytes.to_vec());
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(async { read_frame(&mut cursor).await })
    }
}
