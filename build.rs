//! Embed the RadRust neon-bolt icon into the Windows GUI executable.
//!
//! The taskbar/window icon is also supplied at runtime via `ViewportBuilder::with_icon`.
//! Embedding the `.ico` resource additionally gives Explorer, shortcuts and
//! Alt-Tab the branded icon before the window is created. Only the GNU toolchain
//! (`windres`) is handled here; other toolchains simply skip the optional resource.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/radrust.ico");
    println!("cargo:rerun-if-changed=bin/wintun.dll");
    println!("cargo:rerun-if-changed=bin/WINTUN-LICENSE.txt");
    println!("cargo:rerun-if-changed=build.rs");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let icon = manifest.join("assets").join("radrust.ico");
    if !icon.is_file() {
        println!("cargo:warning=assets/radrust.ico is missing; GUI will use the runtime icon only");
        return;
    }
    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let rc = out.join("radrust_icon.rc");
    let obj = out.join("radrust_icon.o");
    let icon_path = icon.to_string_lossy().replace('\\', "/");
    if let Err(err) = fs::write(&rc, format!("1 ICON \"{icon_path}\"\n")) {
        println!("cargo:warning=could not write icon resource script: {err}");
        return;
    }
    match Command::new("windres")
        .arg("--input")
        .arg(&rc)
        .arg("--output")
        .arg(&obj)
        .arg("--target")
        .arg("pe-x86-64")
        .status()
    {
        Ok(status) if status.success() => {
            println!("cargo:rustc-link-arg-bin=radrust={}", obj.display());
        }
        Ok(status) => {
            println!("cargo:warning=windres exited with {status}; GUI exe resource skipped")
        }
        Err(err) => println!("cargo:warning=windres unavailable ({err}); GUI exe resource skipped"),
    }
}
