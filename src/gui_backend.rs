//! In-process backend for the native desktop GUI.
//!
//! The GUI is a client-only multi-room application. Each saved network is a
//! room address (IP/domain[:port]) hosted by the separate `radrust-hub.exe`
//! CLI. Every connected room has its own client engine, virtual address,
//! roster, latency and data plane, and any number of rooms may run concurrently.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::client::{normalize_room_address, probe_open_room, run_client_core};
use crate::diagnostics::DiagnosticKind;
use crate::invite::Invite;
use crate::protocol::MAX_NAME_CHARS;
use crate::state::{ClientState, Snapshot};
use crate::storage::{self, ClientProfile};
use crate::tun;
use crate::util::{hex_encode, now_ms, random_bytes, sanitize_name};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedNetwork {
    pub id: String,
    pub name: String,
    /// Normalized `host:port` of the CLI-hosted room. Always present in v2.
    #[serde(default)]
    pub address: String,
    pub created_at_ms: u64,
    pub last_used_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuiStore {
    pub version: u8,
    pub display_name: String,
    pub networks: Vec<SavedNetwork>,
    pub use_tun: bool,
}

#[derive(Debug, Clone)]
pub struct GuiModel {
    pub store: GuiStore,
    /// Most recent status snapshot for each currently running room engine.
    pub snapshots: HashMap<String, Snapshot>,
    pub last_error: Option<String>,
    pub can_wintun: bool,
    pub elevated: bool,
    pub tun_backend: String,
    pub tun_detail: String,
    pub generation: u64,
}

pub enum BackendCmd {
    AddNetwork {
        display_name: String,
        address: String,
        use_tun: bool,
    },
    ConnectRoom {
        id: String,
        use_tun: bool,
    },
    ConnectAll {
        use_tun: bool,
    },
    DisconnectRoom {
        id: String,
    },
    DisconnectAll,
    /// Ask one active room engine to reset its P2P backoff and re-dial now.
    RetryP2p {
        id: String,
    },
    /// Reset backoff and retry P2P only for one participant of an active room.
    RetryPeerP2p {
        id: String,
        peer_ip: String,
    },
    /// Start an active latency or data-plane echo check for one participant.
    RunDiagnostic {
        id: String,
        peer_ip: String,
        kind: DiagnosticKind,
    },
    /// Dismiss the stored diagnostic strip for one participant.
    DismissDiagnostic {
        id: String,
        peer_ip: String,
    },
    /// Open/close the live topology view and its telemetry subscription.
    WatchTopology {
        id: String,
        enabled: bool,
    },
    /// Ask one health_v1 participant to inspect a single local TCP port.
    CheckPort {
        id: String,
        peer_ip: String,
        port: u16,
        request_id: u64,
    },
    Forget {
        id: String,
    },
    UpdateSettings {
        display_name: String,
        use_tun: bool,
    },
    Shutdown,
}

#[derive(Clone)]
pub struct GuiShared {
    inner: Arc<Mutex<GuiModel>>,
}

impl GuiShared {
    pub fn get(&self) -> GuiModel {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn update<F: FnOnce(&mut GuiModel)>(&self, f: F) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut guard);
    }
}

struct GuiPaths {
    root: PathBuf,
    store_file: PathBuf,
    clients: PathBuf,
}

impl GuiPaths {
    fn discover() -> Self {
        let root = if let Some(explicit) = std::env::var_os("RADRUST_GUI_DATA") {
            PathBuf::from(explicit)
        } else {
            gui_root_with_env(|key| std::env::var_os(key))
        };
        Self::from_root(root)
    }

    fn from_root(root: PathBuf) -> Self {
        Self {
            store_file: root.join("settings.json"),
            clients: root.join("clients"),
            root,
        }
    }
}

