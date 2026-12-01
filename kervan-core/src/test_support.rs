//! Test-only fixtures shared across the crate's unit tests.
//!
//! `CanonTestDir` exists because of one platform fact: on macOS `TMPDIR` is
//! `/var/folders/...`, and `/var` is a symlink to `/private/var`. The session
//! storage guard deliberately refuses any path with a symlinked ancestor, so a
//! plain `tempfile::tempdir()` is rejected on macOS while the same test passes
//! on Linux. That is a test-environment mismatch, not a product bug — do not
//! relax the guard to make a test green.
//!
//! This type used to be copy-pasted into five test modules
//! (`engine::session_persistence`, `engine::shared_session`,
//! `engine::team::executor`, `engine::transcript`,
//! `infra::tool_result_store`), which is how four other tests still handed a
//! raw tempdir to session storage and only failed on the macOS CI job (#822).

use std::path::{Path, PathBuf};

/// A temporary directory that hands out its **canonicalized** root while
/// keeping the underlying `TempDir` alive (and therefore cleaning up on drop).
pub(crate) struct CanonTestDir {
    _inner: tempfile::TempDir,
    root: PathBuf,
}

impl CanonTestDir {
    pub(crate) fn new() -> Self {
        Self::from_inner(tempfile::tempdir().expect("tempdir"))
    }

    /// Create the directory inside `parent`, then canonicalize. Only used by
    /// the `#[cfg(unix)]` test that pins the canonicalization itself, so gate
    /// it the same way or Windows `clippy -D warnings` sees dead code.
    #[cfg(unix)]
    pub(crate) fn in_parent(parent: &Path) -> Self {
        Self::from_inner(tempfile::tempdir_in(parent).expect("tempdir"))
    }

    fn from_inner(inner: tempfile::TempDir) -> Self {
        let root = inner.path().canonicalize().expect("canonicalize tempdir");
        Self {
            _inner: inner,
            root,
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.root
    }
}

mod tests {
    use super::*;

    /// The property the four macOS failures needed: the handed-out path has no
    /// symlinked ancestor. Pinned portably by *creating* a symlinked parent, so
    /// it fails on Linux too if `from_inner` ever stops canonicalizing.
    #[cfg(unix)]
    #[test]
    fn the_handed_out_root_has_no_symlinked_ancestor() {
        let host = tempfile::tempdir().unwrap();
        let real = host.path().join("real");
        std::fs::create_dir_all(&real).unwrap();
        let link = host.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();

        let dir = CanonTestDir::in_parent(&link);

        assert!(
            !dir.path().starts_with(&link),
            "the handed-out root must not be reached through the symlink: {:?}",
            dir.path()
        );
        let mut current = Some(dir.path());
        while let Some(candidate) = current {
            if let Ok(meta) = std::fs::symlink_metadata(candidate) {
                assert!(
                    !meta.file_type().is_symlink(),
                    "symlinked ancestor in {:?}",
                    candidate
                );
            }
            current = candidate.parent();
        }
    }

    #[test]
    fn the_directory_survives_until_the_fixture_is_dropped() {
        let path = {
            let dir = CanonTestDir::new();
            let marker = dir.path().join("alive");
            std::fs::write(&marker, b"x").unwrap();
            marker
        };
        assert!(!path.exists(), "dropping the fixture removes the directory");
    }
}
