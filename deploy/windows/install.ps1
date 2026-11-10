# Kervan Windows Service - User-First Installation Script
#
# The main onboarding gate for Windows: registers the Kervan daemon as a
# Windows service and pins ONE rendezvous directory (KERVAN_SOCKET_DIR) so
# the service and your user-session CLI/gateways always meet on the same
# pipe + discovery metadata, regardless of the service account's context.
#
# Usage:
#   PowerShell -ExecutionPolicy Bypass -File install.ps1                    # interactive, LocalSystem
#   install.ps1 -DaemonPath C:\kervan\kervan-core.exe                       # explicit exe (build or release asset)
#   install.ps1 -NonInteractive                                             # automation: never prompts
#   install.ps1 -RunAs CurrentUser                                          # service runs as you (asks password)
#   install.ps1 -Uninstall [-Purge]                                         # delegate to uninstall.ps1
#
# Docs: deploy/windows/README.md

#Requires -Version 5.1
#Requires -RunAsAdministrator
[CmdletBinding()]
param(
    # Direct path to kervan-core.exe (repo build output or extracted release asset).
    [string]$DaemonPath,

    # Service account. LocalSystem (default) needs no password; its config
    # home is pinned to C:\ProgramData\kervan\home via a service-scoped
    # KERVAN_HOME. CurrentUser runs the service as you (password required).
    [ValidateSet('LocalSystem', 'CurrentUser')]
    [string]$RunAs = 'LocalSystem',

    # Never prompt: existing services are replaced without asking; modes
    # that would need a password fail with guidance instead.
    [switch]$NonInteractive,

    # Uninstall mode - delegates to uninstall.ps1 with the same flags.
    [switch]$Uninstall,

    # Only with -Uninstall: passed through (removes service data + user data).
    [switch]$Purge
)

$ErrorActionPreference = 'Stop'

# ── Constants (service name must match windows_service.rs SERVICE_NAME) ──
$serviceName  = 'KervanDaemon'
$exeName      = 'kervan-core.exe'
$releaseUrl   = 'https://github.com/ozgurulukir/kervan/releases'
$machineRoot  = Join-Path $env:ProgramData 'kervan'
$machineSock  = Join-Path $machineRoot 'sockets'
$machineHome  = Join-Path $machineRoot 'home'
$userSockDir  = Join-Path ([System.IO.Path]::GetTempPath()) 'kervan-sockets'
# Discovery meta the daemon writes next to its socket: kervan.sock -> kervan.json
$metaFileName = 'kervan.json'

function Write-Step([string]$m) { Write-Host "[*] $m" -ForegroundColor Cyan }
function Write-Ok([string]$m)   { Write-Host "[OK] $m" -ForegroundColor Green }
function Write-Warn([string]$m) { Write-Host "[!] $m" -ForegroundColor Yellow }
function Fail([string]$m)       { Write-Host "[X] $m" -ForegroundColor Red; exit 1 }

# ── Dual-mode: uninstall ────────────────────────────────────────────────
if ($Uninstall) {
    & (Join-Path $PSScriptRoot 'uninstall.ps1') -NonInteractive:$NonInteractive -Purge:$Purge -DaemonPath:$DaemonPath
    exit $LASTEXITCODE
}

Write-Host '============================================================'
Write-Host '  Kervan Windows Service - Installation' -ForegroundColor Cyan
Write-Host '============================================================'

# ── 1. Resolve the daemon executable ────────────────────────────────────
# Order: -DaemonPath > repo build output > PATH.
function Resolve-DaemonExe {
    if ($DaemonPath) {
        $resolved = Resolve-Path -LiteralPath $DaemonPath -ErrorAction SilentlyContinue
        if (-not $resolved -or -not (Test-Path -LiteralPath $resolved.Path -PathType Leaf)) {
            Fail "-DaemonPath not found: $DaemonPath"
        }
        return $resolved.Path
    }
    $repoBuild = [System.IO.Path]::GetFullPath(
        (Join-Path $PSScriptRoot "..\..\kervan-core\target\release\$exeName"))
    if (Test-Path -LiteralPath $repoBuild -PathType Leaf) { return $repoBuild }
    $onPath = Get-Command $exeName -ErrorAction SilentlyContinue
    if ($onPath) { return $onPath.Source }
    return $null
}

