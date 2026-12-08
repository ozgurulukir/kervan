# Kervan Windows Daemon - Installation Script (Per-User Scheduled Task or Machine Service)
#
# The main onboarding gate for Windows: registers KervanDaemon either as a
# per-user Scheduled Task ("At log on", interactive token, default on desktops)
# or as a Windows Machine Service (LocalSystem / CurrentUser), and pins
# KERVAN_SOCKET_DIR so daemon and CLI/gateways always meet on the same pipe.
#
# Usage: install.ps1 [-DaemonPath <exe>] [-Mode Auto|ScheduledTask|MachineService]
#                    [-RunAs LocalSystem|CurrentUser] [-NonInteractive] [-Uninstall [-Purge]]
#
# Docs: deploy/windows/README.md

#Requires -Version 5.1
[CmdletBinding()]
param(
    # Direct path to kervan-core.exe (repo build output or extracted release asset).
    [string]$DaemonPath,

    # Daemon hosting mode. Auto resolves to ScheduledTask on interactive desktops
    # (unless -RunAs is explicitly passed) and MachineService otherwise (#940).
    [ValidateSet('Auto', 'ScheduledTask', 'MachineService')]
    [string]$Mode = 'Auto',

    # Service account when -Mode MachineService is used. LocalSystem needs no
    # password; its config root is pinned via service-scoped KERVAN_HOME/HOME.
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

# Machine-root hardening (#831/#939) & ScheduledTask helpers (#940).
. (Join-Path $PSScriptRoot 'install-hardening.ps1')
. (Join-Path $PSScriptRoot 'scheduled-task.ps1')

# -- Constants (service name must match windows_service.rs SERVICE_NAME) --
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

# -- Dual-mode: uninstall ------------------------------------------------
if ($Uninstall) {
    & (Join-Path $PSScriptRoot 'uninstall.ps1') -NonInteractive:$NonInteractive -Purge:$Purge -DaemonPath:$DaemonPath
    exit $LASTEXITCODE
}

Write-Host '============================================================'
Write-Host '  Kervan Windows Service - Installation' -ForegroundColor Cyan
Write-Host '============================================================'

# -- 1. Resolve the daemon executable ------------------------------------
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

$effectiveMode = Resolve-WindowsInstallMode -Mode $Mode -RunAsExplicit $PSBoundParameters.ContainsKey('RunAs')
if ($effectiveMode -eq 'MachineService') {
    $isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
        [Security.Principal.WindowsBuiltInRole]::Administrator)
    if (-not $isAdmin) {
        if (Test-KervanServiceRegistered) {
            Fail "An existing KervanDaemon service is registered. Re-run as Administrator to upgrade it in place, or remove it first (elevated deploy\windows\uninstall.ps1) before installing a per-user Scheduled Task."
        }
        Fail "MachineService mode requires an elevated Administrator shell. Omit -Mode/-RunAs to install a per-user Scheduled Task (-Mode ScheduledTask), or re-run as Administrator."
    }
}

# -- 1b. Built-in skills (#372) ------------------------------------------
# Same installer the Unix path uses: `kervan-core skills install --bundled`
# (ONE implementation, so the platforms cannot drift). It writes a marker
# (`<skills>\.kervan-bundled.json`), reports those entries as `builtin` in
# `kervan skills status`, and never silently clobbers a skill the operator
# edited - those are skipped + backed up under `.bundled-backup\<ts>\`.
#
# Source: the `skills\` directory shipped next to the exe in the release zip
# (see scripts/package-windows.ps1), or the repo's `.kervan\skills` for a
# source install. Degrades with a loud warning: a missing skill tree must not
# abort a service install, but it must not look like success either.
function Install-BundledSkills([string]$SourceSkills, [string]$TargetHome) {
    if (-not (Test-Path -LiteralPath $SourceSkills -PathType Container)) {
        Write-Warn "no bundled skills at $SourceSkills - skipping (run from the repo, or use a release asset that ships a skills\ folder)"
        return
    }
    $cliArgs = @('skills', 'install', '--bundled', '--source', $SourceSkills)
    # Pin the target explicitly: brand::state_dir("skills") resolves through
    # KERVAN_HOME (trimmed, verbatim), and the daemon may be running under a
    # DIFFERENT KERVAN_HOME (LocalSystem mode uses the service-scoped one), so
    # both roots get the same set.
    $previousHome = $env:KERVAN_HOME
    $env:KERVAN_HOME = $TargetHome
    try {
        & $exe @cliArgs
        $code = $LASTEXITCODE
    } finally {
        $env:KERVAN_HOME = $previousHome
    }
    if ($code -ne 0) {
        Write-Warn "bundled-skill install failed (exit $code) for $TargetHome\skills"
        Write-Warn 'continuing WITHOUT bundled skills: no .kervan-bundled.json marker,'
        Write-Warn 'no skill-edit protection, and `kervan skills status` will report every entry as user.'
        return
    }
    Write-Ok "Built-in skills -> $TargetHome\skills (marker: .kervan-bundled.json)"
}

