# Helpers for the Kervan Windows installer — dot-sourced by the root
# install.ps1, no side effects at load time. Functions-only, like
# install-hardening.ps1; the Write-* / Fail helpers are expected to exist in
# the dot-sourcing script's scope (defined in the root install.ps1).

# True when some process holds a kernel image lock on the file (a running
# exe's image lock denies ReadWrite with sharing None). Missing files are
# never locked.
function Test-FileLocked([string]$Path) {
    if (-not (Test-Path $Path)) { return $false }
    try {
        $stream = [System.IO.File]::Open($Path, 'Open', 'ReadWrite', 'None')
        $stream.Close()
        return $false
    } catch [System.IO.IOException] {
        return $true
    }
}

# Put the daemon back the way this run found it (best-effort): called on the
# failure paths where the normal restart may never happen (inner service
# install failed, UAC declined, ...). Reads $serviceStoppedForLock from the
# dot-sourcing script's scope; no-ops unless the binary-copy step stopped the
# service to release the image lock.
function Restart-ServiceIfWeStoppedIt {
    if ($serviceStoppedForLock) {
        try { Start-Service KervanDaemon -ErrorAction Stop } catch { Write-Warn "Could not restart KervanDaemon: $($_.Exception.Message)" }
    } elseif ($taskStoppedForLock) {
        try { Start-ScheduledTask -TaskName KervanDaemon -ErrorAction Stop } catch { Write-Warn "Could not restart KervanDaemon task: $($_.Exception.Message)" }
    }
}

# True when the deps stamp file records exactly $Hash. A missing stamp means
# "never installed with hash tracking" -> treat as stale so the first run of
# the new installer reconciles the stamp (#926).
function Test-DepsStampCurrent([string]$StampPath, [string]$Hash) {
    if (-not (Test-Path $StampPath)) { return $false }
    $recorded = Get-Content $StampPath -Raw -ErrorAction SilentlyContinue
    if ($null -eq $recorded) { return $false }
    return ($recorded.TrimEnd() -eq $Hash)
}

# Offer a self-elevation re-run when a running KervanDaemon holds the binary
# lock and this shell is not elevated (#926). Interactive runs get a [Y/n]
# confirm; the accepted relaunch re-executes this installer elevated with the
# same parameters (one UAC prompt; the elevated re-run stops the service for
# the copy and restarts it afterwards) and exits with its exit code.
# -NonInteractive keeps the manual-instructions failure: automation must not
# spawn UAC. KERVAN_INSTALL_SELF_ELEVATED=1 is inherited by the child; a
# child that is still non-admin fails here instead of looping.
function Offer-SelfElevatedRerun([string]$LockedPath, [string]$ScriptPath, $BoundParameters, [switch]$NonInteractive) {
    # -NonInteractive must take precedence over everything: automation gets
    # the caller's manual-instructions failure, never a prompt and never a
    # UAC spawn - even when the loop guard below would fire (#927 round 1).
    if ($NonInteractive) { return }
    # Set by the parent for the elevated child. An elevated child that hits
    # the lock goes through the admin branch instead, so reaching this line
    # with the guard set means elevation silently failed - fail rather than
    # re-offering forever.
    if ($env:KERVAN_INSTALL_SELF_ELEVATED -eq '1') {
        Fail @"
This installer was re-launched for self-elevation but is still not elevated,
so the locked binary cannot be replaced. Check your UAC/policy settings, or
stop the service manually and re-run:
    Stop-Service KervanDaemon
    PowerShell -ExecutionPolicy Bypass -File "$ScriptPath"
"@
    }
    Write-Warn "KervanDaemon is running and holds the binary lock on $LockedPath."
    $answer = Read-Host 'Update it via one elevated re-run (UAC prompt; the service is stopped for the copy and restarted afterwards)? [Y/n]'
    if ($answer -match '^\s*[nN]') { return }
    $env:KERVAN_INSTALL_SELF_ELEVATED = '1'
    # Start-Process joins -ArgumentList elements with spaces without quoting,
    # so pre-quote the path-bearing element (a clone under "C:\Users\John Doe"
    # would otherwise split mid-path). Switches are reconstructed by VALUE, so
    # an explicitly bound -ForceDeps:$false does not reappear as a switch;
    # -NonInteractive is never reconstructed because this code is only
    # reachable in interactive runs.
    $selfArgs = @('-ExecutionPolicy', 'Bypass', '-NoProfile', '-File', ('"{0}"' -f $ScriptPath))
    foreach ($kw in @('ForceDeps', 'SkipBuild', 'NoPath', 'InstallService')) {
        if ($BoundParameters[$kw]) { $selfArgs += "-$kw" }
    }
    if ($BoundParameters['Mode'])  { $selfArgs += @('-Mode', $BoundParameters['Mode']) }
    if ($BoundParameters['RunAs']) { $selfArgs += @('-RunAs', $BoundParameters['RunAs']) }
    Write-Step 'Relaunching this installer elevated (progress shows in the elevated window)...'
    try {
        $proc = Start-Process PowerShell -Verb RunAs -Wait -PassThru -ArgumentList $selfArgs
    } catch {
        Fail "Elevation was declined or failed: $($_.Exception.Message)"
    }
    if ($null -eq $proc.ExitCode -or $proc.ExitCode -ne 0) {
        Fail "Elevated re-run failed (exit $($proc.ExitCode)) - see the elevated window's output."
    }
    Write-Ok 'Elevated re-run completed - installation is up to date.'
    exit 0
}

