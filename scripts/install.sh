#!/usr/bin/env bash
# Universal Linux installer for OpenTuya (daemon, CLI, probe, tray, and GTK4 desktop app).
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REQUIRED_RUST="1.95.0"

MODE="user"
PREFIX="${HOME}/.local"
WITH_GTK=1
GUI_ONLY=0
SKIP_DEPS=0
INSTALL_RUSTUP=0
PREFIX_EXPLICIT=0

usage() {
  cat <<'EOF'
usage: ./scripts/install.sh [options]

Installs system build/GUI dependencies (auto-detected across Linux distros),
builds OpenTuya in release mode (including tuya-desktop with GTK4/Libadwaita),
and installs binaries, desktop entry, icon, systemd user units, and completions.

options:
  --system           Install system-wide under /usr (uses sudo if not root)
  --prefix DIR       Custom install prefix (default: ~/.local, or /usr with --system)
  --gui-only         Build and install only the GTK4 desktop GUI (tuya-desktop, launcher, icon)
  --no-gtk           Build tuya-desktop without GTK4/Libadwaita dependencies
  --skip-deps        Skip distro package installation
  --install-rustup   Automatically run the official rustup installer if rustup is missing
  -h, --help         Show this help message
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
    --no-gtk) WITH_GTK=0 ;;
    --skip-deps) SKIP_DEPS=1 ;;
    --install-rustup) INSTALL_RUSTUP=1 ;;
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

if [[ $GUI_ONLY -eq 1 && $WITH_GTK -eq 0 ]]; then
  echo "error: --gui-only cannot be combined with --no-gtk" >&2
  exit 2
fi

run_priv() {
  if [[ "$(id -u)" -eq 0 ]]; then
    "$@"
  elif command -v sudo >/dev/null 2>&1; then
    sudo "$@"
  else
    echo "error: root privileges required for: $*" >&2
    echo "       install sudo or re-run as root" >&2
    exit 1
  fi
}

install_distro_deps() {
  if command -v pacman >/dev/null 2>&1; then
    local pkgs=(base-devel git pkgconf curl)
    [[ $WITH_GTK -eq 1 ]] && pkgs+=(gtk4 libadwaita)
    [[ $WITH_GTK -eq 1 && $GUI_ONLY -eq 0 ]] && pkgs+=(libsecret)
    echo "==> Installing Arch packages: ${pkgs[*]}"
    run_priv pacman -S --needed --noconfirm "${pkgs[@]}"
  elif command -v apt-get >/dev/null 2>&1; then
    local pkgs=(build-essential git pkg-config curl)
    [[ $WITH_GTK -eq 1 ]] && pkgs+=(libgtk-4-dev libadwaita-1-dev)
    [[ $WITH_GTK -eq 1 && $GUI_ONLY -eq 0 ]] && pkgs+=(libsecret-1-0)
    echo "==> Installing Debian/Ubuntu packages: ${pkgs[*]}"
    run_priv apt-get update
    run_priv apt-get install -y "${pkgs[@]}"
  elif command -v dnf >/dev/null 2>&1; then
    local pkgs=(gcc gcc-c++ make git pkgconf-pkg-config curl)
    [[ $WITH_GTK -eq 1 ]] && pkgs+=(gtk4-devel libadwaita-devel)
    [[ $WITH_GTK -eq 1 && $GUI_ONLY -eq 0 ]] && pkgs+=(libsecret)
    echo "==> Installing Fedora/RHEL packages: ${pkgs[*]}"
    run_priv dnf install -y "${pkgs[@]}"
  elif command -v zypper >/dev/null 2>&1; then
    local pkgs=(gcc gcc-c++ make git pkg-config curl)
    [[ $WITH_GTK -eq 1 ]] && pkgs+=(gtk4-devel libadwaita-devel)
    [[ $WITH_GTK -eq 1 && $GUI_ONLY -eq 0 ]] && pkgs+=(libsecret-1-0)
    echo "==> Installing openSUSE packages: ${pkgs[*]}"
    run_priv zypper install -y "${pkgs[@]}"
  elif command -v apk >/dev/null 2>&1; then
    local pkgs=(build-base git pkgconf curl)
    [[ $WITH_GTK -eq 1 ]] && pkgs+=(gtk4.0-dev libadwaita-dev)
    [[ $WITH_GTK -eq 1 && $GUI_ONLY -eq 0 ]] && pkgs+=(libsecret)
    echo "==> Installing Alpine packages: ${pkgs[*]}"
    echo "    note: glibc Linux targets are primary; musl builds are best-effort"
    run_priv apk add "${pkgs[@]}"
  elif command -v xbps-install >/dev/null 2>&1; then
    local pkgs=(base-devel git pkg-config curl)
    [[ $WITH_GTK -eq 1 ]] && pkgs+=(gtk4-devel libadwaita-devel)
    [[ $WITH_GTK -eq 1 && $GUI_ONLY -eq 0 ]] && pkgs+=(libsecret)
    echo "==> Installing Void Linux packages: ${pkgs[*]}"
    run_priv xbps-install -Sy "${pkgs[@]}"
  else
    echo "warning: no supported package manager detected (pacman/apt/dnf/zypper/apk/xbps)." >&2
    echo "         Install a C compiler, git, pkg-config, and (for GUI) GTK4 + Libadwaita dev packages manually," >&2
    echo "         then re-run with --skip-deps." >&2
    exit 1
  fi
}

