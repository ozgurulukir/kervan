use super::*;
use crate::tools::execution_result::ToolExecutionKind;

fn use_req(id: &str, name: &str, input: Value) -> ToolUseRequest {
    ToolUseRequest {
        id: id.to_string(),
        name: name.to_string(),
        input,
    }
}

fn refused(id: &str, name: &str, msg: &str) -> ToolExecutionResult {
    ToolExecutionResult::refused(
        id.to_string(),
        name.to_string(),
        Value::String(msg.to_string()),
    )
}

fn error(id: &str, name: &str, msg: &str) -> ToolExecutionResult {
    ToolExecutionResult::normal(
        id.to_string(),
        name.to_string(),
        Value::String(msg.to_string()),
        true,
    )
}

fn ok(id: &str, name: &str) -> ToolExecutionResult {
    ToolExecutionResult::normal(
        id.to_string(),
        name.to_string(),
        serde_json::json!({"ok": true}),
        false,
    )
}

/// #1548 core: a boundary-refused write stays owed, labelled by path, and
/// the note forbids claiming the write succeeded.
#[test]
fn refused_write_stays_unresolved_and_note_forbids_claiming_success() {
    let uses = vec![use_req(
        "tu1",
        "Write",
        serde_json::json!({"file_path": "/etc/evil.txt", "content": "bad"}),
    )];
    let results = vec![refused(
        "tu1",
        "Write",
        "Tool execution error: Refused: outside the workspace boundary",
    )];
    let mut ledger = UnresolvedFailures::new();
    ledger.note_turn(&uses, &results);

    assert!(!ledger.is_empty());
    let note = ledger.render().expect("unresolved refusal renders a note");
    assert!(
        note.contains("/etc/evil.txt"),
        "note names the path: {note}"
    );
    assert!(note.contains("refused"), "note marks the refusal: {note}");
    assert!(
        note.contains("NOT complete"),
        "note forbids success claim: {note}"
    );
    assert!(
        note.contains("outside the workspace boundary"),
        "note carries reason: {note}"
    );
}

/// A later successful retry for the same path resolves the failure.
#[test]
fn later_success_for_same_path_resolves_the_failure() {
    let uses = vec![
        use_req("tu1", "Write", serde_json::json!({"file_path": "a.txt"})),
        use_req("tu2", "Write", serde_json::json!({"file_path": "a.txt"})),
    ];
    let mut ledger = UnresolvedFailures::new();
    ledger.note_turn(&uses, &[refused("tu1", "Write", "outside boundary")]);
    assert!(!ledger.is_empty());
    ledger.note_turn(&uses, &[ok("tu2", "Write")]);
    assert!(ledger.is_empty(), "retry success resolves the key");
    assert!(ledger.render().is_none());
}

/// A success for a DIFFERENT path does not clear another path's refusal.
#[test]
fn success_for_other_path_does_not_clear_refusal() {
    let uses = vec![
        use_req("tu1", "Write", serde_json::json!({"file_path": "a.txt"})),
        use_req("tu2", "Write", serde_json::json!({"file_path": "b.txt"})),
    ];
    let mut ledger = UnresolvedFailures::new();
    ledger.note_turn(&uses, &[refused("tu1", "Write", "outside boundary")]);
    ledger.note_turn(&uses, &[ok("tu2", "Write")]);
    let note = ledger.render().expect("a.txt refusal still owed");
    assert!(note.contains("a.txt"), "note: {note}");
    assert!(
        !note.contains("b.txt"),
        "b.txt succeeded, not listed: {note}"
    );
}

/// Last-result-per-path wins within one turn too: success after refusal
/// for the same path cleans the ledger; refusal after success reopens it.
#[test]
fn last_result_per_path_wins() {
    let uses = vec![
        use_req("tu1", "Write", serde_json::json!({"file_path": "a.txt"})),
        use_req("tu2", "Write", serde_json::json!({"file_path": "a.txt"})),
    ];
    let mut ledger = UnresolvedFailures::new();
    ledger.note_turn(
        &uses,
        &[refused("tu1", "Write", "nope"), ok("tu2", "Write")],
    );
    assert!(ledger.is_empty(), "trailing success resolves");

    ledger.note_turn(
        &uses,
        &[ok("tu1", "Write"), error("tu2", "Write", "disk full")],
    );
    let note = ledger.render().expect("trailing error reopens");
    assert!(note.contains("disk full"), "note: {note}");
    assert!(
        !note.contains("(refused)"),
        "plain error, not a refusal: {note}"
    );
}

/// Aborts and health-blocked dispatches are turn state, not failures.
#[test]
fn aborted_and_blocked_never_enter_the_ledger() {
    let uses = vec![use_req(
        "tu1",
        "Write",
        serde_json::json!({"file_path": "a.txt"}),
    )];
    let mut ledger = UnresolvedFailures::new();
    ledger.note_turn(
        &uses,
        &[ToolExecutionResult::aborted(
            "tu1".into(),
            "Write".into(),
            serde_json::json!({"error": "aborted"}),
        )],
    );
    assert!(ledger.is_empty());
    ledger.note_turn(
        &uses,
        &[ToolExecutionResult::blocked(
            "tu1".into(),
            "Write".into(),
            Value::String("disabled".into()),
        )],
    );
    assert!(ledger.is_empty(), "blocked dispatch is not a tool fault");
}

