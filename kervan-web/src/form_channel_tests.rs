use super::*;
use crate::test_support::RecordingSink;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[test]
fn parses_only_whitelisted_submission_keys() {
    let raw = json!({
        "form": "contact",
        "action": "send",
        "values": {"email": "a@b.c"},
        "extra": "dropped"
    });
    let parsed = parse_form_submission(&raw).unwrap();
    assert_eq!(parsed.form, "contact");
    assert_eq!(parsed.action, "send");
    assert_eq!(parsed.values, json!({"email": "a@b.c"}));
    assert_eq!(
        serde_json::to_value(&parsed)
            .unwrap()
            .as_object()
            .unwrap()
            .len(),
        3
    );

    for bad in [
        json!({"action": "a", "values": {}}),
        json!({"form": "", "action": "a", "values": {}}),
        json!({"form": "f", "action": "", "values": {}}),
        json!({"form": "f", "action": "a", "values": []}),
        json!([]),
    ] {
        assert!(parse_form_submission(&bad).is_none(), "{bad}");
    }
}

#[tokio::test]
async fn forwards_a_valid_submission_and_acks_both_phases() {
    let recorder = RecordingSink::new();
    let sink: Arc<dyn MessageSink> = Arc::new(recorder.clone());
    let (prompt_tx, prompt_rx) = tokio::sync::oneshot::channel();
    let begins = Arc::new(AtomicUsize::new(0));
    let ends = Arc::new(AtomicUsize::new(0));
    let b = Arc::clone(&begins);
    let e = Arc::clone(&ends);

    handle_form_action(
        sink,
        &json!({
            "id": "form-1",
            "form": json!({
                "form": "contact",
                "action": "send",
                "values": {"email": "a@b.c"},
                "extra": "dropped"
            })
        }),
        move |prompt| {
            let _ = prompt_tx.send(prompt);
            async { Ok(()) }
        },
        move || {
            b.fetch_add(1, Ordering::SeqCst);
        },
        move || {
            e.fetch_add(1, Ordering::SeqCst);
        },
    );

    let prompt = tokio::time::timeout(Duration::from_secs(2), prompt_rx)
        .await
        .expect("submission was not forwarded")
        .unwrap();
    assert!(prompt.starts_with(FORM_PROMPT_PREFIX));
    let body: Value = serde_json::from_str(&prompt[FORM_PROMPT_PREFIX.len()..]).unwrap();
    assert_eq!(body["form"], "contact");
    assert_eq!(body["action"], "send");
    assert_eq!(body["values"], json!({"email": "a@b.c"}));
    assert!(body.get("extra").is_none());

    tokio::time::sleep(Duration::from_millis(50)).await;
    let messages = recorder.messages();
    assert_eq!(messages.len(), 2);
    let first: Value = serde_json::from_str(&messages[0]).unwrap();
    let last: Value = serde_json::from_str(&messages[1]).unwrap();
    assert_eq!(first["type"], "formAck");
    assert_eq!(first["ok"], true);
    assert_eq!(first["message"], "submitted");
    assert_eq!(last["message"], "agent turn completed");
    assert_eq!(begins.load(Ordering::SeqCst), 1);
    assert_eq!(ends.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn malformed_and_oversized_ids_are_never_forwarded() {
    for payload in [
        json!({"id": "x", "form": {"form": "", "action": "a", "values": {}}}),
        json!({"form": {"form": "f", "action": "a", "values": {}}}),
        json!({"id": "x".repeat(MAX_FORM_ID_CHARS + 1), "form": {"form": "f", "action": "a", "values": {}}}),
    ] {
        let recorder = RecordingSink::new();
        let sink: Arc<dyn MessageSink> = Arc::new(recorder.clone());
        handle_form_action(sink, &payload, |_prompt| async { Ok(()) }, || {}, || {});
        tokio::time::sleep(Duration::from_millis(10)).await;
        // Oversized ids are uncorrelatable (ack() refuses them); malformed
        // correlated submissions get exactly one failure ack.
        let expected = if payload
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|id| !id.is_empty() && id.chars().count() <= MAX_FORM_ID_CHARS)
        {
            1
        } else {
            0
        };
        assert_eq!(recorder.len(), expected, "{payload}");
        for message in recorder.messages() {
            let ack: Value = serde_json::from_str(&message).unwrap();
            assert_eq!(ack["ok"], false);
        }
    }
}

#[tokio::test]
async fn a_failed_turn_emits_a_terminal_failure_ack() {
    let recorder = RecordingSink::new();
    let sink: Arc<dyn MessageSink> = Arc::new(recorder.clone());
    handle_form_action(
        sink,
        &json!({"id": "x", "form": {"form": "f", "action": "a", "values": {}}}),
        |_prompt| async { Err("turn failed".to_owned()) },
        || {},
        || {},
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    let messages = recorder.messages();
    assert_eq!(messages.len(), 2);
    let last: Value = serde_json::from_str(&messages[1]).unwrap();
    assert_eq!(last["ok"], false);
    assert_eq!(last["message"], "turn failed");
}
