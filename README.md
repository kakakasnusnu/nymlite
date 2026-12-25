# NymLite

> **Forked from [nymtech/nym-vpn-client](https://github.com/nymtech/nym-vpn-client)** (at tag `nym-vpn-v2026.18.1`, core trimmed to the daemon crates we build on). See [`NYMLITE.md`](NYMLITE.md) for what differs from upstream and [`docs/patch-queue.md`](docs/patch-queue.md) for the core patch list. This GitHub repository is a fork, so GitHub also shows the forked-from indicator on the repo page.

![NymLite connected](docs/images/connect.png)

A fast, native Windows desktop client for the [Nym](https://nym.com) network — written in Rust with egui, no webview, no embedded browser. NymLite is a lightweight frontend for the official Nym daemon (`nym-vpnd`): it gives you a decluttered Connect screen, an interactive world map for picking entry/exit locations, pinned gateways and favorites, and full control over daemon settings — at a fraction of the resource cost of a Tauri/Electron UI.

> **Requires the Nym daemon.** NymLite provides the interface; the tunnel, account, and networking are handled by the `nym-vpnd` daemon service. NymLite bundles a daemon payload built from this repository's `nym-vpn-core` (with NymLite's Lockdown/datacenter-exit patches; ancillary signed files such as the split-tunnel driver are reused from upstream): on first run, if the service is missing, one click verifies every bundled file against the embedded SHA-256 manifest, re-hashes them again inside the elevated installer, and installs just the daemon service — no download and no official Nym GUI app, ever, a single UAC prompt. The daemon only accepts RPCs from the NymLite client — or its bundled `nym-vpnc.exe` CLI, also shipped in the payload for recovery commands like `nym-vpnc lockdown set off` — installed next to it under `%ProgramFiles%`.

## Features

- **Connect** — one-click WireGuard (two-hop) or Mixnet tunnels, live route map with entry/exit markers, paced connection progress, auto-reconnect with backoff if the connection drops, and plain-language recovery actions when no fast-enough gateway is available.
- **Always-on killswitch behaviour** — while connecting, reconnecting, or in an error state the daemon blocks non-tunnel traffic, so nothing leaks during a drop. Optional **Lockdown** mode additionally blocks traffic while fully disconnected (even when NymLite is closed).
- **Locations** — wrap-around world map (drag/zoom, graticule to 72°S including Antarctica), country dots colored by gateway class, a searchable rail with regions and individual gateways, performance/load bars, favorites, and per-gateway pinning. Collapsed regions, favorites, view mode, and exit-class preference persist on disk.
- **Refresh** — rotate to a fresh exit country (never the current one, never reused within 24h), with an optional “reset used servers” mode.
- **Settings** — searchable settings surface mirroring the full daemon configuration: VPN mode, two-hop, exit class, custom DNS (+Quad9), ad blocking, IPv6, Allow LAN, split tunneling with real app icons, SOCKS5, network stats, geo-exclusion, autostart, and a local-logs viewer.
- **Local logs, detailed audit trail** — daemon config changes, tunnel transitions, command outcomes, settings changes/rollbacks, Refresh picks, and Locations applies are written to `%APPDATA%\NymLite\logs\nymlite.log` (rotating, capped).

![Locations map](docs/images/locations.png)

![Settings](docs/images/settings.png)

## Download

Grab `NymLite_<version>_x64-setup.exe` from the [Releases](https://github.com/kakakasnusnu/nymlite/releases) page and run it — one elevated setup installs NymLite and (unless you uncheck it) the bundled Nym daemon service, with optional shortcuts. The official Nym GUI app is never installed. Checksums are published alongside (`SHA256SUMS.txt`).

> NymLite is unsigned (no code-signing certificate), so Windows SmartScreen may show a warning on first launch (“More info → Run anyway”). The bundled daemon is built from this repo and is likewise unsigned; its files are reused upstream-signed binaries where applicable (split-tunnel driver, wintun). Before installing anything, NymLite verifies every payload file's SHA-256 against the manifest embedded in the app, and the elevated install re-hashes the staged files before copying them.

## Build from source

This repository is a trimmed fork checkout (upstream monorepo trees not needed for the daemon/app were removed; see `NYMLITE.md`); `nymlite-desktop/` depends on sibling crates (`nym-vpn-core/...`) by relative path, so clone the whole repo:

```sh
git clone https://github.com/kakakasnusnu/nymlite.git
cd nymlite/nymlite-desktop
cargo test -p nymlite-app
cargo build --release -p nymlite-app
# binary: <cargo-target-dir>/release/NymLite.exe
```

Prerequisites:

- Rust ≥ 1.97 MSRV (MSVC toolchain; `nym-vpn-core`'s workspace declares `rust-version = "1.97"` and the app builds against its path crates). The repo root `rust-toolchain.toml` pins the exact CI toolchain (1.100.1 + rustfmt/clippy), which rustup selects automatically.
- `protoc` on PATH (protobuf codegen for the daemon RPC types)
- MinGW (`windres`) available for resources — set `$env:WINDRES` if needed
- Network access on first build (git dependencies of the Nym crates)

Note on the bundled daemon payload: local builds embed the committed
`nymlite-desktop/tools/daemon/daemon-payload.zip`. After changing
`nym-vpn-core`, rebuild and recommit it (from `nymlite-desktop/`:
`pwsh tools\daemon\build-payload.ps1`) so the embedded daemon matches
the source; the release workflow always rebuilds it from source.

Release builds in CI use short cargo paths (`CARGO_HOME`/`CARGO_TARGET_DIR`) because some upstream checkout paths exceed Windows' 260-char limit — if you hit `path too long` errors locally, do the same.

## Repository layout

| Path | What it is |
|---|---|
| `nymlite-desktop/crates/nymlite-app` | The NymLite app (single `NymLite` binary) |
| `nymlite-desktop/tools/` | Asset generators (flags, world map) |
| `nym-vpn-core/crates/nym-vpn-lib-types`, `nym-vpn-proto` | Daemon RPC types used by the bridge |
| `NYMLITE.md` | NymLite fork notes: how this client differs from upstream and what the in-repo core patches change |

## License

GPL-3.0-only — see [LICENSE](LICENSE). NymLite is an independent client and is not affiliated with or endorsed by Nym Technologies SA. The daemon and network are operated by Nym; gateway identities shown in the app come from the public Nym directory.
