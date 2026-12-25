//! Canonical filesystem paths in operator spelling.
//!
//! `std::fs::canonicalize` on Windows returns verbatim `\\?\`-prefixed paths
//! (`\\?\C:\ws` or `\\?\UNC\server\share\ws`). Canonical paths are used for
//! permission grants, denial messages, trust registry keys, and team worktree
//! scope roots — all of which are compared with plain operator-spelled paths
//! and shown to humans. One helper here normalizes every canonical path at the
//! source so grants, comparisons and messages agree across platforms (#1354).

use std::path::{Path, PathBuf};

/// Strip the Windows verbatim prefix from a canonical path, keeping only
/// drive (`\\?\C:\...`) and UNC (`\\?\UNC\server\share\...`) forms convertible
/// to Win32 operator spelling. Other device paths (`\\.\PhysicalDrive0`,
/// `\\?\Volume{...}`) are left untouched.
///
/// Pure path-string normalization: canonicalize output is already normalized
/// (no `.`/`..`, no mixed separators), so Win32 re-normalization of the plain
/// spelling is a no-op. Keeping it OS-independent lets the Windows-prefix
/// cases be tested on Linux/macOS too.
pub fn simplify_verbatim_prefix(path: PathBuf) -> PathBuf {
    const VERBATIM: &str = r"\\?\";
    const VERBATIM_UNC: &str = r"\\?\UNC\";
    let raw = path.as_os_str().to_string_lossy();
    if let Some(rest) = raw.strip_prefix(VERBATIM_UNC) {
        // `\\?\UNC\server\share\rest` spells `\\server\share\rest`.
        let mut plain = String::with_capacity(rest.len() + 2);
        plain.push_str(r"\\");
        plain.push_str(rest);
        PathBuf::from(plain)
    } else if let Some(rest) = raw.strip_prefix(VERBATIM) {
        // Shape guard: only a `X:\...` drive path is verbatim-safe to strip.
        let bytes = rest.as_bytes();
        if bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'\\'
        {
            PathBuf::from(rest)
        } else {
            path
        }
    } else {
        path
    }
}

/// [`std::fs::canonicalize`] normalized to operator spelling. Fails closed if
/// `path` does not resolve; callers that need symlink resolution for an
/// existing prefix plus a not-yet-created suffix use
/// [`canonicalize_existing_prefix`].
pub fn canonicalize(path: &Path) -> std::io::Result<PathBuf> {
    std::fs::canonicalize(path).map(simplify_verbatim_prefix)
}

/// Canonicalize as much of `path` as exists, resolving symlinks on the
/// existing prefix and appending the remaining (not-yet-created) components
/// verbatim. A target export file usually does not exist yet, so a plain
/// `canonicalize()` would fail; this still resolves symlinked intermediates
/// (#545) and normalizes Windows verbatim prefixes (#1003, #1354).
pub fn canonicalize_existing_prefix(path: &Path) -> PathBuf {
    let mut current = path.to_path_buf();
    let mut suffix: Vec<std::ffi::OsString> = Vec::new();
    // Bounded hops for dangling-symlink resolution below.
    let mut hops = 0u8;
    loop {
        if let Ok(canon) = std::fs::canonicalize(&current) {
            let mut result = simplify_verbatim_prefix(canon);
            for component in suffix.into_iter().rev() {
                result.push(component);
            }
            return result;
        }
        // A dangling symlink makes `canonicalize` fail even though the link
        // itself exists; popping its name blindly would report the lexical
        // inside-looking path and hide the true outside target (#1003
        // residual). Resolve the link target instead (bounded hops).
        if hops < 8 {
            let is_link = std::fs::symlink_metadata(&current)
                .map(|m| m.file_type().is_symlink())
                .unwrap_or(false);
            if is_link {
                if let Ok(target) = std::fs::read_link(&current) {
                    current = if target.is_absolute() {
                        target
                    } else {
                        match current.parent() {
                            Some(parent) => parent.join(target),
                            None => target,
                        }
                    };
                    hops += 1;
                    continue;
                }
            }
        }
        match current.file_name() {
            Some(name) => {
                suffix.push(name.to_os_string());
                current.pop();
            }
            None => return simplify_verbatim_prefix(path.to_path_buf()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verbatim_prefix_is_stripped_to_operator_spelling() {
        assert_eq!(
            simplify_verbatim_prefix(PathBuf::from(r"\\?\C:\ws\team-agent")),
            PathBuf::from(r"C:\ws\team-agent")
        );
        assert_eq!(
            simplify_verbatim_prefix(PathBuf::from(r"\\?\UNC\server\share\ws")),
            PathBuf::from(r"\\server\share\ws")
        );
        // Device paths other than drive/UNC keep their spelling.
        assert_eq!(
            simplify_verbatim_prefix(PathBuf::from(r"\\.\PhysicalDrive0")),
            PathBuf::from(r"\\.\PhysicalDrive0")
        );
        assert_eq!(
            simplify_verbatim_prefix(PathBuf::from(r"\\?\Volume{01234567-89ab}")),
            PathBuf::from(r"\\?\Volume{01234567-89ab}")
        );
        assert_eq!(
            simplify_verbatim_prefix(PathBuf::from(r"C:\already\plain")),
            PathBuf::from(r"C:\already\plain")
        );
        // POSIX canonical paths are untouched.
        assert_eq!(
            simplify_verbatim_prefix(PathBuf::from("/tmp/worktree")),
            PathBuf::from("/tmp/worktree")
        );
    }

    #[test]
    fn canonicalize_existing_prefix_carries_no_verbatim_prefix() {
        let tmp = tempfile::tempdir().unwrap();
        let wt = tmp.path().join("worktree");
        std::fs::create_dir_all(&wt).unwrap();
        let strict = canonicalize(&wt).unwrap();
        let existing_prefix = canonicalize_existing_prefix(&wt.join("not-yet-created"));
        assert_eq!(existing_prefix, strict.join("not-yet-created"));
        assert!(!strict.as_os_str().to_string_lossy().starts_with(r"\\?\"));
        assert_eq!(
            canonicalize_existing_prefix(&wt).as_os_str(),
            strict.as_os_str()
        );
    }
}
