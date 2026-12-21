//! Hermetic trust-card tests: pure decisions, no daemon and no env.

use serde_json::json;

use super::{
    is_workspace_untrusted_error, log_daemon_config_alignment, parse_trust_decision,
    trust_card_frame, DaemonConfigLogger, Diagnostics, InitInfo, TrustChoice,
};

#[derive(Default)]
struct CollectingLog {
    infos: Vec<String>,
    warns: Vec<String>,
}

impl Diagnostics for CollectingLog {
    fn info(&mut self, message: &str) {
        self.infos.push(message.to_owned());
    }
    fn warn(&mut self, message: &str) {
        self.warns.push(message.to_owned());
    }
}

#[test]
fn structured_deny_is_recognized_only_with_the_sentinel_code() {
    let err = json!({
        "code": -32003,
        "message": "workspace trust gate: refusing",
        "data": {
            "code": "workspace_untrusted",
            "canonical_path": "/repo",
            "path_sha256": "aaaa",
            "reason": "new",
            "remediation": "kervan trust add '/repo'",
        }
    });
    let card = is_workspace_untrusted_error(&err).expect("structured deny must classify");
    assert_eq!(card.canonical_path.as_deref(), Some("/repo"));
    assert_eq!(card.reason.as_deref(), Some("new"));
    assert_eq!(card.path_sha256.as_deref(), Some("aaaa"));

    assert!(is_workspace_untrusted_error(&json!({"data": {"code": "session_busy"}})).is_none());
    assert!(is_workspace_untrusted_error(&json!({"data": {"canonical_path": "/repo"}})).is_none());
    assert!(is_workspace_untrusted_error(&json!({"message": "ECONNREFUSED"})).is_none());
}

#[test]
fn trust_decision_fails_safe_on_unknown_and_ignores_unrelated_actions() {
    assert_eq!(
        parse_trust_decision(r#"{"action":"trustDecision","choice":"full"}"#),
        Some(TrustChoice::Full)
    );
    assert_eq!(
        parse_trust_decision(r#"{"action":"trustDecision","choice":"read-only"}"#),
        Some(TrustChoice::ReadOnly)
    );
    assert_eq!(
        parse_trust_decision(r#"{"action":"trustDecision","choice":"deny"}"#),
        Some(TrustChoice::Deny)
    );
    assert_eq!(
        parse_trust_decision(r#"{"action":"trustDecision","choice":"yes"}"#),
        Some(TrustChoice::Deny)
    );
    assert_eq!(
        parse_trust_decision(r#"{"action":"trustDecision"}"#),
        Some(TrustChoice::Deny)
    );
    assert_eq!(
        parse_trust_decision(r#"{"action":"trustDecision","choice":"FULL"}"#),
        Some(TrustChoice::Deny)
    );
    assert_eq!(parse_trust_decision("not json"), None);
    assert_eq!(
        parse_trust_decision(r#"{"action":"submit","prompt":"hi"}"#),
        None
    );
}

#[test]
fn card_frame_carries_canonical_path_and_deny_fields() {
    let card = super::WorkspaceUntrustedData {
        code: "workspace_untrusted".into(),
        canonical_path: Some("/repo".into()),
        path_sha256: Some("abcd".into()),
        reason: Some("new".into()),
        remediation: Some("kervan trust add '/repo'".into()),
    };
    let frame: serde_json::Value =
        serde_json::from_str(&trust_card_frame(&card, "/repo", "/daemon/home", "s1")).unwrap();
    assert_eq!(frame["type"], "trustCard");
    assert_eq!(frame["data"]["canonical_path"], "/repo");
    assert_eq!(frame["data"]["path_sha256"], "abcd");
    assert_eq!(frame["data"]["reason"], "new");
    assert_eq!(frame["data"]["cwd"], "/daemon/home");
    assert_eq!(frame["data"]["session"], "s1");
    assert!(frame["data"]["message"].as_str().unwrap().contains("/repo"));
}

#[test]
fn split_home_is_warned_but_platform_case_rules_apply() {
    let mut log = CollectingLog::default();
    log_daemon_config_alignment(
        &InitInfo {
            config_path: Some("/var/kervan/config.json".into()),
            kervan_home: Some("/var/kervan".into()),
        },
        Some("/home/op/.kervan"),
        &mut log,
        false,
    );
    assert_eq!(log.infos.len(), 1);
    assert!(log.infos[0].contains("config.json"));
    assert_eq!(log.warns.len(), 1);
    assert!(log.warns[0].contains("split KERVAN_HOME"));

    let mut posix = CollectingLog::default();
    log_daemon_config_alignment(
        &InitInfo {
            config_path: Some("/Var/kervan/config.json".into()),
            kervan_home: Some("/Var/kervan".into()),
        },
        Some("/var/kervan"),
        &mut posix,
        false,
    );
    assert_eq!(posix.warns.len(), 1, "POSIX comparison is case-sensitive");

    let mut win = CollectingLog::default();
    log_daemon_config_alignment(
        &InitInfo {
            config_path: Some(r"C:\Kervan\config.json".into()),
            kervan_home: Some(r"C:\Kervan".into()),
        },
        Some(r"c:\kervan"),
        &mut win,
        true,
    );
    assert!(
        win.warns.is_empty(),
        "Windows comparison ignores case and separator"
    );
}

#[test]
fn config_logger_deduplicates_repeated_initialize_values() {
    let mut logger = DaemonConfigLogger::new(false);
    let mut log = CollectingLog::default();
    let init = InitInfo {
        config_path: Some("/home/op/.kervan/config.json".into()),
        kervan_home: Some("/home/op/.kervan".into()),
    };
    logger.log(&init, Some("/home/op/.kervan"), &mut log);
    logger.log(&init, Some("/home/op/.kervan"), &mut log);
    logger.log(
        &InitInfo {
            config_path: Some("/other/config.json".into()),
            kervan_home: Some("/other".into()),
        },
        Some("/home/op/.kervan"),
        &mut log,
    );
    assert_eq!(log.infos.len(), 2);
}
