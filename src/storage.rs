use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

pub const SERVER_FILE: &str = "server.json";
pub const PROFILE_FILE: &str = "profile.json";
pub const RUNTIME_FILE: &str = "runtime.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerStateFile {
    pub version: u8,
    pub invite: String,
    /// UDP bind address for `radrust server run`.
    pub listen: String,
    /// PKCS#8 DER, base64url. Never leaves the hub's private state directory.
    pub hub_key_der: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientProfile {
    pub version: u8,
    pub invite: String,
    pub display_name: String,
    pub ui_port: u16,
    pub no_tun: bool,
    #[serde(default)]
    pub last_ip: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeFile {
    pub pid: u32,
    pub ui_port: u16,
    pub ui_token: String,
}

pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let bytes = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_slice(&bytes).with_context(|| format!("parsing {}", path.display()))
}

/// Write state atomically via a sibling temporary file. State files contain
/// credentials (invite or UI token) and stay inside the user-selected directory.
pub fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        }
    }
    let bytes = serde_json::to_vec_pretty(value)?;
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    fs::write(&tmp, bytes).with_context(|| format!("writing {}", tmp.display()))?;
    // server.json/profile.json may contain private keys or invite secrets.
    // On Unix restrict the file to its owner before publishing it.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(&tmp)
            .with_context(|| format!("reading permissions of {}", tmp.display()))?
            .permissions();
        permissions.set_mode(0o600);
        fs::set_permissions(&tmp, permissions)
            .with_context(|| format!("restricting permissions of {}", tmp.display()))?;
    }
    if path.exists() {
        fs::remove_file(path).with_context(|| format!("replacing {}", path.display()))?;
    }
    fs::rename(&tmp, path).with_context(|| format!("publishing {}", path.display()))?;
    Ok(())
}

pub fn server_file(dir: &Path) -> PathBuf {
    dir.join(SERVER_FILE)
}

pub fn profile_file(dir: &Path) -> PathBuf {
    dir.join(PROFILE_FILE)
}

pub fn runtime_file(dir: &Path) -> PathBuf {
    dir.join(RUNTIME_FILE)
}

pub fn load_profile(dir: &Path) -> Result<ClientProfile> {
    read_json(&profile_file(dir))
}

pub fn save_profile(dir: &Path, profile: &ClientProfile) -> Result<()> {
    write_json(&profile_file(dir), profile)
}
