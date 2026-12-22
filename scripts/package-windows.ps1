# Kervan Windows release-asset packager.
#
# Bundles the release binaries + pre-bundled CLI + the first-party skills into
# dist/kervan-<ver>-x86_64-windows.zip:
#   kervan-core.exe + kervan-team.exe + kervan-web.exe + kervan.mjs +
#   INSTALL.txt + skills\ + web\ui\  (#1278: the same server archive layout
#   the Linux/macOS tarballs and scripts/install-release.ps1 consume)
# The version is read from kervan-core/Cargo.toml (single source of truth).
#
# Zip layout (#372): the built-in skills are staged as `skills\` at the zip
# ROOT, next to kervan-core.exe - the exact path deploy/windows/install.ps1
# resolves (`<extracted>\skills`) and feeds to
# `kervan-core.exe skills install --bundled --source <extracted>\skills`.
# Keep the two in sync: the layout is documented in INSTALL.txt as well.
#
# Usage (from anywhere; run after `cargo build --release --locked -p kervan-core
# -p kervan-web` at the repo root and `npm run build` in ts-ipc/):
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
$webExe  = Join-Path $RepoPath 'kervan-core\target\release\kervan-web.exe'
$mjs     = Join-Path $RepoPath 'ts-ipc\dist\kervan.mjs'
$uiDist  = Join-Path $RepoPath 'ui\dist'
$skills  = Join-Path $RepoPath '.kervan\skills'
$distDir = Join-Path $RepoPath 'dist'

foreach ($f in $coreExe, $teamExe, $webExe, $mjs) {
    if (-not (Test-Path -LiteralPath $f -PathType Leaf)) {
        Write-Error "Missing artifact: $f — build first (cargo build --release --locked -p kervan-core -p kervan-web at the repo root, npm run build in ts-ipc/)."
        exit 1
    }
}

# #372: a release zip without the built-in skills installs a daemon that
# advertises zero skills (and the team rubric then dangles Skill references).
if (-not (Test-Path -LiteralPath $skills -PathType Container)) {
    Write-Error "Missing bundled skills tree: $skills - the repo's .kervan\skills must ship in the zip."
    exit 1
}
# #1278: kervan-web serves the built UI bundle from web\ui; a zip without it
# ships a web gateway that answers 404 for every asset.
if (-not (Test-Path -LiteralPath (Join-Path $uiDist 'index.html') -PathType Leaf)) {
    Write-Error "Missing WebUI bundle: $uiDist\index.html - build first (npm run build:ui)."
    exit 1
}
$skillDirs = @(Get-ChildItem -LiteralPath $skills -Directory | Where-Object { -not $_.Name.StartsWith('.') })
$skillFiles = @(Get-ChildItem -LiteralPath $skills -File -Filter '*.md')
if (($skillDirs.Count + $skillFiles.Count) -eq 0) {
    Write-Error "The bundled skills tree is empty: $skills"
    exit 1
}

# Parse the version section-scoped, mirroring scripts/release-sync-version.sh:
# the first `version = "..."` INSIDE the [package] table only. A whole-file
# line-anchored search can pick up a dependency's version line and disagree
# with the sync script (#474).
$cargoLines = Get-Content (Join-Path $RepoPath 'kervan-core\Cargo.toml')
$ver = $null
$inPackage = $false
foreach ($line in $cargoLines) {
    if ($line -match '^\s*\[') {
        $inPackage = ($line -match '^\s*\[package\]')
        continue
    }
    if ($inPackage -and $line -match '^\s*version\s*=\s*"([^"]+)"') {
        $ver = $Matches[1]
        break
    }
}
if (-not $ver) {
    Write-Error 'Could not parse [package] version from kervan-core/Cargo.toml.'
    exit 1
}

# #1203: never stage into a predictable TEMP path and never recurse into a
# reparse point planted under it. A GUID suffix makes the path unguessable;
# try/finally removes the directory we created even when packaging throws.
$staging = Join-Path ([System.IO.Path]::GetTempPath()) ("kervan-pkg-$ver-" + [guid]::NewGuid().ToString('N'))
$stagingCreated = $false

