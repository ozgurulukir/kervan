//! Regression tests for #1187: search indexing must not follow in-tree
//! symlinks out of the workspace, and emitted snippets must be scrubbed.

use std::collections::HashMap;

use kervan_core::engine::catalog::search::hybrid::reciprocal_rank_fusion;
#[cfg(unix)]
use kervan_core::engine::catalog::search::indexer::extract_excerpt;
use kervan_core::engine::catalog::search::indexer::SearchDocument;
use kervan_core::mesh::wire_scrubber::{WireScrubber, REDACTION_MARKER};
#[cfg(unix)]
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
fn configured_secret_is_scrubbed_from_emitted_search_fields() {
    const SECRET: &str = "MYSECRET987";
    let doc_id = "urn:kervan:artifact:test:leaky";
    let doc = SearchDocument {
        doc_id: doc_id.to_string(),
        project_slug: "test".to_string(),
        urn: doc_id.to_string(),
        category: "artifact".to_string(),
        name: format!("report-{SECRET}"),
        path: format!("docs/{SECRET}.md"),
        description: Some(format!("summary contains {SECRET}")),
        excerpt: Some(format!("body contains {SECRET}")),
        updated_at: chrono::Utc::now(),
        is_fresh: true,
    };
    let mut docs = HashMap::new();
    docs.insert(doc_id.to_string(), doc);

    // Pattern-only scrubbing would leave this non-pattern secret intact.
    let scrubber = WireScrubber::new(&[SECRET.to_string()]);
    let results = reciprocal_rank_fusion(&[(doc_id.to_string(), 1.0)], &[], &docs, 10, &scrubber);

    let item = results.first().expect("the indexed doc must be returned");
    for field in [
        item.name.as_str(),
        item.path.as_str(),
        item.description.as_deref().unwrap_or(""),
        item.excerpt_snippet.as_deref().unwrap_or(""),
    ] {
        assert!(
            !field.contains(SECRET),
            "secret leaked in emitted field: {field}"
        );
        assert!(
            field.contains(REDACTION_MARKER),
            "field was not scrubbed: {field}"
        );
    }
    // Structural identity survives scrubbing.
    assert_eq!(item.urn, doc_id);
    assert_eq!(item.project, "test");
}