ensure_rust() {
  if ! command -v rustup >/dev/null 2>&1; then
    if [[ $INSTALL_RUSTUP -eq 1 ]]; then
      echo "==> Installing rustup"
      curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain "${REQUIRED_RUST}" --profile minimal
      # shellcheck disable=SC1091
      [[ -f "${HOME}/.cargo/env" ]] && source "${HOME}/.cargo/env"
    elif [[ -t 0 ]]; then
      read -r -p "rustup is missing. Download and install from https://sh.rustup.rs? [y/N] " reply
      if [[ "$reply" =~ ^[Yy]$ ]]; then
        curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain "${REQUIRED_RUST}" --profile minimal
        # shellcheck disable=SC1091
        [[ -f "${HOME}/.cargo/env" ]] && source "${HOME}/.cargo/env"
      else
        echo "error: rustup is required (or re-run with --install-rustup)" >&2
        exit 1
      fi
    else
      echo "error: rustup is not installed." >&2
      echo "       Install via your distro or re-run with --install-rustup." >&2
      exit 1
    fi
  fi

  if rustup run "${REQUIRED_RUST}" cargo --version >/dev/null 2>&1; then
    return
  fi
  echo "==> Ensuring Rust ${REQUIRED_RUST} toolchain"
  rustup toolchain install "${REQUIRED_RUST}" --component rustfmt,clippy --profile minimal
}

install_file() {
  local mode="$1" src="$2" dst="$3"
  if [[ "$MODE" == "system" ]]; then
    run_priv install -Dm"${mode}" "$src" "$dst"
  else
    install -Dm"${mode}" "$src" "$dst"
  fi
}

install_rewritten() {
  local src="$1" dst="$2" tmp line
  tmp="$(mktemp)"
  while IFS= read -r line; do
    case "$line" in
      ExecStart=/usr/bin/*|Exec=/usr/bin/*)
        printf '%s="%s/%s"\n' "${line%%=*}" "$BIN_DIR" "${line##*/}" ;;
      *)
        printf '%s\n' "${line//%D/"$data_root"}" ;;
    esac
  done < "$src" > "$tmp"
  install_file 644 "$tmp" "$dst"
  rm -f "$tmp"
}

source "$REPO_ROOT/scripts/install-layout.sh"

# User-unit %D expands to XDG_DATA_HOME on systemd 256 and later.
data_root='%D'
if command -v systemctl >/dev/null 2>&1; then
  read -r _ version _ < <(systemctl --version)
  if [[ $version =~ ^[0-9]+$ && $version -lt 256 ]]; then
    data_root='%h/.local/share'
    if [[ "$MODE" == user && -n "${XDG_DATA_HOME:-}" ]]; then
      data_root="$XDG_DATA_HOME"
    fi
  fi
fi

if [[ $SKIP_DEPS -eq 0 ]]; then
  install_distro_deps
fi
ensure_rust

cd "$REPO_ROOT"
target_dir="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"
release_dir="$target_dir/release"

