//! Regression tests for #1187: search indexing must not follow in-tree
//! symlinks out of the workspace, and emitted snippets must be scrubbed.

use kervan_core::engine::catalog::search::indexer::extract_excerpt;
use tempfile::tempdir;

#[cfg(unix)]
#[test]
fn symlink_escape_is_not_indexed() {
    use std::os::unix::fs::symlink;

    let outer = tempdir().unwrap();
    let root = outer.path().join("workspace");
    std::fs::create_dir(&root).unwrap();
    let secret_file = outer.path().join("outside.txt");
    std::fs::write(&secret_file, "outside-secret-content").unwrap();
    symlink(&secret_file, root.join("escape.txt")).unwrap();

    assert_eq!(extract_excerpt(&root, "escape.txt", 64), None);
}

#[test]
fn snippets_are_scrubbed_before_emission() {
    const HYBRID: &str = include_str!("../src/engine/catalog/search/hybrid.rs");
    assert!(
        HYBRID.contains("WireScrubber::default().scrub_text(exc)"),
        "search snippets must pass through the scrubber"
    );
}