fn gui_root_with_env(env: impl Fn(&str) -> Option<std::ffi::OsString>) -> PathBuf {
    #[cfg(windows)]
    {
        let base = env("LOCALAPPDATA")
            .or_else(|| env("APPDATA"))
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        base.join("RadRustVPN").join("gui")
    }
    #[cfg(target_os = "linux")]
    {
        let base = env("XDG_DATA_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                env("HOME")
                    .filter(|value| !value.is_empty())
                    .map(|home| PathBuf::from(home).join(".local").join("share"))
            })
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        base.join("radrust-vpn").join("gui")
    }
    #[cfg(target_os = "macos")]
    {
        let base = env("HOME")
            .filter(|value| !value.is_empty())
            .map(|home| {
                PathBuf::from(home)
                    .join("Library")
                    .join("Application Support")
            })
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        base.join("RadRustVPN").join("gui")
    }
}

fn default_display_name() -> String {
    let raw = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "Пользователь".to_string());
    let cleaned = sanitize_name(&raw, MAX_NAME_CHARS);
    if cleaned.is_empty() {
        "Пользователь".to_string()
    } else {
        cleaned
    }
}

impl GuiStore {
    fn load(path: &Path, can_wintun: bool) -> Self {
        if path.exists() {
            if let Ok(mut store) = storage::read_json::<GuiStore>(path) {
                if store.version == 1 || store.version == 2 {
                    store.version = 2;
                    store.display_name = sanitize_name(&store.display_name, MAX_NAME_CHARS);
                    if store.display_name.is_empty() {
                        store.display_name = default_display_name();
                    }
                    // Version 1 hosted/member entries were invite based. They
                    // have no room address and cannot be used by the new
                    // client-only address model.
                    store.networks.retain(|n| !n.address.trim().is_empty());
                    for network in &mut store.networks {
                        network.address = normalize_room_address(&network.address)
                            .unwrap_or_else(|_| network.address.clone());
                    }
                    store.use_tun = store.use_tun && can_wintun;
                    return store;
                }
            }
        }
        Self {
            version: 2,
            display_name: default_display_name(),
            networks: Vec::new(),
            use_tun: can_wintun,
        }
    }
}

enum BackendEvent {
    Finished {
        id: String,
        generation: u64,
        error: Option<String>,
    },
}

struct ActiveSession {
    generation: u64,
    uses_tun: bool,
    client: ClientState,
    task: JoinHandle<()>,
    monitor: JoinHandle<()>,
}

struct Backend {
    shared: GuiShared,
    paths: GuiPaths,
    store: GuiStore,
    can_wintun: bool,
    active: HashMap<String, ActiveSession>,
    events_tx: UnboundedSender<BackendEvent>,
}

impl Backend {
    fn publish_store(&self) {
        let store = self.store.clone();
        self.shared.update(|m| m.store = store);
    }

    fn save_store(&self) -> Result<()> {
        storage::write_json(&self.paths.store_file, &self.store)
            .context("сохранение настроек приложения")
    }

    fn report_error(&self, message: impl Into<String>) {
        let message = message.into();
        self.shared.update(|m| m.last_error = Some(message));
    }

    fn set_display_name(&mut self, raw: &str) -> Result<String> {
        let name = sanitize_name(raw, MAX_NAME_CHARS);
        if name.is_empty() {
            bail!("Имя в сети не может быть пустым");
        }
        self.store.display_name = name.clone();
        Ok(name)
    }

