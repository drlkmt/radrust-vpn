//! Platform TUN abstraction.
//!
//! Windows uses the bundled Wintun driver. Linux and macOS use the native
//! layer-3 TUN devices through narrow platform backends; the client only
//! depends on this module's common contract.

use std::path::PathBuf;

/// Logical adapter name used as a default in snapshots and logs.
pub const ADAPTER_NAME: &str = "RadRustVPN";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TunBackend {
    Wintun,
    LinuxTun,
    MacOsUtun,
}

impl TunBackend {
    pub fn name(self) -> &'static str {
        match self {
            Self::Wintun => "Wintun",
            Self::LinuxTun => "Linux TUN",
            Self::MacOsUtun => "macOS utun",
        }
    }
}

/// Unified capability/diagnostic result for GUI, CLI `doctor` and `licenses`.
#[derive(Debug, Clone)]
pub struct TunProbe {
    pub backend: TunBackend,
    pub available: bool,
    pub privileged: bool,
    pub can_create: bool,
    pub detail: String,
    pub embedded: bool,
    pub version: Option<&'static str>,
    pub sha256: Option<&'static str>,
    pub license: Option<&'static str>,
    pub paths: Vec<PathBuf>,
}

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{
    diagnostic_wintun_path, is_elevated, locate_wintun, probe_wintun, wintun_available,
    wintun_candidates, WintunDevice, WintunProbe,
};

#[cfg(windows)]
pub type TunDevice = windows::WintunDevice;

#[cfg(windows)]
pub fn probe() -> TunProbe {
    let probe = probe_wintun();
    let available = wintun_available();
    let privileged = is_elevated();
    TunProbe {
        backend: TunBackend::Wintun,
        available,
        privileged,
        can_create: available && privileged,
        detail: probe.detail,
        embedded: probe.embedded,
        version: Some(crate::wintun_embedded::EMBEDDED_WINTUN_VERSION),
        sha256: Some(crate::wintun_embedded::EMBEDDED_WINTUN_SHA256),
        license: Some(crate::wintun_embedded::EMBEDDED_WINTUN_LICENSE),
        paths: wintun_candidates(),
    }
}

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::create_configured_fd as create_configured_tun_fd;
#[cfg(target_os = "linux")]
pub use linux::TunDevice;
#[cfg(target_os = "linux")]
pub fn probe() -> TunProbe {
    linux::probe()
}
#[cfg(target_os = "linux")]
pub fn is_elevated() -> bool {
    linux::is_elevated()
}

#[cfg(unix)]
mod helper;

/// Entry point for the `radrust-tun-helper` binary.
#[cfg(unix)]
pub fn run_tun_helper() -> i32 {
    helper::run_helper_cli()
}

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::TunDevice;
#[cfg(target_os = "macos")]
pub fn probe() -> TunProbe {
    macos::probe()
}
#[cfg(target_os = "macos")]
pub fn is_elevated() -> bool {
    macos::is_elevated()
}
