//! Official Wintun DLL embedded into the Windows client executables.
//!
//! The DLL is shipped byte-for-byte as published by WireGuard LLC. It is
//! never patched, compressed or re-signed. On first elevated use the bytes
//! are materialised into a machine-wide directory protected by an explicit
//! DACL, verified against the pinned SHA-256, and loaded from a read-only
//! handle that denies concurrent writers.

use std::ffi::{c_void, OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{FromRawHandle, RawHandle};
use std::path::{Path, PathBuf};
use std::ptr;
use std::slice;

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};

use crate::util::{hex_encode, random_bytes};

/// Unmodified official prebuilt DLL v0.14.1, amd64.
pub const EMBEDDED_WINTUN_BYTES: &[u8] = include_bytes!("../bin/wintun.dll");
pub const EMBEDDED_WINTUN_LICENSE: &str = include_str!("../bin/WINTUN-LICENSE.txt");
pub const EMBEDDED_WINTUN_VERSION: &str = "0.14.1";
pub const EMBEDDED_WINTUN_SIZE: usize = 427_552;
pub const EMBEDDED_WINTUN_SHA256: &str =
    "e5da8447dc2c320edc0fc52fa01885c103de8c118481f683643cacc3220dafce";

const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const INVALID_FILE_ATTRIBUTES: u32 = 0xffff_ffff;
const ERROR_ALREADY_EXISTS: u32 = 183;
const ERROR_SUCCESS: u32 = 0;

const GENERIC_READ: u32 = 0x8000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const OPEN_EXISTING: u32 = 3;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
const INVALID_HANDLE_VALUE: *mut c_void = -1isize as *mut c_void;

const SDDL_REVISION_1: u32 = 1;
const SE_FILE_OBJECT: u32 = 1;
const DACL_SECURITY_INFORMATION: u32 = 0x0000_0004;
const PROTECTED_DACL_SECURITY_INFORMATION: u32 = 0x8000_0000;

/// Protected DACL: SYSTEM and Administrators have full control; ordinary
/// users may only read/execute. Inheritance applies to child directories and
/// files. No inherited ACEs from ProgramData are kept.
const RUNTIME_SDDL: &str = "D:P(A;OICI;GA;;;SY)(A;OICI;GA;;;BA)(A;OICI;GRGX;;;BU)";

#[repr(C)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

// FOLDERID_ProgramData {62AB5D82-FDC1-4DC3-A9DD-070D1D495D97}
const FOLDERID_PROGRAM_DATA: Guid = Guid {
    data1: 0x62AB_5D82,
    data2: 0xFDC1,
    data3: 0x4DC3,
    data4: [0xA9, 0xDD, 0x07, 0x0D, 0x1D, 0x49, 0x5D, 0x97],
};

#[repr(C)]
struct SecurityAttributes {
    length: u32,
    descriptor: *mut c_void,
    inherit_handle: i32,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetLastError() -> u32;
    fn CreateDirectoryW(path: *const u16, attributes: *const SecurityAttributes) -> i32;
    fn GetFileAttributesW(path: *const u16) -> u32;
    fn LocalFree(memory: *mut c_void) -> *mut c_void;
    fn CreateFileW(
        file_name: *const u16,
        desired_access: u32,
        share_mode: u32,
        security_attributes: *const SecurityAttributes,
        creation_disposition: u32,
        flags_and_attributes: u32,
        template_file: *mut c_void,
    ) -> *mut c_void;
}

#[link(name = "advapi32")]
extern "system" {
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        string_sd: *const u16,
        revision: u32,
        security_descriptor: *mut *mut c_void,
        security_descriptor_size: *mut u32,
    ) -> i32;
    fn GetSecurityDescriptorDacl(
        security_descriptor: *mut c_void,
        dacl_present: *mut i32,
        dacl: *mut *mut c_void,
        dacl_defaulted: *mut i32,
    ) -> i32;
    fn SetNamedSecurityInfoW(
        object_name: *mut u16,
        object_type: u32,
        security_info: u32,
        owner: *mut c_void,
        group: *mut c_void,
        dacl: *mut c_void,
        sacl: *mut c_void,
    ) -> u32;
}

