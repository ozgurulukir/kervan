// Mesh pairing / consent-rejection RPC handlers (split from mesh.rs).
use super::*;

pub(crate) async fn scm_mesh_pair(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    endpoint: String,
) {
    // #1300: fail loud BEFORE any handshake when no mesh server is
    // running. Without the live server there is nowhere to record a
    // quarantined candidate, so the old shadow-identity dial quarantined
    // the peer into the void while the CLI printed an approvable id.
    if shared.mesh_server().is_none() {
        let mut guard = writer.lock().await;
        super::log_send(
            guard
                .send_error(
                    Some(id),
                    JSONRPC_APP_ERROR,
                    "mesh is disabled; set mesh.enabled=true in ~/.kervan/config.json and restart the daemon, then run mesh pair again".to_string(),
                )
                .await,
        );
        return;
    }

    // The guard above guarantees a live server, so the identity/registry
    // come from it — there is no shadow fallback any more (#1300).
    let srv = shared.mesh_server().expect("mesh server checked above");
    let identity = srv.state.identity.clone();
    let registry = srv.state.registry.clone();

    let local_listen_port = shared.mesh_server().map(|s| s.local_addr.port());
    match MeshClient::connect_stream_with_listen_port(
        &endpoint,
        &identity,
        registry.clone(),
        local_listen_port,
    )
    .await
    {
        Ok((outcome, stream_opt)) => {
            let mut guard = writer.lock().await;
            match outcome {
                HandshakeOutcome::Established(session) => {
                    let peer_meta = session.remote_peer.clone();
                    let session_arc = Arc::new(session);
                    if let Some(stream) = stream_opt {
                        if let Some(router) = shared.mesh_router() {
                            router
                                .attach(
                                    peer_meta.node_id.clone(),
                                    session_arc,
                                    stream,
                                    kervan_core::mesh::MeshSubscriptionFilter::all(),
                                )
                                .await;
                        }
                    }
                    super::log_send(
                        guard
                            .send_response(
                                id,
                                json!({
                                    "status": "established",
                                    "peer": peer_meta,
                                }),
                            )
                            .await,
                    );
                }
                HandshakeOutcome::Quarantined {
                    candidate_peer,
                    sas_code,
                    ..
                } => {
                    // Record the outbound candidate in the LOCAL pending map
                    // before advertising it as approvable — same TTL/cap/
                    // admit semantics as the inbound responder insert
                    // (`record_pending_consent`, #1300). Without this the
                    // printed `mesh approve <id>` hint points at a daemon
                    // that has forgotten the candidate (NotFound). The
                    // remote responder records this node on its side too;
                    // approval on either node pins that node's registry.
                    srv.state
                        .record_pending_consent(kervan_core::mesh::PendingConsentItem {
                            candidate_peer: candidate_peer.clone(),
                            sas_code: sas_code.clone(),
                            remote_addr: endpoint.clone(),
                            created_at: kervan_core::utils::time::now_secs(),
                        })
                        .await;
                    super::log_send(
                        guard
                            .send_response(
                                id,
                                json!({
                                    "status": "pending_consent",
                                    "candidate_peer": candidate_peer,
                                    "sas_code": sas_code,
                                }),
                            )
                            .await,
                    );
                }
            }
        }
        Err(e) => {
            let mut guard = writer.lock().await;
            super::log_send(
                guard
                    .send_error(
                        Some(id),
                        JSONRPC_APP_ERROR,
                        format!("Pairing connection failed: {e}"),
                    )
                    .await,
            );
        }
    }
}

pub(crate) async fn scm_mesh_reject_consent(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    node_id: String,
) {
    let mut dropped = false;

    // Tool-consent requests (#636) resolve first — same precedence as the
    // approve path.
    if let Some(srv) = shared.mesh_server() {
        let router = srv.state.stream_router.read().await.clone();
        if let Some(router) = router {
            match router.decide_tool_consent(&node_id, false).await {
                Ok(Some(req)) => {
                    let mut guard = writer.lock().await;
                    super::log_send(
                        guard
                            .send_response(id, json!({ "status": "rejected", "tool_consent": req }))
                            .await,
                    );
                    return;
                }
                Err(msg) => {
                    let mut guard = writer.lock().await;
                    super::log_send(guard.send_error(Some(id), JSONRPC_APP_ERROR, msg).await);
                    return;
                }
                Ok(None) => {}
            }
        }
    }

    if let Some(srv) = shared.mesh_server() {
        match srv.reject_consent_flexible(&node_id).await {
            Ok(d) => dropped = d,
            Err(e) => {
                let mut guard = writer.lock().await;
                super::log_send(
                    guard
                        .send_error(Some(id), JSONRPC_APP_ERROR, e.to_string())
                        .await,
                );
                return;
            }
        }
    }

    let (_, peers_path) = get_state_paths(shared);
    if let Some(srv) = shared.mesh_server() {
        refresh_registry(&srv.state.registry).await;
        let mut reg = srv.state.registry.write().await;
        if let Some(id_found) = reg.find_peer_id(&node_id) {
            let _ = reg.unpin_peer(&id_found);
            dropped = true;
        }
    } else if let Ok(mut reg) = PeerRegistry::load_or_create(&peers_path) {
        if let Some(id_found) = reg.find_peer_id(&node_id) {
            let _ = reg.unpin_peer(&id_found);
            dropped = true;
        }
    }

    let mut guard = writer.lock().await;
    super::log_send(
        guard
            .send_response(
                id,
                json!({ "status": "rejected", "node_id": node_id, "dropped": dropped }),
            )
            .await,
    );
}
