#!/usr/bin/env bash
# Universal Linux uninstaller for OpenTuya. Preserves household data and keyring entries.
set -euo pipefail

MODE="user"
PREFIX="${HOME}/.local"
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

BIN_DIR="${PREFIX}/bin"
if [[ "$MODE" == "system" ]]; then
  UNIT_DIR="${PREFIX}/lib/systemd/user"
  APP_DIR="${PREFIX}/share/applications"
  ICON_DIR="${PREFIX}/share/icons/hicolor/scalable/apps"
  COMP_DIR="${PREFIX}/share/bash-completion/completions"
else
  UNIT_DIR="${XDG_CONFIG_HOME:-${HOME}/.config}/systemd/user"
  APP_DIR="${XDG_DATA_HOME:-${HOME}/.local/share}/applications"
  ICON_DIR="${XDG_DATA_HOME:-${HOME}/.local/share}/icons/hicolor/scalable/apps"
  COMP_DIR="${XDG_DATA_HOME:-${HOME}/.local/share}/bash-completion/completions"
fi

echo "==> Removing OpenTuya files from ${PREFIX}"
run_rm \
  "${BIN_DIR}/tuyad" \
  "${BIN_DIR}/tuyactl" \
  "${BIN_DIR}/tuya-tray" \
  "${BIN_DIR}/tuya-desktop" \
  "${BIN_DIR}/tuya-probe" \
  "${UNIT_DIR}/tuyad.service" \
  "${UNIT_DIR}/tuya-tray.service" \
  "${APP_DIR}/dev.opentuya.Desktop.desktop" \
  "${ICON_DIR}/dev.opentuya.Desktop.svg" \
  "${COMP_DIR}/tuyactl"

echo "Done. Household data was preserved:"
echo "  ${XDG_DATA_HOME:-${HOME}/.local/share}/tuyad"
echo "  ${XDG_CONFIG_HOME:-${HOME}/.config}/tuyad"
echo "  OS keyring credentials (Secret Service)"