$exe = Resolve-DaemonExe
if (-not $exe) {
    Write-Host ''
    Write-Host "No $exeName found (searched: -DaemonPath, repo build, PATH)." -ForegroundColor Yellow
    Write-Host 'Install from a release asset:'
    Write-Host "  1. Open $releaseUrl"
    Write-Host '  2. Download the Windows x86_64 asset (name may differ until the'
    Write-Host '     first Windows release ships - auto-download is a tracked follow-up).'
    Write-Host "  3. Extract it, then re-run:"
    Write-Host "       install.ps1 -DaemonPath <extracted>\$exeName"
    exit 1
}
Write-Ok "Daemon executable: $exe"

# ── 2. Resolve service account + shared rendezvous directory ────────────
# LocalSystem resolves %TEMP% as C:\Windows\Temp and ~ as the SYSTEM profile,
# so without a pinned KERVAN_SOCKET_DIR the service's discovery metadata
# lands where the user CLI can never find it. Pinning one directory fixes
# that; the same variable is honored by kervan-core (paths::socket_dir) and
# ts-ipc (getSocketDir).
switch ($RunAs) {
    'LocalSystem' {
        $socketDir   = $machineSock
        $envScope    = 'Machine'
        $serviceHome = $machineHome      # service-scoped KERVAN_HOME (config/trust)
    }
    'CurrentUser' {
        $socketDir   = $userSockDir      # today's default, pinned explicitly
        $envScope    = 'User'
        $serviceHome = $null             # the user profile is already correct
    }
}

Write-Step "Preparing rendezvous directory: $socketDir"
New-Item -ItemType Directory -Force -Path $socketDir | Out-Null
[Environment]::SetEnvironmentVariable('KERVAN_SOCKET_DIR', $socketDir, $envScope)
$env:KERVAN_SOCKET_DIR = $socketDir
Write-Ok "KERVAN_SOCKET_DIR set ($envScope scope; visible in NEW shells)"
if ($serviceHome) {
    New-Item -ItemType Directory -Force -Path $serviceHome | Out-Null
}

# ── 3. Replace an existing service ──────────────────────────────────────
# Re-running the installer over an existing service is the upgrade path:
# remove, re-register, start (the exe is replaced outside the service by
# rebuilding or re-extracting at the same path).
$existing = Get-Service -Name $serviceName -ErrorAction SilentlyContinue
if ($existing) {
    if ($NonInteractive) {
        Write-Warn "Service '$serviceName' exists - replacing it (-NonInteractive)."
    } else {
        $response = Read-Host "Service '$serviceName' already exists. Remove and reinstall? (y/N)"
        if ($response -notmatch '^[yY]') {
            Write-Host 'Aborted.' -ForegroundColor Red
            exit 1
        }
    }
    & $exe --uninstall-service
    if ($LASTEXITCODE -ne 0) {
        Fail "could not remove existing service (exit $LASTEXITCODE). Stop it manually: Stop-Service $serviceName"
    }
}

# ── 4. Register the service ─────────────────────────────────────────────
# The binary's self-install writes the binPath with correct quoting for
# spaces ("C:\path\kervan-core.exe" --run-as-service), start=auto and the
# services.msc description.
Write-Step 'Registering service (quoted binPath, start=auto)...'
& $exe --install-service
if ($LASTEXITCODE -ne 0) {
    Fail "service registration failed (exit $LASTEXITCODE)"
}

# Failure recovery: restart the service after crashes (first three failures,
# counter resets after a day of stability).
$failureOut = (sc.exe failure $serviceName reset= 86400 actions= restart/5000/restart/5000/restart/5000 | Out-String).Trim()
if ($LASTEXITCODE -ne 0) {
    $reason = ($failureOut -split "`r?`n" | Select-Object -First 1)
    Write-Warn "sc.exe failure returned $LASTEXITCODE - crash-recovery policy not applied: $reason"
} else {
    Write-Ok 'Crash recovery: restart after 5s (up to 3 consecutive failures/day)'
}

