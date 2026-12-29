// Issue #222 acceptance: the interactive TeamTool parser must thread inline
// `agents[].deliverables` into the same `SubAgent` field the spec routes
// deserialize, so an inline dispatch gets the SAME CAS publication +
// sha-anchored catalog registration as a spec-file dispatch (#208/#180).
//
// Hermetic paired-node fixture over the PRODUCTION mesh stack (TCP, Noise XX,
// Stream 0x05 dispatch, Stream 0x06 CAS return leg, Ed25519 attestation — no
// test dispatcher anywhere on the path), mirroring the #208 pattern in
// provenance_federation_tests.rs. The caller side is a REAL `TeamTool::call`
// with the kit's late-bound mesh handles; the executor side runs a scripted
// SubagentRunner seam (no LLM backend). Topology is the production
// outbound-first shape: the executor dials the caller, the caller's dispatch
// rides that established session.

use async_trait::async_trait;
use kervan_core::api::protocol::ApiClientConfig;
use kervan_core::api::unified::UnifiedClient;
use kervan_core::engine::catalog::store::{
    CatalogStore, PERSPECTIVE_LANDING, PERSPECTIVE_PUBLISHER,
};
use kervan_core::engine::team::execute_remote_subagent;
use kervan_core::engine::team::executor::TeamError;
use kervan_core::engine::team::policy::{AgentResult, AgentUsage};
use kervan_core::engine::team::remote::RemoteNodeCapability;
use kervan_core::engine::team::remote_dispatch::RemoteSubagentDispatch;
use kervan_core::engine::team::types::SubAgent;
use kervan_core::mesh::bridge::MeshSubscriptionFilter;
use kervan_core::mesh::cas::{CasServeHandler, CasStore, CAS_MAX_TRANSFER_BYTES};
use kervan_core::mesh::transport::MeshClient;
use kervan_core::mesh::{
    HandshakeOutcome, MeshPeer, MeshStreamRouter, MeshToolDispatcher, MeshTransportServer,
    MeshWorker, NodeIdentity, PeerRegistry, TrustTier, WireScrubber,
};
use kervan_core::tools::builtins::subagent_task::{
    SubagentRunSpec, SubagentRunner, SubagentTaskTool,
};
use kervan_core::tools::builtins::team_tool::TeamTool;
use kervan_core::tools::trait_def::{ProgressSender, Tool, ToolContext};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tempfile::TempDir;
use tokio::sync::{watch, RwLock};

const ARTIFACT_BYTES: &[u8] = b"inline teamtool deliverable: same bytes, same sha, both routes";

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

// ---------------------------------------------------------------------------
// Scripted execution seam: writes the declared deliverable into the
// ephemeral exec dir the subagent_task tool created, and records invocations
// so a test can prove the remote run actually happened.
// ---------------------------------------------------------------------------

struct RecordingRunner {
    runs: StdMutex<Vec<String>>,
}

impl RecordingRunner {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            runs: StdMutex::new(Vec::new()),
        })
    }
    fn run_count(&self) -> usize {
        self.runs.lock().unwrap().len()
    }
}

#[async_trait]
impl SubagentRunner for RecordingRunner {
    async fn run(
        &self,
        spec: SubagentRunSpec,
        _abort_rx: watch::Receiver<bool>,
    ) -> Result<AgentResult, TeamError> {
        self.runs.lock().unwrap().push(spec.agent_id.clone());
        let dest = spec.cwd.join("out/report.md");
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, ARTIFACT_BYTES).unwrap();
        let mut result = AgentResult::success(&spec.agent_id, "report written".to_string());
        result.usage = Some(AgentUsage {
            input_tokens: 10,
            output_tokens: 5,
            cache_creation_tokens: None,
            cache_read_tokens: None,
        });
        Ok(result)
    }
}

// ---------------------------------------------------------------------------
// Two-node harness (mirrors the daemon wiring)
// ---------------------------------------------------------------------------

