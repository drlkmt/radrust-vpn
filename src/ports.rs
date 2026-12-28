//! TCP listening-port state used by the explicit, per-peer port check.
//! Only the requested port is inspected. Process IDs and names never leave
//! the machine and are not included in the response.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PortListenerState {
    /// Bound to a wildcard address on this machine.
    Any,
    /// Bound specifically to our RadRust virtual IPv4 address.
    Virtual,
    /// Only loopback/other local-only addresses listen on this port.
    LoopbackOnly,
    /// Bound only to a non-virtual, non-loopback interface address.
    OtherOnly,
    /// No TCP listener uses this port.
    None,
    /// This platform or API could not be inspected.
    Unknown,
}

/// Bounded, one-shot authorization table for explicit TCP port checks.
/// The hub records a request only after dispatching it to a health_v1 target.
#[derive(Debug)]
pub struct PortCheckRegistry {
    pending: HashMap<(u32, u32, u64), Instant>,
    ttl: Duration,
    max_total: usize,
    max_per_requester: usize,
}

impl PortCheckRegistry {
    pub fn new(ttl: Duration, max_total: usize, max_per_requester: usize) -> Self {
        Self {
            pending: HashMap::new(),
            ttl,
            max_total,
            max_per_requester,
        }
    }
    fn prune(&mut self, now: Instant) {
        self.pending.retain(|_, expires| *expires > now);
    }
    /// Register a dispatched request. Returns false if bounded capacity is exhausted.
    pub fn issue(
        &mut self,
        now: Instant,
        requester: Ipv4Addr,
        target: Ipv4Addr,
        request_id: u64,
    ) -> bool {
        self.prune(now);
        let requester = u32::from(requester);
        let per = self
            .pending
            .keys()
            .filter(|(from, _, _)| *from == requester)
            .count();
        if self.pending.len() >= self.max_total || per >= self.max_per_requester {
            return false;
        }
        self.pending
            .insert((requester, u32::from(target), request_id), now + self.ttl)
            .is_none()
    }
    /// Consume exactly one unexpired reply authorization for target -> requester.
    pub fn authorize(
        &mut self,
        now: Instant,
        requester: Ipv4Addr,
        target: Ipv4Addr,
        request_id: u64,
    ) -> bool {
        self.prune(now);
        self.pending
            .remove(&(u32::from(requester), u32::from(target), request_id))
            .is_some()
    }
    pub fn clear(&mut self) {
        self.pending.clear();
    }
}

/// Client-side bounded pending requests: only the expected target may consume
/// a request, exactly once and not later than its TTL.
#[derive(Debug)]
pub struct PendingPortChecks {
    pending: HashMap<u64, (Ipv4Addr, Instant)>,
    ttl: Duration,
    max: usize,
}
impl PendingPortChecks {
    pub fn new(ttl: Duration, max: usize) -> Self {
        Self {
            pending: HashMap::new(),
            ttl,
            max,
        }
    }
    pub fn insert(&mut self, now: Instant, request_id: u64, target: Ipv4Addr) {
        self.pending
            .retain(|_, (_, issued)| now.saturating_duration_since(*issued) <= self.ttl);
        while self.pending.len() >= self.max {
            if let Some(oldest) = self
                .pending
                .iter()
                .min_by_key(|(_, (_, issued))| *issued)
                .map(|(id, _)| *id)
            {
                self.pending.remove(&oldest);
            } else {
                break;
            }
        }
        self.pending.insert(request_id, (target, now));
    }
    pub fn authorize(&mut self, now: Instant, request_id: u64, from_ip: Ipv4Addr) -> bool {
        matches!(self.pending.get(&request_id), Some((target, issued)) if *target == from_ip && now.saturating_duration_since(*issued) <= self.ttl)
            && self.pending.remove(&request_id).is_some()
    }
    pub fn clear(&mut self) {
        self.pending.clear();
    }
}

/// Parse the explicit TCP port input without silently accepting overflow/zero.
pub fn parse_tcp_port_input(input: &str) -> Result<u16, &'static str> {
    if input.is_empty() || input.len() > 5 || !input.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("Введите TCP-порт от 1 до 65535");
    }
    match input.parse::<u16>() {
        Ok(port) if port > 0 => Ok(port),
        _ => Err("Введите TCP-порт от 1 до 65535"),
    }
}

