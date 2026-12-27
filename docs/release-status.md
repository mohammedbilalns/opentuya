# Release readiness status

Summary of tested capabilities, hardware status, measurements, known limitations, and recovery procedures as of commit `7083b82`. **No release tag has been created yet.**

This report predates [migration 006](db.md#5-later-migrations) and the [daemon loopback measurements](performance.md).

## Verification checks at that commit

- `cargo fmt --all -- --check` — passed
- `cargo clippy --workspace --all-targets -- -D warnings` — passed
- `cargo clippy -p tuya-desktop --features gtk --all-targets -- -D warnings` — passed
- `cargo test --workspace` — **78 passed, 0 failed**
- `cargo build -p tuyad --no-default-features` — passed (`features: none`, zero cloud dependency)
- `cargo build --workspace --release` — passed; checksums in [operations.md](operations.md)
- Production safety audit (`crates/*/src`, `apps/*/src`) — zero `unsafe`, `unwrap()`, `expect()`, `panic!()`, `todo!()`, or `unimplemented!()` outside `#[cfg(test)]` / comments
- Tracked-tree secret scan — zero committed local keys, tokens, or private LAN IPs

## Hardware mapping status

Full sanitized details live in [hardware-notes.md](hardware-notes.md) and fixture [unit_c_two_node_v35.json](../crates/domain/fixtures/unit_c_two_node_v35.json).

| Module | Expected | Protocol | Status | Unsupported / read-only |
|---|---:|---|---|---|
| Unit C (2-node) | 2 | `V3_5` | **Verified locally (`2/2`)**: DPs `1` and `2` confirmed manual `off->on`/`on->off` and explicit write+restore; Smart Life open passed; WAN-off passed | DPs `7–8` (`integer`, likely timers) and `14, 17, 18, 19, 47` (`string`); DP `13` absent |
| Unit A (8-node) | 8 | Pending | Not on test network (`0/8`) | Pending probe vs DPs `1–6, 141, 171`, timers `7–8`, master `13` |
| Unit B (8-node) | 8 | Pending | Not on test network (`0/8`) | Pending independent verification |

**Overall physical verification: `2/18` channels verified.**

## Tested capabilities (automated suites)

- **Core local storage (`tuya-storage`)**: XDG `0700`/`0600` checks, SQLite `STRICT` + JSON + `WAL` + `foreign_keys` + `busy_timeout`, single blocking worker with bounded queue, migrations `001`–`005` (rollback on failure, newer-version refusal, populated `v1 -> v5` upgrade), backup/restore reconciliation (`VACUUM INTO`, integrity check, session/invite revocation, pending→`unknown`, stale observations), verified meter samples & counter-reset-safe daily totals.
- **Enrollment & secrets (`tuya-storage`)**: TinyTuya `devices.json` preview with masked IDs, explicit home requirement, idempotent re-import, OS Secret Service boundary with orphan cleanup, locked-keyring retry without plaintext fallback, authorized key rotation, local removal preview (tested against `FakeSecretStore`).
- **Profiles & command engine (`tuya-profiles`, `tuya-device-manager`)**: TOML schema validation, independent LAN/cloud verification, shared discovery, single connection owner, authenticated address updates, bounded reconnect jitter/backoff, durable deduplication, revision conflict handling, no cloud replay after LAN dispatch, restart recovery, rooms/groups with 18-channel partial failure (`10 confirmed`, `8 unavailable`), failure-recovery suite.
- **IPC & CLI (`tuya-ipc`, `tuyactl`, `tuyad`)**: Private Unix socket (`0700`/`0600`), peer UID check, protocol v1 bounds, slow-subscriber isolation, cursor ring + resync, JSON/human output, `--waybar` event stream.
- **Desktop & tray (`tuya-desktop`, `tuya-tray`)**: State model, permission-filtered favourites, dark/high-contrast/narrow/keyboard model tests, separate tray lifecycle, offline notification deduplication, lock-screen redaction, systemd user units, Niri binds, Waybar config.
- **Shared homes (`tuya-sharing`)**: OIDC PKCE/state/nonce, opaque cookie sessions, CSRF/origin checks, rate limits, 6-role matrix, single-use invites, live revocation, ownership transfer rollback, Axum HTTP/WS filtered DTOs, overlapping multi-home acceptance tests.
- **Automation (`tuya-automation`)**: Scenes with preview & dry run, IANA schedules (`Asia/Kolkata` + `America/New_York` DST gap/fold), missed-after-sleep skip, countdowns, sensor triggers, solar sunrise/sunset, fresh-observation conditions, creator revocation auto-disable, occurrence key, cooldown, causal chain limit, bounded action queue, pause, global stop.
- **Cloud & native sharing (`tuya-cloud`)**: Isolated disabled-by-default multi-account/region model, paginated local-preserving sync, pre-dispatch-only fallback, gated native Smart Life sharing read-back, isolated disconnect.

## Optional features kept disabled / unverified

- **Cloud sync & QR onboarding**: No independent developer client config or QR authorization configured. Every capability defaults to `unavailable`.
- **Native Smart Life sharing**: Disabled/read-only until tested against an authorized Smart Life test home.
- **Flatpak desktop package**: Not offered; narrow IPC sandbox access not yet verified in a live Flatpak runtime.

## Measurements and recovery

- Performance baseline and binary sizes: [performance.md](performance.md) (`tuyad` `~3.9 MiB` RSS / `0.0%` CPU on a 5-second idle sample; 100 simulated confirmations `p50=1.29 µs`, `p95=2.60 µs`, `0` timeouts).
- Backup, restore, key replacement, upgrades, uninstall, and license review: [operations.md](operations.md).

## Pending exit items before tagging a release

1. Hardware verification for 8-node Units A and B (`16/18` remaining channels), DP 13 check, and live safe-load group test (sections 01, 03, 09).
2. Interactive Wayland visual GTK4 test (light/dark/high-contrast/keyboard/narrow window, section 10) and live `systemd --user` login/logout/suspend/crash/locked-keyring tests (section 11).
3. Clean-host clean-install walkthrough from enrollment to confirmed local command, `makepkg` + `pacman -R` data-preservation test on clean Arch, and live laptop→always-on host handoff / cold-boot phone test (sections 15, 21, 22).
4. Long-duration measurements: 10-minute idle `tuyad` median, GTK RSS with 18 visible controls + separate tray/web overhead, real LAN recovery latency, and 24-hour soak test (section 20).
5. Authorized external cloud/OIDC/Smart Life test accounts if enabling optional cloud or native sharing features (sections 16, 17).
