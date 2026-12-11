//! Partial-failure contract of `MeshStack::start` (#960): disabled mesh
//! or a missing identity/registry pair yields no stack. The `Some`
//! paths (bind failure, discovery failure) need live sockets and are
//! covered by the mesh integration suites exercising the same types.

use std::path::Path;
use std::sync::Arc;

use kervan_core::api::protocol::ApiClientConfig;
use kervan_core::api::unified::UnifiedClient;
use kervan_core::config::MeshConfig;
use kervan_core::engine::catalog::FleetEventBus;
use kervan_core::engine::kit::HeadlessEngineKit;
use kervan_core::engine::memory::MemoryStore;
use kervan_core::engine::projects::ProjectRegistry;
use kervan_core::engine::wake::WakeManager;
use kervan_core::mesh::{MeshStack, MeshStackDeps, NodeIdentity, PeerRegistry};
use tempfile::TempDir;

fn deps(
    dir: &Path,
    enabled: bool,
    identity: Option<NodeIdentity>,
    registry: Option<PeerRegistry>,
) -> MeshStackDeps {
    MeshStackDeps {
        config: MeshConfig {
            enabled,
            ..MeshConfig::default()
        },
        wire_secrets: Vec::new(),
        identity,
        registry,
        api_client: Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
            api_key: "test-key".to_string(),
            base_url: None,
            max_retries: None,
            api_path: None,
        })),
        kit: HeadlessEngineKit::for_test(),
        subagent_tools: Vec::new(),
        project_registry: Arc::new(ProjectRegistry::new_with_path(dir.join("projects.json"))),
        fleet_event_bus: Arc::new(FleetEventBus::new(64)),
        wake_manager: Arc::new(WakeManager::new_with_path(dir.join("wake.json"))),
        memory_store: Arc::new(MemoryStore::load_with_path(dir.join("memory.jsonl"))),
        scatter: None,
    }
}

#[tokio::test]
async fn disabled_mesh_yields_no_stack() {
    let dir = TempDir::new().unwrap();
    let stack = MeshStack::start(deps(dir.path(), false, None, None)).await;
    assert!(stack.is_none());
}

#[tokio::test]
async fn enabled_mesh_without_identity_yields_no_stack() {
    let dir = TempDir::new().unwrap();
    let registry = PeerRegistry::load_or_create(dir.path().join("mesh_peers.json")).unwrap();
    let stack = MeshStack::start(deps(dir.path(), true, None, Some(registry))).await;
    assert!(stack.is_none());
}

#[tokio::test]
async fn enabled_mesh_without_registry_yields_no_stack() {
    let dir = TempDir::new().unwrap();
    let identity = NodeIdentity::generate(Some("stack-test".to_string()));
    let stack = MeshStack::start(deps(dir.path(), true, Some(identity), None)).await;
    assert!(stack.is_none());
}