struct FixtureNode {
    _dir: TempDir,
    identity: NodeIdentity,
    server: Arc<MeshTransportServer>,
    router: Arc<MeshStreamRouter>,
    registry: Arc<RwLock<PeerRegistry>>,
    catalog: Arc<CatalogStore>,
    workspace: PathBuf,
    cas_dir: PathBuf,
}

async fn start_node(
    identity: NodeIdentity,
    pre_pin: impl FnOnce(&mut PeerRegistry),
    runner: Option<Arc<RecordingRunner>>,
) -> FixtureNode {
    let dir = TempDir::new().unwrap();
    let mut registry = PeerRegistry::load_or_create(dir.path().join("peers.json")).unwrap();
    pre_pin(&mut registry);
    let registry_lock = Arc::new(RwLock::new(registry.clone()));
    let sandbox = dir.path().join("sandbox");
    std::fs::create_dir_all(&sandbox).unwrap();

    // The workspace carries its own .kervan catalog (production shape): the
    // TeamTool target-cwd resolution keeps this exact store instead of
    // opening a second one for the dispatch workspace.
    let workspace = dir.path().join("proj-x");
    std::fs::create_dir_all(workspace.join(".kervan")).unwrap();
    let catalog = Arc::new(
        CatalogStore::open(workspace.join(".kervan").join("catalog-events.db"))
            .await
            .unwrap(),
    );

    let cas_dir = dir.path().join("cas");
    let cas_store = Arc::new(CasStore::new(&cas_dir).unwrap());
    let worker = match runner {
        Some(r) => {
            let w = Arc::new(MeshWorker::new(identity.clone(), Some(sandbox.clone())));
            let tool = SubagentTaskTool::with_runner(r, None);
            w.register_tool(Arc::new(tool) as Arc<dyn kervan_core::tools::trait_def::Tool>)
                .await;
            // Publisher-side CAS + catalog: manifest-declared publications land
            // in this node's store and register the publisher viewpoint.
            w.set_cas_store(Arc::clone(&cas_store));
            w.set_catalog_store((*catalog).clone());
            Some(w)
        }
        None => None,
    };

    let router = MeshStreamRouter::new(
        identity.clone(),
        Arc::clone(&registry_lock),
        worker,
        Some(sandbox.clone()),
    );
    // Stream 0x06 CAS leg on every node: the executor SERVES cached artifacts,
    // the caller FETCHES into its own store through this slot.
    let cas_serve = CasServeHandler::from_store(Arc::clone(&cas_store));
    router
        .set_cas_leg(cas_store, cas_serve, CAS_MAX_TRANSFER_BYTES)
        .await;

    let cfg = kervan_core::config::MeshConfig {
        bind_addr: "127.0.0.1".to_string(),
        listen_port: 0,
        ..Default::default()
    };
    let server = MeshTransportServer::start(
        identity.clone(),
        registry,
        &cfg,
        Arc::new(WireScrubber::new(&[])),
    )
    .await
    .unwrap();
    server.set_stream_router(router.clone()).await;

    FixtureNode {
        _dir: dir,
        identity,
        server: Arc::new(server),
        router,
        registry: registry_lock,
        catalog,
        workspace,
        cas_dir,
    }
}

fn pin_record(registry: &mut PeerRegistry, peer: &NodeIdentity, grants: Vec<String>) {
    let record = MeshPeer {
        node_id: peer.node_id.clone(),
        node_urn: peer.node_urn.clone(),
        alias: peer.alias.clone(),
        public_key_base64: peer.public_key_base64.clone(),
        // Pinned at the inbound-execution minimum: `MIN_INBOUND_EXECUTION_TIER`
        // is Director, so a Worker pin is refused before dispatch. The refusal
        // path has its own router tests; these fixtures are about publication.
        trust_tier: TrustTier::Director,
        endpoints: vec![],
        first_seen_at: 100,
        last_seen_at: 100,
        pinned_at: 100,
        allowed_projects: grants,
        last_seen_seq: 0,
    };
    registry.pin_peer(record).unwrap();
}

