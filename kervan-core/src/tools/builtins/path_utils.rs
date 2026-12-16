use crate::mesh::extraction::canonicalize_existing_prefix;
use std::path::{Path, PathBuf};

/// `BoundaryAccess` lives in `trait_def` (the `Tool::boundary_target`
/// contract returns it); re-exported here so existing import paths in
/// the builtins keep working (#963).
pub use crate::tools::trait_def::BoundaryAccess;

use super::path_symlink::{has_symlink_component, symlink_escape, Follow};

/// Re-exported so existing import paths (`path_utils::is_within_canonical_boundaries`)
/// keep working after the extraction (#1010).
pub(crate) use super::path_symlink::is_within_canonical_boundaries;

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
        // #1010: a grant recorded under the canonical target (the prompt
        // shows the true path through a symlink, per `out_of_cwd_target`)
        // must admit the invoked symlink spelling — by rewriting it to
        // the canonical path that was actually approved, never by
        // following the link at open time. Admission requires an explicit
        // grant in `additional_dirs` (never cwd alone, so an ungranted
        // in-boundary symlink still fails closed) and a canonical form
        // that differs from the lexical spelling and is fully resolved
        // (no live symlink component): a resolution failure falls back
        // to the lexical path, and the bounded-hop resolver can also
        // return a truncated chain (>8 dangling hops, or a loop) that
        // still contains a link — admitting either would nullify the
        // refusal or open through the remaining links.
        let canon = canonicalize_existing_prefix(&normalized);
        if canon != normalized
            && !has_symlink_component(&canon)
            && granted_covers(&canon, additional_dirs)
        {
            // #1181: a covering grant must not admit a canonical target
            // the built-in deny protects (credential files, `.git`/`.ssh`,
            // or the state-root instruction/config files): the grant was
            // recorded for the lexical spelling, the deny is unconditional.
            if access == BoundaryAccess::Write && is_protected_canonical(&canon) {
                return Err(format!(
                    "Path '{}' resolves through a symlink to a protected path. {}",
                    path,
                    access.remedy()
                ));
            }
            return Ok(canon);
        }
        return Err(format!(
            "Path '{}' resolves through a symlink outside the allowed working directories. {}",
            path,
            access.remedy()
        ));
    }

    Ok(normalized)
}

/// Whether a canonical write target is protected: a credential/`git`/`ssh`
/// location per `path_deny`, or a state-root instruction/config file under
/// the resolved state root (#1181).
fn is_protected_canonical(canon: &Path) -> bool {
    if crate::permissions::path_deny::is_protected_write_path(canon) {
        return true;
    }
    crate::brand::home_opt().is_some_and(|root| {
        crate::permissions::path_deny::is_protected_state_root_file(&canon.to_string_lossy(), &root)
    })
}

/// Whether an explicit grant in `additional_dirs` covers `canon` — the
/// same semantics as the executor's `dir_granted` (exact file grants and
/// directory grants both match by component prefix), checked against the
/// grant's lexical spelling and its canonical existing prefix so a
/// lexical grant (macOS `/etc`) and a canonical grant (`/private/etc`)
/// both match a canonical target.
fn granted_covers(canon: &Path, additional_dirs: &[PathBuf]) -> bool {
    additional_dirs.iter().any(|dir| {
        canon.starts_with(normalize_path(dir))
            || canon.starts_with(canonicalize_existing_prefix(dir))
    })
}

/// The target an out-of-cwd invocation needs a boundary grant for, or
/// `None` when `path` is inside `cwd` (or empty). Shared core of every
/// tool's `boundary_target` (#963); symlink escapes show their true path.
pub fn out_of_cwd_target(path: &str, cwd: &Path, access: BoundaryAccess) -> Option<PathBuf> {
    let path = path.trim();
    if path.is_empty() {
        return None;
    }
    match resolve_and_validate_path(path, cwd, &[], access) {
        Ok(_) => None,
        Err(_) => {
            let n = normalize_path(&cwd.join(path));
            // Lexical-inside refusal = symlink escape: canonicalize to the
            // true outside target (#1003). Plain outside paths stay lexical
            // so grants match the lexical re-check (macOS /private/etc,
            // Windows verbatim prefixes would never match).
            Some(if is_within_boundaries(&n, cwd, &[]) {
                canonicalize_existing_prefix(&n)
            } else {
                n
            })
        }
    }
}

/// Resolve and validate an artifact *pointer* path: the one file this
/// workspace deliberately keeps as a symlink (the catalog links
/// `<name>.<ext>` onto the immutable `<name>.v<n>.<ext>` just recorded).
/// [`resolve_and_validate_path`] refuses a symlink at any component — right
/// for tool writes, but it rejects the very link the catalog created, so the
/// *second* revision of every deliverable failed. Here the final component
/// is resolved instead of refused: its target must be a real file inside the
/// same boundaries, a link onto another link is refused outright (no
/// chains), and ancestors keep the strict rule (a symlinked directory above
/// the pointer is still an escape).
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

    // A pointer is an indirection onto a *file*: a link onto a directory
    // would pass the boundary walk while making the caller's later
    // `remove_file`/`symlink` semantics undefined, so refuse it. A link onto
    // a not-yet-written target stays allowed (revision 1).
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

/// The deepest boundary root `path` lives under, normalized.
pub(crate) fn boundary_root(
    path: &Path,
    cwd: &Path,
    additional_dirs: &[PathBuf],
) -> Option<PathBuf> {
    std::iter::once(cwd)
        .chain(additional_dirs.iter().map(PathBuf::as_path))
        .map(normalize_path)
        .filter(|root| path.starts_with(root))
        .max_by_key(|root| root.components().count())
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
pub(crate) fn is_within_boundaries(path: &Path, cwd: &Path, additional_dirs: &[PathBuf]) -> bool {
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
