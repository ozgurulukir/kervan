use std::process::Command;
use tempfile::TempDir;

#[test]
fn test_cli_version_flag_exits_zero() {
    let output = Command::new(env!("CARGO_BIN_EXE_baoclaw-core"))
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
    let output = Command::new(env!("CARGO_BIN_EXE_baoclaw-core"))
        .arg("-V")
        .output()
        .expect("failed to execute binary");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("baoclaw-core"));
    assert!(stdout.contains(env!("CARGO_PKG_VERSION")));
}

#[test]
fn test_cli_help_flag_exits_zero() {
    let output = Command::new(env!("CARGO_BIN_EXE_baoclaw-core"))
        .arg("--help")
        .output()
        .expect("failed to execute binary");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("USAGE:"));
    assert!(stdout.contains("baoclaw-core [OPTIONS] [SUBCOMMAND]"));
}

#[test]
fn test_cli_unknown_flag_fails_with_usage_error_and_no_side_effects() {
    let temp_xdg = TempDir::new().unwrap();
    let temp_home = TempDir::new().unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_baoclaw-core"))
        .arg("--recon-flag")
        .env("XDG_RUNTIME_DIR", temp_xdg.path())
        .env("HOME", temp_home.path())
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
    let output = Command::new(env!("CARGO_BIN_EXE_baoclaw-core"))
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
