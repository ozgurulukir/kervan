use super::*;
use crate::mesh::identity::NodeIdentity;
use crate::mesh::mailbox::MailboxJournalEvent;
use crate::mesh::peers::{MeshPeer, TrustTier};

fn contract(mailbox_to: &str, message_type: Option<&str>) -> OutputContract {
    OutputContract {
        mailbox_to: Some(mailbox_to.to_string()),
        message_type: message_type.map(str::to_string),
        quiet_hours: None,
    }
}

fn pinned_registry(dir: &std::path::Path, alias: &str, peer: &NodeIdentity) -> PeerRegistry {
    let mut registry =
        PeerRegistry::load_or_create(dir.join("peers.json")).expect("registry loads");
    registry
        .pin_peer(MeshPeer {
            node_id: peer.node_id.clone(),
            node_urn: peer.node_urn.clone(),
            alias: alias.to_string(),
            public_key_base64: peer.public_key_base64.clone(),
            trust_tier: TrustTier::Worker,
            endpoints: vec!["127.0.0.1:9".to_string()],
            first_seen_at: 1,
            last_seen_at: 1,
            pinned_at: 1,
            allowed_projects: vec!["*".to_string()],
            last_seen_seq: 0,
        })
        .expect("peer pins");
    registry
}

// ---------- route_message_type (the pure mapping) ----------

#[test]
fn mapping_artifact_ref_present_routes_deliverable_ready() {
    let (kind, raw) = route_message_type(Some("brief"), true);
    assert_eq!(kind, MailboxMessageType::DeliverableReady);
    assert_eq!(raw.as_deref(), Some("brief"));
}

#[test]
fn mapping_without_artifact_ref_routes_context_handoff() {
    for spec_value in ["brief", "triage", "digest"] {
        let (kind, raw) = route_message_type(Some(spec_value), false);
        assert_eq!(kind, MailboxMessageType::ContextHandoff);
        assert_eq!(raw.as_deref(), Some(spec_value), "raw value preserved");
    }
}

#[test]
fn mapping_unknown_spec_value_falls_back_without_error() {
    // Unknown spec values are best-effort mapped, never an error, and the
    // raw value still rides along for operators.
    let (kind, raw) = route_message_type(Some("weekly-chaos"), false);
    assert_eq!(kind, MailboxMessageType::ContextHandoff);
    assert_eq!(raw.as_deref(), Some("weekly-chaos"));
}

#[test]
fn mapping_blank_or_absent_spec_value_has_no_raw() {
    let (kind, raw) = route_message_type(None, false);
    assert_eq!(kind, MailboxMessageType::ContextHandoff);
    assert_eq!(raw, None);
    let (kind, raw) = route_message_type(Some("   "), false);
    assert_eq!(kind, MailboxMessageType::ContextHandoff);
    assert_eq!(raw, None);
}

// ---------- find_artifact_ref ----------

#[test]
fn artifact_ref_detection_extracts_first_urn_and_stops_at_delimiters() {
    let urn = find_artifact_ref(
        "wrote urn:kervan:artifact:proj:report.html and also \
         urn:kervan:artifact:proj:other (superseded)",
    )
    .expect("urn found");
    assert_eq!(urn, "urn:kervan:artifact:proj:report.html");

    let quoted = find_artifact_ref("see \"urn:kervan:artifact:p:d\"").expect("urn found");
    assert_eq!(quoted, "urn:kervan:artifact:p:d");

    let trailing = find_artifact_ref("done: urn:kervan:artifact:p:d").expect("urn found");
    assert_eq!(trailing, "urn:kervan:artifact:p:d");
}

#[test]
fn artifact_ref_detection_ignores_plain_text() {
    assert_eq!(find_artifact_ref("no artifacts here"), None);
    assert_eq!(find_artifact_ref(""), None);
    // A bare prefix with nothing after it still counts (edge token).
    assert_eq!(
        find_artifact_ref("prefix urn:kervan:artifact:").as_deref(),
        Some("urn:kervan:artifact:")
    );
}

// ---------- plan_route ----------

#[test]
fn plan_route_is_journal_only_without_contract_or_on_failure() {
    let me = "urn:kervan:node:aa";
    for decision in [
        // No contract at all.
        plan_route(None, "f", "r", true, Some("out"), me, None),
        // Contract but failed run.
        plan_route(
            Some(&contract("self-operator", Some("brief"))),
            "f",
            "r",
            false,
            Some("out"),
            me,
            None,
        ),
        // Contract but blank destination.
        plan_route(
            Some(&contract("   ", Some("brief"))),
            "f",
            "r",
            true,
            Some("out"),
            me,
            None,
        ),
    ] {
        assert!(matches!(decision, RouteDecision::JournalOnly));
    }
}

