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

/// (#960) `bind_stack` binds every handle derived from a live stack
/// onto a pre-bind kit clone, with `peers` being the server's own
/// registry Arc (identity, not a copy) so dispatch reads and registry
/// reloads cannot diverge. Loopback + ephemeral port + discovery off
/// keep the test hermetic.
#[tokio::test]
async fn bind_stack_binds_full_stack_handles() {
    let dir = TempDir::new().unwrap();
    let identity = NodeIdentity::generate(Some("bind-test".to_string()));
    let registry = PeerRegistry::load_or_create(dir.path().join("mesh_peers.json")).unwrap();
    let mut d = deps(dir.path(), true, Some(identity), Some(registry));
    d.config.bind_addr = "127.0.0.1".to_string();
    d.config.listen_port = 0;
    d.config.discovery_enabled = false;
    d.config.remote_worktree_base =
        Some(dir.path().join("worktrees").to_string_lossy().into_owned());
    let stack = MeshStack::start(d)
        .await
        .expect("enabled stack with identity+registry starts");

    let kit = HeadlessEngineKit::for_test();
    let clone = kit.clone();
    kit.mesh.bind_stack(Some(Arc::clone(&stack)));

    assert!(clone.mesh.server().is_some(), "server bound");
    assert!(clone.mesh.peers().is_some(), "peers bound");
    assert!(clone.mesh.remote_dispatcher().is_some(), "dispatcher bound");
    // (#1077) Discovery binding is asserted against the stack, not
    // assumed: whatever the stack carries (manager constructed even
    // with discovery disabled), the clone derives the same slot.
    assert_eq!(
        clone.mesh.discovery().is_some(),
        stack.discovery().is_some(),
        "discovery derivation must mirror the stack"
    );
    if let Some(disc) = stack.discovery() {
        assert!(Arc::ptr_eq(&clone.mesh.discovery().unwrap(), disc));
    }
    let server = stack.server().expect("stack has a server");
    assert!(
        Arc::ptr_eq(&clone.mesh.peers().unwrap(), &server.state.registry),
        "peers must be the server's own registry Arc"
    );
}
