# NymLite native desktop shell

Rust + egui rewrite of the NymLite desktop client. This workspace is separate
from the legacy Tauri app in `../nym-vpn-app`, which stays runnable until the
native shell reaches feature parity.

**Status: Phase 1 (daemon bridge) complete.** The shell talks to the system
`nym-vpnd` service over its named-pipe gRPC interface and shows live
daemon/tunnel status on the top bar. The map stage and list remain the Phase 0
spike surface until the Connect/Locations screens are built.

## Layout

```text
crates/nymlite-app/
  Cargo.toml
  build.rs                    bakes VPND_COMPAT_REQ from vpnd_compat.toml
  vpnd_compat.toml            required daemon version (>=2026.18.1)
  src/main.rs                 eframe app: top bar + status, map stage, list
  src/bridge.rs               background Tokio thread -> nym-vpnd RPC client
  src/status.rs               daemon/tunnel status mapping + tooltip text
  src/map.rs                  Web Mercator projection, viewport clamp/zoom/pan/
                              fit/animate, country triangulation + hit-testing
  src/theme.rs                NymLite dark palette (from nym-vpn-app/styles.css)
  src/assets/mod.rs
  src/assets/world_countries.rs   generated; 174 countries, 9,897 points
tools/gen-world-rs.mjs        regenerate world_countries.rs from the TS asset
```

The generated map asset comes from Natural Earth 110m admin-0 countries
(public domain), projected by `nym-vpn-app/scripts/generate-world-map.mjs`
(Web Mercator, cropped 84°N..58°S, 1000 units wide). Regenerate with:

```powershell
node tools/gen-world-rs.mjs
```

## Build and run

```powershell
$env:CARGO_HOME = 'C:\ch'
$env:CARGO_TARGET_DIR = 'C:\ta-nymlite'   # keep C:\ta\release untouched
cargo test
cargo build --release
& 'C:\ta-nymlite\release\nymlite-desktop.exe'
```

Renderer: `eframe 0.32.3` + `egui 0.32` with the **glow** (OpenGL) backend,
`earcutr 0.4` for country triangulation. Upstream `egui 0.38.1` was tested
first but its panel/app API differs; 0.32.3 was chosen for the spike. The
`wgpu` backend was measured and rejected: on this machine its DX12 path left a
worker thread spinning at 100% CPU while idle and used ~213 MB working set
(versus 83-102 MB with glow, which idles at 0% CPU).

## Phase 0 gate results

Machine: this Windows desktop (165 Hz display), release build, 1280x800
window, whole app geometry (174 countries, 9,897 vertices, 9,062 triangles)
redrawn every frame.

| Metric | Result |
| --- | --- |
| Pan/zoom frame rate (`--bench`, 2.8x zoom, panning every frame) | 164.8 fps sustained, 165 frames/s; avg 6.07 ms, p95 6.25-6.30 ms, max 6.4-6.7 ms after the 1 s warm-up |
| Idle repaints (`--idle`) | 11 updates in the first 75 ms (font/viewport/scrollbar settle), then none until the harness's close wake at 6 s |
| Idle CPU | 0.00 ms over 4 s after startup |
| Idle memory | 83-102 MB working set, ~192-203 MB private |
| Launch to window handle | 17-45 ms over 4 runs |
| First egui update | 1-2 ms after `app::new` |
| Release exe | 4.74 MB (single binary, no WebView2) |
| Unit tests | 4/4: projection constants, zoom anchor, clamp, hit-tests for US/FR/AU/JP/KE |

Baseline for comparison: the legacy Tauri `NymLite.exe` used 53.9 MB working
set itself but also ran 12 `msedgewebview2.exe` processes (~770 MB working set
combined); `C:\ta\release` was 6 files / 22.4 MB with a 17.6 MB exe.

### Reproduce the measurements

```powershell
# sustained pan: prints per-second frame stats, exits by itself
& 'C:\ta-nymlite\release\nymlite-desktop.exe' --bench 6

# idle: prints update timestamps/count, closes after N seconds; sample CPU
# externally with Get-Process while it runs
& 'C:\ta-nymlite\release\nymlite-desktop.exe' --idle 6
```

`--bench` and `--idle` are spike diagnostics, not part of the app UI.

## Phase 1 gate results

Bridge design: `nym-vpnd-bridge` OS thread runs a current-thread Tokio runtime
and uses `nym_vpn_proto::rpc_client::RpcClient` (the same client crate the
legacy Tauri backend used). Per session it connects to the named pipe, fetches
`get_info`, `get_config`, `get_tunnel_state`, `get_account_state`, then
follows `listen_to_events`. Each event is forwarded to the UI over an
`mpsc` channel and wakes egui with `Context::request_repaint()`; there is no
polling timer in the UI. A dropped stream or a failed connection turns into a
`Down` state and the bridge reconnects after 2 s (the legacy
`VPND_RETRY_INTERVAL`), or immediately when Retry is clicked. The daemon
version is checked with semver against `vpnd_compat.toml` (`>=2026.18.1`),
baked in at compile time by `build.rs`.

