# NymLite native desktop shell

Rust + egui rewrite of the NymLite desktop client. This workspace is separate
from the legacy Tauri app in `../nym-vpn-app`, which stays runnable until the
native shell reaches feature parity.

**Status: Phase 3 (Locations screen) complete.** The shell talks to the
system `nym-vpnd` service over its named-pipe gRPC interface, renders the full
Connect screen (route map, route cards, timer, mode toggle, live status) and
the full Locations screen (Map/List views, search and gateway-class filters,
map pan/zoom/dots/details rail, regions accordion, staged draft + Apply bar),
and sends UI commands (connect, disconnect, mode, node/config operations) to
the daemon over the bridge command channel. Settings/Onboarding remain Phase 2
placeholders.

## Layout

```text
crates/nymlite-app/
  Cargo.toml
  build.rs                    bakes VPND_COMPAT_REQ from vpnd_compat.toml
  vpnd_compat.toml            required daemon version (>=2026.18.1)
  src/main.rs                 thin entry point / module declarations
  src/app.rs                  app state, screen router, top bar, bridge actions,
                              diagnostics (--bench / --idle / --trace)
  src/bridge.rs               background Tokio thread <-> nym-vpnd RPC client,
                              command channel + events
  src/status.rs               daemon/tunnel status mapping + tooltip text
  src/nodes.rs                node/tunnel/route helpers, exit rotation, locations
                              selection/filter/region/draft helpers, tests
  src/flags.rs                baked country flag atlas
  src/icons.rs                vector icon set
  src/map.rs                  Web Mercator projection, viewport clamp/zoom/pan/
                              fit/animate, country triangulation + hit-testing
  src/theme.rs                NymLite dark palette (from nym-vpn-app/styles.css)
  src/screens/                connect.rs (full) + locations.rs (full) +
                              settings/onboarding placeholders
  src/widgets/                reusable widget kit (badges, buttons, inputs,
                              lists, popovers, segmented, toggles, tooltips)
  src/assets/mod.rs
  src/assets/world_countries.rs   generated; 174 countries, 9,897 points
  src/assets/flags_atlas.png      generated 64x64-tile flag atlas
  src/assets/flags_gen.rs         generated atlas metadata + PNG bytes
tools/gen-world-rs.mjs        regenerate world_countries.rs from the TS asset
tools/gen-flags.py            regenerate flags_atlas.png / flags_gen.rs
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

## Phase 2 gate results: module split, command bridge, widget kit, Connect

Bridge command channel: the UI sends `bridge::Command`s (connect, disconnect,
mode, entry/exit/class, LAN, IPv6, ad-blocking, conflict detection, bridge
mode, lockdown, auto-connect, gateway/recent lists, account refresh) over an
unbounded Tokio channel; the single `nym-vpnd-bridge` thread executes each
against its own `RpcClient` and returns `BridgeEvent::CommandResult { id,
command, result }`. No RPC runs on the UI thread. Offline commands are answered
with `Service offline` while the 2 s reconnect / Retry loop continues.

Connect screen (`src/screens/connect.rs`): route map framed on the entry/exit
markers (`view_for_points`, 240 ms camera ease), dashed gradient route arc
(flow animation while connected), overlapping-marker nudge, clickable entry/exit
pins and route cards with flags, class/Pinned/only badges, error banner, live
state dot/subtitle/timer (`hh:mm:ss` / `mm:ss` from normalized
`connectedAt`), Connect/Disconnect CTA with spinner, and WireGuard/Mixnet
segmented control. Top-bar Refresh implements legacy `refreshExit`: random
eligible country, skips current and countries used within 24 h, restores the
saved exit-class flags then sets the country exit, with a spinner and matching
notices. Repaints: 1 Hz timer only while connected on the visible Connect
screen; ~20 fps only for pulsing states/in-flight spinners; otherwise zero
steady repaints.

| Check | Result |
| --- | --- |
| `cargo test` | 42/42 passed (bridge 10, app 6, map 5, nodes 12, status 8, flags 1) |
| `cargo fmt --check` | clean |
| `cargo build --release` | clean; `C:\ta-nymlite-w1\release\nymlite-desktop.exe` 7,905,792 bytes |
| Idle (`--idle 8 --trace`, daemon attached, disconnected) | 46 updates, all startup + one-time 240 ms map framing; 0 further repaints until close; 0 ms CPU over 3 s after startup; 96.6 MB working set |
| Unit coverage | projection/framing, markers/routes/class badges, tunnel labels/dots/actions, duration/relative-time formatting, exit rotation skip/cooldown/random, status semantics, flag atlas decode, bridge queue/labels/retry |

Build/run in this worktree used `CARGO_TARGET_DIR='C:\ta-nymlite-w1'` from
`nymlite-desktop/`.

### Phase 2 manual checks (UI, no screenshots)

- Connect screen opens with the map framed to the configured entry/exit route;
  the dashed arc connects the entry (green) and exit (violet) pins; overlapping
  markers nudge apart; clicking a pin or route card opens Locations with that hop.
- Route cards show country flags, "Entry/Exit", "Change", city/gateway detail,
  and Pinned / Residential / Datacenter / "only" badges where applicable.
- State head shows dot tone/pulse, label, subtitle and (only while connected)
  clock timer in `mm:ss` / `h:mm:ss`; error state shows the danger banner with
  "Could not establish the tunnel." and legacy error text.
- Connect/Disconnect button changes start/stop style, label, spinner and
  disabled rules while commands are in flight; connecting/disconnecting/offline
  status dots pulse.
- WireGuard/Mixnet segmented toggle updates the daemon mode, reloads gateways
  for the new mode and swaps route summaries; the active mode highlights.
- Top bar left Refresh spins and changes to "Changing…", picks a fresh exit
  country (never current or used within 24 h), shows the success notice, and
  restores the class-filter flags; repeated clicks cycle through eligible
  countries until the cooldown warning appears.
- Top bar right status pill/tooltip and Retry work; while connected the timer
  ticks once per second only on the visible Connect screen, and any other screen
  or disconnected state idles at 0% CPU.

## Phase 3 gate results: Locations screen

`src/screens/locations.rs` ports `nym-vpn-app/src/screens/Locations.tsx`
onto the Phase 2 bridge and widget kit. Pure selection, region, filter and
draft logic lives in `src/nodes.rs` so it can be unit-tested without egui.

**Persistence deferral (accepted deviation):** disk persistence of the
Locations view mode, exit-class preference and client-region marks is deferred
to a later phase (legacy stored them in `localStorage`). Restarting the app
resets them: view mode returns to Map, class preference follows daemon config,
and client region marks are cleared. The staged draft is in-memory only too.

- **Page controls**: title/subtitle (Entry/Exit wording), right-aligned
  Map/List and Entry/Exit segmented toggles (hop rightmost), search field,
  Gateway class segmented filter
  (`Any`/`Residential`/`Datacenter`), `?` HelpTip with the legacy ASN/class
  text, Residential/Datacenter count chips over the unfiltered list, and an
  error banner with Retry when no gateway list is loaded.
- **Map view**: pan (drag), wheel zoom at cursor, double-click 1.8x zoom,
  keyboard `+`/`-`/`0`/arrows, Automatic/Random pills, legend, zoom/Fit HUD
  with percent readout, available-country highlighting, hover/selected
  country outlines, class-colored country dots sized by gateway count,
  loading/empty overlay with `Show all gateways`, and the persistent 380px
  details rail (`Explore locations` empty state, country panel with flag,
  whole-country pick, sub counts and close, region/gateway body, Apply bar).
- **List view**: full-width scrollable country rows with expand chevron,
  flag/name whole-country pick, Active/Staged badges, class-mix chips,
  filtered count, inline region/gateway detail cards and the Apply bar footer.
- **Regions**: gateways grouped by `location.region || city || "Other"`.
  Header click only expands/collapses (expanded by default); a separate
  target button stages the region. Exact US states (`US`, not `Other`, and
  every unfiltered gateway in the group has `location.region == name`) use
  the native daemon `Region` node. Every other region (non-US, city groups,
  `Other`) resolves at Apply to a random gateway from the region's filtered
  group (current class filter + search), pinned as a gateway with an
  in-memory `ClientRegionMark { gateway_id, country_code, region }`; an empty
  candidate list shows a warning notice and keeps the draft. While the active
  gateway matches the mark, the region header and gateway row both show
  Active.
- **Draft + Apply**: country/dot, gateway row, region target and
  Automatic/Random clicks only stage an in-memory `DraftState`; nothing is
  sent to the daemon until Apply. The Apply bar shows the legacy selection
  summary, Cancel, and Apply / Apply & reconnect (`connected`/`connecting`),
  and stays reachable in List view even when search/filter yields zero groups
  (empty state) while a draft is staged. Entry/Exit hop switches or clicking
  the already-active hop clear the draft; drafts survive Map↔List; dependent
  apply commands are sent one at a time (second only after the first succeeds,
  aborting the chain on the first error); a failed apply rolls back only the
  uncommitted portion(s) of the optimistic config (a command already accepted
  by the daemon stays until the authoritative config arrives) and keeps the
  draft. Rollback is skipped only when an authoritative daemon config event
  arrived while the request was in flight (an explicit config revision counter
  bumped solely in `apply_config`, including equal-valued configs), never for
  in-place optimistic UI mutations. While an apply is in flight the Gateway
  class control, hop switch, mode change and cross-screen hop jump are blocked
  (hop/mode clicks surface a notice); bridge session reset restores in-flight
  config and keeps the draft. Exit commands follow legacy order: explicit
  gateway/random = node first then `SetExitClass(Any)`; automatic/country/region
  = saved class first then node. Class changes are browse-only while the exit
  is pinned or random. Nothing is persisted to disk this phase (view mode,
  draft, exit-class preference and client region marks are in-memory only; see
  the persistence deferral note above).
- **Repaints / pulse deviation**: no timers or continuous animations on
  Locations. The spinner schedules a 50 ms repaint only while the gateway list
  is loading; dots use a static current ring instead of the legacy CSS-style
  infinite ping. The legacy active-connection pulse is also omitted: the only
  existing 1 Hz repaint driver runs on the visible Connect screen, and adding a
  timer here would introduce steady repaint pressure. Otherwise the screen
  repaints only on input or bridge events.
- **Derivation cache**: country groups, filtered gateway indices, class counts
  and country-name lookups are cached by gateway-list generation, mode, hop,
  class preference and normalized query; gateways are borrowed by index rather
  than cloned per frame. A gateway-list `CommandResult` bumps the generation
  and a production-path test drives the real `handle_command_result`/bridge
  event seam to assert the replaced list re-derives new country groups.

| Check | Result |
| --- | --- |
| `cargo test` | 66/66 passed (bridge 10, app 6, map 5, nodes 19, status 8, flags 1, locations 16, popovers 1) |
| `cargo fmt --check` | clean |
| `cargo build --release` | clean; `C:\ta-nymlite-w2\release\nymlite-desktop.exe` 8,415,744 bytes |
| Unit coverage | selection keys/conversions, region grouping + US-state native detection (including Other/city fallback and mixed groups), class rules/search/filter/counts, dot class/size, draft staging/liveness, sequential apply command ordering + abort on first failure, per-portion rollback on partial success, class toggle during in-flight apply (both fail -> exit reverts + draft stays live), authoritative config revision bump blocks rollback (different and equal values), hop switch blocked during in-flight apply with notice and `applying` kept in sync, client region mark lifecycle (including pin success + class failure), browse-only class filter, bridge reset rollback, derivation cache reuse/invalidation plus production-path gateway-list CommandResult refresh, empty-state Apply bar actions, HelpTip hover/focus/real pointer click (open, second click closes) and Escape/outside-click dismissal while pinned |
| Idle repaint policy | no steady repaint: Locations has no timer/animation; only `loadingBlock` schedules 50 ms repaints, otherwise input/bridge events only; active-connection dot pulse is a documented visual deviation |

Build/test in this worktree used `CARGO_HOME='C:\ch'` and
`CARGO_TARGET_DIR='C:\ta-nymlite-w2'` from `nymlite-desktop/`.

### Phase 3 manual checks (UI, no screenshots)

- Top bar Locations opens with Map selected, Exit hop default, search/class
  controls, count chips and help tip; Map↔List and Entry↔Exit toggles update
  the subtitle/selected states; clicking the already-active hop clears a
  staged draft; a draft survives Map↔List; the `?` help tip opens on hover,
  keyboard focus (Tab) and click, pins on click, closes on a second click or
  Escape, and closes on an outside click even while pinned.
- Search by country name/code, city, region, gateway id/name or ASN filters
  countries and gateway rows; class filter hides Unknown gateways under
  Residential/Datacenter; counts stay unfiltered; clearing filters from the
  empty-state button resets search and class to Any.
- Map: drag pans, wheel zooms at cursor, double-click zooms 1.8x, `+`/`-`/
  `0`/arrows work, zoom controls disable at limits, hover highlights
  available countries, clicking a highlighted country or dot opens the rail
  panel and stages the country, Automatic/Random pills stage and clear their
  active state, Esc closes the rail panel (and list row detail in List view).
- Rail/list regions: clicking a region header only collapses/expands; the
  target button stages the region; US states apply as native Region nodes;
  non-US/city/Other regions pick a random filtered gateway at Apply and show
  Active on both region header and pinned gateway row while active; applying
  a region with no matching filtered gateways warns and keeps the draft.
- Apply bar appears only with a draft; Cancel clears it; disconnected shows
  Apply, connected/connecting shows Apply & reconnect; Apply sends the
  expected command order one command at a time (a failed first command aborts
  before the second is sent), success clears the draft and updates
  Active/Staged state, failure shows a danger notice, restores the previous
  selection unless a newer daemon config event arrived, and keeps the draft;
  in List view with zero search/filter results the Apply bar stays visible so
  Cancel/Apply/Apply & reconnect remain reachable; class filter changes do not
  touch daemon flags while a gateway/random exit is active (browse-only) and
  do while automatic/country/region.
- No disk persistence this phase: restarting the app resets view mode to Map,
  exit-class preference to daemon config, and client region marks to none;
  the active-connection dot keeps its static ring (pulse omitted to avoid idle
  repaint); idle CPU remains 0% with no loading overlay.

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

Phase 3 (Locations screen) is complete (see "Phase 3 gate results" above).
Phase 4 (Settings + Onboarding) remains: the bridge already exposes the
settings/lockdown/auto-connect commands; Phase 4 adds account RPCs and the
real Settings/Onboarding screens. Locations disk persistence (view mode,
exit-class preference, client region marks) is intentionally deferred beyond
this phase.
