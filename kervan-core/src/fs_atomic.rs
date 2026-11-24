//! Crash-safe, atomic filesystem operations for deliverables and pointers.
//!
//! Provides atomic file writes (via `atomic-write-file`) and atomic pointer swaps
//! using temporary symlinks and POSIX atomic renames to prevent window-of-absence (G5)
//! and partial-read anomalies (G6).

use std::path::{Path, PathBuf};

/// Validates that a path is safe from NUL bytes or illegal structures.
pub fn validate_path_safety(path: &Path) -> std::io::Result<()> {
    let path_str = path.to_str().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Cannot use non-UTF-8 path",
        )
    })?;

    if path_str.contains('\0') {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Path contains illegal NUL character",
        ));
    }

    Ok(())
}

/// Validates a path fragment that callers will join under a project root.
/// Absolute fragments would replace the join base and parent-directory
/// fragments would climb out of it, so both are rejected outright.
pub fn validate_in_tree_rel(rel: &Path) -> std::io::Result<()> {
    validate_path_safety(rel)?;
    if rel.is_absolute() || rel.has_root() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Path must be relative",
        ));
    }
    if rel
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Path cannot contain '..' components",
        ));
    }
    Ok(())
}

/// Atomically write bytes to disk via temporary file and atomic rename.
/// Guarantees that readers never observe empty or partially written files.
pub fn write_atomic(path: &Path, content: &[u8]) -> std::io::Result<()> {
    validate_path_safety(path)?;

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }

    let mut file = atomic_write_file::AtomicWriteFile::options().open(path)?;
    std::io::Write::write_all(&mut file, content)?;
    file.commit()?;

    // Durability: fsync the parent directory so the rename itself survives a
    // crash. On Windows there is no portable directory-fsync; the rename is
    // still atomic within the same volume, so this is a no-op there.
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            if let Ok(dir) = std::fs::File::open(parent) {
                let _ = dir.sync_all();
            }
        }
    }

    Ok(())
}

/// [`write_atomic`] with mode 0600 applied from the FIRST creation (unix):
/// `write_atomic` inherits the temp file's default mode, so a brand-new
/// file is briefly `0644 & ~umask` between the rename and any post-hoc
/// chmod — a crash in that window would leave a secret-bearing file
/// world-readable (adversarial review of #645; used by the sovereign
/// identity save).
pub fn write_atomic_private(path: &Path, content: &[u8]) -> std::io::Result<()> {
    validate_path_safety(path)?;

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = atomic_write_file::AtomicWriteFile::options()
            .mode(0o600)
            .open(path)?;
        std::io::Write::write_all(&mut file, content)?;
        file.commit()?;
    }

    #[cfg(not(unix))]
    {
        write_atomic(path, content)?;
    }

    Ok(())
}

/// Asynchronous wrapper around `write_atomic`.
pub async fn write_atomic_async(path: PathBuf, content: Vec<u8>) -> std::io::Result<()> {
    tokio::task::spawn_blocking(move || write_atomic(&path, &content))
        .await
        .map_err(|e| std::io::Error::other(e.to_string()))?
}

