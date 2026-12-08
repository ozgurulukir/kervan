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
# SPECIFIC rights only: the aggregate enum members (Modify, FullControl)
# overlap read-only masks - Synchronize is part of Modify and of every
# default ACE - so banding a ReadAndExecute ACE against them flags it as
# write-capable and made the hardening test reject its own grants (#906
# walkthrough: a correct Users:(OI)(CI)RX grant failed the test every run).
$script:WriteMask = [int][System.Security.AccessControl.FileSystemRights]::WriteData `
    -bor [int][System.Security.AccessControl.FileSystemRights]::AppendData `
    -bor [int][System.Security.AccessControl.FileSystemRights]::WriteExtendedAttributes `
    -bor [int][System.Security.AccessControl.FileSystemRights]::WriteAttributes `
    -bor [int][System.Security.AccessControl.FileSystemRights]::DeleteSubdirectoriesAndFiles `
    -bor [int][System.Security.AccessControl.FileSystemRights]::Delete `
    -bor [int][System.Security.AccessControl.FileSystemRights]::ChangePermissions `
    -bor [int][System.Security.AccessControl.FileSystemRights]::TakeOwnership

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
        # Fail closed, but say why: a blocked ACL read (AV, open handle) must
        # not be indistinguishable from an attacker-squatted root.
        Write-Warning "owner read failed for <$Path>, treating as not hardened: $($_.Exception.Message)"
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
        Write-Warning "ACL read failed for <$Path>, treating as not hardened: $($_.Exception.Message)"
        return $false
    }
    if (-not $acl.AreAccessRulesProtected) { return $false }
    # Inheritance must be off: a protected DACL holds only our explicit ACEs.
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
    # icacls reports on stdout, but under Windows PowerShell 5.1 +
    # $ErrorActionPreference='Stop' any stray stderr line becomes a terminating
    # error — a mid-sequence throw would leave a fresh root with an empty DACL,
    # recoverable only via an elevated take-ownership. Scoped to this call.
    $prev = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $output = & icacls.exe $Target @Arguments 2>&1
        $code   = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $prev
    }
    if ($code -ne 0) {
        throw ("icacls {0} {1} failed (exit {2}): {3}" -f $Target, ($Arguments -join ' '), $code, ($output -join ' '))
    }
}

function Assert-NoChildReparsePoints([string]$Path) {
    # The root was writable by standard users before #831 (and for the
    # milliseconds between our existence check and New-Item), so a junction
    # child can pre-date this install. Hardening the root stops new plantings;
    # LocalSystem would still follow one that is already there.
    Get-ChildItem -LiteralPath $Path -Force -Directory | ForEach-Object {
        if (Test-ReparsePoint -Path $_.FullName) {
            throw ("machine root child <{0}> is a reparse point; refusing. " +
                "Remove it manually (Remove-Item -Force '{1}') and re-run install.ps1." -f $_.FullName, $_.FullName)
        }
    }
}

function Set-HardenedMachineAcl([string]$Path) {
    Invoke-Icacls $Path @('/setowner', "*$script:AdminsSid")
    Invoke-Icacls $Path @('/inheritance:r')
    # `${script:Sid}` braces are load-bearing: unbraced, PowerShell parses
    # "$script:SystemSid:" as a drive-qualified variable (drive 'script', name
    # 'SystemSid:') and expands to nothing — icacls then receives '*(OI)(CI)F'
    # and fails with exit 87 (Invalid parameter), in Windows PowerShell 5.1 and
    # pwsh alike.
    Invoke-Icacls $Path @('/grant:r', "*${script:SystemSid}:(OI)(CI)F", "*${script:AdminsSid}:(OI)(CI)F")
    Invoke-Icacls $Path @('/remove:g', "*$script:UsersSid", "*$script:EveryoneSid", "*$script:AuthenticatedUsersSid")
    # Discovery metadata (kervan.json) must stay readable by user sessions —
    # #831's threat is write access (create/junction), not read, and the
    # pre-#831 root was Users-readable too. RX carries no write-capable bit,
    # so the broad-principal check in Test-HardenedMachineRoot still passes.
    Invoke-Icacls $Path @('/grant:r', "*${script:UsersSid}:(OI)(CI)RX")
    if (-not (Test-HardenedMachineRoot -Path $Path)) {
        throw "machine root not hardened after ACL write: $Path"
    }
    Assert-NoChildReparsePoints -Path $Path
}

function Assert-OrCreateHardenedMachineRoot([string]$Path) {
    if (Test-Path -LiteralPath $Path) {
        if (Test-ReparsePoint -Path $Path) {
            throw "refusing machine root <$Path>: it is a reparse point (junction/symlink) and may redirect outside %ProgramData%."
        }
        if (Test-HardenedMachineRoot -Path $Path) {
            Assert-NoChildReparsePoints -Path $Path
            return  # already hardened: the correct upgrade path
        }
        $owner = 'unknown'
        try { $owner = Get-PathOwnerSid -Path $Path } catch {
            $owner = "unreadable ($($_.Exception.Message))"
        }
        # A standard user cannot create a ProgramData child owned by
        # SYSTEM/Administrators (ownership follows the creating token), so a
        # privileged-owned, unhardened root is our own pre-#831 install — not a
        # squat. Harden it in place rather than demand a delete that would take
        # the service's config.json, sessions and skills with it. Only a
        # foreign owner (or an unreadable one, which could be either) refuses.
        if ($owner -eq $script:SystemSid -or $owner -eq $script:AdminsSid) {
            Set-HardenedMachineAcl -Path $Path
            return
        }
        throw ("existing {0} is not hardened (owner {1}); refusing a possibly-squatted directory. " +
            "Fix: in an elevated prompt, delete it (Remove-Item -Recurse -Force '{0}') and re-run install.ps1, " +
            "or harden it in place with: icacls '{0}' /setowner *{2} /inheritance:r " +
            "/grant:r *{3}:(OI)(CI)F *{2}:(OI)(CI)F  - then re-run." -f $Path, $owner, $script:AdminsSid, $script:SystemSid)
    }
    New-Item -ItemType Directory -Force -Path $Path | Out-Null
    # Set owner before asserting: a freshly created dir is owned by the
    # elevating user until /setowner runs. (A watcher winning the
    # check->create window can still plant a junction CHILD; the child scan
    # inside Set-HardenedMachineAcl catches that rather than trusting the
    # window to stay closed.)
    Set-HardenedMachineAcl -Path $Path
}

$script:ReadExecMask = [int][System.Security.AccessControl.FileSystemRights]::ReadData `
    -bor [int][System.Security.AccessControl.FileSystemRights]::ExecuteFile

