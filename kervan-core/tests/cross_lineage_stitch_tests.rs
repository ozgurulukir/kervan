//! Direct coverage for `stitch_cross_project_why` (#605). Two tempdir-backed
//! project lineages: an upstream library invalidation is stitched into a
//! downstream application explanation with no real `~/.kervan` involvement.

use std::path::PathBuf;
use std::sync::Arc;
use tempfile::tempdir;

use kervan_core::engine::catalog::entry::{IndexCategory, IndexEntry, Provenance};
use kervan_core::engine::catalog::federation::cross_lineage::stitch_cross_project_why;
use kervan_core::engine::catalog::federation::FederatedCatalog;
use kervan_core::engine::catalog::CatalogStore;
use kervan_core::engine::projects::ProjectRegistry;

const UPSTREAM_URN: &str = "urn:kervan:artifact:lib:base";
const DOWNSTREAM_URN: &str = "urn:kervan:artifact:app:consumer";

fn entry(urn: &str, name: &str, metadata: serde_json::Value) -> IndexEntry {
    IndexEntry {
        urn: urn.to_string(),
        category: IndexCategory::Artifact,
        name: name.to_string(),
        relative_path: PathBuf::from(format!("artifacts/{name}.bin")),
        content_hash: format!("hash-{name}"),
        size_bytes: 64,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        provenance: Provenance::default(),
        metadata,
    }
}

#[tokio::test]
async fn stitch_links_upstream_root_cause_into_downstream_explanation() {
    let dir = tempdir().expect("tempdir");
    let lib_dir = dir.path().join("lib");
    let app_dir = dir.path().join("app");
    std::fs::create_dir_all(lib_dir.join(".kervan")).expect("lib dir");
    std::fs::create_dir_all(app_dir.join(".kervan")).expect("app dir");

    let lib_store = CatalogStore::open(lib_dir.join(".kervan").join("catalog.jsonl"))
        .await
        .expect("lib store");
    let app_store = CatalogStore::open(app_dir.join(".kervan").join("catalog.jsonl"))
        .await
        .expect("app store");

    // Upstream lineage: base -> derived, then base invalidated and the
    // invalidation cascades to derived (a real causal chain in the event log).
    lib_store
        .insert(entry(UPSTREAM_URN, "base", serde_json::json!({})))
        .await
        .expect("insert base");
    let derived_urn = "urn:kervan:artifact:lib:derived";
    lib_store
        .insert(entry(
            derived_urn,
            "derived",
            serde_json::json!({
                "dependencies": [UPSTREAM_URN],
                "input_hashes": { UPSTREAM_URN: "hash-base" }
            }),
        ))
        .await
        .expect("insert derived");
    lib_store
        .invalidate(UPSTREAM_URN, "compiler upgrade changed the ABI")
        .await
        .expect("invalidate base");
    let cascaded = lib_store.invalidate_recursive(UPSTREAM_URN).await;
    assert!(
        cascaded.contains(&derived_urn.to_string()),
        "derived must be invalidated"
    );

    // Downstream lineage declares the upstream derived artifact as a dependency.
    app_store
        .insert(entry(
            DOWNSTREAM_URN,
            "consumer",
            serde_json::json!({
                "dependencies": [derived_urn],
                "input_hashes": { derived_urn: "hash-derived" }
            }),
        ))
        .await
        .expect("insert consumer");

    let registry = Arc::new(ProjectRegistry::new_with_path(
        dir.path().join("projects.json"),
    ));
    registry
        .register(lib_dir.to_string_lossy().to_string(), "Lib".into())
        .await
        .expect("register lib");
    registry
        .register(app_dir.to_string_lossy().to_string(), "App".into())
        .await
        .expect("register app");
    let federation = FederatedCatalog::new(registry)
        .with_local_store("lib", lib_store.clone())
        .with_local_store("app", app_store.clone());

    let local = app_store
        .why_local(DOWNSTREAM_URN, None)
        .await
        .expect("local downstream why");
    let stitched = stitch_cross_project_why(&federation, DOWNSTREAM_URN, local, None)
        .await
        .expect("stitch");

    let note = stitched
        .notes
        .iter()
        .find(|n| n.contains("Cross-project dependency linked"))
        .expect("cross-project note added");
    assert!(note.contains("[lib] -> [app]"), "{note}");
    assert!(note.contains("compiler upgrade changed the ABI"), "{note}");
    assert!(
        stitched
            .root_cause
            .as_deref()
            .is_some_and(|r| r.contains("[lib]") && r.contains("compiler upgrade")),
        "upstream root cause adopted: {:?}",
        stitched.root_cause
    );
    assert!(
        stitched
            .chain
            .iter()
            .any(|s| s.description.starts_with("[lib] ")),
        "upstream causal steps carried over with project prefix: {:?}",
        stitched.chain
    );
}
