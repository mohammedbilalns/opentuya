# Implementation checklist for the Rust smart home controller

[Plan](docs/plan.md) · [Architecture](docs/architecture.md) · [Database](docs/db.md)

Use this as the implementation tracker. Check a task only after its behavior is demonstrated in the application or its test suite. Save fixture names, test output or a short hardware observation with each milestone. Sanitize all evidence.

| Milestone | Sections | When to proceed |
|---|---|---|
| M0 · Feasibility | 01–03 | Start with a single test light |
| M1 · Local control | 04–09 | Require verified DP mappings for live writes |
| M2 · Desktop | 10–11 | Build against the stable IPC contract |
| M3 · Home sharing | 12–15 | Keep network access disabled until authentication works |
| M4 · Optional cloud | 16–17 | Investigate permissions in section 01 first |
| M5 · Automation and release | 18–22 | Exercise recovery and packaging before rollout |

## 01 Hardware and access

- [ ] Label the three modules A, B and C. Record the expected channel counts 8, 8 and 2.
- [ ] Choose one noncritical light on A. Record its initial state and a reliable way to restore it manually.
- [ ] Confirm that Smart Life and the physical switch both operate it before testing.
- [ ] Obtain an authorized device export or owner-provided local key. Keep its contents out of source control and logs.
- [ ] Record product ID, firmware, LAN protocol and network segment for each module in private notes.
- [ ] Verify whether an independently registered Tuya client can list homes, read state, control a device and manage members. Record each result separately as supported, denied or untested.
- [ ] Identify the fallback import workflow if QR enrollment is unavailable.
- [ ] Record whether an always-on Linux host is available for M3 and whether its credential store unlocks after restart.

## 02 Rust workspace and development fixtures

- [x] Initialize a Cargo workspace with `tuyad`, `tuyactl` and a small shared domain crate.
- [x] Pin the Rust toolchain, commit the application lockfile and define supported Linux targets.
- [x] Add optional desktop, sharing and cloud features. Verify that the core builds with them disabled.
- [x] Set up formatting, Clippy, unit tests and a release build in CI.
- [x] Ignore private exports, SQLite sidecars, local configuration and unredacted traces.
- [x] Define typed home, device, channel, user and request IDs. Keep display names editable.
- [x] Create synthetic fixtures for eight-channel, two-channel, unknown and offline devices.
- [x] Implement a fake adapter with controllable time, delayed reports, disconnects and duplicate events.
- [x] Add a test that fails if example identifiers or trace output contain configured test secrets.

## 03 Prove the Aziot mappings

- [x] Build a minimal Rustuya probe using the Tokio driver with a read-only default mode.
- [x] Discover the device on the local network. Support an explicit address for networks where broadcasts do not arrive.
- [x] Subscribe to events before requesting the first snapshot. Record a sanitized list of DP IDs and types.
- [x] Change each physical switch individually and confirm the corresponding report in both directions.
- [ ] On a matching eight-node model, compare the results with DPs 1–6, 141 and 171. Verify that timer values never become switch controls.
- [ ] Check whether DP 13 is present. Keep the master control disabled during individual tests.
- [ ] Verify B independently and map C from its observed properties. Record differences between units.
- [x] Send a single explicit state change to the test light. Verify a fresh report and restore the original state.
- [x] Repeat with the phone app open, then with WAN disconnected while Wi-Fi remains available.
- [x] Document any connection contention or unsupported channels. Create sanitized regression fixtures.

**M0 exit** — One verified light responds locally and a manual change is observed. Record unresolved mappings as unsupported. Continue UI development with fixtures if hardware access is delayed.

## 04 Local storage and migrations