#[test]
fn plan_route_self_operator_builds_loopback_envelope_with_extras() {
    let me = "urn:kervan:node:aa";
    let decision = plan_route(
        Some(&contract("self-operator", Some("brief"))),
        "morning-brief",
        "morning-brief:1700",
        true,
        Some("Today's digest: nothing on fire."),
        me,
        None,
    );
    let RouteDecision::Deliver(envelope) = decision else {
        panic!("self-operator must deliver");
    };
    assert_eq!(envelope.from_node, me);
    assert_eq!(
        envelope.to_node, me,
        "self-operator loops back to this node"
    );
    assert_eq!(envelope.message_type, MailboxMessageType::ContextHandoff);
    assert_eq!(
        envelope.correlation_id, "fixture-morning-brief",
        "runs of one fixture thread together"
    );
    assert_eq!(
        envelope.payload["spec_message_type"],
        serde_json::json!("brief"),
        "the raw spec value must stay discoverable to operators"
    );
    assert_eq!(
        envelope.payload["fixture_id"],
        serde_json::json!("morning-brief")
    );
    assert_eq!(
        envelope.payload["run_id"],
        serde_json::json!("morning-brief:1700")
    );
    assert!(envelope.payload["artifact_urn"].is_null());
    // The `operator` spelling resolves the same way (pilot alias).
    let decision = plan_route(
        Some(&contract("operator", Some("brief"))),
        "f",
        "r",
        true,
        Some("out"),
        me,
        None,
    );
    let RouteDecision::Deliver(envelope) = decision else {
        panic!("operator alias must deliver");
    };
    assert_eq!(envelope.to_node, me);
}

#[test]
fn plan_route_artifact_output_maps_deliverable_ready_with_urn_metadata() {
    let me = "urn:kervan:node:aa";
    let decision = plan_route(
        Some(&contract("self-operator", Some("digest"))),
        "digest",
        "r1",
        true,
        Some("saved urn:kervan:artifact:proj:digest.html for review"),
        me,
        None,
    );
    let RouteDecision::Deliver(envelope) = decision else {
        panic!("must deliver");
    };
    assert_eq!(envelope.message_type, MailboxMessageType::DeliverableReady);
    assert_eq!(
        envelope.payload["artifact_urn"],
        serde_json::json!("urn:kervan:artifact:proj:digest.html")
    );
    assert_eq!(
        envelope.payload["spec_message_type"],
        serde_json::json!("digest"),
        "raw spec value preserved through the artifact branch too"
    );
}

#[test]
fn plan_route_pinned_peer_resolves_and_unknown_fails_closed() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let me = NodeIdentity::generate(Some("me".into()));
    let peer = NodeIdentity::generate(Some("alpha".into()));
    let registry = pinned_registry(dir.path(), "alpha", &peer);

    let decision = plan_route(
        Some(&contract("alpha", Some("triage"))),
        "triage",
        "r1",
        true,
        Some("handoff"),
        &me.node_urn,
        Some(&registry),
    );
    let RouteDecision::Deliver(envelope) = decision else {
        panic!("pinned peer alias must resolve");
    };
    assert_eq!(envelope.to_node, peer.node_urn);

    // Unknown alias: fail closed (journal-only), never an error.
    let decision = plan_route(
        Some(&contract("ghost", Some("triage"))),
        "triage",
        "r1",
        true,
        Some("handoff"),
        &me.node_urn,
        Some(&registry),
    );
    assert!(matches!(decision, RouteDecision::JournalOnly));

    // No registry bound and a non-loopback destination: also fail closed.
    let decision = plan_route(
        Some(&contract("alpha", Some("triage"))),
        "triage",
        "r1",
        true,
        Some("handoff"),
        &me.node_urn,
        None,
    );
    assert!(matches!(decision, RouteDecision::JournalOnly));
}

// ---------- chain provenance stamp / extract ----------

#[test]
fn chain_stamp_extract_round_trip_and_unstamped_is_none() {
    let mut envelope = MailboxEnvelope::new(
        "urn:kervan:node:a",
        "urn:kervan:node:b",
        MailboxMessageType::ContextHandoff,
        serde_json::json!({ "text": "hi" }),
    );
    // Unstamped (external) mail must not fabricate provenance.
    assert_eq!(fixture_chain_from_delivered(&[envelope.clone()]), None);
    stamp_chain(&mut envelope, "sched:morning-brief:1700");
    assert_eq!(
        envelope.payload[FIXTURE_CHAIN_PAYLOAD_KEY],
        serde_json::json!("sched:morning-brief:1700")
    );
    assert_eq!(
        fixture_chain_from_delivered(&[envelope]),
        Some("sched:morning-brief:1700".to_string())
    );
}

