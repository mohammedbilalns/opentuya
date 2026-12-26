# Performance measurements

Release-mode measurements captured on the development machine against the targets in [plan.md](plan.md#5-lightweight-targets). Treat simulator timings as controller-overhead baselines, not physical LAN latency.

## Environment

| Field | Value |
|---|---|
| OS / kernel | `Linux 6.18.71-1-lts x86_64` |
| CPU | `11th Gen Intel(R) Core(TM) i5-1135G7 @ 2.40GHz` (8 logical CPUs) |
| RAM | `11 GiB` (`6.4 GiB` available during run) |
| Power profile | `performance` |
| Toolchain | `rustc 1.95.0` (`--release`) |
| Network / devices | Local loopback / fake adapter (`3` simulated modules conceptually; `1` verified physical 2-node Unit C kept offline from benchmark) |

## Release binary sizes

| Binary | Size |
|---|---:|
| `target/release/tuyad` (features: none) | `1.5M` |
| `target/release/tuyactl` | `1.2M` |
| `target/release/tuya-tray` | `438K` |
| `target/release/tuya-desktop` (default, no GTK) | `510K` |
| `target/release/tuya-probe` | `2.2M` |

## Measurements vs targets

| Metric | Target | Measured | Notes |
|---|---:|---:|---|
| Daemon idle RSS | ≤ 25 MiB | `4,024 KiB` (`~3.9 MiB`) | **5-second** sample of `tuyad --serve-fixtures` (features: none, `13` FDs). Full 10-minute idle median still pending. |
| Daemon idle CPU | < 1% of one core | `0.0%` | Same 5-second sample; 10-minute average still pending. |
| Desktop RSS (18 visible controls) | ≤ 90 MiB | Not measured | Requires interactive GTK4/Libadwaita session with 18 controls visible. |
| Local confirmation (100 ops) | p95 ≤ 250 ms | `p50=1.29 µs`, `p95=2.60 µs`, `0` timeouts | In-process `CommandEngine` simulator (`cargo test -p tuya-device-manager --release --test perf_bench -- --nocapture`). Real LAN hardware observations are reported separately in [hardware-notes.md](hardware-notes.md); physical relays were not cycled for benchmarking. |
| Recovery (3 modules) | ≤ 30 s | `2.21 µs` | Simulated `DeviceManager::handle_resume` state transition + stub auth. Real Wi-Fi/DHCP/handshake latency still pending on installed hardware. |
| 24-hour soak test | No unbounded leak/FD growth | Not run | Must be run over an actual 24-hour window. |

## Remaining bottlenecks and next runs

- Controller CPU/memory overhead is well inside targets for the minimal daemon (`~3.9 MiB` RSS vs `25 MiB` budget). Real-world bottlenecks will be Tuya LAN TLS/handshake latency, Wi-Fi reconnect timing, SQLite disk fsyncs under `WAL`, and GTK4/Libadwaita memory footprint once opened.
- Pending measurements: 10-minute idle `tuyad` RSS/CPU median, live `tuya-desktop --features gtk` RSS with 18 visible controls plus separate `tuya-tray` and web-service overhead, physical LAN recovery time after router reconnect, and a 24-hour simulator soak test tracking RSS, open FDs, and reconnect counts.
