// Mailbox response formatting helpers (split from mesh.rs).
use super::*;

pub(crate) fn scm_mailbox_now_secs() -> u64 {
    kervan_core::utils::time::now_secs()
}

pub(crate) async fn scm_mailbox_resolve(
    shared: &SharedState,
) -> Option<Arc<kervan_core::mesh::mailbox::AgentMailbox>> {
    let srv = shared.mesh_server()?;
    let router = srv.state.stream_router.read().await.clone()?;
    router.mailbox().await
}

pub(crate) async fn scm_mailbox_peers(shared: &SharedState) -> Vec<MeshPeer> {
    if let Some(srv) = shared.mesh_server() {
        refresh_registry(&srv.state.registry).await;
        return srv.state.registry.read().await.list_peers();
    }
    Vec::new()
}

pub(crate) fn scm_mailbox_message_json(
    envelope: &kervan_core::mesh::mailbox::MailboxEnvelope,
    peers: &[MeshPeer],
    own: Option<(&str, &str)>,
) -> serde_json::Value {
    // Envelope endpoints are node URNs; registry peers key on the bare hex id.
    let sender_node_id =
        kervan_core::mesh::mailbox::node_id_from_urn(&envelope.from_node).unwrap_or_default();
    let matched = peers.iter().find(|peer| peer.node_id == sender_node_id);
    // Self-addressed mail (from == own urn, loopback notes) never matches a
    // pinned peer: resolve provenance to "self" instead of the misleading
    // "unknown_peer" (issue #186). The "self" attestation status is earned —
    // the signature must verify against the node's OWN key, because the
    // inbound gate only checks the *sender peer's* pinned key, so a pinned
    // peer could otherwise forge `from_node = our urn` mail.
    let self_key: Option<&str> =
        own.and_then(|(urn, key)| (urn == envelope.from_node).then_some(key));
    let is_self = self_key.is_some();
    let attestation_status = if let Some(own_key) = self_key {
        if envelope.attestation.is_none() {
            "missing"
        } else if envelope.verify_attestation(own_key) {
            "self"
        } else {
            "invalid"
        }
    } else {
        match envelope.attestation {
            None => "missing",
            Some(_) => match matched {
                Some(peer) if envelope.verify_attestation(&peer.public_key_base64) => "verified",
                Some(_) => "invalid",
                None => "unknown_peer",
            },
        }
    };
    json!({
        "message_id": envelope.message_id,
        "from": envelope.from_node,
        "to": envelope.to_node,
        "type": envelope.message_type.as_str(),
        "payload": envelope.payload,
        "correlation_id": envelope.correlation_id,
        "reply_to": envelope.reply_to,
        "created_at": envelope.created_at,
        "expires_at": envelope.expires_at,
        "ref_artifact_urn": envelope.ref_artifact_urn,
        "ref_artifact_hash": envelope.ref_artifact_hash,
        "sender_tier": envelope.sender_tier,
        "provenance": {
            "peer": if is_self {
                "self".to_string()
            } else {
                matched
                    .map(|peer| peer.node_id.clone())
                    .unwrap_or_else(|| "unknown_peer".to_string())
            },
            "alias": if is_self {
                Some("self".to_string())
            } else {
                matched.map(|peer| peer.alias.clone())
            },
            "tier": if is_self {
                Some(envelope.sender_tier)
            } else {
                matched.map(|peer| peer.trust_tier)
            },
            "attestation": attestation_status,
        },
    })
}
