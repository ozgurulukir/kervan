//! Fail-closed symlink containment for path validation.
//!
//! Extracted from `path_utils` (#1010) so the grant-rewrite admission
//! there does not push that module past the file-length cap.

use super::path_utils::{boundary_root, is_within_boundaries, normalize_path};
use std::path::{Path, PathBuf};

/// How a symlink on the path is treated.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Follow {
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
pub(crate) fn symlink_escape(
    path: &Path,
    cwd: &Path,
    additional_dirs: &[PathBuf],
    follow: Follow,
) -> bool {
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

/// Whether any existing component of `path` is a symlink. The walk
/// stops at the first nonexistent component (a not-yet-created tail
/// cannot contain links); any other lookup failure fails closed
/// (returns true). Used to prove a canonicalized path is fully
/// resolved before the #1010 grant-rewrite admits it: the bounded-hop
/// resolver in `canonicalize_existing_prefix` can return a truncated
/// chain that still contains a live link (more than 8 dangling hops,
/// or a loop), and admitting that spelling would open through the
/// remaining links — exactly what the rewrite exists to prevent.
pub(crate) fn has_symlink_component(path: &Path) -> bool {
    let mut current = PathBuf::new();
    for component in path.components() {
        current.push(component);
        match std::fs::symlink_metadata(&current) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return true;
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return false,
            Err(_) => return true,
        }
    }
    false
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
