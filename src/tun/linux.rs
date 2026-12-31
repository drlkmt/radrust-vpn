//! Linux layer-3 TUN backend (`/dev/net/tun`, no packet-information header).
//!
//! Direct mode requires root/CAP_NET_ADMIN; privileged helper packaging is added
//! on top of the same device/configuration contract.

use std::ffi::{c_int, c_short, c_ulong};
use std::io;
use std::net::Ipv4Addr;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

use anyhow::{anyhow, bail, Context, Result};
use tokio::sync::mpsc;

use super::{TunBackend, TunProbe};

const TUN_DEVICE: &[u8] = b"/dev/net/tun\0";
/// _IOW('T', 202, int) on Linux.
const TUNSETIFF: c_ulong = 0x4004_54ca;
const IFF_TUN: c_short = 0x0001;
const IFF_NO_PI: c_short = 0x1000;
const IFF_UP: c_short = 0x0001;
const SIOCSIFADDR: c_ulong = 0x8916;
const SIOCSIFNETMASK: c_ulong = 0x891c;
const SIOCSIFMTU: c_ulong = 0x8922;
const SIOCGIFFLAGS: c_ulong = 0x8913;
const SIOCSIFFLAGS: c_ulong = 0x8914;
const IFNAMSIZ: usize = 16;
const MAX_INTERFACES: usize = 16;

/// Linux `struct ifreq`: 16-byte name + 24-byte union (40 bytes, 8-byte aligned).
#[repr(C)]
struct IfReq {
    name: [libc::c_char; IFNAMSIZ],
    data: [u64; 3],
}

impl IfReq {
    fn new(name: &str) -> Result<Self> {
        if name.is_empty() || name.len() >= IFNAMSIZ || name.as_bytes().contains(&0) {
            bail!("invalid TUN interface name");
        }
        let mut req = Self {
            name: [0; IFNAMSIZ],
            data: [0; 3],
        };
        for (dst, src) in req.name.iter_mut().zip(name.bytes()) {
            *dst = src as libc::c_char;
        }
        Ok(req)
    }

    fn set_flags(&mut self, flags: c_short) {
        unsafe {
            *(self.data.as_mut_ptr() as *mut c_short) = flags;
        }
    }

    fn set_sockaddr(&mut self, ip: Ipv4Addr) {
        let sin = libc::sockaddr_in {
            sin_family: libc::AF_INET as libc::sa_family_t,
            sin_port: 0,
            sin_addr: libc::in_addr {
                s_addr: u32::from_ne_bytes(ip.octets()),
            },
            sin_zero: [0; 8],
        };
        unsafe {
            *(self.data.as_mut_ptr() as *mut libc::sockaddr_in) = sin;
        }
    }

    fn set_mtu(&mut self, mtu: u16) {
        unsafe {
            *(self.data.as_mut_ptr() as *mut c_int) = mtu as c_int;
        }
    }

    fn flags(&self) -> c_short {
        unsafe { *(self.data.as_ptr() as *const c_short) }
    }
}

pub fn is_elevated() -> bool {
    unsafe { libc::geteuid() == 0 }
}

fn tun_device_available() -> bool {
    Path::new("/dev/net/tun").exists()
}

pub fn probe() -> TunProbe {
    let device_available = tun_device_available();
    let privileged = is_elevated();
    let helper_available = super::helper::helper_installed();
    let available = device_available && (privileged || helper_available);
    let detail = if !device_available {
        "не найден /dev/net/tun — загружен ли модуль tun?".to_string()
    } else if privileged {
        "готов к созданию TUN-интерфейса (root)".to_string()
    } else if helper_available {
        "готов через radrust-tun-helper".to_string()
    } else {
        "нужны права root или привилегированный radrust-tun-helper".to_string()
    };
    TunProbe {
        backend: TunBackend::LinuxTun,
        available,
        privileged,
        can_create: available,
        detail,
        embedded: false,
        version: None,
        sha256: None,
        license: None,
        paths: Vec::new(),
    }
}

pub struct TunDevice {
    fd: OwnedFd,
    name: String,
    stop: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
}

