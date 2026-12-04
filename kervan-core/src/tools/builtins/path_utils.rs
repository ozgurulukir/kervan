use std::path::{Path, PathBuf};

/// Which permission knob widens the boundary for this operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoundaryAccess {
    Read,
    Write,
}

impl BoundaryAccess {
    fn config_key(self) -> &'static str {
        match self {
            Self::Read => "permissions.additional_search_dirs",
            Self::Write => "permissions.additional_write_dirs",
        }
    }

    fn remedy(self) -> String {
        format!(
            "To allow it, add a directory to {} or approve it in an interactive              permission prompt; a whole-tool allow rule does not widen the boundary.",
            self.config_key()
        )
    }
}

/// Resolve and validate a file path, preventing path traversal attacks.
/// Returns the normalized path.
///
/// - Both absolute and relative paths must stay within the allowed
///   working directory boundaries (cwd + additional_dirs) to prevent `..` escapes
///   and unauthorized filesystem traversal.
pub fn resolve_and_validate_path(
    path: &str,
    cwd: &Path,
    additional_dirs: &[PathBuf],
    access: BoundaryAccess,
) -> Result<PathBuf, String> {
    if path.is_empty() {
        return Err("Path cannot be empty".to_string());
    }

    let raw = Path::new(path);

    let normalized = if raw.is_absolute() {
        normalize_path(raw)
    } else {
        normalize_path(&cwd.join(raw))
    };

    if !is_within_boundaries(&normalized, cwd, additional_dirs) {
        return Err(format!(
            "Path '{}' is outside the allowed working directories. {}",
            path,
            access.remedy()
        ));
    }

    if symlink_escape(&normalized, cwd, additional_dirs, Follow::Never) {
        return Err(format!(
            "Path '{}' resolves through a symlink outside the allowed working directories. {}",
            path,
            access.remedy()
        ));
    }

    Ok(normalized)
}

/// Resolve and validate an artifact *pointer* path.
///
/// A pointer is the one file this workspace deliberately keeps as a symlink:
/// the catalog writes `<name>.<ext>` as a link onto the immutable
/// `<name>.v<n>.<ext>` it just recorded, so "the deliverable" always resolves to
/// its latest revision. [`resolve_and_validate_path`] refuses a symlink at any
/// component, which is the right rule for tool-driven writes but made the
/// *second* revision of every deliverable fail — the code rejects the very link
/// it created a moment earlier.
///
/// So the final component is resolved instead of refused: the link's target must
/// itself be a real file inside the same boundaries, and a link that points at
/// another link is refused outright (no chains, no depth to reason about).
/// Ancestors keep the strict rule — a symlinked directory above the pointer is
/// still an escape.
pub fn resolve_and_validate_pointer(
    path: &str,
    cwd: &Path,
    additional_dirs: &[PathBuf],
) -> Result<PathBuf, String> {
    resolve_and_validate_pointer_with(path, cwd, additional_dirs, BoundaryAccess::Write)
}

fn resolve_and_validate_pointer_with(
    path: &str,
    cwd: &Path,
    additional_dirs: &[PathBuf],
    access: BoundaryAccess,
) -> Result<PathBuf, String> {
    if path.is_empty() {
        return Err("Path cannot be empty".to_string());
    }

    let raw = Path::new(path);

    let normalized = if raw.is_absolute() {
        normalize_path(raw)
    } else {
        normalize_path(&cwd.join(raw))
    };

    if !is_within_boundaries(&normalized, cwd, additional_dirs) {
        return Err(format!(
            "Path '{}' is outside the allowed working directories. {}",
            path,
            access.remedy()
        ));
    }

    if symlink_escape(&normalized, cwd, additional_dirs, Follow::FinalOnly) {
        return Err(format!(
            "Path '{}' resolves through a symlink outside the allowed working directories. {}",
            path,
            access.remedy()
        ));
    }

    // A pointer is an indirection onto a *file*. A link onto a directory would
    // pass the boundary walk (the target is real and inside) while making the
    // caller's later `remove_file`/`symlink` semantics undefined, so refuse it
    // rather than leave the caller to discover the shape. A link onto a
    // not-yet-written target stays allowed: that is revision 1, where the
    // pointer is about to be created.
    match std::fs::metadata(&normalized) {
        Ok(meta) if !meta.is_file() => {
            return Err(format!(
                "Path '{}' is a link that does not resolve to a regular file",
                path
            ));
        }
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => {
            return Err(format!("Path '{}' could not be inspected", path));
        }
    }

    Ok(normalized)
}

/// How a symlink on the path is treated.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Follow {
    /// Refuse a symlink at any component. The default, applied to every
    /// tool-driven write.
    Never,
    /// Refuse symlinked ancestors; resolve a symlinked *final* component by one
    /// hop and hold its target to [`Follow::Never`]. Used for artifact pointers,
    /// which are links this workspace creates on purpose.
    FinalOnly,
}

