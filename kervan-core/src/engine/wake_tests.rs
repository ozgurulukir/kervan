//! Tests extracted from `wake.rs` (#1105 file-length ratchet):
//! test lines leave the production cap; production code is unchanged.

use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

fn temp_manager() -> (tempfile::TempDir, Arc<WakeManager>) {
    let dir = tempfile::tempdir().unwrap();
    let manager = Arc::new(WakeManager::new_with_path(dir.path().join("wake.json")));
    (dir, manager)
}

fn task_event(summary: &str) -> WakeEvent {
    WakeEvent {
        kind: "task.completed".to_string(),
        source: "demo task".to_string(),
        summary: summary.to_string(),
        payload: serde_json::json!({"status": "Completed"}),
    }
}

fn counting_runner(counter: Arc<AtomicUsize>) -> (WakeRunner, Arc<std::sync::Mutex<Vec<String>>>) {
    let prompts: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let prompts_clone = Arc::clone(&prompts);
    let runner: WakeRunner = Arc::new(move |prompt: String, _cwd: Option<String>| {
        counter.fetch_add(1, Ordering::SeqCst);
        prompts_clone.lock().unwrap().push(prompt.clone());
        tokio::spawn(async move { "wake session output".to_string() })
    });
    (runner, prompts)
}

#[test]
fn test_pattern_matching() {
    assert!(pattern_matches("*", "team.completed"));
    assert!(pattern_matches("team.completed", "team.completed"));
    assert!(pattern_matches("task.*", "task.completed"));
    assert!(!pattern_matches("task.*", "team.completed"));
    assert!(!pattern_matches("", "task.completed"));
    assert!(pattern_matches(
        "artifact.created, task.*",
        "task.completed"
    ));
    assert!(pattern_matches(
        " artifact.created , task.* ",
        "artifact.created"
    ));
    assert!(!pattern_matches("cron.job_finished", "cron.job_started"));
    // Prefix wildcards match case-insensitively like exact patterns.
    assert!(pattern_matches("Task.*", "task.completed"));
    assert!(pattern_matches("TASK.*", "TASK.COMPLETED"));
    assert!(pattern_matches("TEAM.completed", "team.completed"));
}

#[test]
fn test_event_pattern_validation() {
    assert!(validate_event_pattern("*").is_ok());
    assert!(validate_event_pattern("team.completed, task.*").is_ok());
    assert!(validate_event_pattern("").is_err());
    assert!(validate_event_pattern("   ").is_err());
    assert!(validate_event_pattern("bad pattern!!").is_err());
    assert!(validate_event_pattern("pre*fix").is_err());
    assert!(validate_event_pattern("team.*extra").is_err());
}

#[test]
fn test_quiet_hours_window() {
    let mk = |h: u32, m: u32| {
        chrono::TimeZone::with_ymd_and_hms(&chrono::Utc, 2026, 10, 9, h, m, 0).unwrap()
    };
    // Same-day window.
    assert!(in_quiet_hours("23:00-07:00", &mk(23, 30)));
    assert!(in_quiet_hours("23:00-07:00", &mk(2, 0)));
    assert!(!in_quiet_hours("23:00-07:00", &mk(12, 0)));
    // Start inclusive, end exclusive.
    assert!(in_quiet_hours("01:00-02:00", &mk(1, 0)));
    assert!(!in_quiet_hours("01:00-02:00", &mk(2, 0)));
    // Invalid windows fail open.
    assert!(!in_quiet_hours("garbage", &mk(23, 30)));
    assert!(!in_quiet_hours("25:00-07:00", &mk(23, 30)));
}

