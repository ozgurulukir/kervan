// Cross-Host Team Dispatch Wire Tests (issue #77 acceptance):
// two in-process mesh servers exchange a team sub-agent task over Stream 0x05
// through the production MeshToolDispatcher/stream-router pair — no test
// dispatcher on the dispatch path. The executing node's local agent loop is a
// scripted runner seam (no LLM backend); everything else is real: TCP,
// Noise XX, framing, stream multiplexing, call-id correlation, Ed25519
// attestation, tenant boundaries, and Stream 0x07 abort propagation.

use async_trait::async_trait;
use kervan_core::engine::team::executor::TeamError;
use kervan_core::engine::team::policy::{AgentResult, AgentUsage};
use kervan_core::engine::team::remote::RemoteNodeCapability;
use kervan_core::engine::team::remote_dispatch::RemoteSubagentDispatch;
use kervan_core::engine::team::types::SubAgent;
use kervan_core::engine::team::{execute_remote_subagent, MAX_REMOTE_PROMPT_BYTES};
use kervan_core::mesh::{
    MeshPeer, MeshStreamRouter, MeshToolDispatcher, MeshTransportServer, MeshWorker, NodeIdentity,
    PeerRegistry, TrustTier, WireScrubber,
};
use kervan_core::tools::builtins::subagent_task::{
    SubagentRunSpec, SubagentRunner, SubagentTaskTool,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tempfile::TempDir;
use tokio::sync::{watch, Notify, RwLock};

/// Builds the caller-side dispatch over the production mesh dispatcher.
macro_rules! make_dispatch {
    ($caller:expr, $peer:expr, $vk:expr, $agent:expr, $abort_rx:expr) => {
        make_dispatch!(
            $caller,
            $peer,
            $vk,
            $agent,
            $abort_rx,
            kervan_core::engine::trust::TrustScopeStatus::Unchecked
        )
    };
    ($caller:expr, $peer:expr, $vk:expr, $agent:expr, $abort_rx:expr, $scope:expr) => {
        RemoteSubagentDispatch {
            dispatcher: Arc::new(
                MeshToolDispatcher::new(Arc::clone(&$caller.router))
                    .with_timeout(Duration::from_secs(30)),
            ),
            peer: &$peer,
            verifying_key: $vk,
            agent: &$agent,
            prompt: "count the widgets",
            role: Some("builder"),
            team_task: Some("build everything"),
            session_id: "team-1-agent-x",
            team_id: "team-1",
            model: "test-model",
            cwd: "/caller-machine/home/proj",
            project_slug: "project-alpha",
            isolate_worktrees: false,
            base_ref: None,
            target_branch: None,
            policy: None,
            deliverables: Vec::new(),
            catalog: None,
            trust_scope: $scope,
            abort_rx: $abort_rx,
        }
    };
}

// ---------------------------------------------------------------------------
// Scripted local runner (execution seam only; the wire path stays production)
// ---------------------------------------------------------------------------

struct WireRunner {
    started: Arc<Notify>,
    abort_observed: Arc<AtomicBool>,
    hold_until_abort: bool,
    seen_spec: StdMutex<Option<SubagentRunSpec>>,
}

#[async_trait]
impl SubagentRunner for WireRunner {
    async fn run(
        &self,
        spec: SubagentRunSpec,
        abort_rx: watch::Receiver<bool>,
    ) -> Result<AgentResult, TeamError> {
        *self.seen_spec.lock().unwrap() = Some(spec);
        self.started.notify_one();
        if self.hold_until_abort {
            let mut rx = abort_rx.clone();
            loop {
                tokio::select! {
                    _ = rx.changed() => {
                        if *rx.borrow_and_update() {
                            self.abort_observed.store(true, Ordering::SeqCst);
                            return Ok(AgentResult::success("agent-x", "stopped".to_string()));
                        }
                    }
                    _ = tokio::time::sleep(Duration::from_secs(30)) => {
                        panic!("remote run was never aborted");
                    }
                }
            }
        }
        let mut result = AgentResult::success("agent-x", "remote build complete".to_string());
        result.usage = Some(AgentUsage {
            input_tokens: 4321,
            output_tokens: 77,
            cache_creation_tokens: None,
            cache_read_tokens: None,
        });
        result.cost_usd = 0.25;
        Ok(result)
    }
}

// ---------------------------------------------------------------------------
// Node harness
// ---------------------------------------------------------------------------

struct MeshNode {
    _dir: TempDir,
    identity: NodeIdentity,
    server: Arc<MeshTransportServer>,
    router: Arc<MeshStreamRouter>,
    sandbox: PathBuf,
}

/// Starts a node whose registry is pre-pinned by `pre_pin` BEFORE the server
/// (and its private registry copy) are constructed — the zero-touch Consent
/// Gate evaluates the pinned record at handshake time.
async fn start_node(
    identity: NodeIdentity,
    runner: Option<Arc<dyn SubagentRunner>>,
    pre_pin: impl FnOnce(&mut PeerRegistry),
) -> MeshNode {
    let dir = TempDir::new().unwrap();
    let mut registry = PeerRegistry::load_or_create(dir.path().join("peers.json")).unwrap();
    pre_pin(&mut registry);
    let registry_lock = Arc::new(RwLock::new(registry.clone()));
    let sandbox = dir.path().join("sandbox");
    std::fs::create_dir_all(&sandbox).unwrap();

    let worker = match runner {
        Some(r) => {
            let w = Arc::new(MeshWorker::new(identity.clone(), Some(sandbox.clone())));
            let tool = SubagentTaskTool::with_runner(r, None);
            w.register_tool(Arc::new(tool) as Arc<dyn kervan_core::tools::trait_def::Tool>)
                .await;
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

    MeshNode {
        _dir: dir,
        identity,
        server: Arc::new(server),
        router,
        sandbox,
    }
}

fn pin_record(
    registry: &mut PeerRegistry,
    peer: &NodeIdentity,
    endpoint: Option<String>,
    allowed_projects: Vec<String>,
) {
    let record = MeshPeer {
        node_id: peer.node_id.clone(),
        node_urn: peer.node_urn.clone(),
        alias: peer.alias.clone(),
        public_key_base64: peer.public_key_base64.clone(),
        // Issue #412: inbound meta-tool execution requires Director or above —
        // the fixtures drive `subagent_task` on the executor, so the caller is
        // pinned at director tier.
        trust_tier: TrustTier::Director,
        endpoints: endpoint.into_iter().collect(),
        first_seen_at: 100,
        last_seen_at: 100,
        pinned_at: 100,
        allowed_projects,
        last_seen_seq: 0,
    };
    registry.pin_peer(record).unwrap();
}

fn capability_for(node: &MeshNode) -> RemoteNodeCapability {
    RemoteNodeCapability::new(
        node.identity.node_id.clone(),
        node.identity.node_urn.clone(),
        node.identity.alias.clone(),
        vec!["cargo".to_string()],
    )
    .with_trust_tier(TrustTier::Director)
}

/// Starts the executor (caller pinned with `grants`), then the caller with the
/// executor's live endpoint pinned back.
async fn setup_pair(
    executor_runner: Option<Arc<dyn SubagentRunner>>,
    grants: Vec<String>,
) -> (MeshNode, MeshNode) {
    let caller_id = NodeIdentity::generate(Some("caller-node".to_string()));
    let executor_id = NodeIdentity::generate(Some("executor-node".to_string()));

    let executor = start_node(executor_id, executor_runner, |reg| {
        pin_record(reg, &caller_id, None, grants)
    })
    .await;

    let endpoint = executor.server.local_addr.to_string();
    let caller = start_node(caller_id, None, |reg| {
        pin_record(reg, &executor.identity, Some(endpoint), vec![])
    })
    .await;

    (caller, executor)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_cross_host_dispatch_attested_roundtrip_and_cwd_sandbox() {
    let runner = Arc::new(WireRunner {
        started: Arc::new(Notify::new()),
        abort_observed: Arc::new(AtomicBool::new(false)),
        hold_until_abort: false,
        seen_spec: StdMutex::new(None),
    });
    let (caller, executor) = setup_pair(
        Some(runner.clone() as Arc<dyn SubagentRunner>),
        vec!["*".to_string()],
    )
    .await;

    let (abort_tx, abort_rx) = watch::channel(false);
    let agent = SubAgent::new("agent-x", "do remote work");
    let peer = capability_for(&executor);
    let result = execute_remote_subagent(make_dispatch!(
        caller,
        peer,
        &executor.identity.verifying_key().unwrap(),
        agent,
        abort_rx
    ))
    .await
    .expect("cross-host dispatch succeeds with attested envelope");

    assert_eq!(result.text.as_deref(), Some("remote build complete"));
    let usage = result.usage.expect("honest spend reported");
    assert_eq!(usage.input_tokens, 4321);
    assert_eq!(usage.output_tokens, 77);
    assert!((result.cost_usd - 0.25).abs() < 1e-9);
    assert!(result.success);

    // Cwd semantics held across the wire: the executing run happened in the
    // executor's ephemeral sandbox, not in the caller's absolute path.
    let seen = runner
        .seen_spec
        .lock()
        .unwrap()
        .clone()
        .expect("remote runner executed");
    assert!(seen.cwd.starts_with(&executor.sandbox));
    assert_ne!(seen.cwd, PathBuf::from("/caller-machine/home/proj"));
    assert_eq!(seen.prompt, "count the widgets");
    assert_eq!(seen.model, "test-model");

    abort_tx.send(true).ok();
}

#[tokio::test]
async fn test_forged_envelope_rejected() {
    let (caller, executor) = setup_pair(
        Some(Arc::new(WireRunner {
            started: Arc::new(Notify::new()),
            abort_observed: Arc::new(AtomicBool::new(false)),
            hold_until_abort: false,
            seen_spec: StdMutex::new(None),
        })),
        vec!["*".to_string()],
    )
    .await;

    // Impostor key: the envelope was signed by the executor's real identity,
    // so verification against any other pinned key must fail closed.
    let impostor = NodeIdentity::generate(Some("impostor".to_string()));
    let (abort_tx, abort_rx) = watch::channel(false);
    let agent = SubAgent::new("agent-x", "do remote work");
    let peer = capability_for(&executor);
    let err = execute_remote_subagent(make_dispatch!(
        caller,
        peer,
        &impostor.verifying_key().unwrap(),
        agent,
        abort_rx
    ))
    .await
    .expect_err("forged envelope must be rejected");

    assert_eq!(err.code, "attestation_failed");
    assert!(err.message.contains("Security Alert"));
    abort_tx.send(true).ok();
}

#[tokio::test]
async fn test_caller_abort_stops_remote_run() {
    let started = Arc::new(Notify::new());
    let abort_observed = Arc::new(AtomicBool::new(false));
    let runner = Arc::new(WireRunner {
        started: Arc::clone(&started),
        abort_observed: Arc::clone(&abort_observed),
        hold_until_abort: true,
        seen_spec: StdMutex::new(None),
    });
    let (caller, executor) = setup_pair(
        Some(runner as Arc<dyn SubagentRunner>),
        vec!["*".to_string()],
    )
    .await;

    let (abort_tx, abort_rx) = watch::channel(false);
    let agent = SubAgent::new("agent-x", "do remote work");
    let peer = capability_for(&executor);
    let vk = executor.identity.verifying_key().unwrap();

    // Drive the dispatch and the local abort concurrently: the abort fires
    // only after the remote run confirmed it started.
    let abort_driver = async {
        tokio::time::timeout(Duration::from_secs(10), started.notified())
            .await
            .expect("remote run started before abort");
        tokio::time::sleep(Duration::from_millis(150)).await;
        abort_tx.send(true).unwrap();
    };
    let (outcome, ()) = tokio::join!(
        execute_remote_subagent(make_dispatch!(caller, peer, &vk, agent, abort_rx)),
        abort_driver,
    );

    let err = outcome.expect_err("aborted dispatch reports an error");
    assert_eq!(err.code, "aborted");

    // Cancel propagation reached the executing peer over Stream 0x07.
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if abort_observed.load(Ordering::SeqCst) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("remote run observed the propagated abort");
}

#[tokio::test]
async fn test_tenant_boundary_fail_closed_over_wire() {
    // Caller pinned WITHOUT project grants: the executor must refuse.
    let (caller, executor) = setup_pair(
        Some(Arc::new(WireRunner {
            started: Arc::new(Notify::new()),
            abort_observed: Arc::new(AtomicBool::new(false)),
            hold_until_abort: false,
            seen_spec: StdMutex::new(None),
        })),
        vec![],
    )
    .await;

    let (abort_tx, abort_rx) = watch::channel(false);
    let agent = SubAgent::new("agent-x", "do remote work");
    let peer = capability_for(&executor);
    let result = execute_remote_subagent(make_dispatch!(
        caller,
        peer,
        &executor.identity.verifying_key().unwrap(),
        agent,
        abort_rx
    ))
    .await
    .expect("attested error envelope still verifies");

    assert!(!result.success, "refused execution is an error result");
    let message = result.error.or(result.text).unwrap_or_default();
    assert!(
        message.contains("not authorized"),
        "tenant refusal surfaced, got: {message}"
    );
    abort_tx.send(true).ok();
}

#[tokio::test]
async fn test_remote_dispatch_preserves_prompt_verbatim_and_task_headline() {
    let runner = Arc::new(WireRunner {
        started: Arc::new(Notify::new()),
        abort_observed: Arc::new(AtomicBool::new(false)),
        hold_until_abort: false,
        seen_spec: StdMutex::new(None),
    });
    let (caller, executor) = setup_pair(
        Some(runner.clone() as Arc<dyn SubagentRunner>),
        vec!["*".to_string()],
    )
    .await;

    let (_abort_tx, abort_rx) = watch::channel(false);
    let agent = SubAgent::new("agent-rich", "short headline");
    let peer = capability_for(&executor);
    let rich_prompt = "Step 1: listen on port 9876\nStep 2: verify checksum 5f4dcc3b5aa765d61d8327deb882cf99\nStep 3: report status";
    let dispatch = RemoteSubagentDispatch {
        dispatcher: Arc::new(
            MeshToolDispatcher::new(Arc::clone(&caller.router))
                .with_timeout(Duration::from_secs(30)),
        ),
        peer: &peer,
        verifying_key: &executor.identity.verifying_key().unwrap(),
        agent: &agent,
        prompt: rich_prompt,
        role: Some("system-auditor"),
        team_task: Some("run deep verification"),
        session_id: "team-audit-1",
        team_id: "team-audit",
        model: "test-model",
        cwd: "/caller/proj",
        project_slug: "project-alpha",
        isolate_worktrees: false,
        base_ref: None,
        target_branch: None,
        policy: None,
        deliverables: Vec::new(),
        catalog: None,
        trust_scope: kervan_core::engine::trust::TrustScopeStatus::Unchecked,
        abort_rx,
    };

    let result = execute_remote_subagent(dispatch)
        .await
        .expect("dispatch succeeds");
    assert!(result.success);

    let seen = runner
        .seen_spec
        .lock()
        .unwrap()
        .clone()
        .expect("remote runner executed");

    // The remote worker's received instruction payload is byte-identical to dispatcher's prompt
    assert_eq!(seen.prompt, rich_prompt);
    assert_eq!(seen.team_task, Some("run deep verification".to_string()));
    assert_eq!(seen.role, Some("system-auditor".to_string()));
}

#[tokio::test]
async fn test_remote_dispatch_prompt_exceeding_size_cap_fails_loudly_pre_send() {
    let (caller, executor) = setup_pair(None, vec!["*".to_string()]).await;

    let (_abort_tx, abort_rx) = watch::channel(false);
    let agent = SubAgent::new("agent-huge", "task");
    let peer = capability_for(&executor);
    let huge_prompt = "x".repeat(MAX_REMOTE_PROMPT_BYTES + 1);

    let dispatch = RemoteSubagentDispatch {
        dispatcher: Arc::new(
            MeshToolDispatcher::new(Arc::clone(&caller.router))
                .with_timeout(Duration::from_secs(30)),
        ),
        peer: &peer,
        verifying_key: &executor.identity.verifying_key().unwrap(),
        agent: &agent,
        prompt: &huge_prompt,
        role: None,
        team_task: None,
        session_id: "s1",
        team_id: "t1",
        model: "test-model",
        cwd: "/caller/proj",
        project_slug: "proj",
        isolate_worktrees: false,
        base_ref: None,
        target_branch: None,
        policy: None,
        deliverables: Vec::new(),
        catalog: None,
        trust_scope: kervan_core::engine::trust::TrustScopeStatus::Unchecked,
        abort_rx,
    };

    let err = execute_remote_subagent(dispatch)
        .await
        .expect_err("dispatch with oversized prompt must fail pre-send");

    assert_eq!(err.code, "prompt_too_large");
    assert!(err.message.contains("exceeds maximum allowable size"));
}

#[tokio::test]
async fn test_cross_host_dispatch_carries_originating_trust_scope() {
    use kervan_core::engine::trust::{TrustScope, TrustScopeStatus};

    let runner = Arc::new(WireRunner {
        started: Arc::new(Notify::new()),
        abort_observed: Arc::new(AtomicBool::new(false)),
        hold_until_abort: false,
        seen_spec: StdMutex::new(None),
    });
    let (caller, executor) = setup_pair(
        Some(runner.clone() as Arc<dyn SubagentRunner>),
        vec!["*".to_string()],
    )
    .await;

    let (abort_tx, abort_rx) = watch::channel(false);
    let agent = SubAgent::new("agent-scope", "read-only remote work");
    let peer = capability_for(&executor);
    let result = execute_remote_subagent(make_dispatch!(
        caller,
        peer,
        &executor.identity.verifying_key().unwrap(),
        agent,
        abort_rx,
        TrustScopeStatus::Trusted(TrustScope::ReadOnly)
    ))
    .await
    .expect("cross-host dispatch succeeds");
    assert!(result.success);

    let seen = runner
        .seen_spec
        .lock()
        .unwrap()
        .clone()
        .expect("remote runner executed");
    assert_eq!(
        seen.trust_scope,
        TrustScopeStatus::Trusted(TrustScope::ReadOnly),
        "originating read-only scope must reach the executing node"
    );
    abort_tx.send(true).ok();
}

#[tokio::test]
async fn test_inbound_malformed_trust_scope_is_refused_before_runner() {
    use kervan_core::tools::builtins::remote_proxy::{MetaToolRpcRequest, RemoteToolDispatcher};

    let runner = Arc::new(WireRunner {
        started: Arc::new(Notify::new()),
        abort_observed: Arc::new(AtomicBool::new(false)),
        hold_until_abort: false,
        seen_spec: StdMutex::new(None),
    });
    let (caller, executor) = setup_pair(
        Some(runner.clone() as Arc<dyn SubagentRunner>),
        vec!["*".to_string()],
    )
    .await;

    let dispatcher =
        MeshToolDispatcher::new(Arc::clone(&caller.router)).with_timeout(Duration::from_secs(30));
    let request = MetaToolRpcRequest {
        call_id: "forged-scope-1".to_string(),
        tool_name: "subagent_task".to_string(),
        input: serde_json::json!({
            "agent_id": "agent-forged",
            "prompt": "do work",
            "project_slug": "project-alpha",
            "trust_scope": "admin",
        }),
        caller_node_urn: caller.identity.node_urn.clone(),
        locality: kervan_core::tools::trait_def::ExecutionLocality::Remote {
            node_urn: executor.identity.node_urn.clone(),
            node_alias: executor.identity.alias.clone(),
            owner_pubkey_hex: executor.identity.node_id.clone(),
        },
        timestamp: kervan_core::utils::time::now_secs(),
    };
    let response = dispatcher
        .dispatch(&executor.identity.node_urn, request)
        .await
        .expect("attested refusal arrives");
    assert!(response.result.is_error, "malformed scope must be refused");
    let err = response.result.data["error"].as_str().unwrap_or_default();
    assert!(
        err.contains("invalid 'trust_scope'"),
        "refusal must name the bad claim: {err}"
    );
    assert!(
        runner.seen_spec.lock().unwrap().is_none(),
        "runner must never be invoked for a malformed trust scope"
    );
}

#[tokio::test]
async fn test_inbound_missing_trust_scope_clamps_to_read_only() {
    use kervan_core::engine::trust::{TrustScope, TrustScopeStatus};
    use kervan_core::tools::builtins::remote_proxy::{MetaToolRpcRequest, RemoteToolDispatcher};

    let runner = Arc::new(WireRunner {
        started: Arc::new(Notify::new()),
        abort_observed: Arc::new(AtomicBool::new(false)),
        hold_until_abort: false,
        seen_spec: StdMutex::new(None),
    });
    let (caller, executor) = setup_pair(
        Some(runner.clone() as Arc<dyn SubagentRunner>),
        vec!["*".to_string()],
    )
    .await;

    let dispatcher =
        MeshToolDispatcher::new(Arc::clone(&caller.router)).with_timeout(Duration::from_secs(30));
    let request = MetaToolRpcRequest {
        call_id: "legacy-scope-1".to_string(),
        tool_name: "subagent_task".to_string(),
        // Legacy dispatcher omits trust_scope entirely.
        input: serde_json::json!({
            "agent_id": "agent-legacy",
            "prompt": "do work",
            "project_slug": "project-alpha",
        }),
        caller_node_urn: caller.identity.node_urn.clone(),
        locality: kervan_core::tools::trait_def::ExecutionLocality::Remote {
            node_urn: executor.identity.node_urn.clone(),
            node_alias: executor.identity.alias.clone(),
            owner_pubkey_hex: executor.identity.node_id.clone(),
        },
        timestamp: kervan_core::utils::time::now_secs(),
    };
    let response = dispatcher
        .dispatch(&executor.identity.node_urn, request)
        .await
        .expect("attested response arrives");
    assert!(
        !response.result.is_error,
        "legacy omission must clamp, not fail"
    );
    let seen = runner
        .seen_spec
        .lock()
        .unwrap()
        .clone()
        .expect("remote runner executed");
    assert_eq!(
        seen.trust_scope,
        TrustScopeStatus::Trusted(TrustScope::ReadOnly),
        "missing trust_scope must never silently grant mutating execution"
    );
}
