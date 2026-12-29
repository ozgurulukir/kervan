// Hermetic two-node provenance federation fixture (#208 ADR Phase 2):
// publish on node A → land on node B over the PRODUCTION mesh stack (TCP,
// Noise XX, Stream 0x05 dispatch + Stream 0x06 CAS fetch, Ed25519
// attestation — no test dispatcher anywhere on the path), then prove:
//   1. both node-local catalogs hold an entry for the artifact,
//   2. the fleet fold returns ONE logical artifact (sha-dedupe) carrying
//      both viewpoints (publisher on A, landing on B),
//   3. a local-only workspace (#208 W7) never leaks into fleet queries.
// The execution seam is a scripted SubagentRunner (no LLM backend), the
// same pattern the cross-host dispatch wire tests use.

use async_trait::async_trait;
use kervan_core::engine::catalog::entry::{IndexCategory, IndexEntry, Provenance};
use kervan_core::engine::catalog::event_bus::FleetEventBus;
use kervan_core::engine::catalog::federation::fleet_fold::FleetArtifactFold;
use kervan_core::engine::catalog::federation::FederatedCatalog;
use kervan_core::engine::catalog::store::{
    CatalogQuery, CatalogStore, FleetVisibility, PERSPECTIVE_LANDING, PERSPECTIVE_PUBLISHER,
};
use kervan_core::engine::projects::ProjectRegistry;
use kervan_core::engine::team::execute_remote_subagent;
use kervan_core::engine::team::executor::TeamError;
use kervan_core::engine::team::policy::{AgentResult, AgentUsage};
use kervan_core::engine::team::remote::RemoteNodeCapability;
use kervan_core::engine::team::remote_dispatch::RemoteSubagentDispatch;
use kervan_core::engine::team::types::SubAgent;
use kervan_core::mesh::cas::{CasServeHandler, CasStore, CAS_MAX_TRANSFER_BYTES};
use kervan_core::mesh::{
    MeshPeer, MeshStreamRouter, MeshToolDispatcher, MeshTransportServer, MeshWorker, NodeIdentity,
    PeerRegistry, TrustTier, WireScrubber,
};
use kervan_core::tools::builtins::subagent_task::{
    SubagentRunSpec, SubagentRunner, SubagentTaskTool,
};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use tokio::sync::{watch, RwLock};

const ARTIFACT_BYTES: &[u8] = b"fleet provenance report: two nodes, one logical artifact";

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

// ---------------------------------------------------------------------------
// Scripted execution seam: writes the declared deliverable into the
// ephemeral exec dir the subagent_task tool created.
// ---------------------------------------------------------------------------

struct DeliverableRunner;