# Best-effort client round-trip after this run restarted the service (#926):
# poll the freshly built bundle's health command until it passes or the
# timeout elapses. Warns, never fails - a config problem must not read as an
# update failure. Silent polls, one visible round-trip on success.
function Wait-DaemonHealth([string]$BundlePath, [int]$TimeoutSec = 60) {
    if (-not (Test-Path $BundlePath)) {
        Write-Warn "CLI bundle not found at $BundlePath - skipping the health round-trip."
        return
    }
    Write-Step "Waiting for daemon health (up to ${TimeoutSec}s)..."
    # The installer runs with $ErrorActionPreference='Stop'; on Windows
    # PowerShell 5.1 a native command's stderr becomes a terminating
    # NativeCommandError that redirection alone does not suppress, and the
    # health runner writes its not-ready cases to stderr - exactly what this
    # poll must tolerate. 'Continue' keeps the record non-terminating so the
    # redirection silences it; the caller's preference is restored on every
    # path (#926).
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $deadline = (Get-Date).AddSeconds($TimeoutSec)
        while ((Get-Date) -lt $deadline) {
            Start-Sleep -Seconds 3
            & node $BundlePath health *> $null
            if ($LASTEXITCODE -eq 0) {
                & node $BundlePath health
                return
            }
        }
    } finally {
        $ErrorActionPreference = $prevEap
    }
    Write-Warn "Daemon health did not pass within ${TimeoutSec}s - the binaries were updated; run 'kervan health' and check Event Viewer."
}

# Dispatches -InstallService to either a non-elevated per-user Scheduled Task
# or an elevated MachineService registration (#940).
function Invoke-WindowsDaemonInstall(
    [string]$ServiceScript,
    [string]$DaemonExe,
    [string]$EffectiveMode,
    [string]$RunAs,
    [switch]$NonInteractive
) {
    $isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
        [Security.Principal.WindowsBuiltInRole]::Administrator)
    $svcArgs = @('-ExecutionPolicy', 'Bypass', '-File', $ServiceScript, '-DaemonPath', $DaemonExe, '-Mode', $EffectiveMode, '-RunAs', $RunAs)
    if ($NonInteractive) { $svcArgs += '-NonInteractive' }
    if ($EffectiveMode -eq 'ScheduledTask' -or $isAdmin) {
        Write-Step "Registering KervanDaemon ($EffectiveMode)..."
        & PowerShell @svcArgs
        if ($LASTEXITCODE -ne 0) {
            Restart-ServiceIfWeStoppedIt
            Fail "Daemon install ($EffectiveMode) failed (exit $LASTEXITCODE)"
        }
        return
    }
    $svcArgsRunAs = @('-ExecutionPolicy', 'Bypass', '-File', ('"{0}"' -f $ServiceScript), '-DaemonPath', ('"{0}"' -f $DaemonExe), '-Mode', $EffectiveMode, '-RunAs', $RunAs)
    if ($NonInteractive) { $svcArgsRunAs += '-NonInteractive' }
    Write-Step 'Elevating to Administrator for KervanDaemon MachineService registration...'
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
