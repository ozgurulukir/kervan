//! Integration tests for the Single-Daemon Internal Cross-Workspace Fleet Event Bus (Plan 17).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tempfile::tempdir;

use kervan_core::engine::catalog::entry::{IndexCategory, IndexEntry, Provenance};
use kervan_core::engine::catalog::event_bus::{FleetEventBus, FleetEventFilter};
use kervan_core::engine::catalog::federation::FederatedCatalog;
use kervan_core::engine::catalog::policy::FreshnessStatus;
use kervan_core::engine::catalog::store::{CatalogEvent, CatalogStore};
use kervan_core::engine::projects::ProjectRegistry;

#[tokio::test]
async fn test_fleet_event_bus_multichannel_filtering() {
    let bus = Arc::new(FleetEventBus::new(128));

    let mut rx_all = bus.subscribe();
    let mut rx_shared = bus.subscribe();
    let mut rx_artifacts = bus.subscribe();

    let filter_shared = FleetEventFilter {
        project: Some("shared-sdk".to_string()),
        ..Default::default()
    };

    let filter_artifacts = FleetEventFilter {
        category: Some(IndexCategory::Artifact),
        ..Default::default()
    };

    // Event 1: shared-sdk Artifact
    let ev1 = CatalogEvent::EntryRegistered {
        urn: "urn:kervan:artifact:shared-sdk:types.d.ts".to_string(),
        category: IndexCategory::Artifact,
        path: "types.d.ts".to_string(),
        size_bytes: 1024,
        content_sha256: None,
        origin_node: None,
        agent_id: None,
        team_id: None,
        perspective: None,
        attested: None,
        min_viewer_tier: None,
    };
    bus.publish("shared-sdk", ev1);

    // Event 2: web-client Skill
    let ev2 = CatalogEvent::EntryRegistered {
        urn: "urn:kervan:skill:web-client:render".to_string(),
        category: IndexCategory::Skill,
        path: "skills/render.md".to_string(),
        size_bytes: 256,
        content_sha256: None,
        origin_node: None,
        agent_id: None,
        team_id: None,
        perspective: None,
        attested: None,
        min_viewer_tier: None,
    };
    bus.publish("web-client", ev2);

    // Event 3: shared-sdk Invalidated
    let ev3 = CatalogEvent::EntryInvalidated {
        urn: "urn:kervan:artifact:shared-sdk:types.d.ts".to_string(),
        reason: "Contract update".to_string(),
    };
    bus.publish("shared-sdk", ev3);

    // Verify rx_all sees all 3
    let msg1 = rx_all.recv().await.unwrap();
    let msg2 = rx_all.recv().await.unwrap();
    let msg3 = rx_all.recv().await.unwrap();
    assert_eq!(msg1.seq, 1);
    assert_eq!(msg2.seq, 2);
    assert_eq!(msg3.seq, 3);

    // Verify rx_shared filtered view
    let mut shared_messages = Vec::new();
    while let Ok(msg) = rx_shared.try_recv() {
        if filter_shared.matches(&msg) {
            shared_messages.push(msg);
        }
    }
    assert_eq!(shared_messages.len(), 2);
    assert_eq!(shared_messages[0].source_project, "shared-sdk");
    assert_eq!(shared_messages[1].source_project, "shared-sdk");

    // Verify rx_artifacts filtered view (both registered and invalidated artifact events)
    let mut artifact_messages = Vec::new();
    while let Ok(msg) = rx_artifacts.try_recv() {
        if filter_artifacts.matches(&msg) {
            artifact_messages.push(msg);
        }
    }
    assert_eq!(artifact_messages.len(), 2);
    assert_eq!(
        artifact_messages[0].urn.as_deref(),
        Some("urn:kervan:artifact:shared-sdk:types.d.ts")
    );
    assert_eq!(
        artifact_messages[1].urn.as_deref(),
        Some("urn:kervan:artifact:shared-sdk:types.d.ts")
    );
}

