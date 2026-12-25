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
        let resolver: Arc<dyn crate::mesh::mailbox::ArtifactVersionResolver> = Arc::new(
            crate::mesh::mailbox::CatalogArtifactResolver::new(Arc::clone(catalog)),
        );
        mailbox.set_artifact_resolver(Arc::clone(&resolver)).await;
        // Logical-session leg (mailbox slice 2, issue #135; production
        // wiring #1379): delivered envelopes group into correlation
        // threads and the wake payload carries each thread's bounded
        // rehydrated context instead of raw envelopes. The materializer
        // runs without a CAS store in v1 — the CAS leg is built after
        // the mailbox leg in `MeshStack::start`, so the freshness gate
        // runs on the catalog resolver and referenced artifacts render
        // as fresh references (content joins later via a CAS fetch).
        let logical = Arc::new(crate::mesh::LogicalSessionManager::new(
            Arc::new(crate::mesh::ThreadStore::new()),
            crate::mesh::ThreadRehydrator::new(Arc::new(crate::mesh::FreshnessMaterializer::new(
                resolver, None,
            ))),
        ));
        mailbox.set_logical_sessions(Arc::clone(&logical)).await;
        // Restart continuity: replay the restored journal's delivered
        // envelopes into the thread store so a resumed thread still
        // carries its earlier turns (issue #1379). Delivered-only —
        // queued/acked mail belongs to the outbound path, not threads.
        let delivered: Vec<crate::mesh::mailbox::MailboxEnvelope> = mailbox
            .journal()
            .await
            .into_iter()
            .filter(|e| e.event == crate::mesh::mailbox::MailboxJournalEvent::Delivered)
            .map(|e| e.envelope)
            .collect();
        if !delivered.is_empty() {
            logical.record_delivered(&delivered).await;
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::mailbox::{MailboxEnvelope, MailboxMessageType};
    use crate::mesh::NodeIdentity;

    /// Issue #1379: production wiring must bind the logical-session leg —
    /// a delivered envelope's wake carries rehydrated thread context, not
    /// just raw envelopes — and the journal replay must restore earlier
    /// turns into the thread store across a restart-shaped rebuild.
    #[tokio::test]
    async fn wire_mailbox_leg_binds_logical_sessions_and_replays_journal() {
        let me = NodeIdentity::generate(Some("legs-me".to_string()));
        let peer = NodeIdentity::generate(Some("legs-peer".to_string()));
        let mesh_dir = tempfile::TempDir::new().expect("mesh state dir");
        let mesh_config = MeshConfig {
            state_dir: Some(mesh_dir.path().to_string_lossy().into_owned()),
            ..MeshConfig::default()
        };
        let catalog = Arc::new(CatalogStore::new_in_memory());

        // Seed phase: a first mailbox (journal store only, no logical leg)
        // delivers one inbound envelope into the on-disk journal.
        let seed_dir = mesh_dir.path();
        let seed = Arc::new(crate::mesh::mailbox::AgentMailbox::new(me.clone()));
        seed.set_journal_store(seed_dir.join("mailbox-journal.jsonl"))
            .await;
        let seed_env = MailboxEnvelope::new(
            peer.node_urn.clone(),
            me.node_urn.clone(),
            MailboxMessageType::TaskRequest,
            serde_json::json!({ "text": "seed turn" }),
        )
        .with_correlation_id("thread-1379")
        .signed(&peer)
        .expect("sign seed");
        let seed_peer = crate::mesh::MeshPeer {
            node_id: peer.node_id.clone(),
            node_urn: peer.node_urn.clone(),
            alias: peer.alias.clone(),
            public_key_base64: peer.public_key_base64.clone(),
            trust_tier: crate::mesh::TrustTier::Worker,
            endpoints: vec!["127.0.0.1:9".to_string()],
            first_seen_at: 1,
            last_seen_at: 1,
            pinned_at: 1,
            allowed_projects: vec!["*".to_string()],
            last_seen_seq: 0,
        };
        assert!(seed.accept_inbound(&seed_peer, &seed_env).await.accepted);

        // Production wiring: the leg under test.
        let wake_dir = tempfile::TempDir::new().expect("wake dir");
        let wake = Arc::new(WakeManager::with_options(
            wake_dir.path().join("wake.json"),
            4,
            8192,
            16,
            0,
        ));
        let captured: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
        let captured_by_runner = Arc::clone(&captured);
        wake.set_runner(Arc::new(move |prompt, _cwd| {
            captured_by_runner.lock().unwrap().push(prompt);
            tokio::spawn(async { "inspected".to_string() })
        }));
        wake.add_subscription(
            "mesh-inbox".to_string(),
            "mailbox.*".to_string(),
            "Inspect the mesh inbox".to_string(),
            None,
            Some(0),
            None,
            None,
        )
        .await
        .expect("subscription");

        let mailbox = wire_mailbox_leg(&me, &[], &mesh_config, wake, Some(&catalog)).await;

        // A second turn on the same correlation thread: its wake must
        // carry BOTH turns as rehydrated thread context (seed replayed
        // from the journal + the live delivery), proving the leg is
        // bound and restart continuity works.
        let live_env = MailboxEnvelope::new(
            peer.node_urn.clone(),
            me.node_urn.clone(),
            MailboxMessageType::TaskRequest,
            serde_json::json!({ "text": "second turn" }),
        )
        .with_correlation_id("thread-1379")
        .signed(&peer)
        .expect("sign live");
        assert!(mailbox.accept_inbound(&seed_peer, &live_env).await.accepted);

        let prompts = captured.lock().unwrap().clone();
        assert_eq!(prompts.len(), 1, "drain must fire exactly one wake");
        assert!(
            prompts[0].contains("\"threads\""),
            "wired mailbox must fire the logical-session wake branch: {}",
            prompts[0]
        );
        assert!(
            prompts[0].contains("seed turn"),
            "journal replay must restore the seed turn: {}",
            prompts[0]
        );
        assert!(
            prompts[0].contains("second turn"),
            "live turn must join the thread: {}",
            prompts[0]
        );
        assert_eq!(mailbox.stats().await.wakes_fired, 1);
    }
}
