# Architecture of the Linux smart home controller

[Plan](plan.md) · [Database](db.md) · [Implementation checklist](../todo.md)

One Rust daemon owns the device connections, permissions and state. GTK and the CLI use its private Unix socket. Closing a window releases the desktop workers and subscription without interrupting the daemon.

## 1. Runtime

```mermaid
flowchart TD
    GTK["GTK desktop"] --> IPC["Private Unix socket"]
    CLI["CLI and Waybar"] --> IPC
    IPC --> Cmd["Channel and group commands"]
    IPC --> Refresh["Status, discovery and probe"]
    IPC --> Read["Owner snapshot cache"]
    Cmd -->|Authorize and reserve| DB["SQLite worker"]
    Cmd --> Schedule["Per-home, per-device scheduler"]
    Refresh --> Schedule
    Refresh --> Scan["Shared in-flight broadcast scan"]
    Schedule --> Keys["Bounded keyring reads"]
    Keys --> LAN["Rustuya session pool"]
    LAN -->|One transaction per device| DB
    Read -->|Cache miss| DB
    DB -->|After commit| Events["Latest snapshot per subscribed home"]
    Events --> IPC
```

Run one authoritative daemon for each device. The local socket accepts the owning Linux user only. The production LAN path lives in `apps/tuyad`. It shares the device manager's queue policy and uses its asynchronous scheduler. The synchronous `CommandEngine` remains the isolated simulator. The optional web and automation designs below describe additional entry points. They must use the same authorization and reservation rules before enabling physical writes.

### Resource limits

| Resource | Limit and behavior |
|---|---|
| SQLite | One dedicated worker owns the connection and application state. Its 64-entry queue applies asynchronous backpressure. A submitted operation finishes even if the caller disconnects. |
| Device | One active operation per home and device, with up to eight foreground waiters. A background refresh skips a busy device. A foreground waiter times out after one second. |
| Group | Up to eight concurrent devices per request. New device jobs must begin admission within one second. The dispatch deadline is 14 seconds from submission, including an 11-second maximum LAN phase. Durable completion can take additional time. |
| Refresh | Up to eight concurrent probes across requests. Known devices refresh while missing addresses are discovered. Concurrent scans share the first caller's bounded scan. |
| Credentials | Four concurrent blocking reads, with a two-second caller deadline. A timed-out OS call keeps its permit until it actually returns. Local and cloud import previews share eight slots and expire after ten minutes. |
| IPC | 128 client tasks, a 30-second request read deadline and a five-second response write deadline. SIGINT and SIGTERM allow up to 15 seconds for active clients to drain. |

## 2. Workspace and dependency boundaries

| Component | Responsibility | Dependencies |
|---|---|---|
| `apps/tuyad` | Compose services, load config, shut down gracefully | Tokio, Rustuya, feature flags |
| `apps/tuyactl` | Discovery, status, switching, groups, JSON and event streaming | IPC client |
| `apps/desktop` | Dashboard, rooms, inspector, member management | gtk4-rs, Libadwaita, IPC client |
| `apps/tray` | Optional quick actions when the window is closed | ksni, IPC client |
| `crates/domain` | Typed IDs, capabilities, commands, errors, rights | Rust and serde |
| `crates/device-manager` | Device scheduling, simulator, state and reconnect policy | domain, Tokio |
| `apps/tuyad/src/lan*.rs` | Translate LAN events and writes into domain types | Rustuya with Tokio |
| `crates/profiles` | TOML parsing, matching, mapping verification | serde, toml |
| `crates/storage` | Migrations, transaction boundaries and key references | rusqlite, Secret Service adapter |
| `crates/ipc` | Versioned requests, responses and subscriptions | serde_json, Tokio Unix sockets |
| `crates/sharing` | Memberships, grants, invitations and web sessions | Axum, identity provider client |
| `crates/tuya-cloud` | Authorized regional APIs and capability checks | Provider adapters and optional OpenAPI client |
| `crates/automation` | Schedules, conditions, cooldowns and execution history | timezone database, domain |

Start with modules inside `tuyad` and extract crates as their interfaces stabilize. Keep GTK objects on the GTK main thread. Use bounded channels for updates between async tasks and the UI. Dispatch blocking SQLite work to one dedicated worker. Avoid holding a database transaction across a network call.