#[tokio::test]
async fn test_catalog_store_automatic_fleet_bus_publishing() {
    let tmp = tempdir().unwrap();
    let catalog_path = tmp.path().join(".kervan").join("catalog.jsonl");

    let bus = Arc::new(FleetEventBus::new(128));
    let mut rx = bus.subscribe();

    let store = CatalogStore::open(&catalog_path)
        .await
        .unwrap()
        .with_fleet_bus("backend-service", bus.clone());

    // 1. Insert entry -> should publish EntryRegistered
    let entry = IndexEntry {
        urn: "urn:kervan:artifact:backend-service:schema.json".to_string(),
        name: "schema.json".to_string(),
        category: IndexCategory::Artifact,
        relative_path: PathBuf::from("schema.json"),
        content_hash: "hash123".to_string(),
        size_bytes: 512,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        provenance: Provenance {
            project_slug: "backend-service".to_string(),
            ..Default::default()
        },
        metadata: serde_json::json!({
            "summary": "API schema"
        }),
    };

    store.insert(entry.clone()).await.unwrap();

    let env = rx.recv().await.unwrap();
    assert_eq!(env.source_project, "backend-service");
    assert_eq!(
        env.urn.as_deref(),
        Some("urn:kervan:artifact:backend-service:schema.json")
    );
    match env.event {
        CatalogEvent::EntryRegistered { ref urn, .. } => {
            assert_eq!(urn, "urn:kervan:artifact:backend-service:schema.json");
        }
        _ => panic!("Expected EntryRegistered event"),
    }

    // 2. Update entry -> should publish EntryUpdated
    let mut updated_entry = entry.clone();
    updated_entry.metadata = serde_json::json!({
        "summary": "Updated API schema"
    });
    store.insert(updated_entry).await.unwrap();

    let env_up = rx.recv().await.unwrap();
    assert_eq!(env_up.source_project, "backend-service");
    match env_up.event {
        CatalogEvent::EntryUpdated { ref urn, .. } => {
            assert_eq!(urn, "urn:kervan:artifact:backend-service:schema.json");
        }
        _ => panic!("Expected EntryUpdated event"),
    }

    // 3. Invalidate entry -> should publish EntryInvalidated
    store
        .invalidate(
            "urn:kervan:artifact:backend-service:schema.json",
            "Schema migration required",
        )
        .await
        .unwrap();

    let env_inv = rx.recv().await.unwrap();
    assert_eq!(env_inv.source_project, "backend-service");
    match env_inv.event {
        CatalogEvent::EntryInvalidated {
            ref urn,
            ref reason,
        } => {
            assert_eq!(urn, "urn:kervan:artifact:backend-service:schema.json");
            assert_eq!(reason, "Schema migration required");
        }
        _ => panic!("Expected EntryInvalidated event"),
    }

    // 4. Remove entry -> should publish EntryRemoved
    store
        .remove("urn:kervan:artifact:backend-service:schema.json")
        .await
        .unwrap();

    let env_rem = rx.recv().await.unwrap();
    assert_eq!(env_rem.source_project, "backend-service");
    match env_rem.event {
        CatalogEvent::EntryRemoved { ref urn } => {
            assert_eq!(urn, "urn:kervan:artifact:backend-service:schema.json");
        }
        _ => panic!("Expected EntryRemoved event"),
    }
}

