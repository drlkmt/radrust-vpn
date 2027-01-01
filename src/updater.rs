//! Mandatory Windows GUI update gate and self-replacing installer.
//! Release builds verify GitHub's latest stable release before any backend starts.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Deserialize;
use sha2::{Digest, Sha256};

pub const REPO: &str = "drlkmt/radrust-vpn";
pub const MAX_DOWNLOAD: u64 = 128 * 1024 * 1024;
pub const MAX_API: usize = 1024 * 1024;
pub const MAX_MANIFEST: usize = 128 * 1024;
const RELEASE_PREFIX: &str = "https://github.com/drlkmt/radrust-vpn/releases/download/";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl Version {
    pub fn parse_tag(tag: &str) -> Result<Self, String> {
        let raw = tag
            .strip_prefix('v')
            .ok_or_else(|| "Тег релиза должен начинаться с v".to_string())?;
        let parts: Vec<&str> = raw.split('.').collect();
        if parts.len() != 3 {
            return Err("Ожидается версия vMAJOR.MINOR.PATCH".into());
        }
        let parse = |part: &str| -> Result<u64, String> {
            if part.is_empty()
                || part.len() > 9
                || !part.bytes().all(|b| b.is_ascii_digit())
                || (part.len() > 1 && part.starts_with('0'))
            {
                return Err("Некорректная версия GitHub".into());
            }
            part.parse::<u64>()
                .map_err(|_| "Некорректная версия GitHub".into())
        };
        Ok(Self {
            major: parse(parts[0])?,
            minor: parse(parts[1])?,
            patch: parse(parts[2])?,
        })
    }
    pub fn current() -> Result<Self, String> {
        Self::parse_tag(concat!("v", env!("CARGO_PKG_VERSION")))
    }
    pub fn display(self) -> String {
        format!("v{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Debug, Clone, Deserialize)]
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}
#[derive(Debug, Clone, Deserialize)]
struct GithubAsset {
    name: String,
    #[serde(default)]
    size: u64,
    browser_download_url: String,
    #[serde(default)]
    digest: Option<String>,
    #[serde(default)]
    state: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInfo {
    pub current: Version,
    pub latest: Version,
    pub asset_url: String,
    pub asset_size: u64,
    pub expected_sha256: String,
    pub manifest_url: String,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckOutcome {
    UpToDate { latest: Version },
    Required(UpdateInfo),
}

fn valid_release_url(url: &str, file: &str) -> bool {
    url.starts_with(RELEASE_PREFIX)
        && url.ends_with(&format!("/{file}"))
        && !url.contains("..")
        && !url.contains('?')
        && !url.contains('#')
}
fn valid_sha(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn evaluate_release(current: Version, body: &[u8]) -> Result<CheckOutcome, String> {
    let release: GithubRelease = serde_json::from_slice(body)
        .map_err(|_| "GitHub вернул некорректное описание релиза".to_string())?;
    if release.draft || release.prerelease {
        return Err("Последний релиз не является стабильным опубликованным".into());
    }
    let latest = Version::parse_tag(&release.tag_name)?;
    if latest <= current {
        return Ok(CheckOutcome::UpToDate { latest });
    }
    let exe = format!("radrust-v{}-windows-x64.exe", &release.tag_name[1..]);
    let manifest = format!("SHA256SUMS-v{}.txt", &release.tag_name[1..]);
    let matching: Vec<&GithubAsset> = release
        .assets
        .iter()
        .filter(|asset| asset.name == exe)
        .collect();
    if matching.len() != 1 {
        return Err("В релизе не найден ровно один официальный Windows EXE".into());
    }
    let asset = matching[0];
    if asset.state != "uploaded" || asset.size == 0 || asset.size > MAX_DOWNLOAD {
        return Err("Официальный EXE отсутствует или имеет недопустимый размер".into());
    }
    if !valid_release_url(&asset.browser_download_url, &exe) {
        return Err("Недопустимая ссылка на EXE".into());
    }
    let digest = asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .ok_or_else(|| "GitHub не предоставил SHA-256 ассета".to_string())?;
    if !valid_sha(digest) {
        return Err("Некорректный SHA-256 от GitHub".into());
    }
    let manifest_asset = release
        .assets
        .iter()
        .find(|asset| asset.name == manifest)
        .ok_or_else(|| "В релизе отсутствует SHA256SUMS".to_string())?;
    if manifest_asset.state != "uploaded"
        || manifest_asset.size == 0
        || manifest_asset.size > MAX_MANIFEST as u64
        || !valid_release_url(&manifest_asset.browser_download_url, &manifest)
    {
        return Err("Некорректный ассет SHA256SUMS".into());
    }
    Ok(CheckOutcome::Required(UpdateInfo {
        current,
        latest,
        asset_url: asset.browser_download_url.clone(),
        asset_size: asset.size,
        expected_sha256: digest.to_ascii_lowercase(),
        manifest_url: manifest_asset.browser_download_url.clone(),
    }))
}

pub fn manifest_sha256(manifest: &[u8], exe_name: &str) -> Result<String, String> {
    let text = std::str::from_utf8(manifest).map_err(|_| "SHA256SUMS не UTF-8".to_string())?;
    let mut found = None;
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else { continue };
        let Some(name) = parts.next() else { continue };
        let name = name.strip_prefix('*').unwrap_or(name);
        if name == exe_name {
            if found.is_some() {
                return Err("Дубликат EXE в SHA256SUMS".into());
            }
            if !valid_sha(hash) {
                return Err("Некорректный хеш в SHA256SUMS".into());
            }
            found = Some(hash.to_ascii_lowercase());
        }
    }
    found.ok_or_else(|| "EXE не найден в SHA256SUMS".into())
}

pub fn validate_pe(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() < 256 || &bytes[..2] != b"MZ" {
        return Err("Файл не является Windows EXE".into());
    }
    let pe = u32::from_le_bytes(bytes[0x3c..0x40].try_into().unwrap()) as usize;
    if pe.checked_add(96).is_none_or(|end| end > bytes.len()) || &bytes[pe..pe + 4] != b"PE\0\0" {
        return Err("Повреждён PE-заголовок".into());
    }
    let machine = u16::from_le_bytes(bytes[pe + 4..pe + 6].try_into().unwrap());
    let magic = u16::from_le_bytes(bytes[pe + 24..pe + 26].try_into().unwrap());
    let subsystem = u16::from_le_bytes(bytes[pe + 24 + 68..pe + 24 + 70].try_into().unwrap());
    if machine != 0x8664 || magic != 0x20b || subsystem != 2 {
        return Err("Ожидается Windows x64 GUI EXE".into());
    }
    Ok(())
}

pub trait UpdateTransport {
    fn fetch(&mut self, url: &str, max: usize) -> Result<Vec<u8>, String>;
    fn download_to(
        &mut self,
        url: &str,
        max: u64,
        path: &Path,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(u64, String), String>;
}

pub struct HttpsTransport {
    client: reqwest::blocking::Client,
}
impl HttpsTransport {
    pub fn new() -> Result<Self, String> {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = reqwest::blocking::Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::limited(5))
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .user_agent(format!(
                "RadRust-VPN/{} (+https://github.com/{REPO})",
                env!("CARGO_PKG_VERSION")
            ))
            .build()
            .map_err(|_| "Не удалось инициализировать HTTPS".to_string())?;
        Ok(Self { client })
    }
}
impl UpdateTransport for HttpsTransport {
    fn fetch(&mut self, url: &str, max: usize) -> Result<Vec<u8>, String> {
        let response = self
            .client
            .get(url)
            .send()
            .map_err(|_| "GitHub недоступен или превышен таймаут".to_string())?;
        if !response.status().is_success() {
            return Err(format!(
                "GitHub ответил HTTP {}",
                response.status().as_u16()
            ));
        }
        if response
            .content_length()
            .is_some_and(|len| len > max as u64)
        {
            return Err("Ответ GitHub превышает допустимый размер".into());
        }
        let mut bytes = Vec::new();
        response
            .take(max as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "Ошибка чтения ответа GitHub".to_string())?;
        if bytes.len() > max {
            return Err("Ответ GitHub превышает допустимый размер".into());
        }
        Ok(bytes)
    }
    fn download_to(
        &mut self,
        url: &str,
        max: u64,
        path: &Path,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(u64, String), String> {
        let mut response = self
            .client
            .get(url)
            .send()
            .map_err(|_| "Не удалось начать загрузку обновления".to_string())?;
        if !response.status().is_success() {
            return Err(format!(
                "Загрузка ответила HTTP {}",
                response.status().as_u16()
            ));
        }
        let total = response.content_length().unwrap_or(0);
        if total > max {
            return Err("Обновление больше допустимого размера".into());
        }
        let mut file = fs::File::create(path)
            .map_err(|_| "Не удалось создать временный файл обновления".to_string())?;
        let mut hash = Sha256::new();
        let mut received = 0u64;
        let mut buffer = [0u8; 64 * 1024];
        loop {
            let read = response
                .read(&mut buffer)
                .map_err(|_| "Соединение прервано при загрузке".to_string())?;
            if read == 0 {
                break;
            }
            received = received
                .checked_add(read as u64)
                .ok_or_else(|| "Переполнение размера загрузки".to_string())?;
            if received > max {
                return Err("Обновление превысило допустимый размер".into());
            }
            file.write_all(&buffer[..read])
                .map_err(|_| "Ошибка записи обновления на диск".to_string())?;
            hash.update(&buffer[..read]);
            progress(received, total);
        }
        file.flush()
            .map_err(|_| "Ошибка сброса файла обновления".to_string())?;
        file.sync_all()
            .map_err(|_| "Ошибка синхронизации файла обновления".to_string())?;
        Ok((received, hex_lower(&hash.finalize())))
    }
}
fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn check_latest(
    transport: &mut dyn UpdateTransport,
    current: Version,
) -> Result<CheckOutcome, String> {
    let body = transport.fetch(
        &format!("https://api.github.com/repos/{REPO}/releases/latest"),
        MAX_API,
    )?;
    match evaluate_release(current, &body)? {
        CheckOutcome::UpToDate { latest } => Ok(CheckOutcome::UpToDate { latest }),
        CheckOutcome::Required(info) => {
            let manifest = transport.fetch(&info.manifest_url, MAX_MANIFEST)?;
            let exe = format!("radrust-v{}-windows-x64.exe", &info.latest.display()[1..]);
            if manifest_sha256(&manifest, &exe)? != info.expected_sha256 {
                return Err("SHA256SUMS не совпадает с digest GitHub".into());
            }
            Ok(CheckOutcome::Required(info))
        }
    }
}

pub fn updater_root() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("RadRustVPN")
        .join("updater")
}

pub fn download_verified(
    transport: &mut dyn UpdateTransport,
    info: &UpdateInfo,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<PathBuf, String> {
    download_verified_at(updater_root(), transport, info, progress)
}

pub fn download_verified_at(
    root: PathBuf,
    transport: &mut dyn UpdateTransport,
    info: &UpdateInfo,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<PathBuf, String> {
    let nonce = format!("{:016x}", rand::random::<u64>());
    let dir = root.join(nonce);
    fs::create_dir_all(&dir).map_err(|_| "Не удалось создать каталог обновления".to_string())?;
    let path = dir.join("radrust.exe.download");
    let (received, sha) = transport.download_to(&info.asset_url, MAX_DOWNLOAD, &path, progress)?;
    if received != info.asset_size {
        let _ = fs::remove_file(&path);
        return Err("Размер загруженного EXE не совпадает с GitHub".into());
    }
    if sha != info.expected_sha256 {
        let _ = fs::remove_file(&path);
        return Err("SHA-256 загруженного EXE не совпадает".into());
    }
    let bytes = fs::read(&path).map_err(|_| "Не удалось перечитать обновление".to_string())?;
    if let Err(error) = validate_pe(&bytes) {
        let _ = fs::remove_file(&path);
        return Err(error);
    }
    let actual = hex_lower(&Sha256::digest(&bytes));
    if actual != info.expected_sha256 {
        let _ = fs::remove_file(&path);
        return Err("Повторная проверка SHA-256 не прошла".into());
    }
    Ok(path)
}

pub fn is_helper_invocation() -> bool {
    std::env::args().any(|arg| arg == "--apply-update")
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[link(name = "kernel32")]
extern "system" {
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut std::ffi::c_void;
    fn WaitForSingleObject(handle: *mut std::ffi::c_void, ms: u32) -> u32;
    fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
    fn GetLastError() -> u32;
    fn ReplaceFileW(
        replaced: *const u16,
        replacement: *const u16,
        backup: *const u16,
        flags: u32,
        exclude: *mut std::ffi::c_void,
        reserved: *mut std::ffi::c_void,
    ) -> i32;
    fn MoveFileExW(existing: *const u16, new_name: *const u16, flags: u32) -> i32;
}
#[link(name = "user32")]
extern "system" {
    fn MessageBoxW(
        hwnd: *mut std::ffi::c_void,
        text: *const u16,
        caption: *const u16,
        flags: u32,
    ) -> i32;
}
fn show_helper_error(message: &str) {
    let text = wide(message);
    let caption = wide("RadRust VPN — обновление");
    unsafe {
        MessageBoxW(std::ptr::null_mut(), text.as_ptr(), caption.as_ptr(), 0x10);
    }
}
const MOVEFILE_REPLACE_EXISTING: u32 = 1;
const MOVEFILE_WRITE_THROUGH: u32 = 8;

/// Resolve the downloaded update and ensure it stays inside the updater root.
/// Both paths must be canonicalized: on Windows `fs::canonicalize` returns a
/// verbatim (\\?\\) path, while `updater_root()` is an ordinary path.
fn installer_source_within_root(download: &Path, root: &Path) -> Result<PathBuf, String> {
    let source = fs::canonicalize(download)
        .map_err(|_| "Скачанный файл обновления не найден".to_string())?;
    let canonical_root =
        fs::canonicalize(root).map_err(|_| "Не удалось определить каталог updater".to_string())?;
    if !source.starts_with(&canonical_root) {
        return Err("Источник обновления вне каталога updater".into());
    }
    Ok(source)
}

pub struct LaunchParams<'a> {
    pub download: &'a Path,
    pub expected_sha256: &'a str,
    pub updater_root: &'a Path,
    pub target: &'a Path,
    pub helper_source: &'a Path,
    pub parent_pid: u32,
    /// Overrides `LOCALAPPDATA` for the spawned helper. Used by tests to isolate
    /// the helper's `updater_root()` without changing the test process environment.
    pub helper_local_appdata: Option<&'a Path>,
    pub ready_timeout: Duration,
}

pub struct LaunchHandle {
    pub helper: std::process::Child,
    pub job_dir: PathBuf,
    pub ready: PathBuf,
    pub nonce: String,
}

/// Launch the self-update helper with explicit paths and timeouts.
/// Production `launch_installer` is a thin wrapper that fills these parameters
/// from the current process; integration tests inject a temporary root, target
/// and parent PID.
pub fn launch_installer_at(params: LaunchParams<'_>) -> Result<LaunchHandle, String> {
    if !valid_sha(params.expected_sha256) {
        return Err("Некорректный ожидаемый SHA-256".into());
    }
    let target = fs::canonicalize(params.target)
        .map_err(|_| "Не удалось определить путь программы".to_string())?;
    if !target.is_file()
        || target
            .extension()
            .is_none_or(|ext| !ext.eq_ignore_ascii_case("exe"))
    {
        return Err("Текущий файл программы не является EXE".into());
    }
    let helper_source = fs::canonicalize(params.helper_source)
        .map_err(|_| "Не удалось определить путь helper".to_string())?;
    if !helper_source.is_file()
        || helper_source
            .extension()
            .is_none_or(|ext| !ext.eq_ignore_ascii_case("exe"))
    {
        return Err("Helper обновления не является EXE".into());
    }
    let root = params.updater_root;
    let source = installer_source_within_root(params.download, root)?;
    let nonce = format!("{:016x}", rand::random::<u64>());
    let job = root.join(format!("job-{nonce}"));
    let helper_dir = job.join("helper");
    fs::create_dir_all(&helper_dir)
        .map_err(|_| "Не удалось подготовить каталог helper".to_string())?;
    let helper = helper_dir.join("radrust-updater-helper.exe");
    fs::copy(&helper_source, &helper).map_err(|_| "Не удалось скопировать helper".to_string())?;
    let ready = job.join("ready");
    let mut command = std::process::Command::new(&helper);
    command
        .arg("--apply-update")
        .arg("--parent-pid")
        .arg(params.parent_pid.to_string())
        .arg("--source")
        .arg(&source)
        .arg("--target")
        .arg(&target)
        .arg("--sha256")
        .arg(params.expected_sha256)
        .arg("--nonce")
        .arg(&nonce)
        .arg("--ready-file")
        .arg(&ready);
    if let Some(local_appdata) = params.helper_local_appdata {
        command.env("LOCALAPPDATA", local_appdata);
    }
    use std::os::windows::process::CommandExt;
    command
        .creation_flags(0x08000000)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let mut child = command
        .spawn()
        .map_err(|_| "Не удалось запустить helper обновления".to_string())?;
    let deadline = Instant::now() + params.ready_timeout;
    while Instant::now() < deadline {
        if ready.is_file() {
            return Ok(LaunchHandle {
                helper: child,
                job_dir: job,
                ready,
                nonce,
            });
        }
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!(
                "Helper обновления завершился до установки (код {}). Исходный EXE не изменён.",
                status.code().unwrap_or(-1)
            ));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let _ = child.kill();
    let _ = child.wait();
    Err("Helper обновления не подтвердил готовность. Исходный EXE не изменён.".into())
}

pub fn launch_installer(download: &Path, expected_sha256: &str) -> Result<(), String> {
    let target =
        std::env::current_exe().map_err(|_| "Не удалось определить путь программы".to_string())?;
    let root = updater_root();
    let handle = launch_installer_at(LaunchParams {
        download,
        expected_sha256,
        updater_root: &root,
        target: &target,
        helper_source: &target,
        parent_pid: std::process::id(),
        helper_local_appdata: None,
        ready_timeout: Duration::from_secs(10),
    })?;
    drop(handle);
    Ok(())
}

fn wait_for_parent(pid: u32, timeout_ms: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let handle = unsafe { OpenProcess(0x00100000, 0, pid) };
    if handle.is_null() {
        return true;
    }
    let wait = unsafe { WaitForSingleObject(handle, timeout_ms) };
    unsafe {
        CloseHandle(handle);
    }
    wait == 0
}
fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file =
        fs::File::open(path).map_err(|_| "Не удалось открыть файл для проверки".to_string())?;
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buffer)
            .map_err(|_| "Ошибка чтения файла для SHA-256".to_string())?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    Ok(hex_lower(&hash.finalize()))
}

pub fn run_helper_cli() -> i32 {
    let args: Vec<String> = std::env::args().collect();
    let no_error_dialog = args.iter().any(|arg| arg == "--no-error-dialog");
    match helper_run(&args[1..]) {
        Ok(()) => 0,
        Err(error) => {
            if no_error_dialog {
                eprintln!("{error}");
            } else {
                show_helper_error(&error);
            }
            1
        }
    }
}

fn helper_arg<'a>(args: &'a [String], key: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|pair| pair[0] == key)
        .map(|pair| pair[1].as_str())
}

const HELPER_PARENT_TIMEOUT_MS: u32 = 30_000;
const HELPER_CONFIRM_LAUNCH: Duration = Duration::from_millis(2500);

#[derive(Debug, Clone, Copy)]
struct HelperTimeouts {
    parent_wait_ms: u32,
    confirm_launch: Duration,
}

impl Default for HelperTimeouts {
    fn default() -> Self {
        Self {
            parent_wait_ms: HELPER_PARENT_TIMEOUT_MS,
            confirm_launch: HELPER_CONFIRM_LAUNCH,
        }
    }
}

fn helper_run(args: &[String]) -> Result<(), String> {
    helper_run_with(&updater_root(), args, HelperTimeouts::default())
}

fn helper_run_with(
    raw_root: &Path,
    args: &[String],
    timeouts: HelperTimeouts,
) -> Result<(), String> {
    let parent: u32 = helper_arg(args, "--parent-pid")
        .ok_or("helper: нет parent-pid")?
        .parse()
        .map_err(|_| "helper: неверный parent-pid")?;
    let source = fs::canonicalize(helper_arg(args, "--source").ok_or("helper: нет source")?)
        .map_err(|_| "helper: source не найден")?;
    let target = fs::canonicalize(helper_arg(args, "--target").ok_or("helper: нет target")?)
        .map_err(|_| "helper: target не найден")?;
    let expected = helper_arg(args, "--sha256")
        .ok_or("helper: нет sha256")?
        .to_ascii_lowercase();
    let nonce = helper_arg(args, "--nonce").ok_or("helper: нет nonce")?;
    let ready_raw =
        PathBuf::from(helper_arg(args, "--ready-file").ok_or("helper: нет ready-file")?);
    let ready_parent = fs::canonicalize(
        ready_raw
            .parent()
            .ok_or("helper: ready-file без каталога")?,
    )
    .map_err(|_| "helper: каталог ready-file недоступен")?;
    let ready = ready_parent.join(
        ready_raw
            .file_name()
            .ok_or("helper: ready-file без имени")?,
    );
    if !valid_sha(&expected) || nonce.len() != 16 || !nonce.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("helper: некорректные параметры транзакции".into());
    }
    let root = fs::canonicalize(raw_root).map_err(|_| "helper: updater root недоступен")?;
    if !source.starts_with(&root) || !ready.starts_with(&root) {
        return Err("helper: источник вне updater".into());
    }
    if !target.is_file()
        || target
            .extension()
            .is_none_or(|ext| !ext.eq_ignore_ascii_case("exe"))
    {
        return Err("helper: target не существующий EXE".into());
    }
    if sha256_file(&source)? != expected {
        return Err("helper: SHA-256 скачанного файла не совпадает".into());
    }
    validate_pe(&fs::read(&source).map_err(|_| "helper: не удалось прочитать source")?)?;
    let parent_dir = target.parent().ok_or("helper: target без каталога")?;
    let stage = parent_dir.join(format!(".radrust-update-{nonce}.exe"));
    let backup = parent_dir.join(format!(".radrust-backup-{nonce}.exe"));
    fs::copy(&source, &stage).map_err(|_| "helper: нет прав записать обновление рядом с EXE")?;
    if sha256_file(&stage)? != expected {
        let _ = fs::remove_file(&stage);
        return Err("helper: staged SHA-256 не совпадает".into());
    }
    fs::OpenOptions::new()
        .write(true)
        .open(&stage)
        .and_then(|f| f.sync_all())
        .map_err(|_| {
            let _ = fs::remove_file(&stage);
            "helper: не удалось синхронизировать staged файл"
        })?;
    fs::write(&ready, format!("{}", std::process::id()))
        .map_err(|_| "helper: не удалось подтвердить готовность")?;
    if !wait_for_parent(parent, timeouts.parent_wait_ms) {
        let _ = fs::remove_file(&stage);
        let _ = fs::remove_file(&ready);
        return Err("helper: родительский процесс не завершился вовремя".into());
    }
    let replaced = unsafe {
        ReplaceFileW(
            wide(target.to_string_lossy().as_ref()).as_ptr(),
            wide(stage.to_string_lossy().as_ref()).as_ptr(),
            wide(backup.to_string_lossy().as_ref()).as_ptr(),
            1,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if replaced == 0 {
        let code = unsafe { GetLastError() };
        let moved = unsafe {
            MoveFileExW(
                wide(stage.to_string_lossy().as_ref()).as_ptr(),
                wide(target.to_string_lossy().as_ref()).as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if moved == 0 {
            let _ = fs::remove_file(&stage);
            let _ = fs::remove_file(&ready);
            return Err(format!("helper: не удалось заменить EXE (ReplaceFile error {code}, MoveFile error {}). Исходный файл не изменён.", unsafe { GetLastError() }));
        }
    }
    let _ = fs::remove_file(&ready);
    if let Ok(mut child) = std::process::Command::new(&target)
        .current_dir(parent_dir)
        .spawn()
    {
        let deadline = Instant::now() + timeouts.confirm_launch;
        loop {
            match child.try_wait() {
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50))
                }
                Ok(None) => {
                    let _ = fs::remove_file(&backup);
                    return Ok(());
                }
                _ => break,
            }
        }
    }
    // New process failed quickly: restore previous EXE and reopen it.
    if backup.is_file() {
        let restored = unsafe {
            MoveFileExW(
                wide(backup.to_string_lossy().as_ref()).as_ptr(),
                wide(target.to_string_lossy().as_ref()).as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if restored != 0 {
            let _ = std::process::Command::new(&target)
                .current_dir(parent_dir)
                .spawn();
            return Err("helper: новая версия не запустилась, восстановлена предыдущая".into());
        }
    }
    Err("helper: новая версия не запустилась; резервная копия сохранена рядом с EXE".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn pe() -> Vec<u8> {
        let mut bytes = vec![0u8; 1024];
        bytes[0..2].copy_from_slice(b"MZ");
        bytes[0x3c..0x40].copy_from_slice(&128u32.to_le_bytes());
        bytes[128..132].copy_from_slice(b"PE\0\0");
        bytes[132..134].copy_from_slice(&0x8664u16.to_le_bytes());
        bytes[152..154].copy_from_slice(&0x20bu16.to_le_bytes());
        bytes[220..222].copy_from_slice(&2u16.to_le_bytes());
        bytes
    }
    fn runnable_pe(code: &[u8], marker: u8) -> Vec<u8> {
        const PE_OFFSET: usize = 0x80;
        const OPTIONAL_SIZE: usize = 0xf0;
        const HEADERS_SIZE: usize = 0x200;
        const RAW_SIZE: usize = 0x200;
        let opt = PE_OFFSET + 24;
        let section = opt + OPTIONAL_SIZE;
        let mut bytes = vec![0u8; HEADERS_SIZE + RAW_SIZE];
        bytes[0..2].copy_from_slice(b"MZ");
        bytes[0x3c..0x40].copy_from_slice(&(PE_OFFSET as u32).to_le_bytes());
        bytes[PE_OFFSET..PE_OFFSET + 4].copy_from_slice(b"PE\0\0");
        bytes[PE_OFFSET + 4..PE_OFFSET + 6].copy_from_slice(&0x8664u16.to_le_bytes());
        bytes[PE_OFFSET + 6..PE_OFFSET + 8].copy_from_slice(&1u16.to_le_bytes());
        bytes[PE_OFFSET + 20..PE_OFFSET + 22]
            .copy_from_slice(&(OPTIONAL_SIZE as u16).to_le_bytes());
        bytes[PE_OFFSET + 22..PE_OFFSET + 24].copy_from_slice(&0x0022u16.to_le_bytes());
        bytes[opt..opt + 2].copy_from_slice(&0x20bu16.to_le_bytes());
        bytes[opt + 4..opt + 8].copy_from_slice(&(RAW_SIZE as u32).to_le_bytes());
        bytes[opt + 16..opt + 20].copy_from_slice(&0x1000u32.to_le_bytes());
        bytes[opt + 20..opt + 24].copy_from_slice(&0x1000u32.to_le_bytes());
        bytes[opt + 24..opt + 32].copy_from_slice(&0x1_4000_0000u64.to_le_bytes());
        bytes[opt + 32..opt + 36].copy_from_slice(&0x1000u32.to_le_bytes());
        bytes[opt + 36..opt + 40].copy_from_slice(&0x200u32.to_le_bytes());
        bytes[opt + 40..opt + 42].copy_from_slice(&6u16.to_le_bytes());
        bytes[opt + 48..opt + 50].copy_from_slice(&6u16.to_le_bytes());
        bytes[opt + 56..opt + 60].copy_from_slice(&0x2000u32.to_le_bytes());
        bytes[opt + 60..opt + 64].copy_from_slice(&(HEADERS_SIZE as u32).to_le_bytes());
        bytes[opt + 68..opt + 70].copy_from_slice(&2u16.to_le_bytes());
        bytes[opt + 72..opt + 80].copy_from_slice(&0x10_0000u64.to_le_bytes());
        bytes[opt + 80..opt + 88].copy_from_slice(&0x1000u64.to_le_bytes());
        bytes[opt + 88..opt + 96].copy_from_slice(&0x10_0000u64.to_le_bytes());
        bytes[opt + 96..opt + 104].copy_from_slice(&0x1000u64.to_le_bytes());
        bytes[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes());
        bytes[section..section + 5].copy_from_slice(b".text");
        bytes[section + 8..section + 12].copy_from_slice(&(RAW_SIZE as u32).to_le_bytes());
        bytes[section + 12..section + 16].copy_from_slice(&0x1000u32.to_le_bytes());
        bytes[section + 16..section + 20].copy_from_slice(&(RAW_SIZE as u32).to_le_bytes());
        bytes[section + 20..section + 24].copy_from_slice(&(HEADERS_SIZE as u32).to_le_bytes());
        bytes[section + 36..section + 40].copy_from_slice(&0x6000_0020u32.to_le_bytes());
        bytes[HEADERS_SIZE..HEADERS_SIZE + code.len()].copy_from_slice(code);
        bytes[HEADERS_SIZE + 0x100] = marker;
        bytes
    }
    fn live_fixture(marker: u8) -> Vec<u8> {
        runnable_pe(&[0xf3, 0x90, 0xeb, 0xfc], marker)
    }
    fn exit_fixture(marker: u8) -> Vec<u8> {
        runnable_pe(&[0x31, 0xc0, 0xc3], marker)
    }
    fn unit_test_base(label: &str) -> PathBuf {
        let base = PathBuf::from("target").join("tmp").join(format!(
            "radrust-updater-{label}-{:016x}",
            rand::random::<u64>()
        ));
        fs::create_dir_all(&base).unwrap();
        base
    }
    fn helper_args_for_test(
        parent: u32,
        source: &Path,
        target: &Path,
        sha: &str,
        nonce: &str,
        ready: &Path,
    ) -> Vec<String> {
        vec![
            "--apply-update".into(),
            "--parent-pid".into(),
            parent.to_string(),
            "--source".into(),
            source.to_string_lossy().into_owned(),
            "--target".into(),
            target.to_string_lossy().into_owned(),
            "--sha256".into(),
            sha.into(),
            "--nonce".into(),
            nonce.into(),
            "--ready-file".into(),
            ready.to_string_lossy().into_owned(),
        ]
    }
    fn release(tag: &str, bytes: &[u8]) -> Vec<u8> {
        let ver = &tag[1..];
        let exe = format!("radrust-v{ver}-windows-x64.exe");
        let sums = format!("SHA256SUMS-v{ver}.txt");
        let sha = hex_lower(&Sha256::digest(bytes));
        serde_json::to_vec(&serde_json::json!({"tag_name":tag,"draft":false,"prerelease":false,"assets":[
            {"name":exe,"size":bytes.len(),"state":"uploaded","digest":format!("sha256:{sha}"),"browser_download_url":format!("{RELEASE_PREFIX}{tag}/{exe}")},
            {"name":sums,"size":100,"state":"uploaded","digest":format!("sha256:{}",hex_lower(&Sha256::digest(format!("{sha} *{exe}\n")))),"browser_download_url":format!("{RELEASE_PREFIX}{tag}/{sums}")}
        ]})).unwrap()
    }
    struct Fake {
        api: Vec<u8>,
        bytes: Vec<u8>,
        manifest: Vec<u8>,
        downloads: usize,
        max_seen: usize,
    }
    impl UpdateTransport for Fake {
        fn fetch(&mut self, url: &str, max: usize) -> Result<Vec<u8>, String> {
            self.max_seen = max;
            if url.ends_with("/releases/latest") {
                Ok(self.api.clone())
            } else if url.contains("SHA256SUMS") {
                Ok(self.manifest.clone())
            } else {
                Err("unexpected URL".into())
            }
        }
        fn download_to(
            &mut self,
            _url: &str,
            max: u64,
            path: &Path,
            progress: &mut dyn FnMut(u64, u64),
        ) -> Result<(u64, String), String> {
            self.downloads += 1;
            let bytes = self.bytes.clone();
            if bytes.len() as u64 > max {
                return Err("too large".into());
            }
            fs::write(path, &bytes).map_err(|e| e.to_string())?;
            progress(bytes.len() as u64, bytes.len() as u64);
            Ok((bytes.len() as u64, hex_lower(&Sha256::digest(&bytes))))
        }
    }
    #[test]
    fn semver_is_numeric_strict_and_monotonic() {
        assert!(Version::parse_tag("v0.10.0").unwrap() > Version::parse_tag("v0.9.9").unwrap());
        for bad in [
            "0.7.0",
            "v0.7",
            "v1.2.3.4",
            "v01.2.3",
            "v1.2.-1",
            "v1.2.3-beta",
            "v9999999999.0.0",
            "",
        ] {
            assert!(Version::parse_tag(bad).is_err(), "{bad}");
        }
        assert!(Version::parse_tag("v0.6.0").unwrap() <= Version::parse_tag("v0.7.0").unwrap());
    }
    #[test]
    fn release_selection_is_strict_and_requires_digest_and_manifest() {
        let bytes = pe();
        let api = release("v0.7.0", &bytes);
        let info = match evaluate_release(Version::parse_tag("v0.6.0").unwrap(), &api).unwrap() {
            CheckOutcome::Required(i) => i,
            _ => panic!(),
        };
        assert_eq!(info.expected_sha256, hex_lower(&Sha256::digest(&bytes)));
        assert!(matches!(
            evaluate_release(Version::parse_tag("v0.7.0").unwrap(), &api).unwrap(),
            CheckOutcome::UpToDate { .. }
        ));
        let mut value: serde_json::Value = serde_json::from_slice(&api).unwrap();
        let mut missing = value.clone();
        missing["assets"][0]
            .as_object_mut()
            .unwrap()
            .remove("digest");
        assert!(evaluate_release(
            Version::parse_tag("v0.6.0").unwrap(),
            &serde_json::to_vec(&missing).unwrap()
        )
        .is_err());
        let mut old = value.clone();
        old["tag_name"] = "v0.5.0".into();
        assert!(evaluate_release(
            Version::parse_tag("v0.5.0").unwrap(),
            &serde_json::to_vec(&old).unwrap()
        )
        .is_ok());
        value["assets"][0]["browser_download_url"] =
            "http://example.test/radrust-v0.7.0-windows-x64.exe".into();
        assert!(evaluate_release(
            Version::parse_tag("v0.6.0").unwrap(),
            &serde_json::to_vec(&value).unwrap()
        )
        .is_err());
        value = serde_json::from_slice(&api).unwrap();
        value["draft"] = true.into();
        assert!(evaluate_release(
            Version::parse_tag("v0.6.0").unwrap(),
            &serde_json::to_vec(&value).unwrap()
        )
        .is_err());
    }
    #[test]
    fn manifest_and_pe_validation_reject_corruption() {
        let bytes = pe();
        let sha = hex_lower(&Sha256::digest(&bytes));
        let exe = "radrust-v0.7.0-windows-x64.exe";
        assert_eq!(
            manifest_sha256(format!("{sha} *{exe}\n{sha}  other.exe\n").as_bytes(), exe).unwrap(),
            sha
        );
        assert!(manifest_sha256(format!("{sha} *{exe}\n{sha} *{exe}\n").as_bytes(), exe).is_err());
        assert!(manifest_sha256(b"not a manifest", exe).is_err());
        validate_pe(&bytes).unwrap();
        let mut bad = bytes.clone();
        bad[132] = 0x86;
        assert!(validate_pe(&bad).is_err());
        let mut bad = bytes;
        bad[220] = 3;
        assert!(validate_pe(&bad).is_err());
    }
    #[test]
    fn manifest_selects_windows_exe_among_linux_release_assets() {
        let bytes = pe();
        let sha = hex_lower(&Sha256::digest(&bytes));
        let linux_sha = "a".repeat(64);
        let other_sha = "b".repeat(64);
        let exe = "radrust-v0.10.0-windows-x64.exe";
        let manifest_name = "SHA256SUMS-v0.10.0.txt";
        let manifest = [
            format!("{linux_sha} *radrust-hub-v0.10.0-linux-x64"),
            format!("{linux_sha} *radrust-hub-v0.10.0-linux-x64.tar.gz"),
            format!("{linux_sha} *radrust-vpn-v0.10.0-linux-x64.deb"),
            format!("{linux_sha} *radrust-vpn-v0.10.0-linux-x64.tar.gz"),
            format!("{other_sha} *radrust-cli-v0.10.0-windows-x64.exe"),
            format!("{other_sha} *radrust-hub-v0.10.0-windows-x64.exe"),
            format!("{sha} *{exe}"),
        ]
        .join("\n")
            + "\n";
        assert_eq!(manifest_sha256(manifest.as_bytes(), exe).unwrap(), sha);
        let api = serde_json::to_vec(&serde_json::json!({
            "tag_name": "v0.10.0",
            "draft": false,
            "prerelease": false,
            "assets": [
                {"name": "radrust-hub-v0.10.0-linux-x64.tar.gz", "size": 100, "state": "uploaded", "digest": format!("sha256:{linux_sha}"), "browser_download_url": format!("{RELEASE_PREFIX}v0.10.0/radrust-hub-v0.10.0-linux-x64.tar.gz")},
                {"name": "radrust-vpn-v0.10.0-linux-x64.deb", "size": 100, "state": "uploaded", "digest": format!("sha256:{linux_sha}"), "browser_download_url": format!("{RELEASE_PREFIX}v0.10.0/radrust-vpn-v0.10.0-linux-x64.deb")},
                {"name": "radrust-cli-v0.10.0-windows-x64.exe", "size": 100, "state": "uploaded", "digest": format!("sha256:{other_sha}"), "browser_download_url": format!("{RELEASE_PREFIX}v0.10.0/radrust-cli-v0.10.0-windows-x64.exe")},
                {"name": "radrust-hub-v0.10.0-windows-x64.exe", "size": 100, "state": "uploaded", "digest": format!("sha256:{other_sha}"), "browser_download_url": format!("{RELEASE_PREFIX}v0.10.0/radrust-hub-v0.10.0-windows-x64.exe")},
                {"name": exe, "size": bytes.len(), "state": "uploaded", "digest": format!("sha256:{sha}"), "browser_download_url": format!("{RELEASE_PREFIX}v0.10.0/{exe}")},
                {"name": manifest_name, "size": manifest.len(), "state": "uploaded", "digest": format!("sha256:{}", hex_lower(&Sha256::digest(manifest.as_bytes()))), "browser_download_url": format!("{RELEASE_PREFIX}v0.10.0/{manifest_name}")}
            ]
        }))
        .unwrap();
        let info = match evaluate_release(Version::parse_tag("v0.9.1").unwrap(), &api).unwrap() {
            CheckOutcome::Required(info) => info,
            _ => panic!("expected required update"),
        };
        assert!(info.asset_url.ends_with(&format!("/{exe}")));
        assert!(info.manifest_url.ends_with(&format!("/{manifest_name}")));
        assert_eq!(info.expected_sha256, sha);
        let mut fake = Fake {
            api,
            bytes: Vec::new(),
            manifest: manifest.into_bytes(),
            downloads: 0,
            max_seen: 0,
        };
        let info = match check_latest(&mut fake, Version::parse_tag("v0.9.1").unwrap()).unwrap() {
            CheckOutcome::Required(info) => info,
            _ => panic!("expected required update"),
        };
        assert!(info.asset_url.ends_with(&format!("/{exe}")));
        assert_eq!(info.expected_sha256, sha);
        assert_eq!(fake.downloads, 0);
    }
    #[test]
    fn download_requires_exact_size_hash_and_pe() {
        let source = pe();
        let api = release("v0.7.0", &source);
        let info = match evaluate_release(Version::parse_tag("v0.6.0").unwrap(), &api).unwrap() {
            CheckOutcome::Required(i) => i,
            _ => panic!(),
        };
        let manifest =
            format!("{} *radrust-v0.7.0-windows-x64.exe\n", info.expected_sha256).into_bytes();
        let mut fake = Fake {
            api,
            bytes: source.clone(),
            manifest,
            downloads: 0,
            max_seen: 0,
        };
        assert!(matches!(
            check_latest(&mut fake, Version::parse_tag("v0.6.0").unwrap()).unwrap(),
            CheckOutcome::Required(_)
        ));
        let root = std::path::PathBuf::from("target")
            .join(format!("updater-test-{:016x}", rand::random::<u64>()));
        let path = download_verified_at(root.clone(), &mut fake, &info, &mut |_, _| {}).unwrap();
        assert_eq!(fs::read(&path).unwrap(), source);
        assert_eq!(fake.downloads, 1);
        let _ = fs::remove_dir_all(
            path.parent()
                .unwrap()
                .parent()
                .unwrap()
                .join(path.parent().unwrap().file_name().unwrap()),
        );
        fake.bytes.push(0);
        assert!(download_verified(&mut fake, &info, &mut |_, _| {}).is_err());
        fake.bytes = vec![b'X'; 1024];
        assert!(download_verified(&mut fake, &info, &mut |_, _| {}).is_err());
    }

    #[test]
    fn installer_source_validation_canonicalizes_both_paths() {
        let base = std::env::temp_dir().join(format!(
            "radrust-installer-path-test-{:016x}",
            rand::random::<u64>()
        ));
        let root = base.join("updater");
        let nested = root.join("job");
        fs::create_dir_all(&nested).unwrap();
        let inside = nested.join("radrust.exe.download");
        fs::write(&inside, b"payload").unwrap();
        let resolved = installer_source_within_root(&inside, &root).unwrap();
        assert!(resolved.starts_with(fs::canonicalize(&root).unwrap()));

        let outside = base.join("outside.exe");
        fs::write(&outside, b"payload").unwrap();
        assert_eq!(
            installer_source_within_root(&outside, &root).unwrap_err(),
            "Источник обновления вне каталога updater"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn helper_parent_timeout_removes_stage_and_leaves_target_untouched() {
        let base = unit_test_base("parent-timeout");
        let root = base.join("updater");
        fs::create_dir_all(&root).unwrap();
        let install_dir = base.join("install");
        fs::create_dir_all(&install_dir).unwrap();
        let target = install_dir.join("radrust-test.exe");
        let old_bytes = live_fixture(0x01);
        fs::write(&target, &old_bytes).unwrap();

        let new_bytes = live_fixture(0x02);
        let sha = hex_lower(&Sha256::digest(&new_bytes));
        let source = root.join("update").join("radrust.exe.download");
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::write(&source, &new_bytes).unwrap();
        let nonce = "0123456789abcdef";
        let ready = root.join(format!("job-{nonce}")).join("ready");
        fs::create_dir_all(ready.parent().unwrap()).unwrap();

        let parent_exe = base.join("parent.exe");
        fs::write(&parent_exe, live_fixture(0x03)).unwrap();
        let mut parent = std::process::Command::new(&parent_exe)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert!(parent.try_wait().unwrap().is_none());

        let args = helper_args_for_test(parent.id(), &source, &target, &sha, nonce, &ready);
        let error = helper_run_with(
            &root,
            &args,
            HelperTimeouts {
                parent_wait_ms: 100,
                confirm_launch: Duration::from_millis(100),
            },
        )
        .unwrap_err();
        assert_eq!(error, "helper: родительский процесс не завершился вовремя");
        assert_eq!(fs::read(&target).unwrap(), old_bytes);
        assert!(!install_dir
            .join(format!(".radrust-update-{nonce}.exe"))
            .exists());
        assert!(!install_dir
            .join(format!(".radrust-backup-{nonce}.exe"))
            .exists());
        assert!(!ready.exists());
        assert!(parent.try_wait().unwrap().is_none());

        let _ = parent.kill();
        let _ = parent.wait();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn launch_times_out_when_helper_never_confirms_ready() {
        let base = unit_test_base("launch-timeout");
        let root = base.join("updater");
        fs::create_dir_all(&root).unwrap();
        let install_dir = base.join("install");
        fs::create_dir_all(&install_dir).unwrap();
        let target = install_dir.join("radrust-test.exe");
        let old_bytes = live_fixture(0x10);
        fs::write(&target, &old_bytes).unwrap();

        let new_bytes = live_fixture(0x11);
        let sha = hex_lower(&Sha256::digest(&new_bytes));
        let source = root.join("download").join("radrust.exe.download");
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::write(&source, &new_bytes).unwrap();
        let helper_source = base.join("helper-live.exe");
        fs::write(&helper_source, live_fixture(0x12)).unwrap();

        let error = launch_installer_at(LaunchParams {
            download: &source,
            expected_sha256: &sha,
            updater_root: &root,
            target: &target,
            helper_source: &helper_source,
            parent_pid: std::process::id(),
            helper_local_appdata: Some(&base),
            ready_timeout: Duration::from_millis(150),
        })
        .err()
        .expect("helper must time out");
        assert_eq!(
            error,
            "Helper обновления не подтвердил готовность. Исходный EXE не изменён."
        );
        assert_eq!(fs::read(&target).unwrap(), old_bytes);
        assert!(
            fs::remove_dir_all(&base).is_ok(),
            "timed-out helper process or files must be cleaned up"
        );
    }

    #[test]
    fn launch_reports_helper_exit_before_ready() {
        let base = unit_test_base("helper-early-exit");
        let root = base.join("updater");
        fs::create_dir_all(&root).unwrap();
        let install_dir = base.join("install");
        fs::create_dir_all(&install_dir).unwrap();
        let target = install_dir.join("radrust-test.exe");
        let old_bytes = live_fixture(0x20);
        fs::write(&target, &old_bytes).unwrap();

        let new_bytes = live_fixture(0x21);
        let sha = hex_lower(&Sha256::digest(&new_bytes));
        let source = root.join("download").join("radrust.exe.download");
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::write(&source, &new_bytes).unwrap();
        let helper_source = base.join("helper-exit.exe");
        fs::write(&helper_source, exit_fixture(0x22)).unwrap();

        let error = launch_installer_at(LaunchParams {
            download: &source,
            expected_sha256: &sha,
            updater_root: &root,
            target: &target,
            helper_source: &helper_source,
            parent_pid: std::process::id(),
            helper_local_appdata: Some(&base),
            ready_timeout: Duration::from_secs(5),
        })
        .err()
        .expect("helper must fail before ready");
        assert!(
            error.starts_with("Helper обновления завершился до установки"),
            "unexpected error: {error}"
        );
        assert_eq!(fs::read(&target).unwrap(), old_bytes);
        let _ = fs::remove_dir_all(&base);
    }
}