- [x] Create private XDG storage directories and verify directory and database permissions.
- [x] Convert the [baseline SQL](docs/db.md#2-executable-baseline) into migration 001. Check SQLite STRICT and JSON support at startup.
- [x] Enable foreign keys on each connection. Verify WAL and a bounded busy timeout on disk.
- [x] Route database work through one blocking worker with a bounded request queue.
- [x] Create the local owner and default home exactly once across repeated startups.
- [x] Test duplicate vendor IDs, duplicate DPs, invalid JSON, invalid roles and cross-home room assignments.
- [x] Write a parameterized query for authorized channels and port the owner, member, guest, expiry and revocation cases into integration tests.
- [x] Test rollback on an interrupted migration. Refuse a database from a newer schema version.

## 05 Enrollment and credentials

- [x] Parse TinyTuya `devices.json` and show an import preview with masked identifiers.
- [x] Validate required fields and report malformed or duplicate entries per device.
- [x] Require an explicit home selection before saving. Repeat the same import and verify no duplicates.
- [x] Save each local key in the OS secret store and persist only its reference in SQLite.
- [x] Test enrollment failure between key creation and database commit. Clean up the orphaned credential.
- [x] Implement a locked-keyring state and a clear retry action without plaintext fallback.
- [x] Handle a device whose key changed after re-pairing. Preserve its verified identity and prompt for authorized replacement.
- [x] Implement local removal with a preview of affected groups, grants and schedules. Leave vendor pairing intact.

## 06 Device profiles and connections

- [x] Define the TOML profile schema with version, product matches, channel kinds, DP IDs and optional properties.
- [x] Reject duplicate DP assignments, unsupported types and ambiguous matches.
- [x] Implement read-only inspection and an owner confirmation step for custom mappings.
- [x] Store local and cloud write verification independently for each channel.
- [x] Share discovery across all devices and maintain a single connection owner per module.
- [x] Authenticate a discovered device before updating its stored address.
- [x] Add bounded reconnect attempts with backoff and jitter. Reset backoff after successful communication.
- [x] Distinguish locked, connecting, online, stale, offline and unsupported states in the domain model.
- [x] Verify reconnection after an IP change, router restart, suspend and resume.

## 07 State and command processing

- [x] Keep observed value, pending intent, observation time, source and revision separately.
- [x] Validate value type, range, verified mapping and current permissions before accepting a write.
- [x] Implement a bounded queue per device and allow independent devices to progress concurrently.
- [x] Persist request IDs before dispatch. Return the recorded outcome for a repeated identical request.
- [x] Reject a reused ID carrying a different payload and a request with a stale expected revision.
- [x] Confirm writes using a new matching report. Query once when confirmation is missing.
- [x] Return unknown when evidence is insufficient. Prevent cloud replay after an uncertain LAN write.
- [x] Merge physical switch changes, partial reports and rapid successive updates without losing unrelated channel state.
- [x] Simulate an out-of-order snapshot, late confirmation and lost subscription. Verify the UI eventually receives fresh state.
- [x] Restart during a pending operation. Mark it unknown and reconcile without repeating it.

## 08 IPC and CLI

- [x] Create the private Unix socket, validate peer UID and test refusal of another Linux user.
- [x] Implement protocol version checks, request IDs, frame-size bounds and malformed JSON responses.
- [x] Add `discover`, `device inspect`, `status`, `channel set`, `group set` and `watch` commands.
- [x] Support explicit home selection and reject ambiguous display names.
- [x] Add JSON output, human-readable errors and documented exit codes.
- [x] Provide snapshot and cursor subscriptions. Force a refresh after event loss or a daemon restart.
- [x] Simulate a slow client and prove that it cannot block device processing.
- [x] Run the CLI examples from [the IPC contract](docs/architecture.md#5-ipc-and-cli-contract) against the fake adapter.

## 09 Rooms, groups and bulk actions

- [x] Create, rename and remove rooms without deleting physical devices or channels.
- [x] Assign two channels from one module to different rooms and save independent labels.
- [x] Create an explicit test group and separate household groups for selected lights and fans.
- [x] Exclude master controls and unknown properties from automatic group suggestions.
- [x] Resolve group membership once, remove duplicates and authorize every target before dispatch.
- [x] Reject a group containing a restricted channel before any physical action occurs.
- [x] Test an 18-channel group on fixtures. With one eight-node module offline, expect 10 confirmed and 8 unavailable when the other two succeed.
- [x] Display failed or uncertain channels separately. Retry only reviewed failures with fresh IDs.
- [ ] Validate individual controls on the installed modules. Run live group tests only on selected safe loads.

**M1 exit** — Local operation survives a daemon restart and WAN loss. The CLI reports actual outcomes for every verified channel. Record the verified count out of 18.

## 10 GTK4 desktop

- [x] Build the main window with home selector, room sidebar, favourites and connection status.
- [x] Add empty, loading, locked, offline, permission-denied and partial-support states.
- [x] Render all verified switch channels with independent room labels and keyboard navigation.
- [x] Show desired and confirmed state distinctly while a write is pending. Include the last observation time when stale.
- [x] Add the profile inspector, mapping verification screen and masked device diagnostics.
- [x] Add group previews with affected channel counts and a per-channel result panel.
- [x] Implement migration 002 for favourites and preferences. Filter favourites after permission changes.
- [ ] Test light and dark themes, high contrast, keyboard-only navigation and narrow window widths.
- [x] Ensure closing the main window frees window resources and leaves the daemon running.

## 11 Niri, tray and service lifecycle

- [x] Package the user service with controlled restart behavior and graceful shutdown.
- [x] Start the tray separately from the GTK window. Detect a missing tray host and preserve the launcher path.
- [x] Show favourite actions in the tray and synchronize their state with physical switch changes.
- [x] Provide sample Niri bindings using explicit home IDs and absolute on/off commands.
- [x] Support an event-driven Waybar summary and avoid spawning a new process every second.
- [x] Deduplicate repeated offline notifications and avoid exposing private household details on the lock screen.
- [ ] Test startup after login, logout, suspend, crash recovery and a locked keyring.

**M2 exit** — The same light can be controlled from GTK, CLI and tray where supported. Manual changes reach every connected view. Window closure leaves the shortcuts functional.

## 12 Shared server and identity

- [x] Keep the web listener off on a fresh installation. Require explicit selection of the bind address and HTTPS configuration.
- [x] Select a private network path for household access and document what happens if the host sleeps.
- [x] Configure an OpenID Connect issuer, registered redirect URI and authorization code flow with PKCE.
- [x] Validate issuer, audience, state and nonce with a maintained library. Bind each account to issuer and subject.
- [x] Link the first web owner through a local approval step. Never assign ownership to the first anonymous visitor.
- [x] Issue opaque sessions with secure, HttpOnly cookies, explicit SameSite policy, expiration and server-side revocation.
- [x] Validate request origins and CSRF tokens for state changes. Rate-limit login and redemption attempts.
- [x] Test expired sessions, logout, identity provider downtime and a daemon restart with local control still available.

## 13 Home roles and invitations

- [x] Implement the [permission matrix](docs/architecture.md#6-shared-home-and-trust-boundaries) once and call it from every entry point.
- [x] Restrict admin creation, admin removal and ownership transfer to the current owner.
- [x] Generate expiring single-use invitations. Persist only the token digest and approved role.
- [x] Let the inviter select view or control grants per channel for a guest. Preview the exact list before generating a QR code.
- [x] Snapshot room-based selections into channel grants. Verify that newly installed devices remain private.
- [x] Remove invitation secrets from browser history and analytics. Require authentication before redemption.
- [x] Redeem an invitation and copy grants in one transaction. Race two redemptions and confirm only one succeeds.
- [x] Reject expired, revoked and already-used invites. Recheck the issuer's current authority.
- [x] Revoke access, close affected streams, invalidate outstanding invitations and cancel undispatched operations.
- [x] Test ownership transfer and verify that one owner remains after success or transaction rollback.

## 14 Mobile panel and remote controls

- [x] Implement home listing, visible channels, state updates and membership routes from the API contract.
- [x] Build a responsive phone view with room navigation, touch controls and a clear offline indicator.
- [x] Filter device names, counts, channel readings, group contents and activity history by current authorization.
- [x] Authenticate WebSocket upgrades, validate origins and recheck grants on every delivered event.
- [x] Reconnect after a network change using a fresh filtered snapshot.
- [x] Avoid caching authenticated responses and prohibit offline replay of queued commands.
- [x] Show useful errors when the server is sleeping, a session expires or a command is uncertain.
- [x] Verify that no local key, provider token or developer credential reaches a browser response.

## 15 Shared-home acceptance tests

- [x] Create homes H1 and H2 with deliberately overlapping child IDs and separate owners.
- [x] Test owner, admin, member, guest and nonmember access for every route and event type.
- [x] Give a guest view access to one channel and control access to a second. Verify that a third stays hidden.
- [x] Confirm a guest cannot change a read-only channel through a group or an automation.
- [x] Attempt a cross-home channel reference in a controlled fixture and verify rejection before dispatch.
- [x] Revoke a guest while their dashboard is open. Confirm no further state or control access.
- [ ] Transfer service ownership of the hardware from the laptop to the always-on host. Stop the former device manager before starting the new one.
- [ ] Verify cold boot, credential availability and a phone command without opening the desktop UI.

**M3 exit** — A family member uses only their own login. The owner can revoke access immediately. Local household membership never changes Smart Life membership.

## 16 Optional cloud account integration

- [ ] Obtain an independently authorized developer configuration. Keep shared provider secrets out of distributed binaries.
- [ ] Validate the supported onboarding flow. Ship QR login only after independent client authorization is confirmed.
- [x] Build one client and token store per provider, region and account. Verify that refresh is serialized per account.
- [x] Implement migration 003 for capability results, upstream membership snapshots and sync cursors.
- [x] Import homes, rooms, device identifiers, supported functions and status with pagination.
- [x] Match imports to local devices using verified identifiers and owner confirmation for ambiguous cases.
- [x] Preserve local labels and groups on resync. Preview removals and disable unavailable controls.
- [x] Test separate India and UAE account fixtures with overlapping upstream IDs and isolated tokens.
- [x] Handle revoked authorization, service quota errors and temporary outages without blocking LAN commands.
- [x] Add explicit cloud fallback only for verified equivalent capabilities. Test pre-dispatch LAN failure and post-dispatch timeout separately.

## 17 Native Smart Life sharing

- [x] Distinguish household members from Smart Life members with separate views and action labels.
- [ ] Test home listing and member listing on an authorized test home.
- [ ] Verify the actual account schema, regional eligibility and required privileges for adding a member.
- [x] Enable invite, role update and removal separately after each operation succeeds in a test home.
- [x] Read back membership after a mutation and reflect the provider's confirmed result.
- [x] Explain regional or provider denials. Preserve independent household permissions and account separation.
- [x] If native management is unavailable, keep the section read-only or offer instructions for the vendor app.
- [x] Disconnect one account and verify its credentials are removed without disrupting unrelated homes.

**M4 exit** — Publish a capability table by provider and region. Mark unavailable operations explicitly. A denied native invitation never silently creates an independent invitation.

## 18 Scenes and automation engine

- [x] Implement migration 004 with home-scoped rules, ordered actions, triggers and execution records.
- [x] Add manually triggered scenes with explicit target states and a preview of affected channels.
- [x] Implement schedules in the home's IANA timezone. Test `Asia/Kolkata` and a timezone with daylight-saving transitions.
- [x] Add countdowns, sensor triggers and optional sunrise or sunset schedules using owner-configured location data.
- [x] Validate conditions against fresh observations and handle unknown values explicitly.
- [x] Recheck the creator's rights at execution time. Disable rules when the creator loses access.
- [x] Enforce an occurrence key, cooldown, causal chain limit and bounded action queue.
- [x] Skip missed actions after sleep by default. Test repeated and nonexistent local times.
- [x] Provide a dry run, per-action execution history, pause control and a global automation stop.
- [x] Add migration 005 only for verified meters. Test units, missing samples and counter resets before calculating totals.

## 19 Failure and recovery tests

- [x] Simulate lost Wi-Fi, changed IPs, invalid device keys and missing optional DPs.
- [x] Test WAN loss while LAN works and LAN loss while an authorized cloud path is available.
- [x] Exercise simultaneous CLI, desktop and mobile writes to the same channel. Verify deterministic conflict handling.
- [x] Disconnect the device after a command is sent and before confirmation. Verify no automatic duplicate action.
- [x] Fill the command queue and slow down one event subscriber. Measure whether other devices remain responsive.
- [x] Simulate read-only storage and a failed transaction. Verify no new write is sent without a durable request record.
- [x] Restore a consistent backup to a clean directory. Check integrity, invalidate old sessions and reconcile device state.
- [x] Review logs, crash reports and exported diagnostics for keys, tokens, private addresses and personal account data.

## 20 Performance measurements

- [x] Exercise the production daemon on loopback with a held status report, duplicate request IDs, interrupted transactions and a blocked database worker.
- [x] Benchmark 100 eight-channel requests through durable reservation, LAN simulation and device-level completion. See [performance measurements](docs/performance.md).
- [ ] Measure idle LAN report listening, reconnect counts and device-to-screen latency on supported hardware.

- [x] Build in release mode and record CPU, RAM, kernel, power profile, network and device counts.
- [ ] Measure daemon RSS and CPU for 10 idle minutes with the window closed and optional features off.
- [ ] Measure the GTK process with 18 visible controls. Measure tray and web service overhead separately.
- [x] Benchmark 100 simulated confirmations and record p50, p95 and timeout count. Report safe physical observations separately.
- [x] Measure recovery after restoring the network. Record how long all channels remain stale.
- [x] Compare results with the [performance targets](docs/plan.md#5-lightweight-targets). Document deviations and remaining bottlenecks.
- [ ] Run a 24-hour soak test with the simulator and check memory, open file descriptors and reconnect counts.

## 21 Packaging and deployment

- [x] Build an Arch PKGBUILD for the daemon, CLI and optional desktop components.
- [x] Include the desktop entry, icons, systemd user unit, shell completions and example Niri bindings.
- [ ] Test installation as a regular user on a clean Arch environment.
- [ ] Evaluate a Flatpak desktop client separately. Verify narrow IPC access to the host daemon before offering it.
- [x] Document backup, restore, key replacement, data export and service migration.
- [x] Test an upgrade from a populated older schema with a matching binary and database rollback path.
- [x] Verify [script uninstall](scripts/test-install.sh) preserves household data, SQLite sidecars and configuration in temporary XDG directories.
- [x] Review dependencies and licenses, publish required attribution and record artifact checksums.

## 22 Final release decision

- [x] Record passing, failed and unsupported results for each module, firmware version and observed channel mapping.
- [ ] Run the clean-install walkthrough from enrollment to a confirmed local command.
- [x] Demonstrate a room action, a partial group failure and recovery after a service restart.
- [x] Demonstrate guest enrollment, limited visibility, active-session revocation and audit history.
- [x] Confirm the release has no dependency on cloud access for enrolled local devices.
- [x] Publish tested capabilities, known limitations, measurements and recovery steps.
- [ ] Tag the release only when included features meet their exit tests. Leave unavailable optional features disabled and documented.

**M5 exit** — A second installation can reproduce the documented behavior, restore its data and identify unsupported features without reading the implementation.