/// Production outbound-first topology: the executor dials the caller, so the
/// caller's server holds an established session (reachability verdict) and
/// both routers multiplex over the same Noise connection (Stream 0x05 riding).
async fn dial_executor_to_caller(executor: &FixtureNode, caller: &FixtureNode) {
    let endpoint = caller.server.local_addr.to_string();
    let (outcome, stream) = MeshClient::connect_stream(
        &endpoint,
        &executor.identity,
        Arc::clone(&executor.registry),
    )
    .await
    .expect("executor→caller handshake succeeds");
    let (session, stream) = match (outcome, stream) {
        (HandshakeOutcome::Established(s), Some(st)) => (s, st),
        _ => panic!("executor→caller dial must establish a zero-touch session"),
    };
    // Wait until the responder-side router attach lands before dispatching.
    let start_wait = std::time::Instant::now();
    let exec_id = executor.identity.node_id.clone();
    while !caller.router.is_connected(&exec_id).await {
        if start_wait.elapsed() > Duration::from_secs(5) {
            panic!("timed out waiting for caller router to register executor connection");
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    executor
        .router
        .attach(
            caller.identity.node_id.clone(),
            Arc::new(session),
            stream,
            MeshSubscriptionFilter::all(),
        )
        .await;
}

fn make_api_client() -> Arc<UnifiedClient> {
    Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
        api_key: "test-key".to_string(),
        base_url: None,
        api_path: None,
    }))
}

struct NoopProgress;
#[async_trait::async_trait]
impl ProgressSender for NoopProgress {
    async fn send_progress(&self, _tool_use_id: &str, _data: serde_json::Value) {}
}

/// Builds the caller-side TeamTool over the kit's late-bound mesh handles:
/// peers registry, transport server (reachability + session riding), mesh
/// dispatcher, and the node-local catalog sink for the CAS return leg.
fn teamtool_for_caller(caller: &FixtureNode) -> TeamTool {
    let mut kit = kervan_core::engine::kit::HeadlessEngineKit::for_test();
    kit.catalog = Some(Arc::clone(&caller.catalog));
    // Option B (#960/#1077): bind the whole stack once; peers derive
    // from the server's registry (the same Arc as caller.registry).
    // The 30 s-timeout dispatcher stays a test override — derivation
    // would wrap the router with the default timeout.
    let stack = Arc::new(kervan_core::mesh::MeshStack::for_test(
        Some(Arc::clone(&caller.server)),
        None,
        None,
        Some(Arc::clone(&caller.router)),
    ));
    kit.mesh.bind_stack(Some(stack));
    kit.mesh.set_remote_dispatcher(Some(Arc::new(
        MeshToolDispatcher::new(Arc::clone(&caller.router)).with_timeout(Duration::from_secs(30)),
    )));
    TeamTool::new_with_full_tools(make_api_client(), vec![], kit)
}

fn tool_context(cwd: PathBuf) -> ToolContext {
    let (_tx, rx) = watch::channel(false);
    ToolContext {
        cwd,
        model: "test-model".to_string(),
        abort_signal: Arc::new(rx),
        file_cache: None,
        tool_result_store: None,
        context_window: 200_000,
        auto_compact_threshold_ratio: 0.7,
        locality: Default::default(),
        caller_node_urn: None,
    }
}

fn executor_capability(executor: &FixtureNode) -> RemoteNodeCapability {
    RemoteNodeCapability::new(
        executor.identity.node_id.clone(),
        executor.identity.node_urn.clone(),
        executor.identity.alias.clone(),
        vec![],
    )
    .with_trust_tier(TrustTier::Worker)
    .with_allowed_projects(vec!["*".to_string()])
}

