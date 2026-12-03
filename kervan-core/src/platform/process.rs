//! Cross-platform subprocess helpers.
//!
//! On Windows, a detached daemon (or Windows Service) has no console attached.
//! Spawning console child processes (`git`, `sh`, `rg`, MCP stdio servers, etc.)
//! without `CREATE_NO_WINDOW` causes Windows to allocate a visible console /
//! Windows Terminal window for every invocation.

use std::ffi::OsStr;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Creates a `std::process::Command` that suppresses creating a new console
/// window on Windows.
pub fn std_command(program: impl AsRef<OsStr>) -> std::process::Command {
    let mut cmd = std::process::Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Creates a `tokio::process::Command` that suppresses creating a new console
/// window on Windows.
pub fn tokio_command(program: impl AsRef<OsStr>) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(program);
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructs_std_and_tokio_commands() {
        let std_cmd = std_command("git");
        assert_eq!(std_cmd.get_program(), "git");

        let tokio_cmd = tokio_command("git");
        assert_eq!(tokio_cmd.as_std().get_program(), "git");
    }
}
