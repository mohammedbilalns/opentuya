#!/usr/bin/env bash
# Run from a checkout with the pinned Rust toolchain and GTK build dependencies.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
tmp="$(mktemp -d)"
trap 'rm -rf -- "$tmp"' EXIT
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export HOME="$tmp/home" XDG_CONFIG_HOME="$tmp/config" XDG_DATA_HOME="$tmp/data & settings"
export XDG_CACHE_HOME="$tmp/cache" XDG_RUNTIME_DIR="$tmp/runtime"
unset DBUS_SESSION_BUS_ADDRESS
mkdir -pm 700 "$HOME" "$tmp/tools" "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME/tuyad" "$XDG_DATA_HOME/tuyad"
# Never change a running user's services, even if the host has a session bus.
cat > "$tmp/tools/systemctl" <<'STUB'
#!/usr/bin/env bash
case "$1 $2" in
  "--version ") echo "systemd ${TEST_SYSTEMD_VERSION:-256}" ;;
  "--user show") echo "$XDG_CONFIG_HOME/systemd/user/$3" ;;
  *) echo "$*" >> "$HOME/actions" ;;
esac
STUB
chmod +x "$tmp/tools/systemctl"
export PATH="$tmp/tools:$PATH"

prefix="$tmp/local & custom"
unit="$XDG_CONFIG_HOME/systemd/user/tuyad.service"
launcher="$XDG_DATA_HOME/applications/dev.opentuya.Desktop.desktop"
for file in "$XDG_DATA_HOME/tuyad/tuyad.db"{,.lock,-wal,-shm} "$XDG_CONFIG_HOME/tuyad/settings"; do
  printf 'fixture\n' > "$file"
done
sha256sum "$XDG_DATA_HOME"/tuyad/* "$XDG_CONFIG_HOME"/tuyad/* > "$tmp/before"

./scripts/install.sh --skip-deps --prefix "$prefix"
[[ -x "$prefix/bin/tuyad" && -f "$launcher" && -f "$unit" ]]
[[ "$(cat "$unit")" == *"ExecStart=\"$prefix/bin/tuyad\""* ]]
[[ "$(cat "$unit")" == *'ReadWritePaths="%D/tuyad"'* ]]
./scripts/uninstall.sh --prefix "$tmp/other"
[[ -f "$launcher" && -f "$unit" && ! -e "$HOME/actions" ]]

TEST_SYSTEMD_VERSION=255 ./scripts/install.sh --skip-deps --no-gtk --prefix "$prefix"
[[ ! -e "$launcher" && -x "$prefix/bin/tuya-desktop" ]]
[[ "$(cat "$unit")" == *"ReadWritePaths=\"$XDG_DATA_HOME/tuyad\""* ]]
./scripts/uninstall.sh --prefix "$prefix"
[[ ! -e "$unit" && ! -e "$prefix/bin/tuyad" && ! -e "$XDG_DATA_HOME/bash-completion/completions/tuyactl" ]]
diff -u "$HOME/actions" - <<'ACTIONS'
--user disable --now tuya-tray.service
--user disable --now tuyad.service
--user daemon-reload
ACTIONS
sha256sum --check "$tmp/before"
