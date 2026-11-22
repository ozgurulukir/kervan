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

/// NACK builders for inbound frames refused at the concurrency cap (#448).
/// Kept pure so the refusal shape is directly testable without a live Noise
/// session; the wire-facing helpers below only decrypt/parse and send these.
fn saturated_mailbox_ack(message_id: &str) -> MailboxAck {
    MailboxAck {
        message_id: message_id.to_string(),
        accepted: false,
        reason: Some(super::mailbox::MAILBOX_INBOX_OVERFLOW_REASON.to_string()),
    }
}

fn saturated_search_response(request_id: &str, node_id: &str) -> FederatedSearchResponse {
    FederatedSearchResponse {
        request_id: request_id.to_string(),
        peer_node_id: node_id.to_string(),
        peer_alias: String::new(),
        results: Vec::new(),
        execution_ms: 0,
    }
}

fn saturated_cas_ack(transfer_id: &str, urn: &str) -> CasAck {
    CasAck {
        transfer_id: transfer_id.to_string(),
        urn: urn.to_string(),
        ok: false,
        sha256: String::new(),
        reason: Some("node busy: inbound handler cap saturated; retry".to_string()),
    }
}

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
            let ack = saturated_mailbox_ack(&envelope.message_id);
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
            let response = saturated_search_response(&request.request_id, &self.identity.node_id);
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
            let ack = saturated_cas_ack(&req.transfer_id, &req.urn);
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
        let conns = self.connections.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(conn) = conns.get(node_id) {
            // Serialize encrypt+enqueue under the session's shared send_lock (#521)
            let _send_guard = conn
                .session
                .send_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Ok(c) = conn.session.encrypt(plaintext) {
                let _ = conn.tx.try_send(MeshFrame::new(stream_id, frame_type, c));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saturated_mailbox_ack_is_an_explicit_refusal() {
        let ack = saturated_mailbox_ack("msg-42");
        assert_eq!(ack.message_id, "msg-42");
        assert!(!ack.accepted, "saturated mailbox must negative-ack");
        assert!(
            ack.reason.as_deref().is_some_and(|r| !r.is_empty()),
            "refusal must carry a machine-readable reason"
        );
    }

    #[test]
    fn saturated_search_response_correlates_and_is_empty() {
        let resp = saturated_search_response("req-7", "node-b");
        assert_eq!(resp.request_id, "req-7", "request id must be echoed");
        assert_eq!(resp.peer_node_id, "node-b");
        assert!(resp.results.is_empty());
        assert_eq!(resp.execution_ms, 0);
    }

    #[test]
    fn saturated_cas_ack_keeps_transfer_identity_and_reason() {
        let ack = saturated_cas_ack("tx-9", "urn:kervan:artifact:p:x");
        assert_eq!(ack.transfer_id, "tx-9");
        assert_eq!(ack.urn, "urn:kervan:artifact:p:x");
        assert!(!ack.ok);
        assert!(ack.sha256.is_empty());
        assert!(ack.reason.as_deref().is_some_and(|r| r.contains("retry")));
    }
}

#[cfg(test)]
mod saturation_wire_tests {
    use super::*;
    use crate::mesh::cas_test_support::CasTestHarness;

    /// The CAS saturation refusal must go out over the paired Noise session as
    /// a correlated negative ack, never as a silent drop (#448, #605).
    #[tokio::test]
    async fn saturated_cas_fetch_sends_correlated_nack_over_paired_session() {
        let mut h = CasTestHarness::new(&["proj-a"], true, 1024).await;
        let sha = "ab".repeat(32);
        let frame = h.fetch_frame("urn:kervan:artifact:proj-a:blob", &sha, 0);

        h.router
            .refuse_saturated_cas_fetch(&h.peer_id.node_id, &h.local, frame);

        let ack_frame = h.next_frame().await;
        assert_eq!(ack_frame.frame_type, MeshFrameType::CasAck);
        assert_eq!(ack_frame.stream_id, CAS_STREAM_ID);
        let plain = h.remote.decrypt(&ack_frame.payload).expect("decrypt ack");
        let ack: CasAck = serde_json::from_slice(&plain).expect("parse ack");
        assert_eq!(ack.transfer_id, "tx-test");
        assert_eq!(ack.urn, "urn:kervan:artifact:proj-a:blob");
        assert!(!ack.ok);
        assert!(
            ack.reason
                .as_deref()
                .is_some_and(|r| r.contains("node busy")),
            "{ack:?}"
        );
        assert!(
            h.outbound.try_recv().is_err(),
            "refusal sends exactly one ack"
        );
    }
}
