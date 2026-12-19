//! Evidence tests for the 2026-12-14 decision on #1074. Of the two
//! remaining rules, items 1 (the <=8-char first-turn exemption) and 3
//! (mtime-based todo attribution) were KEPT, not narrowed; item 3 is
//! pinned in `tools/builtins/todo_write_tool_tests.rs`. Item 2
//! (question-trailer tolerance) landed in #1117 and is re-pinned here
//! only as regression evidence, not as a kept decision. Exact boundaries
//! are asserted so an accidental narrowing/widening fails loudly.

use super::promise_guard_types::{PendingWork, PromiseNudgeTrigger};
use super::turn_retry_state::TurnRetryState;
use super::{is_trivial_opener, reply_ends_with_question};

/// Drive the real first-turn decision from a (prompt, reply) pair, so the
/// evidence covers "nudge skipped" vs "nudge fires", not just the helper.
/// Test prompts contain no question mark, and 40 is below the short-reply
/// bound, so the only variable is the trivial-opener classification.
fn first_turn_decision(prompt: Option<&str>, reply: Option<&str>) -> Option<PromiseNudgeTrigger> {
    let trivial = is_trivial_opener(prompt, reply);
    TurnRetryState::new(None).decide_promise_nudge(
        true,
        true,
        false,
        trivial,
        40,
        PendingWork::NotApplicable,
    )
}

/// (#1074 item 1) KEEP the <=8-char early-return: an exactly-8-char prompt
/// is a trivial opener (first-turn nudge skipped); 9 chars is not, so the
/// nudge fires. Mutation target: the `<= 8` operator in `is_trivial_opener`.
#[test]
fn first_turn_eight_vs_nine_char_boundary_is_kept() {
    let eight = "abcdefgh";
    let nine = "abcdefghi";
    assert_eq!(eight.chars().count(), 8);
    assert_eq!(nine.chars().count(), 9);
    assert!(is_trivial_opener(Some(eight), None));
    assert!(!is_trivial_opener(Some(nine), None));
    assert_eq!(first_turn_decision(Some(eight), None), None);
    assert_eq!(
        first_turn_decision(Some(nine), None),
        Some(PromiseNudgeTrigger::FirstTurn)
    );
}

/// (#1074 item 1) The exemption counts trimmed scalar values, not raw
/// bytes: whitespace is trimmed and CJK characters count as one each.
#[test]
fn first_turn_boundary_counts_trimmed_chars_not_bytes() {
    // 12 raw chars trimming to 8: still exempt.
    assert!(is_trivial_opener(Some("  abcdefgh  "), None));
    assert_eq!(first_turn_decision(Some("  abcdefgh  "), None), None);
    // Trimming to 9: no longer exempt.
    assert!(!is_trivial_opener(Some("  abcdefghi  "), None));
    assert_eq!(
        first_turn_decision(Some("  abcdefghi  "), None),
        Some(PromiseNudgeTrigger::FirstTurn)
    );
    // 4 CJK chars = 12 UTF-8 bytes; a byte count would wrongly un-exempt.
    let cjk = "你好世界";
    assert_eq!(cjk.len(), 12);
    assert!(is_trivial_opener(Some(cjk), None));
    assert_eq!(first_turn_decision(Some(cjk), None), None);
}

/// (#1074 item 1) No user text is not treated as a trivial opener.
#[test]
fn first_turn_missing_user_text_is_not_trivial() {
    assert!(!is_trivial_opener(None, Some("How can I help?")));
    assert_eq!(
        first_turn_decision(None, Some("How can I help?")),
        Some(PromiseNudgeTrigger::FirstTurn)
    );
}

/// (#1074 item 2) KEEP question-trailer tolerance: closers, quotes,
/// pictographs, `?!`/`!?` and non-Latin question marks all count, while
/// trailing whitespace is ignored. Mutation target: `is_question_trailer`
/// / `QUESTION_CHARS` in `reply_ends_with_question`.
#[test]
fn question_ending_replies_are_tolerated() {
    for reply in [
        "How can I help?",
        "How can I help?   ",
        "How can I help? 😊",
        "How can I help?!",
        "Are you ready!?",
        "How can I help?!”",
        "今天好吗？",
        "Are you ready?‽",
    ] {
        assert!(
            reply_ends_with_question(reply),
            "expected question ending: {reply:?}"
        );
    }
}

/// (#1074 item 2) A bare exclamation, prose after the question, or an
/// empty reply is not tolerated.
#[test]
fn non_question_replies_are_not_tolerated() {
    for reply in [
        "Ready when you are!",
        "Done.",
        "",
        "How can I help? done",
        "a? b",
    ] {
        assert!(
            !reply_ends_with_question(reply),
            "expected non-question ending: {reply:?}"
        );
    }
}

/// (#1074 item 2) A tolerated question ending makes a short prompt a
/// trivial opener (nudge skipped); a non-question ending does not (nudge
/// fires). Over 32 chars the tolerance no longer applies.
#[test]
fn short_prompt_toleration_depends_on_reply_question_ending() {
    let prompt = "please fix the parser";
    assert_eq!(prompt.chars().count(), 21);
    assert!(is_trivial_opener(Some(prompt), Some("How can I help? 😊")));
    assert_eq!(
        first_turn_decision(Some(prompt), Some("How can I help? 😊")),
        None
    );
    assert!(!is_trivial_opener(Some(prompt), Some("Done.")));
    assert_eq!(
        first_turn_decision(Some(prompt), Some("Done.")),
        Some(PromiseNudgeTrigger::FirstTurn)
    );
    let long = "a".repeat(33);
    assert!(!is_trivial_opener(Some(&long), Some("How can I help?")));
}
