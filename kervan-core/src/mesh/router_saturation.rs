use super::cas::CasAck;
use super::framing::{
    MeshFrame, MeshFrameType, AGENT_MAILBOX_STREAM_ID, CAS_STREAM_ID, FEDERATED_SEARCH_STREAM_ID,
};
use super::mailbox::{MailboxAck, MailboxEnvelope};
use super::noise::NoiseSession;
use super::router::MeshStreamRouter;
use super::search::{FederatedSearchRequest, FederatedSearchResponse};
use crate::mesh::cas::FetchArtifactRequest;
use std::sync::Arc;

impl MeshStreamRouter {
    /// Negative acks for inbound frames refused at the concurrency cap (#448).
    pub(super) fn refuse_saturated_mailbox(
        &self,
        node_id: &str,
        session: &Arc<NoiseSession>,
        frame: MeshFrame,
    ) {
        eprintln!(
            "[mesh-router] [warn] mailbox envelope from peer '{node_id}' refused: inbound handler cap saturated"
        );
        if let Some(envelope) = Self::decrypt_and_parse::<MailboxEnvelope>(
            session,
            &frame.payload,
            node_id,
            "MailboxEnvelope",
        ) {
            let ack = MailboxAck {
                message_id: envelope.message_id,
                accepted: false,
                reason: Some(super::mailbox::MAILBOX_INBOX_OVERFLOW_REASON.to_string()),
            };
            if let Ok(bytes) = serde_json::to_vec(&ack) {
                self.send_frame_encrypted(
                    node_id,
                    AGENT_MAILBOX_STREAM_ID,
                    MeshFrameType::MailboxAck,
                    &bytes,
                );
            }
        }
    }

    pub(super) fn refuse_saturated_search(
        &self,
        node_id: &str,
        session: &Arc<NoiseSession>,
        frame: MeshFrame,
    ) {
        eprintln!(
            "[mesh-router] [warn] federated search from peer '{node_id}' refused: inbound handler cap saturated"
        );
        if let Some(request) = Self::decrypt_and_parse::<FederatedSearchRequest>(
            session,
            &frame.payload,
            node_id,
            "FederatedSearchRequest",
        ) {
            let response = FederatedSearchResponse {
                request_id: request.request_id,
                peer_node_id: self.identity.node_id.clone(),
                peer_alias: String::new(),
                results: Vec::new(),
                execution_ms: 0,
            };
            if let Ok(bytes) = serde_json::to_vec(&response) {
                self.send_frame_encrypted(
                    node_id,
                    FEDERATED_SEARCH_STREAM_ID,
                    MeshFrameType::FederatedSearchResponse,
                    &bytes,
                );
            }
        }
    }

    pub(super) fn refuse_saturated_cas_fetch(
        &self,
        node_id: &str,
        session: &Arc<NoiseSession>,
        frame: MeshFrame,
    ) {
        eprintln!(
            "[mesh-router] [warn] CAS fetch from peer '{node_id}' refused: inbound handler cap saturated"
        );
        if let Some(req) = Self::decrypt_and_parse::<FetchArtifactRequest>(
            session,
            &frame.payload,
            node_id,
            "FetchArtifactRequest",
        ) {
            let ack = CasAck {
                transfer_id: req.transfer_id,
                urn: req.urn,
                ok: false,
                sha256: String::new(),
                reason: Some("node busy: inbound handler cap saturated; retry".to_string()),
            };
            if let Ok(bytes) = serde_json::to_vec(&ack) {
                self.send_frame_encrypted(node_id, CAS_STREAM_ID, MeshFrameType::CasAck, &bytes);
            }
        }
    }

    /// Fire-and-forget encrypted send used by the refusal helpers.
    fn send_frame_encrypted(
        &self,
        node_id: &str,
        stream_id: u16,
        frame_type: MeshFrameType,
        plaintext: &[u8],
    ) {
        let cipher = {
            let conns = self.connections.lock().unwrap_or_else(|e| e.into_inner());
            match conns.get(node_id) {
                Some(conn) => match conn.session.encrypt(plaintext) {
                    Ok(c) => c,
                    Err(_) => return,
                },
                None => return,
            }
        };
        self.send_frame(node_id, MeshFrame::new(stream_id, frame_type, cipher));
    }
}
