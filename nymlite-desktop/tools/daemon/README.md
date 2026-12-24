# Bundled daemon payload

`build.rs` embeds these files into `NymLite.exe` (see `bundle_daemon`):

- `daemon-payload.zip` — the daemon-service payload extracted from the
  official Nymtech installer `NymVPN_2026.18.0_x64-setup.exe`
  (NYM Technologies SA, Authenticode-valid; installer SHA-256 from the
  release `checksums.txt`:
  `1b31193d873156ae31884b876e9ea7aa7536e4d03f1e614c6c9ecf2e60bb2d26`).
  Contains only the `nym-vpnd` service files — never the Nym GUI app.
- `SHA256SUMS.txt` — per-file SHA-256 manifest for the payload. At
  runtime NymLite extracts the zip with Windows' built-in `tar.exe`,
  verifies every file against this manifest, and verifies the
  `nym-vpnd.exe` Authenticode signature before registering the service.

To update the bundled daemon: download the newer official setup.exe,
verify it (signature + release `checksums.txt`), extract the files
listed in `DAEMON_FILES` (`crates/nymlite-app/src/shell/daemon_install.rs`),
rezip as `daemon-payload.zip`, regenerate `SHA256SUMS.txt`
(`<sha256>  <filename>` lines), and rebuild.

The daemon is GPL-3.0 like this project; NymLite is not affiliated
with Nym Technologies SA.
