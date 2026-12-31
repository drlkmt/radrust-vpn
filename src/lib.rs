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
#[cfg(all(windows, feature = "gui"))]
pub mod updater;
pub mod util;

// Desktop client: Wintun, native egui GUI, local web dashboard and the CLI
// client binary. Kept behind explicit Cargo features so the hub build stays
// free of GUI/client-only dependencies.
#[cfg(all(windows, feature = "client"))]
pub mod client;
#[cfg(all(windows, feature = "gui"))]
pub mod gui_backend;
#[cfg(all(windows, feature = "client"))]
pub mod state;
#[cfg(all(windows, feature = "client"))]
pub mod tun;
#[cfg(all(windows, feature = "client"))]
pub mod web;
#[cfg(all(windows, feature = "client"))]
pub mod wintun_embedded;
