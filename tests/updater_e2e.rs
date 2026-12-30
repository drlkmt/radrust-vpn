//! Real Windows self-update transaction tests.
//!
//! These tests exercise the production update verification, helper launch,
//! EXE replacement and relaunch/rollback paths without touching the installed
//! application or the real `%LOCALAPPDATA%\RadRustVPN\updater` directory.
#![cfg(windows)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use radrust::updater::{
    check_latest, download_verified_at, launch_installer_at, CheckOutcome, LaunchParams,
    UpdateTransport, Version,
};
use sha2::{Digest, Sha256};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

fn unique_id() -> String {
    format!(
        "{}-{}",
        std::process::id(),
        NEXT_ID.fetch_add(1, Ordering::SeqCst)
    )
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn sha256_file(path: &Path) -> String {
    sha256_hex(&fs::read(path).expect("read file for sha256"))
}

fn make_base(label: &str) -> PathBuf {
    let temp_root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let base = temp_root.join(format!("RadRust {label} {}", unique_id()));
    fs::create_dir_all(&base).expect("create temp base");
    base
}

fn wait_for_path(path: &Path, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if path.is_file() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    path.is_file()
}

fn wait_for_exit(child: &mut Child, timeout: Duration) -> Option<ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait().expect("try_wait") {
            Some(status) => return Some(status),
            None if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
            None => return None,
        }
    }
}

fn image_running(image: &str) -> bool {
    let filter = format!("IMAGENAME eq {image}");
    let output = Command::new("tasklist")
        .args(["/FI", &filter, "/FO", "CSV", "/NH"])
        .output()
        .expect("run tasklist");
    String::from_utf8_lossy(&output.stdout)
        .to_ascii_lowercase()
        .contains(&image.to_ascii_lowercase())
}

fn kill_image(image: &str) {
    let _ = Command::new("taskkill")
        .args(["/F", "/T", "/IM", image])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && image_running(image) {
        std::thread::sleep(Duration::from_millis(25));
    }
}

struct TestCleanup {
    base: PathBuf,
    images: Vec<String>,
    pids: Vec<u32>,
}

impl TestCleanup {
    fn new(base: &Path) -> Self {
        Self {
            base: base.to_path_buf(),
            images: Vec::new(),
            pids: Vec::new(),
        }
    }

    fn track_image(&mut self, image: &str) {
        if !self.images.iter().any(|known| known == image) {
            self.images.push(image.to_string());
        }
    }

    fn track_pid(&mut self, pid: u32) {
        self.pids.push(pid);
    }

    fn untrack_pid(&mut self, pid: u32) {
        self.pids.retain(|known| *known != pid);
    }

    fn finish_image(&self, image: &str) {
        kill_image(image);
    }
}

