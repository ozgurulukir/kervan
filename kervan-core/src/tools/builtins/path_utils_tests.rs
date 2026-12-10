//! Unit tests moved out to keep the production module inside the length budget.

use super::*;
use std::os::unix::fs::symlink;
use tempfile::tempdir;

/// A regular in-boundary file, plus an out-of-boundary sibling tree to point
/// at when testing escapes.
fn fixture() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempdir().unwrap();
    let root = tmp.path().join("root");
    std::fs::create_dir_all(root.join("docs")).unwrap();
    std::fs::write(root.join("docs/report.v1.md"), "v1").unwrap();
    std::fs::create_dir_all(tmp.path().join("outside")).unwrap();
    std::fs::write(tmp.path().join("outside/secret.md"), "secret").unwrap();
    (tmp, root)
}

#[test]
fn plain_path_is_accepted_by_both_entry_points() {
    let (_tmp, root) = fixture();
    for resolved in [
        resolve_and_validate_path("docs/report.v1.md", &root, &[], BoundaryAccess::Write).unwrap(),
        resolve_and_validate_pointer("docs/report.v1.md", &root, &[]).unwrap(),
    ] {
        assert_eq!(resolved, root.join("docs/report.v1.md"));
    }
}

#[test]
fn out_of_cwd_target_only_fires_outside_the_boundary() {
    let (tmp, root) = fixture();
    // Inside cwd (relative or absolute): no grant target.
    assert_eq!(
        out_of_cwd_target("docs/report.v1.md", &root, BoundaryAccess::Read),
        None
    );
    assert_eq!(
        out_of_cwd_target(
            &root.join("docs/report.v1.md").to_string_lossy(),
            &root,
            BoundaryAccess::Read
        ),
        None
    );
    // Outside cwd: lexical target a grant would cover.
    let outside = tmp.path().join("outside/secret.md");
    assert_eq!(
        out_of_cwd_target(&outside.to_string_lossy(), &root, BoundaryAccess::Read),
        Some(outside.clone())
    );
    // Relative escape resolves lexically against cwd.
    assert_eq!(
        out_of_cwd_target("../outside/secret.md", &root, BoundaryAccess::Write),
        Some(tmp.path().join("outside/secret.md"))
    );
    // Empty / whitespace-only: no target (the tool's own validation reports it).
    assert_eq!(out_of_cwd_target("  ", &root, BoundaryAccess::Read), None);
}

#[test]
fn tool_writes_still_refuse_a_symlinked_final_component() {
    let (_tmp, root) = fixture();
    symlink("report.v1.md", root.join("docs/report.md")).unwrap();
    let error =
        resolve_and_validate_path("docs/report.md", &root, &[], BoundaryAccess::Write).unwrap_err();
    assert!(error.contains("symlink"), "unexpected error: {error}");
}

#[test]
fn pointer_resolves_through_a_link_the_workspace_owns() {
    let (_tmp, root) = fixture();
    // Exactly the shape record_deliverable_async leaves behind.
    symlink("report.v1.md", root.join("docs/report.md")).unwrap();
    let resolved = resolve_and_validate_pointer("docs/report.md", &root, &[]).unwrap();
    assert_eq!(resolved, root.join("docs/report.md"));
}

#[test]
fn pointer_to_a_not_yet_written_file_is_accepted() {
    let (_tmp, root) = fixture();
    let resolved = resolve_and_validate_pointer("docs/report.md", &root, &[]).unwrap();
    assert_eq!(resolved, root.join("docs/report.md"));
}

#[test]
fn pointer_escaping_the_boundary_is_refused() {
    let (tmp, root) = fixture();
    let outside = tmp.path().join("outside/secret.md");
    symlink(&outside, root.join("docs/report.md")).unwrap();
    assert!(resolve_and_validate_pointer("docs/report.md", &root, &[]).is_err());

    let relative = root.join("docs/report2.md");
    symlink("../../outside/secret.md", &relative).unwrap();
    assert!(resolve_and_validate_pointer("docs/report2.md", &root, &[]).is_err());
}

#[test]
fn pointer_that_points_at_another_link_is_refused() {
    let (_tmp, root) = fixture();
    symlink("report.v1.md", root.join("docs/hop.md")).unwrap();
    symlink("hop.md", root.join("docs/report.md")).unwrap();
    assert!(resolve_and_validate_pointer("docs/report.md", &root, &[]).is_err());
}

#[test]
fn pointer_that_resolves_to_a_directory_is_refused() {
    let (_tmp, root) = fixture();
    std::fs::create_dir_all(root.join("docs/archive")).unwrap();
    symlink("archive", root.join("docs/latest")).unwrap();
    let error = resolve_and_validate_pointer("docs/latest", &root, &[]).unwrap_err();
    assert!(error.contains("regular file"), "unexpected error: {error}");
}

#[test]
fn pointer_under_a_symlinked_directory_is_refused() {
    let (tmp, root) = fixture();
    symlink(tmp.path().join("outside"), root.join("linked")).unwrap();
    assert!(resolve_and_validate_pointer("linked/secret.md", &root, &[]).is_err());
}

#[test]
fn normalize_path_preserves_root_dir_on_excess_parent_dirs() {
    assert_eq!(normalize_path(Path::new("/a/../../b")), PathBuf::from("/b"));
    assert_eq!(
        normalize_path(Path::new("/../../../etc/passwd")),
        PathBuf::from("/etc/passwd")
    );
    assert_eq!(normalize_path(Path::new("/..")), PathBuf::from("/"));
}

#[test]
fn boundary_root_selects_deepest_matching_root() {
    let cwd = Path::new("/workspace");
    let nested = PathBuf::from("/workspace/sub/deep");
    let path = Path::new("/workspace/sub/deep/file.rs");
    assert_eq!(
        boundary_root(path, cwd, std::slice::from_ref(&nested)),
        Some(nested)
    );
}
