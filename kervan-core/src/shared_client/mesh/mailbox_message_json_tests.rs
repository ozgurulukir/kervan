//! Mailbox JSON formatting tests (split from mesh.rs).
use super::*;
use kervan_core::mesh::mailbox::{MailboxEnvelope, MailboxMessageType};

fn identity(alias: &str) -> NodeIdentity {
    NodeIdentity::generate(Some(alias.to_string()))
}

fn peer_record(id: &NodeIdentity, tier: TrustTier) -> MeshPeer {
    MeshPeer {
        node_id: id.node_id.clone(),
        node_urn: id.node_urn.clone(),
        alias: id.alias.clone(),
        public_key_base64: id.public_key_base64.clone(),
        trust_tier: tier,
        endpoints: vec![],
        first_seen_at: 1,
        last_seen_at: 1,
        pinned_at: 1,
        allowed_projects: vec!["*".to_string()],
        last_seen_seq: 0,
    }
}

fn envelope(sender: &NodeIdentity, receiver: &NodeIdentity) -> MailboxEnvelope {
    MailboxEnvelope::new(
        sender.node_urn.clone(),
        receiver.node_urn.clone(),
        MailboxMessageType::StatusPing,
        serde_json::json!({ "note": "hi" }),
    )
}

#[test]
fn message_json_resolves_provenance_by_node_id() {
    let sender = identity("sender");
    let receiver = identity("receiver");
    let envelope = envelope(&sender, &receiver).signed(&sender).unwrap();
    let peers = vec![peer_record(&sender, TrustTier::Worker)];

    let value = scm_mailbox_message_json(&envelope, &peers, None);
    let provenance = &value["provenance"];
    assert_eq!(
        provenance["peer"].as_str(),
        Some(sender.node_id.as_str()),
        "from_node is a URN while peers key on the bare hex node id"
    );
    assert_eq!(provenance["alias"].as_str(), Some("sender"));
    assert_eq!(provenance["tier"].as_str(), Some("worker"));
    assert_eq!(provenance["attestation"].as_str(), Some("verified"));
}

#[test]
fn message_json_degrades_unpinned_and_unattested_senders() {
    let sender = identity("sender");
    let receiver = identity("receiver");

    let mut bare = envelope(&sender, &receiver);
    bare.ref_artifact_urn = Some("urn:kervan:artifact:proj:x".to_string());
    bare.ref_artifact_hash = Some("hash-v1".to_string());
    let value = scm_mailbox_message_json(&bare, &[], None);
    assert_eq!(value["provenance"]["peer"].as_str(), Some("unknown_peer"));
    assert_eq!(value["provenance"]["attestation"].as_str(), Some("missing"));
    assert_eq!(
        value["ref_artifact_urn"].as_str(),
        Some("urn:kervan:artifact:proj:x")
    );
    assert_eq!(value["ref_artifact_hash"].as_str(), Some("hash-v1"));

    let attested = envelope(&sender, &receiver).signed(&sender).unwrap();
    let value = scm_mailbox_message_json(&attested, &[], None);
    assert_eq!(
        value["provenance"]["attestation"].as_str(),
        Some("unknown_peer")
    );
}

#[test]
fn message_json_flags_key_mismatch_as_invalid() {
    let sender = identity("sender");
    let impostor = identity("impostor");
    let receiver = identity("receiver");
    let envelope = envelope(&sender, &receiver).signed(&sender).unwrap();
    let mut foreign_key = peer_record(&sender, TrustTier::Worker);
    foreign_key.public_key_base64 = impostor.public_key_base64.clone();
    let peers = vec![foreign_key];

    let value = scm_mailbox_message_json(&envelope, &peers, None);
    assert_eq!(
        value["provenance"]["peer"].as_str(),
        Some(sender.node_id.as_str())
    );
    assert_eq!(value["provenance"]["attestation"].as_str(), Some("invalid"));
}

/// Self-addressed mail (from == own urn) resolves provenance to "self",
/// not "unknown_peer" — even when attested and unpinned (issue #186).
#[test]
fn message_json_resolves_self_addressed_as_self() {
    let me = identity("me");
    let envelope = envelope(&me, &me).signed(&me).unwrap();
    let value = scm_mailbox_message_json(
        &envelope,
        &[],
        Some((me.node_urn.as_str(), me.public_key_base64.as_str())),
    );
    let provenance = &value["provenance"];
    assert_eq!(provenance["peer"].as_str(), Some("self"));
    assert_eq!(provenance["alias"].as_str(), Some("self"));
    assert_eq!(provenance["attestation"].as_str(), Some("self"));
    assert_eq!(provenance["tier"].as_str(), Some("worker"));
}

/// Unsigned loopback mail is "self" provenance with a "missing"
/// attestation — the peer/alias resolution must not depend on signing.
#[test]
fn message_json_self_addressed_unsigned_is_missing_attestation() {
    let me = identity("me");
    let envelope = envelope(&me, &me);
    let value = scm_mailbox_message_json(
        &envelope,
        &[],
        Some((me.node_urn.as_str(), me.public_key_base64.as_str())),
    );
    assert_eq!(value["provenance"]["peer"].as_str(), Some("self"));
    assert_eq!(value["provenance"]["attestation"].as_str(), Some("missing"));
}

/// A pinned peer can deliver mail whose `from_node` string-equals our own
/// URN (the inbound gate verifies against the *sender's* pinned key, and
/// `signer_node_urn == from_node` is a plain string check). Such a forged
/// envelope must render "invalid" — under the pre-fix rule it showed
/// "self" because any present attestation was trusted (issue #186).
#[test]
fn message_json_rejects_forged_self_attestation() {
    let me = identity("me");
    let forger = identity("forger");
    let mut forged = envelope(&me, &me).signed(&forger).unwrap();
    // Spoof the signer URN to pass the `signer_node_urn == from_node`
    // string check while keeping the forger's signature bytes.
    if let Some(attestation) = forged.attestation.as_mut() {
        attestation.signer_node_urn = me.node_urn.clone();
    }
    let value = scm_mailbox_message_json(
        &forged,
        &[],
        Some((me.node_urn.as_str(), me.public_key_base64.as_str())),
    );
    assert_eq!(value["provenance"]["peer"].as_str(), Some("self"));
    assert_eq!(value["provenance"]["attestation"].as_str(), Some("invalid"));
}
