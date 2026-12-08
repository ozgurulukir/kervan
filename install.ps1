# Kervan Windows Installer — builds binaries, bundles CLI, installs global launchers,
# and optionally registers the KervanDaemon Windows service.
#
# Usage:
#   .\install.ps1 [-ForceDeps] [-SkipBuild] [-NoPath] [-InstallService]
#                 [-RunAs LocalSystem|CurrentUser] [-NonInteractive]

#Requires -Version 5.1
[CmdletBinding()]
param(
    [switch]$ForceDeps,
    [switch]$SkipBuild,
    [switch]$NoPath,
    [switch]$InstallService,
    [ValidateSet('LocalSystem', 'CurrentUser')]
    [string]$RunAs = 'LocalSystem',
    [switch]$NonInteractive
)

$ErrorActionPreference = 'Stop'
$repoRoot = $PSScriptRoot
$installDir = if ($env:KERVAN_HOME) { $env:KERVAN_HOME.Trim() } else { Join-Path $env:USERPROFILE '.kervan' }
$binDir = if ($env:KERVAN_BIN_DIR) { $env:KERVAN_BIN_DIR.Trim() } else { Join-Path $installDir 'bin' }

function Write-Step([string]$m) { Write-Host "[*] $m" -ForegroundColor Cyan }
function Write-Ok([string]$m)   { Write-Host "[OK] $m" -ForegroundColor Green }
function Write-Warn([string]$m) { Write-Host "[!] $m" -ForegroundColor Yellow }
function Fail([string]$m)       { Write-Host "[X] $m" -ForegroundColor Red; exit 1 }

# Lock probe, restore helper, and the update-flow helpers (deps stamp,
# self-elevation offer, health wait) live in deploy\windows\install-common.ps1.
. (Join-Path $PSScriptRoot 'deploy\windows\install-common.ps1')

