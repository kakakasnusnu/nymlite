# NymLite native desktop — handoff for Hermes orchestration

Updated: 2026-12-22 (late night)
Repo: `C:\Users\kiwi\Documents\Default Project`
Branch / HEAD: `nymlite/native-shell` (post-Wave-5 rounds committed on top of `29ae5e0`)
Worker model: `opencode-go/deepseek-v4.1-flash#high` for ALL OpenCode build and
reviewer runs (owner directive). The orchestrator (Hermes) never edits project
code; it plans, launches OpenCode runs in worktrees, verifies gates, merges, and
reports.

## What this project is

NymLite is a Windows-only fork of `nym-vpn-client` (`nym-vpn-v2026.18.1`) with:

- a patched Rust daemon/core (`nym-vpnd` / `nym-vpn-core`), and
- a new lightweight native Rust + egui desktop shell under `nymlite-desktop/`.

The legacy Tauri app in `nym-vpn-app/` stays runnable, untouched, as fallback and
visual reference. Cutover is COMPLETE (binary is `NymLite.exe`); legacy
retirement (deleting `nym-vpn-app/`, its CI/build entries, doc updates, legacy
Run-value cleanup) is DEFERRED until the owner's manual sign-off. The full
retirement plan is in `nymlite-desktop/README.md` — do not delete anything before
sign-off.

## Ground truth files

- `nymlite-desktop/README.md` — status, architecture, per-wave gate history,
  manual verification checklists, retirement plan.
- `nymlite-desktop/crates/nymlite-app/src/` — the native shell.
- `NYMLITE.md` — feature/project notes.
- Legacy UI reference (READ-ONLY): `nym-vpn-app/src/screens/*.tsx`,
  `nym-vpn-app/src/store/app.ts`, `nym-vpn-app/src/lib/*`,
  `nym-vpn-app/src/styles.css`, `nym-vpn-app/src-tauri/`.

## Status: ALL WAVES COMPLETE AND REVIEWER-SHIPped

Owner has been verifying UI fixes manually by eye; ask the owner to CONFIRM a
specific fix before treating it as done. No screenshots — the owner verifies.

### Current gate (post-Wave-5 rounds)

- 203/203 tests green, `cargo fmt --check` clean, release build produces
  `C:\ta-nymlite\release\NymLite.exe`.
- Core uniffi checks green (run from `nym-vpn-core/`:
  `cargo check -p nym-vpn-lib-types --features uniffi-bindings`,
  `cargo check -p nym-vpn-lib-uniffi`).
- No `nym-vpn-core` changes since the Phase 4 zeroization work.

### Commit chain (oldest → newest, all on `nymlite/native-shell`)

| Commit | Wave | Content |
|---|---|---|
| `07e9464` | 0–1b | Map spike, daemon bridge, live status, lockdown core patch |
| `aba1e09` → `1ab48d0` | 1 | Phase 2: module split, command bridge, widget kit, Connect screen + review fixes (refresh wedge, snapshot failure, bridge death, command concurrency, mode rollback) |
| `ac90816` → `5faa59f` | 2A | Phase 4: Settings + Onboarding, account RPCs, lockdown, auto-connect + 2 fix rounds (phrase zeroization via `ZeroizingStoreAccountRequest`, closed-set account error codes) |
| `b1fc7ea` → `1fc5948` | 2B | Phase 3: Locations (map/list, staged draft apply, regions) + 2 fix rounds (config_revision rollback guard, apply invariants) |
| `42a9888` + `cb179db` | 2-int | Integration merge + follow-up (exit-class pref rollback, cross-phase class guard, exit-class logic unified) |
| `6d27abc` → `586046d` | 3 | Phase 5: Windows shell (tray, autostart, toasts, single instance, https-only links, startup error screen, logger) + review fixes (window show lifecycle, tray gating, quit semantics, physical-px DPI geometry) |
| `81287b8` | 4-pre | Pre-cutover polish (DPI rescale settle, bounded quit deadline, logger try_lock, hex/octal IPv4 rejection, autostart dual-name compare) |
| `e94a656` | 4-cut | Cutover: `NymLite.exe` rename (mutex alias covers old+new), autostart writes new name, no-WebView2 confirmation, perf sign-off table, retirement plan |
| `99083cf` | 4-fix | Cutover review fixes (maximized DPI settle, autostart auto-upgrade of legacy Run values, best-effort quit Disconnect, docs) |
| `8fae809` | 5 | Wave 5: center-line fix (shared `graticule_lats/lons` helpers, equator + prime meridian removed from both painters), Settings + banner horizontal centering, connect glow gradient, 20 new daemon bridge commands, full settings surface (Two-hop, Custom DNS card w/ 5-server editor, Privacy, Split tunneling w/ clear+re-add chain, collapsed Advanced: netstack/gateway-independence/fronting/transport/mixnet-tuning/geo-exclusion). `min_gateway_vpn_performance` NOT exposed — no proto RPC exists. Friendly error codes: `settings-rpc-failed`, `bridge-transport-disabled`, `dns-too-many-servers`, `dns-empty-server-name` |
| `29ae5e0` | 5-polish | Stray marker line fix (route dashes cleared marker halos), Connect map made fully STATIC (pan/zoom/double-click/keys removed; Locations keeps pan/zoom), polish pass (buttons/segmented inset highlights, input focus borders, legacy pop shadows, settings margins, top-bar spacing) |