Status mapping is ported from `nym-vpn-app/src/App.tsx` `statusInfo` and
`src/lib/errors.ts`:

| Daemon / tunnel | Tone | Label | Detail |
| --- | --- | --- | --- |
| No answer yet | warn | Starting… | Checking service (pulsing) |
| Pipe unreachable | err | Service offline | nym-vpnd is not reachable (+ Retry) |
| Pipe refused auth | err | Service refused | Authentication denied (+ Retry) |
| Version below requirement | warn | Version mismatch | Daemon {version} needs {requirement} |
| Connected | ok | Service connected | daemon v{version} · {network} |
| `Disconnected` | ok | Service connected | daemon v{version} · {network} |
| `Connecting`, retry 0 | warn | Connecting… | Establishing the tunnel · … (pulsing) |
| `Connecting`, retry > 0 | warn | Reconnecting… | Retry attempt N · … (pulsing) |
| `Disconnecting` | warn | Disconnecting… / Reconnecting… | Closing the tunnel · … (pulsing) |
| `Offline` | warn | Reconnecting… / Offline | Waiting for the network… / No network connection |
| `Error(reason)` | err | Connection failed | legacy `describeTunnelError` text · … |

Measured against the running `nym-vpnd` service (daemon
v2026.18.1, mainnet, existing account, tunnel already connected):

| Metric | Result |
| --- | --- |
| Live session (`--idle 9 --trace`) | pipe connected within the first frame (first update 2 ms after `app::new`); info/config/tunnel/account snapshot applied by the second update (~35 ms); top bar shows `Connected — Tunnel active · daemon v2026.18.1 · mainnet` |
| Idle repaints with bridge attached | 10 updates in the first 78 ms (startup settle + bridge snapshot), then none until the harness close at 9 s |
| Idle CPU with bridge attached | 0 ms over 4 s |
| Idle memory with bridge attached | 83.7 MB working set, 191.4 MB private |
| Release exe | 6.33 MB single binary (was 4.74 MB; +nym-vpn-proto/tonic/tokio) |
| Unit tests | 12/12: 4 map tests + 8 status tests (starting, down/refused, version mismatch, connected, connecting/retry, disconnecting actions, offline, error text) |

The pulsing status states (Starting…, Connecting…, Reconnecting…, Offline with
reconnect) request a repaint every 50 ms while active; settled states request
none. No daemon stop/restart was exercised during the gate because it needs
elevated service control; the down/refused/mismatch paths are covered by unit
tests and the Retry button just calls `Notify::notify_one` on the bridge.

Reproduce the live check:

```powershell
& 'C:\ta-nymlite\release\nymlite-desktop.exe' --idle 9 --trace
```

`--trace` (or `NYMLITE_TRACE=1`) prints bridge connects/events and status
transitions to stdout.

## Phase 1b (Track B) gate results: lockdown mode

Small core patch in `nym-vpn-core`, no engine rebuild:

- New persisted `lockdown_mode` setting (`VpnServiceConfig` in
  `nym-vpn-lib-types`, `config/v17.rs`, older config versions default it to
  `false`), exposed over gRPC as `VpnServiceConfig.lockdown_mode = 39` and
  `SetLockdownMode`, and selectable from the CLI:
  `nym-vpnc lockdown get` / `nym-vpnc lockdown set on|off`.
- `TunnelSettings.lockdown_mode` with a `LockdownMode` diff field. Toggling it
  does not reconnect an active tunnel and is delivered immediately (not on the
  1 s settings throttle) so enabling lockdown and disconnecting straight away
  cannot leave an unprotected window.
- `DisconnectedState::enter`, `OfflineState::enter(reconnect=false)` and the
  explicit `Disconnect` while offline apply the existing blocked firewall
  policy when lockdown is on, allowing only cached resolved API endpoints;
  without cached endpoints it blocks everything and pauses API/discovery work.
  Switching lockdown off applies `reset_firewall_policy`, resumes networking
  and re-enables geo-location immediately (the offline recovery escape hatch).
- `OfflineState::enter(reconnect=true)` keeps its existing empty-endpoint
  block regardless of lockdown. `ErrorState` stays blocked independently of
  lockdown (pre-existing behaviour); its `BlockedPolicyParameters` helpers are
  now shared with the other states.
- `TunnelStateMachine::spawn` starts the firewall with
  `InitialFirewallState::Blocked(vec![])` when persisted lockdown is on, so a
  daemon (re)start under lockdown is blocked from process start until the
  state handlers replace the policy. `ConnectingState` then applies its
  normal policy (default DNS servers allowed, cached API endpoints if any) so
  Connect works from a cold-start block with no cached endpoints.
- Graceful shutdown in the desktop disconnected/offline/error handlers resets
  the firewall before the `Firewall` is dropped. Without this, dropping an
  active blocked policy makes winfw install persistent boot-time `BlockAll`
  filters and stop the machine's networking; after the reset, stopping the
  service leaves no persistent WFP objects (hard crashes still just drop
  session filters).