function Remove-Staging([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return }
    $root = Get-Item -LiteralPath $Path -Force
    if (($root.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
        throw "Refusing recursive delete of a reparse point: $Path"
    }
    $links = @(Get-ChildItem -LiteralPath $Path -Force -Recurse -Attributes ReparsePoint)
    if ($links.Count -gt 0) {
        throw "Refusing recursive delete: reparse point under staging: $($links[0].FullName)"
    }
    Remove-Item -LiteralPath $Path -Recurse -Force
}

try {
    if (Test-Path -LiteralPath $staging) { throw "Staging path already exists: $staging" }
    New-Item -ItemType Directory -Path $staging -ErrorAction Stop | Out-Null
    $stagingCreated = $true

    Copy-Item $coreExe $staging
    Copy-Item $teamExe $staging
    Copy-Item $webExe $staging
    Copy-Item $mjs (Join-Path $staging 'kervan.mjs')
    # web\ui\ at the zip root next to the binaries (#1278) - the layout
    # scripts/install-release.ps1 stages into $KERVAN_HOME\web\ui.
    New-Item -ItemType Directory -Path (Join-Path $staging 'web') | Out-Null
    Copy-Item -LiteralPath $uiDist -Destination (Join-Path $staging 'web\ui') -Recurse -Force
    # `skills\` at the zip root (NOT nested under a subdir): install.ps1 points
    # --source straight at it. The marker file (.kervan-bundled.json) is NOT part
    # of the repo tree - the target install writes it.
    Copy-Item -LiteralPath $skills -Destination (Join-Path $staging 'skills') -Recurse -Force

@"
Kervan v$ver - Windows x86_64
==============================

Contents: kervan-core.exe (daemon), kervan-team.exe, kervan-web.exe (web
          gateway), kervan.mjs (CLI), skills\ (the first-party built-in
          skills), web\ui\ (the built WebUI bundle kervan-web.exe serves).

Built-in skills (#372): install.ps1 runs
  kervan-core.exe skills install --bundled --source <extracted>\skills
which writes them to $env:KERVAN_HOME\skills (default %USERPROFILE%\.kervan\skills)
and records what it installed in $env:KERVAN_HOME\skills\.kervan-bundled.json.
That marker is what makes `kervan-core skills status` report those entries as
`builtin`, and what protects YOUR edits: a skill you changed is skipped (and
backed up to skills\.bundled-backup\<timestamp>\) instead of being
overwritten. Force a full overwrite with:
  kervan-core.exe skills install --bundled --source <extracted>\skills --force

Install as a Windows service (elevated PowerShell):
  git clone https://github.com/ozgurulukir/kervan.git
  cd kervan
  PowerShell -ExecutionPolicy Bypass -File deploy\windows\install.ps1 -DaemonPath <extracted>\kervan-core.exe -NonInteractive

Minimum requirements:
  - Windows 10/11 or Server 2016+ (x86_64), admin rights for the service
  - Node.js >= 22.19 (needed to run kervan.mjs, even for this prebuilt asset;
    also the floor when building from source)
  - Rust (rustup installs the version pinned in rust-toolchain.toml; MSRV 1.97)
    only when building from source
  - git (for source installs)

Uninstall (keeps your data; add -Purge to remove data):
  PowerShell -ExecutionPolicy Bypass -File deploy\windows\uninstall.ps1

Full guide: deploy/windows/README.md in the repository.
"@ | Set-Content (Join-Path $staging 'INSTALL.txt') -Encoding UTF8

if (-not (Test-Path $distDir)) { New-Item -ItemType Directory -Path $distDir | Out-Null }
$zip = Join-Path $distDir "kervan-$ver-x86_64-windows.zip"
if (Test-Path $zip) { Remove-Item $zip -Force }
Compress-Archive -Path (Join-Path $staging '*') -DestinationPath $zip
} finally {
    if ($stagingCreated) { Remove-Staging -Path $staging }
}

Write-Host "Packaged: $zip"
Write-Host "Skills:   skills\ ($($skillDirs.Count) dirs + $($skillFiles.Count) files) at the zip root;"
Write-Host "          install.ps1 installs them with 'skills install --bundled'."
Write-Host "Upload:   gh release upload v$ver `"$zip`""
