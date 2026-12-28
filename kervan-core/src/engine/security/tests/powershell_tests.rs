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
fn ast_extraction_yields_argv_and_treats_here_strings_as_data() {
    use powershell::ast::commands;

    assert_eq!(
        commands("Remove-Item -Recurse -Force C:\\"),
        Some(vec![vec![
            "Remove-Item".to_string(),
            "-Recurse".to_string(),
            "-Force".to_string(),
            "C:\\".to_string(),
        ]])
    );
    assert_eq!(
        commands("Get-ChildItem -Recurse | Remove-Item"),
        Some(vec![
            vec!["Get-ChildItem".to_string(), "-Recurse".to_string()],
            vec!["Remove-Item".to_string()],
        ])
    );
    // A here-string body is one opaque argument, never a command.
    assert_eq!(
        commands("Write-Output @'\nRemove-Item -Recurse -Force C:\\\n'@"),
        Some(vec![vec![
            "Write-Output".to_string(),
            "@'\nRemove-Item -Recurse -Force C:\\\n'@".to_string(),
        ]])
    );
    // Assignments, invocation operators, subexpressions and error trees
    // are not word-only sequences: extraction declines and the text twin
    // stays authoritative for them.
    for source in [
        "$x = @'\nRemove-Item -Recurse -Force C:\\\n'@",
        "& { Remove-Item -Recurse -Force C:\\ }",
        "Remove-Item -Recurse -Force $(Get-Date) C:\\",
        "Get-ChildItem |",
        "$x = @{",
    ] {
        assert_eq!(commands(source), None, "expected decline: {source}");
    }
}

#[test]
fn ast_path_refuses_every_destructive_shape() {
    // The #1405 destructive matrix, refused through cmdlet/parameter
    // nodes alone (no text twin involved in this assertion).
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
        ("rm -r -fo C:\\", "Remove-Item"),
        ("Ri -Recurse -Force C:\\", "Remove-Item"),
        ("REMOVE-ITEM -RECURSE -FORCE C:\\", "Remove-Item"),
        ("del -Recurse C:\\Users", "Remove-Item"),
        ("erase -r $env:SystemRoot", "Remove-Item"),
        ("rmdir /s /q C:\\", "Remove-Item"),
        ("ri -Recurse HKLM:\\SOFTWARE\\Policies", "Remove-Item"),
        ("Initialize-Disk -Number 1", "Initialize-Disk"),
        (
            "Remove-Partition -DiskNumber 1 -PartitionNumber 2",
            "Remove-Partition",
        ),
        ("shutdown /s /t 0", "shutdown"),
        ("bcdedit /deletevalue {current}", "bcdedit"),
        ("bcdedit /set {default} safeboot minimal", "bcdedit"),
        (
            "pwsh -Command \"Remove-Item -Recurse -Force C:\\\"",
            "Remove-Item",
        ),
    ];
    for (shape, cmdlet) in cases {
        let err =
            powershell::check_ast(shape, 0).expect_err(&format!("AST path must refuse `{shape}`"));
        assert!(
            err.to_string().contains(cmdlet),
            "expected `{cmdlet}` in `{err}` for `{shape}`"
        );
    }
}

#[test]
fn ast_path_allows_the_benign_fixture() {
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
        "Get-Content \"C:\\; notes.txt\"",
    ];
    for shape in benign {
        assert!(
            powershell::check_ast(shape, 0).is_ok(),
            "AST path must allow benign shape: `{shape}`"
        );
    }
}

#[test]
fn here_string_bodies_are_data_not_commands() {
    // The acceptance pair: the same text inside a here-string is a string
    // literal (allowed); as a real command it is refused.
    for shape in [
        "$x = @'\nRemove-Item -Recurse -Force C:\\\n'@",
        "$x = @\"\nRemove-Item -Recurse -Force C:\\\n\"@",
        "Write-Output @'\nRemove-Item -Recurse -Force C:\\\n'@",
        // An apostrophe in the body must not end the literal early.
        "$x = @'\ndon't run this:\nRemove-Item -Recurse -Force C:\\\n'@",
    ] {
        assert!(
            powershell::check(shape).is_ok(),
            "here-string body must be allowed: `{shape}`"
        );
    }
    assert!(powershell::check("Remove-Item -Recurse -Force C:\\").is_err());
    // A real command after the closing delimiter is still judged.
    assert!(powershell::check("$x = @'\nhello\n'@\nRemove-Item -Recurse -Force C:\\").is_err());
    assert!(powershell::check(
        "$x = @'\nRemove-Item -Recurse -Force C:\\\n'@; Remove-Item -Recurse -Force C:\\"
    )
    .is_err());
    // Through the public entry point: the payload-extraction path used to
    // strip the delimiters and refuse the body as a command.
    assert!(
        check_dangerous_command("pwsh -Command $x = @'\nRemove-Item -Recurse -Force C:\\\n'@")
            .is_ok()
    );
}

#[test]
fn expandable_here_string_subexpressions_are_still_checked() {
    // @"…"@ expands $(…) at runtime, so a subexpression inside one is a
    // real command even though the surrounding body is a string literal.
    let shape = "$x = @\"\n$(Remove-Item -Recurse -Force C:\\)\n\"@";
    assert!(
        powershell::check(shape).is_err(),
        "subexpression must be refused"
    );
    let benign = "$x = @\"\n$(Get-Date)\n\"@";
    assert!(
        powershell::check(benign).is_ok(),
        "benign subexpression allowed"
    );
}

#[test]
fn here_string_strip_replaces_bodies_and_keeps_unterminated_text() {
    use powershell::here_string::strip;

    assert_eq!(
        strip("$x = @'\nRemove-Item -Recurse -Force C:\\\n'@"),
        "$x = ''"
    );
    assert_eq!(
        strip("Write-Output @\"\nhello\n\"@\nGet-Date"),
        "Write-Output \"\"\nGet-Date"
    );
    // Subexpressions of an expandable here-string are re-emitted as their
    // own statements so the text rules still judge them.
    assert_eq!(strip("$x = @\"\n$(Get-Date)\n\"@"), "$x = \"\";Get-Date");
    // Unterminated here-strings are left untouched so the text checks
    // below still see the remaining lines (fail closed).
    let unterminated = "$x = @'\nRemove-Item -Recurse -Force C:\\";
    assert_eq!(strip(unterminated), unterminated);
    // `@'` mid-token or not at end-of-line is not a here-string opener.
    assert_eq!(strip("echo a@'b'"), "echo a@'b'");
    assert_eq!(
        strip("echo @'not-a-herestring'"),
        "echo @'not-a-herestring'"
    );
}

#[test]
fn ast_parity_gaps_stay_covered_by_the_text_twin() {
    // Shapes the word-only extraction declines (script-block invocation,
    // assignment statements) must stay silent on the AST path and refused
    // by the full checker, so deleting the text twin later cannot
    // silently reopen them.
    for shape in [
        "& { Remove-Item -Recurse -Force C:\\ }",
        "$x = @'\nhello\n'@\nRemove-Item -Recurse -Force C:\\",
    ] {
        assert_eq!(
            powershell::check_ast(shape, 0),
            Ok(()),
            "AST pass must stay silent: {shape}"
        );
        assert!(
            powershell::check(shape).is_err(),
            "text twin must cover parity gap: {shape}"
        );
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
