# Kervan Windows release-asset packager.
#
# Bundles the release binaries + pre-bundled CLI into
# dist/kervan-<ver>-x86_64-windows.zip:
#   kervan-core.exe + kervan-team.exe + kervan.mjs + INSTALL.txt
# The version is read from kervan-core/Cargo.toml (single source of truth).
#
# Usage (from anywhere; run after `cargo build --release` in kervan-core/
# and `npm run build` in ts-ipc/):
#   PowerShell -ExecutionPolicy Bypass -File scripts\package-windows.ps1
# Upload with: gh release upload v<ver> dist/kervan-<ver>-x86_64-windows.zip

#Requires -Version 5.1
[CmdletBinding()]
param(
    # Repo root (default: one level up from this script).
    [string]$RepoPath
)

$ErrorActionPreference = 'Stop'
if (-not $RepoPath) { $RepoPath = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path }
$RepoPath = (Resolve-Path -LiteralPath $RepoPath).Path

$coreExe = Join-Path $RepoPath 'kervan-core\target\release\kervan-core.exe'
$teamExe = Join-Path $RepoPath 'kervan-core\target\release\kervan-team.exe'
$mjs     = Join-Path $RepoPath 'ts-ipc\dist\kervan.mjs'
$distDir = Join-Path $RepoPath 'dist'

foreach ($f in $coreExe, $teamExe, $mjs) {
    if (-not (Test-Path -LiteralPath $f -PathType Leaf)) {
        Write-Error "Missing artifact: $f — build first (cargo build --release in kervan-core/, npm run build in ts-ipc/)."
        exit 1
    }
}

$cargo = Get-Content (Join-Path $RepoPath 'kervan-core\Cargo.toml') -Raw
if ($cargo -notmatch '(?m)^\s*version\s*=\s*"([^"]+)"') {
    Write-Error 'Could not parse [package] version from kervan-core/Cargo.toml.'
    exit 1
}
$ver = $Matches[1]

$staging = Join-Path $env:TEMP "kervan-pkg-$ver"
if (Test-Path $staging) { Remove-Item $staging -Recurse -Force }
New-Item -ItemType Directory -Path $staging | Out-Null

Copy-Item $coreExe $staging
Copy-Item $teamExe $staging
Copy-Item $mjs (Join-Path $staging 'kervan.mjs')

@"
Kervan v$ver - Windows x86_64
==============================

Contents: kervan-core.exe (daemon), kervan-team.exe, kervan.mjs (CLI).

Install as a Windows service (elevated PowerShell):
  git clone https://github.com/ozgurulukir/kervan.git
  cd kervan
  PowerShell -ExecutionPolicy Bypass -File deploy\windows\install.ps1 -DaemonPath <extracted>\kervan-core.exe -NonInteractive

Minimum requirements:
  - Windows 10/11 or Server 2019+ (x86_64), admin rights for the service
  - Rust >= 1.96 + Node.js >= 20 only when building from source
    (this asset ships prebuilt binaries; Node is needed to run kervan.mjs)
  - git (for source installs)

Uninstall (keeps your data; add -Purge to remove data):
  PowerShell -ExecutionPolicy Bypass -File deploy\windows\uninstall.ps1

Full guide: deploy/windows/README.md in the repository.
"@ | Set-Content (Join-Path $staging 'INSTALL.txt') -Encoding UTF8

if (-not (Test-Path $distDir)) { New-Item -ItemType Directory -Path $distDir | Out-Null }
$zip = Join-Path $distDir "kervan-$ver-x86_64-windows.zip"
if (Test-Path $zip) { Remove-Item $zip -Force }
Compress-Archive -Path (Join-Path $staging '*') -DestinationPath $zip
Remove-Item $staging -Recurse -Force

Write-Host "Packaged: $zip"
Write-Host "Upload:   gh release upload v$ver `"$zip`""
