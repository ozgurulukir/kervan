//! Tests for mailbox whitelist, param sanitization and normalization.

use super::{is_mailbox_method, sanitize_mailbox_params, MailboxMethod};
use crate::mailbox_response::normalize_mailbox_result;
use serde_json::{json, Value};

const FULL: &str = r#"{"message_id":"m-1","from":"urn:node:alpha","to":"urn:node:beta","type":"data","payload":{"body":"hello"},"correlation_id":"c-1","reply_to":null,"created_at":1700000000,"expires_at":1700003600,"ref_artifact_urn":"urn:kervan:artifact:proj:x","ref_artifact_hash":"hash-v1","sender_tier":"peer","provenance":{"peer":"urn:node:alpha","alias":"alpha","tier":"governor","attestation":"verified"}}"#;

fn full() -> Value {
    serde_json::from_str(FULL).unwrap()
}

#[test]
fn only_the_four_read_only_methods_are_accepted() {
    for method in [
        "mailbox.list",
        "mailbox.detail",
        "mailbox.thread",
        "mailbox.health",
    ] {
        assert!(is_mailbox_method(method));
    }
    for method in ["mailbox.send", "mailboxList", "fs.write", ""] {
        assert!(!is_mailbox_method(method), "{method}");
    }
}

#[test]
fn params_are_rebuilt_and_unknown_keys_dropped() {
    assert_eq!(
        sanitize_mailbox_params(MailboxMethod::List, Some(&json!({"junk": 1}))).unwrap(),
        None
    );
    assert_eq!(
        sanitize_mailbox_params(MailboxMethod::Health, None).unwrap(),
        None
    );
    assert_eq!(
        sanitize_mailbox_params(
            MailboxMethod::Detail,
            Some(&json!({"message_id": " m-1 ", "evil": 1}))
        )
        .unwrap(),
        Some(json!({"message_id": "m-1"}))
    );
    assert_eq!(
        sanitize_mailbox_params(
            MailboxMethod::Thread,
            Some(&json!({"correlation_id": "c-1", "evil": 1}))
        )
        .unwrap(),
        Some(json!({"correlation_id": "c-1"}))
    );
    for raw in [
        None,
        Some(&json!({})),
        Some(&json!({"message_id": "  "})),
        Some(&json!({"message_id": 7})),
    ] {
        assert!(sanitize_mailbox_params(MailboxMethod::Detail, raw).is_err());
    }
    assert!(
        sanitize_mailbox_params(MailboxMethod::Thread, Some(&json!({"message_id": "m-1"})))
            .is_err()
    );
}

#[test]
fn full_envelope_normalizes_to_camel_case_wire_shape() {
    let raw = full();
    let mut warnings = Vec::new();
    let result = normalize_mailbox_result(
        MailboxMethod::Detail,
        &json!({"message": raw}),
        &mut warnings,
    );
    assert!(warnings.is_empty());
    let value = serde_json::to_value(result).unwrap();
    let message = &value["message"];
    assert_eq!(message["messageId"], "m-1");
    assert_eq!(message["createdAt"], 1_700_000_000u64);
    assert_eq!(message["provenance"]["attestation"], "verified");
    assert!(message["raw"].is_object());
}

#[test]
fn self_attestation_passes_through_and_unknown_coerces_to_invalid() {
    let self_envelope = json!({"message_id":"m-self","provenance":{"peer":"self","alias":"self","tier":"worker","attestation":"self"}});
    let mut warnings = Vec::new();
    let result = normalize_mailbox_result(
        MailboxMethod::Detail,
        &json!({"message": self_envelope}),
        &mut warnings,
    );
    assert!(warnings.is_empty());
    assert_eq!(
        serde_json::to_value(result).unwrap()["message"]["provenance"]["attestation"],
        "self"
    );

    let mut warnings = Vec::new();
    let raw = json!({"message_id":"m-x","provenance":{"peer":"p","attestation":"magic"}});
    let result = normalize_mailbox_result(
        MailboxMethod::Detail,
        &json!({"message": raw}),
        &mut warnings,
    );
    assert_eq!(
        serde_json::to_value(result).unwrap()["message"]["provenance"]["attestation"],
        "invalid"
    );
    assert!(warnings.iter().any(|w| w.contains("unknown attestation")));
}

#[test]
fn malformed_entries_are_skipped_with_warnings() {
    let mut warnings = Vec::new();
    let raw = json!({"folders":{"inbox":[full(), Value::Null, json!("junk")],"outbox":[],"queued":[],"expired":[]}});
    let result = normalize_mailbox_result(MailboxMethod::List, &raw, &mut warnings);
    assert_eq!(
        serde_json::to_value(result).unwrap()["folders"]["inbox"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(warnings.len(), 2, "{warnings:?}");

    for garbage in [Value::Null, json!(42), json!("nope"), json!([])] {
        let mut warnings = Vec::new();
        let result = normalize_mailbox_result(MailboxMethod::List, &garbage, &mut warnings);
        assert!(serde_json::to_value(result).unwrap()["folders"]["inbox"]
            .as_array()
            .unwrap()
            .is_empty());
        assert!(!warnings.is_empty());
    }
}

#[test]
fn health_maps_peers_and_journal_stats_with_defaults() {
    let mut warnings = Vec::new();
    let raw = json!({"peers":[{"peer":"urn:node:alpha","alias":"alpha","tier":"governor","inbox_depth":3,"inbox_capacity":64,"outbound_depth":1,"drops":0}],"journal_stats":{"delivered_total":12,"wakes_fired":5}});
    let value = serde_json::to_value(normalize_mailbox_result(
        MailboxMethod::Health,
        &raw,
        &mut warnings,
    ))
    .unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(value["peers"][0]["inboxCapacity"], 64);
    assert_eq!(value["journalStats"]["deliveredTotal"], 12);
    assert_eq!(value["journalStats"]["ackedTotal"], 0);

    let mut warnings = Vec::new();
    let value = serde_json::to_value(normalize_mailbox_result(
        MailboxMethod::Health,
        &json!({"peers":[Value::Null, {"peer":"p"}]}),
        &mut warnings,
    ))
    .unwrap();
    assert_eq!(value["peers"].as_array().unwrap().len(), 1);
    assert!(warnings.iter().any(|w| w.contains("journal_stats")));
}
