# Security policy

## Reporting a vulnerability

Please report security issues privately — do not open a public issue for
anything exploitable (daemon IPC, installer elevation, tunnel/firewall
bypass, credential handling).

- GitHub private vulnerability reporting on this repository
  ("Security" tab → "Report a vulnerability"). This is the only
  intake channel: issues are disabled on this repo, so please do
  not post vulnerability details publicly.

Include: affected version/commit, component (app, daemon, installer,
payload), reproduction steps, and impact. Expect an acknowledgement
within a few days; fixes are released as new tags via the
`nymlite-release` workflow. Tag-triggered release runs always
produce a **draft** release first; the maintainer verifies the
assets and build attestation, then publishes it manually — so a
fresh tag may be visible briefly before its release page goes
public.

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
`docs/patch-queue.md`). The installer enforces this: it rejects any
install directory outside `%ProgramFiles%` (including `..` path
tricks), both on the directory page and again at startup (which
also covers silent/preset installs). The daemon also enforces this
itself: release builds refuse to start at all unless their own
directory is under `%ProgramFiles%` with an admin-only ACL, and
the IPC layer refuses clients on the same terms — so a hand-placed
daemon in a user-writable directory neither runs as a service nor
authenticates anyone (by design — install it in `%ProgramFiles%`
instead; debug builds are exempt for development).

Release pages link the GitHub Actions build run, attach
`payload-SHA256SUMS.txt` (per-file hashes of the bundled daemon
payload), and carry a GitHub build-provenance attestation for the
setup executable (verifiable with `gh attestation verify`), so the
checksum has a tamper-evident anchor outside the setup executable
itself. As long as binaries stay unsigned, none of this replaces
verifying the download source (see above).

After installation, the setup launches `NymLite.exe` automatically
on the finish page — plain shell launch from the elevated installer
process, so the app starts elevated (the same behavior as Mullvad's
installer). The daemon authenticates the app by its install path,
not its integrity level, so this does not affect the trust model
above; it is an accepted convenience tradeoff.

Lockdown mode limitations: the firewall filters are scoped to the
daemon process. If `nym-vpnd` crashes or is killed while lockdown
is on, clearnet is reachable until the service restarts
(restart-on-failure is registered). Lockdown covers tunnel/config
failures, not daemon-process death. Also note: lockdown can be
switched off by any local user/process able to run the shipped
`nym-vpnc.exe` CLI from the install directory (it is an accepted
IPC client by design, for recovery) — lockdown protects against
accidental leaks, not against other local users or user-mode
malware already running on the machine.

## Maintainer model

This is a single-maintainer project. `main` is protected by
required CI checks (`test`, `core-test`, `secrets`) with no
force-push or deletion, but with zero required approvals and
admin bypass retained — with one maintainer there is no second
identity to approve PRs, so the protection is a tripwire against
accidents and CI bypass, not against a compromised maintainer
account. Release tags are likewise cut by the maintainer via the
`nymlite-release` workflow.

## Scope notes

- The recovery phrase (mnemonic) is handled with zeroization and
  closed-set error codes; never paste a real phrase into an issue.
- Local audit logs live in `%APPDATA%\NymLite\logs\nymlite.log` and may
  contain daemon error text (paths, configured values). Review before
  sharing them in a report.
- Uninstall removes the autostart `Run` value only from the hive of
  the user running the uninstaller; if a different user enabled
  autostart, that stale entry survives (cosmetic: points at the
  removed exe).
