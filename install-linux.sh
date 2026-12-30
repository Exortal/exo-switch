#!/usr/bin/env bash
set -euo pipefail

# Installs Exo Switch (backend + optional Tauri desktop window) into ~/.local/lib/exo-switch,
# symlinks `exo-switch` into ~/.local/bin, installs the application icon & .desktop launcher,
# and optionally enables XDG autostart (--autostart).

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
INSTALL_DIR="${EXO_INSTALL_DIR:-$HOME/.local/lib/exo-switch}"
BIN_DIR="${XDG_BIN_HOME:-$HOME/.local/bin}"
DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"
CONFIG_HOME="${XDG_CONFIG_HOME:-$HOME/.config}"
APP_DIR="$DATA_HOME/applications"
ICON_DIR="$DATA_HOME/icons/hicolor/512x512/apps"
AUTOSTART_DIR="$CONFIG_HOME/autostart"
ENABLE_AUTOSTART=0
NO_LAUNCH=0

for arg in "$@"; do
  case "$arg" in
    --autostart) ENABLE_AUTOSTART=1 ;;
    --no-launch) NO_LAUNCH=1 ;;
    -h|--help)
      echo "Usage: $0 [--autostart] [--no-launch]"
      exit 0
      ;;
  esac
done

escape_desktop_exec() {
  local s="$1"
  s="${s//\\/\\\\\\\\}"
  s="${s//\"/\\\\\"}"
  s="${s//\$/\\\\\$}"
  s="${s//\`/\\\\\`}"
  s="${s//%/%%}"
  printf '%s' "$s"
}

TARGET_DIR="${CARGO_TARGET_DIR:-$SCRIPT_DIR/target}"
SRC_BACKEND=""
for cand in "$SCRIPT_DIR/exo-switch" "$TARGET_DIR/release/exo-switch" "$SCRIPT_DIR/target/release/exo-switch"; do
  if [ -f "$cand" ]; then
    SRC_BACKEND="$cand"
    break
  fi
done
if [ -z "$SRC_BACKEND" ]; then
  echo "Error: exo-switch binary not found next to this script or in $TARGET_DIR/release/." >&2
  exit 1
fi

SRC_UI=""
for cand in "$SCRIPT_DIR/exo-switch-ui" "$SCRIPT_DIR/src-tauri/target/release/exo-switch-ui" "$TARGET_DIR/release/exo-switch-ui"; do
  if [ -f "$cand" ]; then
    SRC_UI="$cand"
    break
  fi
done

SRC_ICON=""
for cand in "$SCRIPT_DIR/assets/icon.png" "$SCRIPT_DIR/icon.png"; do
  if [ -f "$cand" ]; then
    SRC_ICON="$cand"
    break
  fi
done

# Do not terminate a different installation or a same-named program.
for exe in "$INSTALL_DIR/exo-switch" "$INSTALL_DIR/exo-switch-ui"; do
  if [[ -f "$exe" && -d /proc ]]; then
    for running in /proc/[0-9]*/exe; do
      if [[ "$running" -ef "$exe" ]]; then
        echo "Quit this installation of Exo Switch and try again." >&2
        exit 1
      fi
    done
  fi
done

mkdir -p "$INSTALL_DIR" "$BIN_DIR" "$APP_DIR" "$ICON_DIR"

install -m 0755 "$SRC_BACKEND" "$INSTALL_DIR/exo-switch"
ln -sf "$INSTALL_DIR/exo-switch" "$BIN_DIR/exo-switch"
for doc in LICENSE THIRD_PARTY_NOTICES.md CHANGELOG.md; do
  if [ -f "$SCRIPT_DIR/$doc" ]; then
    install -m 0644 "$SCRIPT_DIR/$doc" "$INSTALL_DIR/$doc"
  fi
done

if [ -n "$SRC_UI" ]; then
  install -m 0755 "$SRC_UI" "$INSTALL_DIR/exo-switch-ui"
  ln -sf "$INSTALL_DIR/exo-switch-ui" "$BIN_DIR/exo-switch-ui"
fi

if [ -n "$SRC_ICON" ]; then
  mkdir -p "$INSTALL_DIR/assets"
  install -m 0644 "$SRC_ICON" "$INSTALL_DIR/assets/icon.png"
  install -m 0644 "$SRC_ICON" "$ICON_DIR/exo-switch.png"
fi

DESKTOP_EXEC="$INSTALL_DIR/exo-switch"
if [ -n "$SRC_UI" ]; then
  DESKTOP_EXEC="$INSTALL_DIR/exo-switch-ui"
fi
DESKTOP_EXEC_ESC="$(escape_desktop_exec "$DESKTOP_EXEC")"
BACKEND_EXEC_ESC="$(escape_desktop_exec "$INSTALL_DIR/exo-switch")"

cat > "$APP_DIR/exo-switch.desktop" <<EOF
[Desktop Entry]
Type=Application
Version=1.0
Name=Exo Switch
Comment=Unified Local AI Proxy & Provider Switcher
Exec="$DESKTOP_EXEC_ESC"
Icon=exo-switch
Terminal=false
Categories=Development;Utility;Network;
StartupWMClass=exo-switch-ui
EOF

if [ "$ENABLE_AUTOSTART" -eq 1 ]; then
  mkdir -p "$AUTOSTART_DIR"
  cat > "$AUTOSTART_DIR/exo-switch.desktop" <<EOF
[Desktop Entry]
Type=Application
Version=1.0
Name=Exo Switch
Comment=Local AI proxy and provider switcher
Exec="$BACKEND_EXEC_ESC" --background
Icon=exo-switch
Terminal=false
Categories=Development;Utility;
X-GNOME-Autostart-enabled=true
EOF
fi

command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$APP_DIR" >/dev/null 2>&1 || true
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -f -t "$DATA_HOME/icons/hicolor" >/dev/null 2>&1 || true

echo "Installed Exo Switch to $INSTALL_DIR"
echo "CLI symlink: $BIN_DIR/exo-switch"

if [ "$NO_LAUNCH" -eq 0 ] && { [ -n "${DISPLAY:-}" ] || [ -n "${WAYLAND_DISPLAY:-}" ]; }; then
  nohup "$DESKTOP_EXEC" </dev/null >/dev/null 2>&1 &
  echo "Launched Exo Switch."
fi
