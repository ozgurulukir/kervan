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
    if ($env:KERVAN_INSTALL_SELF_ELEVATED -eq '1') {
        Fail @"
$LockedPath is still locked and this self-elevation re-run is somehow not
elevated - check your UAC/policy settings, or stop the service manually:
    Stop-Service KervanDaemon
    PowerShell -ExecutionPolicy Bypass -File "$ScriptPath"
"@
    }
    if ($NonInteractive) { return }
    Write-Warn "KervanDaemon is running and holds the binary lock on $LockedPath."
    $answer = Read-Host 'Update it via one elevated re-run (UAC prompt; the service is stopped for the copy and restarted afterwards)? [Y/n]'
    if ($answer -match '^\s*[nN]') { return }
    $env:KERVAN_INSTALL_SELF_ELEVATED = '1'
    # Start-Process joins -ArgumentList elements with spaces without quoting,
    # so pre-quote the path-bearing element (a clone under "C:\Users\John Doe"
    # would otherwise split mid-path).
    $selfArgs = @('-ExecutionPolicy', 'Bypass', '-NoProfile', '-File', ('"{0}"' -f $ScriptPath))
    foreach ($kw in @('ForceDeps', 'SkipBuild', 'NoPath', 'InstallService', 'NonInteractive')) {
        if ($BoundParameters.ContainsKey($kw)) { $selfArgs += "-$kw" }
    }
    if ($BoundParameters.ContainsKey('RunAs')) { $selfArgs += @('-RunAs', $BoundParameters['RunAs']) }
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
    $deadline = (Get-Date).AddSeconds($TimeoutSec)
    while ((Get-Date) -lt $deadline) {
        Start-Sleep -Seconds 3
        & node $BundlePath health *> $null
        if ($LASTEXITCODE -eq 0) {
            & node $BundlePath health
            return
        }
    }
    Write-Warn "Daemon health did not pass within ${TimeoutSec}s - the binaries were updated; run 'kervan health' and check Event Viewer."
}
