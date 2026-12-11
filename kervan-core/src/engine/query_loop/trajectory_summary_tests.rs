use super::trajectory_summary;

/// #381.2 — a tool input carrying a credential is masked *before* the
/// 300-char cap, so a token straddling the cut cannot leak a prefix.
#[test]
fn trajectory_summary_masks_before_truncating() {
    // The `sk-` key starts at ~char 290: truncating first would leave
    // `sk-aaaaaaa` (~10 chars of key material), which no pattern matches.
    let prefix = "p".repeat(289);
    let key = format!("sk-{}", "a".repeat(200));
    let value = serde_json::Value::String(format!("{prefix} {key}"));
    let summary = trajectory_summary(Some(&value));

    assert!(!summary.contains("sk-"), "leaked key material: {summary}");
    assert!(
        summary.contains("[REDACTED"),
        "expected masking marker: {summary}"
    );
}

/// The 300-char cap is applied to the masked text, so truncation can no
/// longer cut a token below the length its pattern requires.
#[test]
fn trajectory_summary_caps_at_300_chars() {
    let value = serde_json::Value::String("z".repeat(2_000));
    let summary = trajectory_summary(Some(&value));
    assert_eq!(summary.chars().count(), 300);
    // A credential near the cut is masked away rather than left partial.
    let key = format!("Bearer {}", "b".repeat(40));
    let value = serde_json::Value::String(format!("{} {key}", "y".repeat(280)));
    assert!(!trajectory_summary(Some(&value)).contains("Bearer"));
}

#[test]
fn trajectory_summary_of_missing_input_is_empty() {
    assert_eq!(trajectory_summary(None), "");
}
