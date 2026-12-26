#!/bin/sh
# Install the prebuilt static Linux x64 hub on a systemd distribution.
# Run from the radrust-vpn directory as root:  sudo sh deploy/install-linux-hub.sh
set -eu

BIN_SRC="$(dirname "$0")/../bin/linux-x64/radrust-hub"
UNIT_SRC="$(dirname "$0")/radrust-hub.service"

if [ "$(id -u)" -ne 0 ]; then
    echo "Run as root: sudo sh deploy/install-linux-hub.sh" >&2
    exit 1
fi
if [ ! -f "$BIN_SRC" ]; then
    echo "Linux binary not found: $BIN_SRC" >&2
    exit 1
fi

id radrust >/dev/null 2>&1 || useradd --system --home-dir /var/lib/radrust-hub --shell /usr/sbin/nologin radrust
install -d -o radrust -g radrust -m 0700 /var/lib/radrust-hub
install -d -m 0755 /opt/radrust
install -o root -g root -m 0755 "$BIN_SRC" /opt/radrust/radrust-hub
install -o root -g root -m 0644 "$UNIT_SRC" /etc/systemd/system/radrust-hub.service
systemctl daemon-reload
echo "Installed /opt/radrust/radrust-hub."
echo "Edit /etc/systemd/system/radrust-hub.service (endpoint/port/name), then:"
echo "  systemctl enable --now radrust-hub"
echo "  journalctl -u radrust-hub -f"
echo "Allow the UDP port in your firewall (example: ufw allow 42801/udp)."
