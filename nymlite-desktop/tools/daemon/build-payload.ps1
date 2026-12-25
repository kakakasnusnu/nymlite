<#
.SYNOPSIS
  Builds the patched nym-vpnd from the in-repo nym-vpn-core and
  assembles a new tools/daemon/daemon-payload.zip.

.DESCRIPTION
  The payload is the stock daemon-service files (extracted once from
  an official 2026.18.x installer; see README.md in this directory.
  The ancillary originals are unchanged across the 2026.18.0/18.1
  line and are re-verified by hash + Authenticode below)
  with nym-vpnd.exe and nym-vpnc.exe replaced by this repo's builds
  (the CLI ships so the documented `nym-vpnc lockdown set off`
  recovery can authenticate from the install dir), adding:
    - Lockdown mode (SetLockdownMode)
    - Datacenter exit class (SetDatacenterExit)
    - Location-pinned IPC client authentication (fail-closed)
  All other files remain the upstream-signed originals (wintun.dll,
  split-tunnel driver .sys/.cat/.inf, MSVC runtime, socks5 proxy);
  before swapping, each ancillary file is verified against the
  committed SHA256SUMS.txt hashes and Authenticode signatures.
  The official Nym GUI app is never involved: DAEMON_FILES in
  daemon_install.rs excludes it and this script never fetches
  anything from the network.

  After running, SHA256SUMS.txt is regenerated and daemon-payload.zip
  is replaced in place. Rebuild the app afterwards (build.rs embeds
  both files); the app test `bundled_payload_and_manifest_are_present`
  guards that the manifest covers DAEMON_FILES.
#>
[CmdletBinding()]
param(
    [string]$CargoTargetDir = "",
    # Where daemon-payload.zip + SHA256SUMS.txt are written. Defaults
    # to this tools dir (in-tree, for local dev); CI passes a build-dir
    # path so the checkout stays clean and the artifacts flow to the
    # app build via $env:NYMLITE_DAEMON_PAYLOAD_DIR.
    [string]$OutDir = ""
)
$ErrorActionPreference = 'Stop'

$toolsDir = $PSScriptRoot
$repoRoot = (Resolve-Path (Join-Path $toolsDir '..\..\..')).Path
$desktopDir = (Resolve-Path (Join-Path $toolsDir '..\..')).Path
$coreDir = (Resolve-Path (Join-Path $desktopDir '..\nym-vpn-core')).Path
if ($OutDir) {
    New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
    $outDirResolved = (Resolve-Path $OutDir).Path
} else {
    $outDirResolved = $toolsDir
}
# The source zip is always read from the tools dir (the committed
# ancillary payload); outputs go to $OutDir.
$zipPath = Join-Path $toolsDir 'daemon-payload.zip'
$sumsPath = Join-Path $outDirResolved 'SHA256SUMS.txt'
$outZipPath = Join-Path $outDirResolved 'daemon-payload.zip'

if ($CargoTargetDir) { $env:CARGO_TARGET_DIR = $CargoTargetDir }
# Generate the libwg/winfw import libraries from the payload DLLs
# (Windows.mk inputs are not vendored; see make-import-libs.ps1).
# Skip when already generated: fresh timestamps force cargo relinks.
$libwgLib = Join-Path $repoRoot 'build\lib\x86_64-pc-windows-msvc\libwg.lib'
$winfwLib = Join-Path $repoRoot 'build\winfw\x64-Release\winfw.lib'
if (-not ((Test-Path $libwgLib) -and (Test-Path $winfwLib))) {
    & (Join-Path $toolsDir 'make-import-libs.ps1')
    if ($LASTEXITCODE -ne 0) { throw "make-import-libs failed ($LASTEXITCODE)" }
}
Push-Location $coreDir
try {
    cargo build --locked --release -p nym-vpnd -p nym-vpnc
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed ($LASTEXITCODE)" }
}
finally { Pop-Location }

$targetDir = if ($CargoTargetDir) { $CargoTargetDir }
    elseif ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR }
    else { Join-Path $coreDir 'target' }
$builtVpnd = Join-Path $targetDir 'release\nym-vpnd.exe'
if (-not (Test-Path $builtVpnd)) { throw "built daemon not found: $builtVpnd" }
$builtVpnc = Join-Path $targetDir 'release\nym-vpnc.exe'
if (-not (Test-Path $builtVpnc)) { throw "built CLI not found: $builtVpnc" }
# The payload daemon must be a release build: debug builds compile in
# the NYMLITE_ALLOW_ANY_CLIENT IPC override (see nym-ipc windows.rs).
if ($builtVpnd -notlike '*\release\*') { throw "daemon must come from a release build dir: $builtVpnd" }

$tar = Join-Path $env:SystemRoot 'System32\tar.exe'
if (-not (Test-Path $tar)) { throw "tar.exe not found at $tar" }

