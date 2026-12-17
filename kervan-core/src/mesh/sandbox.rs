//! Mesh worker sandbox base resolution and directory lifecycle (Issue #96).
//!
//! Resolves the remote worker worktree execution base from configuration
//! or falls back to `<kervan_home>/mesh/worktrees` with 0700 permissions.
//! Never resolves from the current working directory.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Resolves the canonical remote worker worktree sandbox directory.
///
/// Priority:
/// 1. Explicit override in `configured` (`mesh.remote_worktree_base`)
/// 2. `<kervan_home>/mesh/worktrees` (from global user home, never cwd)
pub fn resolve_remote_worktree_base(configured: Option<&str>) -> PathBuf {
    let kervan_home = crate::brand::home_opt().unwrap_or_default();
    resolve_remote_worktree_base_in(configured, &kervan_home)
}

/// Hermetic variant of [`resolve_remote_worktree_base`] with an explicit base home directory.
///
/// The override is honored ONLY when absolute, mirroring `state.rs`: a
/// relative sandbox root would silently re-anchor worktree containment to
/// the daemon's launch directory (issue #94 bug class, #1197). Relative
/// values are refused with a loud warning and the default home is used.
pub fn resolve_remote_worktree_base_in(configured: Option<&str>, home_dir: &Path) -> PathBuf {
    if let Some(custom) = configured {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            let candidate = PathBuf::from(trimmed);
            if candidate.is_absolute() {
                return candidate;
            }
            crate::log_lifecycle!(
                warn,
                "[mesh-sandbox] Warning: mesh.remote_worktree_base '{}' is relative — refusing cwd-relative containment root (issue #94 bug class, #1197); falling back to default home {}",
                trimmed,
                home_dir.display()
            );
        }
    }
    // Never join onto the empty sentinel (#669): that would create
    // `./mesh/worktrees` under the daemon's launch directory.
    if home_dir.as_os_str().is_empty() {
        return PathBuf::new();
    }
    home_dir.join("mesh").join("worktrees")
}

/// Ensures the sandbox directory exists with 0700 permissions (lazy creation on first use).
pub fn ensure_sandbox_dir(dir: &Path) -> Result<(), io::Error> {
    if dir.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no state root (KERVAN_HOME / HOME) for the mesh worktree sandbox",
        ));
    }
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
#[path = "sandbox_tests.rs"]
mod tests;
