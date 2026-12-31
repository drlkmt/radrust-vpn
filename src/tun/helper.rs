//! Narrow Unix-socket IPC between an unprivileged client and the TUN helper.
//!
//! The request is a small length-prefixed JSON document. On success the helper
//! replies with a JSON document plus a TUN file descriptor over `SCM_RIGHTS`;
//! no arbitrary interface names, routes or shell commands are accepted.

use std::ffi::{c_int, c_void};
use std::io::{self, Read, Write};
use std::mem::size_of;
use std::net::Ipv4Addr;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
#[cfg(target_os = "macos")]
use std::os::unix::net::UnixListener;
use std::os::unix::net::UnixStream;
#[cfg(target_os = "linux")]
use std::os::unix::process::CommandExt;
#[cfg(target_os = "linux")]
use std::path::Path;
use std::path::PathBuf;
#[cfg(target_os = "linux")]
use std::process::{Command, Stdio};
use std::ptr;
#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_os = "macos")]
use std::sync::Arc;

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};

use super::ADAPTER_NAME;

const PROTOCOL_VERSION: u8 = 1;
const MAX_FRAME: usize = 16 * 1024;
const RADRUST_SUBNET: Ipv4Addr = Ipv4Addr::new(10, 66, 0, 0);
const MIN_MTU: u16 = 576;
const MAX_MTU: u16 = 2000;
#[cfg(target_os = "linux")]
const IPC_FD_ARG: &str = "--ipc-fd";

#[derive(Debug, Serialize, Deserialize)]
struct HelperRequest {
    version: u8,
    ipv4: Ipv4Addr,
    prefix_len: u8,
    mtu: u16,
}

#[derive(Debug, Serialize, Deserialize)]
struct HelperResponse {
    ok: bool,
    error: Option<String>,
    adapter_name: Option<String>,
    backend: Option<String>,
}

pub(crate) struct HelperTun {
    pub fd: OwnedFd,
    pub name: String,
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    pub keepalive: Option<UnixStream>,
}

fn validate_request(request: &HelperRequest) -> Result<()> {
    if request.version != PROTOCOL_VERSION {
        bail!(
            "helper: неподдерживаемая версия протокола {}",
            request.version
        );
    }
    if request.prefix_len != 16 {
        bail!("helper: prefix_len должен быть 16");
    }
    if !crate::protocol::is_usable_host_ip(request.ipv4, RADRUST_SUBNET, 16) {
        bail!("helper: адрес вне RadRust-подсети 10.66.0.0/16");
    }
    if !(MIN_MTU..=MAX_MTU).contains(&request.mtu) {
        bail!("helper: MTU вне допустимого диапазона {MIN_MTU}..={MAX_MTU}");
    }
    Ok(())
}

pub(crate) fn helper_installed() -> bool {
    #[cfg(target_os = "linux")]
    {
        find_helper().is_some()
    }
    #[cfg(target_os = "macos")]
    {
        helper_socket_path().exists()
    }
}

#[cfg(target_os = "linux")]
fn find_helper() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("RADRUST_TUN_HELPER") {
        let path = PathBuf::from(explicit);
        return path.is_file().then_some(path);
    }
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf))
    {
        let sibling = dir.join("radrust-tun-helper");
        if sibling.is_file() {
            return Some(sibling);
        }
    }
    let installed = PathBuf::from("/usr/libexec/radrust-vpn/radrust-tun-helper");
    installed.is_file().then_some(installed)
}

#[cfg(target_os = "macos")]
fn helper_socket_path() -> PathBuf {
    std::env::var_os("RADRUST_TUN_SOCKET")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/var/run/radrust-vpn/tun.sock"))
}

