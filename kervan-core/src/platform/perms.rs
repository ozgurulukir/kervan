//! Restrictive file-mode helpers.
//!
//! Unix: `secure_dir` enforces `0700`, `secure_file` enforces `0600` — the
//! historical daemon behavior for socket directories, session storage and
//! long-term memory files. Best-effort at call sites that historically
//! ignored errors; `Err` is returned for call sites that propagated it.
//!
//! Windows: no-op until the ACL phase (Faz 2+); named-pipe access control
//! does not go through POSIX file modes.

use std::io;
use std::path::Path;

/// Ensure a directory is owner-only (`0700` on unix; no-op on Windows).
pub fn secure_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

/// Ensure a file is owner-only (`0600` on unix; no-op on Windows).
pub fn secure_file(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn secure_dir_and_file_apply_modes() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("d");
        let file = tmp.path().join("f");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&file, "x").unwrap();

        // Undo-then-fix to prove the call actually changes the mode.
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();

        secure_dir(&dir).unwrap();
        secure_file(&file).unwrap();

        assert_eq!(
            fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}
