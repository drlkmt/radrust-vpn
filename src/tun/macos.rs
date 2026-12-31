//! macOS layer-3 `utun` backend.
//!
//! utun sockets carry a 4-byte address-family prefix per packet and normally
//! require root or a privileged LaunchDaemon helper. Direct mode is used for
//! tests/headless root use; the GUI uses the helper on top of this backend.

use std::ffi::{c_char, c_int, c_ulong, c_void, CStr};
use std::io;
use std::net::Ipv4Addr;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

use anyhow::{bail, Context, Result};
use tokio::sync::mpsc;

use super::{TunBackend, TunProbe};

const AF_SYSTEM: c_int = 32;
const AF_SYS_CONTROL: u16 = 2;
const SYSPROTO_CONTROL: c_int = 2;
const UTUN_CONTROL_NAME: &[u8] = b"com.apple.net.utun_control\0";
const UTUN_OPT_IFNAME: c_int = 2;
/// _IOWR('N', 3, struct ctl_info): sizeof(ctl_info) == 100.
const CTLIOCGINFO: c_ulong = 0xc064_4e03;
const IFNAMSIZ: usize = 16;

#[repr(C)]
struct CtlInfo {
    ctl_id: u32,
    ctl_name: [c_char; 96],
}

#[repr(C)]
struct SockaddrCtl {
    sc_len: u8,
    sc_family: u8,
    ss_sysaddr: u16,
    sc_id: u32,
    sc_unit: u32,
    sc_reserved: [u32; 5],
}

pub fn is_elevated() -> bool {
    unsafe { libc::geteuid() == 0 }
}

pub fn probe() -> TunProbe {
    let privileged = is_elevated();
    let helper_available = super::helper::helper_installed();
    let available = privileged || helper_available;
    TunProbe {
        backend: TunBackend::MacOsUtun,
        available,
        privileged,
        can_create: available,
        detail: if privileged {
            "готов к созданию utun-интерфейса (root)".to_string()
        } else if helper_available {
            "готов через radrust-tun-helper".to_string()
        } else {
            "нужен root или привилегированный radrust-tun-helper".to_string()
        },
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
    _keepalive: Option<UnixStream>,
}

impl TunDevice {
    pub fn create(
        ip: Ipv4Addr,
        prefix_len: u8,
        mtu: u16,
        packets_tx: mpsc::Sender<Vec<u8>>,
    ) -> Result<Self> {
        let (fd, name, keepalive) = if is_elevated() {
            let (fd, name) = create_configured_fd(ip, prefix_len, mtu)?;
            (fd, name, None)
        } else {
            let helper = super::helper::create_via_helper(ip, prefix_len, mtu)?;
            (helper.fd, helper.name, helper.keepalive)
        };
        Self::from_configured_fd(fd, name, packets_tx, keepalive)
    }

    pub fn from_configured_fd(
        fd: OwnedFd,
        name: String,
        packets_tx: mpsc::Sender<Vec<u8>>,
        keepalive: Option<UnixStream>,
    ) -> Result<Self> {
        let raw_fd = fd.as_raw_fd();
        let stop = Arc::new(AtomicBool::new(false));
        let reader_stop = stop.clone();
        let reader = std::thread::Builder::new()
            .name("radrust-tun-rx".into())
            .spawn(move || read_packets(raw_fd, reader_stop, packets_tx))
            .context("spawning macOS utun reader thread")?;
        Ok(Self {
            fd,
            name,
            stop,
            reader: Some(reader),
            _keepalive: keepalive,
        })
    }

    pub fn adapter_name(&self) -> &str {
        &self.name
    }

    pub fn send(&self, packet: &[u8]) -> Result<()> {
        if packet.is_empty() || packet.len() > u16::MAX as usize {
            bail!("invalid IP packet size: {}", packet.len());
        }
        let framed = encode_packet(packet);
        let mut written = 0usize;
        while written < framed.len() {
            let n = unsafe {
                libc::write(
                    self.fd.as_raw_fd(),
                    framed[written..].as_ptr() as *const c_void,
                    framed.len() - written,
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
            bail!("macOS utun write failed: {err}");
        }
        Ok(())
    }
}

/// Create and configure utun; used by direct root mode and the helper.
pub fn create_configured_fd(ip: Ipv4Addr, prefix_len: u8, mtu: u16) -> Result<(OwnedFd, String)> {
    if mtu == 0 || prefix_len == 0 || prefix_len > 32 {
        bail!("invalid TUN configuration: prefix_len={prefix_len}, mtu={mtu}");
    }
    let fd = unsafe { libc::socket(AF_SYSTEM, libc::SOCK_DGRAM, SYSPROTO_CONTROL) };
    if fd < 0 {
        bail!("socket(PF_SYSTEM) failed: {}", io::Error::last_os_error());
    }
    let close_raw = || unsafe {
        libc::close(fd);
    };
    let mut info = CtlInfo {
        ctl_id: 0,
        ctl_name: [0; 96],
    };
    for (dst, src) in info.ctl_name.iter_mut().zip(UTUN_CONTROL_NAME.iter()) {
        *dst = *src as c_char;
    }
    if unsafe { libc::ioctl(fd, CTLIOCGINFO as _, &mut info) } < 0 {
        let err = io::Error::last_os_error();
        close_raw();
        bail!("CTLIOCGINFO failed: {err}");
    }
    let control = SockaddrCtl {
        sc_len: std::mem::size_of::<SockaddrCtl>() as u8,
        sc_family: AF_SYSTEM as u8,
        ss_sysaddr: AF_SYS_CONTROL,
        sc_id: info.ctl_id,
        sc_unit: 0,
        sc_reserved: [0; 5],
    };
    let rc = unsafe {
        libc::connect(
            fd,
            &control as *const SockaddrCtl as *const libc::sockaddr,
            std::mem::size_of::<SockaddrCtl>() as libc::socklen_t,
        )
    };
    if rc < 0 {
        let err = io::Error::last_os_error();
        close_raw();
        bail!("connecting utun control socket failed: {err}");
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let raw_fd = fd.as_raw_fd();
    let mut name_buf = [0u8; 64];
    let mut name_len = name_buf.len() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            raw_fd,
            SYSPROTO_CONTROL,
            UTUN_OPT_IFNAME,
            name_buf.as_mut_ptr() as *mut c_void,
            &mut name_len,
        )
    };
    if rc < 0 {
        let err = io::Error::last_os_error();
        bail!("UTUN_OPT_IFNAME failed: {err}");
    }
    let name = CStr::from_bytes_until_nul(&name_buf)
        .map_err(|_| anyhow::anyhow!("utun interface name is not NUL-terminated"))?
        .to_string_lossy()
        .into_owned();
    if name.is_empty() || name.len() >= IFNAMSIZ {
        bail!("unexpected utun interface name: {name:?}");
    }
    configure_interface(ip, prefix_len, mtu, &name)?;
    Ok((fd, name))
}

/// Remove the subnet route after a helper session ends. Best-effort: routes
/// tied to a removed utun may already be gone.
pub fn remove_subnet_route(prefix_len: u8) {
    let mask = crate::protocol::prefix_to_netmask(prefix_len);
    let network = u32::from(RADRUST_SUBNET) & u32::from(mask);
    let network = Ipv4Addr::from(network);
    let args = vec![
        "-n".to_string(),
        "delete".to_string(),
        "-net".to_string(),
        format!("{network}/{prefix_len}"),
    ];
    let _ = run_command("/sbin/route", &args);
}

const RADRUST_SUBNET: Ipv4Addr = Ipv4Addr::new(10, 66, 0, 0);

impl Drop for TunDevice {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

fn encode_packet(packet: &[u8]) -> Vec<u8> {
    let mut framed = Vec::with_capacity(4 + packet.len());
    framed.extend_from_slice(&(libc::AF_INET as u32).to_be_bytes());
    framed.extend_from_slice(packet);
    framed
}

fn decode_packet(raw: &[u8]) -> Option<Vec<u8>> {
    if raw.len() < 4 {
        return None;
    }
    let family = u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]);
    if family != libc::AF_INET as u32 || raw.len() == 4 {
        return None;
    }
    Some(raw[4..].to_vec())
}

fn interface_commands(
    ip: Ipv4Addr,
    prefix_len: u8,
    mtu: u16,
    name: &str,
) -> Vec<(String, Vec<String>)> {
    let mask = crate::protocol::prefix_to_netmask(prefix_len);
    let network = u32::from(ip) & u32::from(mask);
    let network_ip = Ipv4Addr::from(network);
    vec![
        (
            "/sbin/ifconfig".to_string(),
            vec![
                name.to_string(),
                "inet".into(),
                ip.to_string(),
                ip.to_string(),
                "netmask".into(),
                mask.to_string(),
                "mtu".into(),
                mtu.to_string(),
                "up".into(),
            ],
        ),
        (
            "/sbin/route".to_string(),
            vec![
                "-n".into(),
                "add".into(),
                "-net".into(),
                format!("{network_ip}/{prefix_len}"),
                "-interface".into(),
                name.to_string(),
            ],
        ),
    ]
}

fn run_command(path: &str, args: &[String]) -> Result<()> {
    let output = Command::new(path)
        .args(args)
        .output()
        .with_context(|| format!("running {path}"))?;
    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "{} {} failed ({}): {} {}",
            path,
            args.join(" "),
            output.status,
            stdout.trim(),
            stderr.trim()
        );
    }
    Ok(())
}

