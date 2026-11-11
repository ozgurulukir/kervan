use std::process::Command;
use tempfile::TempDir;

fn isolated_command() -> (Command, TempDir, TempDir) {
    let temp_xdg = TempDir::new().unwrap();
    let temp_home = TempDir::new().unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_kervan-core"));
    cmd.env("XDG_RUNTIME_DIR", temp_xdg.path())
        .env("HOME", temp_home.path());
    (cmd, temp_xdg, temp_home)
}

#[test]
fn mesh_help_prints_the_subcommand_banner_without_touching_the_daemon() {
    let (mut cmd, _temp_xdg, _temp_home) = isolated_command();
    let output = cmd
        .args(["mesh", "help"])
        .output()
        .expect("failed to execute binary");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Kervan Distributed Fleet Mesh Management"));
    assert!(stdout.contains("USAGE:"));
    assert!(stdout.contains("kervan mesh <SUBCOMMAND> [OPTIONS]"));
    assert!(stdout.contains("SUBCOMMANDS:"));
    assert!(stdout.contains("help                         Show this help menu"));
}