#[test]
fn chain_extract_first_stamped_envelope_wins_in_mixed_batch() {
    let plain = MailboxEnvelope::new(
        "urn:a",
        "urn:b",
        MailboxMessageType::StatusPing,
        serde_json::json!({ "note": "human mail" }),
    );
    let mut stamped = MailboxEnvelope::new(
        "urn:a",
        "urn:b",
        MailboxMessageType::ContextHandoff,
        serde_json::json!({ "text": "fixture output" }),
    );
    stamp_chain(&mut stamped, "trig:mailbox_delivered:7");
    // The batch coalesces into one notify: the first fixture-stamped
    // envelope supplies the chain.
    assert_eq!(
        fixture_chain_from_delivered(&[plain, stamped]),
        Some("trig:mailbox_delivered:7".to_string())
    );

    // Edge: two DIFFERENT stamped chains in one batch — the documented
    // trade-off is first-stamped-wins (the batch notifies once, never
    // once per distinct chain), independent of batch order.
    let mut sched = MailboxEnvelope::new(
        "urn:a",
        "urn:b",
        MailboxMessageType::ContextHandoff,
        serde_json::json!({ "text": "sched output" }),
    );
    stamp_chain(&mut sched, "sched:brief:1700");
    let mut trig = MailboxEnvelope::new(
        "urn:a",
        "urn:b",
        MailboxMessageType::ContextHandoff,
        serde_json::json!({ "text": "trig output" }),
    );
    stamp_chain(&mut trig, "trig:mailbox_delivered:9");
    assert_eq!(
        fixture_chain_from_delivered(&[sched.clone(), trig.clone()]),
        Some("sched:brief:1700".to_string())
    );
    assert_eq!(
        fixture_chain_from_delivered(&[trig, sched]),
        Some("trig:mailbox_delivered:9".to_string())
    );
}

#[test]
fn chain_extract_refuses_values_outside_minted_shapes() {
    // The extracted value is unvalidated remote input that becomes
    // governance state (HopTracker keys, feed correlation, skip-reason
    // text): only chains this engine mints pass — `(sched|trig):
    // <label[A-Za-z0-9._-]{1,64}>:<seq[0-9]{1,19}>`, total length ≤ 128.
    let envelope_with = |value: serde_json::Value| {
        MailboxEnvelope::new(
            "urn:a",
            "urn:b",
            MailboxMessageType::ContextHandoff,
            serde_json::json!({ "fixture_chain_id": value }),
        )
    };
    for bad in [
        "engine:brief:1".to_string(),           // prefix never minted
        "sched:br!ef:1".to_string(),            // label charset
        "sched:br ef:1".to_string(),            // whitespace
        "sched:bréf:1".to_string(),             // non-ascii label
        "sched:brief".to_string(),              // missing seq segment
        "sched:brief:".to_string(),             // empty seq
        "sched::1700".to_string(),              // empty label
        "sched:brief:17x".to_string(),          // non-digit seq
        "sched:brief:1:2".to_string(),          // extra segment
        format!("sched:{}:1", "a".repeat(65)),  // label over 64
        format!("sched:a:{}", "1".repeat(20)),  // seq over 19 digits
        format!("sched:{}:1", "a".repeat(200)), // total length over 128
    ] {
        assert_eq!(
            fixture_chain_from_delivered(&[envelope_with(serde_json::json!(bad))]),
            None,
            "must refuse non-minted chain {bad:?}"
        );
    }
    // A non-string payload value (number) is not provenance at all.
    assert_eq!(
        fixture_chain_from_delivered(&[envelope_with(serde_json::json!(1700))]),
        None
    );
    // The exact minted shapes pass.
    for good in [
        "sched:brief:1700".to_string(),
        "trig:mailbox_delivered:42".to_string(),
        format!("sched:{}:{}", "a".repeat(64), "9".repeat(19)),
    ] {
        assert_eq!(
            fixture_chain_from_delivered(&[envelope_with(serde_json::json!(good))]),
            Some(good.clone()),
            "minted chain {good:?} must pass"
        );
    }
}

