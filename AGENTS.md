# Contributor instructions for the Rust smart home controller

These rules apply throughout the repository, including tests, examples, build scripts and new workspace members. Keep the local controller usable when cloud services and the desktop are unavailable.

## Before making a change

- Read the relevant milestone in [plan.md](plan.md) and tasks in [todo.md](todo.md). Check [archtecture.md](archtecture.md) for component contracts and [db.md](db.md) for persistence changes.
- Inspect the current source, manifests, nearby tests and working tree. The design documents describe planned components. Implement only what the task needs.
- Identify the behavior to preserve, the module that owns it and the test that will prove it. Search for an existing implementation before adding another.
- Keep changes focused. Preserve unrelated work and avoid incidental renames, formatting churn and dependency upgrades.

## Safe Rust is mandatory

Use safe Rust for all first-party code. Never introduce unsafe blocks, unsafe functions or traits, unsafe implementations, direct raw-pointer manipulation or handwritten FFI. Do not weaken the lint, hide unsafe operations in generated code or create a wrapper crate to bypass this rule.

When creating the Cargo workspace, put this in the root manifest.

```toml
[workspace.lints.rust]
unsafe_code = "forbid"
```

Every package must inherit the workspace lints, including a root package if one exists.

```toml
[lints]
workspace = true
```

- Verify inheritance when adding a member. For standalone first-party Rust targets outside Cargo's workspace lint coverage, use `#![forbid(unsafe_code)]`.
- Prefer standard-library safe APIs, checked conversions, slices and iterators. Use maintained safe bindings for GTK, SQLite, OS services and device protocols. Review new dependencies and enable only needed features. The workspace lint covers first-party code, not dependency internals.
- If an approach requires unsafe code, choose a safe API or redesign that boundary. Document any remaining blocker and continue independent work.

## Keep code readable and reusable

- Give each module one responsibility. Aim for at most 250 lines per hand-written Rust file. Split by cohesive behavior when a file grows. Keep closely related invariants together.
- Use descriptive domain names such as `ChannelId`, `ObservedState` and `PendingCommand`. Prefer enums and validated constructors when combinations of flags can represent invalid states.
- Write short functions with clear inputs, outputs and failure modes. Use guard clauses to keep the main path easy to follow. Prefer immutable bindings and narrow scopes.
- Keep items private by default. Use `pub(crate)` for internal interfaces and expose only the public surface callers need. Document public contracts, errors and non-obvious invariants.
- Keep shared rules in one named domain module. Extract common behavior when callers share the same rule and reason to change. Avoid catch-all `utils.rs` files, speculative abstractions and one-line forwarding layers.
- Prefer concrete types and composition. Introduce a small trait at a real substitution boundary, such as a device transport or clock. Keep protocol-specific data inside the adapter.
- Borrow data where practical. Clone when ownership actually crosses a boundary. Avoid cloning to silence the borrow checker and avoid global mutable state.
- Explain why a constraint exists in comments. Remove dead code, commented-out implementations, debug prints and unfinished production paths.

## Respect module boundaries

| Owner | Responsibility |
|---|---|
| Domain | Typed IDs, values, capabilities, state transitions and pure permission rules |
| Daemon and device manager | Authorization, deduplication, queues, dispatch, observation reconciliation and event publication |
| Profiles and adapters | Verified DP mappings, Tuya LAN or cloud translation, transport errors and timeouts |
| Storage | Parameterized SQL, migrations, transaction boundaries and secret references |
| GTK, tray, CLI and web | Parse input, call the application service and render results |
| Automation | Resolve triggers and submit commands through the same authorized service |

**Example** — A new “turn off room” action should resolve the room's channels once, authorize every target and call the existing bulk command service. GTK, CLI and scheduled actions should share that behavior. Keep Tuya DP selection, retries and SQL out of every UI handler.

## Errors, concurrency and physical devices

- Return typed `Result` errors for expected failures. Use `?` to propagate them, preserve causes and add context at boundaries. Reserve `Option` for genuine absence.
- Avoid `unwrap()`, `expect()`, `panic!()`, `todo!()` and `unimplemented!()` in production. Tests may use descriptive `expect()` messages for setup. Handle failed writes and dropped tasks explicitly.
- Keep blocking work off Tokio workers and the GTK main thread. Update GTK objects on the main thread. Never hold a lock guard or SQLite transaction across network I/O or an `.await`.
- Bound queues, retries and timeouts. Give background tasks an owner, cancellation path and shutdown behavior. Serialize writes per physical device.
- Keep observed state separate from requested state. Only a fresh matching report confirms a command. On timeout, reconcile first. Never replay an uncertain LAN action through the cloud.
- Validate each mapping before enabling writes. Unknown properties are read-only. A channel number alone cannot establish its Tuya DP.
- Default to simulators and sanitized fixtures. Only operate real devices when the task explicitly authorizes a live test and identifies the target. Never include live actuation in routine CI.

## Storage, sharing and privacy

- Scope queries, commands, subscriptions and group expansion to the authenticated home and principal. Recheck permissions at dispatch. Reject unauthorized groups before sending any writes.
- Enforce roles in the daemon. Keep household grants separate from Smart Life permissions. Revocation must stop queued actions and subsequent event delivery.
- Store secrets in the OS credential store. Never commit or log device keys, tokens, invitation URLs, private exports or unredacted payloads. Use synthetic values in examples.
- Add forward migrations for released schemas. Test upgrades from populated databases, rollback on failure and cross-home isolation. Update the schema documentation with the change.

## Test and finish

1. For a bug, reproduce it with a failing test first when practical. For a feature, cover success, invalid input and the most consequential failure path.
2. Unit-test pure logic with table-driven cases. Use fake transports and controlled clocks for dropped reports, retries and reconnects. Use temporary SQLite databases for integration tests.
3. Once Cargo manifests exist, run the relevant targeted tests during development. Before handing off Rust changes, run the following from the workspace root.

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

4. Exercise affected optional features explicitly and verify the minimal daemon build when changing dependencies. Use actual package and feature names from the manifests. Do not suppress warnings or disable tests to pass CI.
5. Review the diff for duplication, unrelated edits, secrets and missing tests. For documentation-only changes, check relative links and validate executable snippets where practical.
6. Update affected contracts and check off only demonstrated tasks in [todo.md](todo.md). Report what changed, checks run and any unverified hardware behavior or missing tooling.