#[link(name = "shell32")]
extern "system" {
    fn SHGetKnownFolderPath(
        folder_id: *const Guid,
        flags: u32,
        token: *mut c_void,
        path: *mut *mut u16,
    ) -> i32;
}

#[link(name = "ole32")]
extern "system" {
    fn CoTaskMemFree(memory: *mut c_void);
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain(std::iter::once(0)).collect()
}

fn windows_error(code: u32) -> String {
    let io = std::io::Error::from_raw_os_error(code as i32);
    format!("Windows error {code}: {io}")
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex_encode(&Sha256::digest(bytes))
}

/// True when the compiled-in bytes match the pinned official build.
pub fn embedded_is_valid() -> bool {
    EMBEDDED_WINTUN_BYTES.len() == EMBEDDED_WINTUN_SIZE
        && sha256_hex(EMBEDDED_WINTUN_BYTES) == EMBEDDED_WINTUN_SHA256
}

fn verify_embedded() -> Result<()> {
    if EMBEDDED_WINTUN_BYTES.len() != EMBEDDED_WINTUN_SIZE {
        bail!(
            "встроенный Wintun повреждён: размер {} вместо {}",
            EMBEDDED_WINTUN_BYTES.len(),
            EMBEDDED_WINTUN_SIZE
        );
    }
    let actual = sha256_hex(EMBEDDED_WINTUN_BYTES);
    if actual != EMBEDDED_WINTUN_SHA256 {
        bail!("встроенный Wintun не совпадает с официальным SHA-256: получено {actual}");
    }
    Ok(())
}

fn program_data_dir() -> Result<PathBuf> {
    let mut raw: *mut u16 = ptr::null_mut();
    let hr = unsafe { SHGetKnownFolderPath(&FOLDERID_PROGRAM_DATA, 0, ptr::null_mut(), &mut raw) };
    if hr < 0 || raw.is_null() {
        bail!(
            "не удалось получить системный каталог ProgramData (HRESULT 0x{:08x})",
            hr as u32
        );
    }
    let mut length = 0usize;
    unsafe {
        while *raw.add(length) != 0 {
            length += 1;
        }
    }
    let value = OsString::from_wide(unsafe { slice::from_raw_parts(raw, length) });
    unsafe {
        CoTaskMemFree(raw.cast());
    }
    let path = PathBuf::from(value);
    if !path.is_absolute() {
        bail!("ProgramData вернул неабсолютный путь: {}", path.display());
    }
    Ok(path)
}

/// Deterministic machine-wide cache location. Does not create directories.
pub fn embedded_cache_path() -> Result<PathBuf> {
    let leaf = format!("{EMBEDDED_WINTUN_VERSION}-{EMBEDDED_WINTUN_SHA256}");
    Ok(program_data_dir()?
        .join("RadRustVPN")
        .join("runtime")
        .join("wintun")
        .join(leaf)
        .join("wintun.dll"))
}

struct SecurityDescriptor {
    raw: *mut c_void,
    dacl: *mut c_void,
}

impl SecurityDescriptor {
    fn new() -> Result<Self> {
        let sddl = wide(OsStr::new(RUNTIME_SDDL));
        let mut raw: *mut c_void = ptr::null_mut();
        let mut size = 0u32;
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut raw,
                &mut size,
            )
        };
        if ok == 0 || raw.is_null() {
            let code = unsafe { GetLastError() };
            bail!(
                "не удалось построить DACL для кэша Wintun: {}",
                windows_error(code)
            );
        }
        let mut present = 0i32;
        let mut dacl: *mut c_void = ptr::null_mut();
        let mut defaulted = 0i32;
        let got =
            unsafe { GetSecurityDescriptorDacl(raw, &mut present, &mut dacl, &mut defaulted) };
        if got == 0 || present == 0 || dacl.is_null() {
            unsafe {
                LocalFree(raw);
            }
            bail!("в построенном дескрипторе отсутствует DACL");
        }
        Ok(Self { raw, dacl })
    }
}

impl Drop for SecurityDescriptor {
    fn drop(&mut self) {
        unsafe {
            LocalFree(self.raw);
        }
    }
}

