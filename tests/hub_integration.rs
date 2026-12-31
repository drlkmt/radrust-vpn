//! Real QUIC integration tests: loopback hub + two independent clients.
//! No Wintun adapter is required; raw IPv4 packets exercise the data plane.
#![cfg(any(windows, unix))]

use std::net::Ipv4Addr;
use std::time::Duration;

use base64::Engine as _;
use radrust::client::{dial, ClientConnection};
use radrust::invite::Invite;
use radrust::protocol::{write_frame, ClientControl, PeerInfo, ServerControl, PROTOCOL_VERSION};
use radrust::server::{bind_hub, HubConfig, HubRuntime};
use radrust::tls::{self, TlsIdentity, QUIC_SERVER_NAME};
use radrust::util::{hex_encode, random_bytes};
use tokio::time::timeout;

struct TestHub {
    runtime: HubRuntime,
    invite: Invite,
}

async fn start_hub(max_peers: usize) -> TestHub {
    let identity = TlsIdentity::generate().unwrap();
    let mut config = HubConfig::new(
        "Test LAN",
        random_bytes::<16>(),
        random_bytes::<32>(),
        &identity,
    );
    config.max_peers = max_peers;
    let runtime = bind_hub(config.clone(), "127.0.0.1:0".parse().unwrap())
        .await
        .unwrap();
    let token = config
        .invite_token(&runtime.local_addr.to_string())
        .unwrap();
    let invite = Invite::decode(&token).unwrap();
    TestHub { runtime, invite }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wrong_pinned_certificate_cannot_connect() {
    let hub = start_hub(4).await;
    // Same real endpoint, network id and network key, but the invite pins a
    // different certificate. A TLS handshake must fail before registration.
    let other_identity = TlsIdentity::generate().unwrap();
    let mut forged_transport = hub.invite.clone();
    forged_transport.hub_cert_der =
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&other_identity.cert_der);
    let forged_transport = Invite::decode(&forged_transport.encode().unwrap()).unwrap();
    let result = timeout(
        Duration::from_secs(4),
        dial(&forged_transport, "Mallory", None),
    )
    .await
    .expect("dialing with the wrong pinned certificate should fail, not hang");
    assert!(result.is_err(), "TLS accepted an unpinned hub certificate");
    assert_eq!(hub.runtime.peer_count(), 0);
    hub.runtime.shutdown().await;
}

async fn register(
    invite: &Invite,
    name: &str,
    requested_ip: Option<&str>,
) -> (ClientConnection, Ipv4Addr, Vec<PeerInfo>) {
    let mut link = dial(invite, name, requested_ip).await.unwrap();
    let first = timeout(Duration::from_secs(3), link.next_control())
        .await
        .expect("registration answer timed out")
        .unwrap();
    let (assigned, prefix_len) = match first {
        ServerControl::RegisterOk {
            assigned_ip,
            prefix_len,
            ..
        } => (assigned_ip.parse::<Ipv4Addr>().unwrap(), prefix_len),
        other => panic!("unexpected registration answer: {other:?}"),
    };
    assert_eq!(prefix_len, 16);
    let second = timeout(Duration::from_secs(3), link.next_control())
        .await
        .expect("peer list timed out")
        .unwrap();
    let peers = match second {
        ServerControl::PeerList { peers } => peers,
        other => panic!("expected peer list, got {other:?}"),
    };
    (link, assigned, peers)
}

