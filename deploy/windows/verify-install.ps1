# Kervan Windows Install - Verification Battery
#
# Self-contained end-to-end proof that install.ps1 delivers a working native
# Windows daemon: build -> versions -> install -> rendezvous parity (K2 fix)
# -> user-session round-trip + fail-closed -> restart -> idempotent reinstall
# -> clean uninstall. Every step is recorded PASS/FAIL with raw output into a
# timestamped transcript file next to the repo.
#
# Usage (elevated PowerShell):
#   PowerShell -ExecutionPolicy Bypass -File deploy\windows\verify-install.ps1 `
#       -RepoPath C:\Github\kervan -NonInteractive
#   # add -SkipBuild when target\release binaries are already current
#
# Exit code: 0 = all PASS, 1 = at least one FAIL (transcript has the matrix).

#Requires -Version 5.1
#Requires -RunAsAdministrator
[CmdletBinding()]
param(
    # Path to the kervan clone (default: repo root two levels up from here).
    [string]$RepoPath,

    # Passed through to install.ps1 (existing service is replaced without asking).
    [switch]$NonInteractive,

    # Skip cargo build (use when target\release binaries are already current).
    [switch]$SkipBuild,

    # Where to write the transcript (default: <RepoPath>\verify-install-<ts>.log).
    [string]$TranscriptPath
)

$ErrorActionPreference = 'Continue'
if (-not $RepoPath) {
    $RepoPath = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..'))
}
$RepoPath      = (Resolve-Path -LiteralPath $RepoPath).Path
$serviceName   = 'KervanDaemon'
$coreExe       = Join-Path $RepoPath 'kervan-core\target\release\kervan-core.exe'
$teamExe       = Join-Path $RepoPath 'kervan-core\target\release\kervan-team.exe'
$mjs           = Join-Path $RepoPath 'ts-ipc\dist\kervan.mjs'
$machineSock   = Join-Path $env:ProgramData 'kervan\sockets'
$metaPath      = Join-Path $machineSock 'kervan.json'
$results       = New-Object System.Collections.Generic.List[object]

if (-not $TranscriptPath) {
    $stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
    $TranscriptPath = Join-Path $RepoPath "verify-install-$stamp.log"
}
Start-Transcript -Path $TranscriptPath | Out-Null
Write-Host "=== Kervan Windows verify-install battery ==="
Write-Host "Repo: $RepoPath   Transcript: $TranscriptPath"

function Record([string]$name, [bool]$pass, [string]$detail) {
    $script:results.Add([pscustomobject]@{ Step = $name; Pass = $pass; Detail = $detail })
    $tag = if ($pass) { 'PASS' } else { 'FAIL' }
    Write-Host ""
    Write-Host "[$name] $tag" -ForegroundColor $(if ($pass) { 'Green' } else { 'Red' })
    if ($detail) { Write-Host $detail }
}

function Run-Step([string]$name, [scriptblock]$body) {
    # Runs one battery step; the scriptblock returns $true/$false and may
    # write to the host (the transcript captures it all).
    try {
        $ok = & $body
        Record $name ([bool]$ok) $null
    } catch {
        Record $name $false "exception: $($_.Exception.Message)"
    }
}

# -- [BUILD] --------------------------------------------------------------
Run-Step BUILD {
    if ($SkipBuild -and (Test-Path $coreExe) -and (Test-Path $teamExe)) {
        Write-Host "[BUILD] skipped (-SkipBuild), using existing binaries:"
        Write-Host (Get-Item $coreExe | Out-String); return $true
    }
    Push-Location (Join-Path $RepoPath 'kervan-core')
    try { cargo build --release 2>&1 | ForEach-Object { Write-Host "$_" }; return ($LASTEXITCODE -eq 0) }
    finally { Pop-Location }
}

# -- [VERSIONS] suffix proof ---------------------------------------------
Run-Step VERSIONS {
    if (-not ((Test-Path $coreExe) -and (Test-Path $teamExe) -and (Test-Path $mjs))) {
        Write-Host "missing artifacts: $coreExe / $teamExe / $mjs"; return $false
    }
    Write-Host (& $coreExe --version | Out-String)
    Write-Host (& $teamExe --version | Out-String)
    Write-Host (& node $mjs --version | Out-String)
    $v = (& $coreExe --version | Out-String).Trim()
    return ($v -match '^kervan-core \d{4}\.\d+\.\d+')
}

# -- [INSTALL] -----------------------------------------------------------
Run-Step INSTALL {
    & (Join-Path $PSScriptRoot 'install.ps1') -NonInteractive:$NonInteractive 2>&1 | ForEach-Object { Write-Host "$_" }
    if ($LASTEXITCODE -ne 0) { Write-Host "install.ps1 exit: $LASTEXITCODE"; return $false }
    $svc = Get-Service -Name $serviceName -ErrorAction SilentlyContinue
    Write-Host "service status: $($svc.Status)"
    return ($svc -and $svc.Status -eq 'Running')
}

