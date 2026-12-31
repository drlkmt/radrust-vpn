//! Safe-ish wrapper around WireGuard LLC's signed Wintun driver API.
//!
//! Wintun gives us a layer-3 IPv4/IPv6 interface without writing or installing
//! our own kernel driver. The DLL is loaded dynamically; creating an adapter
//! requires an elevated process and Windows installs the signed driver on
//! demand.

use std::ffi::c_void;
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::ptr;
use std::slice;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

use anyhow::{anyhow, bail, Context, Result};
use libloading::Library;
use tokio::sync::mpsc;

use crate::protocol::prefix_to_netmask;
use crate::wintun_embedded::{
    embedded_cache_path, embedded_is_valid, pin_external, prepare_embedded, PreparedDll,
    EMBEDDED_WINTUN_SHA256, EMBEDDED_WINTUN_VERSION,
};

use super::ADAPTER_NAME;
const TUNNEL_TYPE: &str = "RadRust";
const RING_CAPACITY: u32 = 0x40_0000; // 4 MiB, power of two
const ERROR_NO_MORE_ITEMS: u32 = 259;
const WAIT_OBJECT_0: u32 = 0;
const WAIT_TIMEOUT: u32 = 0x102;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[repr(C)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

/// Stable private GUID for our virtual adapter so Windows keeps a consistent
/// network profile between runs.
const ADAPTER_GUID: Guid = Guid {
    data1: 0xB9C8_471D,
    data2: 0x5D3A,
    data3: 0x4A62,
    data4: [0x9A, 0x65, 0x77, 0xA1, 0xE5, 0xD2, 0x4C, 0x10],
};

type CreateAdapterFn =
    unsafe extern "system" fn(*const u16, *const u16, *const Guid) -> *mut c_void;
type CloseAdapterFn = unsafe extern "system" fn(*mut c_void);
type StartSessionFn = unsafe extern "system" fn(*mut c_void, u32) -> *mut c_void;
type EndSessionFn = unsafe extern "system" fn(*mut c_void);
type GetReadWaitEventFn = unsafe extern "system" fn(*mut c_void) -> *mut c_void;
type ReceivePacketFn = unsafe extern "system" fn(*mut c_void, *mut u32) -> *mut u8;
type ReleaseReceivePacketFn = unsafe extern "system" fn(*mut c_void, *const u8);
type AllocateSendPacketFn = unsafe extern "system" fn(*mut c_void, u32) -> *mut u8;
type SendPacketFn = unsafe extern "system" fn(*mut c_void, *const u8);
type GetRunningDriverVersionFn = unsafe extern "system" fn() -> u32;

#[link(name = "kernel32")]
extern "system" {
    fn GetLastError() -> u32;
    fn WaitForSingleObject(handle: *mut c_void, milliseconds: u32) -> u32;
}

#[repr(C)]
struct SidIdentifierAuthority {
    value: [u8; 6],
}

#[link(name = "advapi32")]
extern "system" {
    fn AllocateAndInitializeSid(
        identifier_authority: *mut SidIdentifierAuthority,
        sub_authority_count: u8,
        sub_authority_0: u32,
        sub_authority_1: u32,
        sub_authority_2: u32,
        sub_authority_3: u32,
        sub_authority_4: u32,
        sub_authority_5: u32,
        sub_authority_6: u32,
        sub_authority_7: u32,
        sid: *mut *mut c_void,
    ) -> i32;
    fn CheckTokenMembership(
        token_handle: *mut c_void,
        sid_to_check: *mut c_void,
        is_member: *mut i32,
    ) -> i32;
    fn FreeSid(sid: *mut c_void) -> *mut c_void;
}

use std::os::windows::process::CommandExt as _;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn os_error(code: u32) -> String {
    let io = std::io::Error::from_raw_os_error(code as i32);
    format!("Windows error {code}: {io}")
}

/// True when a Wintun DLL can be selected without touching the filesystem:
/// either an explicit external override exists or the official DLL is
/// compiled into this executable. This never extracts the DLL.
pub fn wintun_available() -> bool {
    if let Some(explicit) = std::env::var_os("RADRUST_WINTUN_DLL") {
        return !explicit.is_empty() && PathBuf::from(explicit).is_file();
    }
    embedded_is_valid()
}

/// Path shown by diagnostics: explicit override or the deterministic cache
/// target of the embedded DLL (which may not exist yet).
pub fn diagnostic_wintun_path() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("RADRUST_WINTUN_DLL") {
        return Some(PathBuf::from(explicit));
    }
    embedded_cache_path().ok()
}

