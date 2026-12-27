# Operations, packaging, and recovery guide

Covers backup, restore, key rotation, data export, service migration, uninstall guarantees, Flatpak evaluation, license review, and release artifact checksums.

## Backup and restore

The daemon is the sole database writer (`~/.local/share/tuyad/tuyad.db` with `0600` permissions inside a `0700` directory).

1. **Take a consistent backup** using `tuya_storage::backup_database` (`VACUUM INTO`), which produces an atomic snapshot even while `WAL` is active, sets mode `0600`, and refuses overwriting an existing file.
2. **Restore into a clean directory** using `tuya_storage::restore_database`:
   - Copies the backup to a new `0600` target path without overwriting live files.
   - Runs `PRAGMA integrity_check` and `PRAGMA foreign_key_check`.
   - Revokes all active web sessions (`sessions.revoked_ms`) and unused invitations (`invitations.revoked_ms`).
   - Marks interrupted `pending` commands `unknown` so no delayed write replays automatically.
   - Resets `observations.observed_ms` to `0` so restored state renders as stale until fresh device reports arrive.
3. Store backups with `0600` permissions. Device names, home membership, and audit history remain private even though credentials live outside SQLite.

## Key replacement (re-pairing)

- Local device keys live in the OS Secret Service (`keyring` crate) and SQLite stores only an opaque versioned `key_ref`.
- When a device key changes after re-pairing, `tuya_storage::replace_device_key` verifies explicit authorization, writes the replacement credential first, commits the updated reference, and preserves the device's verified channel identity and room/group assignments.
- If the OS keyring is locked, operations return `StorageError::KeyringLocked` with a retry prompt and never fall back to plaintext files.

## Data export and privacy

- Exported diagnostics and previews use `tuya_domain::trace::mask_identifier` (at most trailing 4 characters) and `redact_secrets`.
- Never share `private/devices.json`, `private/*.key`, SQLite sidecars (`-wal`, `-shm`, `-journal`), invitation URLs, or unredacted traces.

## Upgrades and service migration

1. Stop the user service with `systemctl --user stop tuyad.service`. The daemon allows 15 seconds for active clients to finish after SIGTERM. The packaged unit allows 25 seconds for the entire shutdown.
2. Take a backup snapshot with the current binary before upgrading.
3. Install the binaries and units with [scripts/install.sh](../scripts/install.sh) or the [Arch package](../packaging/arch/PKGBUILD). Run `systemctl --user daemon-reload`.
4. Start `tuyad.service`. Startup refuses databases with a `user_version` newer than the binary supports and rolls back failed forward migrations atomically (`BEGIN IMMEDIATE` ... `ROLLBACK`).
5. On failure, keep the previous binary and backup snapshot, restore into a separate directory, verify integrity, and switch paths only after validation.

The unit keeps `ProtectSystem=strict` and grants write access to the three private `tuyad` directories for data, configuration and the runtime socket. The database and its `.lock` file share the data directory. On systemd before 256, the installer uses the default `%h/.local/share` for system-wide installs. For a custom `XDG_DATA_HOME` on these releases, use a user installation.

## Uninstall behavior

Run [scripts/uninstall.sh](../scripts/uninstall.sh) with the original prefix and installation mode. When the caller's user manager reports a matching service file, the script disables and stops that service before removing it. Stop manually launched daemons separately. On shared systems, other users must stop their own instances. The script leaves the database, SQLite sidecars, lock file, configuration and credentials intact.

Run `./scripts/test-install.sh` from a checkout with build dependencies to test a standalone `--gui-only` install/uninstall, a custom prefix, a GTK-to-headless upgrade, and full uninstall in temporary XDG directories. This test substitutes a local systemctl recorder to avoid affecting running services.

[packaging/arch/PKGBUILD](../packaging/arch/PKGBUILD) produces split packages: `opentuya` (`/usr/bin/tuyad`, `/usr/bin/tuyactl`, `/usr/bin/tuya-tray`, systemd user units, bash completions, and optional example configs) and `opentuya-desktop` (`/usr/bin/tuya-desktop`, desktop entry, and SVG icon). Waybar and Niri are optional, and neither package deletes `~/.local/share/tuyad`, `~/.config/tuyad`, or OS keyring entries on removal.

## Flatpak evaluation

A Flatpak desktop client should **not** be offered yet. Before packaging one, verify narrow IPC access to the host daemon's private Unix socket (`--filesystem=xdg-run/tuyad:ro` or socket-specific portal/override) with no `--filesystem=home`, no direct LAN access, and no credential-store access inside the sandbox. Until verified in a real Flatpak runtime, use the native Arch package or local binary.

## Packaging artifacts included

- Arch package recipe: [packaging/arch/PKGBUILD](../packaging/arch/PKGBUILD) (`bash -n` validated; clean-Arch `makepkg` install still pending)
- Desktop entry: [packaging/desktop/dev.opentuya.Desktop.desktop](../packaging/desktop/dev.opentuya.Desktop.desktop) (`desktop-file-validate` passed)
- Scalable icon: [packaging/desktop/dev.opentuya.Desktop.svg](../packaging/desktop/dev.opentuya.Desktop.svg)
- Systemd user units: [tuyad.service](../packaging/systemd/tuyad.service), [tuya-tray.service](../packaging/systemd/tuya-tray.service)
- Bash completions: [packaging/completions/tuyactl.bash](../packaging/completions/tuyactl.bash) (`bash -n` validated)
- Example compositor/bar configs: [tuyad-binds.kdl](../packaging/niri/tuyad-binds.kdl), [config.jsonc](../packaging/waybar/config.jsonc)

## Dependency and license review

Summary of external crates resolved in `Cargo.lock` via `cargo metadata --format-version 1` (zero `UNKNOWN` or copyleft-only licenses):

| License expression | Crate count |
|---|---:|
| `MIT OR Apache-2.0` / `Apache-2.0 OR MIT` / `MIT/Apache-2.0` / `Apache-2.0/MIT` | 247 |
| `MIT` | 53 |
| `Unicode-3.0` | 18 |
| `Unlicense OR MIT` | 11 |
| `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | 5 |
| `BSD-3-Clause` | 3 |
| `MIT OR Apache-2.0 OR LGPL-2.1-or-later` | 2 |
| `BSD-2-Clause OR Apache-2.0 OR MIT` | 2 |
| Other permissive (`Zlib`/`BSD`/`BSL`/`Apache-2.0` combos) | 6 |

Notice: publish third-party attribution notices alongside binary distributions (for example via `cargo-about` or vendored license texts when cutting a tagged release).

## Release binary SHA-256 checksums (`rustc 1.95.0`, `x86_64-unknown-linux-gnu`)

| Artifact | SHA-256 |
|---|---|
| `target/release/tuyad` | `9ba8b416decfa1bff0c30f14e56e767b62ef1ae022d4e75b04c2e4b3b50260e2` |
| `target/release/tuyactl` | `1ee6cd19775e9e7503b7eb7cb868ed6f6eca299c86874ef5f1182569335ebaf2` |
| `target/release/tuya-tray` | `0c98d0d90996bd477ad1fa2982673ae51dbecc934a926f00a46932e8e5499848` |
| `target/release/tuya-desktop` | `1000ace355d2eecaaa398f05296e3b9f3f5dd2fe974c2aea1367baa324b96c37` |
| `target/release/tuya-probe` | `25a7bb024ad528ff8fbae584df08b341f770e1f58330ba292fde16e4a7ee7a78` |
