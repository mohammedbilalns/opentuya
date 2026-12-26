# Hardware mapping and probe notes

Sanitized observations from section 03 of [todo.md](../todo.md#03-prove-the-aziot-mappings). Keep local keys, full device IDs, product keys, private LAN addresses, and raw payloads out of this file.

## Observed units

| Unit | Expected channels | Discovery status | LAN protocol | DP verification |
|---|---:|---|---|---|
| A | 8 | Not on current network | Pending | Pending |
| B | 8 | Not on current network | Pending | Pending |
| C | 2 | Discovered via LAN broadcast (`tuya-probe discover`) | `V3_5` | Verified locally: 2/2 switches (`dp=1`, `dp=2`) write+restore, Smart Life open, WAN off |

## Unit C (`V3_5`, 2-node) sanitized observations

Captured read-only with listener attached before `query()` (all string values omitted). Saved regression fixture: [unit_c_two_node_v35.json](../crates/domain/fixtures/unit_c_two_node_v35.json).

| DP | Type | Manual flips | Notes |
|---:|---|---|---|
| 1 | `bool` | `off->on` and `on->off` confirmed (`updates=7`) | Verified switch input/report |
| 2 | `bool` | `off->on` and `on->off` confirmed (`updates=7`) | Verified switch input/report |
| 7 | `integer` | unchanged (`updates=1`) | Likely timer (`0`); keep read-only |
| 8 | `integer` | unchanged (`updates=1`) | Likely timer (`0`); keep read-only |
| 14 | `string` (len 6) | unchanged (`updates=1`) | Unknown property; keep read-only |
| 17 | `string` (len 0) | unchanged (`updates=1`) | Unknown property; keep read-only |
| 18 | `string` (len 0) | unchanged (`updates=1`) | Unknown property; keep read-only |
| 19 | `string` (len 0) | unchanged (`updates=1`) | Unknown property; keep read-only |
| 47 | `string` (len 4) | unchanged (`updates=1`) | Unknown property; keep read-only |

DP `13` (master control) was **not** present on this 2-node unit.

## Connection contention and unsupported channels

- DPs 7, 8 (`integer`), and 14, 17, 18, 19, 47 (`string`) stayed unchanged across manual flips and remain read-only/unsupported as switch controls.
- DP 1 explicit write (`true`) + `--restore` switched the physical load on and back off with fresh matching reports while Smart Life was open; DP 1/2 manual pushes continued arriving with no reported contention.
- DP 2 explicit write (`true`) + `--restore` confirmed `[report] dp=2 type=bool value=true` and `[restore] dp=2 type=bool value=false`.
- WAN-disconnected test (Wi-Fi LAN active) passed.
- **Verified count so far: 2/18** (Unit C: `2/2`; Units A and B: `0/8` each, not yet on this network).
- **M0 exit met on Unit C (2-node, `V3_5`)**. Units A and B (8-node) and the live safe-load group test remain pending.

## Next commands (read-only first)

Provide the local key via a restricted file or environment variable (never pass `--key` on the command line):

```sh
# 1. Read-only discovery (masks device ID and product key)
cargo run -p tuya-probe -- discover --seconds 8

# 2. Read-only snapshot + 60s watch for manual wall-switch flips in both directions
#    Pass --addr and --version 3.5 if broadcasts do not arrive on a network segment.
TUYA_LOCAL_KEY="$(cat /path/to/private/key)" \
  cargo run -p tuya-probe -- probe \
    --id "<device-id>" \
    --addr "<lan-ip>" \
    --version 3.5 \
    --watch 60 \
    --label "unit_c_two_node" \
    --fixture-out "/path/to/private/unit_c_sanitized.json"

# 3. Single explicit state change + fresh report confirmation + restore (safe load only)
TUYA_LOCAL_KEY="$(cat /path/to/private/key)" \
  cargo run -p tuya-probe -- probe \
    --id "<device-id>" \
    --addr "<lan-ip>" \
    --version 3.5 \
    --set-dp "<dp>" \
    --value true \
    --confirm-write \
    --restore
```

Repeat step 2 and step 3 with Smart Life open, then with WAN disconnected while Wi-Fi remains active. For eight-node modules A and B, add `--eight-node` so timer DPs 7 and 8 are rejected for writes and observed DPs are compared against candidate switches `1–6, 141, 171`, timers `7–8`, and master `13`.