# -- [RENDEZVOUS] machine-env resolution + parity (K2 fix proof) ---------
Run-Step RENDEZVOUS {
    $machineEnv = [Environment]::GetEnvironmentVariable('KERVAN_SOCKET_DIR', 'Machine')
    $svcRegEnv  = (Get-ItemProperty "HKLM:\SYSTEM\CurrentControlSet\Services\$serviceName" `
                       -Name Environment -ErrorAction SilentlyContinue).Environment
    $svcSock    = @($svcRegEnv | Where-Object { $_ -like 'KERVAN_SOCKET_DIR=*' }) -replace '^KERVAN_SOCKET_DIR=', ''
    $meta       = if (Test-Path $metaPath) { Get-Content $metaPath -Raw | ConvertFrom-Json } else { $null }
    Write-Host "machine env : $machineEnv"
    Write-Host "service env : $svcSock"
    Write-Host "meta file   : $metaPath"
    Write-Host ($meta | ConvertTo-Json -Depth 3 | Out-String)
    if ($machineEnv -ne $machineSock) { Write-Host 'machine env does not pin ProgramData sockets dir'; return $false }
    if ($svcSock -notcontains $machineSock) { Write-Host 'service-scoped env != machine env'; return $false }
    if (-not $meta) { Write-Host 'discovery meta missing'; return $false }
    Write-Host "parity OK: service and user session both resolve $machineSock"
    return $true
}

# -- [HARDENING] machine root owner/DACL/reparse (#831) -----------------
Run-Step HARDENING {
    . (Join-Path $PSScriptRoot 'install-hardening.ps1')
    $root = Join-Path $env:ProgramData 'kervan'
    Write-Host "owner SID    : $(Get-PathOwnerSid $root)  (SYSTEM=S-1-5-18, Admins=S-1-5-32-544)"
    Write-Host "reparse point: $(Test-ReparsePoint $root)"
    return (Test-HardenedMachineRoot -Path $root)
}

# -- [ROUND-TRIP] user-session CLI -> service pipe (+ fail-closed) -------
Run-Step ROUNDTRIP {
    Write-Host "-- health from the user session (machine-env resolution) --"
    & node $mjs health 2>&1 | ForEach-Object { Write-Host "$_" }
    if ($LASTEXITCODE -ne 0) { Write-Host "health exit: $LASTEXITCODE"; return $false }

    Write-Host "-- fail-closed sub-step: stop service, expect a clean error --"
    Stop-Service -Name $serviceName -Force
    Start-Sleep -Seconds 2
    & node $mjs health 2>&1 | ForEach-Object { Write-Host "$_" }
    $failExit = $LASTEXITCODE
    Write-Host "health (service stopped) exit: $failExit"
    Start-Service -Name $serviceName
    Start-Sleep -Seconds 3
    # The step must not report PASS with the service left stopped: the restart
    # is part of what this step asserts, not just the fail-closed exit code.
    $svc = Get-Service -Name $serviceName
    if ($svc.Status -ne 'Running') {
        Write-Host "service did not come back after fail-closed sub-step (status: $($svc.Status))"
        return $false
    }
    # fail-closed = the CLI must fail loudly (nonzero exit), not hang or lie.
    return ($failExit -ne 0)
}

# -- [RESTART] stop -> start -> reconnect --------------------------------
Run-Step RESTART {
    Stop-Service -Name $serviceName -Force
    Start-Sleep -Seconds 2
    Start-Service -Name $serviceName
    Start-Sleep -Seconds 3
    $svc = Get-Service -Name $serviceName
    Write-Host "service status after restart: $($svc.Status)"
    & node $mjs health 2>&1 | ForEach-Object { Write-Host "$_" }
    Write-Host "health exit: $LASTEXITCODE"
    return ($svc.Status -eq 'Running' -and $LASTEXITCODE -eq 0)
}

# -- [IDEMPOTENT] re-install over the running service --------------------
Run-Step IDEMPOTENT {
    & (Join-Path $PSScriptRoot 'install.ps1') -NonInteractive:$NonInteractive 2>&1 | ForEach-Object { Write-Host "$_" }
    if ($LASTEXITCODE -ne 0) { Write-Host "re-install exit: $LASTEXITCODE"; return $false }
    $svc = Get-Service -Name $serviceName -ErrorAction SilentlyContinue
    Write-Host "service status after re-install: $($svc.Status)"
    return ($svc -and $svc.Status -eq 'Running')
}

# -- [CLEANUP] uninstall -> service gone, user data untouched ------------
Run-Step CLEANUP {
    $userData = Join-Path $env:USERPROFILE '.kervan'
    $before   = @{}
    foreach ($p in $machineSock, $userData) { $before[$p] = Test-Path $p }

    & (Join-Path $PSScriptRoot 'uninstall.ps1') -NonInteractive 2>&1 | ForEach-Object { Write-Host "$_" }
    if ($LASTEXITCODE -ne 0) { Write-Host "uninstall exit: $LASTEXITCODE"; return $false }
    if (Get-Service -Name $serviceName -ErrorAction SilentlyContinue) {
        Write-Host 'service still present after uninstall'; return $false
    }
    foreach ($p in $before.Keys) {
        $now = Test-Path $p
        Write-Host "$p existed=$($before[$p]) now=$now"
        if ($before[$p] -and -not $now) { Write-Host 'user/service data was touched - violation'; return $false }
    }
    return $true
}

# -- Matrix + exit contract ----------------------------------------------
Stop-Transcript | Out-Null
Write-Host ""
Write-Host "=== PASS/FAIL matrix ==="
$allPass = $true
foreach ($r in $results) {
    $tag = if ($r.Pass) { 'PASS' } else { 'FAIL' }
    if (-not $r.Pass) { $allPass = $false }
    Write-Host ("  [{0}] {1}" -f $r.Step, $tag)
}
Write-Host ""
Write-Host "Transcript: $TranscriptPath"
if ($allPass) { Write-Host 'ALL PASS' -ForegroundColor Green; exit 0 }
Write-Host 'FAILURES PRESENT - see transcript' -ForegroundColor Red
exit 1