pub(crate) fn create_via_helper(ip: Ipv4Addr, prefix_len: u8, mtu: u16) -> Result<HelperTun> {
    let request = HelperRequest {
        version: PROTOCOL_VERSION,
        ipv4: ip,
        prefix_len,
        mtu,
    };
    validate_request(&request)?;
    #[cfg(target_os = "linux")]
    {
        let helper = find_helper().ok_or_else(|| {
            anyhow!(
                "radrust-tun-helper не найден; установите пакет RadRust или запустите с root/--no-tun"
            )
        })?;
        let (response, fd) = spawn_and_request(&helper, &request)?;
        if !response.ok {
            bail!(
                "{}",
                response
                    .error
                    .unwrap_or_else(|| "radrust-tun-helper завершился с ошибкой".to_string())
            );
        }
        let fd = fd.ok_or_else(|| anyhow!("helper: не передан дескриптор TUN"))?;
        Ok(HelperTun {
            fd,
            name: response
                .adapter_name
                .unwrap_or_else(|| ADAPTER_NAME.to_string()),
            keepalive: None,
        })
    }
    #[cfg(target_os = "macos")]
    {
        let socket = helper_socket_path();
        let mut stream = UnixStream::connect(&socket)
            .with_context(|| format!("подключение к {}", socket.display()))?;
        let payload = serde_json::to_vec(&request).context("сериализация запроса helper")?;
        write_frame(&mut stream, &payload)?;
        stream.flush().context("отправка запроса helper")?;
        let (response, fd) = read_response(&mut stream)?;
        if !response.ok {
            bail!(
                "{}",
                response
                    .error
                    .unwrap_or_else(|| "radrust-tun-helper завершился с ошибкой".to_string())
            );
        }
        let fd = fd.ok_or_else(|| anyhow!("helper: не передан дескриптор TUN"))?;
        Ok(HelperTun {
            fd,
            name: response
                .adapter_name
                .unwrap_or_else(|| ADAPTER_NAME.to_string()),
            keepalive: Some(stream),
        })
    }
}

