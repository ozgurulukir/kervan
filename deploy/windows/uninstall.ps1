# Kervan Windows Service - Uninstallation Script
#
# Symmetric counterpart of install.ps1: removes the service and the
# KERVAN_SOCKET_DIR environment pin it created. Your personal data
# (~\.kervan) and the service data dir (C:\ProgramData\kervan) are only
# removed with -Purge; otherwise they are listed as leftovers.
#
# Usage:
#   PowerShell -ExecutionPolicy Bypass -File uninstall.ps1
#   uninstall.ps1 -NonInteractive            # no prompts (still needs -Purge for data)
#   uninstall.ps1 -Purge                     # also delete kervan data dirs
#   uninstall.ps1 -DaemonPath C:\...\kervan-core.exe   # when the exe is neither in the repo build dir nor on PATH

#Requires -Version 5.1
[CmdletBinding()]
param(
    # Never prompt.
    [switch]$NonInteractive,

    # Also delete kervan data: C:\ProgramData\kervan (service config/sessions),
    # ~\.kervan (your personal data) and a legacy LocalSystem profile dir.
    # Without it, data is listed as leftovers and left untouched.
    [switch]$Purge,

    # Direct path to kervan-core.exe (used only for the binary's self-uninstall;
    # falls back to sc.exe when absent).
    [string]$DaemonPath
)

$ErrorActionPreference = 'Stop'

$serviceName = 'KervanDaemon'
$exeName     = 'kervan-core.exe'
$dataRoot    = Join-Path $env:ProgramData 'kervan'

function Write-Step([string]$m) { Write-Host "[*] $m" -ForegroundColor Cyan }
function Write-Ok([string]$m)   { Write-Host "[OK] $m" -ForegroundColor Green }
function Write-Warn([string]$m) { Write-Host "[!] $m" -ForegroundColor Yellow }
function Fail([string]$m)       { Write-Host "[X] $m" -ForegroundColor Red; exit 1 }

. (Join-Path $PSScriptRoot 'scheduled-task.ps1')

Write-Host '============================================================'
Write-Host '  Kervan Windows Daemon - Uninstallation' -ForegroundColor Yellow
Write-Host '============================================================'

# ── 1. Remove scheduled task and/or Windows service ─────────────────────
$removedAnything = $false
if (Test-KervanScheduledTaskRegistered -TaskName $serviceName) {
    Write-Step "Removing per-user Scheduled Task '$serviceName'..."
    $taskExe = $DaemonPath
    if (-not $taskExe) {
        try {
            $t = Get-ScheduledTask -TaskName $serviceName -ErrorAction SilentlyContinue
            if ($t -and $t.Actions.Count -gt 0) { $taskExe = $t.Actions[0].Execute }
        } catch {}
    }
    Unregister-KervanScheduledTask -TaskName $serviceName -ExePath $taskExe | Out-Null
    Write-Ok "Removed Scheduled Task '$serviceName'"
    $removedAnything = $true
}

$svc = Get-Service -Name $serviceName -ErrorAction SilentlyContinue
if ($svc) {
    $isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
        [Security.Principal.WindowsBuiltInRole]::Administrator)
    if (-not $isAdmin) {
        Fail "Windows Service '$serviceName' requires an Administrator PowerShell to uninstall."
    }
    $removedAnything = $true
    # Same resolution order as install.ps1; the exe is optional here because
    # sc.exe can delete the registration without it.
    $exe = $null
    if ($DaemonPath) {
        $resolved = Resolve-Path -LiteralPath $DaemonPath -ErrorAction SilentlyContinue
        if ($resolved -and (Test-Path -LiteralPath $resolved.Path -PathType Leaf)) { $exe = $resolved.Path }
        else { Write-Warn "-DaemonPath not found: $DaemonPath (falling back to sc.exe)" }
    }
    if (-not $exe) {
        $repoBuild = [System.IO.Path]::GetFullPath(
            (Join-Path $PSScriptRoot "..\..\kervan-core\target\release\$exeName"))
        if (Test-Path -LiteralPath $repoBuild -PathType Leaf) { $exe = $repoBuild }
        else {
            $onPath = Get-Command $exeName -ErrorAction SilentlyContinue
            if ($onPath) { $exe = $onPath.Source }
        }
    }

    if ($exe) {
        Write-Step "Removing service via $exe --uninstall-service..."
        & $exe --uninstall-service
        if ($LASTEXITCODE -ne 0) {
            Write-Warn "self-uninstall failed (exit $LASTEXITCODE) - falling back to sc.exe"
        }
    } else {
        Write-Warn "$exeName not found anywhere - falling back to sc.exe"
    }

    if (Get-Service -Name $serviceName -ErrorAction SilentlyContinue) {
        Write-Step 'Falling back to Stop-Service + sc.exe delete...'
        try {
            Stop-Service -Name $serviceName -Force -ErrorAction Stop
        } catch {
            Write-Warn "Stop-Service failed: $($_.Exception.Message) - attempting sc.exe delete anyway"
        }
        Start-Sleep -Seconds 2
        sc.exe delete $serviceName | Out-Null
        if ($LASTEXITCODE -ne 0) {
            Fail "sc.exe delete returned $LASTEXITCODE - remove '$serviceName' via services.msc"
        }
    }
}

