//! Mesh stack construction (#960): scrubber, worker sandbox, bridge,
//! router + legs (mailbox, search, CAS), transport server, discovery —
//! behind one seam instead of a ~215-line block inline in `main()`.
//!
//! Ordering contract (previously comments in `main()`): the scrubber is
//! constructed before the bridge starts and attached to router and
//! bridge right after `set_bridge`; every router leg is wired before
//! `MeshTransportServer::start`, server back-references right after. The
//! caller loads identity/registry and
//! builds the scatter before the tool registry, and passes the
//! sub-agent snapshot from the finished registry — this module never
//! snapshots. Partial failure preserved: bind failure yields
//! `server == None` with bridge/router present; disabled mesh or a
//! missing identity/registry yields `None`.

use std::sync::Arc;

use crate::api::unified::UnifiedClient;
use crate::config::MeshConfig;
use crate::engine::catalog::FleetEventBus;
use crate::engine::kit::HeadlessEngineKit;
use crate::engine::memory::MemoryStore;
use crate::engine::projects::ProjectRegistry;
use crate::engine::wake::WakeManager;
use crate::mesh::search::FederatedSearchScatter;
use crate::mesh::{
    MeshDiscoveryManager, MeshEventBridge, MeshStreamRouter, MeshTransportServer, MeshWorker,
    NodeIdentity, PeerRegistry, WireScrubber,
};
use crate::tools::builtins::SubagentTaskTool;
use crate::tools::trait_def::Tool;

mod legs;

/// Everything `MeshStack::start` needs from the daemon boot sequence.
/// `wire_secrets` comes from `KervanConfig::wire_secret_values()` —
/// the shared helper the telemetry store also uses (#643, #886).
/// `identity`/`registry` are `None` when their load failed (no stack).
/// `kit` is cloned into the sandbox tool; its catalog/registry back
/// the mailbox resolver, CAS catalog store, and search local leg.
/// `scatter == None` leaves the Stream 0x08 search leg uninstalled.
pub struct MeshStackDeps {
    pub config: MeshConfig,
    pub wire_secrets: Vec<String>,
    pub identity: Option<NodeIdentity>,
    pub registry: Option<PeerRegistry>,
    pub api_client: Arc<UnifiedClient>,
    pub kit: HeadlessEngineKit,
    pub subagent_tools: Vec<Arc<dyn Tool>>,
    pub project_registry: Arc<ProjectRegistry>,
    pub fleet_event_bus: Arc<FleetEventBus>,
    pub wake_manager: Arc<WakeManager>,
    pub memory_store: Arc<MemoryStore>,
    pub scatter: Option<Arc<FederatedSearchScatter>>,
}

/// Constructed mesh stack. Handles are individually optional because
/// construction can partially fail (see module docs).
pub struct MeshStack {
    server: Option<Arc<MeshTransportServer>>,
    discovery: Option<Arc<MeshDiscoveryManager>>,
    bridge: Option<Arc<MeshEventBridge>>,
    router: Option<Arc<MeshStreamRouter>>,
}

impl MeshStack {
    /// Test seam (#960): assemble a stack from pre-built handles
    /// without starting listeners, so handle-derivation at bind sites
    /// is unit-testable. Production code always goes through `start`.
    /// `pub` (hidden) rather than `pub(crate)`/`cfg(test)` because
    /// integration tests link the non-test lib build and bind real
    /// servers through this seam (#1077 Option B).
    #[doc(hidden)]
    pub fn for_test(
        server: Option<Arc<MeshTransportServer>>,
        discovery: Option<Arc<MeshDiscoveryManager>>,
        bridge: Option<Arc<MeshEventBridge>>,
        router: Option<Arc<MeshStreamRouter>>,
    ) -> Self {
        Self {
            server,
            discovery,
            bridge,
            router,
        }
    }

    pub fn server(&self) -> Option<&Arc<MeshTransportServer>> {
        self.server.as_ref()
    }

    pub fn discovery(&self) -> Option<&Arc<MeshDiscoveryManager>> {
        self.discovery.as_ref()
    }

    pub fn bridge(&self) -> Option<&Arc<MeshEventBridge>> {
        self.bridge.as_ref()
    }

    pub fn router(&self) -> Option<&Arc<MeshStreamRouter>> {
        self.router.as_ref()
    }

