#!/usr/bin/env bash
set -euo pipefail

# Builds Exo Switch backend + native Tauri desktop window on Linux and installs in place.
# Required system libraries (Ubuntu/Debian):
#   sudo apt-get install -y libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev pkg-config

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
cd "$SCRIPT_DIR"

echo "Stopping any running Exo Switch process..."
pkill -TERM -x exo-switch-ui 2>/dev/null || true
pkill -TERM -x exo-switch 2>/dev/null || true
for _ in 1 2 3 4 5 6 7 8 9 10; do
  if ! pgrep -x exo-switch >/dev/null 2>&1 && ! pgrep -x exo-switch-ui >/dev/null 2>&1; then
    break
  fi
  sleep 0.2
done
pkill -KILL -x exo-switch-ui 2>/dev/null || true
pkill -KILL -x exo-switch 2>/dev/null || true

echo "Building Exo Switch backend (Rust Release - LTO Optimized)..."
cargo build --release --locked

echo "Building Exo Switch desktop window (Tauri WebKitGTK Release)..."
cargo build --release --locked --manifest-path src-tauri/Cargo.toml --target-dir src-tauri/target

echo "Installing in place..."
bash "$SCRIPT_DIR/install-linux.sh" "$@"