/// Simulates a pre-feature protocol-v2 client: it sends Register without the
/// optional `roster_refresh` field, exactly like the previously shipped client.
async fn register_legacy(invite: &Invite, local_addr: std::net::SocketAddr) -> ClientConnection {
    let config = tls::quic_client_config(&invite.certificate_bytes().unwrap()).unwrap();
    let mut endpoint = quinn::Endpoint::client("0.0.0.0:0".parse().unwrap()).unwrap();
    endpoint.set_default_client_config(config);
    let connecting = endpoint.connect(local_addr, QUIC_SERVER_NAME).unwrap();
    let connection = timeout(Duration::from_secs(3), connecting)
        .await
        .unwrap()
        .unwrap();
    let (mut send, recv) = timeout(Duration::from_secs(3), connection.open_bi())
        .await
        .unwrap()
        .unwrap();
    write_frame(
        &mut send,
        &ClientControl::Register {
            protocol: PROTOCOL_VERSION,
            network_id: invite.network_id.clone(),
            network_key: invite.network_key.clone(),
            display_name: "Legacy client".to_string(),
            requested_ip: None,
            p2p_pubkey: None,
            p2p_cert_der: None,
            roster_refresh: false,
            topology_v1: false,
            topology_chunked_v1: false,
            health_v1: false,
        },
    )
    .await
    .unwrap();
    ClientConnection {
        endpoint,
        connection,
        send,
        recv,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn periodic_roster_refresh_is_opt_in_and_keeps_legacy_clients_quiet() {
    let identity = TlsIdentity::generate().unwrap();
    let mut config = HubConfig::new(
        "Refresh LAN",
        random_bytes::<16>(),
        random_bytes::<32>(),
        &identity,
    );
    config.roster_refresh_interval = Duration::from_millis(120);
    let runtime = bind_hub(config.clone(), "127.0.0.1:0".parse().unwrap())
        .await
        .unwrap();
    let token = config
        .invite_token(&runtime.local_addr.to_string())
        .unwrap();
    let invite = Invite::decode(&token).unwrap();
    let hub = TestHub { runtime, invite };

    let (mut modern, modern_ip, peers) = register(&hub.invite, "Modern", None).await;
    assert_eq!(modern_ip, Ipv4Addr::new(10, 66, 0, 1));
    assert_eq!(peers.len(), 1);
    assert_eq!(peers[0].name, "Modern");
    let periodic = timeout(Duration::from_secs(2), modern.next_control())
        .await
        .expect("new client should receive periodic roster")
        .unwrap();
    assert!(matches!(periodic, ServerControl::PeerList { .. }));

    let mut legacy = register_legacy(&hub.invite, hub.runtime.local_addr).await;
    for expected in ["RegisterOk", "PeerList"] {
        let msg = timeout(Duration::from_secs(2), legacy.next_control())
            .await
            .unwrap()
            .unwrap();
        match (expected, msg) {
            ("RegisterOk", ServerControl::RegisterOk { .. }) => {}
            ("PeerList", ServerControl::PeerList { .. }) => {}
            (_, other) => panic!("expected {expected}, got {other:?}"),
        }
    }
    // The old client opted out by omission: no periodic PeerList may arrive.
    let quiet = timeout(Duration::from_millis(450), legacy.next_control()).await;
    assert!(
        quiet.is_err(),
        "legacy client unexpectedly received periodic roster: {:?}",
        quiet.ok()
    );

    // The new client continues receiving refreshes after another peer joins.
    let mut saw_refresh = false;
    for _ in 0..8 {
        let msg = timeout(Duration::from_secs(2), modern.next_control())
            .await
            .unwrap()
            .unwrap();
        match msg {
            ServerControl::PeerJoined { .. } => {}
            ServerControl::PeerList { peers } => {
                assert!(peers.iter().any(|peer| peer.name == "Legacy client"));
                saw_refresh = true;
                break;
            }
            other => panic!("unexpected control message: {other:?}"),
        }
    }
    assert!(saw_refresh);
    legacy.close();
    modern.close();
    hub.runtime.shutdown().await;
}

fn packet(src: Ipv4Addr, dst: Ipv4Addr, payload: &[u8]) -> Vec<u8> {
    let total = 20 + payload.len();
    let mut p = vec![0u8; total];
    p[0] = 0x45;
    p[2..4].copy_from_slice(&(total as u16).to_be_bytes());
    p[4..6].copy_from_slice(&[0x12, 0x34]);
    p[8] = 64;
    p[9] = 17;
    p[12..16].copy_from_slice(&src.octets());
    p[16..20].copy_from_slice(&dst.octets());
    p[20..].copy_from_slice(payload);
    p
}

async fn expect_silence(link: &ClientConnection, duration: Duration) {
    let result = timeout(duration, link.read_ipv4()).await;
    assert!(
        result.is_err(),
        "hub unexpectedly forwarded a dropped packet"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn registration_authentication_and_roster() {
    let hub = start_hub(4).await;

    // A forged network key is rejected with a structured error.
    let mut forged = hub.invite.clone();
    forged.network_key = hex_encode(&random_bytes::<32>());
    let forged = Invite::decode(&forged.encode().unwrap()).unwrap();
    let mut rejected = dial(&forged, "Mallory", None).await.unwrap();
    match timeout(Duration::from_secs(3), rejected.next_control())
        .await
        .unwrap()
        .unwrap()
    {
        ServerControl::RegisterError { code, .. } => assert_eq!(code, "unauthorized"),
        other => panic!("unexpected answer to forged invite: {other:?}"),
    }
    drop(rejected);

    let (mut alice, alice_ip, alice_list) = register(&hub.invite, "Алиса", None).await;
    assert_eq!(alice_ip, Ipv4Addr::new(10, 66, 0, 1));
    assert_eq!(alice_list.len(), 1);
    assert_eq!(alice_list[0].name, "Алиса");

    // A requested address is honoured and existing peers are notified.
    let (bob, bob_ip, bob_list) = register(&hub.invite, "Боб", Some("10.66.0.42")).await;
    assert_eq!(bob_ip, Ipv4Addr::new(10, 66, 0, 42));
    assert_eq!(bob_list.len(), 2);
    assert!(bob_list
        .iter()
        .any(|p| p.name == "Алиса" && p.ip == "10.66.0.1"));
    assert!(bob_list
        .iter()
        .any(|p| p.name == "Боб" && p.ip == "10.66.0.42"));
    match timeout(Duration::from_secs(3), alice.next_control())
        .await
        .unwrap()
        .unwrap()
    {
        ServerControl::PeerJoined { peer } => {
            assert_eq!(peer.name, "Боб");
            assert_eq!(peer.ip, "10.66.0.42");
        }
        other => panic!("Alice expected PeerJoined, got {other:?}"),
    }
    assert_eq!(hub.runtime.peer_count(), 2);

    // Abrupt disconnect removes the peer and tells the remaining participant.
    bob.close();
    drop(bob);
    match timeout(Duration::from_secs(4), alice.next_control())
        .await
        .expect("PeerLeft timed out")
        .unwrap()
    {
        ServerControl::PeerLeft { ip, name } => {
            assert_eq!(ip, "10.66.0.42");
            assert_eq!(name, "Боб");
        }
        other => panic!("expected PeerLeft, got {other:?}"),
    }
    assert_eq!(hub.runtime.peer_count(), 1);
    alice.close();
    hub.runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hub_routes_ip_packets_and_drops_spoofed_or_out_of_subnet_traffic() {
    let hub = start_hub(4).await;
    let (mut alice, alice_ip, _) = register(&hub.invite, "Alice", None).await;
    let (bob, bob_ip, _) = register(&hub.invite, "Bob", None).await;
    assert_eq!(alice_ip, Ipv4Addr::new(10, 66, 0, 1));
    assert_eq!(bob_ip, Ipv4Addr::new(10, 66, 0, 2));
    assert!(matches!(
        timeout(Duration::from_secs(3), alice.next_control())
            .await
            .unwrap()
            .unwrap(),
        ServerControl::PeerJoined { .. }
    ));

    // A real IPv4 packet traverses Alice -> hub -> Bob, not back to Alice.
    let ping = packet(alice_ip, bob_ip, b"hello-over-quic-datagram");
    alice.send_ipv4(&ping).unwrap();
    let delivered = timeout(Duration::from_secs(2), bob.read_ipv4())
        .await
        .expect("Bob did not receive packet")
        .unwrap();
    assert_eq!(delivered.as_ref(), ping.as_slice());
    expect_silence(&alice, Duration::from_millis(220)).await;

    // The advertised 1200-byte layer-3 MTU fits a single QUIC datagram.
    let mtu_packet = packet(alice_ip, bob_ip, &[0x5a; 1180]);
    assert_eq!(mtu_packet.len(), 1200);
    alice
        .send_ipv4(&mtu_packet)
        .expect("1200-byte datagram should fit");
    let delivered = timeout(Duration::from_secs(2), bob.read_ipv4())
        .await
        .expect("1200-byte MTU packet was not delivered")
        .unwrap();
    assert_eq!(delivered.as_ref(), mtu_packet.as_slice());

    // Several packets preserve datagram boundaries and order on loopback.
    for i in 0..8u8 {
        let p = packet(alice_ip, bob_ip, &[i; 37]);
        alice.send_ipv4(&p).unwrap();
        let got = timeout(Duration::from_secs(2), bob.read_ipv4())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got.as_ref(), p.as_slice());
    }
    let reply = packet(bob_ip, alice_ip, b"reply");
    bob.send_ipv4(&reply).unwrap();
    let got = timeout(Duration::from_secs(2), alice.read_ipv4())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.as_ref(), reply.as_slice());

    // Source-address spoofing is dropped before it reaches Bob.
    let spoofed = packet(bob_ip, bob_ip, b"spoofed-source");
    alice.send_ipv4(&spoofed).unwrap();
    expect_silence(&bob, Duration::from_millis(250)).await;
    // Traffic outside 10.66.0.0/16 never escapes the virtual LAN.
    let external = packet(alice_ip, Ipv4Addr::new(8, 8, 8, 8), b"not-routed");
    alice.send_ipv4(&external).unwrap();
    expect_silence(&bob, Duration::from_millis(200)).await;
    // Unknown virtual hosts are silently dropped.
    let unknown = packet(alice_ip, Ipv4Addr::new(10, 66, 0, 99), b"nobody-home");
    alice.send_ipv4(&unknown).unwrap();
    expect_silence(&bob, Duration::from_millis(200)).await;
    // Non-IPv4, truncated and malformed packets are dropped at the hub.
    alice.send_ipv4(&[0x60; 48]).unwrap();
    alice.send_ipv4(&[0u8; 7]).unwrap();
    let mut bogus_len = packet(alice_ip, bob_ip, b"bad-total-length");
    bogus_len[2..4].copy_from_slice(&9000u16.to_be_bytes());
    alice.send_ipv4(&bogus_len).unwrap();
    expect_silence(&bob, Duration::from_millis(250)).await;
    // A legitimate packet after the dropped ones still arrives: dropping one
    // datagram must not poison subsequent traffic (unlike Noise nonce streams).
    let after = packet(alice_ip, bob_ip, b"still-alive");
    alice.send_ipv4(&after).unwrap();
    let got = timeout(Duration::from_secs(2), bob.read_ipv4())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.as_ref(), after.as_slice());

    // Once Bob leaves, his IP no longer routes.
    bob.close();
    drop(bob);
    assert!(matches!(
        timeout(Duration::from_secs(4), alice.next_control())
            .await
            .expect("PeerLeft timeout")
            .unwrap(),
        ServerControl::PeerLeft { .. }
    ));
    alice.send_ipv4(&packet(alice_ip, bob_ip, b"gone")).unwrap();
    assert!(timeout(Duration::from_millis(250), alice.read_ipv4())
        .await
        .is_err());
    alice.close();
    hub.runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn capacity_and_idle_network_key_are_enforced() {
    let hub = start_hub(1).await;

    let (alice, first_ip, _) = register(&hub.invite, "Alice", None).await;
    assert_eq!(first_ip, Ipv4Addr::new(10, 66, 0, 1));

    let mut second = dial(&hub.invite, "Second", None).await.unwrap();
    match timeout(Duration::from_secs(3), second.next_control())
        .await
        .unwrap()
        .unwrap()
    {
        ServerControl::RegisterError { code, .. } => assert_eq!(code, "network_full"),
        other => panic!("expected network_full, got {other:?}"),
    }
    assert_eq!(hub.runtime.peer_count(), 1);
    drop(second);

    // Freeing the single slot allows a new peer to claim the address.
    alice.close();
    drop(alice);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    while hub.runtime.peer_count() != 0 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(hub.runtime.peer_count(), 0, "slot was not released");
    let (newcomer, ip, _) = register(&hub.invite, "Newcomer", None).await;
    assert_eq!(ip, Ipv4Addr::new(10, 66, 0, 1));
    newcomer.close();
    hub.runtime.shutdown().await;
}
