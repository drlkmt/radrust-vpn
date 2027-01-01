RadRust VPN — Linux x64 bundle

Files:
  radrust              GUI client
  radrust-cli          headless CLI client / status tool
  radrust-tun-helper   narrow privileged TUN helper (installed with cap_net_admin)
  radrust.desktop      desktop entry

Run the GUI without root by installing the helper once (prefer the .deb package):

  sudo install -Dm0755 radrust-tun-helper /usr/libexec/radrust-vpn/radrust-tun-helper
  sudo chown root:root /usr/libexec/radrust-vpn/radrust-tun-helper
  sudo chmod 0755 /usr/libexec/radrust-vpn/radrust-tun-helper
  sudo setcap cap_net_admin+ep /usr/libexec/radrust-vpn/radrust-tun-helper
  ./radrust

The helper only creates the RadRust TUN interface (10.66.0.0/16, MTU <= 2000) and passes its file descriptor to the unprivileged client over a private Unix socket. Without the helper, run `radrust-cli up --no-tun` for roster/RTT/diagnostics only.

Profiles/settings live under $XDG_DATA_HOME/radrust-vpn/gui (default ~/.local/share/radrust-vpn/gui); override with RADRUST_GUI_DATA.