### Worktrees under `C:\Users\kiwi\.local\share\opencode\worktree\75c163\`

`brave-wolf` (P2), `misty-river` (P3), `neon-otter` (P4), `lucky-nebula`
(integration), `proud-moon` (P5), `cosmic-tiger` (pre-cutover polish),
`neon-engine` (cutover), `tidy-cabin` (wave 5), `neon-cactus` (wave 5 polish).
Each has its own `CARGO_TARGET_DIR` (`C:\ta-nymlite-w1` … `w7`);
`CARGO_HOME=C:\ch` shared. Long runs: `terminal(background=true, notify=true)`;
if a foreground run dies at 600 s, resume the surviving session with
`opencode run --auto -s <ses_id>` in the SAME worktree. Briefs longer than a few
KB must be passed via a file (`$(cat brief.txt)`) — inline heredocs get
truncated by the shell wrapper (this bit once).

## Architecture (current)

- `crates/nymlite-app/src/main.rs` — thin entry + shell wiring.
- `src/app.rs` — app state, router, top bar, map painting (`paint_grid` uses
  shared `map::graticule_lats/lons`), settings actions (`send_setting`,
  `bool_setting`, `PendingChain` ordered apply chains with per-step rollback,
  config-revision guard).
- `src/bridge.rs` — background thread + current-thread Tokio; UI→daemon command
  channel: ordered execution (pinned future), 10 s per-RPC timeout, reconnect,
  `BridgeExitGuard`, error sanitization (closed-set friendly codes, raw daemon/
  transport text never reaches traces/events/notices), `SessionClient` trait +
  `FakeClient` test double. Commands: Connect/Disconnect, SetMode, Set entry/exit
  point/class, 13 config setters, account ops (AddAccount via
  `ZeroizingStoreAccountRequest` — recovery phrase zeroize-on-drop end-to-end,
  never logged/displayed), gateway lists, split-tunnel/geo-exclusion/stats.
- `src/screens/{connect,locations,settings,onboarding}.rs` — full screens.
  Connect: static map (auto-frame only), route card, markers, CTA. Locations:
  pan/zoom map + list views, staged draft + Apply bar, regions. Settings: all
  daemon-backed rows + DNS/Privacy/Split-tunnel/Advanced cards. Onboarding:
  24-word phrase input with friendly errors.
- `src/shell/` — Windows integration: tray (change-gated menu, state-aware),
  window state persistence (physical px, DPI settle), autostart (HKCU Run,
  legacy-value auto-upgrade), single instance (mutex alias old+new exe name),
  toasts, external links (strict https-only validation), rotating logger
  (panic-hook safe), startup error screen (`NYMLITE_SIMULATE_STARTUP_FAILURE=1`).
- `src/widgets/` — buttons, toggles, segmented, inputs, badges, popovers
  (HelpTip), legacy-styled shadows/inset highlights.
