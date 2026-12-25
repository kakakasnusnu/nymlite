# Security policy

## Reporting a vulnerability

Please report security issues privately — do not open a public issue for
anything exploitable (daemon IPC, installer elevation, tunnel/firewall
bypass, credential handling).

- Preferred: GitHub private vulnerability reporting on this repository
  ("Security" tab → "Report a vulnerability").
- Otherwise: open a minimal public issue asking for a private contact
  channel, without details.

Include: affected version/commit, component (app, daemon, installer,
payload), reproduction steps, and impact. Expect an acknowledgement
within a few days; fixes are released as new tags via the
`nymlite-release` workflow.

## Supported versions

Only the latest tagged release on `main` is supported. NymLite is a
fork of the upstream Nym VPN client at tag `nym-vpn-v2026.18.1` with a
small, documented patch set (`docs/patch-queue.md`); upstream Nym
security advisories for the daemon/network may apply here too — when
in doubt, treat the latest NymLite release as the fix target.

## Unsigned builds — please read

Release binaries (`NymLite_<version>_x64-setup.exe` and the bundled
daemon payload) are **unsigned**: no code-signing certificate is used.
Windows SmartScreen will warn on first run. Integrity rests on:

- the SHA-256 manifest embedded in `NymLite.exe` at build time,
  verified in-process before install and re-verified by the elevated
  installer script against those embedded hashes before copying;
- the published `SHA256SUMS.txt` next to the setup executable
  (detects corruption/tampering of the download, but is published
  from the same unsigned build — verify the download source).

The daemon authenticates its client by install location: only
`NymLite.exe` or the shipped `nym-vpnc.exe` CLI, residing next to
`nym-vpnd.exe` in the admin-writable install directory, are accepted
(fail-closed replacement for upstream's certificate check; see
`docs/patch-queue.md`). If you ever install the payload into a
user-writable directory, that boundary no longer holds — don't.

## Scope notes

- The recovery phrase (mnemonic) is handled with zeroization and
  closed-set error codes; never paste a real phrase into an issue.
- Local audit logs live in `%APPDATA%\NymLite\logs\nymlite.log` and may
  contain daemon error text (paths, configured values). Review before
  sharing them in a report.
