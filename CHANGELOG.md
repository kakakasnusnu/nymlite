# Changelog

## v0.1.0

First public release of NymLite, the native Rust/egui desktop client for the Nym daemon.

- Connect screen with live route map, paced connection progress, watchdog restart, and contextual error recovery (including pre-flight slow-gateway hints).
- Unexpected-drop auto-reconnect with capped backoff; daemon-side killswitch behaviour during connecting/error states, plus optional Lockdown mode.
- Locations: wrap-around world map, graticule, country/region/gateway selection, favorites and pinned gateways, collapsed-region and preference persistence, search with auto-open and clear button.
- Refresh: country rotation avoiding the current exit and 24-hour reuse, with optional history reset.
- Settings: searchable surface over the full daemon config — connection, DNS, privacy, split tunneling, SOCKS5, autostart, and a local-logs viewer. Always-on killswitch indicator row.
- First-run daemon setup: a NymLite-patched `nym-vpnd` payload (built from the in-repo `nym-vpn-core`, with Lockdown mode and datacenter exit class) is bundled in the executable. If the service is missing, one click (plus a single UAC prompt) verifies every file by SHA-256 against the embedded manifest, re-hashes the staged files inside the elevated installer, then installs only the daemon service — no download and no official Nym GUI app, ever. The daemon authenticates its client by install location and fails closed.
- Detailed local audit logging (config changes, tunnel transitions, command outcomes, settings changes/rollbacks, Refresh picks, Locations applies).
- Tray integration, single-instance window, screen-optimal launch geometry.