# Source tree: release-layout `skills\` beside the exe first, then the repo's
# `.kervan\skills` (source installs / developer builds).
$repoRoot      = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..'))
$exeDir        = Split-Path -Parent $exe
$bundledSource = Join-Path $exeDir 'skills'
if (-not (Test-Path -LiteralPath $bundledSource -PathType Container)) {
    $bundledSource = Join-Path $repoRoot '.kervan\skills'
}

# Target: the operator-visible KERVAN_HOME (default $HOME\.kervan). LocalSystem
# installs additionally seed the service-scoped KERVAN_HOME, because that is
# what the daemon process actually reads.
$userHome = if ($env:KERVAN_HOME) { $env:KERVAN_HOME } else { Join-Path $HOME '.kervan' }
$targetHomes = @($userHome)

function Wait-DiscoveryMeta([string]$MetaFile, [datetime]$Since, [int]$Seconds = 30, [scriptblock]$AliveCheck) {
    $deadline = (Get-Date).AddSeconds($Seconds)
    while ((Get-Date) -lt $deadline) {
        if (-not (& $AliveCheck)) { break }
        if (Test-Path $MetaFile) {
            try {
                $meta = Get-Content $MetaFile -Raw | ConvertFrom-Json
                if ([DateTimeOffset]::Parse($meta.started_at) -ge $Since) { return $true }
            } catch {
                Write-Warning "readiness meta $MetaFile is unreadable, treating as stale: $($_.Exception.Message)"
            }
        }
        Start-Sleep -Milliseconds 500
    }
    return $false
}

