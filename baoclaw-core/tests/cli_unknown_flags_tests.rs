use std::process::Command;
use tempfile::TempDir;

fn isolated_command() -> (Command, TempDir, TempDir) {
    let temp_xdg = TempDir::new().unwrap();
    let temp_home = TempDir::new().unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_baoclaw-core"));
    cmd.env("XDG_RUNTIME_DIR", temp_xdg.path())
        .env("HOME", temp_home.path());
    (cmd, temp_xdg, temp_home)
}

#[test]
fn test_cli_version_flag_exits_zero() {
    let (mut cmd, _temp_xdg, _temp_home) = isolated_command();
    let output = cmd
        .arg("--version")
        .output()
        .expect("failed to execute binary");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("baoclaw-core"));
    assert!(stdout.contains(env!("CARGO_PKG_VERSION")));
}

#[test]
fn test_cli_short_version_flag_exits_zero() {
    let (mut cmd, _temp_xdg, _temp_home) = isolated_command();
    let output = cmd.arg("-V").output().expect("failed to execute binary");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("baoclaw-core"));
    assert!(stdout.contains(env!("CARGO_PKG_VERSION")));
}

#[test]
fn test_cli_help_flag_exits_zero() {
    let (mut cmd, _temp_xdg, _temp_home) = isolated_command();
    let output = cmd
        .arg("--help")
        .output()
        .expect("failed to execute binary");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("USAGE:"));
    assert!(stdout.contains("baoclaw-core [OPTIONS] [SUBCOMMAND]"));
}

#[test]
fn test_cli_help_short_circuits_unknown_args() {
    let (mut cmd, _temp_xdg, _temp_home) = isolated_command();
    let output = cmd
        .arg("--help")
        .arg("--recon-flag")
        .output()
        .expect("failed to execute binary");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("USAGE:"));
}

#[test]
fn test_cli_sandbox_auto_accepted_and_unknown_mode_rejected() {
    let (mut cmd, _temp_xdg, _temp_home) = isolated_command();
    let output = cmd
        .arg("--sandbox")
        .arg("auto")
        .arg("--version")
        .output()
        .expect("failed to execute binary");
    assert!(output.status.success());

    let (mut cmd, _temp_xdg2, _temp_home2) = isolated_command();
    let output = cmd
        .arg("--sandbox")
        .arg("bogus")
        .output()
        .expect("failed to execute binary");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Unknown sandbox mode 'bogus'. Use bwrap, docker, none, or auto."),
        "stderr was: {}",
        stderr
    );
}

#[test]
fn test_cli_unknown_flag_fails_with_usage_error_and_no_side_effects() {
    let (mut cmd, temp_xdg, _temp_home) = isolated_command();
    let output = cmd
        .arg("--recon-flag")
        .output()
        .expect("failed to execute binary");

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("error: unrecognized argument '--recon-flag'"),
        "stderr was: {}",
        stderr
    );

    // Verify zero sockets or daemon files created
    let xdg_entries: Vec<_> = std::fs::read_dir(temp_xdg.path())
        .unwrap()
        .map(|r| r.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert!(
        xdg_entries.is_empty(),
        "XDG_RUNTIME_DIR should be empty, but found: {:?}",
        xdg_entries
    );
}

#[test]
fn test_cli_unknown_subcommand_fails_with_error() {
    let (mut cmd, _temp_xdg, _temp_home) = isolated_command();
    let output = cmd
        .arg("unknown-cmd")
        .output()
        .expect("failed to execute binary");

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("error: unrecognized argument 'unknown-cmd'"),
        "stderr was: {}",
        stderr
    );
}
