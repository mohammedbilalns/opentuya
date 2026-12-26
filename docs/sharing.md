# Shared home access and network posture

Design decision for section 12 of [todo.md](../todo.md#12-shared-server-and-identity).

## Private network path

- Keep the optional web listener **disabled** on fresh installations.
- Bind only to an explicitly selected private interface (for example a Tailscale or WireGuard address) with HTTPS configured — either direct TLS (`cert_path` + `key_path`) or an explicitly trusted `https://` reverse proxy terminating TLS on the private host.
- Do not expose the web listener directly to the public internet without explicit operator hardening.
- Keep application authentication and per-channel authorization active on the private network; network membership alone never grants home access.

## Host sleep and downtime behavior

- When the always-on Linux host sleeps, suspends, or shuts down:
  - The household web panel and scheduled automations become unavailable.
  - Physical wall switches keep operating normally.
  - Browsers must show an unreachable/sleeping error and must **not** queue commands offline for later replay.
- When the host wakes or restarts:
  - The controller reconciles fresh device state before resuming automations.
  - Clients reconnect with a fresh permission-filtered snapshot.
- If the external OpenID Connect identity provider is unreachable:
  - New web logins fail closed with an explicit `IdpUnavailable` error.
  - Local control over the private Unix socket (`tuyactl` / GTK / Niri shortcuts) continues operating unaffected.