/// Diagnostic locations in selection order. The embedded cache target is
/// listed even before its first extraction. Only `RADRUST_WINTUN_DLL` may
/// select arbitrary external bytes.
pub fn wintun_candidates() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(explicit) = std::env::var_os("RADRUST_WINTUN_DLL") {
        paths.push(PathBuf::from(explicit));
    }
    if embedded_is_valid() {
        if let Ok(path) = embedded_cache_path() {
            paths.push(path);
        }
    }
    paths
}

pub fn locate_wintun() -> Option<PathBuf> {
    wintun_candidates().into_iter().find(|path| path.is_file())
}

fn resolve_wintun(allow_admin_ops: bool) -> Result<PreparedDll> {
    if let Some(explicit) = std::env::var_os("RADRUST_WINTUN_DLL") {
        return pin_external(&PathBuf::from(explicit));
    }
    prepare_embedded(allow_admin_ops)
}

struct Api {
    _library: Library,
    source_path: PathBuf,
    create_adapter: CreateAdapterFn,
    close_adapter: CloseAdapterFn,
    start_session: StartSessionFn,
    end_session: EndSessionFn,
    get_read_wait_event: GetReadWaitEventFn,
    receive_packet: ReceivePacketFn,
    release_receive_packet: ReleaseReceivePacketFn,
    allocate_send_packet: AllocateSendPacketFn,
    send_packet: SendPacketFn,
    get_running_driver_version: GetRunningDriverVersionFn,
}

impl Api {
    fn load() -> Result<Self> {
        let prepared = resolve_wintun(is_elevated())?;
        let load_path = prepared.path.clone();
        // `prepared` pins the verified file against concurrent writers until
        // the loader has mapped it.
        let library = unsafe { Library::new(&prepared.path) }
            .with_context(|| format!("loading {}", load_path.display()))?;
        drop(prepared);
        unsafe {
            let api = Self {
                source_path: load_path,
                create_adapter: *library
                    .get::<CreateAdapterFn>(b"WintunCreateAdapter\0")
                    .context("WintunCreateAdapter export is missing")?,
                close_adapter: *library
                    .get::<CloseAdapterFn>(b"WintunCloseAdapter\0")
                    .context("WintunCloseAdapter export is missing")?,
                start_session: *library
                    .get::<StartSessionFn>(b"WintunStartSession\0")
                    .context("WintunStartSession export is missing")?,
                end_session: *library
                    .get::<EndSessionFn>(b"WintunEndSession\0")
                    .context("WintunEndSession export is missing")?,
                get_read_wait_event: *library
                    .get::<GetReadWaitEventFn>(b"WintunGetReadWaitEvent\0")
                    .context("WintunGetReadWaitEvent export is missing")?,
                receive_packet: *library
                    .get::<ReceivePacketFn>(b"WintunReceivePacket\0")
                    .context("WintunReceivePacket export is missing")?,
                release_receive_packet: *library
                    .get::<ReleaseReceivePacketFn>(b"WintunReleaseReceivePacket\0")
                    .context("WintunReleaseReceivePacket export is missing")?,
                allocate_send_packet: *library
                    .get::<AllocateSendPacketFn>(b"WintunAllocateSendPacket\0")
                    .context("WintunAllocateSendPacket export is missing")?,
                send_packet: *library
                    .get::<SendPacketFn>(b"WintunSendPacket\0")
                    .context("WintunSendPacket export is missing")?,
                get_running_driver_version: *library
                    .get::<GetRunningDriverVersionFn>(b"WintunGetRunningDriverVersion\0")
                    .context("WintunGetRunningDriverVersion export is missing")?,
                _library: library,
            };
            Ok(api)
        }
    }
}

#[derive(Debug, Clone)]
pub struct WintunProbe {
    pub dll_path: Option<PathBuf>,
    pub loaded: bool,
    pub driver_version: Option<u32>,
    pub detail: String,
    /// The DLL is compiled into this executable (and is the selected source).
    pub embedded: bool,
}

