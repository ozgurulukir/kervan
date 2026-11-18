use std::path::{Path, PathBuf};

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
            "Path '{}' is outside the allowed working directories",
            path
        ));
    }

    if contains_symlink_escape(&normalized, cwd, additional_dirs) {
        return Err(format!(
            "Path '{}' resolves through a symlink outside the allowed working directories",
            path
        ));
    }

    Ok(normalized)
}

/// Fail-closed symlink containment.
///
/// Walks the path component-by-component from the boundary root it lives
/// under, refusing the operation if any existing component is a symlink.
/// A not-yet-existing nested tail is allowed — only the deepest existing
/// prefix is canonicalized and boundary-checked. Any lookup or
/// canonicalization failure that cannot be proven safe denies the
/// operation instead of allowing it (symlinked ancestors must never
/// resolve outside the workspace).
fn contains_symlink_escape(path: &Path, cwd: &Path, additional_dirs: &[PathBuf]) -> bool {
    let roots = std::iter::once(cwd).chain(additional_dirs.iter().map(PathBuf::as_path));
    let root = match roots
        .map(normalize_path)
        .find(|root| path.starts_with(root))
    {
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

    let mut current = root.clone();
    let mut deepest_existing = root.clone();
    for component in rel.components() {
        current.push(component);
        match std::fs::symlink_metadata(&current) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return true;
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

fn is_within_canonical_boundaries(path: &Path, cwd: &Path, additional_dirs: &[PathBuf]) -> bool {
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
                // Only pop if we have a normal component to pop
                if !components.is_empty() {
                    components.pop();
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
