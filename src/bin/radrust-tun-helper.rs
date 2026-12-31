//! Privileged Unix TUN helper. On Linux this binary is installed root-owned
//! with file capability `cap_net_admin+ep`; the GUI spawns one short-lived
//! instance per VPN session and receives the configured TUN descriptor via
//! SCM_RIGHTS. On macOS the same protocol is used by the LaunchDaemon helper.

fn main() {
    #[cfg(all(unix, feature = "client"))]
    {
        std::process::exit(radrust::tun::run_tun_helper());
    }
    #[cfg(not(all(unix, feature = "client")))]
    {
        eprintln!("radrust-tun-helper доступен только на Unix");
        std::process::exit(2);
    }
}