impl TunDevice {
    pub fn create(
        ip: Ipv4Addr,
        prefix_len: u8,
        mtu: u16,
        packets_tx: mpsc::Sender<Vec<u8>>,
    ) -> Result<Self> {
        let (fd, name) = if is_elevated() {
            create_configured_fd(ip, prefix_len, mtu)?
        } else {
            let helper = super::helper::create_via_helper(ip, prefix_len, mtu)?;
            (helper.fd, helper.name)
        };
        Self::from_configured_fd(fd, name, packets_tx)
    }

    /// Reattach the reader side to an already-created/configured TUN fd, e.g.
    /// one received over SCM_RIGHTS from the privileged Linux helper.
    pub fn from_configured_fd(
        fd: OwnedFd,
        name: String,
        packets_tx: mpsc::Sender<Vec<u8>>,
    ) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let reader_stop = stop.clone();
        let raw_fd = fd.as_raw_fd();
        let reader = std::thread::Builder::new()
            .name("radrust-tun-rx".into())
            .spawn(move || read_packets(raw_fd, reader_stop, packets_tx))
            .context("spawning Linux TUN reader thread")?;
        Ok(Self {
            fd,
            name,
            stop,
            reader: Some(reader),
        })
    }

    pub fn adapter_name(&self) -> &str {
        &self.name
    }

    /// Inject one IP packet into the local virtual interface.
    pub fn send(&self, packet: &[u8]) -> Result<()> {
        if packet.is_empty() || packet.len() > u16::MAX as usize {
            bail!("invalid IP packet size: {}", packet.len());
        }
        let mut written = 0usize;
        while written < packet.len() {
            let n = unsafe {
                libc::write(
                    self.fd.as_raw_fd(),
                    packet[written..].as_ptr() as *const libc::c_void,
                    packet.len() - written,
                )
            };
            if n > 0 {
                written += n as usize;
                continue;
            }
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            bail!("Linux TUN write failed: {err}");
        }
        Ok(())
    }
}

impl Drop for TunDevice {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        // OwnedFd closes after reader join; the kernel removes the interface
        // and its connected route when the last queue fd is closed.
    }
}

fn create_tun_fd() -> Result<(OwnedFd, String)> {
    let mut last_err = None;
    for index in 0..MAX_INTERFACES {
        let name = format!("radrust{index}");
        let fd = unsafe {
            libc::open(
                TUN_DEVICE.as_ptr() as *const libc::c_char,
                libc::O_RDWR | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            bail!(
                "не удалось открыть /dev/net/tun: {}",
                io::Error::last_os_error()
            );
        }
        let mut req = match IfReq::new(&name) {
            Ok(req) => req,
            Err(err) => {
                unsafe { libc::close(fd) };
                return Err(err);
            }
        };
        req.set_flags(IFF_TUN | IFF_NO_PI);
        let rc = unsafe { libc::ioctl(fd, TUNSETIFF as _, &mut req as *mut IfReq) };
        if rc == 0 {
            let owned = unsafe { OwnedFd::from_raw_fd(fd) };
            return Ok((owned, name));
        }
        let err = io::Error::last_os_error();
        unsafe { libc::close(fd) };
        if err.raw_os_error() == Some(libc::EBUSY) {
            last_err = Some(err);
            continue;
        }
        bail!("TUNSETIFF {name} failed: {err}");
    }
    Err(anyhow!(
        "не удалось создать TUN-интерфейс radrust0..{}: {}",
        MAX_INTERFACES - 1,
        last_err
            .map(|err| err.to_string())
            .unwrap_or_else(|| "нет свободного имени".to_string())
    ))
}

/// Create a TUN interface and configure it with direct ioctls (no external `ip`
/// command, so it works safely with file capability `cap_net_admin+ep`).
pub fn create_configured_fd(ip: Ipv4Addr, prefix_len: u8, mtu: u16) -> Result<(OwnedFd, String)> {
    if mtu == 0 || prefix_len == 0 || prefix_len > 32 {
        bail!("invalid TUN configuration: prefix_len={prefix_len}, mtu={mtu}");
    }
    let (fd, name) = create_tun_fd()?;
    configure_interface(ip, prefix_len, mtu, &name)?;
    Ok((fd, name))
}

fn configure_interface(ip: Ipv4Addr, prefix_len: u8, mtu: u16, name: &str) -> Result<()> {
    let sock = unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0) };
    if sock < 0 {
        bail!(
            "не удалось открыть AF_INET сокет для настройки TUN: {}",
            io::Error::last_os_error()
        );
    }
    let sock = unsafe { OwnedFd::from_raw_fd(sock) };

    let mut req = IfReq::new(name)?;
    req.set_sockaddr(ip);
    run_sock_ioctl(&sock, SIOCSIFADDR, &mut req, "SIOCSIFADDR")?;

    let mut req = IfReq::new(name)?;
    req.set_sockaddr(crate::protocol::prefix_to_netmask(prefix_len));
    run_sock_ioctl(&sock, SIOCSIFNETMASK, &mut req, "SIOCSIFNETMASK")?;

    let mut req = IfReq::new(name)?;
    req.set_mtu(mtu);
    run_sock_ioctl(&sock, SIOCSIFMTU, &mut req, "SIOCSIFMTU")?;

    let mut req = IfReq::new(name)?;
    run_sock_ioctl(&sock, SIOCGIFFLAGS, &mut req, "SIOCGIFFLAGS")?;
    let flags = req.flags();
    req.set_flags(flags | IFF_UP);
    run_sock_ioctl(&sock, SIOCSIFFLAGS, &mut req, "SIOCSIFFLAGS")?;
    Ok(())
}

