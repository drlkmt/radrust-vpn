// Shared transport/server core. These modules are portable and are all that
// radrust-hub.exe / radrust-hub (Linux) link against.
pub mod diagnostics;
pub mod health;
pub mod invite;
pub mod ports;
pub mod protocol;
pub mod server;
pub mod storage;
pub mod tls;
pub mod topology;
#[cfg(windows)]
pub mod updater;
pub mod util;

// Windows desktop client: Wintun, native egui GUI, local web dashboard and
// the CLI client binary. Not part of the Linux hub build.
#[cfg(windows)]
pub mod client;
#[cfg(windows)]
pub mod gui_backend;
#[cfg(windows)]
pub mod state;
#[cfg(windows)]
pub mod tun;
#[cfg(windows)]
pub mod web;
#[cfg(windows)]
pub mod wintun_embedded;
