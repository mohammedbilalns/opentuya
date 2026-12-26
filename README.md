# opentuya

Local-first Linux smart home controller workspace in safe Rust (`unsafe_code = "forbid"`).

See [docs/plan.md](docs/plan.md), [docs/architecture.md](docs/architecture.md), [docs/db.md](docs/db.md), and [todo.md](todo.md).

## Workspace Layout

- `apps/tuyad` — controller daemon (optional features: `desktop`, `sharing`, `cloud`; all off by default)
- `apps/tuyactl` — command-line client
- `crates/domain` — typed IDs, domain models, synthetic fixtures, fake adapter, and redacted trace helpers

`Cargo.lock` is intentionally tracked for reproducible application builds.

## Toolchain and Supported Linux Targets

The Rust toolchain is pinned in [rust-toolchain.toml](rust-toolchain.toml) (`1.95.0`).

| Target triple | Tier | CI coverage |
|---|---|---|
| `x86_64-unknown-linux-gnu` | Primary | Formatting, Clippy, tests, release build |
| `aarch64-unknown-linux-gnu` | Secondary | Cross-target `cargo check --no-default-features` |

## Common Commands

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build -p tuyad --no-default-features
cargo build -p tuyad --features desktop,sharing,cloud
cargo build --workspace --release
```

Set `TUYAD_TEST_SECRETS` (comma-separated) to extend the canary secret list checked by `crates/domain/tests/secret_leak.rs`.