    fn start_room(&mut self, network: SavedNetwork, use_tun: bool) -> Result<()> {
        if self.active.contains_key(&network.id) {
            return Ok(());
        }
        let client_dir = self.paths.clients.join(&network.id);
        let mut profile: ClientProfile =
            storage::load_profile(&client_dir).context("сохранённый профиль комнаты не найден")?;
        let display = sanitize_name(&self.store.display_name, MAX_NAME_CHARS);
        if display.is_empty() {
            bail!("Имя в сети не может быть пустым");
        }
        // Windows Wintun adapter/routing is attached to one room at a time.
        // Additional simultaneous rooms remain fully connected for roster,
        // latency and relay data, but run in control-only mode until the
        // primary room is closed.
        let tun_already_attached = self.active.values().any(|session| session.uses_tun);
        let effective_tun = use_tun && self.can_wintun && !tun_already_attached;
        profile.display_name = display;
        profile.ui_port = 0;
        profile.no_tun = !effective_tun;
        storage::save_profile(&client_dir, &profile)?;
        let invite = Invite::decode(&profile.invite).context("повреждён профиль комнаты")?;
        let (client, cmd_rx) = ClientState::new(&profile, &invite, &client_dir);
        let generation = {
            let mut updated = 0;
            self.shared.update(|m| {
                m.generation = m.generation.wrapping_add(1);
                updated = m.generation;
                m.last_error = None;
            });
            updated
        };
        let task_client = client.clone();
        let task_id = network.id.clone();
        let events = self.events_tx.clone();
        let task = tokio::spawn(async move {
            let result = run_client_core(profile, task_client, cmd_rx).await;
            let error = result.err().map(|e| format!("{e:#}"));
            let _ = events.send(BackendEvent::Finished {
                id: task_id,
                generation,
                error,
            });
        });
        let monitor_client = client.clone();
        let shared = self.shared.clone();
        let monitor_id = network.id.clone();
        let room_name = network.name.clone();
        let monitor = tokio::spawn(async move {
            loop {
                let snapshot = monitor_client.snapshot().await;
                shared.update(|m| {
                    let mut snapshot = snapshot.clone();
                    if snapshot.state == "error" {
                        if let Some(error) = &m.last_error {
                            snapshot.last_error = Some(format!("{room_name}: {error}"));
                        }
                    }
                    m.snapshots.insert(monitor_id.clone(), snapshot);
                });
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
        });
        self.active.insert(
            network.id,
            ActiveSession {
                generation,
                uses_tun: effective_tun,
                client,
                task,
                monitor,
            },
        );
        Ok(())
    }

    async fn stop_room(&mut self, id: &str) {
        let Some(mut active) = self.active.remove(id) else {
            return;
        };
        active.monitor.abort();
        active.client.request_shutdown();
        if timeout(Duration::from_secs(4), &mut active.task)
            .await
            .is_err()
        {
            active.task.abort();
        }
        self.shared.update(|m| {
            m.snapshots.remove(id);
        });
    }

    async fn stop_all(&mut self) {
        let ids: Vec<String> = self.active.keys().cloned().collect();
        for id in ids {
            self.stop_room(&id).await;
        }
    }

    async fn on_finished(&mut self, id: String, generation: u64, error: Option<String>) {
        if self.active.get(&id).map(|a| a.generation) != Some(generation) {
            return;
        }
        let Some(active) = self.active.remove(&id) else {
            return;
        };
        active.monitor.abort();
        let final_snapshot = active.client.snapshot().await;
        let room_name = self
            .store
            .networks
            .iter()
            .find(|n| n.id == id)
            .map(|n| n.name.clone())
            .unwrap_or_else(|| "Сеть".to_string());
        self.shared.update(|m| {
            m.snapshots.remove(&id);
            if let Some(err) = error {
                m.last_error = Some(format!("{room_name}: {err}"));
            } else if final_snapshot.state == "error" {
                let detail = final_snapshot
                    .last_error
                    .unwrap_or_else(|| "ошибка подключения".to_string());
                m.last_error = Some(format!("{room_name}: {detail}"));
            }
        });
    }

    async fn add_network(
        &mut self,
        display_name: &str,
        address: &str,
        use_tun: bool,
    ) -> Result<()> {
        let display = self.set_display_name(display_name)?;
        let normalized = normalize_room_address(address)?;
        if let Some(existing) = self.store.networks.iter().find(|n| n.address == normalized) {
            bail!(
                "Сеть {} уже добавлена как «{}». Выберите её в списке комнат.",
                normalized,
                existing.name
            );
        }
        self.shared.update(|m| m.last_error = None);
        // Network I/O: resolves DNS, performs first-contact TLS and registers
        // with the open hosting CLI. Only the pinned certificate is persisted.
        let invite = probe_open_room(&normalized, &display).await?;
        let invite_token = invite.encode()?;
        let id = hex_encode(&random_bytes::<8>());
        let client_dir = self.paths.clients.join(&id);
        let effective_tun = use_tun && self.can_wintun;
        let profile = ClientProfile {
            version: 1,
            invite: invite_token,
            display_name: display,
            ui_port: 0,
            no_tun: !effective_tun,
            last_ip: None,
        };
        storage::save_profile(&client_dir, &profile).context("сохранение профиля комнаты")?;
        let now = now_ms();
        let network = SavedNetwork {
            id: id.clone(),
            name: invite.network_name.clone(),
            address: normalized,
            created_at_ms: now,
            last_used_ms: now,
        };
        self.store.version = 2;
        self.store.networks.push(network.clone());
        if let Err(err) = self.save_store() {
            self.store.networks.retain(|n| n.id != id);
            let _ = fs::remove_dir_all(&client_dir);
            return Err(err);
        }
        self.publish_store();
        self.start_room(network, use_tun)
    }

    fn connect_room(&mut self, id: &str, use_tun: bool) -> Result<()> {
        let Some(network) = self.store.networks.iter().find(|n| n.id == id).cloned() else {
            bail!("Добавленная сеть не найдена");
        };
        let now = now_ms();
        if let Some(net) = self.store.networks.iter_mut().find(|n| n.id == id) {
            net.last_used_ms = now;
        }
        let _ = self.save_store();
        self.publish_store();
        self.start_room(network, use_tun)
    }

    fn connect_all(&mut self, use_tun: bool) -> Result<()> {
        let networks = self.store.networks.clone();
        let mut first_error = None;
        for network in networks {
            if let Err(err) = self.start_room(network, use_tun) {
                if first_error.is_none() {
                    first_error = Some(err);
                }
            }
        }
        if let Some(err) = first_error {
            return Err(err);
        }
        Ok(())
    }

    async fn forget(&mut self, id: &str) -> Result<()> {
        self.stop_room(id).await;
        let before = self.store.networks.len();
        self.store.networks.retain(|n| n.id != id);
        if self.store.networks.len() == before {
            return Ok(());
        }
        self.save_store()?;
        if id.chars().all(|c| c.is_ascii_hexdigit()) && id.len() == 16 {
            let _ = fs::remove_dir_all(self.paths.clients.join(id));
        }
        self.shared.update(|m| {
            m.snapshots.remove(id);
            m.last_error = None;
        });
        self.publish_store();
        Ok(())
    }

    async fn handle_command(&mut self, command: BackendCmd) -> Result<()> {
        match command {
            BackendCmd::AddNetwork {
                display_name,
                address,
                use_tun,
            } => self.add_network(&display_name, &address, use_tun).await,
            BackendCmd::ConnectRoom { id, use_tun } => {
                self.shared.update(|m| m.last_error = None);
                self.connect_room(&id, use_tun)
            }
            BackendCmd::ConnectAll { use_tun } => {
                self.shared.update(|m| m.last_error = None);
                self.connect_all(use_tun)
            }
            BackendCmd::DisconnectRoom { id } => {
                self.stop_room(&id).await;
                Ok(())
            }
            BackendCmd::DisconnectAll => {
                self.stop_all().await;
                Ok(())
            }
            BackendCmd::RetryP2p { id } => {
                let Some(active) = self.active.get(&id) else {
                    bail!("Эта комната сейчас не подключена");
                };
                active.client.retry_p2p().map_err(anyhow::Error::msg)
            }
            BackendCmd::RetryPeerP2p { id, peer_ip } => {
                let Some(active) = self.active.get(&id) else {
                    bail!("Эта комната сейчас не подключена");
                };
                let peer_ip = peer_ip
                    .parse::<std::net::Ipv4Addr>()
                    .context("некорректный виртуальный IP участника")?;
                active
                    .client
                    .retry_peer_p2p(peer_ip)
                    .map_err(anyhow::Error::msg)
            }
            BackendCmd::RunDiagnostic { id, peer_ip, kind } => {
                let Some(active) = self.active.get(&id) else {
                    bail!("Эта комната сейчас не подключена");
                };
                let peer_ip = peer_ip
                    .parse::<std::net::Ipv4Addr>()
                    .context("некорректный виртуальный IP участника")?;
                active
                    .client
                    .start_diagnostic(peer_ip, kind)
                    .map_err(anyhow::Error::msg)
            }
            BackendCmd::DismissDiagnostic { id, peer_ip } => {
                let Some(active) = self.active.get(&id) else {
                    bail!("Эта комната сейчас не подключена");
                };
                let peer_ip = peer_ip
                    .parse::<std::net::Ipv4Addr>()
                    .context("некорректный виртуальный IP участника")?;
                active
                    .client
                    .dismiss_diagnostic(peer_ip)
                    .map_err(anyhow::Error::msg)
            }
            BackendCmd::WatchTopology { id, enabled } => {
                let Some(active) = self.active.get(&id) else {
                    if enabled {
                        bail!("Эта комната сейчас не подключена");
                    }
                    return Ok(());
                };
                active
                    .client
                    .watch_topology(enabled)
                    .map_err(anyhow::Error::msg)
            }
            BackendCmd::CheckPort {
                id,
                peer_ip,
                port,
                request_id,
            } => {
                let Some(active) = self.active.get(&id) else {
                    bail!("Эта комната сейчас не подключена");
                };
                active
                    .client
                    .request_port_check(peer_ip, request_id, port)
                    .map_err(anyhow::Error::msg)
            }
            BackendCmd::Forget { id } => self.forget(&id).await,
            BackendCmd::UpdateSettings {
                display_name,
                use_tun,
            } => {
                self.set_display_name(&display_name)?;
                self.store.use_tun = use_tun && self.can_wintun;
                self.save_store()?;
                self.publish_store();
                Ok(())
            }
            BackendCmd::Shutdown => Ok(()),
        }
    }
}

async fn backend_loop(
    mut rx: UnboundedReceiver<BackendCmd>,
    shared: GuiShared,
    paths: GuiPaths,
    store: GuiStore,
    can_wintun: bool,
    events_tx: UnboundedSender<BackendEvent>,
    mut events_rx: UnboundedReceiver<BackendEvent>,
) {
    let mut backend = Backend {
        shared,
        paths,
        store,
        can_wintun,
        active: HashMap::new(),
        events_tx,
    };
    loop {
        tokio::select! {
            command = rx.recv() => {
                match command {
                    Some(BackendCmd::Shutdown) | None => break,
                    Some(command) => {
                        if let Err(err) = backend.handle_command(command).await {
                            backend.report_error(format!("{err:#}"));
                        }
                    }
                }
            }
            Some(event) = events_rx.recv() => {
                match event {
                    BackendEvent::Finished { id, generation, error } => backend.on_finished(id, generation, error).await,
                }
            }
        }
    }
    backend.stop_all().await;
}

/// Native GUI handle: cheap to poll from the render thread.
pub struct GuiBackend {
    shared: GuiShared,
    tx: UnboundedSender<BackendCmd>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl GuiBackend {
    pub fn start() -> Result<Self> {
        let mut paths = GuiPaths::discover();
        if let Err(first_error) = fs::create_dir_all(&paths.root) {
            let fallback = std::env::temp_dir().join("RadRustVPN").join("gui");
            fs::create_dir_all(&fallback).with_context(|| {
                format!(
                    "создание {} ({first_error}); резервный каталог {} также недоступен",
                    paths.root.display(),
                    fallback.display()
                )
            })?;
            paths = GuiPaths::from_root(fallback);
        }
        let probe = tun::probe();
        let elevated = probe.privileged;
        let can_wintun = probe.can_create;
        eprintln!(
            "[gui-backend] backend={} privileged={} can_create={} detail={} exe={:?}",
            probe.backend.name(),
            elevated,
            can_wintun,
            probe.detail,
            std::env::current_exe().ok()
        );
        let store = GuiStore::load(&paths.store_file, can_wintun);
        let shared = GuiShared {
            inner: Arc::new(Mutex::new(GuiModel {
                store: store.clone(),
                snapshots: HashMap::new(),
                last_error: None,
                can_wintun,
                elevated,
                tun_backend: probe.backend.name().to_string(),
                tun_detail: probe.detail,
                generation: 0,
            })),
        };
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("radrust-gui-backend")
            .build()
            .context("запуск сетевого потока")?;
        let (tx, rx) = mpsc::unbounded_channel();
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let shared_for_thread = shared.clone();
        let thread = std::thread::Builder::new()
            .name("radrust-gui-runtime".into())
            .spawn(move || {
                runtime.block_on(backend_loop(
                    rx,
                    shared_for_thread,
                    paths,
                    store,
                    can_wintun,
                    events_tx,
                    events_rx,
                ));
            })
            .context("создание потока GUI-бэкенда")?;
        Ok(Self {
            shared,
            tx,
            thread: Some(thread),
        })
    }

    pub fn model(&self) -> GuiModel {
        self.shared.get()
    }

    pub fn send(&self, command: BackendCmd) {
        let _ = self.tx.send(command);
    }

    /// Cheapest cloneable handle for secondary viewports (e.g. topology windows).
    pub fn handle(&self) -> GuiBackendHandle {
        GuiBackendHandle {
            shared: self.shared.clone(),
            tx: self.tx.clone(),
        }
    }
}

/// Cloneable backend access without ownership of the GUI runtime thread.
#[derive(Clone)]
pub struct GuiBackendHandle {
    shared: GuiShared,
    tx: mpsc::UnboundedSender<BackendCmd>,
}

impl GuiBackendHandle {
    pub fn model(&self) -> GuiModel {
        self.shared.get()
    }