function Get-PathAcl([string]$Path, [System.Security.AccessControl.AccessControlSections]$Sections) {
    $item = Get-Item -LiteralPath $Path -Force
    if ($item -is [System.IO.DirectoryInfo]) {
        return Get-DirectoryAcl -Path $Path -Sections $Sections
    }
    if ($PSVersionTable.PSEdition -eq 'Desktop') {
        return $item.GetAccessControl($Sections)
    }
    return [System.IO.FileSystemAclExtensions]::GetAccessControl($item, $Sections)
}

function Test-SidHasReadAccess {
    param(
        [Parameter(Mandatory)][string]$Path,
        [Parameter(Mandatory)][string]$Sid,
        [switch]$RequireInherit
    )
    try {
        if (-not (Test-Path -LiteralPath $Path)) { return $false }
        $acl = Get-PathAcl -Path $Path -Sections ([System.Security.AccessControl.AccessControlSections]'Access')
    } catch {
        return $false
    }
    $rules = $acl.GetAccessRules($true, $true, [System.Security.Principal.SecurityIdentifier])
    $matchSids = @($Sid, $script:UsersSid, $script:EveryoneSid, $script:AuthenticatedUsersSid)
    $inheritOnly = [int][System.Security.AccessControl.PropagationFlags]::InheritOnly
    $noProp      = [int][System.Security.AccessControl.PropagationFlags]::NoPropagateInherit
    # Explicit or inherited Deny covering read/traverse wins over any Allow ACE.
    foreach ($rule in $rules) {
        if ($rule.AccessControlType -ne [System.Security.AccessControl.AccessControlType]::Deny) { continue }
        if (([int]$rule.PropagationFlags -band $inheritOnly) -ne 0) { continue }
        $ruleSid = $rule.IdentityReference.Value
        if ($matchSids -contains $ruleSid -and (([int]$rule.FileSystemRights) -band $script:ReadExecMask) -ne 0) {
            return $false
        }
    }
    $neededInherit = [int]([System.Security.AccessControl.InheritanceFlags]::ContainerInherit -bor [System.Security.AccessControl.InheritanceFlags]::ObjectInherit)
    foreach ($rule in $rules) {
        if ($rule.AccessControlType -ne [System.Security.AccessControl.AccessControlType]::Allow) { continue }
        if (([int]$rule.PropagationFlags -band $inheritOnly) -ne 0) { continue }
        $ruleSid = $rule.IdentityReference.Value
        if ($matchSids -notcontains $ruleSid) { continue }
        if ((([int]$rule.FileSystemRights) -band $script:ReadExecMask) -ne $script:ReadExecMask) { continue }
        if ($RequireInherit) {
            if (([int]$rule.PropagationFlags -band $noProp) -ne 0) { continue }
            if (([int]$rule.InheritanceFlags -band $neededInherit) -ne $neededInherit) { continue }
        }
        return $true
    }
    return $false
}

