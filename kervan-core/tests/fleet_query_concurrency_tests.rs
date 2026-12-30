// Hermetic concurrency and ordering pins for fleet status aggregation (#1345).
// Uses tempdir-backed registries/catalogs only — no real ~/.kervan, telemetry.db,
// or live daemon sockets.

use kervan_core::engine::catalog::entry::{IndexCategory, IndexEntry, Provenance};
use kervan_core::engine::catalog::federation::fleet_query::{
    aggregate_fleet_status, aggregate_fleet_status_with_check, FLEET_IO_CONCURRENCY,
};
use kervan_core::engine::catalog::federation::FederatedCatalog;
use kervan_core::engine::catalog::store::CatalogStore;
use kervan_core::engine::projects::ProjectRegistry;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;

async fn seed_fleet(
    tmp: &Path,
    project_count: usize,
    entries_per_project: usize,
) -> Arc<ProjectRegistry> {
    let reg = Arc::new(ProjectRegistry::new_with_path(tmp.join("projects.json")));
    for idx in 0..project_count {
        let cwd = tmp.join(format!("project-{idx:02}"));
        std::fs::create_dir_all(cwd.join(".kervan")).unwrap();
        let store = CatalogStore::open(cwd.join(".kervan").join("catalog.jsonl"))
            .await
            .unwrap();
        for entry_idx in 0..entries_per_project {
            let rel = format!("missing-{entry_idx}.md");
            let urn = format!("urn:kervan:artifact:p{idx}:e{entry_idx}");
            store
                .insert(IndexEntry {
                    urn,
                    category: IndexCategory::Artifact,
                    name: rel.clone(),
                    relative_path: PathBuf::from(rel),
                    content_hash: IndexEntry::compute_sha256(b"never written to disk"),
                    size_bytes: 21,
                    created_at: chrono::Utc::now(),
                    updated_at: chrono::Utc::now(),
                    provenance: Provenance::default(),
                    metadata: serde_json::json!({}),
                })
                .await
                .unwrap();
        }
        reg.register(cwd.to_string_lossy().to_string(), format!("Project {idx}"))
            .await
            .unwrap();
    }
    reg
}

/// Across more projects than `FLEET_IO_CONCURRENCY`, the aggregate path must
/// never run more than `FLEET_IO_CONCURRENCY` `check_freshness_local` calls at
/// once (the nested 8x8 bound would allow 64).
#[tokio::test]
async fn aggregate_fleet_status_caps_check_freshness_local_concurrency() {
    let tmp = TempDir::new().unwrap();
    let reg = seed_fleet(tmp.path(), 12, 3).await;
    let fed = FederatedCatalog::new(Arc::clone(&reg));
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));

    let active_check = Arc::clone(&active);
    let peak_check = Arc::clone(&peak);
    let report = aggregate_fleet_status_with_check(&fed, move |store, entry, cwd| {
        let active = Arc::clone(&active_check);
        let peak = Arc::clone(&peak_check);
        async move {
            let current = active.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(current, Ordering::SeqCst);
            let status = store.check_freshness_local(&entry, &cwd, None).await;
            tokio::time::sleep(Duration::from_millis(10)).await;
            active.fetch_sub(1, Ordering::SeqCst);
            status
        }
    })
    .await
    .unwrap();

    assert_eq!(report.total_artifacts, 36);
    assert_eq!(active.load(Ordering::SeqCst), 0, "all checks must drain");
    let observed_peak = peak.load(Ordering::SeqCst);
    assert!(
        observed_peak <= FLEET_IO_CONCURRENCY,
        "in-flight check_freshness_local calls peaked at {observed_peak} > {FLEET_IO_CONCURRENCY}"
    );
    assert_eq!(
        observed_peak, FLEET_IO_CONCURRENCY,
        "the global bound must actually be exercised"
    );
}

/// `aggregate_fleet_status` over more projects than `FLEET_IO_CONCURRENCY` keeps
/// registry project order and per-project `stale_reasons` order intact.
#[tokio::test]
async fn aggregate_fleet_status_preserves_project_and_stale_reason_order() {
    let tmp = TempDir::new().unwrap();
    let reg = seed_fleet(tmp.path(), 12, 3).await;
    let fed = FederatedCatalog::new(Arc::clone(&reg));
    let report = aggregate_fleet_status(&fed).await.unwrap();

    let ordered = reg.list().await;
    assert_eq!(report.projects.len(), ordered.len());
    assert_eq!(report.total_projects, ordered.len());
    assert_eq!(report.total_artifacts, ordered.len() * 3);
    assert_eq!(report.total_stale, ordered.len() * 3);
    assert_eq!(report.total_fresh, 0);

    for (status, proj) in report.projects.iter().zip(ordered.iter()) {
        assert_eq!(
            status.project_id, proj.id,
            "project order must match registry"
        );
        let store = fed.get_store_for_project(&proj.id).await.unwrap();
        let expected_reasons: Vec<String> = store
            .list_all()
            .await
            .into_iter()
            .map(|entry| format!("{}: file missing from disk", entry.urn))
            .collect();
        assert_eq!(
            status.stale_reasons, expected_reasons,
            "stale_reasons must follow store entry order"
        );
        assert_eq!(status.stale_count, expected_reasons.len());
        assert_eq!(status.artifact_count, expected_reasons.len());
    }
}