impl Drop for TestCleanup {
    fn drop(&mut self) {
        for pid in &self.pids {
            let _ = Command::new("taskkill")
                .args(["/F", "/T", "/PID", &pid.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        for image in &self.images {
            kill_image(image);
        }
        for _ in 0..40 {
            if fs::remove_dir_all(&self.base).is_ok() || !self.base.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

// Minimal x64 GUI PE without imports. The entry point is a two-byte loop for
// live fixtures or `xor eax,eax; ret` for a fixture that exits cleanly.
fn minimal_pe(code: &[u8], marker: u8) -> Vec<u8> {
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
    bytes[PE_OFFSET + 20..PE_OFFSET + 22].copy_from_slice(&(OPTIONAL_SIZE as u16).to_le_bytes());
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

fn live_pe(marker: u8) -> Vec<u8> {
    minimal_pe(&[0xf3, 0x90, 0xeb, 0xfc], marker)
}

fn exit_pe(marker: u8) -> Vec<u8> {
    minimal_pe(&[0x31, 0xc0, 0xc3], marker)
}

struct FakeTransport {
    api: Vec<u8>,
    manifest: Vec<u8>,
    bytes: Vec<u8>,
}

impl FakeTransport {
    fn release(next_tag: &str, bytes: &[u8]) -> (Self, String) {
        let sha = sha256_hex(bytes);
        let exe = format!("radrust-{next_tag}-windows-x64.exe");
        let manifest_name = format!("SHA256SUMS-{next_tag}.txt");
        let manifest = format!("{sha} *{exe}\n").into_bytes();
        let manifest_sha = sha256_hex(&manifest);
        let prefix = "https://github.com/drlkmt/radrust-vpn/releases/download/";
        let api = serde_json::json!({
            "tag_name": next_tag,
            "draft": false,
            "prerelease": false,
            "assets": [
                {
                    "name": exe,
                    "size": bytes.len(),
                    "state": "uploaded",
                    "digest": format!("sha256:{sha}"),
                    "browser_download_url": format!("{prefix}{next_tag}/{exe}")
                },
                {
                    "name": manifest_name,
                    "size": manifest.len(),
                    "state": "uploaded",
                    "digest": format!("sha256:{manifest_sha}"),
                    "browser_download_url": format!("{prefix}{next_tag}/{manifest_name}")
                }
            ]
        })
        .to_string()
        .into_bytes();
        (
            Self {
                api,
                manifest,
                bytes: bytes.to_vec(),
            },
            sha,
        )
    }
}

impl UpdateTransport for FakeTransport {
    fn fetch(&mut self, url: &str, max: usize) -> Result<Vec<u8>, String> {
        let bytes = if url.ends_with("/releases/latest") {
            self.api.clone()
        } else if url.contains("SHA256SUMS-") {
            self.manifest.clone()
        } else {
            return Err(format!("unexpected URL: {url}"));
        };
        if bytes.len() > max {
            return Err("response exceeds limit".into());
        }
        Ok(bytes)
    }

    fn download_to(
        &mut self,
        _url: &str,
        max: u64,
        path: &Path,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(u64, String), String> {
        if self.bytes.len() as u64 > max {
            return Err("download exceeds limit".into());
        }
        fs::write(path, &self.bytes).map_err(|error| error.to_string())?;
        let len = self.bytes.len() as u64;
        progress(len, len);
        Ok((len, sha256_hex(&self.bytes)))
    }
}

fn newer_tag() -> String {
    let current = Version::current().expect("package version");
    format!("v{}.{}.0", current.major, current.minor + 1)
}

fn next_nonce() -> String {
    let value = (std::process::id() as u64) << 32 | NEXT_ID.fetch_add(1, Ordering::SeqCst);
    format!("{value:016x}")
}

fn spawn_helper_with_stderr(
    base: &Path,
    args: &[String],
    cleanup: &mut TestCleanup,
) -> (Child, PathBuf) {
    // Redirect to a file instead of a pipe: a successfully relaunched fixture
    // inherits the helper's stderr handle, so a pipe would never reach EOF.
    let stderr_path = base.join(format!("helper-stderr-{}.log", unique_id()));
    let stderr_file = fs::File::create(&stderr_path).expect("create helper stderr log");
    let child = Command::new(env!("CARGO_BIN_EXE_radrust"))
        .args(args)
        .arg("--no-error-dialog")
        .env("LOCALAPPDATA", base)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(stderr_file))
        .spawn()
        .expect("spawn real radrust helper");
    cleanup.track_pid(child.id());
    (child, stderr_path)
}

fn helper_args(
    parent_pid: u32,
    source: &Path,
    target: &Path,
    expected_sha256: &str,
    nonce: &str,
    ready: &Path,
) -> Vec<String> {
    vec![
        "--apply-update".into(),
        "--parent-pid".into(),
        parent_pid.to_string(),
        "--source".into(),
        source.to_string_lossy().into_owned(),
        "--target".into(),
        target.to_string_lossy().into_owned(),
        "--sha256".into(),
        expected_sha256.into(),
        "--nonce".into(),
        nonce.into(),
        "--ready-file".into(),
        ready.to_string_lossy().into_owned(),
    ]
}

#[test]
fn pe_fixtures_execute_as_windows_processes() {
    let base = make_base("PE fixtures");
    let mut cleanup = TestCleanup::new(&base);
    let live = base.join("live.exe");
    fs::write(&live, live_pe(0x01)).unwrap();
    let mut live_process = Command::new(&live)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start live fixture");
    cleanup.track_pid(live_process.id());
    std::thread::sleep(Duration::from_millis(150));
    assert!(
        live_process.try_wait().unwrap().is_none(),
        "live PE fixture must stay running"
    );
    live_process.kill().unwrap();
    let _ = live_process.wait();
    cleanup.untrack_pid(live_process.id());

    let exit = base.join("exit.exe");
    fs::write(&exit, exit_pe(0x02)).unwrap();
    let mut exit_process = Command::new(&exit)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start exit fixture");
    cleanup.track_pid(exit_process.id());
    let status = wait_for_exit(&mut exit_process, Duration::from_secs(5))
        .expect("exit PE fixture must terminate quickly");
    cleanup.untrack_pid(exit_process.id());
    assert!(status.success(), "exit fixture status: {status:?}");
}

#[test]
fn full_update_downloads_replaces_and_restarts() {
    let base = make_base("Обновление RadRust");
    let mut cleanup = TestCleanup::new(&base);
    let root = base.join("RadRustVPN").join("updater");
    fs::create_dir_all(&root).unwrap();
    let install_dir = base.join("Установка RadRust");
    fs::create_dir_all(&install_dir).unwrap();
    let image_name = format!("radrust-e2e-{}.exe", unique_id());
    let target = install_dir.join(&image_name);
    let old_bytes = live_pe(0x11);
    fs::write(&target, &old_bytes).unwrap();
    cleanup.track_image(&image_name);

    let next_tag = newer_tag();
    let new_bytes = live_pe(0x22);
    let (mut transport, _) = FakeTransport::release(&next_tag, &new_bytes);
    let current = Version::current().unwrap();
    let info = match check_latest(&mut transport, current).expect("check_latest") {
        CheckOutcome::Required(info) => info,
        other => panic!("expected required update, got {other:?}"),
    };
    let source = download_verified_at(root.clone(), &mut transport, &info, &mut |_, _| {})
        .expect("verified download");
    let canonical_source = fs::canonicalize(&source).unwrap();
    let canonical_root = fs::canonicalize(&root).unwrap();
    assert!(
        canonical_source.starts_with(&canonical_root),
        "downloaded source must be inside updater root"
    );
    assert_eq!(sha256_file(&source), info.expected_sha256);

    let parent_exe = base.join(format!("parent-{}.exe", unique_id()));
    fs::write(&parent_exe, live_pe(0x33)).unwrap();
    let mut parent = Command::new(&parent_exe)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start dummy parent");
    let parent_pid = parent.id();
    cleanup.track_pid(parent_pid);
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        parent.try_wait().unwrap().is_none(),
        "dummy parent must stay alive until ready"
    );

    let helper_source = PathBuf::from(env!("CARGO_BIN_EXE_radrust"));
    let launch = launch_installer_at(LaunchParams {
        download: &source,
        expected_sha256: &info.expected_sha256,
        updater_root: &root,
        target: &target,
        helper_source: &helper_source,
        parent_pid,
        helper_local_appdata: Some(&base),
        ready_timeout: Duration::from_secs(10),
    })
    .expect("launch real helper");
    let helper_pid = launch.helper.id();
    cleanup.track_pid(helper_pid);
    let stage = install_dir.join(format!(".radrust-update-{}.exe", launch.nonce));
    let backup = install_dir.join(format!(".radrust-backup-{}.exe", launch.nonce));
    assert!(launch.ready.is_file(), "helper must confirm readiness");
    assert_eq!(sha256_file(&stage), info.expected_sha256);
    assert_eq!(
        fs::read(&target).unwrap(),
        old_bytes,
        "target must wait for parent exit"
    );

    parent.kill().unwrap();
    let _ = parent.wait();
    cleanup.untrack_pid(parent_pid);

    let mut helper = launch.helper;
    let status = wait_for_exit(&mut helper, Duration::from_secs(15))
        .expect("real helper must finish after parent exit");
    cleanup.untrack_pid(helper_pid);
    assert!(
        status.success(),
        "helper failed with code {:?}",
        status.code()
    );
    assert_eq!(
        fs::read(&target).unwrap(),
        new_bytes,
        "target must be replaced"
    );
    assert!(
        !backup.exists(),
        "backup must be removed after successful launch"
    );
    assert!(!stage.exists(), "stage must be consumed by replacement");
    assert!(!launch.ready.exists(), "ready file must be removed");
    assert!(
        image_running(&image_name),
        "new target process must be running"
    );
    cleanup.finish_image(&image_name);
    assert!(!image_running(&image_name));
}

#[test]
fn rollback_restores_previous_exe_when_new_version_exits() {
    let base = make_base("Откат обновления");
    let mut cleanup = TestCleanup::new(&base);
    let root = base.join("RadRustVPN").join("updater");
    fs::create_dir_all(&root).unwrap();
    let install_dir = base.join("Установка RadRust");
    fs::create_dir_all(&install_dir).unwrap();
    let image_name = format!("radrust-e2e-rollback-{}.exe", unique_id());
    let target = install_dir.join(&image_name);
    let old_bytes = live_pe(0x44);
    fs::write(&target, &old_bytes).unwrap();
    cleanup.track_image(&image_name);

    let nonce = next_nonce();
    let new_bytes = exit_pe(0x55);
    let new_sha = sha256_hex(&new_bytes);
    let source = root
        .join(format!("update-{nonce}"))
        .join("radrust.exe.download");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::write(&source, &new_bytes).unwrap();
    let ready = root.join(format!("job-{nonce}")).join("ready");
    fs::create_dir_all(ready.parent().unwrap()).unwrap();

    let parent_exe = base.join(format!("parent-{}.exe", unique_id()));
    fs::write(&parent_exe, live_pe(0x66)).unwrap();
    let mut parent = Command::new(&parent_exe)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start dummy parent");
    let parent_pid = parent.id();
    cleanup.track_pid(parent_pid);
    std::thread::sleep(Duration::from_millis(100));
    assert!(parent.try_wait().unwrap().is_none());

    let args = helper_args(parent_pid, &source, &target, &new_sha, &nonce, &ready);
    let (mut helper, stderr_path) = spawn_helper_with_stderr(&base, &args, &mut cleanup);
    let helper_pid = helper.id();
    assert!(
        wait_for_path(&ready, Duration::from_secs(5)),
        "helper must stage the update and write ready"
    );
    assert!(
        parent.try_wait().unwrap().is_none(),
        "parent must await ready"
    );
    parent.kill().unwrap();
    let _ = parent.wait();
    cleanup.untrack_pid(parent_pid);

    let status =
        wait_for_exit(&mut helper, Duration::from_secs(10)).expect("helper must finish rollback");
    cleanup.untrack_pid(helper_pid);
    let stderr = fs::read_to_string(&stderr_path).expect("read helper stderr");
    assert_eq!(status.code(), Some(1), "stderr: {stderr}");
    assert!(
        stderr.contains("восстановлена предыдущая"),
        "unexpected helper error: {stderr}"
    );
    assert_eq!(
        fs::read(&target).unwrap(),
        old_bytes,
        "old EXE must be restored"
    );
    let stage = install_dir.join(format!(".radrust-update-{nonce}.exe"));
    let backup = install_dir.join(format!(".radrust-backup-{nonce}.exe"));
    assert!(!stage.exists());
    assert!(!backup.exists());
    assert!(!ready.exists());
    assert!(
        image_running(&image_name),
        "restored old version must be relaunched"
    );
    cleanup.finish_image(&image_name);
    assert!(!image_running(&image_name));
}

#[test]
fn helper_rejects_invalid_source_and_leaves_target_unchanged() {
    let base = make_base("Отказы helper");
    let mut cleanup = TestCleanup::new(&base);
    let root = base.join("RadRustVPN").join("updater");
    fs::create_dir_all(&root).unwrap();
    let install_dir = base.join("Установка RadRust");
    fs::create_dir_all(&install_dir).unwrap();
    let image_name = format!("radrust-e2e-reject-{}.exe", unique_id());
    let target = install_dir.join(&image_name);
    let old_bytes = live_pe(0x77);
    fs::write(&target, &old_bytes).unwrap();
    cleanup.track_image(&image_name);

    let valid_source = root.join("valid-source").join("radrust.exe.download");
    fs::create_dir_all(valid_source.parent().unwrap()).unwrap();
    let valid_bytes = live_pe(0x88);
    fs::write(&valid_source, &valid_bytes).unwrap();
    let valid_sha = sha256_hex(&valid_bytes);

    let outside_source = base.join("outside-source.exe");
    fs::write(&outside_source, &valid_bytes).unwrap();
    let outside_ready_dir = base.join("outside-ready");
    fs::create_dir_all(&outside_ready_dir).unwrap();

    let non_exe = install_dir.join(format!("target-{}.txt", unique_id()));
    fs::write(&non_exe, b"not an exe").unwrap();

    struct Case {
        name: &'static str,
        source: PathBuf,
        target: PathBuf,
        sha: String,
        nonce: String,
        ready: PathBuf,
        expected_error: &'static str,
    }

    let nonce = next_nonce();
    let inside_ready = root.join(format!("job-{nonce}")).join("ready");
    fs::create_dir_all(inside_ready.parent().unwrap()).unwrap();
    let cases = [
        Case {
            name: "source outside updater root",
            source: outside_source.clone(),
            target: target.clone(),
            sha: valid_sha.clone(),
            nonce: nonce.clone(),
            ready: inside_ready.clone(),
            expected_error: "helper: источник вне updater",
        },
        Case {
            name: "ready outside updater root",
            source: valid_source.clone(),
            target: target.clone(),
            sha: valid_sha.clone(),
            nonce: nonce.clone(),
            ready: outside_ready_dir.join("ready"),
            expected_error: "helper: источник вне updater",
        },
        Case {
            name: "wrong sha256",
            source: valid_source.clone(),
            target: target.clone(),
            sha: "0".repeat(64),
            nonce: nonce.clone(),
            ready: inside_ready.clone(),
            expected_error: "helper: SHA-256 скачанного файла не совпадает",
        },
        Case {
            name: "invalid PE",
            source: {
                let path = root.join("invalid-pe").join("radrust.exe.download");
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                let bytes = b"not a Windows executable";
                fs::write(&path, bytes).unwrap();
                path
            },
            target: target.clone(),
            sha: sha256_hex(b"not a Windows executable"),
            nonce: nonce.clone(),
            ready: inside_ready.clone(),
            expected_error: "Файл не является Windows EXE",
        },
        Case {
            name: "target is not an EXE",
            source: valid_source.clone(),
            target: non_exe.clone(),
            sha: valid_sha.clone(),
            nonce: nonce.clone(),
            ready: inside_ready.clone(),
            expected_error: "helper: target не существующий EXE",
        },
        Case {
            name: "invalid nonce",
            source: valid_source.clone(),
            target: target.clone(),
            sha: valid_sha.clone(),
            nonce: "xyz".into(),
            ready: inside_ready.clone(),
            expected_error: "helper: некорректные параметры транзакции",
        },
    ];

    for case in cases {
        let args = helper_args(
            std::process::id(),
            &case.source,
            &case.target,
            &case.sha,
            &case.nonce,
            &case.ready,
        );
        let (mut helper, stderr_path) = spawn_helper_with_stderr(&base, &args, &mut cleanup);
        let pid = helper.id();
        let status = wait_for_exit(&mut helper, Duration::from_secs(5))
            .unwrap_or_else(|| panic!("{}: helper hung", case.name));
        cleanup.untrack_pid(pid);
        let stderr = fs::read_to_string(&stderr_path).expect("read helper stderr");
        assert_eq!(
            status.code(),
            Some(1),
            "{}: expected exit 1, stderr: {stderr}",
            case.name
        );
        assert!(
            stderr.contains(case.expected_error),
            "{}: expected error {:?}, got {stderr:?}",
            case.name,
            case.expected_error
        );
        assert_eq!(fs::read(&target).unwrap(), old_bytes, "case {}", case.name);
        assert_eq!(fs::read(&non_exe).unwrap(), b"not an exe");
        assert!(
            !case.ready.exists(),
            "case {}: ready file remains",
            case.name
        );
    }
    let leftovers: Vec<String> = fs::read_dir(&install_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".radrust-"))
        .collect();
    assert!(leftovers.is_empty(), "leftovers: {leftovers:?}");
}

#[test]
fn launch_rejects_download_outside_updater_root() {
    let base = make_base("Отказ launch");
    let _cleanup = TestCleanup::new(&base);
    let root = base.join("RadRustVPN").join("updater");
    fs::create_dir_all(&root).unwrap();
    let install_dir = base.join("Установка RadRust");
    fs::create_dir_all(&install_dir).unwrap();
    let target = install_dir.join(format!("radrust-e2e-launch-{}.exe", unique_id()));
    fs::write(&target, live_pe(0x99)).unwrap();
    let outside = base.join("outside.exe");
    let bytes = live_pe(0xaa);
    fs::write(&outside, &bytes).unwrap();
    let sha = sha256_hex(&bytes);
    let helper_source = PathBuf::from(env!("CARGO_BIN_EXE_radrust"));
    let error = launch_installer_at(LaunchParams {
        download: &outside,
        expected_sha256: &sha,
        updater_root: &root,
        target: &target,
        helper_source: &helper_source,
        parent_pid: std::process::id(),
        helper_local_appdata: Some(&base),
        ready_timeout: Duration::from_secs(1),
    })
    .err()
    .expect("launch must reject source outside root");
    assert_eq!(error, "Источник обновления вне каталога updater");
    assert_eq!(
        fs::read_dir(&root).unwrap().count(),
        0,
        "launch must not create a job"
    );
}
