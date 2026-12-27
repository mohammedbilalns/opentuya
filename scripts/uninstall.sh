#!/usr/bin/env bash
# Universal Linux uninstaller for OpenTuya. Preserves household data and keyring entries.
set -euo pipefail

MODE="user"
PREFIX="${HOME}/.local"
GUI_ONLY=0
PREFIX_EXPLICIT=0

usage() {
  cat <<'EOF'
usage: ./scripts/uninstall.sh [options]

Removes installed OpenTuya binaries, desktop entry, icon, systemd user units,
and bash completion. Preserves ~/.local/share/tuyad, ~/.config/tuyad, and OS
keyring entries.

options:
  --system       Uninstall system-wide files under /usr (uses sudo if not root)
  --prefix DIR   Custom install prefix (default: ~/.local, or /usr with --system)
  --gui-only     Remove only the GTK4 desktop GUI (tuya-desktop, launcher, icon)
  -h, --help     Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --system)
      MODE="system"
      [[ $PREFIX_EXPLICIT -eq 0 ]] && PREFIX="/usr"
      ;;
    --prefix)
      [[ $# -ge 2 ]] || { echo "error: --prefix requires a directory" >&2; exit 2; }
      PREFIX="$2"
      PREFIX_EXPLICIT=1
      shift
      ;;
    --gui-only) GUI_ONLY=1 ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "error: unknown option '$1'" >&2
      usage >&2
      exit 2
      ;;
  esac
  shift
done

run_rm() {
  if [[ "$MODE" == "system" && "$(id -u)" -ne 0 ]]; then
    sudo rm -f "$@"
  else
    rm -f "$@"
  fi
}

source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/install-layout.sh"

if [[ $GUI_ONLY -eq 1 ]]; then
  echo "==> Removing OpenTuya desktop GUI from ${PREFIX}"
  if targets_prefix "$LAUNCHER" Exec tuya-desktop; then
    run_rm "$LAUNCHER" "$ICON"
  fi
  run_rm "$BIN_DIR/tuya-desktop"
  echo "Done. Daemon, CLI, household data, and OS keyring credentials were preserved."
  exit 0
fi

echo "==> Removing OpenTuya files from ${PREFIX}"
reload=0
for binary in tuya-tray tuyad; do
  unit="$binary.service"
  file="$UNIT_DIR/$unit"
  if ! targets_prefix "$file" ExecStart "$binary"; then
    continue
  fi

  # Stop only the selected installation, and only in the caller's own session.
  if command -v systemctl >/dev/null 2>&1 &&
     [[ -n "${XDG_RUNTIME_DIR:-}" ]] &&
     [[ "$(systemctl --user show "$unit" -p FragmentPath --value 2>/dev/null)" == "$file" ]]; then
    systemctl --user disable --now "$unit"
    reload=1
  fi
  run_rm "$file"
done

if targets_prefix "$LAUNCHER" Exec tuya-desktop; then
  run_rm "$LAUNCHER" "$ICON"
fi
# Another custom user install may now own the shared XDG completion.
if [[ ! -e "$UNIT_DIR/tuyad.service" ]]; then
  run_rm "$COMP_DIR/tuyactl"
fi
run_rm "$BIN_DIR/tuyad" "$BIN_DIR/tuyactl" "$BIN_DIR/tuya-tray" "$BIN_DIR/tuya-desktop" "$BIN_DIR/tuya-probe"
if [[ $reload -eq 1 ]]; then
  systemctl --user daemon-reload
fi

echo "Done. Household data was preserved:"
echo "  ${XDG_DATA_HOME:-${HOME}/.local/share}/tuyad"
echo "  ${XDG_CONFIG_HOME:-${HOME}/.config}/tuyad"
echo "  OS keyring credentials (Secret Service)"