fn inspect_directory(path: &Path) -> Result<bool> {
    let w = wide(path.as_os_str());
    let attrs = unsafe { GetFileAttributesW(w.as_ptr()) };
    if attrs == INVALID_FILE_ATTRIBUTES {
        let code = unsafe { GetLastError() };
        if matches!(code, 2 | 3) {
            return Ok(false);
        }
        bail!(
            "не удалось проверить каталог кэша {}: {}",
            path.display(),
            windows_error(code)
        );
    }
    if attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        bail!(
            "каталог кэша {} является reparse point/junction; отказ в целях безопасности",
            path.display()
        );
    }
    if attrs & FILE_ATTRIBUTE_DIRECTORY == 0 {
        bail!(
            "путь кэша {} существует, но не является каталогом",
            path.display()
        );
    }
    Ok(true)
}

fn ensure_secure_dir(path: &Path, sd: &SecurityDescriptor) -> Result<()> {
    let existed = inspect_directory(path)?;
    if !existed {
        let w = wide(path.as_os_str());
        let attributes = SecurityAttributes {
            length: std::mem::size_of::<SecurityAttributes>() as u32,
            descriptor: sd.raw,
            inherit_handle: 0,
        };
        let ok = unsafe { CreateDirectoryW(w.as_ptr(), &attributes) };
        if ok == 0 {
            let code = unsafe { GetLastError() };
            if code != ERROR_ALREADY_EXISTS {
                bail!(
                    "не удалось создать защищённый каталог {} (нужны права администратора): {}",
                    path.display(),
                    windows_error(code)
                );
            }
            if !inspect_directory(path)? {
                bail!("каталог {} исчез во время создания", path.display());
            }
        }
    }
    // Existing directories are re-secured explicitly; newly created ones
    // already carry the protected DACL from SECURITY_ATTRIBUTES. Doing this
    // unconditionally also repairs an older cache root from a previous run.
    let mut w = wide(path.as_os_str());
    let status = unsafe {
        SetNamedSecurityInfoW(
            w.as_mut_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            sd.dacl,
            ptr::null_mut(),
        )
    };
    if status != ERROR_SUCCESS {
        bail!(
            "не удалось защитить каталог кэша {}: {}",
            path.display(),
            windows_error(status)
        );
    }
    Ok(())
}

fn ensure_embedded_tree() -> Result<(PathBuf, SecurityDescriptor)> {
    let sd = SecurityDescriptor::new()?;
    let base = program_data_dir()?.join("RadRustVPN");
    ensure_secure_dir(&base, &sd)?;
    let runtime = base.join("runtime");
    ensure_secure_dir(&runtime, &sd)?;
    let wintun = runtime.join("wintun");
    ensure_secure_dir(&wintun, &sd)?;
    let leaf = wintun.join(format!(
        "{EMBEDDED_WINTUN_VERSION}-{EMBEDDED_WINTUN_SHA256}"
    ));
    ensure_secure_dir(&leaf, &sd)?;
    Ok((leaf, sd))
}

fn hash_file(path: &Path) -> Result<String> {
    let mut file = File::open(path).with_context(|| format!("открытие {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .with_context(|| format!("чтение {}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex_encode(&hasher.finalize()))
}

fn write_verified_file(path: &Path, bytes: &[u8], expected_hash: &str) -> Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    let mut file = options
        .open(path)
        .with_context(|| format!("создание {}", path.display()))?;
    let write_result = (|| -> Result<()> {
        file.write_all(bytes)
            .with_context(|| format!("запись {}", path.display()))?;
        file.sync_all()
            .with_context(|| format!("sync {}", path.display()))?;
        Ok(())
    })();
    drop(file);
    if let Err(err) = write_result {
        let _ = fs::remove_file(path);
        return Err(err);
    }
    let actual = hash_file(path)?;
    if actual != expected_hash {
        let _ = fs::remove_file(path);
        bail!("извлечённый Wintun повреждён при записи: SHA-256 {actual}");
    }
    Ok(())
}

