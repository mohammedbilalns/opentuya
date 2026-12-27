# Shared by install.sh and uninstall.sh after parsing --system and --prefix.
# User services and launchers live in XDG directories even for custom prefixes.
if [[ "$PREFIX" != /* || -z "${PREFIX//\//}" || "$PREFIX" == *[$'\n\r"\\%$\x60']* ]]; then
  echo 'error: use an absolute installation directory without launcher escape characters' >&2
  exit 2
fi
PREFIX="${PREFIX%/}"
BIN_DIR="${PREFIX}/bin"
if [[ "$MODE" == "system" ]]; then
  UNIT_DIR="${PREFIX}/lib/systemd/user"
  SHARE_DIR="${PREFIX}/share"
else
  UNIT_DIR="${XDG_CONFIG_HOME:-${HOME}/.config}/systemd/user"
  SHARE_DIR="${XDG_DATA_HOME:-${HOME}/.local/share}"
fi
APP_DIR="${SHARE_DIR}/applications"
ICON_DIR="${SHARE_DIR}/icons/hicolor/scalable/apps"
COMP_DIR="${SHARE_DIR}/bash-completion/completions"
LAUNCHER="${APP_DIR}/dev.opentuya.Desktop.desktop"
ICON="${ICON_DIR}/dev.opentuya.Desktop.svg"

# Accept both the original unquoted paths and the quoted paths used for spaces.
targets_prefix() {
  local file="$1" field="$2" binary="$3" line
  [[ -f "$file" ]] || return 1
  while IFS= read -r line; do
    if [[ "$field" == ExecStart && "$line" == 'ExecStart=%h/'* ]]; then
      line="ExecStart=$HOME/${line#ExecStart=%h/}"
    fi
    if [[ "$line" == "$field=$BIN_DIR/$binary" || "$line" == "$field=\"$BIN_DIR/$binary\"" ]]; then
      return 0
    fi
  done < "$file"
  return 1
}
