# Performance measurements

Release-mode measurements captured on the development machine against the targets in [plan.md](plan.md#5-lightweight-targets). Treat simulator timings as controller-overhead baselines, not physical LAN latency.

## Eight switches on one device

The production `group.set` handler was measured before and after the [dispatch changes](architecture.md#1-runtime). Each release run used one warm-up followed by 100 distinct request IDs with the same desired state. All eight channels had to confirm from a new report. One loopback Tuya 3.3 device returned synthetic data. The handler used a fake credential store, a temporary SQLite database on ext4, and the same machine for both builds (Linux 6.18.71-2-lts, Rust 1.95.0). Timing starts at the handler and ends with the durable result. It excludes Unix socket and GTK overhead.

| Three quiet runs | Median p50 | Median p95 | Range of p95 |
|---|---:|---:|---:|
| Before | 21.67 ms | 36.54 ms | 34.99–38.44 ms |
| After | 3.17 ms | 6.11 ms | 6.07–9.14 ms |

The controller now reads the key once for all eight targets, reserves the request in one transaction and commits all outcomes for the device in another. The benchmark verifies one control frame per request. The median p95 fell by 83% in these runs. Storage contention remains significant. A separate run during heavy disk activity failed to confirm all targets. If reservation takes over one second, dispatch rejects late work before sending it to a device. Use the daemon's `diagnostics.export` timings to distinguish database waits from device waits.

Run from the workspace root on a quiet machine. Point `TMPDIR` at the build directory to include local disk costs when the system temporary directory is memory-backed.

```sh
mkdir -p target
TMPDIR="$PWD/target" cargo test --locked --release -p tuyad group_batches_multiple -- --nocapture
```

## Snapshot reads during contention

The release daemon served 18 synthetic channels on three devices over its private Unix socket. Each request opened a new connection. After ten warm-up reads, three sets of 100 `ui.snapshot` requests produced a median p95 of 0.108 ms (range 0.079–0.169 ms). The initial pre-change sample was 0.443 ms. The timing includes reading the response bytes and excludes client JSON parsing and rendering.

In a separate contention check, a temporary SQLite connection held a write transaction for about 300 ms. A rename waited 332 ms while a warm snapshot returned the previously committed name in 0.29 ms. The next read after the rename reflected the change. The earlier blocking implementation took 283 ms for the snapshot in this scenario. A cold cache or an entry older than one second still requires the worker.

The GTK debug build opened under Xvfb and issued a successful status refresh against this database. No physical devices, live credentials or external services were required. This smoke test does not measure interactive rendering latency.

## Earlier fixture baseline

The environment, binary sizes and simulator samples below predate migration 006. They describe a different workload.

### Environment

| Field | Value |
|---|---|
| OS / kernel | `Linux 6.18.71-1-lts x86_64` |
| CPU | `11th Gen Intel(R) Core(TM) i5-1135G7 @ 2.40GHz` (8 logical CPUs) |
| RAM | `11 GiB` (`6.4 GiB` available during run) |
| Power profile | `performance` |
| Toolchain | `rustc 1.95.0` (`--release`) |
| Network / devices | Local loopback / fake adapter (`3` simulated modules conceptually; `1` verified physical 2-node Unit C kept offline from benchmark) |

### Release binary sizes

| Binary | Size |
|---|---:|
| `target/release/tuyad` (features: none) | `1.5M` |
| `target/release/tuyactl` | `1.2M` |
| `target/release/tuya-tray` | `438K` |
| `target/release/tuya-desktop` (default, no GTK) | `510K` |
| `target/release/tuya-probe` | `2.2M` |

### Measurements vs targets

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
