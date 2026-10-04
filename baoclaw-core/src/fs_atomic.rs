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
}
