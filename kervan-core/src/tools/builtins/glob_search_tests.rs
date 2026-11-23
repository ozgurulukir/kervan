//! Unit tests for the pure `glob_search` algorithm: matching, truncation,
//! pattern rejection and the symlink boundary rule. Split out of the tool's
//! other test modules to stay under the file-length ratchet (issue #634).

use super::*;
use tempfile::TempDir;

#[test]
fn test_glob_search_valid_pattern() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("hello.rs"), "fn main() {}").unwrap();
    std::fs::write(dir.path().join("world.rs"), "fn test() {}").unwrap();
    std::fs::write(dir.path().join("readme.md"), "# Readme").unwrap();

    let result = glob_search("*.rs", dir.path(), dir.path(), 100).unwrap();
    assert_eq!(result.files.len(), 2);
    assert!(!result.truncated);
    for f in &result.files {
        assert!(f.ends_with(".rs"), "Expected .rs file, got: {}", f);
    }
}

#[test]
fn test_glob_search_invalid_pattern() {
    let dir = TempDir::new().unwrap();
    let result = glob_search("[invalid", dir.path(), dir.path(), 100);
    assert!(result.is_err());
    let err_msg = format!("{}", result.unwrap_err());
    assert!(err_msg.contains("Invalid glob"));
}

#[test]
fn test_glob_search_relative_paths() {
    let dir = TempDir::new().unwrap();
    let sub = dir.path().join("src");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(sub.join("lib.rs"), "// lib").unwrap();

    let result = glob_search("src/*.rs", dir.path(), dir.path(), 100).unwrap();
    assert_eq!(result.files.len(), 1);
    // Path should be relative (not absolute)
    let path = &result.files[0];
    assert!(
        !std::path::Path::new(path).is_absolute(),
        "Path should be relative: {}",
        path
    );
    assert!(path.contains("src"), "Path should contain 'src': {}", path);
}

#[test]
fn test_glob_search_truncation() {
    let dir = TempDir::new().unwrap();
    // Create more files than the limit
    for i in 0..15 {
        std::fs::write(dir.path().join(format!("file_{}.txt", i)), "content").unwrap();
    }

    let result = glob_search("*.txt", dir.path(), dir.path(), 5).unwrap();
    assert_eq!(result.files.len(), 5);
    assert!(result.truncated);
}

#[test]
fn test_glob_search_no_matches() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("test.rs"), "fn main() {}").unwrap();

    let result = glob_search("*.py", dir.path(), dir.path(), 100).unwrap();
    assert!(result.files.is_empty());
    assert!(!result.truncated);
}

#[test]
fn test_glob_search_recursive_pattern() {
    let dir = TempDir::new().unwrap();
    let sub = dir.path().join("a").join("b");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(dir.path().join("top.rs"), "// top").unwrap();
    std::fs::write(sub.join("deep.rs"), "// deep").unwrap();

    let result = glob_search("**/*.rs", dir.path(), dir.path(), 100).unwrap();
    assert_eq!(result.files.len(), 2);
}

#[test]
fn test_glob_search_exact_limit_not_truncated() {
    let dir = TempDir::new().unwrap();
    for i in 0..5 {
        std::fs::write(dir.path().join(format!("file_{}.txt", i)), "content").unwrap();
    }

    let result = glob_search("*.txt", dir.path(), dir.path(), 5).unwrap();
    assert_eq!(result.files.len(), 5);
    assert!(!result.truncated);
}

#[cfg(unix)]
#[test]
fn test_glob_search_rejects_escaping_patterns() {
    let dir = TempDir::new().unwrap();

    for pattern in ["/etc/*.conf", "../outside/*", "a/../../*"] {
        let result = glob_search(pattern, dir.path(), dir.path(), 100);
        assert!(
            result.is_err(),
            "expected rejection for pattern {:?}",
            pattern
        );
    }
}

/// In-workspace symlinks stay usable: only links that resolve outside the
/// workspace are hidden.
#[cfg(unix)]
#[test]
fn test_glob_search_lists_in_workspace_symlinks() {
    use std::os::unix::fs::symlink;

    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("root");
    std::fs::create_dir_all(root.join("docs")).unwrap();
    std::fs::write(root.join("docs/report.txt"), "inside").unwrap();
    symlink(root.join("docs"), root.join("alias")).unwrap();
    symlink(root.join("docs/report.txt"), root.join("link.txt")).unwrap();

    let by_alias = glob_search("alias/*.txt", &root, &root, 100).unwrap();
    assert!(
        by_alias
            .files
            .iter()
            .any(|f| f.ends_with("alias/report.txt")),
        "in-workspace symlinked directory must be listed: {:?}",
        by_alias.files
    );

    let top = glob_search("*.txt", &root, &root, 100).unwrap();
    assert!(
        top.files.iter().any(|f| f.ends_with("link.txt")),
        "in-workspace symlinked file must be listed: {:?}",
        top.files
    );
}

#[cfg(unix)]
#[test]
fn test_glob_search_skips_escaping_symlinks() {
    use std::os::unix::fs::symlink;

    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("root");
    std::fs::create_dir_all(&root).unwrap();
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("secret.txt"), "secret").unwrap();
    std::fs::write(root.join("inside.txt"), "inside").unwrap();

    // A symlinked directory points out of the workspace, and a symlinked
    // file points straight at an outside file.
    symlink(&outside, root.join("linked")).unwrap();
    symlink(outside.join("secret.txt"), root.join("leak.txt")).unwrap();

    let direct = glob_search("linked/*.txt", &root, &root, 100).unwrap();
    assert!(
        direct.files.is_empty(),
        "symlinked directory must not be traversed: {:?}",
        direct.files
    );

    let recursive = glob_search("**/*.txt", &root, &root, 100).unwrap();
    assert!(
        recursive.files.iter().any(|f| f.ends_with("inside.txt")),
        "regular in-workspace file must still be listed: {:?}",
        recursive.files
    );
    assert!(
        !recursive
            .files
            .iter()
            .any(|f| f.contains("secret") || f.contains("leak")),
        "no path through a symlink may be listed: {:?}",
        recursive.files
    );
}