#[cfg(target_os = "linux")]
fn spawn_and_request(
    helper: &Path,
    request: &HelperRequest,
) -> Result<(HelperResponse, Option<OwnedFd>)> {
    let (mut parent_stream, child_fd) = create_socketpair()?;
    let child_raw = child_fd.as_raw_fd();
    let mut child = Command::new(helper);
    child
        .arg(IPC_FD_ARG)
        .arg("3")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: pre_exec runs between fork and exec; only async-signal-safe
    // libc descriptor operations are performed.
    unsafe {
        child.pre_exec(move || {
            if libc::dup2(child_raw, 3) < 0 {
                return Err(io::Error::last_os_error());
            }
            let flags = libc::fcntl(3, libc::F_GETFD);
            if flags < 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::fcntl(3, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = child
        .spawn()
        .with_context(|| format!("запуск {}", helper.display()))?;
    drop(child_fd);
    let result = (|| -> Result<(HelperResponse, Option<OwnedFd>)> {
        let payload = serde_json::to_vec(request).context("сериализация запроса helper")?;
        write_frame(&mut parent_stream, &payload)?;
        parent_stream.flush().context("отправка запроса helper")?;
        read_response(&mut parent_stream)
    })();
    let status = child.wait().ok();
    match result {
        Ok(value) => Ok(value),
        Err(err) => Err(anyhow!(
            "ошибка обмена с radrust-tun-helper ({status:?}): {err:#}"
        )),
    }
}

#[cfg(target_os = "linux")]
fn create_socketpair() -> Result<(UnixStream, OwnedFd)> {
    let mut fds = [-1 as RawFd; 2];
    let rc = unsafe {
        libc::socketpair(
            libc::AF_UNIX,
            libc::SOCK_STREAM | libc::SOCK_CLOEXEC,
            0,
            fds.as_mut_ptr(),
        )
    };
    if rc < 0 {
        bail!("socketpair failed: {}", io::Error::last_os_error());
    }
    // Both descriptors are owned here; the parent side is wrapped as UnixStream,
    // the child side is handed to the helper through fd 3.
    let parent = unsafe { UnixStream::from_raw_fd(fds[0]) };
    let child = unsafe { OwnedFd::from_raw_fd(fds[1]) };
    Ok((parent, child))
}

fn write_frame(stream: &mut UnixStream, payload: &[u8]) -> Result<()> {
    if payload.is_empty() || payload.len() > MAX_FRAME {
        bail!("helper: недопустимый размер сообщения {}", payload.len());
    }
    stream
        .write_all(&(payload.len() as u32).to_be_bytes())
        .context("запись длины сообщения helper")?;
    stream.write_all(payload).context("запись сообщения helper")
}

fn read_frame(stream: &mut UnixStream) -> Result<Vec<u8>> {
    let mut length = [0u8; 4];
    stream
        .read_exact(&mut length)
        .context("чтение длины сообщения helper")?;
    let length = u32::from_be_bytes(length) as usize;
    if length == 0 || length > MAX_FRAME {
        bail!("helper: недопустимая длина сообщения {length}");
    }
    let mut payload = vec![0u8; length];
    stream
        .read_exact(&mut payload)
        .context("чтение сообщения helper")?;
    Ok(payload)
}

fn read_response(stream: &mut UnixStream) -> Result<(HelperResponse, Option<OwnedFd>)> {
    let length = {
        let mut raw = [0u8; 4];
        stream
            .read_exact(&mut raw)
            .context("чтение длины ответа helper")?;
        let value = u32::from_be_bytes(raw) as usize;
        if value == 0 || value > MAX_FRAME {
            bail!("helper: недопустимая длина ответа {value}");
        }
        value
    };
    let (marker, fd) = recv_marker(stream)?;
    if marker != 1 {
        bail!("helper: некорректный маркер ответа {marker}");
    }
    let mut payload = vec![0u8; length];
    stream
        .read_exact(&mut payload)
        .context("чтение ответа helper")?;
    let response: HelperResponse =
        serde_json::from_slice(&payload).context("разбор ответа helper")?;
    Ok((response, fd))
}

fn write_len(stream: &mut UnixStream, len: usize) -> Result<()> {
    if len == 0 || len > MAX_FRAME {
        bail!("helper: недопустимый размер сообщения {len}");
    }
    stream
        .write_all(&(len as u32).to_be_bytes())
        .context("запись длины сообщения helper")
}

fn send_marker(stream: &mut UnixStream, fd: Option<RawFd>) -> Result<()> {
    let mut marker = [1u8; 1];
    let mut iov = libc::iovec {
        iov_base: marker.as_mut_ptr() as *mut c_void,
        iov_len: marker.len(),
    };
    let mut cmsg_buf = [0u64; 8];
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    message.msg_iov = &mut iov;
    message.msg_iovlen = 1;
    if let Some(fd) = fd {
        message.msg_control = cmsg_buf.as_mut_ptr() as *mut c_void;
        message.msg_controllen = unsafe { libc::CMSG_SPACE(size_of::<c_int>() as u32) as _ };
        unsafe {
            let cmsg = libc::CMSG_FIRSTHDR(&message);
            if cmsg.is_null() {
                bail!("helper: не удалось подготовить SCM_RIGHTS");
            }
            (*cmsg).cmsg_level = libc::SOL_SOCKET;
            (*cmsg).cmsg_type = libc::SCM_RIGHTS;
            (*cmsg).cmsg_len = libc::CMSG_LEN(size_of::<c_int>() as u32) as _;
            ptr::write_unaligned(libc::CMSG_DATA(cmsg) as *mut c_int, fd);
        }
    }
    loop {
        let sent = unsafe { libc::sendmsg(stream.as_raw_fd(), &message, 0) };
        if sent < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            bail!("helper: sendmsg failed: {err}");
        }
        if sent != 1 {
            bail!("helper: sendmsg отправил {sent} байт вместо 1");
        }
        return Ok(());
    }
}

fn recv_marker(stream: &mut UnixStream) -> Result<(u8, Option<OwnedFd>)> {
    let mut marker = [0u8; 1];
    let mut iov = libc::iovec {
        iov_base: marker.as_mut_ptr() as *mut c_void,
        iov_len: marker.len(),
    };
    let mut cmsg_buf = [0u64; 8];
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    message.msg_iov = &mut iov;
    message.msg_iovlen = 1;
    message.msg_control = cmsg_buf.as_mut_ptr() as *mut c_void;
    message.msg_controllen = std::mem::size_of_val(&cmsg_buf) as _;
    let received = loop {
        let received = unsafe { libc::recvmsg(stream.as_raw_fd(), &mut message, 0) };
        if received < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            bail!("helper: recvmsg failed: {err}");
        }
        break received;
    };
    if received == 0 {
        bail!("helper: соединение закрыто до ответа");
    }
    if received != 1 {
        bail!("helper: неожиданный размер маркера {received}");
    }
    let mut received_fd: Option<OwnedFd> = None;
    unsafe {
        let mut cmsg = libc::CMSG_FIRSTHDR(&message);
        while !cmsg.is_null() {
            if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SCM_RIGHTS {
                let cmsg_len = (*cmsg).cmsg_len as usize;
                let data_len = cmsg_len.saturating_sub(libc::CMSG_LEN(0) as usize);
                let count = data_len / size_of::<c_int>();
                let data_ptr = libc::CMSG_DATA(cmsg) as *const c_int;
                for index in 0..count {
                    let raw = ptr::read_unaligned(data_ptr.add(index));
                    if raw < 0 {
                        continue;
                    }
                    if received_fd.is_none() {
                        received_fd = Some(OwnedFd::from_raw_fd(raw));
                    } else {
                        libc::close(raw);
                    }
                }
            }
            cmsg = libc::CMSG_NXTHDR(&message, cmsg);
        }
    }
    Ok((marker[0], received_fd))
}

#[cfg(target_os = "linux")]
fn platform_create_configured_fd(
    ip: Ipv4Addr,
    prefix_len: u8,
    mtu: u16,
) -> Result<(OwnedFd, String)> {
    super::linux::create_configured_fd(ip, prefix_len, mtu)
}

#[cfg(target_os = "macos")]
fn platform_create_configured_fd(
    ip: Ipv4Addr,
    prefix_len: u8,
    mtu: u16,
) -> Result<(OwnedFd, String)> {
    super::macos::create_configured_fd(ip, prefix_len, mtu)
}

fn platform_backend_name() -> &'static str {
    #[cfg(target_os = "linux")]
    {
        "Linux TUN"
    }
    #[cfg(target_os = "macos")]
    {
        "macOS utun"
    }
}

#[cfg(target_os = "linux")]
fn parse_ipc_fd() -> Result<RawFd> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == IPC_FD_ARG {
            let raw = args
                .next()
                .ok_or_else(|| anyhow!("не указан номер fd после {IPC_FD_ARG}"))?;
            let fd: RawFd = raw
                .parse()
                .map_err(|_| anyhow!("некорректный номер fd: {raw}"))?;
            if fd < 0 {
                bail!("номер fd должен быть неотрицательным");
            }
            return Ok(fd);
        }
    }
    bail!("не передан {IPC_FD_ARG}");
}

