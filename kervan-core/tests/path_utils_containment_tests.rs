//! Integration tests for workspace path containment (`path_utils`).
//!
//! Hermetic: every success-path test uses a real tempdir as the boundary
//! root, because the fail-closed walk (#441) refuses paths whose boundary
//! root cannot be canonicalized. Symlink regression tests are Unix-only,
//! following the repo's existing `#[cfg(unix)]` convention.

use kervan_core::tools::builtins::path_utils::{
    normalize_path, resolve_and_validate_path, BoundaryAccess,
};
use std::path::{Path, PathBuf};
use tempfile::TempDir;

// --- Lexical resolution and traversal rejection -------------------------

#[test]
fn test_resolve_simple_relative_path() {
    let dir = TempDir::new().unwrap();
    let result = resolve_and_validate_path("src/main.rs", dir.path(), &[], BoundaryAccess::Read);
    assert_eq!(result.unwrap(), dir.path().join("src/main.rs"));
}

#[test]
fn test_resolve_absolute_path_within_cwd() {
    let dir = TempDir::new().unwrap();
    let target = dir.path().join("src/main.rs");
    let result = resolve_and_validate_path(
        target.to_str().unwrap(),
        dir.path(),
        &[],
        BoundaryAccess::Read,
    );
    assert_eq!(result.unwrap(), target);
}

#[test]
fn test_reject_path_traversal_with_dotdot() {
    let cwd = Path::new("/home/user/project");
    let result = resolve_and_validate_path("../../etc/passwd", cwd, &[], BoundaryAccess::Read);
    assert!(result.is_err());
    assert!(result.unwrap_err().contains("outside the allowed"));
}

#[test]
fn test_reject_absolute_path_outside_cwd() {
    let cwd = Path::new("/home/user/project");
    let result = resolve_and_validate_path("/etc/passwd", cwd, &[], BoundaryAccess::Read);
    assert!(result.is_err());
    assert!(result
        .unwrap_err()
        .contains("outside the allowed working directories"));
}

#[test]
fn test_reject_empty_path() {
    let cwd = Path::new("/home/user/project");
    let result = resolve_and_validate_path("", cwd, &[], BoundaryAccess::Read);
    assert!(result.is_err());
    assert!(result.unwrap_err().contains("cannot be empty"));
}

#[test]
fn test_traversal_disguised_in_middle() {
    let cwd = Path::new("/home/user/project");
    // Goes up to /home/user then into /home/user/other — outside project
    let result = resolve_and_validate_path("../other/file.txt", cwd, &[], BoundaryAccess::Read);
    assert!(result.is_err());
}

#[test]
fn test_normalize_path() {
    assert_eq!(
        normalize_path(Path::new("/a/b/../c/./d")),
        PathBuf::from("/a/c/d")
    );
    assert_eq!(normalize_path(Path::new("/a/b/c")), PathBuf::from("/a/b/c"));
}

// --- Additional (granted) directories -----------------------------------

#[test]
fn test_allow_path_in_additional_dir() {
    let granted = TempDir::new().unwrap();
    let cwd = TempDir::new().unwrap();
    let additional = vec![granted.path().to_path_buf()];
    let result = resolve_and_validate_path(
        granted.path().join("data.txt").to_str().unwrap(),
        cwd.path(),
        &additional,
        BoundaryAccess::Read,
    );
    assert_eq!(result.unwrap(), granted.path().join("data.txt"));
}

#[test]
fn test_reject_absolute_path_outside_additional_dirs() {
    let cwd = Path::new("/home/user/project");
    let additional = vec![PathBuf::from("/opt/shared")];
    let result = resolve_and_validate_path(
        "/opt/other/data.txt",
        cwd,
        &additional,
        BoundaryAccess::Read,
    );
    assert!(result.is_err());
    assert!(result
        .unwrap_err()
        .contains("outside the allowed working directories"));
}

// --- Fail-closed containment (#441) --------------------------------------

/// A not-yet-existing nested path inside the workspace must still succeed:
/// only the deepest existing prefix is validated.
#[test]
fn test_new_nested_path_inside_workspace_succeeds() {
    let dir = TempDir::new().unwrap();
    let result = resolve_and_validate_path("a/b/c/new.txt", dir.path(), &[], BoundaryAccess::Read);
    assert_eq!(result.unwrap(), dir.path().join("a/b/c/new.txt"));
}

/// A boundary root that cannot be canonicalized must deny, not allow.
#[test]
fn test_nonexistent_boundary_root_fails_closed() {
    let cwd = Path::new("/nonexistent-kervan-fail-closed-probe");
    let result = resolve_and_validate_path("x.txt", cwd, &[], BoundaryAccess::Read);
    assert!(result.is_err());
}

/// Issue #441 finding 1: `assets -> /tmp/outside` inside the workspace,
/// writing through it must be rejected instead of failing open.
#[cfg(unix)]
#[test]
fn test_symlinked_ancestor_escapes_workspace_rejected() {
    let dir = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    std::os::unix::fs::symlink(outside.path(), dir.path().join("assets")).unwrap();

    let result =
        resolve_and_validate_path("assets/sub/file.txt", dir.path(), &[], BoundaryAccess::Read);
    assert!(result.is_err());
    assert!(result.unwrap_err().contains("resolves through a symlink"));
    assert!(
        !outside.path().join("sub").exists(),
        "nothing may be created outside the workspace"
    );
}

/// An existing symlinked ancestor (even one that stays inside) is refused
/// outright: component-walk refuses any symlink component.
#[cfg(unix)]
#[test]
fn test_existing_symlinked_ancestor_rejected() {
    let dir = TempDir::new().unwrap();
    let inside = dir.path().join("real");
    std::fs::create_dir_all(&inside).unwrap();
    std::os::unix::fs::symlink(&inside, dir.path().join("link")).unwrap();

    let result = resolve_and_validate_path("link/file.txt", dir.path(), &[], BoundaryAccess::Read);
    assert!(result.is_err());
}

/// A symlinked final component is refused before any byte lands.
#[cfg(unix)]
#[test]
fn test_symlinked_final_component_rejected() {
    let dir = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    let outside_file = outside.path().join("victim.txt");
    std::fs::write(&outside_file, "keep").unwrap();
    std::os::unix::fs::symlink(&outside_file, dir.path().join("link.txt")).unwrap();

    let result = resolve_and_validate_path("link.txt", dir.path(), &[], BoundaryAccess::Read);
    assert!(result.is_err());
    assert_eq!(
        std::fs::read_to_string(&outside_file).unwrap(),
        "keep",
        "the symlink target must stay untouched"
    );
}

/// A granted (additional) directory is a boundary too: symlinks inside it
/// must not let writes escape.
#[cfg(unix)]
#[test]
fn test_symlinked_ancestor_in_additional_dir_rejected() {
    let granted = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    let cwd = TempDir::new().unwrap();
    std::os::unix::fs::symlink(outside.path(), granted.path().join("assets")).unwrap();

    let result = resolve_and_validate_path(
        granted.path().join("assets/file.txt").to_str().unwrap(),
        cwd.path(),
        &[granted.path().to_path_buf()],
        BoundaryAccess::Read,
    );
    assert!(result.is_err());
    assert!(result.unwrap_err().contains("resolves through a symlink"));
}