# Guard against dangerous KERVAN_HOME overrides (root drive or user profile itself).
if (-not $installDir -or -not [System.IO.Path]::IsPathRooted($installDir)) {
    Fail "KERVAN_HOME must be an absolute path, got: '$installDir'"
}
$normInstall = [System.IO.Path]::GetFullPath($installDir).TrimEnd('\')
$normProfile = [System.IO.Path]::GetFullPath($env:USERPROFILE).TrimEnd('\')
if ($normInstall -eq $normProfile -or $normInstall -match '^[A-Za-z]:$') {
    Fail "Refusing to install into KERVAN_HOME='$installDir'. Use a dedicated directory such as $env:USERPROFILE\.kervan."
}

Write-Host '========================================' -ForegroundColor Cyan
Write-Host '         Kervan Windows Installer       ' -ForegroundColor Cyan
Write-Host '========================================' -ForegroundColor Cyan

# 0. Check prerequisites
foreach ($cmd in @('cargo', 'node', 'npm')) {
    if (-not (Get-Command $cmd -ErrorAction SilentlyContinue)) {
        Fail "Required command '$cmd' not found on PATH."
    }
}

# 1. Build Rust core (kervan-core + kervan-team)
$releaseDir = Join-Path $repoRoot 'kervan-core\target\release'
if (-not $SkipBuild) {
    Write-Step 'Building Rust core (release)...'
    Push-Location (Join-Path $repoRoot 'kervan-core')
    try {
        cargo build --release --quiet
        if ($LASTEXITCODE -ne 0) { Fail "cargo build failed (exit $LASTEXITCODE)" }
        if (-not (Test-Path (Join-Path $releaseDir 'kervan-team.exe'))) {
            cargo build --release --bin kervan-team --quiet
            if ($LASTEXITCODE -ne 0) { Fail "cargo build --bin kervan-team failed (exit $LASTEXITCODE)" }
        }
    } finally {
        Pop-Location
    }
    Write-Ok 'Rust core built'
}

# 2. Install npm workspace dependencies & build CLI bundle.
#    Update-aware (#926): a git pull that changes package-lock.json must
#    reinstall - node_modules existence alone would leave stale deps behind,
#    and the gateways run tsx from source. The lockfile hash is stamped into
#    node_modules after a successful ci and re-checked on every run.
$nodeModules = Join-Path $repoRoot 'node_modules'
$lockfile = Join-Path $repoRoot 'package-lock.json'
$stampPath = Join-Path $nodeModules '.kervan-deps-stamp'
# Deliberately NOT Get-FileHash: when powershell.exe 5.1 is launched from a
# pwsh 7 context, the inherited PSModulePath hides the System32 modules and
# Get-FileHash fails to autoload (#931 CI). Raw .NET has no such dependency,
# and 'X2' keeps the uppercase-hex convention Get-FileHash had.
$lockHash = if (Test-Path $lockfile) {
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        -join ($sha.ComputeHash([System.IO.File]::ReadAllBytes($lockfile)) |
            ForEach-Object { $_.ToString('X2') })
    } finally {
        $sha.Dispose()
    }
} else { $null }
$needDeps = -not (Test-Path $nodeModules) -or $ForceDeps
if (-not $needDeps -and $lockHash -and -not (Test-DepsStampCurrent $stampPath $lockHash)) {
    Write-Warn 'package-lock.json changed since the last install (git pull?) - reinstalling workspace dependencies...'
    $needDeps = $true
}
if ($needDeps) {
    Write-Step 'Installing workspace dependencies (npm ci)...'
    Push-Location $repoRoot
    try {
        npm ci --prefer-offline --no-audit --no-fund --silent
        if ($LASTEXITCODE -ne 0) {
            Fail "npm ci failed (exit $LASTEXITCODE). Fix the error above or run 'npm install' manually."
        }
    } finally {
        Pop-Location
    }
    if ($lockHash) { Set-Content -Path $stampPath -Value $lockHash -Encoding ASCII }
}
Write-Step 'Building fast CLI bundle (esbuild)...'
Push-Location $repoRoot
try {
    npm run build -w kervan-ipc --silent
    if ($LASTEXITCODE -ne 0) { Fail "CLI bundle build failed (exit $LASTEXITCODE)" }
} finally {
    Pop-Location
}
Write-Ok 'CLI bundle ready (ts-ipc\dist\kervan.mjs)'

# 3. Create install directories
$workspaceDir = Join-Path $installDir 'workspace'
New-Item -ItemType Directory -Force -Path $binDir, (Join-Path $installDir 'bin'), $workspaceDir | Out-Null
$wsGitignore = Join-Path $workspaceDir '.gitignore'
if (-not (Test-Path $wsGitignore)) {
    Set-Content -Path $wsGitignore -Value "*`n!.gitignore" -Encoding ASCII
}

# 4. Copy Rust binaries into $installDir\bin (and $binDir if different).
#    A RUNNING KervanDaemon holds a kernel image lock on kervan-core.exe (the
#    service binPath usually IS this file), so a plain Copy-Item dies mid-run
#    and the documented "re-run install.ps1 to upgrade" path breaks. The lock
#    probe and the restore helper live in deploy\windows\install-common.ps1.
$installedCore = Join-Path $installDir 'bin\kervan-core.exe'
$installedTeam = Join-Path $installDir 'bin\kervan-team.exe'
$serviceStoppedForLock = $false
foreach ($pair in @(
    @{ Src = (Join-Path $releaseDir 'kervan-core.exe'); Dst = $installedCore },
    @{ Src = (Join-Path $releaseDir 'kervan-team.exe'); Dst = $installedTeam }
)) {
    if (-not (Test-Path $pair.Src)) {
        Write-Warn "Binary not found: $($pair.Src)"
        continue
    }
    if (Test-FileLocked $pair.Dst) {
        $svc = Get-Service KervanDaemon -ErrorAction SilentlyContinue |
            Where-Object Status -eq 'Running'
        $isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
            [Security.Principal.WindowsBuiltInRole]::Administrator)
        if ($svc -and $isAdmin) {
            Write-Step 'KervanDaemon is running and holds the binary lock - stopping it for the copy...'
            Stop-Service KervanDaemon -Force
            if (Test-FileLocked $pair.Dst) {
                # The lock was held by something else (a foreground daemon) -
                # put the service back the way we found it before failing.
                $restoreNote = 'The service has been started again.'
                try {
                    Start-Service KervanDaemon -ErrorAction Stop
                } catch {
                    $restoreNote = 'KervanDaemon could NOT be restarted - run Start-Service KervanDaemon after clearing the lock.'
                }
                Fail @"
$($pair.Dst) is still locked even with KervanDaemon stopped - a foreground
'kervan-core' daemon is holding it. Stop it ('Get-Process kervan-core', then
'Stop-Process -Name kervan-core -Force') and re-run. $restoreNote
"@
            }
            $serviceStoppedForLock = $true
        } elseif ($svc) {
            # Non-elevated interactive runs get a self-elevation offer (one
            # UAC prompt, same parameters; the elevated re-run stops the
            # service for the copy and restarts it) - #926. -NonInteractive
            # returns here and fails with the manual route below.
            Offer-SelfElevatedRerun -LockedPath $pair.Dst -ScriptPath $PSCommandPath `
                -BoundParameters $PSBoundParameters -NonInteractive:$NonInteractive
            Fail @"
$($pair.Dst) is locked by the running KervanDaemon service and this shell is not elevated.
Either run this installer from an elevated shell (it stops and later restarts the service),
or stop the service first and re-run:
    Stop-Service KervanDaemon
    PowerShell -ExecutionPolicy Bypass -File "$PSCommandPath" -InstallService
"@
        } else {
            # The lock may belong to a foreground daemon OR to a second binary
            # (a running kervan-team) while the service is already stopped for
            # the first pair - restore it if this run stopped it, then fail.
            Restart-ServiceIfWeStoppedIt
            Fail @"
$($pair.Dst) is locked by another process - most likely a foreground 'kervan-core' daemon
or a running 'kervan-team' invocation (check 'Get-Process kervan-core kervan-team').
Stop it and re-run. If this run had stopped KervanDaemon to release the other binary's
lock, it has been started again.
"@
        }
    }
    Copy-Item -Path $pair.Src -Destination $pair.Dst -Force
    Write-Ok "Installed $(Split-Path -Leaf $pair.Dst) -> $($pair.Dst)"
}

# 5. Built-in skills
$skillsSrc = Join-Path $repoRoot '.kervan\skills'
if ((Test-Path $skillsSrc) -and (Test-Path $installedCore)) {
    $prevHome = $env:KERVAN_HOME
    $env:KERVAN_HOME = $installDir
    try {
        & $installedCore skills install --bundled --source $skillsSrc
        if ($LASTEXITCODE -eq 0) {
            Write-Ok "Built-in skills -> $installDir\skills"
        } else {
            Write-Warn "Bundled-skill installer exited with $LASTEXITCODE (continuing)."
        }
    } finally {
        $env:KERVAN_HOME = $prevHome
    }
}

# 6. Self-contained destination workspace (Unix #743/#773 parity): deploy the
#    TS sources, their dependency trees, and the bundle INTO $installDir so the
#    launchers never need the repo clone at runtime — moving or deleting the
#    clone leaves the installed commands working. The mirror helper recreates
#    the npm workspace links as junctions INTO THE DESTINATION (npm's links in
#    the repo are absolute junctions to the clone and must never be copied).
$workspacePkgs = @('ts-ipc', 'gateways\telegram', 'gateways\web', 'gateways\feishu', 'gateways\whatsapp')
$depsEntries = @(
    'ts-ipc/cli.ts', 'ts-ipc/tui/index.tsx', 'gateways/web/src/server.ts',
    'gateways/telegram/src/gateway.ts', 'gateways/feishu/src/gateway.ts',
    'gateways/whatsapp/src/gateway.ts'
)
foreach ($pkg in $workspacePkgs) {
    node (Join-Path $repoRoot 'scripts\install-workspace-pkg.mjs') $repoRoot $installDir $pkg
    if ($LASTEXITCODE -ne 0) {
        Restart-ServiceIfWeStoppedIt
        Fail "Workspace package install failed for $pkg (exit $LASTEXITCODE)"
    }
}
node (Join-Path $repoRoot 'scripts\install-ts-deps.mjs') $repoRoot $installDir $(if ($ForceDeps) { '1' } else { '0' }) @depsEntries
if ($LASTEXITCODE -ne 0) {
    Restart-ServiceIfWeStoppedIt
    Fail "Destination dependency mirror failed (exit $LASTEXITCODE)"
}
Write-Ok "Destination workspace -> $installDir (self-contained; the repo is only needed to rebuild)"

# WhatsApp gateways need two runtime patches inside their hoisted deps
# (baileys/libsignal); the patch script locates them relative to its own
# position in the COPIED tree, so it runs with the destination as cwd
# (install.sh does the same). Warning-only: a WhatsApp-less install must not
# fail over it.
$patchScript = Join-Path $installDir 'gateways\whatsapp\scripts\apply-crypto-patch.cjs'
if (Test-Path $patchScript) {
    Push-Location $installDir
    try {
        node $patchScript
        if ($LASTEXITCODE -ne 0) {
            Write-Warn "WhatsApp crypto patch exited with $LASTEXITCODE (continuing; kervan-whatsapp may not work)."
        }
    } finally {
        Pop-Location
    }
}

# Docs and engine test fixtures ride along for parity with the Unix install.
# Non-critical: a failed copy must not abort the install with the daemon still
# stopped from the lock step, so these warn and continue (the bash originals
# are `|| true` too).
$docsSrc = Join-Path $repoRoot 'docs'
$fixturesSrc = Join-Path $repoRoot 'kervan-core\tests\fixtures'
try {
    if (Test-Path $docsSrc) {
        New-Item -ItemType Directory -Force -Path (Join-Path $installDir 'docs') | Out-Null
        Copy-Item -Path (Join-Path $docsSrc '*.md') -Destination (Join-Path $installDir 'docs') -Force
    }
    if (Test-Path $fixturesSrc) {
        New-Item -ItemType Directory -Force -Path (Join-Path $installDir 'fixtures') | Out-Null
        Copy-Item -Path (Join-Path $fixturesSrc '*') -Destination (Join-Path $installDir 'fixtures') -Force -Recurse
    }
} catch {
    Restart-ServiceIfWeStoppedIt
    Write-Warn "Docs/fixtures copy failed (continuing): $($_.Exception.Message)"
}

# 7. Create .cmd launchers in $binDir — they point at the self-contained
#    destination, never at the repo clone.
function Write-CmdLauncher([string]$Name, [string]$Body) {
    $path = Join-Path $binDir "$Name.cmd"
    Set-Content -Path $path -Value $Body -Encoding ASCII
    Write-Ok "$Name -> $path"
}

$envHeader = @"
@echo off
setlocal
if not defined KERVAN_HOME set "KERVAN_HOME=$installDir"
set "KERVAN_CORE_BIN=%KERVAN_HOME%\bin\kervan-core.exe"
set "KERVAN_TEAM_BIN=%KERVAN_HOME%\bin\kervan-team.exe"
"@

Write-CmdLauncher 'kervan' ($envHeader + @"

if exist "%KERVAN_HOME%\ts-ipc\dist\kervan.mjs" (
  node "%KERVAN_HOME%\ts-ipc\dist\kervan.mjs" %*
) else (
  call "%KERVAN_HOME%\node_modules\.bin\tsx.cmd" "%KERVAN_HOME%\ts-ipc\cli.ts" %*
)
"@)

$launchers = @(
    @{ Name = 'kervan-tui';      Entry = 'ts-ipc\tui\index.tsx' },
    @{ Name = 'kervan-web';      Entry = 'gateways\web\src\server.ts'; Extra = "`nif not defined KERVAN_WEB_DEFAULT_ROOTS if defined USERPROFILE set `"KERVAN_WEB_DEFAULT_ROOTS=%USERPROFILE%`"" },
    @{ Name = 'kervan-telegram'; Entry = 'gateways\telegram\src\gateway.ts' },
    @{ Name = 'kervan-feishu';   Entry = 'gateways\feishu\src\gateway.ts' },
    @{ Name = 'kervan-whatsapp'; Entry = 'gateways\whatsapp\src\gateway.ts' }
)
foreach ($l in $launchers) {
    Write-CmdLauncher $l.Name ($envHeader + $l.Extra + "`ncall `"%KERVAN_HOME%\node_modules\.bin\tsx.cmd`" `"%KERVAN_HOME%\$($l.Entry)`" %*")
}

# 8. Add $binDir to User PATH (idempotent)
if (-not $NoPath) {
    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    $parts = if ($userPath) { $userPath -split ';' | Where-Object { $_ } } else { @() }
    $normBin = [System.IO.Path]::GetFullPath($binDir).TrimEnd('\')
    $already = $parts | Where-Object { $_.TrimEnd('\') -ieq $normBin }
    if (-not $already) {
        $newPath = ($parts + $normBin) -join ';'
        [Environment]::SetEnvironmentVariable('Path', $newPath, 'User')
        Write-Ok "Added $normBin to User PATH (effective in new terminals)"
    } else {
        Write-Ok "$normBin is already on User PATH"
    }
}

# 9. Optional Windows Service registration
$serviceScript = Join-Path $repoRoot 'deploy\windows\install.ps1'
if ($InstallService) {
    $isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
        [Security.Principal.WindowsBuiltInRole]::Administrator)
    $svcArgs = @('-ExecutionPolicy', 'Bypass', '-File', $serviceScript, '-DaemonPath', $installedCore, '-RunAs', $RunAs)
    if ($NonInteractive) { $svcArgs += '-NonInteractive' }
    # Start-Process joins -ArgumentList elements with spaces and does not
    # quote them, so pre-quote the path-bearing elements (a clone under
    # "C:\Users\John Doe\kervan" would otherwise split mid-path). The admin
    # branch passes the array to `& PowerShell` directly, which needs none.
    $svcArgsRunAs = @('-ExecutionPolicy', 'Bypass', '-File', ('"{0}"' -f $serviceScript), '-DaemonPath', ('"{0}"' -f $installedCore), '-RunAs', $RunAs)
    if ($NonInteractive) { $svcArgsRunAs += '-NonInteractive' }
    if ($isAdmin) {
        Write-Step 'Registering KervanDaemon Windows service...'
        & PowerShell @svcArgs
        if ($LASTEXITCODE -ne 0) {
            Restart-ServiceIfWeStoppedIt
            Fail "Service install failed (exit $LASTEXITCODE)"
        }
    } else {
        Write-Step 'Elevating to Administrator for KervanDaemon service registration...'
        try {
            $proc = Start-Process PowerShell -Verb RunAs -ArgumentList $svcArgsRunAs -Wait -PassThru
        } catch {
            Restart-ServiceIfWeStoppedIt
            Fail "Elevation was declined or failed: $($_.Exception.Message)"
        }
        if ($null -eq $proc.ExitCode -or $proc.ExitCode -ne 0) {
            Restart-ServiceIfWeStoppedIt
            Fail "Elevated service install failed (exit $($proc.ExitCode)). Check the elevated window's output or Event Viewer."
        }
    }
}

# If the binary copy stopped the running service to release its image lock,
# put the daemon back the way this run found it (the -InstallService path
# already starts the service as its last step).
if ($serviceStoppedForLock -and -not $InstallService) {
    Write-Step 'Restarting KervanDaemon (it was stopped to release the binary lock)...'
    Start-Service KervanDaemon
    Write-Ok 'KervanDaemon restarted'
}
# Every path that (re)started the service gets the best-effort health
# round-trip (#926): the plain lock-restart above, and the -InstallService
# registration whose service script only gates on socket-metadata readiness.
if ($serviceStoppedForLock -or $InstallService) {
    Wait-DaemonHealth -BundlePath (Join-Path $repoRoot 'ts-ipc\dist\kervan.mjs')
}

Write-Host ''
Write-Ok 'Kervan Windows installation complete!'
Write-Host 'Update anytime: git pull, then re-run this installer.' -ForegroundColor Cyan
Write-Host 'Next steps (open a NEW terminal so PATH updates take effect):' -ForegroundColor Cyan
Write-Host '  1. kervan init          # configure your LLM provider'
if (-not $InstallService) {
    Write-Host "  2. (Optional) Register background service (Administrator PowerShell):"
    Write-Host "     PowerShell -ExecutionPolicy Bypass -File `"$serviceScript`" -DaemonPath `"$installedCore`""
}
Write-Host '  3. kervan health        # verify daemon connection'
