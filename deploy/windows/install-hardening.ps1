# Kervan Windows installer - machine-root hardening helpers (#831)
#
# Functions only, imported by install.ps1 and verify-install.ps1 via
# `. (Join-Path $PSScriptRoot 'install-hardening.ps1')`. Deliberately has NO
# `#Requires` so it dot-sources on a non-admin host for the predicate tests.
#
# Threat: C:\ProgramData grants BUILTIN\Users create-subdirectory, so a
# standard user can pre-create (or junction) C:\ProgramData\kervan before an
# elevated install runs. install.ps1 registers the service at that path, so a
# squatted root is consumed first. We therefore harden the root before creating
# anything inside it and FAIL CLOSED on a pre-existing, non-hardened real dir.
#
# Deliberate trade-off: a pre-#831 real directory we ourselves created but
# never hardened also fails closed and must be removed or hardened manually.
# Reclaiming it automatically would keep attacker-planted files, so explicit
# accept-and-reclaim is not offered. The throw carries the exact remediation.

$script:SystemSid            = 'S-1-5-18'      # NT AUTHORITY\SYSTEM
$script:AdminsSid            = 'S-1-5-32-544'  # BUILTIN\Administrators
$script:UsersSid             = 'S-1-5-32-545'  # BUILTIN\Users
$script:EveryoneSid          = 'S-1-1-0'       # Everyone
$script:AuthenticatedUsersSid = 'S-1-5-11'     # Authenticated Users

# Any of these bits set on an Allow ACE means a write-capable grant.
$script:WriteMask = [int][System.Security.AccessControl.FileSystemRights]::Write `
    -bor [int][System.Security.AccessControl.FileSystemRights]::Delete `
    -bor [int][System.Security.AccessControl.FileSystemRights]::DeleteSubdirectoriesAndFiles `
    -bor [int][System.Security.AccessControl.FileSystemRights]::Modify `
    -bor [int][System.Security.AccessControl.FileSystemRights]::FullControl

function Get-DirectoryAcl([string]$Path, [System.Security.AccessControl.AccessControlSections]$Sections) {
    # Portable owner/DACL read: instance method on Windows PowerShell, static
    # extension on PowerShell 7+. Avoids Get-Acl, which throws on some hosts.
    $info = [System.IO.DirectoryInfo]::new($Path)
    if ($PSVersionTable.PSEdition -eq 'Desktop') {
        return $info.GetAccessControl($Sections)
    }
    return [System.IO.FileSystemAclExtensions]::GetAccessControl($info, $Sections)
}

function Get-PathOwnerSid([string]$Path) {
    $acl = Get-DirectoryAcl -Path $Path -Sections ([System.Security.AccessControl.AccessControlSections]::Owner)
    return $acl.GetOwner([System.Security.Principal.SecurityIdentifier]).Value
}

function Test-PrivilegedOwner([string]$Path) {
    try {
        $owner = Get-PathOwnerSid -Path $Path
    } catch {
        return $false
    }
    return ($owner -eq $script:SystemSid -or $owner -eq $script:AdminsSid)
}

function Test-ReparsePoint([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return $false }
    $attrs = [System.IO.File]::GetAttributes($Path)
    return ((([int]$attrs) -band [int][System.IO.FileAttributes]::ReparsePoint) -ne 0)
}

function Test-HardenedMachineRoot([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path -PathType Container)) { return $false }
    if (Test-ReparsePoint -Path $Path) { return $false }
    if (-not (Test-PrivilegedOwner -Path $Path)) { return $false }
    try {
        $acl = Get-DirectoryAcl -Path $Path `
            -Sections ([System.Security.AccessControl.AccessControlSections]'Owner, Access')
    } catch {
        return $false
    }
    # Inheritance must be off: a protected DACL holds only our explicit ACEs.
    if (-not $acl.AreAccessRulesProtected) { return $false }
    $rules = $acl.GetAccessRules($true, $true, [System.Security.Principal.SecurityIdentifier])
    foreach ($rule in $rules) {
        if ($rule.AccessControlType -ne [System.Security.AccessControl.AccessControlType]::Allow) { continue }
        $sid     = $rule.IdentityReference.Value
        $rights  = [int]$rule.FileSystemRights
        $isFull  = ($rights -band [int][System.Security.AccessControl.FileSystemRights]::FullControl) `
            -eq [int][System.Security.AccessControl.FileSystemRights]::FullControl
        # Full control may belong only to SYSTEM and Administrators.
        if ($isFull -and $sid -ne $script:SystemSid -and $sid -ne $script:AdminsSid) {
            return $false
        }
        # No broad principal may hold any write-capable Allow grant.
        if ($sid -eq $script:UsersSid -or $sid -eq $script:EveryoneSid -or $sid -eq $script:AuthenticatedUsersSid) {
            if (($rights -band $script:WriteMask) -ne 0) { return $false }
        }
    }
    return $true
}

function Invoke-Icacls([string]$Target, [string[]]$Arguments) {
    $output = & icacls.exe $Target @Arguments 2>&1
    $code   = $LASTEXITCODE
    if ($code -ne 0) {
        throw ("icacls {0} {1} failed (exit {2}): {3}" -f $Target, ($Arguments -join ' '), $code, ($output -join ' '))
    }
}

function Assert-OrCreateHardenedMachineRoot([string]$Path) {
    if (Test-Path -LiteralPath $Path) {
        if (Test-ReparsePoint -Path $Path) {
            throw "refusing machine root <$Path>: it is a reparse point (junction/symlink) and may redirect outside %ProgramData%."
        }
        if (Test-HardenedMachineRoot -Path $Path) {
            return  # already hardened: the correct upgrade path
        }
        $owner = 'unknown'
        try { $owner = Get-PathOwnerSid -Path $Path } catch { }
        throw ("existing {0} is not hardened (owner {1}); refusing a possibly-squatted directory. " +
            "Fix: in an elevated prompt, delete it (Remove-Item -Recurse -Force '{0}') and re-run install.ps1, " +
            "or harden it in place with: icacls '{0}' /setowner *{2} /inheritance:r " +
            "/grant:r *{3}:(OI)(CI)F *{2}:(OI)(CI)F  - then re-run." -f $Path, $owner, $script:AdminsSid, $script:SystemSid)
    }
    New-Item -ItemType Directory -Force -Path $Path | Out-Null
    # Set owner before asserting: a freshly created dir is owned by the
    # elevating user until /setowner runs.
    Invoke-Icacls $Path @('/setowner', "*$script:AdminsSid")
    Invoke-Icacls $Path @('/inheritance:r')
    Invoke-Icacls $Path @('/grant:r', "*$script:SystemSid:(OI)(CI)F", "*$script:AdminsSid:(OI)(CI)F")
    Invoke-Icacls $Path @('/remove:g', "*$script:UsersSid", "*$script:EveryoneSid", "*$script:AuthenticatedUsersSid")
    if (-not (Test-HardenedMachineRoot -Path $Path)) {
        throw "machine root not hardened after ACL write: $Path"
    }
}