    pub fn send(&self, command: BackendCmd) {
        let _ = self.tx.send(command);
    }
}

impl Drop for GuiBackend {
    fn drop(&mut self) {
        let _ = self.tx.send(BackendCmd::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gui_root_uses_platform_data_directory() {
        #[cfg(windows)]
        {
            let root = gui_root_with_env(|key| {
                (key == "LOCALAPPDATA")
                    .then(|| std::ffi::OsString::from("C:\\Users\\test\\AppData\\Local"))
            });
            assert_eq!(
                root,
                PathBuf::from("C:\\Users\\test\\AppData\\Local")
                    .join("RadRustVPN")
                    .join("gui")
            );
        }
        #[cfg(target_os = "linux")]
        {
            let root = gui_root_with_env(|key| {
                (key == "XDG_DATA_HOME")
                    .then(|| std::ffi::OsString::from("/home/test/.local/share/state"))
            });
            assert_eq!(
                root,
                PathBuf::from("/home/test/.local/share/state")
                    .join("radrust-vpn")
                    .join("gui")
            );
            let fallback = gui_root_with_env(|key| {
                (key == "HOME").then(|| std::ffi::OsString::from("/home/test"))
            });
            assert_eq!(
                fallback,
                PathBuf::from("/home/test/.local/share/radrust-vpn/gui")
            );
        }
        #[cfg(target_os = "macos")]
        {
            let root = gui_root_with_env(|key| {
                (key == "HOME").then(|| std::ffi::OsString::from("/Users/test"))
            });
            assert_eq!(
                root,
                PathBuf::from("/Users/test/Library/Application Support/RadRustVPN/gui")
            );
        }
    }
}
