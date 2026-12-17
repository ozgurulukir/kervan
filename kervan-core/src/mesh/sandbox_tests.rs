//! #1197 / #669: hermetic mesh sandbox base-resolution regressions.

/// Regression (#669, PR #703): with no state root the resolution must not
/// degrade to `<cwd>/mesh/worktrees`, and the directory helper must refuse
/// the empty sentinel instead of `create_dir_all`-ing it.
#[test]
fn no_state_root_yields_the_empty_sentinel_and_ensure_refuses_it() {
    let empty = super::resolve_remote_worktree_base_in(None, std::path::Path::new(""));
    assert_eq!(empty, std::path::PathBuf::new());
    assert!(super::ensure_sandbox_dir(&empty).is_err());
}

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
    // A POSIX literal is not absolute on Windows; derive the fixture from an
    // absolute temp path so the override rule is exercised on every host.
    let custom = temp.path().join("custom-sandboxes");
    let custom = custom.to_str().expect("absolute UTF-8 temp path");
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

/// #1197: a relative override must never become a cwd-relative sandbox
/// root; an absolute one and the default home still resolve as before.
#[test]
fn relative_override_falls_back_to_default_home() {
    let temp = TempDir::new().unwrap();
    let home = temp.path();
    let expected = home.join("mesh").join("worktrees");
    for relative in ["relative/path", "./worktrees", "../escape"] {
        assert_eq!(
            resolve_remote_worktree_base_in(Some(relative), home),
            expected,
            "relative override '{relative}' must be refused"
        );
    }
    let absolute = temp.path().join("custom-sandboxes");
    let absolute = absolute.to_str().expect("absolute UTF-8 temp path");
    let padded = format!("  {absolute}  ");
    assert_eq!(
        resolve_remote_worktree_base_in(Some(&padded), home),
        PathBuf::from(absolute)
    );
    // With no state root, even a refused relative override stays empty.
    assert_eq!(
        resolve_remote_worktree_base_in(Some("relative"), Path::new("")),
        PathBuf::new()
    );
}
