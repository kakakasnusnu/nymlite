# Bundled daemon payload

`build.rs` embeds these files into `NymLite.exe` (see `bundle_daemon`):

- `daemon-payload.zip` — the daemon-service payload installed on
  first run. `nym-vpnd.exe` is **built from this repo's
  `nym-vpn-core`** with NymLite's patches (Lockdown mode, datacenter
  exit class, location-pinned IPC authentication); every other file
  is the upstream-signed original from the official
  `NymVPN_2026.18.0_x64-setup.exe` payload (installer SHA-256 from
  the release `checksums.txt`:
  `1b31193d873156ae31884b786e9ea7aa7536e4d03f1e614c6c9ecf2e60bb2d26`).
  The payload never contains the official Nym GUI app, and nothing
  is downloaded at runtime — there is no download fallback.
- `SHA256SUMS.txt` — per-file SHA-256 manifest for the payload. At
  runtime NymLite extracts the zip with Windows' built-in `tar.exe`
  and verifies every file against this manifest; the elevated
  install script then re-hashes the staged files before copying
  them into `%ProgramFiles%\NymLite`. The payload binaries are
  unsigned (no code-signing certificate); the manifest embedded in
  the app binary is the integrity anchor.

## Rebuilding the payload

```
pwsh tools\daemon\build-payload.ps1
```

Before swapping, the script verifies every ancillary
(upstream-signed) file in the current zip against the committed
`SHA256SUMS.txt` hashes and Valid Authenticode signatures, and
fails the build on any mismatch.

This builds `nym-vpnd` and `nym-vpnc` from `nym-vpn-core`
(`cargo build --locked --release -p nym-vpnd -p nym-vpnc`), swaps
the new binaries into the current payload, regenerates
`SHA256SUMS.txt`, and rezips. Rebuild the app afterwards so
`build.rs` embeds the new zip + manifest. To refresh the ancillary
upstream files (wintun, split-tunnel driver, MSVC runtime, socks5
proxy), replace the contents of the current zip with the
`DAEMON_FILES` set from a newer official installer first, then
re-pin their hashes in the committed `SHA256SUMS.txt` (the script
only replaces `nym-vpnd.exe` and `nym-vpnc.exe`).

The daemon is GPL-3.0 like this project; NymLite is not affiliated
with Nym Technologies SA. See `THIRD_PARTY_NOTICES.md` at the repo
root for the reused upstream-signed binaries.