- `src/nodes.rs` `exit_class_from_flags/config` — single unified exit-class
  implementation (Settings delegates to locations' revision-guarded path).

## Invariants that must never regress

1. RPC stays off the UI thread; daemon config events are authoritative over
   optimistic UI state; ordered command chains abort on first failure and keep
   the screen draft; rollback skipped when a newer config event arrived
   (`config_revision` guard).
2. Recovery phrase: zeroize-on-drop through the whole RPC path
   (`ZeroizingStoreAccountRequest`), redacted Debug, never logged/persisted/
   echoed; account errors remap to fixed codes before any trace/event/notice.
3. Idle CPU ~0, repaints only event-driven or bounded while busy/connected-
   visible; no polling threads; tray menu rebuilt only on state change.
4. External links: https-only, no shell interpolation, hex/octal host labels
   rejected. Registry: HKCU only. No secrets in logs.
5. Renderer stays eframe/egui glow — do NOT switch to wgpu.
6. Never stop/restart the nym-vpnd service; never touch `C:\Program Files\NymLite`
   or `nym-vpn-app/`. Exception (owner-authorized): the bridge may *start*
   `nym-vpnd` once at launch when the pipe is unreachable before ever
   connecting (elevated `sc start` via UAC; never on AuthDenied/mid-session
   drops; `NYMLITE_NO_DAEMON_AUTOSTART=1` opts out). Screenshots are
   authorized for verification when the owner asks.

## Open follow-ups (from reviews, non-blocking)

- Done: README status/counts updated (203) and the Connect parity/polish/
  daemon-auto-start/declutter/connect-progress/Locations/refresh-reconnect
  gates recorded in README. Refresh + Locations Apply now auto-reconnect an
  active tunnel (`Command::ReconnectTunnel`, live-verified: exit changed to
  Spain and reconnected without manual action); notices auto-dismiss after
  5s; 24h exit history persists in `locations-prefs.ini` (`exit_history=`);
  Connect map fills the stage width with the shared outline painter; rail
  scroll rows no longer overflow the panel's right border.
- Settings chain tests missing: superseded-rollback-skip, mid-chain bridge-gone,
  DNS step-1 abort; geo-exclusion chain has no e2e test.
- Auto-framing-on-route-change on Connect is untested (pre-seeded route key).
- Live-dash test lacks `!dashes.is_empty()` assertion; overlap test uses synthetic
  2 px geometry instead of the real 1.8% nudge; marker click→open_locations
  untested.
- Split-tunnel support query: no retry on Err (card stays hidden for the session
  after a transient failure).
- `sanitize_setting_error` couples to exact daemon wording (drift degrades to
  generic message; safe but loses specificity).
- Post-ship backlog: WM_DPICHANGED window-proc subclass (mixed-DPI late
  rescale), CI job for nymlite-desktop (incl. windres release gate), disk
  persistence (view mode/class pref/region marks/shell-state beyond geometry),
  uniffi pre-first-poll zeroization window, `connect_client` RPC timeout,
  refresh watchdog margin, keyboard/AccessKit.

## Owner verification model

The owner granted full self-verification (scripted input + screenshots) for
the Connect parity / Locations / polish rounds; all were verified against the
legacy build at 1600×1000 (Connect drag+wheel: 0 differing map pixels;
Locations wheel: identical 400%, double-click 180%). Current build:
`C:\ta-nymlite\release\NymLite.exe` (main checkout `CARGO_TARGET_DIR`).
Launch with `nym-vpnd` Running verified live ("Service connected", no UAC).
Daemon-down auto-start also live-tested with owner permission (service
stopped while disconnected → one UAC → Running → "Service connected");
split-tunnel immediate Add/Remove (notepad.exe) and live Connect/Disconnect
with stage+elapsed progress likewise verified live, agent unaffected.

## If resuming from scratch

1. Read this file + `nymlite-desktop/README.md`; verify branch
   `nymlite/native-shell`, HEAD `29ae5e0` (or newer), `git status --short` clean.
2. Ask the owner which pending verification items passed/failed.
3. Failed items → one OpenCode fix run (brief via file, new worktree,
   `C:\ta-nymlite-w<N+1>`), gate, hard-reviewer, ff-merge, ask owner again.
4. When all UI items are confirmed: run the legacy retirement pass per the
   README plan (owner must explicitly approve deletion of `nym-vpn-app/`).
5. Backlog items are optional; run them only on owner request.
