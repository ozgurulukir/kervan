//! Tests for the close-code contract and workspace admission.

use super::{
    admit_cwd, refuse, refuse_trust_denied, CloseIntent, Refusal, CLOSE_DAEMON_INCOMPATIBLE,
    CLOSE_QUIT, CLOSE_SESSION_NOT_ALLOWED, CLOSE_TRUST_DENIED, CLOSE_WORKSPACE_NOT_ALLOWED,
    QUIT_REASON, WORKSPACE_MISSING_REASON, WORKSPACE_OUTSIDE_ROOTS_REASON,
    WORKSPACE_SENSITIVE_REASON, WORKSPACE_TRUST_CARD_REASON,
};
use crate::rejection_log::RejectionLog;
use crate::test_support::HomeEnv;
use serde_json::Value;
use std::sync::Arc;

fn log() -> RejectionLog {
    RejectionLog::with_clock(Arc::new(|_| {}), Arc::new(|| 0), 60_000, 64)
}

#[test]
fn close_codes_match_the_browser_classifier() {
    // The client table is the other half of this contract; a drift here parks
    // tabs forever or reconnects ones the operator already refused (#779).
    // Since the #1239 cutover the browser classifier is the SolidJS bundle's
    // `ui/src/transport/closeCodes.ts` (`CLOSE_* = <code>;` declarations).
    let source = include_str!("../../ui/src/transport/closeCodes.ts");
    for code in [
        CLOSE_QUIT,
        CLOSE_SESSION_NOT_ALLOWED,
        CLOSE_WORKSPACE_NOT_ALLOWED,
        CLOSE_TRUST_DENIED,
        CLOSE_DAEMON_INCOMPATIBLE,
    ] {
        assert!(source.contains(&format!("= {code};")), "code {code}");
    }
    assert!(source.contains(QUIT_REASON));
    for reason in [
        WORKSPACE_OUTSIDE_ROOTS_REASON,
        WORKSPACE_MISSING_REASON,
        WORKSPACE_TRUST_CARD_REASON,
        WORKSPACE_SENSITIVE_REASON,
    ] {
        assert!(source.contains(reason), "reason {reason}");
    }
}

#[test]
fn refusals_pair_an_error_frame_with_a_classifiable_close() {
    let (frame, close) = refuse(&log(), "cwd:/work", Refusal::SENSITIVE);
    let value: Value = serde_json::from_str(&frame).unwrap();
    assert_eq!(value["type"], "error");
    assert_eq!(value["message"], Refusal::SENSITIVE.message);
    assert_eq!(
        close,
        CloseIntent::new(CLOSE_WORKSPACE_NOT_ALLOWED, WORKSPACE_SENSITIVE_REASON)
    );
    assert_eq!(
        refuse_trust_denied(&log(), "/work"),
        CloseIntent::new(CLOSE_TRUST_DENIED, "trust-denied")
    );
}

#[test]
fn admitted_missing_sensitive_and_outside_workspaces_fail_closed() {
    // tempfile's default `.tmp` prefix is a dot-segment the sensitive-workspace
    // rule refuses; use a plain prefix so only the test's own paths matter.
    let dir = tempfile::Builder::new()
        .prefix("kervan-")
        .tempdir()
        .unwrap();
    let home = dir.path().join("home");
    let root = dir.path().join("work");
    let project = root.join("proj");
    let hidden = root.join(".secret");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&hidden).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let _env = HomeEnv::new(Some(&home), Some(&home));
    let allowed = vec![std::fs::canonicalize(&root).unwrap()];
    let journal = log();

    assert_eq!(
        admit_cwd(&journal, project.to_str().unwrap(), &allowed).unwrap(),
        std::fs::canonicalize(&project).unwrap()
    );

    let missing = dir.path().join("gone");
    let (_, close) = admit_cwd(&journal, missing.to_str().unwrap(), &allowed).unwrap_err();
    assert_eq!(close.reason, WORKSPACE_MISSING_REASON);

    let (_, close) = admit_cwd(&journal, hidden.to_str().unwrap(), &allowed).unwrap_err();
    assert_eq!(close.reason, WORKSPACE_SENSITIVE_REASON);

    let outside = dir.path().join("elsewhere");
    std::fs::create_dir_all(&outside).unwrap();
    let (frame, close) = admit_cwd(&journal, outside.to_str().unwrap(), &allowed).unwrap_err();
    assert_eq!(close.reason, WORKSPACE_OUTSIDE_ROOTS_REASON);
    let value: Value = serde_json::from_str(&frame).unwrap();
    let message = value["message"].as_str().unwrap();
    assert!(message.contains("allowed roots"), "{message}");
    assert!(
        !message.contains("elsewhere"),
        "client paths are never echoed"
    );
}