    /// Construct the stack. Returns `None` when mesh is disabled or the
    /// identity/registry pair is missing; otherwise `Some` even when the
    /// transport bind failed (`server()` is then `None`).
    pub async fn start(deps: MeshStackDeps) -> Option<Arc<Self>> {
        let MeshStackDeps {
            config: mesh_config,
            wire_secrets,
            identity,
            registry,
            api_client,
            kit: headless_kit,
            subagent_tools,
            project_registry,
            fleet_event_bus,
            wake_manager,
            memory_store,
            scatter: mesh_scatter,
        } = deps;
        if !mesh_config.enabled {
            return None;
        }
        let (identity, registry) = match (identity, registry) {
            (Some(identity), Some(registry)) => (identity, registry),
            _ => return None,
        };
        let reg_arc = Arc::new(tokio::sync::RwLock::new(registry.clone()));
        // The wire scrubber is built with the daemon's actual secret
        // values (#643): an empty list made the exact-secret pass a
        // no-op and left the regex passes as the only guard, which
        // nothing invoked on outbound payloads. The list comes from
        // the shared helper so the telemetry store scrubs the same
        // set (#886).
        let scrubber = Arc::new(WireScrubber::new(&wire_secrets));

        // Inbound execution sandbox: remote sub-agent tasks run in
        // an ephemeral dir under remote_worktree_base (defaulting to
        // ~/.kervan/mesh/worktrees with 0700 permissions), never in
        // caller paths.
        let sandbox_base = crate::mesh::sandbox::resolve_remote_worktree_base(
            mesh_config.remote_worktree_base.as_deref(),
        );
        let mesh_worker = Arc::new(
            MeshWorker::new(identity.clone(), Some(sandbox_base.clone()))
                .with_exact_secrets(&wire_secrets),
        );
        mesh_worker
            .register_tool(Arc::new(SubagentTaskTool::new(
                api_client,
                headless_kit.clone(),
                subagent_tools,
                Some(project_registry),
            )))
            .await;

        let bridge = MeshEventBridge::start(identity.clone(), fleet_event_bus, reg_arc.clone());
        let router = MeshStreamRouter::new(
            identity.clone(),
            reg_arc.clone(),
            Some(Arc::clone(&mesh_worker)),
            Some(sandbox_base),
        );
        // Genuinely late knob: stays a setter outside the bundle (#960).
        router
            .set_inbound_concurrency(mesh_config.inbound_concurrency)
            .await;

        // Router legs (mailbox, search, CAS) are constructed in
        // `legs.rs` and installed as one `RouterLegs` bundle below —
        // two-phase because mailbox↔router wiring is cyclic. Legs that
        // are legitimately absent (CAS store failure, missing search
        // scatter) stay `None` in the bundle; their missing-leg
        // fail-closed branches are pinned semantics. All of it lands
        // before the transport server starts (ordering contract in
        // the module docs). Bridge/scrubber/consent therefore install
        // after the mailbox journal load and CAS open above — safe
        // because no peer can attach or dial before the transport
        // server starts below, so the bridge's peer set is still
        // empty and no frame can arrive unscrubbed or ungated while
        // `start()` is still wiring.
        //
        // Egress DLP: every outbound frame is scrubbed before
        // encryption (#643). Signed payloads were already scrubbed
        // pre-attestation via the worker guard above, so this final
        // pass is a no-op for healthy traffic and a fail-closed net
        // for everything else. The scrubber is attached right after
        // the bridge (`install_legs` propagates it there).
        //
        // Cross-node Consent Gate (#636): elevated inbound tool
        // executions suspend until the operator approves or the
        // 120s ceiling elapses; pending requests are listed via
        // `meshStatus` and decided via `meshApproveConsent` /
        // `meshRejectConsent`.
        let mailbox = legs::wire_mailbox_leg(
            &identity,
            &wire_secrets,
            &mesh_config,
            wake_manager,
            headless_kit.catalog.as_ref(),
        )
        .await;
        let search = mesh_scatter.as_ref().map(|scatter| {
            legs::wire_search_leg(
                &identity,
                Arc::clone(&memory_store),
                headless_kit.catalog.clone(),
                headless_kit.project_registry.clone(),
                scatter,
            )
        });
        let cas = legs::wire_cas_leg(&mesh_worker, &mesh_config, headless_kit.catalog.as_ref());
        router
            .install_legs(crate::mesh::RouterLegs {
                bridge: Some(bridge.clone()),
                wire_scrubber: Some(Arc::clone(&scrubber)),
                consent_gate: Some(Arc::new(
                    crate::permissions::distributed_gate::DistributedConsentGate::default(),
                )),
                search,
                cas,
                mailbox: Some(mailbox),
            })
            .await;

        let server_opt = match MeshTransportServer::start(
            identity.clone(),
            reg_arc.clone(),
            &mesh_config,
            scrubber,
        )
        .await
        {
            Ok(srv) => {
                crate::log_lifecycle!(
                    info,
                    "[mesh] Fleet Mesh TCP listener active on {}",
                    srv.local_addr
                );
                srv.set_event_bridge(bridge.clone()).await;
                srv.set_stream_router(router.clone()).await;
                Some(Arc::new(srv))
            }
            Err(e) => {
                crate::log_lifecycle!(warn, "[mesh] Failed to bind mesh listener: {}", e);
                None
            }
        };

        let discovery_opt =
            match MeshDiscoveryManager::start(identity, mesh_config, reg_arc, server_opt.clone())
                .await
            {
                Ok(disc) => Some(disc),
                Err(e) => {
                    crate::log_lifecycle!(
                        warn,
                        "[mesh-discovery] Failed to start discovery manager: {}",
                        e
                    );
                    None
                }
            };

        Some(Arc::new(Self {
            server: server_opt,
            discovery: discovery_opt,
            bridge: Some(bridge),
            router: Some(router),
        }))
    }
}