/// Atomically create or update a deliverable pointer pointing to `target`.
///
/// On Unix, creates a temporary relative symlink in `pointer`'s parent directory
/// and atomically renames it over `pointer`. This eliminates the window where
/// `pointer` does not exist.
///
/// If symlinks fail or are unsupported, falls back to an atomic file copy via `write_atomic`.
pub fn replace_symlink_atomic(target: &Path, pointer: &Path) -> std::io::Result<()> {
    validate_path_safety(target)?;
    validate_path_safety(pointer)?;

    let parent = pointer.parent().unwrap_or_else(|| Path::new("."));
    if !parent.as_os_str().is_empty() {
        std::fs::create_dir_all(parent)?;
    }

    #[cfg(unix)]
    {
        let rel_target = match crate::engine::catalog::naming::pathdiff::diff_paths(target, parent)
        {
            Some(diff) => diff,
            None => target.to_path_buf(),
        };

        let tmp_symlink = parent.join(format!(
            ".tmp_symlink_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));

        if std::os::unix::fs::symlink(&rel_target, &tmp_symlink).is_ok() {
            match std::fs::rename(&tmp_symlink, pointer) {
                Ok(()) => return Ok(()),
                Err(err) => {
                    let _ = std::fs::remove_file(&tmp_symlink);
                    return Err(err);
                }
            }
        }
    }

    // Fallback: atomic file copy (preserves atomic swap behavior without symlink)
    let content = std::fs::read(target)?;
    write_atomic(pointer, &content)
}

/// Asynchronous wrapper around `replace_symlink_atomic`.
pub async fn replace_symlink_atomic_async(
    target: PathBuf,
    pointer: PathBuf,
) -> std::io::Result<()> {
    tokio::task::spawn_blocking(move || replace_symlink_atomic(&target, &pointer))
        .await
        .map_err(|e| std::io::Error::other(e.to_string()))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_write_atomic_basic() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("sub/test.txt");

        write_atomic(&file, b"atomic content").unwrap();
        let content = std::fs::read_to_string(&file).unwrap();
        assert_eq!(content, "atomic content");
    }

    #[test]
    fn test_replace_symlink_atomic_and_update() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let target1 = root.join("artifacts/v1.txt");
        let target2 = root.join("artifacts/v2.txt");
        let pointer = root.join("dist/latest.txt");

        write_atomic(&target1, b"v1").unwrap();
        write_atomic(&target2, b"v2").unwrap();

        // 1. Initial symlink
        replace_symlink_atomic(&target1, &pointer).unwrap();
        assert!(pointer.exists());
        assert_eq!(std::fs::read_to_string(&pointer).unwrap(), "v1");

        // 2. Atomic swap to v2
        replace_symlink_atomic(&target2, &pointer).unwrap();
        assert!(pointer.exists());
        assert_eq!(std::fs::read_to_string(&pointer).unwrap(), "v2");
    }

    #[test]
    fn test_validate_path_safety_rejects_nul() {
        let bad = Path::new("artifacts/\0bad.txt");
        assert!(validate_path_safety(bad).is_err());
        assert!(write_atomic(bad, b"test").is_err());
    }

    #[test]
    fn test_validate_in_tree_rel_accepts_plain_relative_paths() {
        assert!(validate_in_tree_rel(Path::new("docs/artifacts/a.txt")).is_ok());
        assert!(validate_in_tree_rel(Path::new("a.txt")).is_ok());
    }

    #[test]
    fn test_validate_in_tree_rel_rejects_parent_directory_components() {
        assert!(validate_in_tree_rel(Path::new("../escape.txt")).is_err());
        assert!(validate_in_tree_rel(Path::new("docs/../../escape.txt")).is_err());
        assert!(validate_in_tree_rel(Path::new("docs/../..")).is_err());
    }

    #[test]
    fn test_validate_in_tree_rel_rejects_absolute_paths() {
        assert!(validate_in_tree_rel(Path::new("/etc/passwd")).is_err());
        // Path::join semantics: an absolute fragment replaces the base
        // outright — exactly the escape this guard exists to close.
        let abs = format!("/etc/{}", "passwd");
        let joined = Path::new("/project/root").join(abs);
        assert_eq!(joined, Path::new("/etc/passwd"));
    }

    /// Issue #441 finding 2: a failed atomic write must leave the original
    /// file intact — the write goes to a temp file first, never truncates
    /// in place. Simulated by making the parent directory read-only so the
    /// temp file cannot be created (Unix; Windows directories do not honor
    /// write-bit denial for creation).
    #[cfg(unix)]
    #[test]
    fn test_failed_write_atomic_leaves_original_intact() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("target.txt");
        std::fs::write(&file, "original content").unwrap();

        let mut perms = std::fs::metadata(dir.path()).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o555);
        std::fs::set_permissions(dir.path(), perms).unwrap();

        let result = write_atomic(&file, b"replacement");

        // Restore permissions so TempDir cleanup can remove the directory.
        let mut perms = std::fs::metadata(dir.path()).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
        std::fs::set_permissions(dir.path(), perms).unwrap();

        assert!(result.is_err(), "write into a read-only dir must fail");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "original content",
            "a failed atomic write must not truncate or replace the original"
        );
    }
}
