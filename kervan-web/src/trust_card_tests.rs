//! Pure trust-card decision tests — no daemon, no env, no filesystem writes.

use super::*;
use serde_json::json;

fn deny() -> WorkspaceUntrustedData {
    WorkspaceUntrustedData {
        code: "workspace_untrusted".to_owned(),
        canonical_path: Some("/srv/project".to_owned()),
        path_sha256: Some("abc123".to_owned()),
        reason: Some("not enrolled".to_owned()),
        remediation: Some("kervan trust add".to_owned()),
    }
}

#[test]
fn structured_deny_is_recognized_but_other_errors_are_not() {
    let parsed = is_workspace_untrusted_error(Some(&json!({
        "code": "workspace_untrusted",
        "canonical_path": "/srv/project",
        "path_sha256": "abc123",
        "reason": "not enrolled",
        "remediation": "kervan trust add",
    })));
    assert_eq!(parsed, Some(deny()));
    assert_eq!(is_workspace_untrusted_error(None), None);
    assert_eq!(
        is_workspace_untrusted_error(Some(&json!({"code": "other"}))),
        None
    );
    assert_eq!(
        is_workspace_untrusted_error(Some(&json!({"code": 42}))),
        None
    );
}

#[test]
fn card_frame_carries_daemon_fields_and_never_echoes_the_refused_cwd() {
    let frame = trust_card_frame(&deny(), "/srv/project", "/home/.ssh", "session-9");
    let value: Value = serde_json::from_str(&frame).unwrap();
    assert_eq!(value["type"], "trustCard");
    assert_eq!(value["data"]["canonical_path"], "/srv/project");
    assert_eq!(value["data"]["path_sha256"], "abc123");
    assert_eq!(value["data"]["reason"], "not enrolled");
    assert_eq!(value["data"]["remediation"], "kervan trust add");
    assert_eq!(
        value["data"]["message"],
        "Workspace trust is required for /srv/project."
    );
    assert_eq!(value["data"]["cwd"], "/home/.ssh");
    assert_eq!(value["data"]["session"], "session-9");
}

#[test]
fn card_frame_omits_absent_optional_fields() {
    let frame = trust_card_frame(
        &WorkspaceUntrustedData {
            code: "workspace_untrusted".to_owned(),
            canonical_path: None,
            path_sha256: None,
            reason: None,
            remediation: None,
        },
        "/srv/project",
        "/cwd",
        "s",
    );
    let value: Value = serde_json::from_str(&frame).unwrap();
    assert!(value["data"].get("path_sha256").is_none());
    assert!(value["data"].get("reason").is_none());
}

#[test]
fn parse_decision_defaults_unknown_choices_to_deny() {
    assert_eq!(
        parse_trust_decision(r#"{"action":"trustDecision","choice":"full"}"#),
        Some(TrustChoice::Full)
    );
    assert_eq!(
        parse_trust_decision(r#"{"action":"trustDecision","choice":"read-only"}"#),
        Some(TrustChoice::ReadOnly)
    );
    assert_eq!(
        parse_trust_decision(r#"{"action":"trustDecision","choice":"anything"}"#),
        Some(TrustChoice::Deny)
    );
    assert_eq!(
        parse_trust_decision(r#"{"action":"trustDecision"}"#),
        Some(TrustChoice::Deny)
    );
    assert_eq!(parse_trust_decision("not json"), None);
    assert_eq!(
        parse_trust_decision(r#"{"action":"other","choice":"full"}"#),
        None
    );
    assert_eq!(TrustChoice::Full.scope(), Some("full"));
    assert_eq!(TrustChoice::Deny.scope(), None);
}

#[test]
fn config_alignment_warns_only_on_a_real_split() {
    assert_eq!(
        daemon_config_mismatch(
            Some("/home/a/.kervan/config.json"),
            None,
            Some("/home/a/.kervan/"),
            false
        ),
        None
    );
    let warning = daemon_config_mismatch(
        Some("/home/a/.kervan/config.json"),
        None,
        Some("/home/b/.kervan"),
        false,
    )
    .unwrap();
    assert!(warning.contains("split KERVAN_HOME"), "{warning}");
    assert!(warning.contains("/home/b/.kervan"), "{warning}");
    assert_eq!(
        daemon_config_mismatch(None, None, Some("/home/b"), false),
        None
    );
}