if ($effectiveMode -eq 'ScheduledTask') {
    if (Get-Service -Name $serviceName -ErrorAction SilentlyContinue) {
        Fail "Windows Service '$serviceName' already exists. Remove it first (elevated deploy\windows\uninstall.ps1) or pass -Mode MachineService."
    }
    $socketDir = $userSockDir
    Write-Step "Preparing user rendezvous directory: $socketDir"
    New-Item -ItemType Directory -Force -Path $socketDir | Out-Null
    $env:KERVAN_SOCKET_DIR = $socketDir
    New-Item -ItemType Directory -Force -Path (Join-Path $userHome 'workspace') | Out-Null
    Install-BundledSkills -SourceSkills $bundledSource -TargetHome $userHome

    $existingTask = Test-KervanScheduledTaskRegistered -TaskName $serviceName
    if ($existingTask) {
        if ($NonInteractive) {
            Write-Warn "Scheduled Task '$serviceName' exists - replacing it (-NonInteractive)."
        } else {
            $resp = Read-Host "Scheduled Task '$serviceName' already exists. Replace it? (y/N)"
            if ($resp -notmatch '^[yY]') { Write-Host 'Aborted.' -ForegroundColor Red; exit 1 }
        }
        Stop-KervanScheduledTaskAndWait -TaskName $serviceName -ExePath $exe
    }

    Write-Step "Registering per-user Scheduled Task '$serviceName' (At log on, interactive token)..."
    $metaPath = Join-Path $socketDir $metaFileName
    $installStart = Get-Date
    if (Test-Path $metaPath) { Remove-Item $metaPath -ErrorAction SilentlyContinue }
    # Persist User KERVAN_SOCKET_DIR before starting so Schedule builds the
    # new task environment with the user socket dir cleanly (#940).
    [Environment]::SetEnvironmentVariable('KERVAN_SOCKET_DIR', $socketDir, 'User')
    Write-Ok "KERVAN_SOCKET_DIR pinned (User scope; visible in NEW shells)"
    Register-KervanScheduledTask -ExePath $exe -TaskName $serviceName -StartNow | Out-Null

    $ready = Wait-DiscoveryMeta -MetaFile $metaPath -Since $installStart -Seconds 30 -AliveCheck {
        $null -ne (Get-Process -Name 'kervan-core' -ErrorAction SilentlyContinue) -or (Test-KervanScheduledTaskRunning -TaskName $serviceName)
    }
    if ($ready) { Write-Ok "Daemon is up (discovery meta observed: $metaPath)" }
    else { Write-Warn "Scheduled Task started, but discovery meta did not appear within 30s." }

    $cliMjs = Join-Path $repoRoot 'ts-ipc\dist\kervan.mjs'
    $healthCmd = if (Test-Path $cliMjs) { "node `"$cliMjs`" health" } else { "npx tsx `"$repoRoot\ts-ipc\cli.ts`" health" }
    Write-Host ''
    Write-Host '============================================================'
    if ($ready) { Write-Host '  Installation Complete (Per-User Scheduled Task)' -ForegroundColor Green }
    else { Write-Host '  Installation completed WITH WARNINGS - review [!] lines above' -ForegroundColor Yellow }
    Write-Host '============================================================'
    Write-Host "Mode:            ScheduledTask (At log on, interactive user token)"
    Write-Host "Account:         $env:USERDOMAIN\$env:USERNAME (Credential Manager / gh auth available)"
    Write-Host "Daemon:          $exe"
    Write-Host 'Pipe:            \\.\pipe\kervan-kervan.sock'
    Write-Host "Rendezvous dir:  $socketDir"
    Write-Host "Config & state:  $userHome (shared with CLI)"
    Write-Host "Home workspace:  $(Join-Path $userHome 'workspace') (operator-readable: yes)"
    Write-Host ''
    Write-Host "Next: run $healthCmd"
    Write-Host "Uninstall: PowerShell -ExecutionPolicy Bypass -File deploy\windows\uninstall.ps1 [-Purge]"
    if (-not $ready) { exit 1 }
    exit 0
}

# Remove any conflicting per-user task before switching to MachineService.
if (Test-KervanScheduledTaskRegistered -TaskName $serviceName) {
    Write-Warn "Removing existing per-user Scheduled Task '$serviceName' before installing MachineService..."
    Unregister-KervanScheduledTask -TaskName $serviceName -ExePath $exe | Out-Null
}

# -- 2. Resolve service account + shared rendezvous directory ------------
# LocalSystem resolves %TEMP% as C:\Windows\Temp and ~ as the SYSTEM profile,
# so without a pinned KERVAN_SOCKET_DIR the service's discovery metadata
# lands where the user CLI can never find it. Honored by kervan-core
# (paths::socket_dir) and ts-ipc (getSocketDir).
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
# Harden the machine root BEFORE creating anything inside it, and only when it
# will be used (LocalSystem => $serviceHome non-null; CurrentUser creates
# nothing under %ProgramData%). Refuses a reparse-point or foreign non-hardened
# root, closing the squat window between path derivation and service
# registration (#831).
if ($serviceHome) {
    Assert-OrCreateHardenedMachineRoot -Path $machineRoot
}
New-Item -ItemType Directory -Force -Path $socketDir | Out-Null
# Only the process-local copy is set here; the scope pin is persisted AFTER
# registration succeeds (step 4) so an aborted/failed install never leaves a
# machine/user variable pointing new shells at a dir with no daemon behind it.
$env:KERVAN_SOCKET_DIR = $socketDir
if ($serviceHome) {
    New-Item -ItemType Directory -Force -Path $serviceHome | Out-Null
    $serviceKervanDir = Join-Path $serviceHome '.kervan'
    $serviceWorkspace = Join-Path $serviceKervanDir 'workspace'
    $operatorSid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $aclReport = Repair-OperatorWorkspaceAcl -ServiceHome $serviceHome -ServiceKervanDir $serviceKervanDir `
        -WorkspaceDir $serviceWorkspace -OperatorSid $operatorSid
    if ($aclReport.RepairedPaths.Count -gt 0) {
        Write-Ok ("Repaired workspace ACLs on: " + ($aclReport.RepairedPaths -join ', '))
    }
}

# --- 2b. Install the bundled skills (#372) ---
# LocalSystem runs the daemon with the service-scoped KERVAN_HOME, so the same
# skill set is seeded there as well; otherwise the daemon would advertise no
# skills while the operator's own CLI sees them.
if ($serviceHome) {
    $targetHomes += (Join-Path $serviceHome '.kervan')
}
$skillHomes = @()
foreach ($skillsHome in ($targetHomes | Select-Object -Unique)) {
    Install-BundledSkills -SourceSkills $bundledSource -TargetHome $skillsHome
    $skillHomes += $skillsHome
}

# -- 3. Replace an existing service --------------------------------------
# Upgrade path: remove, re-register, start (exe replaced at the same path).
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

# -- 4. Register the service ---------------------------------------------
# Self-install writes quoted binPath (spaces OK), start=auto, description.
Write-Step 'Registering service (quoted binPath, start=auto)...'
& $exe --install-service
if ($LASTEXITCODE -ne 0) {
    Fail "service registration failed (exit $LASTEXITCODE)"
}
[Environment]::SetEnvironmentVariable('KERVAN_SOCKET_DIR', $socketDir, $envScope)
Write-Ok "KERVAN_SOCKET_DIR pinned ($envScope scope; visible in NEW shells)"

# Failure recovery: restart the service after crashes (first three failures,
# counter resets after a day of stability).
$failureOut = (sc.exe failure $serviceName reset= 86400 actions= restart/5000/restart/5000/restart/5000 | Out-String).Trim()
if ($LASTEXITCODE -ne 0) {
    $reason = ($failureOut -split "`r?`n" | Select-Object -First 1)
    Write-Warn "sc.exe failure returned $LASTEXITCODE - crash-recovery policy not applied: $reason"
} else {
    Write-Ok 'Crash recovery: restart after 5s (up to 3 consecutive failures/day)'
}

# -- 5. CurrentUser: reconfigure the logon account -----------------------
if ($RunAs -eq 'CurrentUser') {
    Write-Warn 'CurrentUser mode needs your account password for the service logon.'
    if ($NonInteractive) {
        Fail 'CurrentUser + NonInteractive cannot prompt for a password. Use -RunAs LocalSystem (default) or run interactively.'
    }
    $sec  = Read-Host "Password for '$env:USERDOMAIN\$env:USERNAME'" -AsSecureString
    $bstr = [System.Runtime.InteropServices.Marshal]::SecureStringToBSTR($sec)
    $plain = $null
    try {
        $plain = [System.Runtime.InteropServices.Marshal]::PtrToStringAuto($bstr)
        $cimSvc = Get-CimInstance -ClassName Win32_Service -Filter "Name='$serviceName'"
        if (-not $cimSvc) {
            Fail "could not locate Win32_Service '$serviceName' to configure logon account."
        }
        $res = Invoke-CimMethod -InputObject $cimSvc -MethodName Change -Arguments @{
            StartName     = "$env:USERDOMAIN\$env:USERNAME"
            StartPassword = $plain
        }
    } finally {
        $plain = $null
        if ($bstr -ne [IntPtr]::Zero) {
            [System.Runtime.InteropServices.Marshal]::ZeroFreeBSTR($bstr)
        }
        if ($sec) {
            $sec.Dispose()
        }
    }
    if ($res.ReturnValue -ne 0) {
        Fail "Win32_Service.Change failed (code $($res.ReturnValue)). The service is still registered as LocalSystem - run uninstall.ps1 to clean up."
    }
}

# -- 6. Service-scoped environment (reliable for any service account) ----
# SCM merges HKLM\...\Services\<name>\Environment on every service start.
try {
    $svcEnv = @("KERVAN_SOCKET_DIR=$socketDir")
    if ($serviceHome) {
        # One resolver: every state path goes through brand::home_opt(), which
        # returns KERVAN_HOME (trimmed, verbatim) when set and falls back to
        # HOME/USERPROFILE + '.kervan' otherwise. Pin KERVAN_HOME to the .kervan
        # child so all state lands in one visible root; HOME stays pinned to the
        # parent as the fallback for a process started without KERVAN_HOME.
        $svcEnv += "HOME=$serviceHome"
        $svcEnv += "KERVAN_HOME=$(Join-Path $serviceHome '.kervan')"
        # Pin the installing user's SID as the extra pipe ACE (#906): the
        # LocalSystem daemon's pipe DACL is otherwise SYSTEM + Administrators
        # only, and the operator's standard session would get `connect EPERM`.
        # This elevated context runs as the same account, so the SID is the
        # operator's own; every other account stays kernel-denied.
        $svcEnv += "KERVAN_PIPE_CLIENT_SID=$([System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value)"
    }
    New-ItemProperty -Path "HKLM:\SYSTEM\CurrentControlSet\Services\$serviceName" `
        -Name Environment -PropertyType MultiString -Value $svcEnv -Force | Out-Null
    $envNote = if ($serviceHome) { 'KERVAN_SOCKET_DIR + service HOME/KERVAN_HOME + KERVAN_PIPE_CLIENT_SID' } else { 'KERVAN_SOCKET_DIR' }
    Write-Ok "Service-scoped environment written ($envNote)"
} catch {
    $svcEnvFailed = $true
    Write-Warn "could not write service Environment value: $($_.Exception.Message)"
    Write-Warn 'machine/user-scope variable only - the service may not see it until a REBOOT (SCM caches system env at boot)'
}

# -- 7. Start + readiness probe ------------------------------------------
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
            # An unreadable meta is not the same event as a missing one; say so
            # instead of letting the later warning claim it "did not appear".
            $stale = $true
            Write-Warning "readiness meta $metaPath is unreadable, treating as stale: $($_.Exception.Message)"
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

# -- 8. Post-install summary ---------------------------------------------
$cliMjs   = Join-Path $repoRoot 'ts-ipc\dist\kervan.mjs'
$healthCmd = if (Test-Path $cliMjs) { "node `"$cliMjs`" health" }
             else { "npx tsx `"$repoRoot\ts-ipc\cli.ts`" health" }
$configHome = if ($serviceHome) { "$(Join-Path $serviceHome '.kervan') (service-scoped KERVAN_HOME/HOME root)" } else { "$env:USERPROFILE\.kervan (shared with your CLI)" }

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
if ($serviceHome -and $aclReport) {
    $readTag = if ($aclReport.OperatorReadable) { 'yes' } else { 'NO' }
    Write-Host "Home workspace:  $($aclReport.WorkspaceDir) (operator-readable: $readTag)"
} else {
    Write-Host "Home workspace:  $env:USERPROFILE\.kervan\workspace (operator-readable: yes)"
}
if ($RunAs -eq 'LocalSystem') {
    Write-Warn 'Identity gap: daemon runs as NT AUTHORITY\SYSTEM — tool shells cannot see your Windows Credential Manager (gh auth). Use -Mode ScheduledTask if tools need user credentials.'
}
if ($skillHomes.Count -gt 0) {
    Write-Host "Skills:          $(($skillHomes | Select-Object -Unique) -join ', ') (marker: .kervan-bundled.json)"
} else {
    Write-Host 'Skills:          NONE installed (see warnings above)'
}
Write-Host ''
Write-Host 'Logs: service-mode stderr writes to <state root>\logs\daemon.log (8 MiB x 3 rotation).'
Write-Host 'Check `kervan doctor` for the active log path; start/stop errors: Event Viewer > Application.'
Write-Host ''
Write-Host 'Next steps:'
if ($serviceHome) {
    Write-Host "  1. Seed the service config: copy %USERPROFILE%\.kervan\config.json"
    Write-Host "     to $serviceHome\.kervan\config.json (the service cannot read your profile),"
    Write-Host "     then run Restart-Service $serviceName so the daemon reads it."
} else {
    Write-Host '  1. Config is shared with your CLI - nothing to copy.'
}
Write-Host '  2. Open a NEW terminal (env vars reach new shells only) and test:'
Write-Host "       $healthCmd"
Write-Host '  3. Permission asks (trust cards) surface in the connected CLI/gateway.'
Write-Host ''
Write-Host "Manage: Start-Service / Stop-Service / Restart-Service $serviceName"
Write-Host "        (or `Get-Service $serviceName`, or services.msc)"
Write-Host 'Upgrade: stop the service first when the daemon runs from the build'
Write-Host '         output - the image lock blocks the cargo link step too (os error 5).'
Write-Host '         Rebuild, then re-run install.ps1 -NonInteractive (it restarts the'
Write-Host '         service); the copy step stays lock-aware for extracted assets.'
Write-Host "Uninstall: PowerShell -ExecutionPolicy Bypass -File uninstall.ps1 [-Purge]"

# Automation contract: a non-ready install must not look successful.
if (-not $ready) { exit 1 }
