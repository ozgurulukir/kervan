//! Router leg construction for the mesh stack (#960): the mailbox,
//! federated search, and CAS legs built during `MeshStack::start` and
//! handed to `MeshStreamRouter::install_legs` as one `RouterLegs`
//! bundle, before the transport server starts. Split out of
//! `stack.rs` so the construction module stays under the file-length
//! cap; the ordering contract (legs before server start, scrubber
//! attached right after the bridge) lives in `stack.rs` module docs
//! and at the call sites there.
//!
//! Two-phase by necessity: the mailbox↔router wiring is cyclic (the
//! router installs itself as the mailbox's wire dispatcher), so legs
//! are constructed here and installed by the router in one step.
//! Several legs are legitimately absent in production (CAS store
//! failure, missing search scatter) and stay `None` in the bundle —
//! their missing-leg branches are pinned fail-closed semantics.

use std::sync::Arc;

use crate::config::MeshConfig;
use crate::engine::catalog::CatalogStore;
use crate::engine::memory::MemoryStore;
use crate::engine::projects::ProjectRegistry;
use crate::engine::wake::WakeManager;
use crate::mesh::mailbox::AgentMailbox;
use crate::mesh::search::FederatedSearchScatter;
use crate::mesh::{CasLeg, MeshWorker, NodeIdentity, SearchLeg};
use crate::tools::builtins::UnifiedSearchTool;

/// Store-and-forward agent mailbox leg (Stream 0x04, issue #115):
/// enveloped messages survive peer downtime, flush on the next
/// connect, and drain into a wake session. Payloads are data,
/// never instructions.
pub(super) async fn wire_mailbox_leg(
    identity: &NodeIdentity,
    wire_secrets: &[String],
    mesh_config: &MeshConfig,
    wake_manager: Arc<WakeManager>,
    catalog: Option<&Arc<CatalogStore>>,
) -> Arc<AgentMailbox> {
    let mailbox = Arc::new(AgentMailbox::new(identity.clone())
            // Envelope payloads are scrubbed pre-sign with the
            // same secret set, so the router's final wire pass
            // stays a no-op for mailbox frames (#643).
            .with_exact_secrets(wire_secrets));
    // Oversight journal persists across restarts (issue #192):
    // JSONL in the mesh state dir, seeded back at startup.
    mailbox
        .set_journal_store(
            crate::mesh::resolve_mesh_state_dir(Some(mesh_config)).join("mailbox-journal.jsonl"),
        )
        .await;
    mailbox.load_journal().await;
    mailbox.set_wake(wake_manager).await;
    if let Some(catalog) = catalog {
        mailbox
            .set_artifact_resolver(Arc::new(
                crate::mesh::mailbox::CatalogArtifactResolver::new(Arc::clone(catalog)),
            ))
            .await;
    }
    mailbox
}

/// Federated search leg: inbound Stream 0x08 queries are answered from
/// the same memory/catalog layers the local `UnifiedSearchTool` reads;
/// outbound scatter queries reuse the router as their per-peer
/// dispatcher. Only called when a scatter exists — the caller leaves
/// the bundle slot `None` otherwise (pinned missing-leg semantics).
pub(super) fn wire_search_leg(
    identity: &NodeIdentity,
    memory_store: Arc<MemoryStore>,
    catalog: Option<Arc<CatalogStore>>,
    project_registry: Option<Arc<ProjectRegistry>>,
    scatter: &Arc<FederatedSearchScatter>,
) -> SearchLeg {
    let handler = Arc::new(crate::mesh::search::FederatedSearchHandler::new(
        identity.clone(),
    ));
    let local_search: crate::mesh::router::LocalFederatedSearch =
        Arc::new(move |req: crate::mesh::search::FederatedSearchRequest| {
            let tool = UnifiedSearchTool::new(
                Arc::clone(&memory_store),
                catalog.clone(),
                project_registry.clone(),
            );
            Box::pin(async move { tool.local_federated_results(&req).await })
        });
    SearchLeg {
        handler,
        scatter: Arc::clone(scatter),
        local: local_search,
    }
}

/// CAS legs: content-addressed store on the worker (origin-side
/// provenance into this node's catalog, #208 W5) and the serve leg for
/// the router bundle. A store-open failure returns `None` — both legs
/// stay uninstalled (pinned missing-leg semantics, not a stack
/// failure). The worker-side store/catalog installs happen here,
/// before the bundle is handed to the router.
pub(super) fn wire_cas_leg(
    mesh_worker: &Arc<MeshWorker>,
    mesh_config: &MeshConfig,
    catalog: Option<&Arc<CatalogStore>>,
) -> Option<CasLeg> {
    let cas_cache_dir = crate::mesh::state::resolve_mesh_state_dir(Some(mesh_config))
        .join("cache")
        .join("cas");
    let cas_store =
        crate::mesh::cas::CasStore::with_budget(cas_cache_dir, mesh_config.cas_budget_bytes)
            .ok()?;
    let cas_store = Arc::new(cas_store);
    mesh_worker.set_cas_store(cas_store.clone());
    if let Some(catalog) = catalog {
        mesh_worker.set_catalog_store((**catalog).clone());
    }
    let cas_serve = crate::mesh::cas::CasServeHandler::from_store(cas_store.clone());
    Some(CasLeg {
        store: cas_store,
        serve: cas_serve,
        max_bytes: crate::mesh::cas::CAS_MAX_TRANSFER_BYTES,
    })
}
