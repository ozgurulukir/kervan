# Kervan Windows installer - per-user Scheduled Task helpers (#940).
#
# Functions only, dot-sourced by root install.ps1, deploy/windows/install.ps1,
# deploy/windows/uninstall.ps1, and unit tests. Deliberately omits `#Requires`
# so non-admin callers and tests can import it freely.
#
# A per-user Scheduled Task ("At log on", LogonType Interactive) runs with the
# operator's real interactive token: `%USERPROFILE%\.kervan` is shared natively
# with CLI/gateways and tool shells inherit Windows Credential Manager (`gh` auth)
# without storing a password or triggering error 1069 / 7038 / 7000.

# A registered service is an existing MachineService install (an upgrade),
# not a fresh desktop install. Injected as a parameter below so tests can
# exercise both states without touching the local SCM.
function Test-KervanServiceRegistered {
    param([string]$ServiceName = 'KervanDaemon')
    try {
        return ($null -ne (Get-Service -Name $ServiceName -ErrorAction SilentlyContinue))
    } catch {
        return $false
    }
}

function Resolve-WindowsInstallMode {
    param(
        [ValidateSet('Auto', 'ScheduledTask', 'MachineService')]
        [string]$Mode = 'Auto',
        [bool]$RunAsExplicit = $false,
        [bool]$UserInteractive = [Environment]::UserInteractive,
        [bool]$ServiceRegistered = (Test-KervanServiceRegistered)
    )
    if ($Mode -eq 'Auto') {
        if ($RunAsExplicit) { return 'MachineService' }
        # Self-elevation re-runs drop -Mode/-RunAs, so an elevated interactive
        # shell upgrading a LocalSystem install would otherwise resolve to
        # ScheduledTask and die late with "service already exists" (#943).
        if ($ServiceRegistered) { return 'MachineService' }
        if ($UserInteractive) { return 'ScheduledTask' }
        return 'MachineService'
    }
    return $Mode
}

function New-KervanScheduledTaskSpec {
    param(
        [Parameter(Mandatory)][string]$ExePath,
        [string]$TaskName = 'KervanDaemon',
        [string]$LogonUser = ([System.Security.Principal.WindowsIdentity]::GetCurrent().Name)
    )
    return [pscustomobject]@{
        TaskName          = $TaskName
        Execute           = $ExePath
        Arguments         = '--daemon'
        WorkingDirectory  = (Split-Path -Parent $ExePath)
        TriggerAtLogOnUser = $LogonUser
        LogonType         = 'Interactive'
        RunLevel          = 'Limited'
        ExecutionTimeLimit = 'PT0S'
        RestartCount      = 3
        RestartInterval   = 'PT1M'
        MultipleInstances = 'IgnoreNew'
    }
}

function Test-KervanScheduledTaskRegistered {
    param([string]$TaskName = 'KervanDaemon')
    try {
        $task = Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
        return ($null -ne $task)
    } catch {
        return $false
    }
}

function Test-KervanScheduledTaskRunning {
    param([string]$TaskName = 'KervanDaemon')
    try {
        $task = Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
        return ($null -ne $task -and $task.State -eq 'Running')
    } catch {
        return $false
    }
}

function Stop-KervanScheduledTaskAndWait {
    param(
        [string]$TaskName = 'KervanDaemon',
        [string]$ExePath,
        [int]$TimeoutSec = 10
    )
    if (Test-KervanScheduledTaskRegistered -TaskName $TaskName) {
        try { Stop-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue } catch {}
    }
    if (-not $ExePath) { return }
    $deadline = (Get-Date).AddSeconds($TimeoutSec)
    while ((Get-Date) -lt $deadline) {
        $procs = Get-Process -Name 'kervan-core' -ErrorAction SilentlyContinue |
            Where-Object { $_.Path -and $_.Path -ieq $ExePath }
        if (-not $procs) { return }
        foreach ($p in $procs) {
            try { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue } catch {}
        }
        Start-Sleep -Milliseconds 300
    }
}

function Register-KervanScheduledTask {
    param(
        [Parameter(Mandatory)][string]$ExePath,
        [string]$TaskName = 'KervanDaemon',
        [switch]$StartNow
    )
    $spec = New-KervanScheduledTaskSpec -ExePath $ExePath -TaskName $TaskName
    $action = New-ScheduledTaskAction -Execute $spec.Execute -Argument $spec.Arguments -WorkingDirectory $spec.WorkingDirectory
    $trigger = New-ScheduledTaskTrigger -AtLogOn -User $spec.TriggerAtLogOnUser
    $principal = New-ScheduledTaskPrincipal -UserId $spec.TriggerAtLogOnUser -LogonType Interactive -RunLevel Limited
    $settings = New-ScheduledTaskSettingsSet `
        -AllowStartIfOnBatteries `
        -DontStopIfGoingOnBatteries `
        -ExecutionTimeLimit ([TimeSpan]::Zero) `
        -RestartCount $spec.RestartCount `
        -RestartInterval (New-TimeSpan -Minutes 1) `
        -MultipleInstances IgnoreNew
    Register-ScheduledTask -TaskName $spec.TaskName `
        -Action $action -Trigger $trigger -Principal $principal -Settings $settings `
        -Description 'Kervan AI Coding Assistant (per-user background daemon)' -Force | Out-Null
    if ($StartNow) {
        Start-ScheduledTask -TaskName $spec.TaskName
    }
    return $spec
}

function Unregister-KervanScheduledTask {
    param(
        [string]$TaskName = 'KervanDaemon',
        [string]$ExePath
    )
    if (-not (Test-KervanScheduledTaskRegistered -TaskName $TaskName)) {
        return $false
    }
    Stop-KervanScheduledTaskAndWait -TaskName $TaskName -ExePath $ExePath
    Unregister-ScheduledTask -TaskName $TaskName -Confirm:$false
    return $true
}
