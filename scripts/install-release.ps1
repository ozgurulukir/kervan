# Kervan prebuilt release installer (Windows) - #1278.
#
# Downloads the versioned server archive (`kervan-<ver>-<target>-windows.zip`:
# kervan-core.exe, kervan-team.exe, kervan-web.exe, web\ui) and
# SHA256SUMS.txt from GitHub Releases, verifies the archive checksum with
# raw .NET SHA-256, and only then installs: binaries into $KERVAN_HOME\bin via a
# staged `.new` swap (with `.prev` backups), `.cmd` shims in ~/.local\bin,
# and web\ui staged-and-swapped into $KERVAN_HOME\web\ui. No cargo or npm
# build is needed. Fails closed: a missing archive, a missing checksum
# entry, a checksum mismatch, or an unexpected archive layout installs
# nothing.
#
# The TypeScript `kervan` CLI and chat gateways are NOT installed here -
# they stay source-installed via install.ps1 (Node/native dependencies).
#
# Usage: PowerShell -ExecutionPolicy Bypass -File scripts\install-release.ps1 [-Version <ver>]
#   -Version accepts `2026.12.1` or `v2026.12.1`; default is the latest
#   release resolved through the GitHub API.
#
# Hermetic-test seams (never set in production): KERVAN_RELEASE_BASE_URL and
# KERVAN_RELEASE_API_URL may point at file:// URLs or local directories with
# the same layout as the real endpoints
# (<base>/download/<tag>/<asset>, an API JSON file with tag_name).

#Requires -Version 5.1
[CmdletBinding()]
param(
    [string]$Version
)

$ErrorActionPreference = 'Stop'

if ($env:OS -ne 'Windows_NT') {
    throw 'install-release.ps1 is Windows-only - on Linux/macOS use scripts/install-release.sh'
}

