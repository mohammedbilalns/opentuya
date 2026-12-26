# Architecture of the Linux smart home controller

[Plan](plan.md) · [Database](db.md) · [Implementation checklist](todo.md)

**Core decision** — One Rust daemon owns the device connections, permissions and state. The CLI, tray, GTK window and optional web panel use the same command path. Closing a window releases UI resources without interrupting the device connections.

## 1. Runtime

```mermaid
flowchart TD
    GTK["GTK4 desktop"] --> IPC["Private Unix socket"]
    CLI["CLI and Waybar"] --> IPC
    Tray["Tray"] --> IPC
    Phone["Phone browser"] --> Web["Optional Axum HTTPS and WebSocket"]
    IPC --> Core["Authorization and commands"]
    Web --> Core
    Timer["Scheduler"] --> Core
    Core --> Store["SQLite worker"]
    Core --> Manager["Device manager"]
    Manager --> LAN["Rustuya adapter"]
    Manager --> Cloud["Optional Tuya adapter"]
    Manager --> Events["State and event stream"]
    Events --> IPC
    Events --> Web
```

The service starts in local mode. The local socket accepts the owning Linux user only. The optional web listener stays disabled until the owner configures sharing. Run a **single authoritative instance per device**. Moving to a home server means moving device ownership there and using the web panel on the laptop. The first GTK and CLI builds require a local daemon. A future remote client can use the authenticated web API.

## 2. Workspace and dependency boundaries

| Component | Responsibility | Dependencies |
|---|---|---|
| `apps/tuyad` | Compose services, load config, shut down gracefully | Tokio, tracing, feature flags |
| `apps/tuyactl` | Discovery, status, switching, groups, JSON and event streaming | clap, IPC client |
| `apps/desktop` | Dashboard, rooms, inspector, member management | gtk4-rs, Libadwaita, IPC client |
| `apps/tray` | Optional quick actions when the window is closed | ksni, IPC client |
| `crates/domain` | Typed IDs, capabilities, commands, errors, rights | Rust and serde |
| `crates/device-manager` | Per-device queues, state, deadlines, reconnect policy | domain, Tokio |
| `crates/tuya-local` | Translate LAN events and writes into domain types | rustuya with Tokio |
| `crates/profiles` | TOML parsing, matching, mapping verification | serde, toml |
| `crates/storage` | Migrations, transaction boundaries and key references | rusqlite, Secret Service adapter |
| `crates/ipc` | Versioned requests, responses and subscriptions | serde_json, Tokio Unix sockets |
| `crates/sharing` | Memberships, grants, invitations and web sessions | Axum, identity provider client |
| `crates/tuya-cloud` | Authorized regional APIs and capability checks | reqwest, provider authentication |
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
    D-->>C: Accepted and pending
    D->>A: Write verified property
    alt Matching fresh observation
        A-->>D: Report off
        D-->>C: Confirmed with new revision
    else Deadline expires
        D->>A: Query latest status once
        A-->>D: Current state or unavailable
        D-->>C: Confirmed, failed or unknown
    end
```

1. Derive the principal from the socket peer or authenticated session. Resolve every target under its home and check the required permission.
2. Deduplicate by home, actor and request ID. Reuse the previous result for an identical request. Reject reuse with different content.
3. Serialize writes per physical device. Recheck permissions and expected revision at dispatch. Return `busy` if the bounded queue fills.
4. Prefer LAN. Select an authorized cloud path only if LAN is unavailable before dispatch and the exact capability is mapped.
5. Record a pending intent and send an absolute value. [Rustuya reports state asynchronously](https://github.com/3735943886/rustuya). A successful send alone cannot confirm a state change.
6. Resolve a pending intent from a fresh matching observation after dispatch. If a report conflicts, read back once. A timeout without evidence yields `unknown`. Never replay an uncertain command on another transport.
7. Persist the latest observation, bump its revision, append a redacted result and notify authorized subscribers. A physical change follows the same observation path.

A group action expands to an immutable list of authorized targets before dispatch. Reject the whole request if any target is unauthorized. After dispatch, one device may fail while others succeed. Return per-channel results and permit a deliberate retry for failed channels. Never roll back a successful physical action automatically.

## 5. IPC and CLI contract

Use newline-delimited JSON on `$XDG_RUNTIME_DIR/tuyad/control.sock`. Create the parent directory with mode `0700` and socket with `0600`. Check peer UID, enforce a frame limit of 64 KiB and reject unsupported versions. Reserve a dedicated subscription connection for event streams.

Example request and terminal event, each on one line on the wire.

```json
{"v":1,"id":"req_42","op":"channel.set","home":"h1","channel":"ch_porch","value":false,"expected_revision":54}
```

```json
{"v":1,"event":"command.result","id":"req_42","home":"h1","channel":"ch_porch","status":"confirmed","value":false,"revision":55}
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

The `status` command queries enrolled LAN devices in the selected home concurrently, persists fresh DP reports and then returns the snapshot. `ui.snapshot` remains a cached database read so UI rendering does not wait on device I/O. The desktop runs `status` on a worker thread when it refreshes, then renders the updated snapshot. Group writes combine all verified target DPs for each physical device into one control frame, while distinct devices run concurrently. Each result still requires a matching fresh report or a readback query.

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
- Provide summary counters for queue depth, reconnects, command outcomes, stale channels and latency. Redact credentials, invitation secrets and account identifiers from support bundles.
- On shutdown stop accepting new writes, bound the drain time, mark unresolved requests unknown and flush committed state. On restart reconcile from devices before automation resumes.
