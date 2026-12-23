# Kervan Windows Installer — builds binaries, bundles CLI, installs global launchers,
# and optionally registers the KervanDaemon background daemon (ScheduledTask or MachineService).
#
# Usage: .\install.ps1 [-ForceDeps] [-SkipBuild] [-NoPath] [-InstallService]
#                      [-Mode Auto|ScheduledTask|MachineService] [-RunAs LocalSystem|CurrentUser] [-NonInteractive]

#Requires -Version 5.1
[CmdletBinding()]
param(
    [switch]$ForceDeps,
    [switch]$SkipBuild,
    [switch]$NoPath,
    [switch]$InstallService,
    [ValidateSet('Auto', 'ScheduledTask', 'MachineService')]
    [string]$Mode = 'Auto',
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

# Lock probe, restore, ScheduledTask & update-flow helpers live in deploy\windows\.
. (Join-Path $PSScriptRoot 'deploy\windows\install-common.ps1')
. (Join-Path $PSScriptRoot 'deploy\windows\scheduled-task.ps1')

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
        cargo build --release --locked --quiet
        if ($LASTEXITCODE -ne 0) { Fail "cargo build failed (exit $LASTEXITCODE)" }
        if (-not (Test-Path (Join-Path $releaseDir 'kervan-team.exe'))) {
            cargo build --release --locked --bin kervan-team --quiet
            if ($LASTEXITCODE -ne 0) { Fail "cargo build --bin kervan-team failed (exit $LASTEXITCODE)" }
        }
        # kervan-web is a workspace sibling; build it from the root so the
        # shared target-dir picks it up (#1229, #1235 cutover).
        Push-Location $repoRoot
        try {
            cargo build --release --locked -p kervan-web --quiet
            if ($LASTEXITCODE -ne 0) { Fail "cargo build -p kervan-web failed (exit $LASTEXITCODE)" }
        } finally {
            Pop-Location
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

if (Test-Path (Join-Path $repoRoot 'ui')) {
    Write-Step 'Building WebUI bundle (ui/dist)...'
    Push-Location $repoRoot
    try {
        npm run build:ui
        if ($LASTEXITCODE -ne 0) { Fail "WebUI build failed (exit $LASTEXITCODE)" }
    } finally {
        Pop-Location
    }
    $uiIndex = Join-Path $repoRoot 'ui\dist\index.html'
    if (-not (Test-Path $uiIndex)) {
        Fail "ui\dist\index.html missing after build; cannot install WebUI assets"
    }
    Write-Ok 'WebUI bundle ready (ui\dist)'
}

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
$installedWeb  = Join-Path $installDir 'bin\kervan-web.exe'
$serviceStoppedForLock = $false
$taskStoppedForLock = $false
foreach ($pair in @(
    @{ Src = (Join-Path $releaseDir 'kervan-core.exe'); Dst = $installedCore },
    @{ Src = (Join-Path $releaseDir 'kervan-team.exe'); Dst = $installedTeam },
    @{ Src = (Join-Path $releaseDir 'kervan-web.exe');  Dst = $installedWeb  }
)) {
    if (-not (Test-Path $pair.Src)) {
        Write-Warn "Binary not found: $($pair.Src)"
        continue
    }
    if (Test-FileLocked $pair.Dst) {
        if (Test-KervanScheduledTaskRunning) {
            Write-Step 'Stopping per-user KervanDaemon task to release binary lock...'
            Stop-KervanScheduledTaskAndWait -ExePath $installedCore
            $taskStoppedForLock = $true
        }
        $svc = Get-Service KervanDaemon -ErrorAction SilentlyContinue |
            Where-Object Status -eq 'Running'
        $isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
            [Security.Principal.WindowsBuiltInRole]::Administrator)
        if (-not (Test-FileLocked $pair.Dst)) {
            # Released when the per-user ScheduledTask stopped.
        } elseif ($svc -and $isAdmin) {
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

$uiDistSrc = Join-Path $repoRoot 'ui\dist'
if (Test-Path $uiDistSrc) {
    $uiDest = Join-Path $installDir 'web\ui'
    $uiParent = Split-Path -Parent $uiDest
    New-Item -ItemType Directory -Force -Path $uiParent | Out-Null
    $uiStage = Join-Path $uiParent ".ui.stage.$PID"
    if (Test-Path $uiStage) { Remove-Item -Path $uiStage -Recurse -Force }
    Copy-Item -Path $uiDistSrc -Destination $uiStage -Recurse -Force
    if (-not (Test-Path (Join-Path $uiStage 'index.html'))) {
        Remove-Item -Path $uiStage -Recurse -Force
        Fail "Staged WebUI bundle is missing index.html at $uiStage"
    }
    if (Test-Path $uiDest) { Remove-Item -Path $uiDest -Recurse -Force }
    Move-Item -Path $uiStage -Destination $uiDest
    Write-Ok "WebUI bundle -> $uiDest"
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
    'ts-ipc/cli.ts', 'gateways/web/src/export.ts',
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
    @{ Name = 'kervan-telegram'; Entry = 'gateways\telegram\src\gateway.ts' },
    @{ Name = 'kervan-feishu';   Entry = 'gateways\feishu\src\gateway.ts' },
    @{ Name = 'kervan-whatsapp'; Entry = 'gateways\whatsapp\src\gateway.ts' }
)
foreach ($l in $launchers) {
    Write-CmdLauncher $l.Name ($envHeader + $l.Extra + "`ncall `"%KERVAN_HOME%\node_modules\.bin\tsx.cmd`" `"%KERVAN_HOME%\$($l.Entry)`" %*")
}
# #1298: the web gateway is the Rust binary in bin\ (#1235 retired the tsx
# launcher), but a bare exe launch left KERVAN_WEB_DEFAULT_ROOTS unset, so
# the launcher-default rung was dead and a fresh install fell through to the
# launch cwd. Re-pin the knob in a thin .cmd wrapper (same exec shape as the
# other launchers); an operator-set value still wins via `if not defined`.
Write-CmdLauncher 'kervan-web' ($envHeader + @"

if not defined KERVAN_WEB_DEFAULT_ROOTS set "KERVAN_WEB_DEFAULT_ROOTS=%USERPROFILE%"
call "%KERVAN_HOME%\bin\kervan-web.exe" %*
"@)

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

# 9. Optional background daemon registration (per-user ScheduledTask or MachineService)
$serviceScript = Join-Path $repoRoot 'deploy\windows\install.ps1'
if ($InstallService) {
    $effectiveMode = Resolve-WindowsInstallMode -Mode $Mode -RunAsExplicit $PSBoundParameters.ContainsKey('RunAs')
    Invoke-WindowsDaemonInstall -ServiceScript $serviceScript -DaemonExe $installedCore `
        -EffectiveMode $effectiveMode -RunAs $RunAs -NonInteractive:$NonInteractive
}
if ($serviceStoppedForLock -and -not $InstallService) {
    Write-Step 'Restarting KervanDaemon service...'
    Start-Service KervanDaemon
    Write-Ok 'KervanDaemon restarted'
} elseif ($taskStoppedForLock -and -not $InstallService) {
    Write-Step 'Restarting KervanDaemon task...'
    Start-ScheduledTask -TaskName KervanDaemon
}
if ($serviceStoppedForLock -or $taskStoppedForLock -or $InstallService) {
    Wait-DaemonHealth -BundlePath (Join-Path $repoRoot 'ts-ipc\dist\kervan.mjs')
}
Write-Host ''
Write-Ok 'Kervan Windows installation complete!'
Write-Host 'Update anytime: git pull, then re-run this installer.' -ForegroundColor Cyan
# Since #1235 the web gateway is the Rust binary in bin\, not a tsx launcher.
# A running binary keeps the code it loaded at spawn, so it must be restarted
# to pick up an update. Detection is best-effort; the notice prints either way.
$webGatewayProcs = @(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue |
    Where-Object { $_.CommandLine -like '*bin\kervan-web.exe*' })
if ($webGatewayProcs.Count -gt 0) {
    Write-Warn "Detected a running kervan-web gateway. A gateway running during this update keeps the modules it loaded at spawn - restart it to pick up this update."
} else {
    Write-Host 'If a kervan-web gateway was running during this update, it keeps the modules it loaded at spawn - restart it to pick up this update.' -ForegroundColor Cyan
}
Write-Host 'Next steps (open a NEW terminal so PATH updates take effect):' -ForegroundColor Cyan
Write-Host '  1. kervan init          # configure your LLM provider'
if (-not $InstallService) {
    Write-Host "  2. (Optional) Register background daemon: `"$serviceScript`" -DaemonPath `"$installedCore`" [-Mode ScheduledTask|MachineService]"
}
Write-Host '  3. kervan health        # verify daemon connection'