pub(crate) fn run_helper_cli() -> i32 {
    #[cfg(target_os = "linux")]
    let result = run_linux_helper_cli_inner();
    #[cfg(target_os = "macos")]
    let result = run_macos_daemon();
    match result {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("radrust-tun-helper: {err:#}");
            1
        }
    }
}

#[cfg(target_os = "linux")]
fn run_linux_helper_cli_inner() -> Result<()> {
    let raw_fd = parse_ipc_fd()?;
    // SAFETY: the helper owns the inherited IPC socket descriptor.
    let mut stream = unsafe { UnixStream::from_raw_fd(raw_fd) };
    let payload = read_frame(&mut stream)?;
    let outcome = (|| -> Result<(HelperResponse, Option<OwnedFd>)> {
        let request: HelperRequest =
            serde_json::from_slice(&payload).context("некорректный JSON запроса")?;
        validate_request(&request)?;
        let (fd, adapter_name) =
            platform_create_configured_fd(request.ipv4, request.prefix_len, request.mtu)?;
        Ok((
            HelperResponse {
                ok: true,
                error: None,
                adapter_name: Some(adapter_name),
                backend: Some(platform_backend_name().to_string()),
            },
            Some(fd),
        ))
    })();
    let (response, tun_fd) = match outcome {
        Ok(value) => value,
        Err(err) => (error_response(format!("{err:#}")), None),
    };
    send_response(
        &mut stream,
        &response,
        tun_fd.as_ref().map(|fd| fd.as_raw_fd()),
    )?;
    // The client now owns a duplicate descriptor; closing ours leaves the
    // interface alive until the client closes its copy.
    drop(tun_fd);
    Ok(())
}

