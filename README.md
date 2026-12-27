# opentuya

Local-first Linux smart home controller.

> **Current status:** See [docs/release-status.md](docs/release-status.md). `tuyad` now runs the real SQLite-backed controller daemon (`~/.local/share/tuyad/tuyad.db`, OS keyring, Rustuya LAN discovery/probe/control, automation, sharing, optional cloud), and `tuya-desktop --features gtk` connects live to `tuyad` with **no demo/synthetic data** in the UI. All automated checks pass; 8-node Units A/B, live cloud/QR sync, and native Smart Life sharing remain pending/disabled.

## Architecture Overview

A single background daemon (`tuyad`) owns device connections, authorization, persistence, and state. The GTK desktop app, CLI, tray launcher, Waybar module, and Niri shortcuts are thin clients that talk to `tuyad` over a private Unix domain socket (`$XDG_RUNTIME_DIR/tuyad/control.sock`, peer-UID checked). Closing a window frees only desktop resources and leaves the daemon running.

```mermaid
flowchart TD
    GTK["GTK desktop (tuya-desktop)"] --> IPC["Private Unix socket (v1 NDJSON)"]
    CLI["CLI, Waybar, Niri (tuyactl)"] --> IPC
    Tray["Tray launcher (tuya-tray)"] --> IPC
    Web["Optional web / WS API (tuya-sharing)"] -.-> Cmd
    Auto["Automation engine (tuya-automation)"] -.-> Cmd

    IPC --> Cmd["Authorized commands & groups"]
    IPC --> Refresh["Status, discovery & probe"]
    IPC --> Read["Owner snapshot cache"]

    Cmd --> DB["SQLite worker (tuyad.db, WAL)"]
    Cmd --> Sched["Per-home, per-device scheduler"]
    Refresh --> Sched
    Refresh --> Scan["Shared LAN discovery scan"]

    Sched --> Keys["OS Secret Service keyring"]
    Keys --> LAN["Tuya LAN session pool"]
    LAN -->|Commit per device| DB
    Cloud["Optional cloud sync (disabled by default)"] -.-> DB

    Read -->|Cache miss| DB
    DB -->|After commit| Events["Latest snapshot per subscribed home"]
    Events --> IPC
```

### Core design principles

- **Single authoritative daemon:** One `tuyad` instance serializes operations per physical device, enforces bounded queues and deadlines, and manages reconnection.
- **Confirmed vs. desired state:** Commands stay pending until a fresh matching device report confirms them. On timeout, `tuyad` queries current state first and records `unknown` rather than guessing or replaying uncertain LAN writes through the cloud.
- **Verified mappings only:** Unknown properties stay read-only until their LAN data point mapping is explicitly verified. Discovery treats addresses as hints and authenticates each endpoint before updating stored state.
- **Authorization at dispatch:** Requests, group expansions, and subscriptions are scoped to the authenticated home and principal. Permissions are rechecked before every device write; an unauthorized target rejects the entire group request.
- **Local-first & private:** Full local control works without cloud services or a desktop session. State lives in SQLite (`WAL` mode) and device keys stay in the OS keyring with no plaintext fallback.
- **Push-based state delivery:** Subscriptions deliver an initial snapshot plus cursor-tracked updates after commits without polling idle devices; slow readers resync cleanly from the latest snapshot.

See [docs/architecture.md](docs/architecture.md) for the command sequence diagram, resource limits, IPC wire format, and sharing trust boundaries.

## Documentation

- [Plan & lightweight targets](docs/plan.md)
- [Architecture & IPC contract](docs/architecture.md)
- [SQLite schema & migrations](docs/db.md)
- [Hardware mapping & probe notes](docs/hardware-notes.md)
- [Shared homes & web API](docs/sharing.md)
- [Performance measurements](docs/performance.md)
- [Operations, backup, restore & licenses](docs/operations.md)
- [Release readiness status](docs/release-status.md)
- [Implementation checklist](todo.md)

## Workspace Layout

### Applications (`apps/`)