Use `tuyactl` as a working name because [systemd already provides homectl](https://www.freedesktop.org/software/systemd/man/latest/homectl.html).

## 3. Device model

A **device** is a physical module. A **channel** is one addressable function. A **profile** maps provider-specific properties to channels. Rooms, favourites, groups and access rules refer to stable channel IDs. A single module can serve multiple rooms.

| Data | Example | Rule |
|---|---|---|
| Device ID | `dev_hall` | Local immutable identity |
| Channel ID | `ch_porch` | Remains stable across renames |
| LAN data point | `141` | Verify against a physical state change |
| Cloud code | Provider-specific string | Populate only when observed and authorized |
| Kind | `switch` | Validate values before sending |
| Observation | `true` at revision `54` | Contains source and observation time |
| Pending operation | `req_42` wants `false` | Separate from actual state |

Inspect unknown properties read-only. Never infer that every boolean is a relay. Disable writes after a profile change until the affected mappings are verified again. Treat discovery as a hint. Authenticate communication with the configured device before saving a changed address.

## 4. Command lifecycle

```mermaid
sequenceDiagram
    participant C as Client
    participant D as Daemon
    participant A as Device adapter
    C->>D: Set porch light off with request ID
    D->>D: Check session, grant, mapping and revision
    D->>D: Commit request ID and pending targets
    D->>D: Acquire device permit and recheck access
    D->>A: Write verified property
    alt Matching fresh observation
        A-->>D: Report off
        D->>D: Commit observations, results and audit
        D-->>C: Confirmed
    else Deadline expires
        D->>A: Query latest status within the deadline
        A-->>D: Current state or unavailable
        D-->>C: Confirmed, failed or unknown
    end
```

1. Derive the principal from the socket peer or authenticated session. Resolve every target under its home and check the required permission.
2. Deduplicate by home, actor and request ID. Return the stored result for an identical completed request and `busy` for an identical pending one. Reject a changed operation, target, value or expected revision. See [migration 006](db.md#5-later-migrations) for retention and recovery.
3. Serialize writes per physical device. Recheck access to the entire reserved group and the expected revision before each device dispatch. Return `busy` if the bounded queue fills.
4. Read the credential once per device. Verify that the key reference is still current. Physical commands use LAN only.
5. Send one absolute control frame per device for the verified targets. [Rustuya reports state asynchronously](https://github.com/3735943886/rustuya). A successful send alone cannot confirm a state change.
6. Resolve a pending intent from a fresh matching observation after dispatch. If a report conflicts, query current state. If that query returns no data, one reconnect and a second query are allowed within the same deadline. A timeout without evidence yields `unknown`. Never replay an uncertain command on another transport.
7. Persist the latest observation, bump its revision, append a redacted result and notify authorized subscribers. Keep the scheduler permit until the transaction completes. Each device commits independently so an older refresh cannot overwrite a newer write while waiting for another device.

A group action expands to an immutable list of authorized targets before dispatch. Reject the whole request if any target is unauthorized. After dispatch, one device may fail while others succeed. Return per-channel results and permit a deliberate retry for failed channels. Never roll back a successful physical action automatically.

## 5. IPC and CLI contract

Use newline-delimited JSON on `$XDG_RUNTIME_DIR/tuyad/control.sock`. Create the parent directory with mode `0700` and socket with `0600`. Check peer UID, limit requests to 64 KiB and responses to 2 MiB and reject unsupported versions. Reserve a dedicated subscription connection for event streams.

Example request and terminal response, each on one line on the wire.

```json
{"v":1,"id":"req_42","op":"channel.set","home":"h1","channel":"ch_porch","value":false,"expected_revision":54}
```

```json
{"v":1,"event":"ok","id":"req_42","status":"confirmed","message":"matching report confirmed"}
```

Return stable error codes including `forbidden`, `offline`, `unsupported`, `revision_conflict`, `busy` and `invalid_value`. Provide a snapshot plus event cursor on subscribe. If a consumer falls behind or reconnects after a daemon restart, request a new snapshot. Mark restored values stale until refreshed.

Proposed commands for smoke tests after installation:

```sh
tuyactl discover
tuyactl device inspect dev_hall --json
tuyactl --home h1 channel set ch_porch off
tuyactl --home h1 group set evening-lights off
tuyactl --home h1 status --json
tuyactl --home h1 watch
```

Use exit code 0 for confirmed success, 1 for execution failure, 2 for invalid input and 3 for partial or uncertain outcomes. Print machine-readable results to stdout and diagnostics to stderr. A Niri binding invokes the same explicit group command. Waybar can consume a filtered watch stream.

### State delivery

- `ui.snapshot` reads committed state without LAN traffic. A one-entry owner cache serves the same home for up to one second. Worker mutations invalidate it. Ownership transfer clears it before the change. Unknown explicit homes are rejected.
- `status` probes known endpoints and returns the refreshed snapshot directly. Discovery verifies a candidate with the enrolled credential before updating its address. Unverified properties stay read-only.
- `subscribe` registers a stream and returns a complete `snapshot` in one worker operation. Each committed device report advances the home's cursor. Subscribers share the latest snapshot, so slow readers can skip intermediate updates without losing the latest state. The frame includes `home`, `instance_id`, `cursor`, a compact `channels` projection for Waybar and full desktop `data`. A different instance or cursor returns a full `resync`. The stream closes on loss of ownership. The fixture server retains its event ring for tests.
- Observation streams reflect reports collected by a command, probe, discovery or refresh. Continuous idle device listening remains future work. A subscription alone does not poll a device.
- GTK uses three request workers and one status worker, plus a cancellable subscription. It shares immutable snapshots, discards obsolete replies after a home change and updates affected widgets in place when the layout is unchanged.

## 6. Shared home and trust boundaries

The local owner bootstraps the home through the private socket. For the optional web panel use an established OpenID Connect provider with authorization code and PKCE. Bind accounts by issuer and subject. Store a server-side session with an opaque secure cookie. Require HTTPS, CSRF protection on mutations, validated WebSocket origins and rate limits. A private network such as Tailscale can limit exposure. Keep application authorization active on that network.

| Action | Owner | Admin | Member | Guest |
|---|---|---|---|---|
| View or control channels | All verified controls | All verified controls | All verified controls | Explicit grants only |
| Edit rooms and groups | Yes | Yes | No | No |
| Edit automations | Yes | Yes | No | No |
| Invite or remove members and guests | Yes | Yes | No | No |
| Manage admins or transfer ownership | Yes | No | No | No |
| Import device credentials | Local owner | No | No | No |

Read-only properties remain read-only for every role. Expand room access to explicit grants on the current channels for guests. Show which channels are included. Adding a new channel later grants nothing automatically.

| Proposed HTTP route | Behavior |
|---|---|
| `GET /v1/homes` | Return only memberships for the current session |
| `GET /v1/homes/{home}/channels` | Filter by view permission |
| `PUT /v1/homes/{home}/channels/{channel}/state` | Require control permission, request ID and typed value |
| `POST /v1/homes/{home}/invitations` | Issue one expiring invitation with the approved role and scope |
| `POST /v1/invitations/accept` | Redeem once after login, atomically with membership creation |
| `DELETE /v1/homes/{home}/members/{user}` | Revoke access and invalidate affected subscriptions |
| `GET /v1/events` | Upgrade to a session-bound, permission-filtered WebSocket |

Use a random single-use invitation secret. Put it in the URL fragment, remove it from browser history immediately and submit it in a POST body. Keep secrets out of logs. Recheck the inviter's rights at redemption. On revocation, cancel queued work, close affected subscriptions and block subsequent reads. Already dispatched physical actions may still complete.

## 7. Cloud and automation boundaries

Keep separate adapters for account synchronization and device control. Track `list_homes`, `read_state`, `control`, `list_members`, `add_member`, `edit_member` and `remove_member` independently. Default each to unavailable. Do not ship shared developer secrets or reuse another application's client identity. A device export remains an optional onboarding path.

Run schedules in the home's IANA timezone. Store execution instants in UTC. Default to skipping missed events after sleep, skipping nonexistent local times and running once for repeated local times. Use one deterministic occurrence key per scheduled local minute. Reauthorize the creator at execution time. Suppress recursive triggers with a causal ID, cooldown and maximum chain depth.

## 8. Operations

- Run `tuyad.service` as a systemd user unit with restart-on-failure. Keep tray and UI tied to the graphical session.
- Keep config under `$XDG_CONFIG_HOME/tuyad` and durable data under `$XDG_DATA_HOME/tuyad`, using standard XDG defaults when unset.
- On a headless host, configure an OS-managed secret store usable by the service account. Verify a cold boot without an interactive unlock before relying on schedules.
- When the keyring is locked, expose a clear locked state. Keep saved metadata available and avoid plaintext fallback.
- `diagnostics.export` includes the SQLite queue depth and aggregate counts, mean and maximum microseconds for worker round trips, device admission, command and status requests. Redact credentials, invitation secrets and account identifiers from support bundles.
- On shutdown stop accepting new writes, bound the drain time, mark unresolved requests unknown and flush committed state. On restart reconcile from devices before automation resumes.