#[test]
fn chain_round_trip_survives_max_length_fixture_id() {
    // The scheduler mints `sched:<id>:<millis>`; the drain-site gate
    // caps the label at spec::MAX_ID_LEN — the same constant spec
    // validation uses to refuse longer ids. A max-length fixture id
    // must therefore mint a chain that re-passes the gate intact:
    // otherwise every re-entry would extract as None (fresh chain) and
    // silently disable the hop breaker for that fixture.
    let id = format!("{}a", "aa-".repeat(21)); // exactly MAX_ID_LEN, kebab
    assert_eq!(id.len(), crate::engine::fixture::spec::MAX_ID_LEN);
    let chain = format!("sched:{}:{}", id, 1_700_000_000_123_i64);
    assert!(
        is_minted_chain(&chain),
        "minted chain must pass its own gate"
    );

    let mut envelope = MailboxEnvelope::new(
        "urn:kervan:node:a",
        "urn:kervan:node:b",
        MailboxMessageType::ContextHandoff,
        serde_json::json!({ "text": "fixture output" }),
    );
    stamp_chain(&mut envelope, &chain);
    assert_eq!(
        fixture_chain_from_delivered(&[envelope]),
        Some(chain.clone()),
        "drain extraction must recover the minted chain verbatim"
    );
}

#[test]
fn chain_provenance_accepted_across_distinct_node_identities() {
    // The old symmetric HMAC was stamped with the producer's identity secret
    // but verified with the receiver's, so every remote-delivered chain was
    // discarded. Authentication now rides the envelope's Ed25519 attestation
    // (verified against the pinned producer on the receive path), and a
    // legitimately stamped chain from a different node must be accepted.
    let producer = NodeIdentity::generate(Some("producer".to_string()));
    let receiver = NodeIdentity::generate(Some("receiver".to_string()));
    assert_ne!(producer.node_id, receiver.node_id);

    let mut envelope = MailboxEnvelope::new(
        producer.node_urn.clone(),
        receiver.node_urn.clone(),
        MailboxMessageType::ContextHandoff,
        serde_json::json!({ "text": "fixture output" }),
    );
    stamp_chain(&mut envelope, "sched:remote-brief:1700");

    // The receive path verifies the sender's attestation against the pinned
    // producer key — never the receiver's secret.
    let signed = envelope.signed(&producer).expect("sign");
    assert!(signed.verify_attestation(&producer.public_key_base64));

    assert_eq!(
        fixture_chain_from_delivered(&[signed]),
        Some("sched:remote-brief:1700".to_string())
    );

    // An envelope with no chain key still yields no provenance (fresh chain).
    let unstamped = MailboxEnvelope::new(
        producer.node_urn.clone(),
        receiver.node_urn.clone(),
        MailboxMessageType::StatusPing,
        serde_json::json!({ "text": "human mail" }),
    );
    assert_eq!(fixture_chain_from_delivered(&[unstamped]), None);
}

// ---------- slot integration (local loopback: no network) ----------

/// The mapped envelope must land in the real mailbox with the right
/// variant and the raw spec value in its payload. The loopback path is
/// fully local (queue → dedup → drain), so this stays hermetic; the
/// full live path (mesh-bound daemon) is the e2e tracked in issue #162.
#[tokio::test]
async fn routed_envelope_lands_in_mailbox_with_mapped_variant() {
    let me = NodeIdentity::generate(Some("fixture-router-test".into()));
    let mailbox = Arc::new(AgentMailbox::new(me.clone()));
    let self_urn = me.node_urn.clone();

    // Artifact case: deliverable_ready.
    let decision = plan_route(
        Some(&contract("self-operator", Some("brief"))),
        "morning-brief",
        "mb:1",
        true,
        Some("saved urn:kervan:artifact:p:brief.md"),
        &self_urn,
        None,
    );
    let RouteDecision::Deliver(envelope) = decision else {
        panic!("must deliver");
    };
    mailbox.send(*envelope).await.expect("loopback send");
    assert_eq!(mailbox.stats().await.delivered_total, 1);
    let journal = mailbox.journal().await;
    let delivered = journal
        .iter()
        .find(|e| e.event == MailboxJournalEvent::Delivered)
        .expect("delivered journal entry");
    assert_eq!(
        delivered.envelope.message_type,
        MailboxMessageType::DeliverableReady
    );
    assert_eq!(
        delivered.envelope.payload["spec_message_type"],
        serde_json::json!("brief")
    );

    // Plain case: context_handoff.
    let decision = plan_route(
        Some(&contract("self-operator", Some("triage"))),
        "triage",
        "t:1",
        true,
        Some("inbox is quiet"),
        &self_urn,
        None,
    );
    let RouteDecision::Deliver(envelope) = decision else {
        panic!("must deliver");
    };
    mailbox.send(*envelope).await.expect("loopback send");
    let journal = mailbox.journal().await;
    let delivered = journal
        .iter()
        .filter(|e| e.event == MailboxJournalEvent::Delivered)
        .find(|e| e.envelope.correlation_id == "fixture-triage")
        .expect("triage delivery");
    assert_eq!(
        delivered.envelope.message_type,
        MailboxMessageType::ContextHandoff
    );
    assert_eq!(
        delivered.envelope.payload["spec_message_type"],
        serde_json::json!("triage")
    );
}
