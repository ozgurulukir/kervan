//! Mesh worker sandbox base resolution and directory lifecycle (Issue #96).
//!
//! Resolves the remote worker worktree execution base from configuration
//! or falls back to `<baoclaw_home>/mesh/worktrees` with 0700 permissions.
//! Never resolves from the current working directory.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Resolves the canonical remote worker worktree sandbox directory.
///
/// Priority:
/// 1. Explicit override in `configured` (`mesh.remote_worktree_base`)
/// 2. `<baoclaw_home>/mesh/worktrees` (from global user home, never cwd)
pub fn resolve_remote_worktree_base(configured: Option<&str>) -> PathBuf {
    let baoclaw_home = crate::engine::session_persistence::default_baoclaw_home_dir();
    resolve_remote_worktree_base_in(configured, &baoclaw_home)
}

/// Hermetic variant of [`resolve_remote_worktree_base`] with an explicit base home directory.
pub fn resolve_remote_worktree_base_in(configured: Option<&str>, home_dir: &Path) -> PathBuf {
    if let Some(custom) = configured {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    home_dir.join("mesh").join("worktrees")
}

/// Ensures the sandbox directory exists with 0700 permissions (lazy creation on first use).
pub fn ensure_sandbox_dir(dir: &Path) -> Result<(), io::Error> {
    if dir.exists() {
        return Ok(());
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        builder.mode(0o700);
        builder.create(dir)
    }

    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_resolve_remote_worktree_base_default() {
        let temp = TempDir::new().unwrap();
        let home = temp.path();
        let resolved = resolve_remote_worktree_base_in(None, home);
        assert_eq!(resolved, home.join("mesh").join("worktrees"));
    }

    #[test]
    fn test_resolve_remote_worktree_base_override() {
        let temp = TempDir::new().unwrap();
        let home = temp.path();
        let custom = "/opt/baoclaw-sandboxes";
        let resolved = resolve_remote_worktree_base_in(Some(custom), home);
        assert_eq!(resolved, PathBuf::from(custom));
    }

    #[test]
    fn test_ensure_sandbox_dir_lazy_0700() {
        let temp = TempDir::new().unwrap();
        let sandbox_dir = temp.path().join("mesh").join("worktrees");
        assert!(!sandbox_dir.exists());

        ensure_sandbox_dir(&sandbox_dir).expect("ensure_sandbox_dir should create dir");
        assert!(sandbox_dir.exists());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let metadata = fs::metadata(&sandbox_dir).expect("metadata");
            let mode = metadata.permissions().mode() & 0o777;
            assert_eq!(
                mode, 0o700,
                "Sandbox dir permissions must be 0700, got {:o}",
                mode
            );
        }

        // Second call is idempotent
        ensure_sandbox_dir(&sandbox_dir).expect("idempotent call");
    }
}
