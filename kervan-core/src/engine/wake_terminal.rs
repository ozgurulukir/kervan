//! Terminal-status wake publication shared by the background-task and team
//! paths. Both surfaces report a finished unit of work the same way: cap the
//! model-generated outcome snippet, then honor the completion hook — a hook
//! that names an existing subscription triggers only that subscription (no
//! double-fire through the pattern path), any other text runs as an inline
//! follow-up prompt, and with no hook the event publishes to pattern
//! subscribers.

use std::sync::Arc;

use super::wake::{
    dispatch_completion_hook, truncate_chars, WakeEvent, WakeManager, FOLLOWUP_SNIPPET_CHARS,
};

/// Cap model-generated outcome text headed into a wake payload or a
/// follow-up prompt. Both terminal paths used to enforce this limit
/// independently; the team path took it from the shared constant while the
/// task path hardcoded the same value inline.
pub fn cap_snippet(text: &str) -> String {
    truncate_chars(text, FOLLOWUP_SNIPPET_CHARS)
}

impl WakeManager {
    /// Publish a terminal wake, honoring the optional completion hook.
    ///
    /// `follow_up` is the caller-built prompt seeded with the outcome; it is
    /// consumed only when `hook` is `Some` and does not exactly name an
    /// existing subscription. Callers keep ownership of event construction,
    /// status derivation, and follow-up templating — the payload schemas of
    /// the task and team paths differ and are load-bearing for consumers.
    pub async fn publish_terminal(
        self: Arc<Self>,
        event: WakeEvent,
        hook: Option<&str>,
        follow_up: Option<String>,
        label: String,
        cwd: Option<String>,
    ) {
        match hook {
            Some(hook) => {
                dispatch_completion_hook(
                    &self,
                    event,
                    hook,
                    follow_up.unwrap_or_default(),
                    label,
                    cwd,
                )
                .await;
            }
            None => self.publish(event).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn temp_manager() -> (tempfile::TempDir, Arc<WakeManager>) {
        let dir = tempfile::tempdir().unwrap();
        let manager = Arc::new(WakeManager::new_with_path(dir.path().join("wake.json")));
        (dir, manager)
    }

    fn terminal_event() -> WakeEvent {
        WakeEvent {
            kind: "task.completed".to_string(),
            source: "demo".to_string(),
            summary: "demo: completed".to_string(),
            payload: serde_json::json!({"status": "Completed"}),
        }
    }

    #[test]
    fn cap_snippet_truncates_at_the_shared_limit() {
        let long = "x".repeat(FOLLOWUP_SNIPPET_CHARS + 50);
        assert_eq!(cap_snippet(&long).chars().count(), FOLLOWUP_SNIPPET_CHARS);
        assert_eq!(cap_snippet("short"), "short");
    }

    #[tokio::test]
    async fn no_hook_publishes_to_pattern_subscribers() {
        let (_dir, manager) = temp_manager();
        let counter = Arc::new(AtomicUsize::new(0));
        let counter_clone = Arc::clone(&counter);
        let runner: crate::engine::wake::WakeRunner =
            Arc::new(move |_prompt: String, _cwd: Option<String>| {
                counter_clone.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move { "ok".to_string() })
            });
        manager.set_runner(runner);
        manager
            .add_subscription(
                "watcher".to_string(),
                "task.*".to_string(),
                "see it".to_string(),
                None,
                Some(0),
                None,
                None,
            )
            .await
            .unwrap();

        Arc::clone(&manager)
            .publish_terminal(terminal_event(), None, None, "demo".to_string(), None)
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
    async fn hook_routes_to_the_inline_follow_up() {
        let (_dir, manager) = temp_manager();
        let prompts = Arc::new(std::sync::Mutex::new(Vec::new()));
        let prompts_clone = Arc::clone(&prompts);
        let runner: crate::engine::wake::WakeRunner =
            Arc::new(move |prompt: String, cwd: Option<String>| {
                prompts_clone.lock().unwrap().push((prompt, cwd));
                tokio::spawn(async move { "ok".to_string() })
            });
        manager.set_runner(runner);

        Arc::clone(&manager)
            .publish_terminal(
                terminal_event(),
                Some("summarize this"),
                Some("hook prompt".to_string()),
                "demo".to_string(),
                None,
            )
            .await;

        for _ in 0..100 {
            if !prompts.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(
            prompts.lock().unwrap().first().map(|(p, _)| p.as_str()),
            Some("hook prompt")
        );
    }

    #[tokio::test]
    async fn hook_naming_a_subscription_triggers_only_that_subscription() {
        let (_dir, manager) = temp_manager();
        let counter = Arc::new(AtomicUsize::new(0));
        let counter_clone = Arc::clone(&counter);
        let runner: crate::engine::wake::WakeRunner =
            Arc::new(move |_prompt: String, _cwd: Option<String>| {
                counter_clone.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move { "ok".to_string() })
            });
        manager.set_runner(runner);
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

        Arc::clone(&manager)
            .publish_terminal(
                terminal_event(),
                Some("handoff"),
                Some("unused prompt".to_string()),
                "demo".to_string(),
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
        // The named subscription fired exactly once: no inline follow-up and
        // no double-fire through the pattern path.
        assert_eq!(counter.load(Ordering::SeqCst), 1);
        let status = manager.status().await;
        assert_eq!(status.fired_total, 1);
    }
}
