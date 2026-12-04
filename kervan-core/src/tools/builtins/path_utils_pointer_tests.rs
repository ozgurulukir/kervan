//! Unit tests moved out to keep the production module inside the length budget.

use super::*;
use std::os::unix::fs::symlink;
use tempfile::tempdir;

fn setup() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let tmp = tempdir().unwrap();
    let root = tmp.path().join("root");
    let other = tmp.path().join("other");
    std::fs::create_dir_all(root.join("docs")).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(root.join("docs/a.v1.md"), "v1").unwrap();
    std::fs::write(other.join("real.md"), "other").unwrap();
    std::fs::write(tmp.path().join("outside.md"), "outside").unwrap();
    (tmp, root, other)
}

#[test]
fn absolute_in_boundary_target_is_accepted() {
    let (_t, root, _o) = setup();
    symlink(root.join("docs/a.v1.md"), root.join("docs/a.md")).unwrap();
    assert!(resolve_and_validate_pointer("docs/a.md", &root, &[]).is_ok());
}

#[test]
fn absolute_out_of_boundary_target_is_refused() {
    let (_t, root, _o) = setup();
    symlink("/etc/passwd", root.join("docs/a.md")).unwrap();
    assert!(resolve_and_validate_pointer("docs/a.md", &root, &[]).is_err());
}

#[test]
fn proc_self_root_target_is_refused() {
    let (_t, root, _o) = setup();
    symlink("/proc/self/root/etc/passwd", root.join("docs/a.md")).unwrap();
    assert!(resolve_and_validate_pointer("docs/a.md", &root, &[]).is_err());
}

#[test]
fn sibling_escape_target_is_refused() {
    let (tmp, root, _o) = setup();
    let rel = tmp.path().join("outside.md");
    symlink(&rel, root.join("docs/a.md")).unwrap();
    assert!(resolve_and_validate_pointer("docs/a.md", &root, &[]).is_err());
}

#[test]
fn target_inside_additional_dirs_is_accepted() {
    let (_t, root, other) = setup();
    symlink(other.join("real.md"), root.join("docs/a.md")).unwrap();
    assert!(resolve_and_validate_pointer("docs/a.md", &root, std::slice::from_ref(&other)).is_ok());
}

#[test]
fn target_in_a_dir_not_declared_as_boundary_is_refused() {
    let (_t, root, other) = setup();
    symlink(other.join("real.md"), root.join("docs/a.md")).unwrap();
    assert!(resolve_and_validate_pointer("docs/a.md", &root, &[]).is_err());
}

#[test]
fn a_boundary_root_that_is_itself_a_symlink_works() {
    let (tmp, real_root, _o) = setup();
    let link_root = tmp.path().join("linked-root");
    symlink(&real_root, &link_root).unwrap();
    // Pointer created inside the real tree, addressed through the linked root.
    symlink("a.v1.md", real_root.join("docs/a.md")).unwrap();
    assert!(resolve_and_validate_pointer("docs/a.md", &link_root, &[]).is_ok());
    // ...and an escape through that same linked root is still refused.
    symlink(tmp.path().join("outside.md"), real_root.join("docs/b.md")).unwrap();
    assert!(resolve_and_validate_pointer("docs/b.md", &link_root, &[]).is_err());
}

#[test]
fn strict_entry_point_still_refuses_a_final_symlink() {
    let (_t, root, _o) = setup();
    symlink("a.v1.md", root.join("docs/a.md")).unwrap();
    assert!(resolve_and_validate_path("docs/a.md", &root, &[], BoundaryAccess::Read).is_err());
}

#[test]
fn directory_link_is_refused() {
    let (_t, root, _o) = setup();
    std::fs::create_dir_all(root.join("docs/sub")).unwrap();
    symlink("sub", root.join("docs/a.md")).unwrap();
    assert!(resolve_and_validate_pointer("docs/a.md", &root, &[]).is_err());
}

#[test]
fn the_pointer_path_is_returned_not_its_target() {
    // The check reads the link; a later swap cannot redirect the write,
    // because deliverables writes the *versioned* path and only replaces
    // the pointer link. Prove the validator itself returns the path (not
    // the resolved target), so callers never act on the link target.
    let (_t, root, _o) = setup();
    symlink("a.v1.md", root.join("docs/a.md")).unwrap();
    let resolved = resolve_and_validate_pointer("docs/a.md", &root, &[]).unwrap();
    assert_eq!(resolved, root.join("docs/a.md"));
}

#[test]
fn normalize_path_preserves_leading_parent_dir() {
    assert_eq!(normalize_path(Path::new("../foo")), PathBuf::from("../foo"));
    assert_eq!(
        normalize_path(Path::new("../../foo/bar")),
        PathBuf::from("../../foo/bar")
    );
    assert_eq!(normalize_path(Path::new("a/../b")), PathBuf::from("b"));
    assert_eq!(normalize_path(Path::new("/../foo")), PathBuf::from("/foo"));
}