if (-not $removedAnything) {
    Write-Host "[i] '$serviceName' is not registered as a service or scheduled task."
    exit 0
}
# ── 2. Clean the environment pin install.ps1 created ────────────────────
# Per-service Environment values vanish with the service registry key. The
# machine/user-scope copies are removed ONLY when they hold a value this
# installer pins - a hand-configured value is left alone.
Write-Step 'Cleaning KERVAN_SOCKET_DIR (values install.ps1 pinned)...'
$machineSock = Join-Path $env:ProgramData 'kervan\sockets'
$userSockDir = Join-Path ([System.IO.Path]::GetTempPath()) 'kervan-sockets'
$pinned      = @($machineSock, $userSockDir)
$isAdminNow  = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator)
foreach ($scope in 'Machine', 'User') {
    if ($scope -eq 'Machine' -and -not $isAdminNow) { continue }
    $current = [Environment]::GetEnvironmentVariable('KERVAN_SOCKET_DIR', $scope)
    if ([string]::IsNullOrEmpty($current)) { continue }
    if ($pinned -contains $current) {
        [Environment]::SetEnvironmentVariable('KERVAN_SOCKET_DIR', $null, $scope)
        Write-Ok "removed $scope-scope pin: $current"
    } else {
        Write-Warn "${scope}-scope KERVAN_SOCKET_DIR='$current' was not set by install.ps1 - left in place"
    }
}
if ($pinned -contains $env:KERVAN_SOCKET_DIR) {
    Remove-Item Env:\KERVAN_SOCKET_DIR -ErrorAction SilentlyContinue
}
Write-Ok 'Environment cleaned.'

# ── 3. Data: list leftovers, delete only with -Purge ────────────────────
$userData    = Join-Path $env:USERPROFILE '.kervan'
$legacySvc   = 'C:\Windows\System32\config\systemprofile\.kervan'
$dataTargets = @(
    @{ Path = $dataRoot;  Label = 'service data (config home, sockets, logs)' },
    @{ Path = $userData;  Label = 'your personal kervan data' },
    @{ Path = $legacySvc; Label = 'legacy LocalSystem profile data (earlier installs)' }
) | Where-Object { Test-Path $_.Path }

if ($Purge) {
    if (-not $NonInteractive) {
        Write-Host ''
        Write-Host 'The following data directories will be DELETED:' -ForegroundColor Yellow
        foreach ($t in $dataTargets) { Write-Host "  $($t.Path) - $($t.Label)" }
        $response = Read-Host 'Delete all kervan data permanently? (y/N)'
        if ($response -notmatch '^[yY]') {
            Write-Warn 'purge cancelled - data left in place (see list below)'
            $Purge = $false
        }
    }
}
$purgeErrors = 0
if ($Purge) {
    foreach ($t in $dataTargets) {
        Write-Step "Deleting $($t.Path)..."
        try {
            Remove-Item -LiteralPath $t.Path -Recurse -Force -ErrorAction Stop
            Write-Ok "Deleted $($t.Path)"
        } catch {
            Write-Warn "could not delete $($t.Path): $($_.Exception.Message)"
            $purgeErrors++
        }
    }
}

if (-not $Purge) {
    if ($dataTargets.Count -gt 0) {
        Write-Host ''
        Write-Host 'Leftover data (NOT deleted - re-run with -Purge to remove):' -ForegroundColor Yellow
        foreach ($t in $dataTargets) { Write-Host "  $($t.Path) - $($t.Label)" }
    } else {
        Write-Host '[i] No kervan data directories found.'
    }
}

# ── 4. Verdict (honest exit contract) ───────────────────────────────────
if (Get-Service -Name $serviceName -ErrorAction SilentlyContinue) {
    Write-Host ''
    Write-Warn "service '$serviceName' is still present (marked for deletion?) - a reboot may be required; re-run later or remove via services.msc"
    exit 1
}
if ($purgeErrors -gt 0) {
    Write-Host ''
    Write-Warn "$purgeErrors data target(s) could not be deleted (locked files?) - see warnings above"
    exit 1
}
Write-Host ''
Write-Host '[OK] Kervan service uninstalled.' -ForegroundColor Green
exit 0