/// The exact post-run state BOTH routes must converge on: one publisher entry
/// on the executor, one landing entry on the caller, both sha-anchored with
/// the VERIFIED digest and origin-stamped with the producing node's URN, and
/// the artifact bytes landed intact in the caller's workspace.
async fn assert_registered_manifest_state(executor: &FixtureNode, caller: &FixtureNode) {
    let sha = sha256_hex(ARTIFACT_BYTES);

    let on_publisher = executor.catalog.find_by_sha(&sha).await;
    assert_eq!(
        on_publisher.len(),
        1,
        "publisher entry on A: {on_publisher:?}"
    );
    assert_eq!(
        on_publisher[0].content_hash, sha,
        "content_sha256 anchoring"
    );
    assert_eq!(
        on_publisher[0]
            .metadata
            .get("perspective")
            .and_then(|v| v.as_str()),
        Some(PERSPECTIVE_PUBLISHER),
        "A's entry must be the publisher viewpoint"
    );
    assert_eq!(
        on_publisher[0]
            .metadata
            .get("origin_node")
            .and_then(|v| v.as_str()),
        Some(executor.identity.node_urn.as_str()),
        "origin on A is the producing node itself"
    );

    let on_lander = caller.catalog.find_by_sha(&sha).await;
    assert_eq!(on_lander.len(), 1, "landing entry on B: {on_lander:?}");
    assert_eq!(on_lander[0].content_hash, sha, "content_sha256 anchoring");
    assert_eq!(
        on_lander[0]
            .metadata
            .get("perspective")
            .and_then(|v| v.as_str()),
        Some(PERSPECTIVE_LANDING),
        "B's entry must be the landing viewpoint"
    );
    assert_eq!(
        on_lander[0]
            .metadata
            .get("origin_node")
            .and_then(|v| v.as_str()),
        Some(executor.identity.node_urn.as_str()),
        "origin on B is still the producing node A"
    );

    let landed = std::fs::read(caller.workspace.join("out/report.md")).unwrap();
    assert_eq!(landed, ARTIFACT_BYTES, "the bytes landed on B intact");
}

async fn setup_pair(runner: Arc<RecordingRunner>) -> (FixtureNode, FixtureNode) {
    let caller_id = NodeIdentity::generate(Some("caller-node".to_string()));
    let executor_id = NodeIdentity::generate(Some("executor-node".to_string()));

    // Executor first (worker side): the caller is pre-pinned with wildcard
    // project grants so the CAS serve tenant gate resolves any artifact URN.
    let executor = start_node(
        executor_id,
        |reg| pin_record(reg, &caller_id, vec!["*".to_string()]),
        Some(runner),
    )
    .await;
    let caller = start_node(
        caller_id,
        |reg| pin_record(reg, &executor.identity, vec!["*".to_string()]),
        None,
    )
    .await;
    dial_executor_to_caller(&executor, &caller).await;
    (caller, executor)
}