if [[ $GUI_ONLY -eq 1 ]]; then
  echo "==> Building tuya-desktop release binary with GTK4/Libadwaita"
  cargo +"${REQUIRED_RUST}" build --locked -p tuya-desktop --release --features gtk --target-dir "$target_dir"

  echo "==> Installing desktop GUI to ${BIN_DIR}"
  install_file 755 "${release_dir}/tuya-desktop" "${BIN_DIR}/tuya-desktop"
  install_rewritten "${REPO_ROOT}/packaging/desktop/dev.opentuya.Desktop.desktop" "$LAUNCHER"
  install_file 644 "${REPO_ROOT}/packaging/desktop/dev.opentuya.Desktop.svg" "$ICON"
else
  features="tuyad/sharing,tuyad/cloud"
  if [[ $WITH_GTK -eq 1 ]]; then
    features+=",tuya-desktop/gtk"
  fi
  echo "==> Building release binaries with $features"
  cargo +"${REQUIRED_RUST}" build --locked --workspace --release --features "$features" --target-dir "$target_dir"
  "$release_dir/tuyad" --check

  echo "==> Installing binaries to ${BIN_DIR}"
  for bin in tuyad tuyactl tuya-tray tuya-desktop tuya-probe; do
    install_file 755 "${release_dir}/${bin}" "${BIN_DIR}/${bin}"
  done

  install_rewritten "${REPO_ROOT}/packaging/systemd/tuyad.service" "${UNIT_DIR}/tuyad.service"
  install_rewritten "${REPO_ROOT}/packaging/systemd/tuya-tray.service" "${UNIT_DIR}/tuya-tray.service"
  if [[ $WITH_GTK -eq 1 ]]; then
    install_rewritten "${REPO_ROOT}/packaging/desktop/dev.opentuya.Desktop.desktop" "$LAUNCHER"
    install_file 644 "${REPO_ROOT}/packaging/desktop/dev.opentuya.Desktop.svg" "$ICON"
  elif targets_prefix "$LAUNCHER" Exec tuya-desktop; then
    # Remove a previous GTK launcher when switching this installation to headless.
    if [[ "$MODE" == system ]]; then
      run_priv rm -f -- "$LAUNCHER" "$ICON"
    else
      rm -f -- "$LAUNCHER" "$ICON"
    fi
  fi
  install_file 644 "${REPO_ROOT}/packaging/completions/tuyactl.bash" "${COMP_DIR}/tuyactl"
fi

if command -v update-desktop-database >/dev/null 2>&1; then
  if [[ "$MODE" == "system" ]]; then
    run_priv update-desktop-database "$APP_DIR" >/dev/null 2>&1 || true
  else
    update-desktop-database "$APP_DIR" >/dev/null 2>&1 || true
  fi
fi

if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  local_icon_root="$(dirname "$(dirname "$ICON_DIR")")"
  if [[ "$MODE" == "system" ]]; then
    run_priv gtk-update-icon-cache -f -t "$local_icon_root" >/dev/null 2>&1 || true
  else
    gtk-update-icon-cache -f -t "$local_icon_root" >/dev/null 2>&1 || true
  fi
fi

echo ""
if [[ $GUI_ONLY -eq 1 ]]; then
  echo "OpenTuya desktop GUI installed to ${PREFIX}."
  if [[ ":$PATH:" != *":${BIN_DIR}:"* ]]; then
    echo "note: add ${BIN_DIR} to your PATH to run tuya-desktop directly."
  fi
  echo "tuya-desktop connects to tuyad over its Unix socket (pass --socket PATH if custom)."
  echo "Next step:"
  printf '  %q/tuya-desktop\n' "$BIN_DIR"
else
  echo "OpenTuya installed to ${PREFIX} (GTK desktop: $([[ $WITH_GTK -eq 1 ]] && echo enabled || echo disabled))."
  if [[ ":$PATH:" != *":${BIN_DIR}:"* ]]; then
    echo "note: add ${BIN_DIR} to your PATH to run tuyad, tuyactl, and tuya-desktop directly."
  fi
  echo "Next steps:"
  echo "  systemctl --user daemon-reload"
  echo "  systemctl --user enable tuyad.service"
  echo "  systemctl --user restart tuyad.service"
  if [[ $WITH_GTK -eq 1 ]]; then
    printf '  %q/tuya-desktop\n' "$BIN_DIR"
  fi
fi