#[async_trait]
impl SubagentRunner for DeliverableRunner {
    async fn run(
        &self,
        spec: SubagentRunSpec,
        _abort_rx: watch::Receiver<bool>,
    ) -> Result<AgentResult, TeamError> {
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
// Two-node harness (mirrors the daemon wiring in main.rs)
// ---------------------------------------------------------------------------

struct FixtureNode {
    _dir: TempDir,
    identity: NodeIdentity,
    server: Arc<MeshTransportServer>,
    router: Arc<MeshStreamRouter>,
    catalog: Arc<CatalogStore>,
    bus: Arc<FleetEventBus>,
    workspace: PathBuf,
}

async fn start_node(
    identity: NodeIdentity,
    pre_pin: impl FnOnce(&mut PeerRegistry),
    with_worker: bool,
) -> FixtureNode {
    let dir = TempDir::new().unwrap();
    let mut registry = PeerRegistry::load_or_create(dir.path().join("peers.json")).unwrap();
    pre_pin(&mut registry);
    let registry_lock = Arc::new(RwLock::new(registry.clone()));
    let sandbox = dir.path().join("sandbox");
    std::fs::create_dir_all(&sandbox).unwrap();

    let catalog = Arc::new(
        CatalogStore::open(dir.path().join("catalog.jsonl"))
            .await
            .unwrap(),
    );
    let bus = Arc::new(FleetEventBus::new(64));
    bus.set_node_urn(identity.node_urn.clone());
    catalog.set_fleet_bus("proj-x", bus.clone()).await;

    let cas_store = Arc::new(CasStore::new(dir.path().join("cas")).unwrap());
    let worker = if with_worker {
        let w = Arc::new(MeshWorker::new(identity.clone(), Some(sandbox.clone())));
        let tool = SubagentTaskTool::with_runner(
            Arc::new(DeliverableRunner) as Arc<dyn SubagentRunner>,
            None,
        );
        w.register_tool(Arc::new(tool) as Arc<dyn kervan_core::tools::trait_def::Tool>)
            .await;
        // #208 W5: bind the CAS store AND the node's own catalog so inbound
        // manifest-declared publications register the publisher viewpoint.
        w.set_cas_store(Arc::clone(&cas_store));
        w.set_catalog_store((*catalog).clone());
        Some(w)
    } else {
        None
    };

    let router = MeshStreamRouter::new(
        identity.clone(),
        Arc::clone(&registry_lock),
        worker,
        Some(sandbox.clone()),
    );
    // Stream 0x06 CAS leg on every node: the executor SERVES cached
    // artifacts; the caller FETCHES into its own store (the return leg's
    // fetch resolves through the local cas_store slot).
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

    let workspace = dir.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    FixtureNode {
        _dir: dir,
        identity,
        server: Arc::new(server),
        router,
        catalog,
        bus,
        workspace,
    }
}

fn pin_caller(registry: &mut PeerRegistry, caller: &NodeIdentity, grants: Vec<String>) {
    let record = MeshPeer {
        node_id: caller.node_id.clone(),
        node_urn: caller.node_urn.clone(),
        alias: caller.alias.clone(),
        public_key_base64: caller.public_key_base64.clone(),
        // `MIN_INBOUND_EXECUTION_TIER` is Director since the fail-closed tier
        // gate landed, so a Worker pin is refused before the dispatch is even
        // attempted. The refusal itself is covered by the router's own gate
        // tests; these tests are about provenance, not admission.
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

/// Bidirectional fleet-bus bridge standing in for the mesh event tunnel:
/// forwards each node's envelopes to the other as foreign events, deduped
/// by (origin node, seq) so a forwarded event never echoes back.
fn spawn_bridge(from: Arc<FleetEventBus>, to: Arc<FleetEventBus>) -> tokio::task::JoinHandle<()> {
    let mut rx = from.subscribe();
    tokio::spawn(async move {
        let mut seen: HashSet<(Option<String>, u64)> = HashSet::new();
        loop {
            match rx.recv().await {
                Ok(env) => {
                    if seen.insert((env.origin_node.clone(), env.seq)) {
                        to.publish_foreign(env);
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    })
}

// ---------------------------------------------------------------------------
// The hermetic two-node acceptance fixture
// ---------------------------------------------------------------------------

/// #208 acceptance, hermetic form: artifact published on node A (worker
/// execution + manifest-declared CAS publication), landed on node B (CAS
/// return leg over Stream 0x06) → both catalogs hold entries; the fleet
/// fold on B's bus — fed by B's own landing event plus A's publisher event
/// propagated through the bridge — returns ONE logical artifact with BOTH
/// viewpoints, deduped by content_sha256.
#[tokio::test]
async fn two_node_publish_land_fleet_query_one_logical_artifact() {
    let caller_id = NodeIdentity::generate(Some("lander-node".to_string()));
    let executor_id = NodeIdentity::generate(Some("publisher-node".to_string()));

    // Executor (A) first: the caller is pre-pinned with proj-x grants so the
    // CAS serve tenant gate can resolve the artifact URN's project.
    let executor = start_node(
        executor_id,
        |reg| pin_caller(reg, &caller_id, vec!["proj-x".to_string()]),
        true,
    )
    .await;
    let endpoint = executor.server.local_addr.to_string();

    // Caller (B): no worker; its router drives the outbound dispatch.
    let caller = start_node(
        caller_id,
        |reg| {
            let record = MeshPeer {
                node_id: executor.identity.node_id.clone(),
                node_urn: executor.identity.node_urn.clone(),
                alias: executor.identity.alias.clone(),
                public_key_base64: executor.identity.public_key_base64.clone(),
                trust_tier: TrustTier::Worker,
                endpoints: vec![endpoint],
                first_seen_at: 100,
                last_seen_at: 100,
                pinned_at: 100,
                allowed_projects: vec![],
                last_seen_seq: 0,
            };
            reg.pin_peer(record).unwrap();
        },
        false,
    )
    .await;

    // Fleet buses bridged both ways (the in-process stand-in for the mesh
    // event tunnel). The fold below subscribes BEFORE the dispatch runs.
    let _bridge_ab = spawn_bridge(Arc::clone(&executor.bus), Arc::clone(&caller.bus));
    let _bridge_ba = spawn_bridge(Arc::clone(&caller.bus), Arc::clone(&executor.bus));
    let mut fleet_rx = caller.bus.subscribe();
    let mut fold = FleetArtifactFold::new();

    let peer = RemoteNodeCapability::new(
        executor.identity.node_id.clone(),
        executor.identity.node_urn.clone(),
        executor.identity.alias.clone(),
        vec![],
    )
    .with_trust_tier(TrustTier::Worker)
    .with_allowed_projects(vec!["proj-x".to_string()]);

    let (abort_tx, abort_rx) = watch::channel(false);
    let agent = SubAgent::new("agent-208", "produce the fleet report");
    let dispatcher = Arc::new(
        MeshToolDispatcher::new(Arc::clone(&caller.router)).with_timeout(Duration::from_secs(30)),
    );
    let cwd_str = caller.workspace.to_string_lossy().to_string();
    let result = execute_remote_subagent(RemoteSubagentDispatch {
        dispatcher,
        peer: &peer,
        verifying_key: &executor.identity.verifying_key().unwrap(),
        agent: &agent,
        prompt: "produce the fleet report",
        role: Some("builder"),
        team_task: Some("provenance federation"),
        session_id: "team-208-agent",
        team_id: "team-208",
        model: "test-model",
        cwd: &cwd_str,
        project_slug: "proj-x",
        isolate_worktrees: false,
        base_ref: None,
        target_branch: None,
        policy: None,
        deliverables: vec!["out/report.md".to_string()],
        catalog: Some(Arc::clone(&caller.catalog)),
        trust_scope: kervan_core::engine::trust::TrustScopeStatus::Unchecked,
        abort_rx,
    })
    .await
    .expect("two-node dispatch with CAS deliverables succeeds");
    assert!(result.success, "the run itself must succeed: {result:?}");
    abort_tx.send(true).ok();

    // --- Acceptance 1: both node-local catalogs hold the artifact ---
    let sha = sha256_hex(ARTIFACT_BYTES);

    let on_publisher = executor.catalog.find_by_sha(&sha).await;
    assert_eq!(
        on_publisher.len(),
        1,
        "publisher entry on A: {on_publisher:?}"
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
        "origin on A is the PUBLISHING node itself"
    );

    let on_lander = caller.catalog.find_by_sha(&sha).await;
    assert_eq!(on_lander.len(), 1, "landing entry on B: {on_lander:?}");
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

    // --- Acceptance 2: fleet query returns ONE logical artifact with both
    // viewpoints (sha-dedupe), origin + attestation tagged ---
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        while let Ok(env) = fleet_rx.try_recv() {
            fold.apply(&env);
        }
        let both = fold
            .find_by_sha(&sha)
            .map(|a| a.viewpoints.len() >= 2)
            .unwrap_or(false);
        if both || Instant::now() > deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let artifact = fold
        .find_by_sha(&sha)
        .expect("the fleet fold must hold the logical artifact");
    assert_eq!(
        fold.len(),
        1,
        "one sha = ONE logical artifact (nothing else registered)"
    );
    let perspectives: Vec<&str> = artifact
        .viewpoints
        .iter()
        .map(|v| v.perspective.as_deref().unwrap_or(""))
        .collect();
    assert!(
        perspectives.contains(&PERSPECTIVE_PUBLISHER),
        "{perspectives:?}"
    );
    assert!(
        perspectives.contains(&PERSPECTIVE_LANDING),
        "{perspectives:?}"
    );
    assert!(
        artifact
            .viewpoints
            .iter()
            .all(|v| v.origin_node.as_deref() == Some(executor.identity.node_urn.as_str())),
        "both viewpoints trace to the producing node"
    );
    assert!(
        artifact.viewpoints.iter().all(|v| v.attested == Some(true)),
        "both viewpoints carry attestation state"
    );
}

// ---------------------------------------------------------------------------
// #208 W7: a local-only workspace never leaks into fleet queries/aggregates
// ---------------------------------------------------------------------------

async fn seed_workspace(root: &std::path::Path, urn: &str, rel: &str, body: &[u8]) {
    let file = root.join(rel);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, body).unwrap();
    let store = CatalogStore::open(root.join(".kervan").join("catalog.jsonl"))
        .await
        .unwrap();
    store
        .insert(IndexEntry {
            urn: urn.to_string(),
            category: IndexCategory::Artifact,
            name: rel.to_string(),
            relative_path: PathBuf::from(rel),
            content_hash: IndexEntry::compute_sha256(body),
            size_bytes: body.len() as u64,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            provenance: Provenance::default(),
            metadata: serde_json::json!({}),
        })
        .await
        .unwrap();
}

/// W7: the local-only workspace's entries are absent from both
/// `query_all` fan-out and `aggregate_fleet_status`, while the
/// origin-tagged sibling surfaces as before.
#[tokio::test]
async fn local_only_workspace_absent_from_fleet_queries() {
    let tmp = TempDir::new().unwrap();
    let alpha = tmp.path().join("alpha"); // local-only
    let beta = tmp.path().join("beta"); // origin-tagged default
    std::fs::create_dir_all(alpha.join(".kervan")).unwrap();
    std::fs::create_dir_all(beta.join(".kervan")).unwrap();
    seed_workspace(
        &alpha,
        "urn:kervan:artifact:alpha:hidden",
        "hidden.md",
        b"alpha secret",
    )
    .await;
    seed_workspace(
        &beta,
        "urn:kervan:artifact:beta:shared",
        "shared.md",
        b"beta share",
    )
    .await;

    let reg = Arc::new(ProjectRegistry::new_with_path(
        tmp.path().join("projects.json"),
    ));
    reg.register(alpha.to_string_lossy().to_string(), "Alpha".to_string())
        .await
        .unwrap();
    reg.register(beta.to_string_lossy().to_string(), "Beta".to_string())
        .await
        .unwrap();

    // Alpha's live store is the daemon-style local store, marked local-only.
    let alpha_store = CatalogStore::open(alpha.join(".kervan").join("catalog.jsonl"))
        .await
        .unwrap();
    alpha_store.set_fleet_visibility(FleetVisibility::LocalOnly);

    let fed = Arc::new(
        FederatedCatalog::new(Arc::clone(&reg)).with_local_store("alpha", alpha_store.clone()),
    );

    let tagged = fed.query_all(&CatalogQuery::default()).await;
    assert_eq!(
        tagged.len(),
        1,
        "only the origin-tagged workspace's entries may surface"
    );
    assert_eq!(tagged[0].1.urn, "urn:kervan:artifact:beta:shared");

    let report = fed.fleet_status().await.unwrap();
    let alpha_status = report
        .projects
        .iter()
        .find(|p| p.project_slug == "alpha")
        .expect("alpha still reports (as fleet-absent)");
    assert_eq!(alpha_status.artifact_count, 0, "local-only hides entries");
    assert!(
        alpha_status
            .stale_reasons
            .iter()
            .any(|r| r.contains("local-only")),
        "the report must name the local-only posture: {:?}",
        alpha_status.stale_reasons
    );
    let beta_status = report
        .projects
        .iter()
        .find(|p| p.project_slug == "beta")
        .expect("beta reports");
    assert_eq!(beta_status.artifact_count, 1);
}

// ---------------------------------------------------------------------------
// FleetArtifactFold unit coverage (moved from the module in #208 review):
// viewpoint folding, idempotence, stamp semantics, eviction bound.
// ---------------------------------------------------------------------------

use kervan_core::engine::catalog::event_bus::CatalogEventEnvelope;
use kervan_core::engine::catalog::federation::fleet_fold::MAX_TRACKED_ARTIFACTS;
use kervan_core::engine::catalog::store::CatalogEvent;

fn fold_envelope(
    seq: u64,
    sha: &str,
    origin: Option<&str>,
    perspective: Option<&str>,
    min_viewer_tier: Option<&str>,
) -> CatalogEventEnvelope {
    let urn = format!("urn:kervan:artifact:proj-x:{sha}");
    CatalogEventEnvelope {
        seq,
        timestamp: 1000 + seq,
        source_project: "proj-x".to_string(),
        urn: Some(urn.clone()),
        event: CatalogEvent::EntryRegistered {
            urn,
            category: IndexCategory::Artifact,
            path: format!("out/{sha}.md"),
            size_bytes: 1,
            content_sha256: Some(sha.to_string()),
            origin_node: origin.map(str::to_string),
            agent_id: None,
            team_id: None,
            perspective: perspective.map(str::to_string),
            attested: Some(true),
            min_viewer_tier: min_viewer_tier.map(str::to_string),
        },
        origin_node: origin.map(str::to_string),
        hop_count: 0,
        correlation_id: None,
    }
}

/// W5 core: publisher + landing events for the same sha fold into ONE
/// logical artifact carrying both viewpoints, tagged with origin and
/// attestation state.
#[test]
fn fold_two_viewpoints_one_logical_artifact() {
    let mut fold = FleetArtifactFold::new();
    fold.apply(&fold_envelope(
        1,
        "abc",
        Some("urn:kervan:node:a"),
        Some(PERSPECTIVE_PUBLISHER),
        None,
    ));
    fold.apply(&fold_envelope(
        2,
        "abc",
        Some("urn:kervan:node:a"),
        Some(PERSPECTIVE_LANDING),
        None,
    ));

    assert_eq!(fold.len(), 1, "same sha = one logical artifact");
    let art = fold.find_by_sha("abc").expect("sha must resolve");
    assert_eq!(art.viewpoints.len(), 2);
    assert!(art
        .viewpoints
        .iter()
        .any(|v| v.perspective.as_deref() == Some(PERSPECTIVE_PUBLISHER)));
    assert!(art
        .viewpoints
        .iter()
        .any(|v| v.perspective.as_deref() == Some(PERSPECTIVE_LANDING)));
    assert!(art.viewpoints.iter().all(|v| v.attested == Some(true)));
    assert!(art
        .viewpoints
        .iter()
        .all(|v| v.origin_node.as_deref() == Some("urn:kervan:node:a")));
}

/// Distinct shas stay distinct logical artifacts; legacy events without a
/// sha never enter the fold.
#[test]
fn fold_distinct_shas_and_legacy_events() {
    let mut fold = FleetArtifactFold::new();
    fold.apply(&fold_envelope(
        1,
        "aaa",
        Some("urn:kervan:node:a"),
        Some(PERSPECTIVE_PUBLISHER),
        None,
    ));
    fold.apply(&fold_envelope(
        2,
        "bbb",
        Some("urn:kervan:node:b"),
        Some(PERSPECTIVE_PUBLISHER),
        None,
    ));
    let mut legacy = fold_envelope(3, "ccc", None, None, None);
    if let CatalogEvent::EntryRegistered {
        ref mut content_sha256,
        ..
    } = legacy.event
    {
        *content_sha256 = None;
    }
    fold.apply(&legacy);

    assert_eq!(fold.len(), 2, "two anchored shas, legacy ignored");
    assert!(fold.find_by_sha("ccc").is_none());
}

/// Idempotent re-registration by the same node+perspective refreshes
/// instead of duplicating.
#[test]
fn fold_same_node_republish_refreshes() {
    let mut fold = FleetArtifactFold::new();
    fold.apply(&fold_envelope(
        1,
        "abc",
        Some("urn:kervan:node:a"),
        Some(PERSPECTIVE_PUBLISHER),
        None,
    ));
    fold.apply(&fold_envelope(
        2,
        "abc",
        Some("urn:kervan:node:a"),
        Some(PERSPECTIVE_PUBLISHER),
        None,
    ));
    assert_eq!(fold.find_by_sha("abc").unwrap().viewpoints.len(), 1);
}

/// W6: a director-stamped artifact is absent for a worker viewer and
/// present for a director; unstamped artifacts are visible to both.
#[test]
fn fold_sensitive_stamp_gates_visibility() {
    let mut fold = FleetArtifactFold::new();
    fold.apply(&fold_envelope(
        1,
        "open",
        Some("urn:kervan:node:a"),
        Some(PERSPECTIVE_PUBLISHER),
        None,
    ));
    fold.apply(&fold_envelope(
        2,
        "secret",
        Some("urn:kervan:node:a"),
        Some(PERSPECTIVE_PUBLISHER),
        Some("director"),
    ));

    let mut worker_view: Vec<&str> = fold
        .visible_to(TrustTier::Worker)
        .iter()
        .map(|a| a.content_sha256.as_str())
        .collect();
    worker_view.sort_unstable();
    assert_eq!(
        worker_view,
        vec!["open"],
        "worker sees only the open artifact"
    );

    let mut director_view: Vec<&str> = fold
        .visible_to(TrustTier::Director)
        .iter()
        .map(|a| a.content_sha256.as_str())
        .collect();
    director_view.sort_unstable();
    assert_eq!(director_view, vec!["open", "secret"], "director sees both");
}

/// Review regression: malformed stamps must FAIL CLOSED in the strictest
/// merge. A malformed incoming stamp over an unstamped/valid artifact
/// hides it, and a malformed current stamp is never loosened by a valid
/// incoming one.
#[test]
fn fold_malformed_stamp_fails_closed() {
    let mut fold = FleetArtifactFold::new();
    // Malformed incoming over an unstamped artifact: must hide.
    fold.apply(&fold_envelope(
        1,
        "hidden",
        Some("urn:kervan:node:a"),
        Some(PERSPECTIVE_PUBLISHER),
        Some("not-a-tier"),
    ));
    assert!(
        !fold
            .find_by_sha("hidden")
            .unwrap()
            .visible_to(TrustTier::Admin),
        "malformed stamp must hide from every viewer"
    );

    // Malformed current must survive a valid (looser) incoming stamp.
    fold.apply(&fold_envelope(
        1,
        "stays-hidden",
        Some("urn:kervan:node:a"),
        Some(PERSPECTIVE_PUBLISHER),
        Some("garbage"),
    ));
    fold.apply(&fold_envelope(
        2,
        "stays-hidden",
        Some("urn:kervan:node:b"),
        Some(PERSPECTIVE_PUBLISHER),
        Some("observer"),
    ));
    assert!(
        !fold
            .find_by_sha("stays-hidden")
            .unwrap()
            .visible_to(TrustTier::Admin),
        "a parseable stamp may never loosen a malformed (hide) stamp"
    );

    // Strictest valid stamp wins across viewpoints.
    fold.apply(&fold_envelope(
        1,
        "tiered",
        Some("urn:kervan:node:a"),
        Some(PERSPECTIVE_PUBLISHER),
        Some("worker"),
    ));
    fold.apply(&fold_envelope(
        2,
        "tiered",
        Some("urn:kervan:node:b"),
        Some(PERSPECTIVE_PUBLISHER),
        Some("director"),
    ));
    let tiered = fold.find_by_sha("tiered").unwrap();
    assert_eq!(tiered.min_viewer_tier.as_deref(), Some("director"));
    assert!(!tiered.visible_to(TrustTier::Worker));
    assert!(tiered.visible_to(TrustTier::Director));
}

/// Review regression: the fold is bounded — at the tracking cap the
/// stalest logical artifact is evicted, and the freshest sha survives.
#[test]
fn fold_eviction_bound_keeps_freshest() {
    let mut fold = FleetArtifactFold::new();
    for i in 0..MAX_TRACKED_ARTIFACTS {
        let sha = format!("sha-{i:05}");
        fold.apply(&fold_envelope(
            i as u64,
            &sha,
            Some("urn:kervan:node:a"),
            Some(PERSPECTIVE_PUBLISHER),
            None,
        ));
    }
    assert_eq!(fold.len(), MAX_TRACKED_ARTIFACTS);

    // One more distinct sha evicts the stalest (sha-00000, oldest
    // timestamp) while the newest arrivals stay.
    fold.apply(&fold_envelope(
        (MAX_TRACKED_ARTIFACTS + 10) as u64,
        "sha-fresh",
        Some("urn:kervan:node:a"),
        Some(PERSPECTIVE_PUBLISHER),
        None,
    ));
    assert_eq!(fold.len(), MAX_TRACKED_ARTIFACTS, "cap holds");
    assert!(
        fold.find_by_sha("sha-00000").is_none(),
        "the stalest artifact must be evicted"
    );
    assert!(fold.find_by_sha("sha-fresh").is_some());
}

/// Review regression (W7 gap): a FOREIGN workspace's project-local
/// `local-only` opt-out is honored when its store is opened read-only by
/// the coordinator — its entries never surface in fleet queries.
#[tokio::test]
async fn foreign_workspace_local_only_opt_out_is_honored() {
    let tmp = TempDir::new().unwrap();
    let alpha = tmp.path().join("alpha"); // daemon-style local workspace
    let beta = tmp.path().join("beta"); // foreign, opts out via its own config
    std::fs::create_dir_all(alpha.join(".kervan")).unwrap();
    std::fs::create_dir_all(beta.join(".kervan")).unwrap();
    seed_workspace(
        &alpha,
        "urn:kervan:artifact:alpha:visible",
        "visible.md",
        b"alpha entry",
    )
    .await;
    seed_workspace(
        &beta,
        "urn:kervan:artifact:beta:hidden",
        "hidden.md",
        b"beta entry",
    )
    .await;
    std::fs::write(
        beta.join(".kervan").join("config.json"),
        serde_json::json!({"catalog": {"fleet_visibility": "local-only"}}).to_string(),
    )
    .unwrap();

    let reg = Arc::new(ProjectRegistry::new_with_path(
        tmp.path().join("projects.json"),
    ));
    reg.register(alpha.to_string_lossy().to_string(), "Alpha".to_string())
        .await
        .unwrap();
    reg.register(beta.to_string_lossy().to_string(), "Beta".to_string())
        .await
        .unwrap();

    let alpha_store = CatalogStore::open(alpha.join(".kervan").join("catalog.jsonl"))
        .await
        .unwrap();
    let fed = Arc::new(
        FederatedCatalog::new(Arc::clone(&reg)).with_local_store("alpha", alpha_store.clone()),
    );

    let tagged = fed.query_all(&CatalogQuery::default()).await;
    assert_eq!(
        tagged.len(),
        1,
        "the foreign local-only workspace must not surface"
    );
    assert_eq!(tagged[0].1.urn, "urn:kervan:artifact:alpha:visible");

    let report = fed.fleet_status().await.unwrap();
    let beta_status = report
        .projects
        .iter()
        .find(|p| p.project_slug == "beta")
        .expect("beta reports");
    assert_eq!(
        beta_status.artifact_count, 0,
        "foreign local-only workspace reports as fleet-absent"
    );
}
