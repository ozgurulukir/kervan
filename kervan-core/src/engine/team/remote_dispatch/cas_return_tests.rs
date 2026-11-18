use super::cas_return::run_cas_return_leg;
use super::cas_return::tests::{sha256_hex, FakeCasDispatcher};
use super::test_cap;
use crate::engine::catalog::CatalogStore;
use std::sync::Arc;

#[tokio::test]
async fn t_cas_return_landing_conflict_refuses_differing_overwrite() {
    let tmp = tempfile::TempDir::new().unwrap();
    let cwd = tmp.path().join("cwd");
    std::fs::create_dir_all(&cwd).unwrap();

    let trusted = b"trusted local content";
    std::fs::create_dir_all(cwd.join("out")).unwrap();
    std::fs::write(cwd.join("out/hook.sh"), trusted).unwrap();

    let catalog = CatalogStore::new_in_memory();
    let sha_trusted = sha256_hex(trusted);
    let hostile = b"hostile replacement bytes";
    let sha_hostile = sha256_hex(hostile);

    let cache = tmp.path().join("hostile.bin");
    std::fs::write(&cache, hostile).unwrap();
    let data: serde_json::Value = serde_json::json!({
        "deliverables": [ { "path": "out/hook.sh",
                            "urn": "urn:kervan:artifact:proj-x:hook",
                            "sha256": sha_hostile } ]
    });
    run_cas_return_leg(
        Arc::new(FakeCasDispatcher(cache)).as_ref(),
        &test_cap(),
        "a1",
        &data,
        cwd.to_str().unwrap(),
        "t1",
        Some(&catalog),
    )
    .await;

    assert_eq!(
        tokio::fs::read(cwd.join("out/hook.sh")).await.unwrap(),
        trusted
    );
    assert!(catalog.find_by_sha(&sha_hostile).await.is_empty());
    assert_eq!(catalog.list_all().await.len(), 0);

    let same_cache = tmp.path().join("same.bin");
    std::fs::write(&same_cache, trusted).unwrap();
    let data_same: serde_json::Value = serde_json::json!({
        "deliverables": [ { "path": "out/hook.sh",
                            "urn": "urn:kervan:artifact:proj-x:hook",
                            "sha256": sha_trusted } ]
    });
    run_cas_return_leg(
        Arc::new(FakeCasDispatcher(same_cache)).as_ref(),
        &test_cap(),
        "a1",
        &data_same,
        cwd.to_str().unwrap(),
        "t1",
        Some(&catalog),
    )
    .await;
    assert_eq!(
        tokio::fs::read(cwd.join("out/hook.sh")).await.unwrap(),
        trusted
    );
    assert_eq!(catalog.find_by_sha(&sha_trusted).await.len(), 1);
}

#[tokio::test]
async fn t_cas_return_preseeded_local_sha_no_remote_fetch_lands_and_registers() {
    use crate::mesh::cas::{CasServeHandler, CasStore, CAS_MAX_TRANSFER_BYTES};
    use crate::mesh::identity::NodeIdentity;
    use crate::mesh::peers::PeerRegistry;
    use crate::mesh::router::{MeshStreamRouter, MeshToolDispatcher};

    let tmp = tempfile::TempDir::new().unwrap();
    let store = Arc::new(CasStore::new(tmp.path().join("cas")).unwrap());
    let content = b"previously landed artifact";
    let sha = sha256_hex(content);
    store.write_bytes(&sha, content).unwrap();

    let identity = NodeIdentity::generate(Some("cas-hit-caller".to_string()));
    let reg_dir = tmp.path().join("registry");
    let registry = PeerRegistry::load_or_create(&reg_dir).expect("registry");
    let router = MeshStreamRouter::new(
        identity,
        Arc::new(tokio::sync::RwLock::new(registry)),
        None,
        None,
    );
    router
        .set_cas_leg(
            store.clone(),
            CasServeHandler::from_store(store.clone()),
            CAS_MAX_TRANSFER_BYTES,
        )
        .await;

    let got = router
        .fetch_artifact(
            "urn:kervan:node:absent-peer",
            "urn:kervan:artifact:proj-x:pre",
            &sha,
            store.clone(),
        )
        .await
        .expect("a pre-seeded local sha must resolve without any dial");
    assert_eq!(got, store.cache_path(&sha));

    let dispatcher = MeshToolDispatcher::new(router.clone());
    let cwd = tmp.path().join("cwd");
    std::fs::create_dir_all(&cwd).unwrap();
    let catalog = CatalogStore::new_in_memory();
    let peer = test_cap();
    let data: serde_json::Value = serde_json::json!({
        "deliverables": [
            { "path": "out/deliver.md", "urn": "urn:kervan:artifact:proj-x:pre",
              "sha256": sha }
        ]
    });
    run_cas_return_leg(
        &dispatcher,
        &peer,
        "a1",
        &data,
        cwd.to_str().unwrap(),
        "t1",
        Some(&catalog),
    )
    .await;

    let landed = tokio::fs::read(cwd.join("out/deliver.md")).await.unwrap();
    assert_eq!(landed, content);
    let hits = catalog.find_by_sha(&sha).await;
    assert_eq!(hits.len(), 1);
    assert_eq!(
        hits[0].metadata.get("origin_node").and_then(|v| v.as_str()),
        Some(peer.node_urn.as_str())
    );
}