fn send_response(
    stream: &mut UnixStream,
    response: &HelperResponse,
    fd: Option<RawFd>,
) -> Result<()> {
    let encoded = serde_json::to_vec(response).context("сериализация ответа helper")?;
    write_len(stream, encoded.len())?;
    send_marker(stream, fd)?;
    stream
        .write_all(&encoded)
        .context("отправка ответа helper")?;
    stream.flush().context("сброс ответа helper")?;
    Ok(())
}

fn error_response(error: impl ToString) -> HelperResponse {
    HelperResponse {
        ok: false,
        error: Some(error.to_string()),
        adapter_name: None,
        backend: Some(platform_backend_name().to_string()),
    }
}

#[cfg(target_os = "macos")]
fn run_macos_daemon() -> Result<()> {
    use std::fs;
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};

    let mut socket = helper_socket_path();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--socket" {
            let value = args
                .next()
                .ok_or_else(|| anyhow!("не указан путь после --socket"))?;
            socket = PathBuf::from(value);
        }
    }
    if let Some(parent) = socket.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("создание каталога {}", parent.display()))?;
        fs::set_permissions(parent, fs::Permissions::from_mode(0o755)).ok();
    }
    match fs::symlink_metadata(&socket) {
        Ok(meta) if meta.file_type().is_socket() => {
            fs::remove_file(&socket)
                .with_context(|| format!("удаление старого сокета {}", socket.display()))?;
        }
        Ok(_) => bail!("путь {} существует и не является сокетом", socket.display()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err).with_context(|| format!("проверка {}", socket.display())),
    }
    let listener = UnixListener::bind(&socket)
        .with_context(|| format!("привязка сокета {}", socket.display()))?;
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o666))
        .with_context(|| format!("права на сокет {}", socket.display()))?;
    // Clear a route that may have remained after an unclean previous helper exit.
    super::macos::remove_subnet_route(16);
    let active = Arc::new(AtomicBool::new(false));
    for incoming in listener.incoming() {
        match incoming {
            Ok(stream) => {
                let active = active.clone();
                std::thread::spawn(move || {
                    if let Err(err) = handle_macos_client(stream, active) {
                        eprintln!("radrust-tun-helper: {err:#}");
                    }
                });
            }
            Err(err) => {
                eprintln!("radrust-tun-helper: accept failed: {err}");
            }
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn handle_macos_client(mut stream: UnixStream, active: Arc<AtomicBool>) -> Result<()> {
    let payload = read_frame(&mut stream)?;
    let request: HelperRequest =
        serde_json::from_slice(&payload).context("некорректный JSON запроса")?;
    validate_request(&request)?;
    if active
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        let response = error_response("helper: TUN-сессия уже активна");
        send_response(&mut stream, &response, None)?;
        return Ok(());
    }
    let outcome = (|| -> Result<()> {
        let (fd, adapter_name) =
            platform_create_configured_fd(request.ipv4, request.prefix_len, request.mtu)?;
        struct RouteGuard(u8);
        impl Drop for RouteGuard {
            fn drop(&mut self) {
                super::macos::remove_subnet_route(self.0);
            }
        }
        let _route_guard = RouteGuard(request.prefix_len);
        let response = HelperResponse {
            ok: true,
            error: None,
            adapter_name: Some(adapter_name),
            backend: Some(platform_backend_name().to_string()),
        };
        send_response(&mut stream, &response, Some(fd.as_raw_fd()))?;
        // Keep only the client's descriptor: the utun interface lives while the
        // client holds its keepalive connection and TUN fd.
        drop(fd);
        let mut ignored = [0u8; 1];
        loop {
            match stream.read(&mut ignored) {
                Ok(0) => break,
                Ok(_) => continue,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        Ok(())
    })();
    if let Err(err) = outcome {
        let response = error_response(format!("{err:#}"));
        let _ = send_response(&mut stream, &response, None);
    }
    active.store(false, Ordering::Release);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_request() -> HelperRequest {
        HelperRequest {
            version: PROTOCOL_VERSION,
            ipv4: Ipv4Addr::new(10, 66, 0, 7),
            prefix_len: 16,
            mtu: 1200,
        }
    }

    #[test]
    fn request_validation_is_narrow() {
        validate_request(&valid_request()).unwrap();
        let mut request = valid_request();
        request.version = 2;
        assert!(validate_request(&request).is_err());
        let mut request = valid_request();
        request.prefix_len = 24;
        assert!(validate_request(&request).is_err());
        let mut request = valid_request();
        request.ipv4 = Ipv4Addr::new(192, 168, 1, 2);
        assert!(validate_request(&request).is_err());
        let mut request = valid_request();
        request.ipv4 = Ipv4Addr::new(10, 66, 0, 0);
        assert!(validate_request(&request).is_err());
        let mut request = valid_request();
        request.mtu = 100;
        assert!(validate_request(&request).is_err());
        let mut request = valid_request();
        request.mtu = 9000;
        assert!(validate_request(&request).is_err());
    }

    #[test]
    fn scm_rights_passes_a_descriptor() {
        use std::os::fd::IntoRawFd;
        let (mut tx, mut rx) = UnixStream::pair().unwrap();
        let (read_end, write_end) = {
            let mut fds = [-1 as RawFd; 2];
            assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
            (unsafe { OwnedFd::from_raw_fd(fds[0]) }, unsafe {
                OwnedFd::from_raw_fd(fds[1])
            })
        };
        assert_eq!(
            unsafe { libc::write(write_end.as_raw_fd(), b"x".as_ptr() as *const c_void, 1) },
            1
        );
        let sent = read_end.into_raw_fd();
        send_marker(&mut tx, Some(sent)).unwrap();
        unsafe { libc::close(sent) };
        let (marker, received) = recv_marker(&mut rx).unwrap();
        assert_eq!(marker, 1);
        let received = received.expect("descriptor must be received");
        let mut byte = [0u8; 1];
        assert_eq!(
            unsafe { libc::read(received.as_raw_fd(), byte.as_mut_ptr() as *mut c_void, 1) },
            1
        );
        assert_eq!(byte, [b'x']);
        drop(write_end);
    }

    #[test]
    fn marker_without_fd_is_supported_for_error_responses() {
        let (mut tx, mut rx) = UnixStream::pair().unwrap();
        send_marker(&mut tx, None).unwrap();
        let (marker, fd) = recv_marker(&mut rx).unwrap();
        assert_eq!(marker, 1);
        assert!(fd.is_none());
    }
}