- `apps/tuyad` — controller daemon (optional Cargo features: `desktop`, `sharing`, `cloud`; all off by default)
- `apps/tuyactl` — command-line client (Unix socket IPC, JSON output, Waybar stream)
- `apps/tuya-probe` — read-only-by-default Rustuya LAN probe for verifying real Tuya/Aziot DP mappings
- `apps/desktop` (`tuya-desktop`) — desktop UI state model and optional GTK4/Libadwaita window (`--features gtk`)
- `apps/tray` (`tuya-tray`) — standalone tray launcher and lifecycle/notification model

### Crates (`crates/`)

- `crates/domain` (`tuya-domain`) — typed IDs, domain models, synthetic fixtures, fake adapter, redacted trace helpers
- `crates/storage` (`tuya-storage`) — private XDG paths, SQLite migrations `001`–`006`, single blocking worker, TinyTuya import, keyring boundary, rooms/groups, backup/restore, meter rollups
- `crates/profiles` (`tuya-profiles`) — TOML device profile schema, validation, and product matching
- `crates/device-manager` (`tuya-device-manager`) — shared discovery, single connection owner, bounded reconnect jitter, command engine, group bulk execution
- `crates/ipc` (`tuya-ipc`) — private Unix socket protocol v1, peer UID verification, coalesced home snapshots and fixture cursor ring buffer
- `crates/automation` (`tuya-automation`) — scenes, IANA timezone schedules (`jiff`, DST-safe), countdowns, sensor/solar triggers, guarded rule engine
- `crates/sharing` (`tuya-sharing`) — OIDC PKCE, opaque sessions, CSRF/rate limits, 6-role permissions, single-use invites, Axum HTTP/WebSocket API
- `crates/tuya-cloud` (`tuya-cloud`) — isolated disabled-by-default multi-account/region cloud sync and gated native Smart Life sharing

## Prerequisites

### 1. System packages

**Arch Linux:**

```sh
sudo pacman -S --needed base-devel git pkgconf rustup
# Optional: GTK4/Libadwaita desktop GUI
sudo pacman -S --needed gtk4 libadwaita
# Optional: OS credential store (Secret Service) and desktop file validator
sudo pacman -S --needed libsecret desktop-file-utils
# Optional: Waybar panel widget (not required by the daemon or GUI)
# sudo pacman -S --needed waybar
```

**Debian / Ubuntu:**

```sh
sudo apt install build-essential git pkg-config curl
# Optional: GTK4/Libadwaita desktop GUI
sudo apt install libgtk-4-dev libadwaita-1-dev
```

SQLite is bundled via `rusqlite` (`features = ["bundled"]`), so no system `libsqlite3-dev` is required.

### 2. Rust toolchain

Install `rustup` if it is not provided by your distro. Building inside this repository automatically selects the toolchain defined in [rust-toolchain.toml](rust-toolchain.toml).

## Clone the Repository

```sh
git clone https://github.com/mohammedbilalns/opentuya.git
cd opentuya
```

## Building

### Release build (recommended for installation)

```sh
# Build every workspace binary in release mode (tuya-desktop without GTK)
cargo build --workspace --release

# Build tuya-desktop WITH the GTK4/Libadwaita window
cargo build -p tuya-desktop --features gtk --release
```

Resulting binaries are written to `target/release/`:

- `target/release/tuyad`
- `target/release/tuyactl`
- `target/release/tuya-tray`
- `target/release/tuya-desktop`
- `target/release/tuya-probe`

### Minimal daemon and optional feature builds

```sh
# Core daemon with all optional features disabled
cargo build -p tuyad --no-default-features --release

# Daemon compiled with optional feature flags enabled
cargo build -p tuyad --features desktop,sharing,cloud --release
```

### Debug builds

```sh
cargo build --workspace
cargo build -p tuya-desktop --features gtk
```

## Installation

### Quick install (universal Linux script, includes GTK4 desktop app + deps)

[scripts/install.sh](scripts/install.sh) auto-detects `pacman` (Arch/Manjaro/EndeavourOS), `apt-get` (Debian/Ubuntu/Mint/Pop!_OS), `dnf` (Fedora/RHEL), `zypper` (openSUSE), `apk` (Alpine, best-effort musl), or `xbps-install` (Void), installs build + GTK4/Libadwaita/`libsecret` dependencies, ensures Rust `1.95.0`, builds the release binaries (`tuyad --features sharing,cloud` and `tuya-desktop --features gtk`), and installs binaries, desktop entry, icon, systemd user units, and bash completion.

