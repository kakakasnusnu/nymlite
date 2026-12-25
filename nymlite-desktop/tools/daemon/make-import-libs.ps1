<#
.SYNOPSIS
  Generates libwg.lib / winfw.lib import libraries from the DLLs
  already shipped in daemon-payload.zip.

.DESCRIPTION
  Upstream builds these via Windows.mk (MSYS2 + the wireguard-go
  tree), which is not vendored in this repo. The DLLs themselves
  (libwg.dll, winfw.dll) are redistributed in the payload, so an
  import library generated from their export tables is sufficient
  for linking nym-vpnd and is byte-for-byte the same ABI surface
  the shipped DLLs expose. Outputs (gitignored build/ tree):
    build/lib/x86_64-pc-windows-msvc/libwg.lib
    build/winfw/x64-Release/winfw.lib  (+ x64-Debug copy)
  Requires dumpbin.exe/lib.exe from a VS installation.
#>
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'

$toolsDir = $PSScriptRoot
$repoRoot = (Resolve-Path (Join-Path $toolsDir '..\..\..')).Path
$zipPath = Join-Path $toolsDir 'daemon-payload.zip'

function Find-VsTool([string]$name) {
    foreach ($base in @('C:\Program Files\Microsoft Visual Studio', 'C:\Program Files (x86)\Microsoft Visual Studio')) {
        $hit = Get-ChildItem (Join-Path $base "*\*\VC\Tools\MSVC\*\bin\Hostx64\x64\$name") -ErrorAction SilentlyContinue |
            Select-Object -First 1
        if ($hit) { return $hit.FullName }
    }
    throw "$name not found under a Visual Studio installation"
}
$dumpbin = Find-VsTool 'dumpbin.exe'
$libexe = Find-VsTool 'lib.exe'

$work = Join-Path ([System.IO.Path]::GetTempPath()) ("nymlite-importlibs-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $work | Out-Null
try {
    $tar = Join-Path $env:SystemRoot 'System32\tar.exe'
    & $tar -xf $zipPath -C $work libwg.dll winfw.dll
    if ($LASTEXITCODE -ne 0) { throw "extracting payload DLLs failed ($LASTEXITCODE)" }

    function Make-ImportLib([string]$dllBaseName, [string]$outPath) {
        $dll = Join-Path $work "$dllBaseName.dll"
        $exports = & $dumpbin /exports $dll | ForEach-Object {
            if ($_ -match '^\s+\d+\s+[0-9A-Fa-f]+\s+[0-9A-Fa-f]+\s+([A-Za-z_][A-Za-z0-9_]*)') { $Matches[1] }
        }
        if (-not $exports) { throw "no exports parsed from $dll" }
        $def = Join-Path $work "$dllBaseName.def"
        @("LIBRARY $dllBaseName", "EXPORTS") + ($exports | ForEach-Object { "    $_" }) |
            Set-Content -Encoding ascii $def
        New-Item -ItemType Directory -Force -Path (Split-Path $outPath -Parent) | Out-Null
        & $libexe "/def:$def" "/out:$outPath" /machine:x64 | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "lib.exe failed for $dllBaseName ($LASTEXITCODE)" }
        Write-Output "generated $outPath ($($exports.Count) exports)"
    }

    Make-ImportLib 'libwg' (Join-Path $repoRoot 'build\lib\x86_64-pc-windows-msvc\libwg.lib')
    Make-ImportLib 'winfw' (Join-Path $repoRoot 'build\winfw\x64-Release\winfw.lib')
    # Place the DLLs next to the import libs too: the crates'
    # build.rs files declare rerun-if-changed on them, and a missing
    # file makes cargo consider the build dirty on every invocation.
    Copy-Item (Join-Path $work 'libwg.dll') (Join-Path $repoRoot 'build\lib\x86_64-pc-windows-msvc\libwg.dll') -Force
    Copy-Item (Join-Path $work 'winfw.dll') (Join-Path $repoRoot 'build\winfw\x64-Release\winfw.dll') -Force
    New-Item -ItemType Directory -Force -Path (Join-Path $repoRoot 'build\winfw\x64-Debug') | Out-Null
    Copy-Item (Join-Path $repoRoot 'build\winfw\x64-Release\winfw.lib') `
        (Join-Path $repoRoot 'build\winfw\x64-Debug\winfw.lib') -Force
}
finally {
    Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
}
