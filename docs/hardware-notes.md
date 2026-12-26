# Hardware mapping and probe notes

Sanitized observations from section 03 of [todo.md](../todo.md#03-prove-the-aziot-mappings). Keep local keys, full device IDs, product keys, private LAN addresses, and raw payloads out of this file.

## Observed units

| Unit | Expected channels | Discovery status | LAN protocol | DP verification |
|---|---:|---|---|---|
| A | 8 | Not on current network | Pending | Pending |
| B | 8 | Not on current network | Pending | Pending |
| C | 2 | Discovered via LAN broadcast (`tuya-probe discover`) | `V3_5` | Pending owner-provided device ID and local key |

## Connection contention and unsupported channels

- Not yet tested (requires an authenticated `V3_5` session using the owner-provided local key).
- Record any Smart Life app contention, dropped pushes, timer DPs, or unsupported channels here after running the live watch and write checks below.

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