#[tokio::test]
async fn test_add_list_remove_roundtrip_and_persistence() {
    let (_dir, manager) = temp_manager();
    let sub = manager
        .add_subscription(
            "pr-review".to_string(),
            "team.completed".to_string(),
            "check the log".to_string(),
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(manager.list_subscriptions().await.len(), 1);

    // Unique names are enforced — hooks resolve by name.
    assert!(manager
        .add_subscription(
            "PR-Review".to_string(),
            "*".to_string(),
            "dup".to_string(),
            None,
            None,
            None,
            None,
        )
        .await
        .is_err());

    // Reload from disk in a second manager.
    let reloaded = WakeManager::new_with_path(manager.config_path().to_path_buf());
    let subs = reloaded.list_subscriptions().await;
    assert_eq!(subs.len(), 1);
    assert_eq!(subs[0].id, sub.id);
    assert_eq!(subs[0].name, "pr-review");

    assert!(manager.remove_subscription(&sub.id).await);
    assert!(!manager.remove_subscription(&sub.id).await);
    assert!(manager.list_subscriptions().await.is_empty());
}

#[tokio::test]
async fn test_publish_fires_matching_subscription_with_payload_context() {
    let (_dir, manager) = temp_manager();
    manager
        .add_subscription(
            "on-task".to_string(),
            "task.*".to_string(),
            "react to the task".to_string(),
            None,
            Some(0),
            None,
            None,
        )
        .await
        .unwrap();

    let counter = Arc::new(AtomicUsize::new(0));
    let (runner, prompts) = counting_runner(Arc::clone(&counter));
    manager.set_runner(runner);

    Arc::clone(&manager)
        .publish(task_event("build finished"))
        .await;
    // The spawned session is a real JoinHandle; wait for it to be awaited
    // by the completion watcher.
    for _ in 0..100 {
        if counter.load(Ordering::SeqCst) == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(counter.load(Ordering::SeqCst), 1);
    let prompt = prompts.lock().unwrap()[0].clone();
    assert!(prompt.starts_with("react to the task"));
    assert!(prompt.contains("Wake trigger: task.completed event from demo task"));
    assert!(prompt.contains("Event payload:"));
    assert!(prompt.contains("\"status\": \"Completed\""));
}

#[tokio::test]
async fn test_publish_ignores_non_matching_and_disabled() {
    let (_dir, manager) = temp_manager();
    let sub = manager
        .add_subscription(
            "only-teams".to_string(),
            "team.completed".to_string(),
            "p".to_string(),
            None,
            Some(0),
            None,
            None,
        )
        .await
        .unwrap();

    let counter = Arc::new(AtomicUsize::new(0));
    manager.set_runner(counting_runner(Arc::clone(&counter)).0);

    Arc::clone(&manager).publish(task_event("nope")).await;
    manager.toggle_subscription(&sub.id).await;
    // Re-enable, but pattern still does not match task events.
    manager.toggle_subscription(&sub.id).await;
    Arc::clone(&manager).publish(task_event("still nope")).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(counter.load(Ordering::SeqCst), 0);
    assert!(manager.status().await.history.is_empty());
}

#[tokio::test]
async fn test_rate_limit_skips_second_fire() {
    let (_dir, manager) = temp_manager();
    manager
        .add_subscription(
            "throttled".to_string(),
            "task.completed".to_string(),
            "p".to_string(),
            None,
            Some(3600),
            None,
            None,
        )
        .await
        .unwrap();

    let counter = Arc::new(AtomicUsize::new(0));
    manager.set_runner(counting_runner(Arc::clone(&counter)).0);

    Arc::clone(&manager).publish(task_event("first")).await;
    Arc::clone(&manager).publish(task_event("second")).await;
    for _ in 0..100 {
        if !manager.status().await.history.is_empty() && manager.status().await.history.len() >= 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(counter.load(Ordering::SeqCst), 1);
    let status = manager.status().await;
    assert_eq!(status.fired_total, 1);
    assert_eq!(status.skipped_total, 1);
    assert!(status
        .history
        .iter()
        .any(|h| h.action == WakeAction::Skipped
            && h.detail.as_deref().unwrap_or("").contains("rate limited")));
}

#[tokio::test]
async fn test_dedup_window_blocks_repeated_summary() {
    let (_dir, manager) = temp_manager();
    manager
        .add_subscription(
            "dedup".to_string(),
            "task.completed".to_string(),
            "p".to_string(),
            None,
            Some(0),
            Some(600),
            None,
        )
        .await
        .unwrap();

    let counter = Arc::new(AtomicUsize::new(0));
    manager.set_runner(counting_runner(Arc::clone(&counter)).0);

    Arc::clone(&manager)
        .publish(task_event("same summary"))
        .await;
    Arc::clone(&manager)
        .publish(task_event("same summary"))
        .await;
    // A different summary is not deduped even inside the window.
    Arc::clone(&manager)
        .publish(task_event("different summary"))
        .await;
    for _ in 0..100 {
        if manager.status().await.history.len() >= 3 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(counter.load(Ordering::SeqCst), 2);
    let status = manager.status().await;
    assert!(status
        .history
        .iter()
        .any(|h| h.action == WakeAction::Skipped
            && h.detail.as_deref().unwrap_or("").contains("dedup")));
}

#[tokio::test]
async fn test_concurrent_wake_cap() {
    let dir = tempfile::tempdir().unwrap();
    // Capacity 1: the second fire must be rejected while the first runs.
    let manager = Arc::new(WakeManager::with_options(
        dir.path().join("wake.json"),
        1,
        DEFAULT_MAX_PAYLOAD_CHARS,
        DEFAULT_HISTORY_LIMIT,
        0,
    ));
    manager
        .add_subscription(
            "solo".to_string(),
            "task.completed".to_string(),
            "p".to_string(),
            None,
            Some(0),
            None,
            None,
        )
        .await
        .unwrap();

    // A runner whose session never completes: the permit stays taken.
    let gate = Arc::new(tokio::sync::Notify::new());
    let gate_clone = Arc::clone(&gate);
    let runner: WakeRunner = Arc::new(move |_prompt: String, _cwd: Option<String>| {
        let gate = Arc::clone(&gate_clone);
        tokio::spawn(async move {
            gate.notified().await;
            "done".to_string()
        })
    });
    manager.set_runner(runner);

    Arc::clone(&manager).publish(task_event("first")).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    Arc::clone(&manager).publish(task_event("second")).await;
    let status = manager.status().await;
    assert_eq!(status.fired_total, 1);
    assert!(status
        .history
        .iter()
        .any(|h| h.action == WakeAction::Skipped
            && h.detail.as_deref().unwrap_or("").contains("max concurrent")));
    assert_eq!(status.wake_slots_available, 0);
}

#[tokio::test]
async fn test_events_before_runner_are_recorded_as_skipped() {
    let (_dir, manager) = temp_manager();
    manager
        .add_subscription(
            "early".to_string(),
            "*".to_string(),
            "p".to_string(),
            None,
            Some(0),
            None,
            None,
        )
        .await
        .unwrap();
    Arc::clone(&manager).publish(task_event("too early")).await;
    let status = manager.status().await;
    assert_eq!(status.fired_total, 0);
    assert!(status
        .history
        .iter()
        .any(|h| h.action == WakeAction::Skipped
            && h.detail.as_deref().unwrap_or("").contains("runner")));
}

#[tokio::test]
async fn test_history_is_capped_and_results_filled() {
    let dir = tempfile::tempdir().unwrap();
    let manager = Arc::new(WakeManager::with_options(
        dir.path().join("wake.json"),
        DEFAULT_MAX_CONCURRENT,
        DEFAULT_MAX_PAYLOAD_CHARS,
        3,
        0,
    ));
    manager
        .add_subscription(
            "cap".to_string(),
            "task.completed".to_string(),
            "p".to_string(),
            None,
            Some(0),
            None,
            None,
        )
        .await
        .unwrap();
    manager.set_runner(counting_runner(Arc::new(AtomicUsize::new(0))).0);

    for i in 0..5 {
        Arc::clone(&manager)
            .publish(task_event(&format!("event {i}")))
            .await;
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    // Completion watchers attach results asynchronously; wait until all
    // surviving history entries carry their session output.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let status = manager.status().await;
        if status.history.iter().all(|h| h.result.is_some()) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "history results never filled"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let status = manager.status().await;
    assert!(status.history.len() <= 3);
    // Oldest entries were dropped.
    assert!(status
        .history
        .iter()
        .all(|h| h.detail.as_deref().unwrap_or("").contains("event 4")
            || h.detail.as_deref().unwrap_or("").contains("event 3")
            || h.detail.as_deref().unwrap_or("").contains("event 2")));
    for entry in &status.history {
        assert_eq!(entry.result.as_deref(), Some("wake session output"));
    }
}

#[tokio::test]
async fn test_trigger_resolves_by_name_and_target() {
    let (_dir, manager) = temp_manager();
    manager
        .add_subscription(
            "webhook-target".to_string(),
            "team.completed".to_string(),
            "p".to_string(),
            None,
            Some(0),
            None,
            None,
        )
        .await
        .unwrap();

    let counter = Arc::new(AtomicUsize::new(0));
    manager.set_runner(counting_runner(Arc::clone(&counter)).0);

    // Pattern does not match webhook events, but trigger force-fires.
    let event = WakeEvent {
        kind: "webhook".to_string(),
        source: "webhook-target".to_string(),
        summary: "github pr opened".to_string(),
        payload: serde_json::json!({"action": "opened"}),
    };
    Arc::clone(&manager)
        .trigger("webhook-target", event)
        .await
        .unwrap();
    for _ in 0..100 {
        if counter.load(Ordering::SeqCst) == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(counter.load(Ordering::SeqCst), 1);

    let unknown = Arc::clone(&manager)
        .trigger("no-such-sub", task_event("x"))
        .await;
    assert!(unknown.is_err());
    // A failed resolve is recorded so the history shows why nothing fired.
    let status = manager.status().await;
    assert!(status.history.iter().any(|h| {
        h.subscription == "no-such-sub"
            && h.action == WakeAction::Skipped
            && h.detail
                .as_deref()
                .unwrap_or("")
                .contains("No wake subscription")
    }));
}

#[tokio::test]
async fn test_fire_inline_spawns_and_records() {
    let (_dir, manager) = temp_manager();
    let counter = Arc::new(AtomicUsize::new(0));
    let (runner, prompts) = counting_runner(Arc::clone(&counter));
    manager.set_runner(runner);

    Arc::clone(&manager)
        .fire_inline(
            "task abc done".to_string(),
            "follow-up prompt".to_string(),
            None,
        )
        .await
        .unwrap();
    for _ in 0..100 {
        if counter.load(Ordering::SeqCst) == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(prompts.lock().unwrap()[0], "follow-up prompt");
    let status = manager.status().await;
    assert!(status
        .history
        .iter()
        .any(|h| h.subscription == "inline:task abc done" && h.action == WakeAction::Fired));
}

#[test]
fn test_build_wake_prompt_truncates_payload() {
    let event = WakeEvent {
        kind: "webhook".to_string(),
        source: "gh".to_string(),
        summary: "s".to_string(),
        payload: serde_json::json!({ "blob": "x".repeat(10_000) }),
    };
    let prompt = build_wake_prompt("do things", &event, 500);
    assert!(prompt.len() < 2_000);
    assert!(prompt.starts_with("do things"));
    assert!(prompt.contains("Wake trigger: webhook event from gh"));
}

#[test]
fn test_secs_since_parses_rfc3339() {
    let now = chrono::Utc::now();
    assert_eq!(secs_since(&None, &now), None);
    assert_eq!(secs_since(&Some("not-a-time".to_string()), &now), None);
    let past = (now - chrono::Duration::seconds(30)).to_rfc3339();
    assert_eq!(secs_since(&Some(past), &now), Some(30));
}

#[tokio::test]
async fn test_add_subscription_rejects_degenerate_quiet_window() {
    let (_dir, manager) = temp_manager();
    assert!(manager
        .add_subscription(
            "never-quiet".to_string(),
            "*".to_string(),
            "p".to_string(),
            None,
            None,
            None,
            Some("00:00-00:00".to_string()),
        )
        .await
        .is_err());
    // A real window (spanning midnight) is accepted.
    assert!(manager
        .add_subscription(
            "nightly".to_string(),
            "*".to_string(),
            "p".to_string(),
            None,
            None,
            None,
            Some("23:00-07:00".to_string()),
        )
        .await
        .is_ok());
}

#[tokio::test]
async fn test_check_and_stamp_rate_limit_is_atomic() {
    let (_dir, manager) = temp_manager();
    manager
        .add_subscription(
            "throttled".to_string(),
            "*".to_string(),
            "p".to_string(),
            None,
            Some(3600),
            None,
            None,
        )
        .await
        .unwrap();
    let now = chrono::Utc::now();
    let sub_id = &manager.list_subscriptions().await[0].id;

    // First call passes and stamps; an immediate second call must see
    // the stamp even though no other code ran in between.
    manager
        .check_and_stamp_fired(sub_id, 3600, &now)
        .await
        .unwrap();
    let second = manager.check_and_stamp_fired(sub_id, 3600, &now).await;
    assert!(second.unwrap_err().contains("rate limited"));

    // Zero disables the rate limit entirely.
    manager
        .check_and_stamp_fired(sub_id, 0, &now)
        .await
        .unwrap();
}

#[tokio::test]
async fn test_fire_inline_errors_are_recorded_as_skips() {
    let dir = tempfile::tempdir().unwrap();
    // Capacity 1, and initially no runner at all.
    let manager = Arc::new(WakeManager::with_options(
        dir.path().join("wake.json"),
        1,
        DEFAULT_MAX_PAYLOAD_CHARS,
        DEFAULT_HISTORY_LIMIT,
        0,
    ));

    // No runner: the callback is dropped, but not silently.
    assert!(Arc::clone(&manager)
        .fire_inline("task a".to_string(), "follow up".to_string(), None)
        .await
        .is_err());
    let status = manager.status().await;
    assert_eq!(status.skipped_total, 1);
    assert!(status.history.iter().any(|h| {
        h.subscription == "inline:task a"
            && h.action == WakeAction::Skipped
            && h.detail
                .as_deref()
                .unwrap_or("")
                .contains("runner not installed")
    }));

    // A runner whose session never completes holds the only slot; the
    // next inline callback hits the cap and is recorded too.
    let gate = Arc::new(tokio::sync::Notify::new());
    let gate_clone = Arc::clone(&gate);
    let runner: WakeRunner = Arc::new(move |_prompt: String, _cwd: Option<String>| {
        let gate = Arc::clone(&gate_clone);
        tokio::spawn(async move {
            gate.notified().await;
            "done".to_string()
        })
    });
    manager.set_runner(runner);
    Arc::clone(&manager)
        .fire_inline("task b".to_string(), "follow up".to_string(), None)
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(Arc::clone(&manager)
        .fire_inline("task c".to_string(), "follow up".to_string(), None)
        .await
        .is_err());
    let status = manager.status().await;
    assert_eq!(status.skipped_total, 2);
    assert!(status.history.iter().any(|h| {
        h.subscription == "inline:task c"
            && h.detail.as_deref().unwrap_or("").contains("max concurrent")
    }));
}

#[tokio::test]
async fn test_remove_subscription_clears_dedup_state() {
    let (_dir, manager) = temp_manager();
    let sub = manager
        .add_subscription(
            "deduped".to_string(),
            "task.completed".to_string(),
            "p".to_string(),
            None,
            Some(0),
            Some(600),
            None,
        )
        .await
        .unwrap();
    manager.set_runner(counting_runner(Arc::new(AtomicUsize::new(0))).0);
    Arc::clone(&manager).publish(task_event("once")).await;
    assert_eq!(manager.dedup_state.lock().await.len(), 1);

    assert!(manager.remove_subscription(&sub.id).await);
    assert!(manager.dedup_state.lock().await.is_empty());
}

#[tokio::test]
async fn test_dispatch_completion_hook_by_name_triggers_only_subscription() {
    let (_dir, manager) = temp_manager();
    // The named subscription does NOT match the event pattern — the hook
    // must bypass pattern matching, and pattern subscribers must not
    // double-fire.
    manager
        .add_subscription(
            "handoff".to_string(),
            "team.completed".to_string(),
            "take over".to_string(),
            None,
            Some(0),
            None,
            None,
        )
        .await
        .unwrap();
    let counter = Arc::new(AtomicUsize::new(0));
    manager.set_runner(counting_runner(Arc::clone(&counter)).0);

    dispatch_completion_hook(
        &manager,
        task_event("x"),
        "handoff",
        "ignored inline prompt".to_string(),
        "label".to_string(),
        None,
    )
    .await;
    for _ in 0..100 {
        if counter.load(Ordering::SeqCst) == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(counter.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn test_dispatch_completion_hook_named_pattern_does_not_double_fire() {
    let (_dir, manager) = temp_manager();
    // The named subscription's pattern ALSO matches the event. A
    // regression that publishes and then triggers would fire twice; the
    // hook path must fire exactly once.
    manager
        .add_subscription(
            "handoff".to_string(),
            "task.*".to_string(),
            "take over".to_string(),
            None,
            Some(0),
            None,
            None,
        )
        .await
        .unwrap();
    let counter = Arc::new(AtomicUsize::new(0));
    manager.set_runner(counting_runner(Arc::clone(&counter)).0);

    dispatch_completion_hook(
        &manager,
        task_event("x"),
        "handoff",
        "ignored inline prompt".to_string(),
        "label".to_string(),
        None,
    )
    .await;
    for _ in 0..100 {
        if counter.load(Ordering::SeqCst) == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(counter.load(Ordering::SeqCst), 1);
    let status = manager.status().await;
    assert_eq!(status.fired_total, 1);
}

#[tokio::test]
async fn test_dispatch_completion_hook_inline_fallback() {
    let (_dir, manager) = temp_manager();
    let prompts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let prompts_clone = Arc::clone(&prompts);
    let runner: WakeRunner = Arc::new(move |prompt: String, cwd: Option<String>| {
        prompts_clone.lock().unwrap().push((prompt, cwd));
        tokio::spawn(async move { "ok".to_string() })
    });
    manager.set_runner(runner);

    dispatch_completion_hook(
        &manager,
        task_event("x"),
        "triage the failure",
        "triage the failure\n\noutcome here".to_string(),
        "nightly sweep".to_string(),
        Some("/tmp".to_string()),
    )
    .await;
    for _ in 0..100 {
        if !prompts.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let (prompt, cwd) = prompts.lock().unwrap()[0].clone();
    assert_eq!(prompt, "triage the failure\n\noutcome here");
    assert_eq!(cwd.as_deref(), Some("/tmp"));
    let status = manager.status().await;
    assert!(status
        .history
        .iter()
        .any(|h| h.subscription == "inline:nightly sweep"));
}
#[test]
fn fired_skipped_totals_start_at_zero() {
    let dir = tempfile::tempdir().unwrap();
    let manager = WakeManager::new_with_path(dir.path().join("wake.json"));
    assert_eq!(manager.fired_skipped_totals(), (0, 0));
}