fn cleanup_fallbacks(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name != "wintun.dll" && name.starts_with("wintun-") && name.ends_with(".dll") {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Write the embedded bytes into a directory, reusing a valid cached file.
/// This lower-level helper is also exercised by unit tests with a temporary
/// directory; production code passes the protected ProgramData leaf.
fn materialize_in_dir(dir: &Path, bytes: &[u8], expected_hash: &str) -> Result<PathBuf> {
    fs::create_dir_all(dir).with_context(|| format!("создание {}", dir.display()))?;
    let final_path = dir.join("wintun.dll");
    if final_path.is_file() && hash_file(&final_path).ok().as_deref() == Some(expected_hash) {
        cleanup_fallbacks(dir);
        return Ok(final_path);
    }
    let nonce = hex_encode(&random_bytes::<8>());
    let pid = std::process::id();
    let temp = dir.join(format!(".wintun-{pid}-{nonce}.tmp"));
    write_verified_file(&temp, bytes, expected_hash)?;
    match fs::rename(&temp, &final_path) {
        Ok(()) => {
            cleanup_fallbacks(dir);
            Ok(final_path)
        }
        Err(rename_err) => {
            let _ = fs::remove_file(&temp);
            if final_path.is_file() && hash_file(&final_path).ok().as_deref() == Some(expected_hash)
            {
                return Ok(final_path);
            }
            // The destination may be a damaged file held open by another
            // process. Keep our verified copy in the same protected directory.
            let fallback = dir.join(format!("wintun-{pid}-{nonce}.dll"));
            write_verified_file(&fallback, bytes, expected_hash).with_context(|| {
                format!(
                    "не удалось установить {} после ошибки rename: {rename_err}; запасной файл {}",
                    final_path.display(),
                    fallback.display()
                )
            })?;
            Ok(fallback)
        }
    }
}

/// A loaded-candidate DLL pinned by an open read-only handle with no write or
/// delete sharing. Keeping it alive across `LoadLibraryW` closes the
/// verification-to-load replacement race.
pub struct PreparedDll {
    pub path: PathBuf,
    _pin: File,
}

fn open_pinned(path: &Path) -> Result<File> {
    let w = wide(path.as_os_str());
    let handle = unsafe {
        CreateFileW(
            w.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ,
            ptr::null(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        let code = unsafe { GetLastError() };
        bail!(
            "не удалось открыть {} для загрузки: {}",
            path.display(),
            windows_error(code)
        );
    }
    Ok(unsafe { File::from_raw_handle(handle as RawHandle) })
}

fn pin_and_verify(path: &Path, expected: Option<&str>) -> Result<PreparedDll> {
    let file = open_pinned(path)?;
    if let Some(expected) = expected {
        let mut reader = &file;
        let mut data = Vec::new();
        reader
            .read_to_end(&mut data)
            .with_context(|| format!("чтение {} для проверки SHA-256", path.display()))?;
        let actual = sha256_hex(&data);
        if actual != expected {
            bail!(
                "SHA-256 {} не совпадает с официальным Wintun: получено {actual}",
                path.display()
            );
        }
    }
    Ok(PreparedDll {
        path: path.to_path_buf(),
        _pin: file,
    })
}

/// Prepare the embedded DLL. With `allow_admin_ops = true` the protected cache
/// is created/repaired and populated; without elevation only an already
/// verified cache entry can be opened (no writes).
pub fn prepare_embedded(allow_admin_ops: bool) -> Result<PreparedDll> {
    verify_embedded()?;
    if allow_admin_ops {
        let (dir, _sd) = ensure_embedded_tree()?;
        let path = materialize_in_dir(&dir, EMBEDDED_WINTUN_BYTES, EMBEDDED_WINTUN_SHA256)?;
        pin_and_verify(&path, Some(EMBEDDED_WINTUN_SHA256))
    } else {
        let path = embedded_cache_path()?;
        if !path.is_file() {
            bail!(
                "официальный Wintun v{EMBEDDED_WINTUN_VERSION} встроен в EXE, но ещё не извлечён; запустите клиент от имени администратора"
            );
        }
        pin_and_verify(&path, Some(EMBEDDED_WINTUN_SHA256))
    }
}

/// Pin an explicitly selected external DLL (`RADRUST_WINTUN_DLL`). This is an
/// administrator/developer override; its bytes are trusted by explicit choice.
pub fn pin_external(path: &Path) -> Result<PreparedDll> {
    if !path.is_file() {
        bail!(
            "RADRUST_WINTUN_DLL указывает на отсутствующий файл {}",
            path.display()
        );
    }
    pin_and_verify(path, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let nonce = hex_encode(&random_bytes::<8>());
        std::env::temp_dir().join(format!(
            "radrust-wintun-test-{name}-{}-{nonce}",
            std::process::id()
        ))
    }

    #[test]
    fn embedded_bytes_match_official_release() {
        assert_eq!(EMBEDDED_WINTUN_BYTES.len(), EMBEDDED_WINTUN_SIZE);
        assert_eq!(sha256_hex(EMBEDDED_WINTUN_BYTES), EMBEDDED_WINTUN_SHA256);
        assert!(embedded_is_valid());
    }

    #[test]
    fn embedded_license_is_available() {
        assert!(EMBEDDED_WINTUN_LICENSE.starts_with("Prebuilt Binaries License"));
        assert!(EMBEDDED_WINTUN_LICENSE.contains("Wintun"));
        assert!(EMBEDDED_WINTUN_LICENSE.contains("WireGuard LLC"));
    }

    #[test]
    fn materialize_reuses_valid_cache_and_repairs_damage() {
        let dir = temp_dir("materialize");
        let _ = fs::remove_dir_all(&dir);
        let first =
            materialize_in_dir(&dir, EMBEDDED_WINTUN_BYTES, EMBEDDED_WINTUN_SHA256).unwrap();
        assert_eq!(first, dir.join("wintun.dll"));
        assert_eq!(hash_file(&first).unwrap(), EMBEDDED_WINTUN_SHA256);
        let modified = fs::metadata(&first).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(40));
        let second =
            materialize_in_dir(&dir, EMBEDDED_WINTUN_BYTES, EMBEDDED_WINTUN_SHA256).unwrap();
        assert_eq!(second, first);
        assert_eq!(fs::metadata(&second).unwrap().modified().unwrap(), modified);

        fs::write(&first, b"corrupted").unwrap();
        let repaired =
            materialize_in_dir(&dir, EMBEDDED_WINTUN_BYTES, EMBEDDED_WINTUN_SHA256).unwrap();
        assert_eq!(repaired, first);
        assert_eq!(hash_file(&repaired).unwrap(), EMBEDDED_WINTUN_SHA256);
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().starts_with('.'))
            .collect();
        assert!(leftovers.is_empty(), "temporary files left behind");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_materialization_produces_valid_dll() {
        let dir = temp_dir("concurrent");
        let _ = fs::remove_dir_all(&dir);
        let handles: Vec<_> = (0..6)
            .map(|_| {
                let dir = dir.clone();
                std::thread::spawn(move || {
                    materialize_in_dir(&dir, EMBEDDED_WINTUN_BYTES, EMBEDDED_WINTUN_SHA256)
                })
            })
            .collect();
        let mut paths = Vec::new();
        for handle in handles {
            let path = handle.join().unwrap().unwrap();
            assert!(path.is_file());
            assert_eq!(hash_file(&path).unwrap(), EMBEDDED_WINTUN_SHA256);
            paths.push(path);
        }
        let main_path = dir.join("wintun.dll");
        assert_eq!(hash_file(&main_path).unwrap(), EMBEDDED_WINTUN_SHA256);
        let mut unique = paths.clone();
        unique.sort();
        unique.dedup();
        assert!(
            unique.len() <= 2,
            "unexpected number of fallback copies: {unique:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pin_rejects_wrong_hash_and_write_denied() {
        let dir = temp_dir("pin");
        let _ = fs::remove_dir_all(&dir);
        let path = materialize_in_dir(&dir, EMBEDDED_WINTUN_BYTES, EMBEDDED_WINTUN_SHA256).unwrap();
        let prepared = pin_and_verify(&path, Some(EMBEDDED_WINTUN_SHA256)).unwrap();
        assert_eq!(prepared.path, path);
        // The pinned handle intentionally denies write/delete sharing while alive.
        assert!(fs::OpenOptions::new().write(true).open(&path).is_err());
        drop(prepared);
        assert!(pin_and_verify(&path, Some("00")).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
