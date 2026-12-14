//! Late-binding stack cell for the daemon's fleet-mesh handles.
//! Split out of `kit.rs` (#960) to keep both files under the
//! length ratchet; `kit` re-exports [`MeshHandleSet`] so existing
//! `crate::engine::kit::MeshHandleSet` paths keep working.

use std::sync::Arc;

/// Late-binding cell for the constructed [`MeshStack`].
///
/// The mesh stack starts AFTER the tool registry in `main` (the inbound
/// worker sandbox must snapshot the registry first). Tools like
/// [`TeamTool`] clone [`HeadlessEngineKit`] at construction — before the
/// mesh exists — so plain `Option<Arc<..>>` fields froze as `None`
/// forever: remote-pinned dispatch then resolved reachability against a
/// server it could never see (`active_peer_ids` always empty ⇒
/// `reachable=false` despite live ESTAB sessions). [`MeshHandleSet`]
/// holds ONE shared cell (`Arc<RwLock<Option<Arc<MeshStack>>>>`): every
/// kit clone holds the same inner `Arc`, and all four handles
/// (server/discovery/peers/remote dispatcher) are *derived* from the
/// bound stack at read time — peers from `server.state.registry` (the
/// same Arc the registry-reload watcher refreshes, so dispatch reads
/// and reloads cannot diverge), the dispatcher wrapping the stack's
/// router on demand. One cell means one lock per snapshot: multi-slot
/// readers can never straddle a bind and mix generations (#1077).
///
/// [`TeamTool`]: crate::tools::builtins::team_tool::TeamTool
/// [`MeshStack`]: crate::mesh::MeshStack
#[derive(Default)]
pub struct MeshHandleSet {
    stack: Arc<std::sync::RwLock<Option<Arc<crate::mesh::MeshStack>>>>,
    /// Test-only dispatcher override (custom timeouts/fakes in tests).
    /// Production never sets it: the dispatcher is always derived from
    /// the bound stack's router. Kept `pub` (hidden) because
    /// integration tests link the non-`cfg(test)` lib build.
    dispatcher_override: Arc<
        std::sync::RwLock<
            Option<Arc<dyn crate::tools::builtins::remote_proxy::RemoteToolDispatcher>>,
        >,
    >,
}

impl Clone for MeshHandleSet {
    fn clone(&self) -> Self {
        Self {
            stack: Arc::clone(&self.stack),
            dispatcher_override: Arc::clone(&self.dispatcher_override),
        }
    }
}

/// One atomic read of the cell (#1077): every derived handle comes
/// from the same stack generation, so a reader can never observe a
/// half-bound mix. All getters derive from the captured stack.
pub struct MeshHandleSnapshot {
    stack: Option<Arc<crate::mesh::MeshStack>>,
    dispatcher_override:
        Option<Arc<dyn crate::tools::builtins::remote_proxy::RemoteToolDispatcher>>,
}

impl MeshHandleSnapshot {
    /// The bound stack itself, when mesh is up.
    pub fn stack(&self) -> Option<&Arc<crate::mesh::MeshStack>> {
        self.stack.as_ref()
    }

    pub fn server(&self) -> Option<Arc<crate::mesh::MeshTransportServer>> {
        self.stack.as_ref().and_then(|s| s.server().cloned())
    }

    pub fn discovery(&self) -> Option<Arc<crate::mesh::MeshDiscoveryManager>> {
        self.stack.as_ref().and_then(|s| s.discovery().cloned())
    }

    pub fn peers(&self) -> Option<Arc<tokio::sync::RwLock<crate::mesh::PeerRegistry>>> {
        self.server().map(|srv| Arc::clone(&srv.state.registry))
    }

    /// The override when a test set one, else a dispatcher wrapping
    /// the stack's router (derived per read — the wrap is a 3-line
    /// constructor, so storing it per bind was pure divergence risk).
    pub fn remote_dispatcher(
        &self,
    ) -> Option<Arc<dyn crate::tools::builtins::remote_proxy::RemoteToolDispatcher>> {
        if let Some(d) = &self.dispatcher_override {
            return Some(Arc::clone(d));
        }
        self.stack.as_ref().and_then(|s| {
            s.router().map(|router| {
                Arc::new(crate::mesh::MeshToolDispatcher::new(Arc::clone(router)))
                    as Arc<dyn crate::tools::builtins::remote_proxy::RemoteToolDispatcher>
            })
        })
    }
}

impl MeshHandleSet {
    /// Snapshot of both cells (#1077). Each cell is read under its own
    /// lock; the dispatcher override is test-only and never written
    /// concurrently in production, so the two reads cannot observe a
    /// torn production state.
    pub fn snapshot(&self) -> MeshHandleSnapshot {
        MeshHandleSnapshot {
            stack: self.stack.read().ok().and_then(|i| i.clone()),
            dispatcher_override: self.dispatcher_override.read().ok().and_then(|i| i.clone()),
        }
    }

    pub fn server(&self) -> Option<Arc<crate::mesh::MeshTransportServer>> {
        self.snapshot().server()
    }

    pub fn discovery(&self) -> Option<Arc<crate::mesh::MeshDiscoveryManager>> {
        self.snapshot().discovery()
    }

    pub fn peers(&self) -> Option<Arc<tokio::sync::RwLock<crate::mesh::PeerRegistry>>> {
        self.snapshot().peers()
    }

    pub fn remote_dispatcher(
        &self,
    ) -> Option<Arc<dyn crate::tools::builtins::remote_proxy::RemoteToolDispatcher>> {
        self.snapshot().remote_dispatcher()
    }

    /// Test-only seam: override the derived remote dispatcher (custom
    /// timeouts, failing fakes). Production binds via
    /// [`Self::bind_stack`] and never calls this. The override wins
    /// over derivation and survives binds; `None` clears it.
    #[doc(hidden)]
    pub fn set_remote_dispatcher(
        &self,
        dispatcher: Option<Arc<dyn crate::tools::builtins::remote_proxy::RemoteToolDispatcher>>,
    ) {
        if let Ok(mut guard) = self.dispatcher_override.write() {
            *guard = dispatcher;
        }
    }

    /// Bind the constructed mesh stack into the shared cell (#960
    /// Option B): every kit clone sees it at call time. A partial
    /// stack (bind failure: server `None`, router `Some`) binds
    /// whole — getters derive `None` for the missing slots, exactly
    /// as the former per-handle setters behaved. `None` (mesh
    /// disabled) is a no-op.
    pub fn bind_stack(&self, stack: Option<Arc<crate::mesh::MeshStack>>) {
        let Some(stack) = stack else { return };
        if let Ok(mut guard) = self.stack.write() {
            *guard = Some(stack);
        }
    }

    /// Like [`Self::bind_stack`], but only fills an empty cell
    /// (#960): the `assemble_shared_state` backstop for kits already
    /// bound at the `main` call site must not overwrite the live
    /// stack.
    pub fn bind_stack_if_empty(&self, stack: Option<Arc<crate::mesh::MeshStack>>) {
        let Some(stack) = stack else { return };
        if let Ok(mut guard) = self.stack.write() {
            if guard.is_none() {
                *guard = Some(stack);
            }
        }
    }
}