fn configure_interface(ip: Ipv4Addr, prefix_len: u8, mtu: u16, name: &str) -> Result<()> {
    for (path, args) in interface_commands(ip, prefix_len, mtu, name) {
        run_command(&path, &args)?;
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
        let n = unsafe { libc::read(fd, buffer.as_mut_ptr() as *mut c_void, buffer.len()) };
        if n > 0 {
            if let Some(packet) = decode_packet(&buffer[..n as usize]) {
                match packets_tx.try_send(packet) {
                    Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => {}
                    Err(mpsc::error::TrySendError::Closed(_)) => break,
                }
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
    fn utun_packets_have_af_inet_prefix() {
        let payload = [0x45, 0, 0, 20];
        let framed = encode_packet(&payload);
        assert_eq!(framed, vec![0, 0, 0, 2, 0x45, 0, 0, 20]);
        assert_eq!(decode_packet(&framed).unwrap(), payload);
        assert!(decode_packet(&[0, 0, 0, 2]).is_none());
        assert!(decode_packet(&[0, 0, 0, 30, 0x60]).is_none());
    }

    #[test]
    fn interface_commands_use_ipv4_subnet_route() {
        let commands = interface_commands(Ipv4Addr::new(10, 66, 0, 7), 16, 1200, "utun5");
        assert_eq!(commands[0].0, "/sbin/ifconfig");
        assert!(commands[0].1.contains(&"10.66.0.7".to_string()));
        assert!(commands[0].1.contains(&"255.255.0.0".to_string()));
        assert_eq!(commands[1].0, "/sbin/route");
        assert!(commands[1].1.contains(&"10.66.0.0/16".to_string()));
        assert!(commands[1].1.contains(&"utun5".to_string()));
    }

    #[test]
    fn probe_reports_macos_backend() {
        let probe = probe();
        assert_eq!(probe.backend, TunBackend::MacOsUtun);
        assert_eq!(probe.backend.name(), "macOS utun");
    }
}