/// Fail-closed symlink containment.
///
/// Walks the path component-by-component from the boundary root it lives
/// under, refusing the operation if any existing component is a symlink —
/// except the final one under [`Follow::FinalOnly`], which is resolved one hop
/// and validated as an ordinary path. A not-yet-existing nested tail is allowed
/// — only the deepest existing prefix is canonicalized and boundary-checked.
/// Any lookup or canonicalization failure that cannot be proven safe denies the
/// operation instead of allowing it (symlinked ancestors must never resolve
/// outside the workspace).
fn symlink_escape(path: &Path, cwd: &Path, additional_dirs: &[PathBuf], follow: Follow) -> bool {
    let root = match boundary_root(path, cwd, additional_dirs) {
        Some(root) => root,
        // The caller has already boundary-checked the lexical path, so this
        // is unreachable in practice; treat it as an escape anyway.
        None => return true,
    };

    let rel = match path.strip_prefix(&root) {
        Ok(rel) if !rel.as_os_str().is_empty() => rel,
        // The path is the boundary root itself: nothing to walk through.
        _ => return false,
    };

    let component_count = rel.components().count();
    let mut current = root.clone();
    let mut deepest_existing = root.clone();
    for (index, component) in rel.components().enumerate() {
        current.push(component);
        let is_final = index + 1 == component_count;
        match std::fs::symlink_metadata(&current) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    if follow == Follow::Never || !is_final {
                        return true;
                    }
                    // One hop only: the target is re-validated with the strict
                    // rule, so a link to a link is refused rather than chased.
                    let Ok(target) = std::fs::read_link(&current) else {
                        return true;
                    };
                    let Some(parent) = current.parent() else {
                        return true;
                    };
                    let absolute = if target.is_absolute() {
                        target
                    } else {
                        parent.join(target)
                    };
                    let resolved = normalize_path(&absolute);
                    if !is_within_boundaries(&resolved, cwd, additional_dirs) {
                        return true;
                    }
                    return symlink_escape(&resolved, cwd, additional_dirs, Follow::Never);
                }
                deepest_existing = current.clone();
            }
            // The tail does not exist yet — validate the existing prefix only.
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
            // Anything else (permission loops, I/O errors) cannot be proven
            // safe: fail closed.
            Err(_) => return true,
        }
    }

    match deepest_existing.canonicalize() {
        Ok(resolved) => !is_within_canonical_boundaries(&resolved, cwd, additional_dirs),
        // Canonicalization of the existing prefix failed: fail closed.
        Err(_) => true,
    }
}

/// The deepest boundary root `path` lives under, normalized.
fn boundary_root(path: &Path, cwd: &Path, additional_dirs: &[PathBuf]) -> Option<PathBuf> {
    std::iter::once(cwd)
        .chain(additional_dirs.iter().map(PathBuf::as_path))
        .map(normalize_path)
        .filter(|root| path.starts_with(root))
        .max_by_key(|root| root.components().count())
}

pub(crate) fn is_within_canonical_boundaries(
    path: &Path,
    cwd: &Path,
    additional_dirs: &[PathBuf],
) -> bool {
    let roots = std::iter::once(cwd).chain(additional_dirs.iter().map(PathBuf::as_path));
    roots
        .filter_map(|root| root.canonicalize().ok())
        .any(|root| path.starts_with(root))
}

/// Normalize a path by resolving `.` and `..` components lexically.
pub fn normalize_path(path: &Path) -> PathBuf {
    let mut components = Vec::new();
    for component in path.components() {
        match component {
            std::path::Component::ParentDir => {
                // Pop a preceding normal component; preserve leading `..` on relative paths.
                if matches!(components.last(), Some(std::path::Component::Normal(_))) {
                    components.pop();
                } else if components.is_empty()
                    || components.last() == Some(&std::path::Component::ParentDir)
                {
                    components.push(std::path::Component::ParentDir);
                }
            }
            std::path::Component::CurDir => {
                // Skip `.`
            }
            other => {
                components.push(other);
            }
        }
    }
    components.iter().collect()
}

/// Check if a resolved path is within the allowed working directories.
fn is_within_boundaries(path: &Path, cwd: &Path, additional_dirs: &[PathBuf]) -> bool {
    let normalized_cwd = normalize_path(cwd);
    if path.starts_with(&normalized_cwd) {
        return true;
    }
    for dir in additional_dirs {
        let normalized_dir = normalize_path(dir);
        if path.starts_with(&normalized_dir) {
            return true;
        }
    }
    false
}

#[cfg(all(test, unix))]
mod tests {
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
            resolve_and_validate_path("docs/report.v1.md", &root, &[], BoundaryAccess::Write)
                .unwrap(),
            resolve_and_validate_pointer("docs/report.v1.md", &root, &[]).unwrap(),
        ] {
            assert_eq!(resolved, root.join("docs/report.v1.md"));
        }
    }

    #[test]
    fn tool_writes_still_refuse_a_symlinked_final_component() {
        let (_tmp, root) = fixture();
        symlink("report.v1.md", root.join("docs/report.md")).unwrap();
        let error = resolve_and_validate_path("docs/report.md", &root, &[], BoundaryAccess::Write)
            .unwrap_err();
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
}

#[cfg(all(test, unix))]
mod pointer_containment_probes {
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
        assert!(
            resolve_and_validate_pointer("docs/a.md", &root, std::slice::from_ref(&other)).is_ok()
        );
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
}
