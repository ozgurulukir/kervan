# Helpers shared by the Kervan Windows installers — dot-sourced, no side
# effects at load time. Functions-only, like install-hardening.ps1; the
# Write-* / Fail helpers are expected to exist in the dot-sourcing script's
# scope (defined in the root install.ps1).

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
