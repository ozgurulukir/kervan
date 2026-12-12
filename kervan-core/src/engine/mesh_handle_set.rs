//! Late-binding slot set for the daemon's fleet-mesh handles.
//! Split out of `kit.rs` (#960) to keep both files under the
//! length ratchet; `kit` re-exports [`MeshHandleSet`] so existing
//! `crate::engine::kit::MeshHandleSet` paths keep working.

use std::sync::Arc;

/// Late-binding slot set for the daemon's fleet-mesh handles.
///
/// The mesh transport server, discovery manager, peer registry and remote
/// dispatcher start AFTER the tool registry in `main` (the inbound worker
/// sandbox must snapshot the registry first). Tools like [`TeamTool`]
/// clone [`HeadlessEngineKit`] at construction — before the mesh exists —
/// so plain `Option<Arc<..>>` fields froze as `None` forever: remote-pinned
/// dispatch then resolved reachability against a server it could never see
/// (`active_peer_ids` always empty ⇒ `reachable=false` despite live ESTAB
/// sessions). [`MeshHandleSet`] puts the four handles behind one shared
/// cell: every kit clone holds the same inner `Arc`, so a handle bound at
/// any time is visible to all clones when read at call time.
///
/// [`TeamTool`]: crate::tools::builtins::team_tool::TeamTool
#[derive(Clone, Default)]
pub struct MeshHandleSet {
    inner: Arc<std::sync::RwLock<MeshHandleSetInner>>,
}

#[derive(Default)]
struct MeshHandleSetInner {
    server: Option<Arc<crate::mesh::MeshTransportServer>>,
    discovery: Option<Arc<crate::mesh::MeshDiscoveryManager>>,
    peers: Option<Arc<tokio::sync::RwLock<crate::mesh::PeerRegistry>>>,
    remote_dispatcher: Option<Arc<dyn crate::tools::builtins::remote_proxy::RemoteToolDispatcher>>,
}

impl MeshHandleSet {
    fn write(&self, f: impl FnOnce(&mut MeshHandleSetInner)) {
        if let Ok(mut guard) = self.inner.write() {
            f(&mut guard);
        }
    }

    pub fn set_server(&self, server: Option<Arc<crate::mesh::MeshTransportServer>>) {
        self.write(|i| i.server = server);
    }

    pub fn server(&self) -> Option<Arc<crate::mesh::MeshTransportServer>> {
        self.inner.read().ok().and_then(|i| i.server.clone())
    }

    pub fn set_discovery(&self, discovery: Option<Arc<crate::mesh::MeshDiscoveryManager>>) {
        self.write(|i| i.discovery = discovery);
    }

    pub fn discovery(&self) -> Option<Arc<crate::mesh::MeshDiscoveryManager>> {
        self.inner.read().ok().and_then(|i| i.discovery.clone())
    }

    pub fn set_peers(&self, peers: Option<Arc<tokio::sync::RwLock<crate::mesh::PeerRegistry>>>) {
        self.write(|i| i.peers = peers);
    }

    pub fn peers(&self) -> Option<Arc<tokio::sync::RwLock<crate::mesh::PeerRegistry>>> {
        self.inner.read().ok().and_then(|i| i.peers.clone())
    }

    pub fn set_remote_dispatcher(
        &self,
        dispatcher: Option<Arc<dyn crate::tools::builtins::remote_proxy::RemoteToolDispatcher>>,
    ) {
        self.write(|i| i.remote_dispatcher = dispatcher);
    }

    pub fn remote_dispatcher(
        &self,
    ) -> Option<Arc<dyn crate::tools::builtins::remote_proxy::RemoteToolDispatcher>> {
        self.inner
            .read()
            .ok()
            .and_then(|i| i.remote_dispatcher.clone())
    }

    /// Bind every handle derived from a constructed mesh stack in one
    /// locked write (#960): server and discovery as-is, peers from the
    /// server's own registry Arc (the same Arc the registry-reload
    /// watcher refreshes, so dispatch reads and reloads cannot
    /// diverge), and the remote dispatcher wrapping the stack's
    /// router. A partial stack (bind failure: server `None`, router
    /// `Some`) binds only the handles it has, exactly as the former
    /// per-handle setters at the `main` call site did. `None` (mesh
    /// disabled) is a no-op.
    pub fn bind_stack(&self, stack: Option<&crate::mesh::MeshStack>) {
        let Some(stack) = stack else { return };
        let server = stack.server().cloned();
        let peers = server.as_ref().map(|srv| Arc::clone(&srv.state.registry));
        let dispatcher = stack.router().map(|router| {
            Arc::new(crate::mesh::MeshToolDispatcher::new(Arc::clone(router)))
                as Arc<dyn crate::tools::builtins::remote_proxy::RemoteToolDispatcher>
        });
        let discovery = stack.discovery().cloned();
        self.write(|i| {
            // Only `Some` slots are assigned, mirroring the former
            // per-handle setters: binding never clears a live handle.
            if server.is_some() {
                i.server = server;
            }
            if discovery.is_some() {
                i.discovery = discovery;
            }
            if peers.is_some() {
                i.peers = peers;
            }
            if dispatcher.is_some() {
                i.remote_dispatcher = dispatcher;
            }
        });
    }

    /// Like [`Self::bind_stack`], but only fills slots that are still
    /// `None` (#960): the `assemble_shared_state` backstop for kits
    /// that were already bound at the `main` call site must not
    /// overwrite live handles. Deriving peers/dispatcher here too
    /// (the former backstop filled only server/discovery) is safe for
    /// the same reason: empty slots only.
    pub fn bind_stack_if_empty(&self, stack: Option<&crate::mesh::MeshStack>) {
        let Some(stack) = stack else { return };
        let server = stack.server().cloned();
        let peers = server.as_ref().map(|srv| Arc::clone(&srv.state.registry));
        let dispatcher = stack.router().map(|router| {
            Arc::new(crate::mesh::MeshToolDispatcher::new(Arc::clone(router)))
                as Arc<dyn crate::tools::builtins::remote_proxy::RemoteToolDispatcher>
        });
        let discovery = stack.discovery().cloned();
        self.write(|i| {
            if i.server.is_none() {
                i.server = server;
            }
            if i.discovery.is_none() {
                i.discovery = discovery;
            }
            if i.peers.is_none() {
                i.peers = peers;
            }
            if i.remote_dispatcher.is_none() {
                i.remote_dispatcher = dispatcher;
            }
        });
    }
}
