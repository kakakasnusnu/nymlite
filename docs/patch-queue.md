# NymLite patch queue (vs upstream)

Base import: `2aabda2` — "Upstream nym-vpn-v2026.18.1 (unmodified import)".
Everything in `nym-vpn-core/` after that commit is ours. When moving to a
newer upstream tag: import the new tag as a fresh base, then re-apply
these commits in order (they are written to apply cleanly in sequence),
resolving conflicts in `nym-vpn-lib` config / proto first — those are the
files upstream touches most.

| Commit | What | Key areas |
|---|---|---|
| `13c55c8` | Datacenter-only exit selection (`datacenter_exit`, config schema v17, `SetDatacenterExit`) | `nym-gateway-directory`, `nym-vpn-lib-types`, `nym-vpn-proto`, `nym-vpn-lib/src/service/config/` (incl. new `v17.rs`), `nym-vpnc` |
| `5ebd86d` | Locations map/list app change; exit-class change no longer reconnects | `nym-vpn-lib` (1 file) |
| `326fac7` | Lockdown mode (`lockdown_mode`, `SetLockdownMode`, firewall blocks clearnet while down in all states) | `nym-vpn-lib/src/tunnel_state_machine/states/{disconnected,error,offline}_state.rs`, config v13–v17, proto, `nym-vpnc/src/commands/lockdown.rs` |
| `f062810` | Phase 4 review fixes touching core: phrase zeroization, account error sanitization/parity | `nym-vpn-account-controller`, `nym-vpn-lib-types` |
| `179c2aa` | Phase 4 follow-up: uniffi-compatible zeroization, closed-set account error codes | `nym-vpn-lib-uniffi`, account types |
| `9692539` | Self-built payload: location-pinned IPC auth replaces cert-serial auth (fail-closed, no unsigned-skip); `process_exe_path` in `nym-windows` | `nym-ipc/src/authentication/windows.rs` (rewritten), `nym-windows/src/process.rs` |
| `db9d04137` | Hardening: `sid.rs` handle leaks (token/LSA/LocalAlloc), `nym-wg-go` error-path `wgTurnOff`/proxy-stop, JWT sign failure no longer panics, Amnezia RNG fallback instead of panic, route-monitor cancel-or-leak-context, statistics pending-report cap (1000), `nym-ipc` testability refactor + strum derive fix | as named |
| `1cc0cdf91` | IPC path normalization in auth (`.`/`..` segments), exit-class-only settings push without reconnect | `nym-ipc/src/authentication/windows.rs`, `nym-vpn-lib/src/tunnel_state_machine/` |
| `cd401b6f1` | Ship `nym-vpnc.exe` in payload; daemon also accepts the sibling CLI (lockdown recovery path) | `nym-ipc/src/authentication/windows.rs`, `nymlite-desktop/tools/daemon/` |
| `594e72318` | Lockdown fail-closed when applying the blocked firewall policy fails (strict empty-endpoint retry; networking stays disallowed on persistent failure) | `nym-vpn-lib/src/tunnel_state_machine/states/error_state.rs` |
| `6ce39fa88` | Daemon refuses clients unless its own directory is under `%ProgramFiles%` (daemon-enforced admin location, not just installer) | `nym-ipc/src/authentication/windows.rs` |
| `084f3b2b5` | IPC auth depth: daemon path canonicalized (junctions/symlinks resolved) and daemon-dir DACL must grant write only to SYSTEM/Administrators/TrustedInstaller/Creator Owner; desktop `expect()` sweep begins | `nym-ipc/src/authentication/windows.rs`, `nymlite-app/src/screens/locations.rs` |
| `d5184429f` | Client path also canonicalized; ErrorState strict-retry keeps stored firewall params in sync; `nymtech/nym` git deps rev-pinned (`96c3bde6…`) in manifest + both lockfiles; remaining production `expect()` sweep | `nym-ipc`, `nym-vpn-lib/src/tunnel_state_machine/states/error_state.rs`, `nym-vpn-core/Cargo.toml`, both `Cargo.lock`s, `nymlite-app` |
| `30017c41e` | IPC: canonicalization failure fails closed (no lexical fallback); DACL check generalized from broad-SID denylist to trusted-principal allowlist | `nym-ipc/src/authentication/windows.rs` |

Commits after `30017c41e` are post-review-round hardening; see
`git log` subjects (each names the files touched) rather than a
hash row here, so this table never lags HEAD by construction.

Notes for rebases:

- Config schema is at **v17** (`datacenter_exit`, `lockdown_mode` added
  along the way). If upstream bumps the schema, add a migration from v17
  rather than renumbering.
- `nym-ipc` Windows auth is a *replacement*, not a patch: in the
  Windows build, upstream cert-serial verification and
  `skip_authentication_checks` are gone (the macOS/Linux auth files
  remain in-tree, unbuilt and unshipped — this product is
  Windows-only). Re-applying means re-checking that file wholesale.
- The daemon payload (`nymlite-desktop/tools/daemon/`) is assembled by
  `build-payload.ps1`; `libwg.lib`/`winfw.lib` are generated import
  libraries (see `make-import-libs.ps1`) because `Windows.mk` inputs
  (`wireguard/`, `nym-vpn-windows/`) were trimmed from this repo.
