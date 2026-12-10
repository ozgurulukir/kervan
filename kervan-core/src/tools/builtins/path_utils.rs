use std::path::{Path, PathBuf};

/// `BoundaryAccess` lives in `trait_def` (the `Tool::boundary_target`
/// contract returns it); re-exported here so existing import paths in
/// the builtins keep working (#963).
pub use crate::tools::trait_def::BoundaryAccess;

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

/// The lexically-resolved target an out-of-cwd invocation would need a
/// boundary grant for, or `None` when `path` is already inside `cwd`
/// (or empty). Shared core of every tool's `boundary_target` (#963):
/// "the validator would fail" is exactly the prompt condition, checked
/// against `cwd` alone — live grants are filtered by the executor.
/// The target is lexical; the tool re-runs full validation (including
/// symlink canonicalization) after approval.
pub fn out_of_cwd_target(path: &str, cwd: &Path, access: BoundaryAccess) -> Option<PathBuf> {
    let path = path.trim();
    if path.is_empty() {
        return None;
    }
    match resolve_and_validate_path(path, cwd, &[], access) {
        Ok(_) => None,
        Err(_) => Some(normalize_path(&cwd.join(path))),
    }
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
#[path = "path_utils_tests.rs"]
mod tests;

#[cfg(all(test, unix))]
#[path = "path_utils_pointer_tests.rs"]
mod pointer_containment_probes;
