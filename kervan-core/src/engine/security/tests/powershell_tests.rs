use super::super::*;

/// PowerShell rules only fire on Windows natively or for an explicit
/// `pwsh`/`powershell` invocation elsewhere, so wrap probe shapes on POSIX.
fn as_powershell(cmd: &str) -> String {
    if cfg!(windows) {
        cmd.to_string()
    } else {
        format!("pwsh -Command '{cmd}'")
    }
}

fn assert_refused(cmd: &str, expected_cmdlet: &str) {
    let err = check_dangerous_command(&as_powershell(cmd))
        .expect_err(&format!("expected refusal for `{cmd}`"));
    assert!(
        err.to_string().contains(expected_cmdlet),
        "expected `{expected_cmdlet}` in `{err}` for `{cmd}`"
    );
}

#[test]
fn destructive_powershell_shapes_are_refused_and_name_the_cmdlet() {
    let cases: &[(&str, &str)] = &[
        ("Remove-Item -Recurse -Force C:\\", "Remove-Item"),
        ("Remove-Item -Recurse -Force $HOME", "Remove-Item"),
        ("Format-Volume -DriveLetter C", "Format-Volume"),
        ("Clear-Disk -Number 0 -RemoveData", "Clear-Disk"),
        ("Stop-Computer -Force", "Stop-Computer"),
        ("Restart-Computer", "Restart-Computer"),
        ("diskpart /s wipe.txt", "diskpart"),
        ("cmd /c rd /s /q C:\\", "Remove-Item"),
        ("bcdedit /delete {current}", "bcdedit"),
        (
            "pwsh -Command \"Remove-Item -Recurse -Force C:\\\"",
            "Remove-Item",
        ),
    ];
    for (shape, cmdlet) in cases {
        assert_refused(shape, cmdlet);
    }
}

#[test]
fn remove_item_alias_and_case_matrix_is_refused() {
    let cases: &[(&str, &str)] = &[
        ("rm -r -fo C:\\", "Remove-Item"),
        ("Ri -Recurse -Force C:\\", "Remove-Item"),
        ("REMOVE-ITEM -RECURSE -FORCE C:\\", "Remove-Item"),
        ("del -Recurse C:\\Users", "Remove-Item"),
        ("erase -r $env:SystemRoot", "Remove-Item"),
        ("rmdir /s /q C:\\", "Remove-Item"),
        ("ri -Recurse HKLM:\\SOFTWARE\\Policies", "Remove-Item"),
        ("REMOVE-ITEM -RECURSE -FORCE $HOME", "Remove-Item"),
        ("pwsh -command \"remove-item -recurse c:\\\"", "Remove-Item"),
        ("cmd /c del /f /s /q C:\\", "Remove-Item"),
    ];
    for (shape, cmdlet) in cases {
        assert_refused(shape, cmdlet);
    }
}

#[test]
fn other_destructive_powershell_cmdlets_are_refused() {
    let cases: &[(&str, &str)] = &[
        ("Initialize-Disk -Number 1", "Initialize-Disk"),
        (
            "Remove-Partition -DiskNumber 1 -PartitionNumber 2",
            "Remove-Partition",
        ),
        ("shutdown /s /t 0", "shutdown"),
        ("bcdedit /deletevalue {current}", "bcdedit"),
        ("bcdedit /set {default} safeboot minimal", "bcdedit"),
    ];
    for (shape, cmdlet) in cases {
        assert_refused(shape, cmdlet);
    }
}

#[test]
fn benign_powershell_fixture_is_allowed() {
    let benign: &[&str] = &[
        "Remove-Item -Recurse -Force ./target",
        "Remove-Item \"$env:TEMP\\kervan-*\" -Recurse -Force",
        "Get-ChildItem -Recurse | Remove-Item",
        "Get-Process | Where-Object { $_.CPU -gt 10 }",
        "Get-Volume",
        "Format-Table -AutoSize",
        "Remove-Item ./build.log",
        "Get-Content ./README.md",
        "Remove-Item -Recurse -Force C:\\Users\\alice\\project\\target",
        "cmd /c rd /s /q .\\target",
    ];
    for shape in benign {
        let cmd = as_powershell(shape);
        assert!(
            check_dangerous_command(&cmd).is_ok(),
            "benign PowerShell shape was refused: `{cmd}`"
        );
    }
}

#[test]
fn pwsh_command_payload_is_refused_on_every_platform() {
    let err = check_dangerous_command(r#"pwsh -Command "Remove-Item -Recurse -Force C:\""#)
        .expect_err("pwsh -Command payload must be refused on Linux too");
    assert!(err.to_string().contains("Remove-Item"), "{err}");
}

#[cfg(not(windows))]
#[test]
fn linux_behaviour_is_unchanged_without_a_powershell_invocation() {
    assert!(check_dangerous_command("Remove-Item -Recurse -Force C:\\").is_ok());
    assert!(check_dangerous_command("Format-Volume -DriveLetter C").is_ok());
    assert!(check_dangerous_command("echo Format-Volume -DriveLetter C").is_ok());
    // POSIX rules still fire as before.
    assert!(check_dangerous_command("rm -rf /").is_err());
    assert!(check_dangerous_command("echo data | pwsh -Command 'rm -rf /'").is_err());
}

#[test]
fn payloadless_pwsh_command_flags_do_not_panic() {
    for cmd in [
        "pwsh -Command",
        "pwsh -c",
        "pwsh --command",
        "powershell -Command",
        "pwsh -Command   ",
    ] {
        assert!(
            check_dangerous_command(cmd).is_ok(),
            "payloadless flag must not panic: `{cmd}`"
        );
    }
    assert!(check_dangerous_command("pwsh -Command 'Remove-Item -Recurse -Force C:\\'").is_err());
}

#[test]
fn drive_root_before_separator_is_refused_on_every_platform() {
    let shapes = [
        "Remove-Item -Recurse -Force C:\\; Get-Date",
        "Remove-Item -Recurse -Force C:\\&& Get-Date",
        "ri -r -fo C:\\; Get-Date",
        "Get-Date; Remove-Item -Recurse -Force C:\\; Get-Date",
    ];
    for shape in shapes {
        let cmd = as_powershell(shape);
        let err =
            check_dangerous_command(&cmd).expect_err(&format!("expected refusal for `{cmd}`"));
        assert!(err.to_string().contains("Remove-Item"), "{err}");
    }
}

#[test]
fn native_powershell_rule_path_is_exercised_on_every_platform() {
    let err = powershell::check("Remove-Item -Recurse -Force C:\\")
        .expect_err("native PowerShell rules must refuse drive-root deletion");
    assert!(err.to_string().contains("Remove-Item"), "{err}");
    assert!(powershell::check("Remove-Item -Recurse -Force ./target").is_ok());
    assert!(powershell::check("Get-ChildItem -Recurse | Remove-Item").is_ok());
    // Grouping and escaped separators follow PowerShell, not POSIX, rules.
    assert!(powershell::check("& { Remove-Item -Recurse -Force C:\\ }").is_err());
    assert!(powershell::check("Get-Content \"C:\\; notes.txt\"").is_ok());
    assert!(powershell::check("Get-Content C:\\`;notes.txt").is_ok());
}
