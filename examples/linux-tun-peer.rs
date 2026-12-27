//! Verification-only Linux headless peer with a real kernel TUN interface.
//!
//! It is NOT required by radrust-hub and is not part of the shipped Linux
//! server. The tool exists to validate the Windows Wintun data plane against
//! an independent Linux network stack: it registers in an address-based room
//! over QUIC, attaches 10.66.0.x to `/dev/net/tun`, bridges raw IPv4 packets
//! through the hub relay, and answers relay latency probes.
//!
//! Build on Linux:
//!   cargo build --release --example linux-tun-peer
//! Run as root (needs CAP_NET_ADMIN for tun and `ip`):
//!   linux-tun-peer --invite "<rrv1...>" --remote 127.0.0.1:42801 \
//!       --name Linux-Tun --request-ip 10.66.0.2 --tun radprobe

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("linux-tun-peer is a Linux-only verification helper.");
    std::process::exit(2);
}

#[cfg(target_os = "linux")]
fn main() {
    if let Err(err) = linux_impl::run() {
        eprintln!("linux-tun-peer error: {err:#}");
        std::process::exit(1);
    }
}

#[cfg(target_os = "linux")]
mod linux_impl {
    use std::ffi::c_void;
    use std::fs::{File, OpenOptions};
    use std::io::{self, Write};
    use std::net::SocketAddr;
    use std::os::fd::AsRawFd;
    use std::process::Command;
    use std::time::Duration;

    use anyhow::{anyhow, bail, Context, Result};
    use bytes::Bytes;
    use quinn::Endpoint;
    use radrust::invite::Invite;
    use radrust::protocol::{
        read_frame, write_frame, ClientControl, ServerControl, PROTOCOL_VERSION,
    };
    use radrust::tls::{self, QUIC_SERVER_NAME};
    use tokio::net::lookup_host;
    use tokio::sync::mpsc;
    use tokio::time::timeout;

    const TUNSETIFF: u64 = 0x4004_54ca;
    const IFF_TUN: i16 = 0x0001;
    const IFF_NO_PI: i16 = 0x1000;

    #[repr(C)]
    struct IfReq {
        name: [u8; 16],
        flags: i16,
        _padding: [u8; 22],
    }

    unsafe extern "C" {
        fn ioctl(fd: i32, request: u64, ...) -> i32;
        fn read(fd: i32, buffer: *mut c_void, count: usize) -> isize;
        fn write(fd: i32, buffer: *const c_void, count: usize) -> isize;
    }

    fn arg(args: &[String], key: &str) -> Option<String> {
        args.windows(2)
            .find(|pair| pair[0] == key)
            .map(|pair| pair[1].clone())
    }

    fn attach_tun(name: &str) -> Result<File> {
        if name.is_empty() || name.len() >= 16 {
            bail!("--tun name must be 1..15 ASCII bytes");
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/net/tun")
            .context("opening /dev/net/tun (run as root with CAP_NET_ADMIN)")?;
        let mut request = IfReq {
            name: [0; 16],
            flags: IFF_TUN | IFF_NO_PI,
            _padding: [0; 22],
        };
        request.name[..name.len()].copy_from_slice(name.as_bytes());
        let rc = unsafe {
            ioctl(
                file.as_raw_fd(),
                TUNSETIFF,
                &mut request as *mut IfReq as *mut c_void,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error()).context("TUNSETIFF");
        }
        Ok(file)
    }

    fn run_ip(args: &[&str]) -> Result<()> {
        let status = Command::new("ip")
            .args(args)
            .status()
            .context("running ip")?;
        if !status.success() {
            bail!("ip {:?} failed with {status}", args);
        }
        Ok(())
    }

    fn tun_read(fd: i32, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            let n = unsafe { read(fd, buffer.as_mut_ptr() as *mut c_void, buffer.len()) };
            if n >= 0 {
                return Ok(n as usize);
            }
            let err = io::Error::last_os_error();
            if err.kind() != io::ErrorKind::Interrupted {
                return Err(err);
            }
        }
    }

    fn tun_write_all(file: &mut File, mut data: &[u8]) -> io::Result<()> {
        while !data.is_empty() {
            let n = unsafe { write(file.as_raw_fd(), data.as_ptr() as *const c_void, data.len()) };
            if n > 0 {
                data = &data[n as usize..];
            } else if n == 0 {
                return Err(io::Error::new(io::ErrorKind::WriteZero, "short TUN write"));
            } else {
                let err = io::Error::last_os_error();
                if err.kind() != io::ErrorKind::Interrupted {
                    return Err(err);
                }
            }
        }
        Ok(())
    }