# ── 5. CurrentUser: reconfigure the logon account ───────────────────────
if ($RunAs -eq 'CurrentUser') {
    Write-Warn 'CurrentUser mode needs your account password for the service logon.'
    Write-Warn 'It is passed to sc.exe on its command line (briefly visible in the process list).'
    if ($NonInteractive) {
        Fail 'CurrentUser + NonInteractive cannot prompt for a password. Use -RunAs LocalSystem (default) or run interactively.'
    }
    $sec   = Read-Host "Password for '$env:USERDOMAIN\$env:USERNAME'" -AsSecureString
    $plain = [Runtime.InteropServices.Marshal]::PtrToStringAuto(
        [Runtime.InteropServices.Marshal]::SecureStringToBSTR($sec))
    if ($plain.Contains('"')) {
        Fail 'the password contains a double quote, which PowerShell 5.1 cannot pass to sc.exe uncorrupted. Change the password, or use -RunAs LocalSystem (default).'
    }
    sc.exe config $serviceName obj= "$env:USERDOMAIN\$env:USERNAME" password= "$plain"
    $plain = $null
    if ($LASTEXITCODE -ne 0) {
        Fail "sc config failed (exit $LASTEXITCODE). The service is still registered as LocalSystem - run uninstall.ps1 to clean up."
    }
}