fn run_sock_ioctl(sock: &OwnedFd, request: c_ulong, req: &mut IfReq, name: &str) -> Result<()> {
    let rc = unsafe { libc::ioctl(sock.as_raw_fd(), request as _, req as *mut IfReq) };
    if rc < 0 {
        bail!("{name} failed: {}", io::Error::last_os_error());
    }
    Ok(())
}

fn read_packets(fd: c_int, stop: Arc<AtomicBool>, packets_tx: mpsc::Sender<Vec<u8>>) {
    let mut buffer = [0u8; 65536];
    while !stop.load(Ordering::Acquire) {
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut pfd, 1, 50) };
        if ready < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }
        if ready == 0 {
            continue;
        }
        if (pfd.revents & libc::POLLIN) == 0 {
            if (pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)) != 0 {
                break;
            }
            continue;
        }
        let n = unsafe { libc::read(fd, buffer.as_mut_ptr() as *mut libc::c_void, buffer.len()) };
        if n > 0 {
            let packet = buffer[..n as usize].to_vec();
            match packets_tx.try_send(packet) {
                Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => {}
                Err(mpsc::error::TrySendError::Closed(_)) => break,
            }
        } else if n == 0 {
            break;
        } else {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted || err.kind() == io::ErrorKind::WouldBlock {
                continue;
            }
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ifreq_layout_matches_linux_abi() {
        assert_eq!(std::mem::size_of::<IfReq>(), 40);
        let mut req = IfReq::new("radrust3").unwrap();
        req.set_flags(IFF_TUN | IFF_NO_PI);
        assert_eq!(req.flags(), 0x1001);
        assert_eq!(
            &req.name[..8].iter().map(|c| *c as u8).collect::<Vec<_>>(),
            b"radrust3"
        );
        assert!(IfReq::new("too-long-interface-name").is_err());
    }

    #[test]
    fn socket_request_fields_are_encoded_for_ioctls() {
        let mut req = IfReq::new("radrust2").unwrap();
        req.set_sockaddr(Ipv4Addr::new(10, 66, 0, 7));
        let sin = unsafe { *(req.data.as_ptr() as *const libc::sockaddr_in) };
        assert_eq!(sin.sin_family, libc::AF_INET as libc::sa_family_t);
        assert_eq!(sin.sin_addr.s_addr, u32::from_ne_bytes([10, 66, 0, 7]));
        let mut req = IfReq::new("radrust2").unwrap();
        req.set_mtu(1200);
        assert_eq!(unsafe { *(req.data.as_ptr() as *const c_int) }, 1200);
    }

    #[test]
    fn probe_reports_linux_backend() {
        let probe = probe();
        assert_eq!(probe.backend, TunBackend::LinuxTun);
        assert_eq!(probe.backend.name(), "Linux TUN");
    }

    /// Run with: `sudo -n cargo test --no-default-features --features client linux_tun -- --ignored`
    #[test]
    #[ignore = "requires root and /dev/net/tun; validates real kernel interface"]
    fn linux_tun_roundtrips_ipv4_packets_and_cleans_up() {
        use std::net::UdpSocket;
        use std::process::Command;
        use std::time::{Duration, Instant};

        assert!(is_elevated(), "test must run as root");
        assert!(tun_device_available(), "/dev/net/tun must exist");
        let (tx, mut rx) = mpsc::channel::<Vec<u8>>(16);
        let device = TunDevice::create(Ipv4Addr::new(10, 66, 0, 1), 16, 1200, tx).unwrap();
        let name = device.adapter_name().to_string();
        assert!(name.starts_with("radrust"));

        let link = Command::new("/usr/sbin/ip")
            .args(["-o", "link", "show", "dev", &name])
            .output()
            .unwrap();
        assert!(link.status.success());
        let link_text = String::from_utf8_lossy(&link.stdout);
        assert!(link_text.contains("mtu 1200"), "{link_text}");
        let addr = Command::new("/usr/sbin/ip")
            .args(["-o", "-4", "addr", "show", "dev", &name])
            .output()
            .unwrap();
        assert!(addr.status.success());
        let addr_text = String::from_utf8_lossy(&addr.stdout);
        assert!(addr_text.contains("10.66.0.1/16"), "{addr_text}");

        // Outbound: a UDP datagram routed to 10.66.0.2 must appear on the TUN reader.
        let socket = UdpSocket::bind("10.66.0.1:0").unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let port = socket.local_addr().unwrap().port();
        socket
            .send_to(b"radrust-tun-out", "10.66.0.2:5555")
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut seen_outbound = None;
        while Instant::now() < deadline {
            if let Ok(packet) = rx.try_recv() {
                if packet.len() >= 28 && packet[0] >> 4 == 4 {
                    let dest_ip = Ipv4Addr::new(packet[16], packet[17], packet[18], packet[19]);
                    let dest_port = u16::from_be_bytes([packet[22], packet[23]]);
                    if dest_ip == Ipv4Addr::new(10, 66, 0, 2) && dest_port == 5555 {
                        seen_outbound = Some(packet);
                        break;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            seen_outbound.is_some(),
            "kernel did not route UDP packet into TUN"
        );

        // Inbound: inject a valid IPv4/UDP packet into TUN and read it from the UDP socket.
        let payload = b"radrust-tun-in";
        let mut packet = Vec::with_capacity(28 + payload.len());
        packet.extend_from_slice(&[0x45, 0x00]);
        let total_len = (20 + 8 + payload.len()) as u16;
        packet.extend_from_slice(&total_len.to_be_bytes());
        packet.extend_from_slice(&[0, 0, 0, 0]); // id, flags/fragment
        packet.push(64); // ttl
        packet.push(17); // udp
        packet.extend_from_slice(&[0, 0]); // checksum placeholder
        packet.extend_from_slice(&[10, 66, 0, 2]); // src
        packet.extend_from_slice(&[10, 66, 0, 1]); // dst
        let checksum = ipv4_checksum(&packet[..20]);
        packet[10..12].copy_from_slice(&checksum.to_be_bytes());
        packet.extend_from_slice(&5555u16.to_be_bytes());
        packet.extend_from_slice(&port.to_be_bytes());
        packet.extend_from_slice(&((8 + payload.len()) as u16).to_be_bytes());
        packet.extend_from_slice(&[0, 0]); // udp checksum optional in IPv4
        packet.extend_from_slice(payload);
        device.send(&packet).unwrap();
        let mut buf = [0u8; 64];
        let (n, src) = socket.recv_from(&mut buf).unwrap();
        assert_eq!(&buf[..n], payload);
        assert_eq!(src, "10.66.0.2:5555".parse().unwrap());

        drop(device);
        std::thread::sleep(Duration::from_millis(100));
        let gone = Command::new("/usr/sbin/ip")
            .args(["link", "show", "dev", &name])
            .output()
            .unwrap();
        assert!(
            !gone.status.success(),
            "interface {name} must be removed on drop"
        );
    }

    fn ipv4_checksum(header: &[u8]) -> u16 {
        let mut sum = 0u32;
        for chunk in header.chunks(2) {
            let word = if chunk.len() == 2 {
                u16::from_be_bytes([chunk[0], chunk[1]])
            } else {
                u16::from_be_bytes([chunk[0], 0])
            };
            sum += word as u32;
        }
        while (sum >> 16) != 0 {
            sum = (sum & 0xffff) + (sum >> 16);
        }
        !(sum as u16)
    }
}