    #[tokio::main]
    pub async fn run() -> Result<()> {
        tls::init_crypto();
        let args: Vec<String> = std::env::args().collect();
        let token = if let Some(path) = arg(&args, "--invite-file") {
            std::fs::read_to_string(&path).with_context(|| format!("reading invite {path}"))?
        } else {
            arg(&args, "--invite").ok_or_else(|| anyhow!("--invite or --invite-file required"))?
        };
        let invite = Invite::decode(token.trim()).context("decoding invite")?;
        let name = arg(&args, "--name").unwrap_or_else(|| "Linux-Tun-Peer".to_string());
        let requested_ip = arg(&args, "--request-ip").unwrap_or_else(|| "10.66.0.2".to_string());
        let tun_name = arg(&args, "--tun").unwrap_or_else(|| "radprobe".to_string());
        let remote_text = arg(&args, "--remote").unwrap_or_else(|| invite.hub_endpoint.clone());
        let cert = invite.certificate_bytes()?;
        let config = tls::quic_client_config(&cert)?;
        let remote: SocketAddr = lookup_host(&remote_text)
            .await
            .with_context(|| format!("resolving {remote_text}"))?
            .find(SocketAddr::is_ipv4)
            .ok_or_else(|| anyhow!("no IPv4 address for {remote_text}"))?;
        let mut endpoint = Endpoint::client(SocketAddr::from(([0, 0, 0, 0], 0)))?;
        endpoint.set_default_client_config(config);
        let connection = timeout(
            Duration::from_secs(10),
            endpoint.connect(remote, QUIC_SERVER_NAME)?,
        )
        .await
        .context("QUIC connect timeout")?
        .map_err(|e| anyhow!("QUIC connect: {e}"))?;
        let (mut send, mut recv) = timeout(Duration::from_secs(10), connection.open_bi())
            .await
            .context("open_bi timeout")??;
        write_frame(
            &mut send,
            &ClientControl::Register {
                protocol: PROTOCOL_VERSION,
                network_id: invite.network_id.clone(),
                network_key: invite.network_key.clone(),
                display_name: name.clone(),
                requested_ip: Some(requested_ip),
                p2p_pubkey: None,
                p2p_cert_der: None,
                roster_refresh: false,
                topology_v1: false,
                topology_chunked_v1: false,
                health_v1: false,
            },
        )
        .await?;
        let first: ServerControl = timeout(Duration::from_secs(10), read_frame(&mut recv))
            .await
            .context("register reply timeout")??;
        let (assigned_ip, prefix_len) = match first {
            ServerControl::RegisterOk {
                assigned_ip,
                prefix_len,
                ..
            } => (assigned_ip, prefix_len),
            ServerControl::RegisterError { code, message } => {
                bail!("hub rejected: {code}: {message}")
            }
            other => bail!("unexpected first control frame: {other:?}"),
        };

        let tun = attach_tun(&tun_name)?;
        let mut writer = tun.try_clone()?;
        let fd = tun.as_raw_fd();
        let address_cidr = format!("{assigned_ip}/{prefix_len}");
        run_ip(&["addr", "add", &address_cidr, "dev", &tun_name])?;
        run_ip(&["link", "set", "dev", &tun_name, "mtu", "1200", "up"])?;
        println!("LINUX_TUN_READY name={tun_name} ip={address_cidr} hub={remote} identity={name}");
        std::io::stdout().flush().ok();

        let (tun_tx, mut tun_rx) = mpsc::channel::<Vec<u8>>(2048);
        std::thread::spawn(move || {
            let mut buffer = vec![0u8; 65_536];
            loop {
                match tun_read(fd, &mut buffer) {
                    Ok(0) => break,
                    Ok(n) => {
                        if tun_tx.blocking_send(buffer[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                    Err(err) => {
                        eprintln!("[linux-peer] TUN read: {err}");
                        break;
                    }
                }
            }
        });

        loop {
            tokio::select! {
                datagram = connection.read_datagram() => {
                    match datagram {
                        Ok(packet) => {
                            if packet.first().map(|b| b >> 4) == Some(4) {
                                if let Err(err) = tun_write_all(&mut writer, &packet) {
                                    eprintln!("[linux-peer] TUN write: {err}");
                                }
                            }
                        }
                        Err(err) => { eprintln!("[linux-peer] hub datagram stream closed: {err}"); break; }
                    }
                }
                control = read_frame::<_, ServerControl>(&mut recv) => {
                    match control {
                        Ok(ServerControl::Ping { from_ip, nonce }) => {
                            write_frame(&mut send, &ClientControl::PingReply { to_ip: from_ip, nonce }).await?;
                        }
                        Ok(ServerControl::PeerList { peers }) => println!("[linux-peer] roster: {} peer(s)", peers.len()),
                        Ok(_) => {}
                        Err(err) => { eprintln!("[linux-peer] hub control closed: {err:#}"); break; }
                    }
                }
                packet = tun_rx.recv() => {
                    match packet {
                        Some(packet) => {
                            if let Err(err) = connection.send_datagram(Bytes::from(packet)) {
                                eprintln!("[linux-peer] hub send datagram: {err}");
                            }
                        }
                        None => break,
                    }
                }
                _ = tokio::signal::ctrl_c() => break,
            }
        }
        connection.close(quinn::VarInt::from_u32(0), b"linux peer done");
        Ok(())
    }
}