/// Calls without a path key on the tool name.
#[test]
fn pathless_calls_key_on_tool_name() {
    let uses = vec![use_req(
        "tu1",
        "Shell",
        serde_json::json!({"command": "rm x"}),
    )];
    let mut ledger = UnresolvedFailures::new();
    ledger.note_turn(&uses, &[error("tu1", "Shell", "exit 1")]);
    let note = ledger.render().expect("shell failure owed");
    assert!(note.contains("Shell"), "note: {note}");
    assert!(note.contains("exit 1"), "note: {note}");
}

/// Regression (review B1): a pathless success must not clear a refusal
/// from an unrelated call of the same tool — only an identical-input
/// success resolves it. A refused Shell write followed by a successful
/// unrelated Shell call stays owed.
#[test]
fn unrelated_pathless_success_does_not_clear_refusal() {
    let uses = vec![
        use_req(
            "tu1",
            "Shell",
            serde_json::json!({"command": "cat > /etc/evil.txt"}),
        ),
        use_req("tu2", "Shell", serde_json::json!({"command": "echo hi"})),
    ];
    let mut ledger = UnresolvedFailures::new();
    ledger.note_turn(&uses, &[refused("tu1", "Shell", "outside boundary")]);
    ledger.note_turn(&uses, &[ok("tu2", "Shell")]);
    let note = ledger
        .render()
        .expect("unrelated success must not clear the refusal");
    assert!(note.contains("Shell"), "still owed: {note}");
    assert!(
        note.contains("outside boundary"),
        "refusal reason kept: {note}"
    );

    // An identical-input success does resolve it.
    ledger.note_turn(&uses, &[ok("tu1", "Shell")]);
    assert!(ledger.is_empty(), "identical-input success resolves");
}

/// Errors keyed by full pathless input: two distinct failing pathless
/// calls both stay owed, and key order is field-order independent.
#[test]
fn distinct_pathless_failures_are_both_listed() {
    let uses = vec![
        use_req("tu1", "Shell", serde_json::json!({"command": "rm x"})),
        use_req("tu2", "Shell", serde_json::json!({"command": "rm y"})),
    ];
    let mut ledger = UnresolvedFailures::new();
    ledger.note_turn(
        &uses,
        &[
            error("tu1", "Shell", "exit 1: rm x"),
            error("tu2", "Shell", "exit 1: rm y"),
        ],
    );
    let note = ledger.render().expect("both failures owed");
    assert!(note.contains("exit 1: rm x"), "first listed: {note}");
    assert!(note.contains("exit 1: rm y"), "second listed: {note}");

    // Same input with reordered JSON fields is the same attempt.
    let reordered = vec![use_req(
        "tu3",
        "Shell",
        serde_json::json!({"command": "rm x"}),
    )];
    ledger.note_turn(&reordered, &[ok("tu3", "Shell")]);
    let note = ledger.render().expect("rm y still owed");
    assert!(!note.contains("exit 1: rm x"), "resolved: {note}");
    assert!(note.contains("exit 1: rm y"), "other still owed: {note}");
}

/// Details are secret-masked before the cap, never leaked raw (#1548:
/// the injected note travels to the model and the transcript).
#[test]
fn failure_details_are_masked_and_capped() {
    let uses = vec![use_req(
        "tu1",
        "Write",
        serde_json::json!({"file_path": "a.txt"}),
    )];
    let long = format!("sk-{} {}", "abcdefghijklmnop", "x".repeat(600));
    let mut ledger = UnresolvedFailures::new();
    ledger.note_turn(&uses, &[error("tu1", "Write", &long)]);
    let note = ledger.render().expect("failure owed");
    assert!(
        !note.contains("sk-abcdefghijklmnop"),
        "secret leaked: {note}"
    );
    assert!(
        note.contains("[REDACTED"),
        "masking marker expected: {note}"
    );
    let detail_line = note.lines().nth(1).expect("a failure line");
    assert!(
        detail_line.chars().count() <= MAX_FAILURE_DETAIL_CHARS + 64,
        "detail capped: {} chars",
        detail_line.chars().count()
    );
}

/// Many failures collapse past the listing cap instead of flooding context.
#[test]
fn many_failures_collapse_to_a_count_line() {
    let mut ledger = UnresolvedFailures::new();
    for i in 0..(MAX_LISTED_FAILURES + 3) {
        let uses = vec![use_req(
            "tu",
            "Write",
            serde_json::json!({"file_path": format!("f{i}.txt")}),
        )];
        ledger.note_turn(&uses, &[error("tu", "Write", "boom")]);
    }
    let note = ledger.render().expect("failures owed");
    assert!(note.contains("and 3 more"), "count line expected: {note}");
    assert_eq!(
        note.matches("boom").count(),
        MAX_LISTED_FAILURES,
        "only the cap is listed: {note}"
    );
}

/// Kinds round-trip through the existing serde rename contract via the
/// ledger's refused flag only — assert the enum shapes the note consumes.
#[test]
fn refused_kind_is_distinguished_from_plain_error() {
    let uses = vec![use_req(
        "tu1",
        "Write",
        serde_json::json!({"file_path": "a.txt"}),
    )];
    let mut ledger = UnresolvedFailures::new();
    ledger.note_turn(&uses, &[refused("tu1", "Write", "outside boundary")]);
    let f = ledger.by_key.values().next().expect("one failure");
    assert!(f.refused);
    assert_eq!(f.tool_name, "Write");
    let refused_res = refused("x", "Write", "y");
    assert_eq!(refused_res.kind, ToolExecutionKind::Refused);
}