function Remove-Tree([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return }
    $root = Get-Item -LiteralPath $Path -Force
    if (($root.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
        throw "Refusing recursive delete of a reparse point: $Path"
    }
    $links = @(Get-ChildItem -LiteralPath $Path -Force -Recurse -Attributes ReparsePoint)
    if ($links.Count -gt 0) {
        throw "Refusing recursive delete: reparse point under $Path"
    }
    Remove-Item -LiteralPath $Path -Recurse -Force
}

function Get-ReleaseFile([string]$Source, [string]$Dest) {
    # Local paths and file:// URLs copy directly (the hermetic-test seam);
    # anything else is an HTTPS download. Any failure is fatal: unverified
    # bytes never install.
    try {
        if ($Source -like 'file://*') {
            Copy-Item -LiteralPath ([System.Uri]$Source).LocalPath -Destination $Dest -Force
        } elseif (Test-Path -LiteralPath $Source -PathType Leaf) {
            Copy-Item -LiteralPath $Source -Destination $Dest -Force
        } else {
            Invoke-WebRequest -Uri $Source -OutFile $Dest -UseBasicParsing
        }
    } catch {
        throw "install-release: download failed: $Source - $($_.Exception.Message)"
    }
}

function Install-Binary([string]$Src, [string]$Dest) {
    if ((Test-Path -LiteralPath $Dest) -and -not (Test-Path -LiteralPath $Dest -PathType Leaf)) {
        throw "Refusing to overwrite non-regular file: $Dest"
    }
    $dir = Split-Path -Parent $Dest
    if (-not (Test-Path -LiteralPath $dir)) {
        New-Item -ItemType Directory -Path $dir -Force | Out-Null
    }
    $stage = "$Dest.new"
    Copy-Item -LiteralPath $Src -Destination $stage -Force
    if (Test-Path -LiteralPath $Dest -PathType Leaf) {
        Copy-Item -LiteralPath $Dest -Destination "$Dest.prev" -Force
    }
    Move-Item -LiteralPath $stage -Destination $Dest -Force
}

$repoSlug = if ($env:KERVAN_RELEASE_REPO) { $env:KERVAN_RELEASE_REPO } else { 'ozgurulukir/kervan' }
$baseUrl = if ($env:KERVAN_RELEASE_BASE_URL) { $env:KERVAN_RELEASE_BASE_URL } else { "https://github.com/$repoSlug/releases" }
$baseUrl = $baseUrl.TrimEnd('/')
$apiUrl = if ($env:KERVAN_RELEASE_API_URL) { $env:KERVAN_RELEASE_API_URL } else { "https://api.github.com/repos/$repoSlug/releases/latest" }

switch ($env:PROCESSOR_ARCHITECTURE) {
    'AMD64' { $arch = 'x86_64' }
    'ARM64' { $arch = 'aarch64' }
    default { throw "install-release: unsupported architecture '$env:PROCESSOR_ARCHITECTURE'" }
}
$target = "$arch-windows"

$installDir = if ($env:KERVAN_HOME) { $env:KERVAN_HOME } else { Join-Path $HOME '.kervan' }
$installDir = [System.IO.Path]::GetFullPath($installDir)
$homeDir = [System.IO.Path]::GetFullPath($HOME)
if ($installDir -eq $homeDir -or $installDir -eq [System.IO.Path]::GetPathRoot($installDir)) {
    throw "KERVAN_HOME must not be the home directory or a drive root, got: $installDir"
}
$binLinkDir = if ($env:KERVAN_BIN_DIR) { $env:KERVAN_BIN_DIR } else { Join-Path $HOME '.local\bin' }

$workDir = Join-Path ([System.IO.Path]::GetTempPath()) ('kervan-install-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $workDir -ErrorAction Stop | Out-Null

try {
    if (-not $Version) {
        $apiDest = Join-Path $workDir 'latest.json'
        Get-ReleaseFile $apiUrl $apiDest
        $latest = Get-Content -LiteralPath $apiDest -Raw | ConvertFrom-Json
        if (-not $latest.tag_name) {
            throw "install-release: could not resolve the latest release tag from $apiUrl; pin -Version explicitly"
        }
        $Version = $latest.tag_name
    }
    $ver = $Version.TrimStart('v')
    $tag = "v$ver"
    $archive = "kervan-$ver-$target.zip"

    $zipPath = Join-Path $workDir $archive
    $sumsPath = Join-Path $workDir 'SHA256SUMS.txt'
    Get-ReleaseFile "$baseUrl/download/$tag/$archive" $zipPath
    Get-ReleaseFile "$baseUrl/download/$tag/SHA256SUMS.txt" $sumsPath

    $expected = $null
    foreach ($line in (Get-Content -LiteralPath $sumsPath)) {
        $parts = $line.Trim() -split '\s+'
        if ($parts.Count -ge 2 -and $parts[1].TrimStart('*') -eq $archive) {
            $expected = $parts[0].Trim().ToLowerInvariant()
        }
    }
    if (-not $expected) {
        throw "install-release: SHA256SUMS.txt has no entry for $archive - refusing to install unverified bytes"
    }
    # Deliberately NOT Get-FileHash: when powershell.exe 5.1 is launched from a
    # pwsh 7 context, the inherited PSModulePath hides the System32 modules and
    # Get-FileHash fails to autoload (#931 CI). Raw .NET has no such dependency.
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $actual = (-join ($sha.ComputeHash([System.IO.File]::ReadAllBytes($zipPath)) |
            ForEach-Object { $_.ToString('X2') })).ToLowerInvariant()
    } finally {
        $sha.Dispose()
    }
    if ($actual -ne $expected) {
        throw "install-release: checksum mismatch for $archive (expected $expected, got $actual) - refusing to install"
    }

    $extract = Join-Path $workDir 'extract'
    New-Item -ItemType Directory -Path $extract | Out-Null
    Expand-Archive -LiteralPath $zipPath -DestinationPath $extract
    foreach ($bin in @('kervan-core.exe', 'kervan-team.exe', 'kervan-web.exe')) {
        if (-not (Test-Path -LiteralPath (Join-Path $extract $bin) -PathType Leaf)) {
            throw "install-release: archive is missing $bin - refusing a partial install"
        }
    }
    $uiSrc = Join-Path $extract 'web\ui'
    if (-not (Test-Path -LiteralPath (Join-Path $uiSrc 'index.html') -PathType Leaf)) {
        throw 'install-release: archive is missing web\ui\index.html - refusing a partial install'
    }

    $binDir = Join-Path $installDir 'bin'
    New-Item -ItemType Directory -Path $binDir -Force | Out-Null
    New-Item -ItemType Directory -Path $binLinkDir -Force | Out-Null
    foreach ($bin in @('kervan-core.exe', 'kervan-team.exe', 'kervan-web.exe')) {
        $dest = Join-Path $binDir $bin
        Install-Binary (Join-Path $extract $bin) $dest
        $shimPath = Join-Path $binLinkDir ($bin -replace '\.exe$', '.cmd')
        $shim = "@echo off`r`n`"$dest`" %*`r`n"
        Set-Content -LiteralPath $shimPath -Value $shim -Encoding Ascii
        Write-Host "Installed $bin -> $dest (shim: $shimPath)"
    }

    $webDir = Join-Path $installDir 'web'
    New-Item -ItemType Directory -Path $webDir -Force | Out-Null
    $uiDest = Join-Path $webDir 'ui'
    $uiPrev = Join-Path $webDir '.ui.prev'
    $uiStage = Join-Path $webDir ('.ui.stage-' + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $uiStage | Out-Null
    Copy-Item -Path (Join-Path $uiSrc '*') -Destination $uiStage -Recurse -Force
    if (-not (Test-Path -LiteralPath (Join-Path $uiStage 'index.html') -PathType Leaf)) {
        Remove-Tree $uiStage
        throw 'install-release: staged web\ui is missing index.html - refusing to swap it in'
    }
    if (Test-Path -LiteralPath $uiPrev) { Remove-Tree $uiPrev }
    if (Test-Path -LiteralPath $uiDest) { Move-Item -LiteralPath $uiDest -Destination $uiPrev }
    try {
        Move-Item -LiteralPath $uiStage -Destination $uiDest
    } catch {
        if (Test-Path -LiteralPath $uiPrev) { Move-Item -LiteralPath $uiPrev -Destination $uiDest }
        Remove-Tree $uiStage
        throw
    }
    Remove-Tree $uiPrev
    Write-Host "Installed WebUI bundle -> $uiDest"

    $running = @(Get-Process -Name 'kervan-core', 'kervan-web' -ErrorAction SilentlyContinue)
    if ($running.Count -gt 0) { Write-Host 'WARNING: a kervan-core / kervan-web process is running - restart it.' }
    else { Write-Host 'INFO: restart any running kervan-core / kervan-web service to pick up this update.' }

    Write-Host ""
    Write-Host "Kervan $tag ($target) installed into $installDir"
    Write-Host 'Note: this installs the daemon, team CLI and web gateway only.'
    Write-Host 'The kervan chat CLI and chat gateways still install from source (install.ps1).'
} finally {
    Remove-Tree $workDir
}
