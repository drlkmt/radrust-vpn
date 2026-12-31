#!/usr/bin/env bash
# Native Linux/WSL developer tasks for the portable hub crate.
# Usage: bash scripts/dev.sh <task>   (from Windows: .\scripts\dev.ps1 linux <task>)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
if [[ -f "$HOME/.cargo/env" ]]; then
  # shellcheck disable=SC1091
  source "$HOME/.cargo/env"
fi
export PATH="$HOME/.cargo/bin:$PATH"
export CARGO_TARGET_DIR="${RADRUST_LINUX_TARGET_DIR:-$ROOT/target-wsl}"
export CARGO_TERM_COLOR="${CARGO_TERM_COLOR:-always}"
cd "$ROOT"

TASK="${1:-help}"
if (( $# > 0 )); then shift; fi

section() { printf '\n==> %s\n' "$*"; }
cargo_run() {
  printf '[cargo-linux] %s\n' "$*"
  cargo "$@"
}
have() { command -v "$1" >/dev/null 2>&1; }

show_help() {
  cat <<'EOF'
RadRust Linux/WSL developer tasks

  bash scripts/dev.sh doctor         Check Linux Rust, musl, GCC and GDB
  bash scripts/dev.sh fmt            Format Rust sources
  bash scripts/dev.sh design-check   Verify approved Penpot design bundle and UI lock
  bash scripts/dev.sh fmt-check      Verify formatting
  bash scripts/dev.sh check          Type-check portable lib, hub, integration tests, Linux example
  bash scripts/dev.sh lint           Clippy on portable targets, warnings denied
  bash scripts/dev.sh test           cargo test portable lib/hub unit tests
  bash scripts/dev.sh client-check   Type-check headless Linux client/CLI
  bash scripts/dev.sh client-lint    Clippy on Linux client/CLI
  bash scripts/dev.sh client-test    Linux client/CLI + hub integration tests
  bash scripts/dev.sh verify         fmt-check + lint + test
  bash scripts/dev.sh build          Release hub (gnu host, target-wsl/release/radrust-hub)
  bash scripts/dev.sh build-static   Static musl release hub
  bash scripts/dev.sh doc            Offline API documentation
  bash scripts/dev.sh coverage       LLVM line coverage of portable lib tests

Linux artifacts are kept in target-wsl/ so Windows and WSL never share build
state. The WSL environment is provisioned per-user under ~/.cargo and ~/.rustup.
EOF
}

design_check() {
  section 'Design bundle verification'
  local py=''
  if have python3; then py='python3'; elif have python; then py='python'; fi
  if [[ -z "$py" ]]; then
    echo 'Python 3 was not found. Install python3 or run scripts/design/verify_design.py with any Python 3 interpreter.' >&2
    return 1
  fi
  "$py" scripts/design/verify_design.py
}

doctor() {
  section "RadRust Linux/WSL environment doctor"
  echo "  root      : $ROOT"
  echo "  target dir: $CARGO_TARGET_DIR"
  uname -srm
  local failed=0
  for tool in rustc cargo rustfmt cargo-clippy rust-analyzer rustup gcc musl-gcc gdb git; do
    if have "$tool"; then
      printf '  [ OK ] %-14s %s\n' "$tool" "$(command -v "$tool")"
    elif [[ "$tool" == "rust-analyzer" || "$tool" == "gdb" ]]; then
      printf '  [ -- ] %-14s optional, not installed\n' "$tool"
    else
      printf '  [MISS] %-14s required\n' "$tool"
      failed=1
    fi
  done
  echo
  rustc --version
  cargo --version
  cargo clippy --version
  rustfmt --version
  gcc --version | head -n 1
  musl-gcc --version | head -n 1
  printf 'Installed Rust targets:\n'
  rustup target list --installed | sed 's/^/  /'
  if (( failed != 0 )); then
    echo 'Required Linux tools are missing.' >&2
    exit 1
  fi
  echo 'Linux environment looks healthy.'
}

describe_hub() {
  local bin="$1"
  if [[ -f "$bin" ]]; then
    section "Artifact"
    ls -lh "$bin"
    sha256sum "$bin"
    if have file; then file "$bin"; fi
    if have ldd; then ldd "$bin" 2>&1 || true; fi
  else
    echo "Expected artifact not found: $bin" >&2
    exit 1
  fi
}

case "$TASK" in
  help|-h|--help) show_help ;;
  doctor) doctor ;;
  fmt) cargo_run fmt --all ;;
  fmt-check) cargo_run fmt --all -- --check ;;
  check) cargo_run check --locked --no-default-features --features hub --lib --bin radrust-hub --example linux-tun-peer ;;
  lint) cargo_run clippy --locked --no-default-features --features hub --lib --bin radrust-hub --examples -- -D warnings ;;
  test) cargo_run test --locked --no-default-features --features hub --lib --bin radrust-hub "$@" ;;
  client-check) cargo_run check --locked --no-default-features --features client,tun-helper --lib --bin radrust-cli --bin radrust-tun-helper ;;
  client-lint) cargo_run clippy --locked --no-default-features --features client,tun-helper --lib --bin radrust-cli --bin radrust-tun-helper -- -D warnings ;;
  client-test) cargo_run test --locked --no-default-features --features client,tun-helper --lib --bin radrust-cli --bin radrust-tun-helper --test hub_integration "$@" ;;
  design-check) design_check ;;
  verify)
    design_check
    cargo_run fmt --all -- --check
    cargo_run clippy --locked --no-default-features --features hub --lib --bin radrust-hub --examples -- -D warnings
    cargo_run test --locked --no-default-features --features hub --lib --bin radrust-hub
    ;;
  build)
    cargo_run build --release --locked --no-default-features --features hub --bin radrust-hub
    describe_hub "$CARGO_TARGET_DIR/release/radrust-hub"
    ;;
  build-static)
    section 'Cross-compiling static Linux hub (x86_64-unknown-linux-musl)'
    CC_x86_64_unknown_linux_musl="${CC_x86_64_unknown_linux_musl:-musl-gcc}" \
      cargo_run build --release --locked --no-default-features --features hub --target x86_64-unknown-linux-musl --bin radrust-hub
    describe_hub "$CARGO_TARGET_DIR/x86_64-unknown-linux-musl/release/radrust-hub"
    ;;
  doc) cargo_run doc --locked --no-default-features --features hub --no-deps --document-private-items --lib --bin radrust-hub ;;
  coverage) cargo_run llvm-cov --locked --no-default-features --features hub --lib --summary-only ;;
  *) echo "Unknown Linux task: $TASK" >&2; show_help >&2; exit 2 ;;
esac
