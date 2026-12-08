//! Unit tests for `mesh_cli` (#412, #898), sibling-split via `#[path]`
//! to keep `mesh_cli.rs` under its line-length allowlist.

use super::{classify_rpc_fallback, has_yes_flag, parse_tier_flag, RpcCallError, RpcOutcome};

fn args(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| w.to_string()).collect()
}

#[test]
fn rpc_fallback_allows_unreachable_and_rejects_daemon_errors() {
    let outcome = classify_rpc_fallback(
        Err(RpcCallError::Unreachable("connection refused".into())),
        "mesh status",
    )
    .expect("unreachable should fall back");
    match outcome {
        RpcOutcome::OfflineNote(n) => assert!(n.contains("falling back to local registry")),
        RpcOutcome::Online(_) => panic!("expected OfflineNote"),
    }

    let rejected = classify_rpc_fallback(
        Err(RpcCallError::Rejected("invalid peer id".into())),
        "mesh status",
    )
    .expect_err("daemon rejection must fail loud instead of falling back");
    assert!(rejected.contains("Daemon rejected mesh status: invalid peer id"));
}

#[test]
fn space_form_tier_flag_takes_the_next_argument() {
    assert_eq!(
        parse_tier_flag(&args(&["approve", "pin-123", "--tier", "admin"])),
        Some("admin".to_string())
    );
}

#[test]
fn equals_form_tier_flag_takes_the_inline_value() {
    assert_eq!(
        parse_tier_flag(&args(&["approve", "pin-123", "--tier=director"])),
        Some("director".to_string())
    );
}

#[test]
fn absent_tier_flag_yields_none() {
    assert_eq!(parse_tier_flag(&args(&["peers"])), None);
    assert_eq!(parse_tier_flag(&args(&[])), None);
}

#[test]
fn trailing_tier_flag_without_a_value_yields_none() {
    assert_eq!(parse_tier_flag(&args(&["peers", "--tier"])), None);
}

#[test]
fn duplicate_tier_flags_first_occurrence_wins() {
    assert_eq!(
        parse_tier_flag(&args(&[
            "approve",
            "pin-123",
            "--tier",
            "worker",
            "--tier=admin",
        ])),
        Some("worker".to_string())
    );
    assert_eq!(
        parse_tier_flag(&args(&[
            "approve",
            "pin-123",
            "--tier=observer",
            "--tier",
            "worker",
        ])),
        Some("observer".to_string())
    );
}

/// Issue #412: pairing confirmation is skipped only by an explicit
/// `--yes`/`-y`/`--force` flag — never by default.
#[test]
fn yes_flag_is_detected_in_all_forms() {
    assert!(has_yes_flag(&args(&["pair", "h:1", "--yes"])));
    assert!(has_yes_flag(&args(&["pair", "h:1", "-y"])));
    assert!(has_yes_flag(&args(&["pair", "h:1", "--force"])));
    assert!(!has_yes_flag(&args(&["pair", "h:1"])));
    assert!(!has_yes_flag(&args(&[])));
}