# ── 6. Service-scoped environment (reliable for any service account) ────
# SCM merges HKLM\...\Services\<name>\Environment into the service process
# environment; unlike machine-scope variables it is read on every start.
try {
    $svcEnv = @("KERVAN_SOCKET_DIR=$socketDir")
    if ($serviceHome) {
        $svcEnv += "KERVAN_HOME=$serviceHome"
        # Several daemon subsystems read $HOME directly (memory store, user
        # profile, cron) — pin it too so every resolver lands in one home.
        $svcEnv += "HOME=$serviceHome"
    }
    New-ItemProperty -Path "HKLM:\SYSTEM\CurrentControlSet\Services\$serviceName" `
        -Name Environment -PropertyType MultiString -Value $svcEnv -Force | Out-Null
    $envNote = if ($serviceHome) { 'KERVAN_SOCKET_DIR + service HOME/KERVAN_HOME' } else { 'KERVAN_SOCKET_DIR' }
    Write-Ok "Service-scoped environment written ($envNote)"
} catch {
    $svcEnvFailed = $true
    Write-Warn "could not write service Environment value: $($_.Exception.Message)"
    Write-Warn 'machine/user-scope variable only - the service may not see it until a REBOOT (SCM caches system env at boot)'
}

# ── 7. Start + readiness probe ──────────────────────────────────────────
Write-Step 'Starting service...'
$metaPath      = Join-Path $socketDir $metaFileName
$installStart  = Get-Date
if (Test-Path $metaPath) {
    try {
        Remove-Item $metaPath -ErrorAction Stop   # drop stale meta from prior runs
    } catch {
        Write-Warn "could not remove stale meta (freshness check will compensate): $($_.Exception.Message)"
    }
}
try {
    Start-Service -Name $serviceName
} catch {
    if ($RunAs -eq 'CurrentUser') {
        Fail "service failed to start: $($_.Exception.Message). Common cause: the account lacks the 'Log on as a service' right (error 1069) - grant it in secpol.msc, or use -RunAs LocalSystem."
    }
    Fail "service failed to start: $($_.Exception.Message)"
}

$ready    = $false
$deadline = (Get-Date).AddSeconds(30)
while ((Get-Date) -lt $deadline) {
    $svc = Get-Service -Name $serviceName
    if ($svc.Status -ne 'Running') { break }
    if (Test-Path $metaPath) {
        # Freshness guard: a stale meta from a previous run (deletion failed,
        # AV lock) must not pass as readiness.
        try {
            $meta   = Get-Content $metaPath -Raw | ConvertFrom-Json
            $stale  = [DateTimeOffset]::Parse($meta.started_at) -lt $installStart
        } catch {
            $stale = $true
        }
        if (-not $stale) { $ready = $true; break }
    }
    Start-Sleep -Milliseconds 500
}

$svc = Get-Service -Name $serviceName
if ($ready) {
    Write-Ok "Daemon is up (discovery meta observed: $metaPath)"
} elseif ($svc.Status -eq 'Running') {
    Write-Warn "Service is Running but discovery meta did not appear within 30s - see README troubleshooting."
} else {
    Write-Warn "Service status: $($svc.Status) (expected Running) - see README troubleshooting."
}

# ── 8. Post-install summary ─────────────────────────────────────────────
$repoRoot = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..'))
$cliMjs   = Join-Path $repoRoot 'ts-ipc\dist\kervan.mjs'
if (Test-Path $cliMjs) {
    $healthCmd = "node `"$cliMjs`" health"
} else {
    $healthCmd = "npx tsx `"$repoRoot\ts-ipc\cli.ts`" health"
}
$configHome = if ($serviceHome) { "$serviceHome (KERVAN_HOME, service-scoped)" } else { "$env:USERPROFILE\.kervan (shared with your CLI)" }

Write-Host ''
Write-Host '============================================================'
if ($ready) {
    Write-Host '  Installation Complete' -ForegroundColor Green
} else {
    Write-Host '  Installation completed WITH WARNINGS - review [!] lines above' -ForegroundColor Yellow
}
Write-Host '============================================================'
Write-Host ''
Write-Host "Service:         $serviceName ($($svc.Status), startup: $($svc.StartType))"
Write-Host "Account:         $(if ($RunAs -eq 'LocalSystem') { 'LocalSystem' } else { "$env:USERDOMAIN\$env:USERNAME" })"
Write-Host "Daemon:          $exe"
Write-Host 'Pipe:            \\.\pipe\kervan-kervan.sock'
$rendezvousNote = if ($svcEnvFailed) { "$socketDir (UNVERIFIED - service env write failed, see warnings above)" } else { $socketDir }
Write-Host "Rendezvous dir:  $rendezvousNote"
Write-Host "Service config:  $configHome"
Write-Host ''
Write-Host 'Logs (current gap): the daemon logs to stdout only; Windows'
Write-Host 'service mode has no file logging yet (tracked follow-up). For'
Write-Host 'visible logs run `kervan-core.exe --daemon` in a terminal.'
Write-Host 'Service start/stop errors: Event Viewer > Windows Logs > Application.'
Write-Host ''
Write-Host 'Next steps:'
if ($serviceHome) {
    Write-Host "  1. Seed the service config: copy %USERPROFILE%\.kervan\config.json"
    Write-Host "     to $serviceHome\config.json (the service cannot read your profile)."
} else {
    Write-Host '  1. Config is shared with your CLI - nothing to copy.'
}
Write-Host '  2. Open a NEW terminal (env vars reach new shells only) and test:'
Write-Host "       $healthCmd"
Write-Host '  3. Permission asks (trust cards) surface in the connected CLI/gateway.'
Write-Host ''
Write-Host 'Manage:'
Write-Host "  Start:   Start-Service $serviceName"
Write-Host "  Stop:    Stop-Service $serviceName"
Write-Host "  Restart: Restart-Service $serviceName"
Write-Host "  Status:  Get-Service $serviceName"
Write-Host ''
Write-Host 'Upgrade:   rebuild/re-extract the exe at the same path, then Restart-Service'
Write-Host "           (or re-run install.ps1 -NonInteractive)."
Write-Host "Uninstall: PowerShell -ExecutionPolicy Bypass -File uninstall.ps1 [-Purge]"
Write-Host ''
Write-Host 'Or via services.msc (search "services" in the Start menu).'

# Automation contract: a non-ready install must not look successful.
if (-not $ready) { exit 1 }