// ---------------------------------------------------------------------------
// Acceptance 1: inline TeamTool dispatch with agents[].deliverables produces
// the SAME CAS manifest + catalog registration as the spec-file route.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn inline_teamtool_deliverables_publish_cas_manifest() {
    let runner = RecordingRunner::new();
    let (caller, executor) = setup_pair(runner.clone()).await;

    // --- Route 1: the interactive TeamTool parser (inline agents list) ---
    let tool = teamtool_for_caller(&caller);
    let ctx = tool_context(caller.workspace.clone());
    let input = serde_json::json!({
        "task": "produce the fleet report inline",
        "mode": "parallel",
        "agents": [{
            "id": "publisher",
            "role": "Publisher",
            "prompt": "write out/report.md",
            "node_affinity": executor.identity.alias,
            "deliverables": ["out/report.md"]
        }]
    });
    let res = tool.call(input, &ctx, &NoopProgress).await.unwrap();
    assert!(!res.is_error, "inline run must succeed: {:?}", res.data);
    assert_eq!(
        res.data.get("success").and_then(|v| v.as_bool()),
        Some(true),
        "team result must be successful: {:?}",
        res.data
    );
    assert_eq!(runner.run_count(), 1, "the remote run must have executed");

    // The inline route alone must have produced the full manifest state.
    assert_registered_manifest_state(&executor, &caller).await;

    // --- Route 2: the spec-file route (serde deserialization, the path the
    // kervan-team spec / teamSpawnAndRun team object take) must converge on the
    // SAME state — same content_sha256, origin_node, and perspectives, with
    // no additional entries (sha-keyed upsert refreshes, never duplicates). ---
    let spec_agent: SubAgent = serde_json::from_value(serde_json::json!({
        "id": "publisher",
        "name": "Publisher",
        "prompt": "write out/report.md",
        "deliverables": ["out/report.md"]
    }))
    .expect("spec route deserializes the agent");
    assert_eq!(
        spec_agent.deliverables,
        vec!["out/report.md".to_string()],
        "the spec route carries the same field"
    );

    let peer = executor_capability(&executor);
    let (abort_tx, abort_rx) = watch::channel(false);
    let result = execute_remote_subagent(RemoteSubagentDispatch {
        dispatcher: Arc::new(
            MeshToolDispatcher::new(Arc::clone(&caller.router))
                .with_timeout(Duration::from_secs(30)),
        ),
        peer: &peer,
        verifying_key: &executor.identity.verifying_key().unwrap(),
        agent: &spec_agent,
        prompt: "write out/report.md",
        role: Some("Publisher"),
        team_task: Some("produce the fleet report inline"),
        session_id: "team-222-publisher",
        team_id: "team-222",
        model: "test-model",
        cwd: caller.workspace.to_string_lossy().as_ref(),
        project_slug: "proj-x",
        isolate_worktrees: false,
        base_ref: None,
        target_branch: None,
        policy: None,
        deliverables: spec_agent.deliverables.clone(),
        catalog: Some(Arc::clone(&caller.catalog)),
        trust_scope: kervan_core::engine::trust::TrustScopeStatus::Unchecked,
        abort_rx,
    })
    .await
    .expect("spec-route dispatch with CAS deliverables succeeds");
    assert!(
        result.success,
        "the spec-route run must succeed: {result:?}"
    );
    abort_tx.send(true).ok();

    // Byte-stable convergence: the spec route landed on EXACTLY the state the
    // inline route produced — one sha, both perspectives, same origin.
    assert_registered_manifest_state(&executor, &caller).await;
}

// ---------------------------------------------------------------------------
// Acceptance 2: absent field → no manifest, byte-stable current behavior.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn inline_teamtool_without_deliverables_no_publication() {
    let runner = RecordingRunner::new();
    let (caller, executor) = setup_pair(runner.clone()).await;

    let tool = teamtool_for_caller(&caller);
    let ctx = tool_context(caller.workspace.clone());
    // Same shape as acceptance 1 minus the deliverables list.
    let input = serde_json::json!({
        "task": "produce the fleet report inline",
        "mode": "parallel",
        "agents": [{
            "id": "publisher",
            "role": "Publisher",
            "prompt": "write out/report.md",
            "node_affinity": executor.identity.alias
        }]
    });
    let res = tool.call(input, &ctx, &NoopProgress).await.unwrap();
    assert!(!res.is_error, "the run itself must succeed: {:?}", res.data);
    assert_eq!(runner.run_count(), 1, "the remote run must have executed");

    // No publication anywhere: no CAS blobs on the executor, no catalog
    // entries on either node, nothing landed in the caller's workspace.
    assert!(
        caller
            .catalog
            .find_by_sha(&sha256_hex(ARTIFACT_BYTES))
            .await
            .is_empty(),
        "caller catalog must hold no landing entry"
    );
    assert!(
        executor
            .catalog
            .find_by_sha(&sha256_hex(ARTIFACT_BYTES))
            .await
            .is_empty(),
        "executor catalog must hold no publisher entry"
    );
    assert!(
        !caller.workspace.join("out/report.md").exists(),
        "nothing may land in the caller's workspace"
    );
    let cas_blobs = std::fs::read_dir(&caller.cas_dir)
        .map(|entries| entries.count())
        .unwrap_or(0);
    assert_eq!(cas_blobs, 0, "the executor CAS store must stay empty");
}