Core build/test results:

| Check | Result |
| --- | --- |
| `cargo build -p nym-vpnd -p nym-vpnc --release` | clean (no warnings/errors); `nym-vpnd.exe` 73,330,176 bytes SHA256 `CB407133...E21A7AB`, `nym-vpnc.exe` 9,314,816 bytes SHA256 `06A5A69A...5BC15B0` |
| `cargo fmt -- --check` (`nym-vpn-lib`, `nym-vpn-lib-types`, `nym-vpn-proto`, `nym-vpnd`, `nym-vpnc`) | clean |
| Core unit tests | `nym-vpn-lib` 127 passed (21 in `service::config`, including new `test_service_config_lockdown_mode_persists`), 1 ignored; `nym-vpn-lib-types` 23 passed; 150 total |
| Installed | rebuilt `nym-vpnd.exe` + `nym-vpnc.exe` in `C:\Program Files\NymLite` (previous binaries kept as `*.bak-*`), service Running as SYSTEM |

Live gate script `%TEMP%\opencode\nymlite-trackb-gate.ps1` (run elevated,
transcript in `trackb-gate.log`, 73/73 checks passed, `GATE_OK`):

| Scenario | Result |
| --- | --- |
| Baseline disconnected, lockdown off | clearnet `https://1.1.1.1` 301 in 109 ms; `api.ipify.org` 200, public IP 73.232.223.125 |
| `lockdown set on` while disconnected (fresh daemon, no cached endpoints) | CLI `on`, config `true`; clearnet curl exits 7 with HTTP 000 in 9 ms (WFP reject); hostname curl blocked; daemon RPC still answers `Disconnected` |
| `lockdown set off` while disconnected (escape hatch) | CLI `off`, config `false`; clearnet curl 301 in 118 ms |
| Connect with lockdown on (no cached endpoints) | reaches `Connected` in ~11 s; clearnet through tunnel, exit IP 50.118.225.214; lockdown remains on |
| Disconnect with lockdown on (cached API endpoints) | returns to `Disconnected`; clearnet curl exits 7 in 9 ms (stays blocked); RPC works; `lockdown set off` unblocks (301 in 104 ms) |
| Graceful `Stop-Service` while lockdown on (twice) | service stops and process exits; clearnet immediately open (301 in 96-98 ms), no persistent WFP block |
| Restart with persisted lockdown on | new PID, CLI/config still on; blocked from cold start (curl exit 7 in 10 ms before any connect) |
| Connect from cold-start block, no cached endpoints | reaches `Connected` in ~11 s (default DNS allowed by connecting policy); clearnet works, exit IP 185.246.188.219; disconnect blocks again; `lockdown set off` unblocks (301 in 100 ms) |
| Final state after gate | service Running (new binary), `Disconnected`, lockdown off, config `false`, clearnet open |

## Manual check list

Phase 0 map checks:

- Drag pans, wheel zooms at the cursor, double-click zooms 1.8x, `+`/`-`/`0`
  and arrow keys work; zoom is clamped to 0.5x..2x per wheel event and at
  most 10x deep (100 map units visible).
- Hovering a country highlights its fill and outline and shows a name tooltip;
  clicking selects it; `Esc` clears the selection.
- Clicking a country row in the side list frames it with a 240 ms eased camera
  move; the "2k rows" toggle swaps the 174 real rows for 2,000 synthetic rows
  (both go through `ScrollArea::show_rows`).
- "Animate" forces continuous repaint so live CPU/fps can be read; with it off
  and the mouse still, CPU drops to zero.
- Map, list, top bar and status bar are arranged with egui panels; no HUD
  overlaps the map stage.

Phase 1 bridge checks (still open):

- Top bar right side: coloured status dot, label, hover tooltip with full
  detail, Retry link when the daemon is unreachable.
- With the tunnel connected the pill reads "Connected" (green, steady); toggle
  the tunnel from the legacy client or NymVPN CLI and watch it transition
  through Connecting/Disconnecting to Service connected.
- Stop the `nym-vpnd` service (elevated `Stop-Service nym-vpnd`): the pill
  should switch to "Service offline" with a Retry link, then recover on its own
  within 2 s of starting the service again.
- View controls (Fit / − / + / zoom readout) and the Hover a country label sit
  left of the status pill; spike diagnostics (List, 2k rows, Animate, update
  and frame-time readouts) moved to the bottom status bar.

## Next phase

Phase 1b (Track B), lockdown mode in `nym-vpnd` with the `set_lockdown_mode`
RPC and `nym-vpnc lockdown get|set on|off` escape hatch, is complete and
verified live (see "Phase 1b (Track B) gate results" above). Next is Phase 2:
the Connect and Locations screens on top of the same bridge (`selectNode`,
class filters, US region shorthands, random-gateway regions), followed by
Settings, Onboarding, startup with Windows, and auto-connect. The native UI's
bridge does not expose lockdown yet; the Settings screen and bridge will gain
it alongside the other settings.