/// Load the DLL and query the running driver without creating an adapter.
pub fn probe_wintun() -> WintunProbe {
    let explicit = std::env::var_os("RADRUST_WINTUN_DLL").is_some();
    let embedded = !explicit && embedded_is_valid();
    let dll_path = diagnostic_wintun_path();
    if embedded && !is_elevated() {
        let cache_ready = dll_path.as_ref().is_some_and(|path| path.is_file());
        if !cache_ready {
            return WintunProbe {
                dll_path,
                loaded: false,
                driver_version: None,
                embedded: true,
                detail: format!(
                    "Wintun {EMBEDDED_WINTUN_VERSION} amd64 встроен в EXE (официальный SHA-256 {EMBEDDED_WINTUN_SHA256}); для извлечения и проверки запустите от имени администратора"
                ),
            };
        }
    }
    match Api::load() {
        Ok(api) => {
            let dll_path = Some(api.source_path.clone());
            let version = unsafe { (api.get_running_driver_version)() };
            if version != 0 {
                WintunProbe {
                    dll_path,
                    loaded: true,
                    driver_version: Some(version),
                    embedded,
                    detail: format!(
                        "Wintun {}.{}.{} is loaded",
                        (version >> 16) & 0xffff,
                        (version >> 8) & 0xff,
                        version & 0xff
                    ),
                }
            } else {
                let code = unsafe { GetLastError() };
                WintunProbe {
                    dll_path,
                    loaded: true,
                    driver_version: None,
                    embedded,
                    detail: format!(
                        "DLL loaded; the Wintun driver is not available to this session ({}). It is installed on first elevated adapter creation.",
                        os_error(code)
                    ),
                }
            }
        }
        Err(err) => WintunProbe {
            dll_path,
            loaded: false,
            driver_version: None,
            embedded,
            detail: format!("{err:#}"),
        },
    }
}

/// True when the current process has an elevated administrator token.
pub fn is_elevated() -> bool {
    // Ask the Windows kernel whether the process token contains the enabled
    // Administrators group (SID S-1-5-32-544). Unlike shelling out to
    // `net session`, CheckTokenMembership does not depend on the Server
    // service and works identically on localized Windows installations.
    let mut authority = SidIdentifierAuthority {
        value: [0, 0, 0, 0, 0, 5], // SECURITY_NT_AUTHORITY
    };
    let mut administrators: *mut c_void = ptr::null_mut();
    let allocated = unsafe {
        AllocateAndInitializeSid(
            &mut authority,
            2,
            32,  // SECURITY_BUILTIN_DOMAIN_RID
            544, // DOMAIN_ALIAS_RID_ADMINS
            0,
            0,
            0,
            0,
            0,
            0,
            &mut administrators,
        )
    };
    if allocated == 0 || administrators.is_null() {
        return false;
    }
    let mut is_member: i32 = 0;
    let checked = unsafe { CheckTokenMembership(ptr::null_mut(), administrators, &mut is_member) };
    unsafe {
        FreeSid(administrators);
    }
    checked != 0 && is_member != 0
}

fn run_netsh(args: &[String]) -> Result<()> {
    let output = std::process::Command::new("netsh")
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .context("running netsh.exe")?;
    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "netsh {} failed ({}): {} {}",
            args.join(" "),
            output.status,
            stdout.trim(),
            stderr.trim()
        );
    }
    Ok(())
}

fn configure_interface(ip: Ipv4Addr, prefix_len: u8, mtu: u16) -> Result<()> {
    let mask = prefix_to_netmask(prefix_len);
    run_netsh(&[
        "interface".into(),
        "ipv4".into(),
        "set".into(),
        "address".into(),
        format!("name={ADAPTER_NAME}"),
        "source=static".into(),
        format!("address={ip}"),
        format!("mask={mask}"),
        "gateway=none".into(),
        "store=active".into(),
    ])
    .context("assigning the virtual adapter IPv4 address")?;
    // MTU is best-effort: the IP address is the critical setting. Wintun's
    // default MTU is usable even if this legacy netsh syntax ever changes.
    let _ = run_netsh(&[
        "interface".into(),
        "ipv4".into(),
        "set".into(),
        "subinterface".into(),
        ADAPTER_NAME.into(),
        format!("mtu={mtu}"),
        "store=active".into(),
    ]);
    Ok(())
}

/// A live Wintun adapter/session. Incoming IPv4 packets are delivered on
/// `packets_rx`; call `send` to inject packets received from the overlay.
pub struct WintunDevice {
    api: Api,
    adapter: *mut c_void,
    session: *mut c_void,
    stop: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
}

// Wintun explicitly documents all packet/session functions used here as
// thread-safe; sends are serialized by the single engine task.
unsafe impl Send for WintunDevice {}
unsafe impl Sync for WintunDevice {}