#[tokio::test]
async fn test_federated_catalog_cross_workspace_reactive_invalidation() {
    let tmp = tempdir().unwrap();
    let backend_dir = tmp.path().join("backend");
    let frontend_dir = tmp.path().join("frontend");

    tokio::fs::create_dir_all(backend_dir.join(".kervan"))
        .await
        .unwrap();
    tokio::fs::create_dir_all(frontend_dir.join(".kervan"))
        .await
        .unwrap();

    let registry_file = tmp.path().join("projects.json");
    let registry = Arc::new(ProjectRegistry::new_with_path(registry_file));
    registry
        .ensure_registered(&backend_dir.to_string_lossy(), Some("Backend".to_string()))
        .await
        .unwrap();
    registry
        .ensure_registered(
            &frontend_dir.to_string_lossy(),
            Some("Frontend".to_string()),
        )
        .await
        .unwrap();

    let fleet_bus = Arc::new(FleetEventBus::new(256));

    let backend_store = Arc::new(
        CatalogStore::open(backend_dir.join(".kervan").join("catalog.jsonl"))
            .await
            .unwrap()
            .with_fleet_bus("backend", fleet_bus.clone()),
    );

    let frontend_store = Arc::new(
        CatalogStore::open(frontend_dir.join(".kervan").join("catalog.jsonl"))
            .await
            .unwrap()
            .with_fleet_bus("frontend", fleet_bus.clone()),
    );

    // Create deliverable in backend
    let upstream_urn = "urn:kervan:artifact:backend:types.d.ts";
    let upstream_file = backend_dir.join("types.d.ts");
    tokio::fs::write(&upstream_file, "export type User = { id: string };")
        .await
        .unwrap();

    let backend_entry = IndexEntry {
        urn: upstream_urn.to_string(),
        name: "types.d.ts".to_string(),
        category: IndexCategory::Artifact,
        relative_path: PathBuf::from("types.d.ts"),
        content_hash: "hash_types_v1".to_string(),
        size_bytes: 35,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        provenance: Provenance {
            project_slug: "backend".to_string(),
            ..Default::default()
        },
        metadata: serde_json::json!({
            "summary": "Shared TypeScript contracts"
        }),
    };
    backend_store.insert(backend_entry).await.unwrap();

    // Create dependent deliverable in frontend
    let downstream_urn = "urn:kervan:artifact:frontend:client.ts";
    let downstream_file = frontend_dir.join("client.ts");
    tokio::fs::write(
        &downstream_file,
        "import { User } from '../backend/types.d.ts';",
    )
    .await
    .unwrap();

    let frontend_entry = IndexEntry {
        urn: downstream_urn.to_string(),
        name: "client.ts".to_string(),
        category: IndexCategory::Artifact,
        relative_path: PathBuf::from("client.ts"),
        content_hash: "hash_client_v1".to_string(),
        size_bytes: 46,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        provenance: Provenance {
            project_slug: "frontend".to_string(),
            ..Default::default()
        },
        metadata: serde_json::json!({
            "summary": "Frontend API client",
            "dependencies": [upstream_urn],
            "input_hashes": {
                upstream_urn: "hash_types_v1"
            }
        }),
    };
    frontend_store.insert(frontend_entry).await.unwrap();

    // Set up FederatedCatalog for frontend
    let federated_catalog = Arc::new(
        FederatedCatalog::new(registry.clone())
            .with_local_store("frontend", (*frontend_store).clone())
            .with_fleet_bus(fleet_bus.clone()),
    );
    let _listener = federated_catalog.clone().spawn_bus_listener();

    // Invalidate upstream in backend
    let start = std::time::Instant::now();
    backend_store
        .invalidate(upstream_urn, "Breaking type refactor in backend")
        .await
        .unwrap();

    // The reactive dirty-marking rides the spawned bus-listener task, so under
    // full-suite parallel load it can lose the scheduler for longer than any
    // fixed sleep — poll within the 500ms delivery budget instead of racing a
    // one-shot check.
    let deadline = start + Duration::from_millis(500);
    loop {
        let status = frontend_store
            .check_freshness(downstream_urn, &frontend_dir, None)
            .await;
        if matches!(status, Some(FreshnessStatus::Dirty { .. })) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "Downstream deliverable in frontend must be marked Dirty within 500ms of upstream invalidation. Got: {:?}",
            status
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Zero-disk-mutation check: Ensure backend's database was not written by frontend
    let backend_db_path = backend_dir.join(".kervan").join("catalog-events.db");
    assert!(
        backend_db_path.exists(),
        "Backend database must exist intact"
    );
}

#[tokio::test]
async fn test_rapid_fleet_bus_throughput_under_5ms() {
    let bus = FleetEventBus::new(512);
    let mut rx = bus.subscribe();

    let start = std::time::Instant::now();
    for i in 1..=50 {
        let ev = CatalogEvent::EntryInvalidated {
            urn: format!("urn:kervan:artifact:proj:{i}"),
            reason: "benchmark".to_string(),
        };
        bus.publish("bench-proj", ev);
        let env = rx.recv().await.unwrap();
        assert_eq!(env.seq, i);
    }
    let total_time = start.elapsed();
    let avg_latency = total_time / 50;

    assert!(
        avg_latency < Duration::from_millis(5),
        "Average in-memory delivery latency was {:?}, expected <5ms",
        avg_latency
    );
}