/// Pure classification of observed local TCP listeners for one port.
pub fn classify_listeners(
    port: u16,
    virtual_ip: Ipv4Addr,
    listeners: &[(Ipv4Addr, u16)],
) -> PortListenerState {
    let mut any = false;
    let mut virtual_bound = false;
    let mut loopback = false;
    let mut other = false;
    for (address, local_port) in listeners {
        if *local_port != port {
            continue;
        }
        if address.is_unspecified() {
            any = true;
        } else if *address == virtual_ip {
            virtual_bound = true;
        } else if address.is_loopback() {
            loopback = true;
        } else {
            other = true;
        }
    }
    if any {
        PortListenerState::Any
    } else if virtual_bound {
        PortListenerState::Virtual
    } else if loopback && !other {
        PortListenerState::LoopbackOnly
    } else if other {
        PortListenerState::OtherOnly
    } else if loopback {
        PortListenerState::LoopbackOnly
    } else {
        PortListenerState::None
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct MibTcpRowOwnerPid {
        state: u32,
        local_addr: u32,
        local_port: u32,
        remote_addr: u32,
        remote_port: u32,
        owning_pid: u32,
    }

    #[link(name = "iphlpapi")]
    extern "system" {
        fn GetExtendedTcpTable(
            table: *mut c_void,
            size: *mut u32,
            order: i32,
            af: u32,
            table_class: i32,
            reserved: u32,
        ) -> u32;
    }

    /// Snapshot IPv4 TCP listeners using the documented Owner-PID listener table.
    pub fn ipv4_tcp_listeners() -> Option<Vec<(Ipv4Addr, u16)>> {
        const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
        const AF_INET: u32 = 2;
        const TCP_TABLE_OWNER_PID_LISTENER: i32 = 3;
        let mut size = 0u32;
        let first = unsafe {
            GetExtendedTcpTable(
                std::ptr::null_mut(),
                &mut size,
                0,
                AF_INET,
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            )
        };
        if first != ERROR_INSUFFICIENT_BUFFER && first != 0 {
            return None;
        }
        if size < 4 {
            return Some(Vec::new());
        }
        let mut words = vec![0u32; (size as usize).div_ceil(4)];
        let status = unsafe {
            GetExtendedTcpTable(
                words.as_mut_ptr().cast::<c_void>(),
                &mut size,
                0,
                AF_INET,
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            )
        };
        if status != 0 {
            return None;
        }
        let count = words[0] as usize;
        let header_words = 1usize;
        let row_words = std::mem::size_of::<MibTcpRowOwnerPid>() / 4;
        if words.len() < header_words.saturating_add(count.saturating_mul(row_words)) {
            return None;
        }
        let mut listeners = Vec::with_capacity(count);
        for index in 0..count {
            let offset = header_words + index * row_words;
            let mut row = MibTcpRowOwnerPid {
                state: 0,
                local_addr: 0,
                local_port: 0,
                remote_addr: 0,
                remote_port: 0,
                owning_pid: 0,
            };
            unsafe {
                std::ptr::copy_nonoverlapping(
                    words.as_ptr().add(offset) as *const u8,
                    (&mut row as *mut MibTcpRowOwnerPid).cast::<u8>(),
                    std::mem::size_of::<MibTcpRowOwnerPid>(),
                );
            }
            let address = Ipv4Addr::from(row.local_addr.to_ne_bytes());
            let port = u16::from_be(row.local_port as u16);
            listeners.push((address, port));
        }
        Some(listeners)
    }
}

/// Inspect listeners for one TCP port. Unsupported platforms report Unknown.
pub fn inspect_tcp_listener(port: u16, virtual_ip: Ipv4Addr) -> PortListenerState {
    #[cfg(windows)]
    {
        match windows::ipv4_tcp_listeners() {
            Some(rows) => classify_listeners(port, virtual_ip, &rows),
            None => PortListenerState::Unknown,
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (port, virtual_ip);
        PortListenerState::Unknown
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn listener_classification_covers_wildcard_virtual_loopback_and_port_filtering() {
        let virtual_ip = Ipv4Addr::new(10, 66, 0, 7);
        let p = 25565;
        assert_eq!(
            classify_listeners(p, virtual_ip, &[(Ipv4Addr::UNSPECIFIED, p)]),
            PortListenerState::Any
        );
        assert_eq!(
            classify_listeners(p, virtual_ip, &[(virtual_ip, p)]),
            PortListenerState::Virtual
        );
        assert_eq!(
            classify_listeners(p, virtual_ip, &[(Ipv4Addr::LOCALHOST, p)]),
            PortListenerState::LoopbackOnly
        );
        assert_eq!(
            classify_listeners(p, virtual_ip, &[(Ipv4Addr::new(192, 168, 1, 4), p)]),
            PortListenerState::OtherOnly
        );
        assert_eq!(
            classify_listeners(p, virtual_ip, &[(Ipv4Addr::UNSPECIFIED, 80)]),
            PortListenerState::None
        );
        assert_eq!(
            classify_listeners(
                p,
                virtual_ip,
                &[
                    (Ipv4Addr::LOCALHOST, 80),
                    (Ipv4Addr::new(192, 168, 1, 4), p)
                ]
            ),
            PortListenerState::OtherOnly
        );
        assert_eq!(
            classify_listeners(
                p,
                virtual_ip,
                &[(Ipv4Addr::UNSPECIFIED, 80), (virtual_ip, p)]
            ),
            PortListenerState::Virtual
        );
    }
    #[cfg(windows)]
    #[test]
    fn real_windows_listener_table_observes_wildcard_and_loopback() {
        use std::net::TcpListener;
        let any = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
        let any_port = any.local_addr().unwrap().port();
        let virtual_ip = Ipv4Addr::new(10, 66, 0, 7);
        assert_eq!(
            inspect_tcp_listener(any_port, virtual_ip),
            PortListenerState::Any
        );
        drop(any);
        assert_eq!(
            inspect_tcp_listener(any_port, virtual_ip),
            PortListenerState::None
        );
        let local = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let local_port = local.local_addr().unwrap().port();
        assert_eq!(
            inspect_tcp_listener(local_port, virtual_ip),
            PortListenerState::LoopbackOnly
        );
    }

    #[test]
    fn outstanding_port_registry_is_one_shot_expiring_and_bounded() {
        let now = Instant::now();
        let requester = Ipv4Addr::new(10, 66, 0, 1);
        let target = Ipv4Addr::new(10, 66, 0, 2);
        let mut registry = PortCheckRegistry::new(Duration::from_secs(5), 3, 2);
        assert!(registry.issue(now, requester, target, 10));
        assert!(
            !registry.authorize(now, target, requester, 10),
            "roles reversed must not authorize"
        );
        assert!(
            !registry.authorize(now, requester, target, 11),
            "unknown id must not authorize"
        );
        assert!(registry.authorize(now + Duration::from_secs(1), requester, target, 10));
        assert!(
            !registry.authorize(now + Duration::from_secs(1), requester, target, 10),
            "reply is one-shot"
        );
        assert!(registry.issue(now, requester, target, 12));
        assert!(
            !registry.authorize(now + Duration::from_secs(5), requester, target, 12),
            "expired authorization"
        );
        assert!(registry.issue(now, requester, target, 13));
        assert!(registry.issue(now, requester, target, 14));
        assert!(
            !registry.issue(now, requester, target, 15),
            "per-requester limit"
        );
        assert!(
            registry.issue(now, Ipv4Addr::new(10, 66, 0, 3), target, 13),
            "same id from another requester is distinct"
        );
        assert!(
            !registry.issue(now, Ipv4Addr::new(10, 66, 0, 4), target, 13),
            "global limit"
        );
        registry.clear();
        assert!(registry.issue(now, Ipv4Addr::new(10, 66, 0, 4), target, 13));
    }

    #[test]
    fn client_pending_rejects_spoof_and_late_reply_without_losing_real_request() {
        let now = Instant::now();
        let target = Ipv4Addr::new(10, 66, 0, 2);
        let spoof = Ipv4Addr::new(10, 66, 0, 3);
        let mut pending = PendingPortChecks::new(Duration::from_secs(5), 2);
        pending.insert(now, 100, target);
        assert!(!pending.authorize(now, 100, spoof));
        assert!(
            pending.authorize(now + Duration::from_millis(1500), 100, target),
            "late-but-in-TTL valid reply still accepted after spoof"
        );
        assert!(
            !pending.authorize(now + Duration::from_millis(1500), 100, target),
            "one-shot"
        );
        pending.insert(now, 101, target);
        assert!(
            !pending.authorize(
                now + Duration::from_secs(5) + Duration::from_millis(1),
                101,
                target
            ),
            "after TTL rejected"
        );
        pending.insert(now, 1, target);
        pending.insert(now + Duration::from_millis(1), 2, target);
        pending.insert(now + Duration::from_millis(2), 3, target);
        assert!(
            !pending.authorize(now + Duration::from_millis(2), 1, target),
            "oldest evicted at max bound"
        );
        assert!(pending.authorize(now + Duration::from_millis(2), 3, target));
        pending.clear();
        assert!(!pending.authorize(now + Duration::from_millis(2), 2, target));
    }

    #[test]
    fn tcp_port_input_accepts_only_decimal_range() {
        for valid in ["1", "80", "25565", "65535", "00080"] {
            assert!(parse_tcp_port_input(valid).is_ok(), "{valid}");
        }
        for invalid in [
            "",
            "0",
            "000",
            "65536",
            "99999",
            "100000",
            "-1",
            "+1",
            " 1",
            "1 ",
            "1.5",
            "abc",
            "１２３",
        ] {
            assert!(parse_tcp_port_input(invalid).is_err(), "{invalid}");
        }
        assert_eq!(parse_tcp_port_input("25565"), Ok(25565));
        assert_eq!(parse_tcp_port_input("00001"), Ok(1));
    }
}