impl WintunDevice {
    pub fn create(
        ip: Ipv4Addr,
        prefix_len: u8,
        mtu: u16,
        packets_tx: mpsc::Sender<Vec<u8>>,
    ) -> Result<Self> {
        let api = Api::load().map_err(|err| {
            anyhow!(
        "{err:#}. Встроенный Wintun не удалось подготовить; запустите клиент от имени администратора, задайте RADRUST_WINTUN_DLL или используйте --no-tun."
            )
        })?;
        let name = wide(ADAPTER_NAME);
        let tunnel = wide(TUNNEL_TYPE);
        let adapter =
            unsafe { (api.create_adapter)(name.as_ptr(), tunnel.as_ptr(), &ADAPTER_GUID) };
        if adapter.is_null() {
            let code = unsafe { GetLastError() };
            bail!(
                "WintunCreateAdapter failed: {}. Запустите терминал от имени администратора; драйвер Wintun устанавливается при первом создании адаптера.",
                os_error(code)
            );
        }
        let session = unsafe { (api.start_session)(adapter, RING_CAPACITY) };
        if session.is_null() {
            let code = unsafe { GetLastError() };
            unsafe { (api.close_adapter)(adapter) };
            bail!("WintunStartSession failed: {}", os_error(code));
        }
        let read_event = unsafe { (api.get_read_wait_event)(session) };
        if read_event.is_null() {
            let code = unsafe { GetLastError() };
            unsafe {
                (api.end_session)(session);
                (api.close_adapter)(adapter);
            }
            bail!("WintunGetReadWaitEvent failed: {}", os_error(code));
        }
        if let Err(err) = configure_interface(ip, prefix_len, mtu) {
            unsafe {
                (api.end_session)(session);
                (api.close_adapter)(adapter);
            }
            return Err(err);
        }
        let stop = Arc::new(AtomicBool::new(false));
        let reader_stop = stop.clone();
        let session_addr = session as usize;
        let event_addr = read_event as usize;
        let receive_packet = api.receive_packet;
        let release_receive_packet = api.release_receive_packet;
        let reader = std::thread::Builder::new()
            .name("radrust-wintun-rx".into())
            .spawn(move || {
                let session = session_addr as *mut c_void;
                let event = event_addr as *mut c_void;
                while !reader_stop.load(Ordering::Acquire) {
                    let mut size = 0u32;
                    let packet = unsafe { (receive_packet)(session, &mut size) };
                    if !packet.is_null() {
                        let owned =
                            unsafe { slice::from_raw_parts(packet, size as usize) }.to_vec();
                        unsafe { (release_receive_packet)(session, packet) };
                        // Never let a slow reader stall Wintun's ring: dropping
                        // is the correct behaviour for an IP datagram device.
                        match packets_tx.try_send(owned) {
                            Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => {}
                            Err(mpsc::error::TrySendError::Closed(_)) => break,
                        }
                        continue;
                    }
                    let code = unsafe { GetLastError() };
                    // ERROR_NO_MORE_ITEMS means the receive ring is empty: wait
                    // briefly for more. EOF and real device errors both end
                    // this reader thread.
                    if code != ERROR_NO_MORE_ITEMS {
                        break;
                    }
                    let wait = unsafe { WaitForSingleObject(event, 50) };
                    if wait == WAIT_TIMEOUT {
                        continue;
                    }
                    if wait != WAIT_OBJECT_0 {
                        break;
                    }
                }
            })
            .context("spawning Wintun reader thread")?;
        Ok(Self {
            api,
            adapter,
            session,
            stop,
            reader: Some(reader),
        })
    }

    /// Inject one IP packet into the local virtual adapter.
    pub fn send(&self, packet: &[u8]) -> Result<()> {
        if packet.is_empty() || packet.len() > u16::MAX as usize {
            bail!("invalid IP packet size: {}", packet.len());
        }
        let ring = unsafe { (self.api.allocate_send_packet)(self.session, packet.len() as u32) };
        if ring.is_null() {
            let code = unsafe { GetLastError() };
            bail!("WintunAllocateSendPacket failed: {}", os_error(code));
        }
        unsafe {
            ptr::copy_nonoverlapping(packet.as_ptr(), ring, packet.len());
            (self.api.send_packet)(self.session, ring);
        }
        Ok(())
    }

    pub fn adapter_name(&self) -> &str {
        ADAPTER_NAME
    }
}

impl Drop for WintunDevice {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        unsafe {
            (self.api.end_session)(self.session);
            (self.api.close_adapter)(self.adapter);
        }
    }
}
