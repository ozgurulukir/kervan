//! Loopback attestation repro test (split from mesh.rs).
use super::scm_mailbox_message_json;
use kervan_core::mesh::identity::NodeIdentity;
use kervan_core::mesh::mailbox::{
    AgentMailbox, MailboxEnvelope, MailboxJournalEvent, MailboxMessageType,
};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The canonical signing bytes exactly as `MailboxEnvelope::signing_bytes`
/// computes them: the envelope clone with the attestation cleared.
fn signing_bytes(envelope: &MailboxEnvelope) -> Vec<u8> {
    let mut unsigned = envelope.clone();
    unsigned.attestation = None;
    serde_json::to_vec(&unsigned).expect("serialize unsigned envelope")
}

/// Byte-level diff of two hex dumps; returns a human-readable divergence
/// report (empty when identical).
fn hex_diff(a: &[u8], b: &[u8]) -> String {
    if a == b {
        return String::new();
    }
    let mut report = format!(
        "SIGN-TIME  ({} bytes): {}\nVERIFY-TIME ({} bytes): {}\n",
        a.len(),
        hex(a),
        b.len(),
        hex(b)
    );
    for (i, (x, y)) in a.iter().zip(b.iter()).enumerate() {
        if x != y {
            report.push_str(&format!(
                "  first divergent byte at offset {i}: sign=0x{x:02x} verify=0x{y:02x}\n"
            ));
            break;
        }
    }
    if a.len() != b.len() {
        report.push_str(&format!("  length differs: {} vs {}\n", a.len(), b.len()));
    }
    report
}

/// The live daemon bootstrap sequence: mint-or-load the identity from the
/// persisted file (restart path — `parse_persisted`), build the mailbox
/// exactly like main.rs, and loopback-send a build_envelope-shaped
/// self-addressed mail. The journal's Delivered envelope must verify
/// against the node's OWN key and render attestation "self".
#[tokio::test]
async fn live_loopback_self_mail_verifies_and_renders_self() {
    let dir = tempfile::TempDir::new().expect("temp state dir");
    let id_path = dir.path().join("mesh_identity.json");

    // Mint (first boot) — save_to writes the exact live file format.
    let minted = NodeIdentity::load_or_create(&id_path, Some("live-node".to_string()))
        .expect("mint identity");
    // Restart path — the daemon loads from disk via parse_persisted.
    let loaded = NodeIdentity::load_or_create(&id_path, None).expect("reload identity");
    assert_eq!(
        minted.node_id, loaded.node_id,
        "restart must preserve the node identity"
    );
    assert_eq!(
        minted.public_key_base64, loaded.public_key_base64,
        "public key field must match the persisted seed"
    );

    let mailbox = AgentMailbox::new(loaded.clone());
    let self_urn = loaded.node_urn.clone();

    // Exactly what mailbox_tool::build_envelope produces for
    // {"action":"send","to":"self","payload":…}.
    let payload = "loopback note — redeploy went out, checks green ✅";
    let envelope = MailboxEnvelope::new(
        self_urn.clone(),
        self_urn.clone(),
        MailboxMessageType::StatusPing,
        serde_json::json!({ "text": payload }),
    );
    let sign_time_bytes = signing_bytes(&envelope);
    let message_id = envelope.message_id.clone();

    mailbox.send(envelope).await.expect("loopback send");

    // The UI renders the journal's Delivered entry (scm_mailbox_list).
    let journal = mailbox.journal().await;
    let delivered = journal
        .iter()
        .find(|entry| {
            entry.event == MailboxJournalEvent::Delivered && entry.envelope.message_id == message_id
        })
        .expect("delivered journal entry for the loopback mail");

    let verify_time_bytes = signing_bytes(&delivered.envelope);
    let divergence = hex_diff(&sign_time_bytes, &verify_time_bytes);
    assert!(
        divergence.is_empty(),
        "signing bytes diverged between sign time and verify time:\n{divergence}"
    );

    assert!(
        delivered
            .envelope
            .verify_attestation(&loaded.public_key_base64),
        "genuine loopback mail must verify against the node's own key"
    );

    let value = scm_mailbox_message_json(
        &delivered.envelope,
        &[],
        Some((loaded.node_urn.as_str(), loaded.public_key_base64.as_str())),
    );
    assert_eq!(value["provenance"]["peer"].as_str(), Some("self"));
    assert_eq!(
        value["provenance"]["attestation"].as_str(),
        Some("self"),
        "genuine self-attested loopback mail must render attestation 'self', not 'invalid'"
    );
}

/// The queue/clone path must never round-trip the envelope through serde.
/// If any hop between sign and verify re-serializes (queue persistence, a
/// future journal file, the wake payload), the signature must still hold —
/// serde Value/enum/u64 non-determinism would otherwise break it silently.
#[tokio::test]
async fn loopback_survives_a_serde_round_trip_of_the_envelope() {
    let identity = NodeIdentity::from_seed(&[7u8; 32], Some("rt-node".to_string()));
    let mailbox = AgentMailbox::new(identity.clone());
    let self_urn = identity.node_urn.clone();

    let envelope = MailboxEnvelope::new(
        self_urn.clone(),
        self_urn.clone(),
        MailboxMessageType::TaskRequest,
        serde_json::json!({ "text": "carry {\"nested\": true} unicode ✓ — seed 7" }),
    )
    .with_tier(kervan_core::mesh::peers::TrustTier::Worker);
    let message_id = envelope.message_id.clone();
    mailbox.send(envelope).await.expect("loopback send");

    let journal = mailbox.journal().await;
    let entry = journal
        .iter()
        .find(|e| e.event == MailboxJournalEvent::Delivered && e.envelope.message_id == message_id)
        .expect("delivered entry");

    // Round-trip the envelope exactly like any JSON persistence hop would.
    let wire = serde_json::to_vec(&entry.envelope).expect("serialize envelope");
    let round_tripped: MailboxEnvelope = serde_json::from_slice(&wire).expect("parse envelope");
    assert_eq!(
        signing_bytes(&round_tripped),
        signing_bytes(&entry.envelope),
        "a serde round trip must not alter the canonical signing bytes"
    );
    assert!(
        round_tripped.verify_attestation(&identity.public_key_base64),
        "signature must survive a serde round trip"
    );
}
