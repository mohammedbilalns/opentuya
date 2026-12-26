# Rust smart home controller for Linux

[Architecture](archtecture.md) · [Database](db.md) · [Implementation checklist](todo.md)

**First milestone** — Control one Aziot eight-channel module from a Rust CLI, watch a wall-switch change appear on screen and repeat with internet disconnected. Keep the existing Smart Life pairing intact.

## 1. What the first release should do

A household member should be able to open a native Linux window, find a room, switch a light and see whether the device confirmed the change. The owner should be able to close the window, use a Niri shortcut to turn off selected lights, and see exactly which channels failed.

Start on Arch Linux with Niri and Wi-Fi modules already paired in Smart Life. The target installation has two eight-channel modules and one two-channel module. Three physical devices should yield **18 independently named controls** if the hardware checks pass. A master switch is a separate capability and never counts as another channel.

| Release | User outcome | Exit test |
|---|---|---|
| M0 · Feasibility | Know which switches can be controlled locally | Capture a redacted profile and demonstrate a confirmed command plus a manual state change |
| M1 · Personal controller | Control rooms and groups without internet | Exercise all verified channels, restart the service and recover fresh state |
| M2 · Linux desktop | Use GTK, keyboard shortcuts and the tray | Close the window and operate the same group from the CLI |
| M3 · Shared home | Grant a family member access from a phone | Share one light, deny a second and revoke the active session |
| M4 · Optional Tuya Cloud | See authorized accounts, homes and supported functions | Show a capability report for each account and preserve local control during an outage |
| M5 · Automations and distribution | Run scheduled scenes and install updates | Survive suspend, missed schedules, upgrades and a tested restore |

M3 and M4 are independent. Investigate cloud access during M0. Ship M1–M3 even if native Smart Life invitations remain unavailable.

## 2. Hardware feasibility

The [Tuya Local device list](https://github.com/make-all/tuya-local/blob/main/DEVICES.md) includes Aziot multi-switches. The [published profile change](https://git.karlykov.ru/yuriy/tuya-local_sanctioned/commit/0e66398d887ec3def560e75c9b47c85f598d7571) gives a useful starting point for product `xs4fwrqy9rxg5tak`. A Tuya data point (DP) is a numbered device property. A switch number and its DP can differ.

| Physical control | Candidate DP | Verification |
|---|---|---|
| Channels 1–6 | 1–6 | Check each boolean transition independently |
| Channel 7 | 141 | Check both edges and confirm no other channel changes |
| Channel 8 | 171 | Confirm the property exists on this variant |
| Master | 13 | Keep disabled until a separate, intentional test |

DPs 7 and 8 in this profile represent timers. Do not infer the mapping from channel order. The unusual mapping could explain the six-channel scene limitation, but the cause remains unverified. Profile the two-channel module independently.

1. Import credentials for an owner-authorized test module. Start with a read-only status snapshot.
2. Operate each known safe load individually and compare before and after reports. Record model, firmware, data type, DP and observed effect.
3. Test an explicit on/off command on one light. Compare the device report, the physical load and Smart Life.
4. Repeat with WAN disconnected and LAN active. Record any interference when the phone app is open.
5. Keep unmatched channels visible in a read-only inspector. Mark the module partially supported if verification fails.

## 3. Home sharing

**Household sharing** is the default. One always-on Linux service keeps the device credentials. A member accepts an expiring invitation and uses a responsive web panel. Permissions apply per home, down to individual channels. Only the server needs a connection to the devices. If the host sleeps, the panel and scheduled actions are unavailable.

**Smart Life sharing** is an optional integration. Tuya documents [home and member operations](https://developer.tuya.com/en/docs/cloud/smart-home-basic-service?id=Kconis1yii4be) and requires an [account schema for adding members](https://developer.tuya.com/en/docs/cloud/83bc26c9d3?id=Kawfjf96h07rc). Verify the chosen project's actual authorization with a test home. Enable each operation separately. Local invitations change only local permissions.

For Indian and UAE accounts, keep separate credentials, endpoints, home identifiers and capability reports. A unified dashboard can show both authorized profiles. [Regional restrictions](https://support.tuya.com/en/help/_detail/Keojah28ej8ka) may prevent a native cross-region invitation. Explain the restriction and keep the two memberships independent.

## 4. Delivery estimate

These are planning estimates for one developer working full-time with hardware available. Re-estimate after M0.

| Work | Estimate | Main uncertainty |
|---|---:|---|
| M0 | 2–4 days | Local keys, firmware and reported DPs |
| M1 | 5–8 days | Reconnects and partial command failures |
| M2 | 4–7 days | Wayland integration and accessibility |
| M3 | 6–10 days | Identity, revocation and phone onboarding |
| M4 | 4–8 days of engineering | Provider approvals and API entitlements can take longer |
| M5 | 5–9 days | Scheduling semantics and clean installs |

The first personal desktop build is roughly 11–19 developer days. Native cloud enrollment, hardware purchases and maintenance are outside that estimate.

## 5. Lightweight targets

Measure a release build on the target laptop with three modules. Record hardware, software versions, power mode and network conditions. Treat these as targets until measured.

| Metric | Initial target | Measurement |
|---|---:|---|
| Daemon idle RSS | ≤ 25 MiB | Median over 10 minutes after warm-up, cloud and web off |
| Desktop RSS | ≤ 90 MiB | Window open with all 18 controls visible |
| Daemon idle CPU | < 1% of one core | Average over the same 10 minutes |
| Local confirmation | p95 ≤ 250 ms | Time from accepted request to matching device report across 100 safe operations or simulated equivalents, reported separately |
| Recovery | ≤ 30 seconds | Time from restored LAN reachability to a fresh status report |

Prioritize accurate state and correct permissions over a lower memory number. Never cycle physical relays rapidly for a benchmark.

## 6. Scope and reference implementations

Keep pairing, firmware updates and factory resets in the vendor app for the first release. Defer camera streaming, locks, motorized shutters, billing and additional protocols. Review individual licenses before copying code or profiles.

| Reference | What to learn or reuse |
|---|---|
| [Rustuya](https://github.com/3735943886/rustuya) | Evaluate the Tokio driver, discovery, connection events and raw DPs |
| [TinyTuya](https://github.com/jasonacox/tinytuya) | Use an authorized `devices.json` export and compare readings during development |
| [Lilac](https://github.com/tuliocll/lilac) | Study desktop onboarding, room navigation and tray shortcuts |
| [Tuya Local](https://github.com/make-all/tuya-local) | Compare profile variants, optional properties and re-pairing behavior |
| [Home Assistant Tuya](https://www.home-assistant.io/integrations/tuya/) | Compare QR onboarding and capability gaps |
| [Tuya Device Sharing SDK](https://github.com/tuya/tuya-device-sharing-sdk/issues/4) | Investigate independent client registration before offering QR login |

Start with [the feasibility checklist](todo.md#01-hardware-and-access). A successful outcome is a working local controller even if every cloud operation remains disabled.