$work = Join-Path ([System.IO.Path]::GetTempPath()) ("nymlite-payload-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $work | Out-Null
try {
    & $tar -xf $zipPath -C $work
    if ($LASTEXITCODE -ne 0) { throw "extracting current payload failed ($LASTEXITCODE)" }
    if (-not (Test-Path (Join-Path $work 'nym-vpnd.exe'))) { throw "current payload has no nym-vpnd.exe" }

    # Provenance gate for the ancillary (upstream-signed) files:
    # every payload file except our own nym-vpnd.exe/nym-vpnc.exe must
    # hash-match the committed SHA256SUMS.txt in this directory and,
    # for .exe/.dll/.sys, carry a Valid Authenticode signature. This
    # stops a tampered committed zip from being silently re-hashed
    # and shipped as trusted. (Our own binaries are exempt: they are
    # replaced/unpacked below and their hashes are regenerated.)
    $pinnedPath = Join-Path $toolsDir 'SHA256SUMS.txt'
    if (-not (Test-Path $pinnedPath)) { throw "committed payload manifest missing: $pinnedPath" }
    $pinned = @{}
    foreach ($line in (Get-Content $pinnedPath)) {
        if ($line -match '^([0-9a-f]{64})\s+(.+)$') { $pinned[$Matches[2].Trim()] = $Matches[1] }
    }
    $ancillary = @(
        'nym-socks5-proxy.exe', 'libwg.dll', 'winfw.dll', 'wintun.dll',
        'nymvpn-split-tunnel.cat', 'nymvpn-split-tunnel.inf', 'nymvpn-split-tunnel.sys',
        'concrt140.dll', 'msvcp140.dll', 'msvcp140_1.dll', 'msvcp140_2.dll',
        'msvcp140_atomic_wait.dll', 'msvcp140_codecvt_ids.dll', 'vccorlib140.dll',
        'vcruntime140.dll', 'vcruntime140_1.dll', 'vcruntime140_threads.dll'
    )
    foreach ($f in $ancillary) {
        $p = Join-Path $work $f
        if (-not (Test-Path $p)) { throw "ancillary payload file missing from zip: $f" }
        if (-not $pinned.ContainsKey($f)) { throw "ancillary payload file not pinned in committed manifest: $f" }
        $h = (Get-FileHash -LiteralPath $p -Algorithm SHA256).Hash.ToLower()
        if ($h -ne $pinned[$f]) { throw "ancillary payload hash mismatch vs committed manifest: $f" }
        if ($f -match '\.(exe|dll|sys)$') {
            $sig = Get-AuthenticodeSignature -LiteralPath $p
            if ($sig.Status -ne 'Valid') { throw "ancillary payload signature not Valid ($($sig.Status)): $f" }
        }
    }
    Write-Output "payload provenance verified: ancillary files match committed manifest and signatures"

    Copy-Item $builtVpnd (Join-Path $work 'nym-vpnd.exe') -Force
    # Ship our CLI alongside: the daemon accepts it only from this
    # install dir, which is what makes `nym-vpnc lockdown set off`
    # usable as the documented recovery path.
    Copy-Item $builtVpnc (Join-Path $work 'nym-vpnc.exe') -Force

    # Regenerate the manifest in DAEMON_FILES order (find_checksum
    # parses `<hash>  <filename>` lines; order is cosmetic but keeps
    # diffs stable).
    $daemonFiles = @(
        'nym-vpnd.exe', 'nym-vpnc.exe', 'nym-socks5-proxy.exe', 'libwg.dll', 'winfw.dll', 'wintun.dll',
        'nymvpn-split-tunnel.cat', 'nymvpn-split-tunnel.inf', 'nymvpn-split-tunnel.sys',
        'concrt140.dll', 'msvcp140.dll', 'msvcp140_1.dll', 'msvcp140_2.dll',
        'msvcp140_atomic_wait.dll', 'msvcp140_codecvt_ids.dll', 'vccorlib140.dll',
        'vcruntime140.dll', 'vcruntime140_1.dll', 'vcruntime140_threads.dll'
    )
    $lines = foreach ($f in $daemonFiles) {
        $p = Join-Path $work $f
        if (-not (Test-Path $p)) { throw "payload file missing after rebuild: $f" }
        $h = (Get-FileHash -LiteralPath $p -Algorithm SHA256).Hash.ToLower()
        "$h  $f"
    }
    [System.IO.File]::WriteAllText($sumsPath, ($lines -join "`n") + "`n")

    # Normalize timestamps for reproducible zip bytes when
    # SOURCE_DATE_EPOCH is set (CI sets it; local builds may omit).
    if ($env:SOURCE_DATE_EPOCH) {
        $epoch = [DateTimeOffset]::FromUnixTimeSeconds([long]$env:SOURCE_DATE_EPOCH)
        foreach ($f in $daemonFiles) {
            (Get-Item (Join-Path $work $f)).LastWriteTime = $epoch.LocalDateTime
        }
    }

    # .zip extension matters: tar -a picks the format from it.
    $newZip = Join-Path $outDirResolved 'daemon-payload.new.zip'
    if (Test-Path $newZip) { Remove-Item $newZip -Force }
    # bsdtar's zip writer defaults to stored (no compression);
    # deflate keeps the payload near the original ~36 MB.
    & $tar -a -cf $newZip --options zip:compression=deflate -C $work $daemonFiles
    if ($LASTEXITCODE -ne 0) { throw "rezipping payload failed ($LASTEXITCODE)" }
    Move-Item $newZip $outZipPath -Force
    Write-Output "payload rebuilt: $outZipPath (nym-vpnd.exe from $builtVpnd)"
}
finally {
    Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
}