```sh
# User-local install under ~/.local (recommended, no root needed for binaries)
./scripts/install.sh

# System-wide install under /usr
./scripts/install.sh --system

# Install only the standalone GTK4 desktop GUI (tuya-desktop, launcher, icon)
./scripts/install.sh --gui-only

# Headless/non-GTK install, custom prefix, or skip distro packages
./scripts/install.sh --no-gtk
./scripts/install.sh --prefix /opt/opentuya --skip-deps
./scripts/install.sh --install-rustup   # non-interactive rustup setup if missing
```

Neither Waybar nor Niri is installed or required by `scripts/install.sh`. The installer runs `tuyad --check` before copying daemon binaries (skipped with `--gui-only`). It leaves service activation to you. For an upgrade, [stop the old service and back up your database](docs/operations.md#upgrades-and-service-migration) first. Follow the printed restart commands to load the new binary and apply migration 006. A headless installation keeps the command-line desktop client and omits the graphical launcher.

Run [scripts/uninstall.sh](scripts/uninstall.sh) with the same mode and prefix you installed. It preserves household data and OS keyring credentials.

```sh
./scripts/uninstall.sh            # user-local install
./scripts/uninstall.sh --gui-only # remove only the standalone desktop GUI
./scripts/uninstall.sh --system   # system-wide /usr install
./scripts/uninstall.sh --prefix /opt/opentuya  # custom user install
```

### Manual installation options

The packaged daemon unit uses the systemd 256 `%D` user data directory specifier. On older releases use the install script, which supplies a compatible data path.

Choose one of the three methods below after cloning and building manually.

### Option A: System-wide manual install (`/usr/bin`, matches `PKGBUILD`)

```sh
sudo install -Dm755 target/release/tuyad /usr/bin/tuyad
sudo install -Dm755 target/release/tuyactl /usr/bin/tuyactl
sudo install -Dm755 target/release/tuya-tray /usr/bin/tuya-tray
sudo install -Dm755 target/release/tuya-desktop /usr/bin/tuya-desktop
sudo install -Dm755 target/release/tuya-probe /usr/bin/tuya-probe   # optional probe tool

sudo install -Dm644 packaging/systemd/tuyad.service \
  /usr/lib/systemd/user/tuyad.service
sudo install -Dm644 packaging/systemd/tuya-tray.service \
  /usr/lib/systemd/user/tuya-tray.service
sudo install -Dm644 packaging/desktop/dev.opentuya.Desktop.desktop \
  /usr/share/applications/dev.opentuya.Desktop.desktop
sudo install -Dm644 packaging/desktop/dev.opentuya.Desktop.svg \
  /usr/share/icons/hicolor/scalable/apps/dev.opentuya.Desktop.svg
sudo install -Dm644 packaging/completions/tuyactl.bash \
  /usr/share/bash-completion/completions/tuyactl
sudo install -Dm644 packaging/niri/tuyad-binds.kdl \
  /usr/share/doc/opentuya/examples/tuyad-binds.kdl
sudo install -Dm644 packaging/waybar/config.jsonc \
  /usr/share/doc/opentuya/examples/waybar-config.jsonc
sudo install -Dm644 README.md /usr/share/doc/opentuya/README.md
```

### Option B: User-local install (no `sudo` required)

Ensure `~/.local/bin` is on your `PATH`.

```sh
install -Dm755 target/release/tuyad ~/.local/bin/tuyad
install -Dm755 target/release/tuyactl ~/.local/bin/tuyactl
install -Dm755 target/release/tuya-tray ~/.local/bin/tuya-tray
install -Dm755 target/release/tuya-desktop ~/.local/bin/tuya-desktop
install -Dm755 target/release/tuya-probe ~/.local/bin/tuya-probe   # optional

# Install user systemd units pointed at ~/.local/bin
mkdir -p ~/.config/systemd/user
sed "s|^ExecStart=/usr/bin/|ExecStart=%h/.local/bin/|" packaging/systemd/tuyad.service \
  > ~/.config/systemd/user/tuyad.service
sed "s|^ExecStart=/usr/bin/|ExecStart=%h/.local/bin/|" packaging/systemd/tuya-tray.service \
  > ~/.config/systemd/user/tuya-tray.service

# Desktop entry (pointed at ~/.local/bin), icon, and bash completion
mkdir -p ~/.local/share/applications \
  ~/.local/share/icons/hicolor/scalable/apps \
  ~/.local/share/bash-completion/completions
sed "s|/usr/bin/|${HOME}/.local/bin/|g" \
  packaging/desktop/dev.opentuya.Desktop.desktop \
  > ~/.local/share/applications/dev.opentuya.Desktop.desktop
install -Dm644 packaging/desktop/dev.opentuya.Desktop.svg \
  ~/.local/share/icons/hicolor/scalable/apps/dev.opentuya.Desktop.svg
install -Dm644 packaging/completions/tuyactl.bash \
  ~/.local/share/bash-completion/completions/tuyactl
```

### Option C: Arch Linux split packages (`makepkg`)

[packaging/arch/PKGBUILD](packaging/arch/PKGBUILD) builds two independent packages from one source tarball named `opentuya-0.1.0.tar.gz`:

- `opentuya` — `tuyad`, `tuyactl`, `tuya-tray`, systemd user units, completions, and optional example snippets (no GTK, Waybar, or Niri runtime dependency)
- `opentuya-desktop` — `tuya-desktop`, desktop entry, and icon (`opentuya` is optional so the GUI can be installed independently)

> **Note:** Syntax checks pass (`bash -n`), and desktop/unit validation passes, but a clean-Arch `makepkg` + `pacman -R` run has not yet been performed.

```sh
git archive --format=tar.gz --prefix=opentuya-0.1.0/ \
  -o packaging/arch/opentuya-0.1.0.tar.gz HEAD
cd packaging/arch
makepkg -s
# Install either package independently, or both:
sudo pacman -U opentuya-desktop-0.1.0-1-*.pkg.tar.zst
sudo pacman -U opentuya-0.1.0-1-*.pkg.tar.zst
```

## Running the Tools

### `tuyad` (daemon)

```sh
tuyad --version
tuyad --check
# Start the real SQLite-backed controller daemon on $XDG_RUNTIME_DIR/tuyad/control.sock:
tuyad
tuyad --socket /tmp/tuyad-dev/tuyad.sock --db /tmp/tuyad-dev/tuyad.db
# Optional simulated fixture server (for CLI/IPC development only):
tuyad --serve-fixtures
tuyad --serve-fixtures --socket /tmp/tuyad-dev/tuyad.sock
```

### `tuyactl` (CLI)

Exit codes: `0` confirmed success, `1` execution failure, `2` invalid input (including ambiguous display names), `3` partial or uncertain outcome.

```sh
tuyactl -h
tuyactl --version
tuyactl --fixtures
tuyactl list                         # homes, rooms, devices, channels, groups, automations
tuyactl list devices                 # or: device list | channel list | room list | group list | automation list
tuyactl discover
tuyactl --home h1 status
tuyactl --home h1 --json device inspect dev_eight_01
tuyactl --home h1 channel set ch_porch on --expected-revision 1 --id req_demo_1
tuyactl --home h1 group set evening-lights off
tuyactl automation preview auto_1
tuyactl automation run auto_1        # add --dry-run to simulate without touching devices
tuyactl automation pause auto_1      # or: resume | runs | stop <on|off>
tuyactl --home h1 watch --count 5
tuyactl --home h1 watch --waybar
```

Pass `--socket PATH` when connecting to a non-default socket.

### `tuya-desktop` and `tuya-tray`

```sh
# Start tuyad first (or enable tuyad.service), then launch the live GTK4 UI.
# Contains zero demo/synthetic data; if tuyad is stopped it shows an offline retry screen.
tuya-desktop
tuya-desktop --socket /tmp/tuyad-dev/tuyad.sock

# Tray launcher (degrades cleanly when no StatusNotifier watcher is running).
# Set TUYA_TRAY_HOST_PRESENT=1 to signal an active tray host.
tuya-tray
```

Closing the `tuya-desktop` window frees window resources and leaves `tuyad` running.

### `tuya-probe` (real LAN hardware verification)

Read-only by default. Pass local keys via `TUYA_LOCAL_KEY`, `--key-env`, or a `chmod 600` `--key-file` (never pass keys on the CLI). Keep `private/` gitignored and never commit real device IDs, product keys, LAN IPs, or raw payloads.

```sh
# 1. Discover Tuya devices on the local network (output masks IDs and product keys)
tuya-probe discover --seconds 8

# 2. Read-only snapshot + watch for manual wall-switch flips
tuya-probe probe \
  --id "<device-id>" \
  --addr "<lan-ip>" \
  --version 3.5 \
  --key-file private/unit.key \
  --watch 60 \
  --label "unit_label" \
  --fixture-out private/unit_sanitized.json

# 3. Single explicit write + fresh matching report + automatic restore (safe load only)
tuya-probe probe \
  --id "<device-id>" \
  --addr "<lan-ip>" \
  --version 3.5 \
  --key-file private/unit.key \
  --set-dp 1 \
  --value true \
  --confirm-write \
  --restore
```

Add `--eight-node` on 8-node modules so timer DPs `7` and `8` are rejected for writes. DP `13` (master) stays disabled unless `--allow-master` is also supplied. See [docs/hardware-notes.md](docs/hardware-notes.md) for Unit C's verified output.

## Desktop & Service Integration

### Systemd user services

[packaging/systemd/tuyad.service](packaging/systemd/tuyad.service) starts `tuyad` against your private XDG database and Unix socket so `tuya-desktop`, `tuyactl`, and `tuya-tray` connect live.

```sh
systemctl --user daemon-reload
systemctl --user enable --now tuyad.service
systemctl --user enable --now tuya-tray.service
systemctl --user status tuyad.service tuya-tray.service
```

Validate unit syntax at any time:

```sh
systemd-analyze --user verify packaging/systemd/tuyad.service packaging/systemd/tuya-tray.service
```

### Niri keybindings

Copy snippets from [packaging/niri/tuyad-binds.kdl](packaging/niri/tuyad-binds.kdl) into `~/.config/niri/config.kdl`. Always use explicit `--home` IDs and absolute `on`/`off` commands (never blind toggles).

### Waybar module

Merge [packaging/waybar/config.jsonc](packaging/waybar/config.jsonc) into `~/.config/waybar/config.jsonc` (`tuyactl --home h1 watch --waybar` streams JSON updates over one persistent subscription rather than polling every second).

### Bash completions

After installing `tuyactl.bash` above, open a new shell or run:

```sh
source ~/.local/share/bash-completion/completions/tuyactl   # user-local install
# or:
source /usr/share/bash-completion/completions/tuyactl       # system-wide install
```

## Paths, Permissions, and Secrets

| Purpose | Path | Expected mode |
|---|---|---|
| Config directory | `$XDG_CONFIG_HOME/tuyad` (`~/.config/tuyad`) | `0700` |
| Data directory | `$XDG_DATA_HOME/tuyad` (`~/.local/share/tuyad`) | `0700` |
| SQLite database | `~/.local/share/tuyad/tuyad.db` (`WAL` mode) | `0600` |
| Runtime Unix socket | `$XDG_RUNTIME_DIR/tuyad/control.sock` | `0600` in `0700` dir |
| Device local keys | OS Secret Service (`keyring` crate) | Keyring-protected (no plaintext fallback) |

Symlinks and group/world-accessible modes (`mode & 0o077 != 0`) are rejected at startup.

## Backup, Restore, Upgrades, and Uninstall

See [docs/operations.md](docs/operations.md) for the full procedure. Summary:

- **Backup:** Use `tuya_storage::backup_database` (`VACUUM INTO`, mode `0600`).
- **Restore:** Use `tuya_storage::restore_database` into a clean directory; it verifies integrity and foreign keys, revokes active sessions and unused invitations, marks pending commands `unknown`, and marks observations stale.
- **Upgrade:** Stop `tuyad.service`, take a backup, install the new binaries, and restart. Failed forward migrations roll back atomically and newer schema versions are refused.
- **Uninstall:** Run `./scripts/uninstall.sh` (or `./scripts/uninstall.sh --system`, or `sudo pacman -R opentuya`). Household data under `~/.local/share/tuyad`, `~/.config/tuyad`, and OS keyring entries are preserved unless you delete them explicitly.
