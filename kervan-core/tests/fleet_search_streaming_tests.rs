// Hermetic streaming/memory/concurrency pins for fleet catalog indexing (#1348).
// Uses tempdir-backed registries/catalogs only — no real ~/.kervan, telemetry.db,
// or live daemon sockets.

use kervan_core::config::CatalogSearchConfig;
use kervan_core::engine::catalog::entry::{IndexCategory, IndexEntry, Provenance};
use kervan_core::engine::catalog::federation::fleet_query::FLEET_IO_CONCURRENCY;
use kervan_core::engine::catalog::federation::FederatedCatalog;
use kervan_core::engine::catalog::search::fleet_search::index_all_fleet_projects_with;
use kervan_core::engine::catalog::search::{index_all_fleet_projects, CatalogSearchEngine};
use kervan_core::engine::catalog::store::CatalogStore;
use kervan_core::engine::projects::{ProjectEntry, ProjectRegistry};
use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;

struct SeededFleet {
    registry: Arc<ProjectRegistry>,
    ordered_projects: Vec<ProjectEntry>,
}

async fn seed_fleet(
    tmp: &Path,
    project_count: usize,
    entries_per_project: usize,
    duplicate_urn: Option<&str>,
) -> SeededFleet {
    let reg = Arc::new(ProjectRegistry::new_with_path(tmp.join("projects.json")));
    for idx in 0..project_count {
        let cwd = tmp.join(format!("project-{idx:02}"));
        std::fs::create_dir_all(cwd.join(".kervan")).unwrap();
        let store = CatalogStore::open(cwd.join(".kervan").join("catalog.jsonl"))
            .await
            .unwrap();
        for entry_idx in 0..entries_per_project {
            let rel = format!("doc-{entry_idx}.md");
            let urn = duplicate_urn
                .map(str::to_string)
                .unwrap_or_else(|| format!("urn:kervan:artifact:p{idx}:e{entry_idx}"));
            let name = if duplicate_urn.is_some() {
                format!("p{idx}-shared")
            } else {
                format!("p{idx}-e{entry_idx}")
            };
            let content = format!("content p{idx} e{entry_idx}");
            // Even entries are backed by a matching file (fresh); odd ones are
            // missing from disk (stale).
            let (content_hash, size_bytes) = if entry_idx % 2 == 0 {
                std::fs::write(cwd.join(&rel), &content).unwrap();
                (
                    IndexEntry::compute_sha256(content.as_bytes()),
                    content.len() as u64,
                )
            } else {
                (IndexEntry::compute_sha256(b"never written to disk"), 21)
            };
            store
                .insert(IndexEntry {
                    urn,
                    category: IndexCategory::Artifact,
                    name,
                    relative_path: std::path::PathBuf::from(rel),
                    content_hash,
                    size_bytes,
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
    let ordered_projects = reg.list().await;
    SeededFleet {
        registry: reg,
        ordered_projects,
    }
}

/// The real indexing path still indexes every deliverable with the same
/// freshness evaluation and searchable metadata as before the streaming rewrite.
#[tokio::test]
async fn index_all_fleet_projects_indexes_all_entries_with_expected_freshness() {
    let tmp = TempDir::new().unwrap();
    let fleet = seed_fleet(tmp.path(), 12, 4, None).await;
    let fed = FederatedCatalog::new(Arc::clone(&fleet.registry));
    let engine = CatalogSearchEngine::new(&CatalogSearchConfig::default());

    let indexed = index_all_fleet_projects(&fed, &engine).await;
    assert_eq!(indexed, 48);
    assert_eq!(engine.doc_count().await, 48);

    let results = engine.search("artifact", None, 100).await;
    assert_eq!(results.len(), 48);
    let fresh = results
        .iter()
        .find(|r| r.urn == "urn:kervan:artifact:p0:e0")
        .expect("file-backed entry must be indexed");
    assert!(fresh.is_fresh, "file-backed entry must be fresh");
    let stale = results
        .iter()
        .find(|r| r.urn == "urn:kervan:artifact:p11:e1")
        .expect("missing-file entry must be indexed");
    assert!(!stale.is_fresh, "missing-file entry must be stale");
}

struct LiveEntriesGuard(Arc<AtomicUsize>);

impl Drop for LiveEntriesGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Peak entry memory and in-flight indexing work stay bounded by
/// `FLEET_IO_CONCURRENCY` even with far more fleet entries than that bound.
#[tokio::test]
async fn index_all_fleet_projects_caps_concurrent_work_and_live_entries() {
    let tmp = TempDir::new().unwrap();
    // More entries per project than the bound so the global limit is exercised.
    let fleet = seed_fleet(tmp.path(), 12, 10, None).await;
    let fed = FederatedCatalog::new(Arc::clone(&fleet.registry));

    let active = Arc::new(AtomicUsize::new(0));
    let peak_active = Arc::new(AtomicUsize::new(0));
    let live = Arc::new(AtomicUsize::new(0));
    let peak_live = Arc::new(AtomicUsize::new(0));

    let active_hook = Arc::clone(&active);
    let peak_active_hook = Arc::clone(&peak_active);
    let live_hook = Arc::clone(&live);
    let peak_live_hook = Arc::clone(&peak_live);

    let indexed = index_all_fleet_projects_with(&fed, move |_slug, _cwd, _store, _entry| {
        let active = Arc::clone(&active_hook);
        let peak_active = Arc::clone(&peak_active_hook);
        let live = Arc::clone(&live_hook);
        let peak_live = Arc::clone(&peak_live_hook);
        async move {
            let current = active.fetch_add(1, Ordering::SeqCst) + 1;
            peak_active.fetch_max(current, Ordering::SeqCst);
            let _guard = LiveEntriesGuard(live.clone());
            let current_live = live.fetch_add(1, Ordering::SeqCst) + 1;
            peak_live.fetch_max(current_live, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(10)).await;
            active.fetch_sub(1, Ordering::SeqCst);
        }
    })
    .await;

    assert_eq!(indexed, 120);
    assert_eq!(active.load(Ordering::SeqCst), 0, "all work must drain");
    assert_eq!(
        live.load(Ordering::SeqCst),
        0,
        "all entries must be dropped"
    );
    let observed_peak = peak_active.load(Ordering::SeqCst);
    let observed_live_peak = peak_live.load(Ordering::SeqCst);
    assert!(
        observed_peak <= FLEET_IO_CONCURRENCY,
        "in-flight entry work peaked at {observed_peak} > {FLEET_IO_CONCURRENCY}"
    );
    assert!(
        observed_live_peak <= FLEET_IO_CONCURRENCY,
        "live entries peaked at {observed_live_peak} > {FLEET_IO_CONCURRENCY}"
    );
    assert_eq!(
        observed_peak, FLEET_IO_CONCURRENCY,
        "the global bound must actually be exercised"
    );
}

/// Phase 2 drains one project's entries before pulling the next, so entries
/// from distinct projects are never in flight together. Fewer entries per
/// project than `FLEET_IO_CONCURRENCY` makes a flattened `buffer_unordered`
/// pipeline overlap several projects here and fail this pin.
#[tokio::test]
async fn index_all_fleet_projects_drains_one_project_before_the_next() {
    let tmp = TempDir::new().unwrap();
    let fleet = seed_fleet(tmp.path(), 12, 3, None).await;
    let fed = FederatedCatalog::new(Arc::clone(&fleet.registry));

    let active_slugs = Arc::new(Mutex::new(HashSet::<String>::new()));
    let max_distinct_slugs = Arc::new(AtomicUsize::new(0));
    let active_hook = Arc::clone(&active_slugs);
    let max_hook = Arc::clone(&max_distinct_slugs);

    let indexed = index_all_fleet_projects_with(&fed, move |slug, _cwd, _store, _entry| {
        let active = Arc::clone(&active_hook);
        let max = Arc::clone(&max_hook);
        async move {
            let distinct = {
                let mut set = active.lock().unwrap_or_else(|e| e.into_inner());
                set.insert(slug.clone());
                set.len()
            };
            max.fetch_max(distinct, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(10)).await;
            active
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&slug);
        }
    })
    .await;

    assert_eq!(indexed, 36);
    assert_eq!(
        max_distinct_slugs.load(Ordering::SeqCst),
        1,
        "indexing must not overlap entries from distinct projects"
    );
}

/// Ordered discovery + ordered per-project indexing make the duplicate-URN
/// winner deterministic: the last project in registry order wins on every run.
#[tokio::test]
async fn index_all_fleet_projects_duplicate_urn_winner_is_deterministic() {
    let tmp = TempDir::new().unwrap();
    let shared_urn = "urn:kervan:artifact:shared:duplicate.md";
    let fleet = seed_fleet(tmp.path(), 6, 2, Some(shared_urn)).await;
    let fed = FederatedCatalog::new(Arc::clone(&fleet.registry));
    let last_project = fleet.ordered_projects.last().unwrap();
    let last_slug = Path::new(&last_project.cwd)
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_string();
    let last_idx: usize = last_slug.trim_start_matches("project-").parse().unwrap();
    let expected_name = format!("p{last_idx}-shared");

    for _ in 0..3 {
        let engine = CatalogSearchEngine::new(&CatalogSearchConfig::default());
        // One URN per project after insert dedupe, 6 projects total.
        assert_eq!(index_all_fleet_projects(&fed, &engine).await, 6);
        assert_eq!(engine.doc_count().await, 1);
        let results = engine.search(shared_urn, None, 10).await;
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].project, last_slug);
        assert_eq!(results[0].name, expected_name);
    }
}