function Set-SystemAdminOnlyFileAcl([string]$File) {
    # Rebuild the DACL from scratch with a single atomic write: SYSTEM and
    # Administrators are the only principals left, and the file is never left
    # in an empty/inherited-DACL window. Deliberately NO readability predicate —
    # a config readable solely through a foreign group SID still exposes the
    # plaintext api_key/telegram.token, so it must be locked down just as
    # tightly as a Users-readable one.
    try {
        $acl = Get-PathAcl -Path $File -Sections ([System.Security.AccessControl.AccessControlSections]'Access')
    } catch {
        throw "cannot read ACL of <$File> to lock it down: $($_.Exception.Message)"
    }
    $acl.SetAccessRuleProtection($true, $false)
    foreach ($rule in @($acl.Access)) {
        [void]$acl.RemoveAccessRuleSpecific($rule)
    }
    foreach ($sid in @($script:SystemSid, $script:AdminsSid)) {
        $identity = [System.Security.Principal.SecurityIdentifier]::new($sid)
        [void]$acl.AddAccessRule([System.Security.AccessControl.FileSystemAccessRule]::new(
            $identity,
            [System.Security.AccessControl.FileSystemRights]::FullControl,
            [System.Security.AccessControl.AccessControlType]::Allow
        ))
    }
    $item = Get-Item -LiteralPath $File -Force
    if ($PSVersionTable.PSEdition -eq 'Desktop') {
        $item.SetAccessControl($acl)
    } else {
        [System.IO.FileSystemAclExtensions]::SetAccessControl($item, $acl)
    }
}

function Ensure-SafeDirectory([string]$Dir) {
    if (Test-Path -LiteralPath $Dir) {
        if (Test-ReparsePoint -Path $Dir) {
            throw "refusing service directory <$Dir>: it is a reparse point."
        }
    } else {
        New-Item -ItemType Directory -Force -Path $Dir | Out-Null
    }
}

function Repair-OperatorWorkspaceAcl {
    param(
        [Parameter(Mandatory)][string]$ServiceHome,
        [Parameter(Mandatory)][string]$ServiceKervanDir,
        [Parameter(Mandatory)][string]$WorkspaceDir,
        [Parameter(Mandatory)][string]$OperatorSid
    )
    $repaired = New-Object System.Collections.Generic.List[string]
    # Walk top-down so repairing parent traverse unlocks inspection/creation
    # of child directories on legacy locked installs (#939).
    Ensure-SafeDirectory $ServiceHome
    $homeProtected = $false
    try {
        $homeAcl = Get-DirectoryAcl -Path $ServiceHome -Sections ([System.Security.AccessControl.AccessControlSections]'Access')
        $homeProtected = [bool]$homeAcl.AreAccessRulesProtected
    } catch {
        $homeProtected = $false
    }
    $homeHasOp = Test-SidHasReadAccess -Path $ServiceHome -Sid $OperatorSid
    if (-not $homeProtected -or -not $homeHasOp) {
        Invoke-Icacls $ServiceHome @('/grant:r', "*${script:SystemSid}:(OI)(CI)F", "*${script:AdminsSid}:(OI)(CI)F")
        Invoke-Icacls $ServiceHome @('/inheritance:r')
        Invoke-Icacls $ServiceHome @('/remove:g', "*$script:UsersSid", "*$script:EveryoneSid", "*$script:AuthenticatedUsersSid")
        Invoke-Icacls $ServiceHome @('/grant', "*${OperatorSid}:RX")
        [void]$repaired.Add($ServiceHome)
    }

    Ensure-SafeDirectory $ServiceKervanDir
    if (-not (Test-SidHasReadAccess -Path $ServiceKervanDir -Sid $OperatorSid)) {
        Invoke-Icacls $ServiceKervanDir @('/grant', "*${OperatorSid}:RX")
        [void]$repaired.Add($ServiceKervanDir)
    }

    $cfgFile = Join-Path $ServiceKervanDir 'config.json'
    if (Test-Path -LiteralPath $cfgFile -PathType Leaf) {
        # Unconditional: the old Test-SidHasReadAccess gate only recognised the
        # operator/Users/Everyone/AuthenticatedUsers SIDs, so a config readable
        # through any other group SID was never locked down. Secrets belong to
        # SYSTEM+Administrators regardless of who can currently read them.
        Set-SystemAdminOnlyFileAcl -File $cfgFile
        [void]$repaired.Add($cfgFile)
    }

    Ensure-SafeDirectory $WorkspaceDir
    if (-not (Test-SidHasReadAccess -Path $WorkspaceDir -Sid $OperatorSid -RequireInherit)) {
        Invoke-Icacls $WorkspaceDir @('/grant', "*${OperatorSid}:(OI)(CI)RX")
        [void]$repaired.Add($WorkspaceDir)
    }
    $readable = (Test-SidHasReadAccess -Path $ServiceHome -Sid $OperatorSid) `
        -and (Test-SidHasReadAccess -Path $ServiceKervanDir -Sid $OperatorSid) `
        -and (Test-SidHasReadAccess -Path $WorkspaceDir -Sid $OperatorSid -RequireInherit)
    return [pscustomobject]@{
        RepairedPaths    = @($repaired)
        OperatorReadable = [bool]$readable
        WorkspaceDir     = $WorkspaceDir
    }
}
