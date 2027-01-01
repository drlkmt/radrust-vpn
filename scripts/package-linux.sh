#!/usr/bin/env bash
# Build the Linux x86_64 desktop package from the current checkout.
# Usage: bash scripts/package-linux.sh   (from radrust-vpn root or via WSL)
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
if [[ -f "$HOME/.cargo/env" ]]; then source "$HOME/.cargo/env"; fi
export PATH="$HOME/.cargo/bin:$PATH"
VERSION="${VERSION:-$(grep -m1 '^version = ' Cargo.toml | cut -d '"' -f2)}"
ARCH="${ARCH:-amd64}"
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
if [[ "$TARGET_DIR" != /* ]]; then TARGET_DIR="$ROOT/$TARGET_DIR"; fi
OUT="$TARGET_DIR/linux-package"
PKG="radrust-vpn_${VERSION}_${ARCH}"
WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT
STAGE="$WORK_DIR/$PKG"
mkdir -p "$STAGE" "$OUT"
rm -f "$OUT/$PKG.deb" "$OUT/$PKG.deb.sha256"

cargo build --release --locked --no-default-features --features gui,tun-helper --bin radrust --bin radrust-cli --bin radrust-tun-helper
install -Dm0755 "$TARGET_DIR/release/radrust" "$STAGE/usr/bin/radrust"
install -Dm0755 "$TARGET_DIR/release/radrust-cli" "$STAGE/usr/bin/radrust-cli"
install -Dm0755 "$TARGET_DIR/release/radrust-tun-helper" "$STAGE/usr/libexec/radrust-vpn/radrust-tun-helper"
install -Dm0644 "$ROOT/packaging/linux/radrust.desktop" "$STAGE/usr/share/applications/radrust.desktop"
install -Dm0644 "$ROOT/assets/radrust-icon.png" "$STAGE/usr/share/icons/hicolor/1024x1024/apps/radrust.png"
install -Dm0644 "$ROOT/LICENSE" "$STAGE/usr/share/doc/radrust-vpn/copyright"

mkdir -p "$STAGE/DEBIAN"
cat >"$STAGE/DEBIAN/control" <<EOF
Package: radrust-vpn
Version: $VERSION
Section: net
Priority: optional
Architecture: $ARCH
Maintainer: RadRust Maintainer <dev@radrust.local>
Depends: libc6, libgcc-s1, libcap2-bin, libx11-6, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libgl1, libegl1
Description: Self-hosted encrypted virtual LAN client
 RadRust VPN is a self-hosted encrypted virtual LAN built on QUIC/TLS 1.3.
 The Debian package installs the GUI, CLI and the narrow radrust-tun-helper
 with the file capability cap_net_admin so the GUI does not need to run as root.
EOF
install -m0755 "$ROOT/packaging/linux/postinst" "$STAGE/DEBIAN/postinst"
(cd "$STAGE" && find usr -type f -print0 | sort -z | xargs -0 md5sum) >"$STAGE/DEBIAN/md5sums"
chmod 0644 "$STAGE/DEBIAN/md5sums"

dpkg-deb --root-owner-group -Zxz --build "$STAGE" "$OUT/$PKG.deb"
(cd "$OUT" && sha256sum "$PKG.deb" | tee "$PKG.deb.sha256")
echo "Package: $OUT/$PKG.deb"
