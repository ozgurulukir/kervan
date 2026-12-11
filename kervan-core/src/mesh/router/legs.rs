//! Construction-time router leg bundle (#960): `RouterLegs` and
//! `MeshStreamRouter::install_legs`, split out of `router.rs` so the
//! allowlist-pinned router file does not grow (file-length ratchet).

use std::sync::Arc;

use super::{LocalFederatedSearch, MeshStreamRouter};
use crate::mesh::bridge::MeshEventBridge;
use crate::mesh::cas::{CasServeHandler, CasStore};
use crate::mesh::mailbox::AgentMailbox;
use crate::mesh::search::{FederatedSearchHandler, FederatedSearchScatter};
use crate::mesh::wire_scrubber::WireScrubber;
use crate::permissions::distributed_gate::DistributedConsentGate;

/// Federated search leg bundle (Stream 0x08): all three slots are
/// required for the leg to be active.
pub(crate) struct SearchLeg {
    pub(crate) handler: Arc<FederatedSearchHandler>,
    pub(crate) scatter: Arc<FederatedSearchScatter>,
    pub(crate) local: LocalFederatedSearch,
}

/// CAS deliverable-transfer leg bundle (Stream 0x06): all slots are
/// required for the leg to be active.
pub(crate) struct CasLeg {
    pub(crate) store: Arc<CasStore>,
    pub(crate) serve: Arc<CasServeHandler>,
    pub(crate) max_bytes: usize,
}

/// Construction-time bundle of every late-bound router leg (#960).
///
/// Production (`MeshStack::start`) builds one `RouterLegs` and installs
/// it via [`MeshStreamRouter::install_legs`] in a single two-phase wire
/// step before the transport server starts, instead of threading ten
/// individual setters. Legs that are legitimately absent in production
/// (CAS store failure, missing search scatter) stay `None` — their
/// missing-leg branches are pinned fail-closed semantics, unchanged.
/// The individual setters remain for test constructions that install
/// legs incrementally.
#[derive(Default)]
pub(crate) struct RouterLegs {
    pub(crate) bridge: Option<Arc<MeshEventBridge>>,
    pub(crate) wire_scrubber: Option<Arc<WireScrubber>>,
    pub(crate) consent_gate: Option<Arc<DistributedConsentGate>>,
    pub(crate) search: Option<SearchLeg>,
    pub(crate) cas: Option<CasLeg>,
    pub(crate) mailbox: Option<Arc<AgentMailbox>>,
}

impl MeshStreamRouter {
    /// Installs a whole [`RouterLegs`] bundle in one wire step (#960):
    /// bridge first, then the wire scrubber (which propagates to the
    /// bridge), consent gate, search, CAS, and mailbox legs. Absent
    /// legs (`None`) are left uninstalled — missing-leg fail-closed
    /// branches are pinned production semantics, not construction
    /// errors. Genuinely late knobs (`set_inbound_concurrency`) and the
    /// bin-facing `consent_gate()` accessor stay outside the bundle.
    pub(crate) async fn install_legs(self: &Arc<Self>, legs: RouterLegs) {
        if let Some(bridge) = legs.bridge {
            self.set_bridge(bridge).await;
        }
        if let Some(scrubber) = legs.wire_scrubber {
            self.set_wire_scrubber(scrubber).await;
        }
        if let Some(gate) = legs.consent_gate {
            self.set_consent_gate(gate).await;
        }
        if let Some(search) = legs.search {
            self.set_search_leg(search.handler, search.scatter, search.local)
                .await;
        }
        if let Some(cas) = legs.cas {
            self.set_cas_leg(cas.store, cas.serve, cas.max_bytes).await;
        }
        if let Some(mailbox) = legs.mailbox {
            self.set_mailbox_leg(mailbox).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::catalog::event_bus::FleetEventBus;
    use crate::mesh::identity::NodeIdentity;
    use crate::mesh::peers::PeerRegistry;
    use std::time::Duration;
    use tokio::sync::RwLock;

    fn test_router(alias: &str) -> (Arc<MeshStreamRouter>, tempfile::TempDir) {
        let identity = NodeIdentity::generate(Some(alias.to_string()));
        let dir = tempfile::TempDir::new().expect("tempdir");
        let registry =
            PeerRegistry::load_or_create(dir.path().join("mesh_peers.json")).expect("registry");
        (
            MeshStreamRouter::new(identity, Arc::new(RwLock::new(registry)), None, None),
            dir,
        )
    }

    #[tokio::test]
    async fn install_legs_default_bundle_is_noop() {
        let (router, _dir) = test_router("legs-default");
        router.install_legs(RouterLegs::default()).await;
        assert!(router.bridge.read().await.is_none());
        assert!(router.wire_scrubber.read().await.is_none());
        assert!(router.consent_gate().await.is_none());
        assert!(router.search_handler.read().await.is_none());
        assert!(router.cas_store.read().await.is_none());
        assert!(router.mailbox.read().await.is_none());
    }

    #[tokio::test]
    async fn install_legs_installs_bridge_scrubber_and_consent_gate() {
        let (router, _router_dir) = test_router("legs-bundle");
        let identity = NodeIdentity::generate(Some("legs-bridge".to_string()));
        let dir = tempfile::TempDir::new().expect("tempdir");
        let registry = Arc::new(RwLock::new(
            PeerRegistry::load_or_create(dir.path().join("mesh_peers.json")).expect("registry"),
        ));
        let bridge = MeshEventBridge::start(identity, Arc::new(FleetEventBus::new(32)), registry);
        let scrubber = Arc::new(WireScrubber::new(&["legs-test-secret".to_string()]));
        let gate = Arc::new(DistributedConsentGate::new(Duration::from_millis(50)));

        router
            .install_legs(RouterLegs {
                bridge: Some(Arc::clone(&bridge)),
                wire_scrubber: Some(Arc::clone(&scrubber)),
                consent_gate: Some(Arc::clone(&gate)),
                ..Default::default()
            })
            .await;

        assert!(Arc::ptr_eq(
            router.bridge.read().await.as_ref().unwrap(),
            &bridge
        ));
        assert!(Arc::ptr_eq(
            router.wire_scrubber.read().await.as_ref().unwrap(),
            &scrubber
        ));
        assert!(Arc::ptr_eq(
            router.consent_gate().await.as_ref().unwrap(),
            &gate
        ));
        // Legs absent from the bundle stay absent: their missing-leg
        // fail-closed branches are unchanged production semantics.
        assert!(router.search_handler.read().await.is_none());
        assert!(router.cas_store.read().await.is_none());
        assert!(router.mailbox.read().await.is_none());
        bridge.shutdown();
    }
}
