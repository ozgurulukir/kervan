//! Session-level rolling summary ("meeting notes").
//!
//! Maintained across the lifetime of a session and persisted to
//! `~/.kervan/sessions/{session_id}.memory.md`.
//!
//! Inspired by Claude Code's session memory mechanism:
//! - Updated every N turns via background API call during the session
//! - Loaded instantly at startup (no on-demand summarization)
//! - Used by session_memory_compact for zero-cost compaction

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use crate::engine::security::validate_memory_content;

/// Minimum turns before first summary generation.
const FIRST_UPDATE_THRESHOLD: usize = 6;

/// Number of new messages between summary updates.
pub(crate) const UPDATE_INTERVAL: usize = 10;

/// Maximum summary length (chars).  Summaries exceeding this are truncated.
const MAX_SUMMARY_CHARS: usize = 8000;

/// Session-level rolling summary persisted to disk.
///
/// All mutable state is behind `Mutex` so that `&SessionMemory` is enough
/// for both reads and writes — safe to share behind `Arc<SessionMemory>`.
pub struct SessionMemory {
    file_path: PathBuf,
    content: Mutex<String>,
    last_update_count: Mutex<usize>,
    /// Single-slot in-flight gate for the background summariser. Only one
    /// billed summary call may run at a time; without it every tool-loop
    /// iteration in the update window spawned a duplicate task cloning the
    /// full history, and out-of-order completion could rewind
    /// `last_update_count`.
    updating: AtomicBool,
}

impl SessionMemory {
    /// Load an existing session memory file. Returns empty string if missing.
    ///
    /// With no state root there is nowhere to keep it: the returned value holds
    /// the empty sentinel, so it reads nothing and [`Self::update`] writes
    /// nothing — it can never fall back to a cwd-relative `./.kervan` (#669).
    pub fn load(session_id: &str) -> Self {
        match crate::engine::session_persistence::default_sessions_dir() {
            Some(sessions_dir) => Self::load_in(&sessions_dir, session_id),
            None => {
                crate::log_lifecycle!(
                    warn,
                    session_id = %session_id,
                    "[session-memory] no state root (KERVAN_HOME / HOME) — session memory \
                     disabled for this process, nothing read or written"
                );
                Self::disabled()
            }
        }
    }

    /// A session memory that reads and writes nothing.
    fn disabled() -> Self {
        Self {
            file_path: std::path::PathBuf::new(),
            content: Mutex::new(String::new()),
            last_update_count: Mutex::new(0),
            updating: AtomicBool::new(false),
        }
    }

    /// Directory-injectable variant of [`load`] (test seam) — tests must
    /// never touch the real `~/.kervan/sessions/` directory.
    pub fn load_in(sessions_dir: &std::path::Path, session_id: &str) -> Self {
        let file_path = crate::engine::session_persistence::session_artifact_path(
            sessions_dir,
            session_id,
            "memory.md",
        )
        .unwrap_or_default();
        let parent = match file_path.parent() {
            Some(parent) if !file_path.as_os_str().is_empty() => parent,
            _ => {
                crate::log_lifecycle!(
                    warn,
                    session_id = %session_id,
                    "[session-memory] WARNING: refusing persistence for invalid session ID"
                );
                return Self {
                    file_path,
                    content: Mutex::new(String::new()),
                    last_update_count: Mutex::new(0),
                    updating: AtomicBool::new(false),
                };
            }
        };
        if let Err(error) = crate::engine::session_persistence::ensure_session_storage_dir(parent) {
            crate::log_lifecycle!(
                warn,
                "[session-memory] WARNING: failed to create {}: {}",
                parent.display(),
                error
            );
        }
        let content = match fs::read_to_string(&file_path) {
            Ok(content) => content,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => {
                crate::log_lifecycle!(
                    warn,
                    "[session-memory] WARNING: failed to read {}: {}",
                    file_path.display(),
                    error
                );
                String::new()
            }
        };
        #[cfg(unix)]
        if file_path.exists() {
            use std::os::unix::fs::PermissionsExt;
            if let Err(error) = fs::set_permissions(&file_path, fs::Permissions::from_mode(0o600)) {
                crate::log_lifecycle!(
                    warn,
                    "[session-memory] WARNING: failed to secure {}: {}",
                    file_path.display(),
                    error
                );
            }
        }

        Self {
            file_path,
            content: Mutex::new(content),
            last_update_count: Mutex::new(0),
            updating: AtomicBool::new(false),
        }
    }

    /// Return the current summary text.
    pub fn get(&self) -> String {
        self.content
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Whether a non-trivial summary is available.
    pub fn is_available(&self) -> bool {
        let guard = self.content.lock().unwrap_or_else(|e| e.into_inner());
        let trimmed = guard.trim();
        !trimmed.is_empty() && trimmed.len() > 20
    }

    /// Whether enough new messages have arrived to warrant an update.
    ///
    /// Self-healing: compaction shrinks the message vector while this
    /// baseline stays high, which used to make the condition permanently
    /// unsatisfiable (the summary went stale for the rest of the session).
    /// When the history is smaller than the recorded baseline, the baseline
    /// re-anchors to the new size so the next interval fires normally.
    pub fn should_update(&self, message_count: usize) -> bool {
        let guard = self.content.lock().unwrap_or_else(|e| e.into_inner());
        let current = guard.trim();
        if current.is_empty() || current.len() <= 20 {
            // No real summary yet — update after first few messages.
            drop(guard);
            message_count >= FIRST_UPDATE_THRESHOLD
        } else {
            let mut last = self
                .last_update_count
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if message_count < *last {
                *last = message_count;
            }
            drop(guard);
            message_count >= *last + UPDATE_INTERVAL
        }
    }

    /// Write a new summary to memory (and persist to disk).
    ///
    /// The disk write runs on the blocking pool and is awaited, so the summary
    /// is durable before this returns — including on shutdown paths that call
    /// `process::exit` immediately afterwards. The content mutex is released
    /// before the await; no lock is held across it.
    pub async fn update(&self, summary: String) {
        // Security scan before persisting memory
        if let Err(reason) = validate_memory_content(&summary) {
            crate::log_lifecycle!(warn, "Memory content blocked by security scan: {}", reason);
            return;
        }

        let truncated = if summary.len() > MAX_SUMMARY_CHARS {
            format!(
                "{}...\n\n[Summary truncated at {} chars]",
                summary.chars().take(MAX_SUMMARY_CHARS).collect::<String>(),
                summary.len()
            )
        } else {
            summary
        };
        let content_to_write = {
            let mut guard = self.content.lock().unwrap_or_else(|e| e.into_inner());
            *guard = truncated;
            guard.clone()
        }; // content lock released before the awaited disk write
        if self.file_path.as_os_str().is_empty() {
            return;
        }
        let file_path = self.file_path.clone();
        let display_path = file_path.clone();
        let write_result = tokio::task::spawn_blocking(move || {
            crate::engine::session_persistence::atomic_write(&file_path, &content_to_write)
        })
        .await;
        match write_result {
            Ok(Ok(())) => {}
            Ok(Err(error)) => crate::log_lifecycle!(
                warn,
                "[session-memory] WARNING: failed to persist {}: {}",
                display_path.display(),
                error
            ),
            Err(error) => crate::log_lifecycle!(
                warn,
                "[session-memory] WARNING: persistence task for {} failed: {}",
                display_path.display(),
                error
            ),
        }
    }

    /// Record the current message count so `should_update` can track deltas.
    pub fn set_message_count(&self, count: usize) {
        let mut guard = self
            .last_update_count
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *guard = count;
    }

    /// Try to claim the single in-flight summariser slot. Returns `false`
    /// when a background update is already running, so callers skip
    /// spawning a duplicate billed call.
    pub fn try_begin_update(&self) -> bool {
        self.updating
            .compare_exchange(false, true, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
    }

    /// Release the in-flight summariser slot. Must be called on every exit
    /// path of the spawned task (the background task uses a Drop guard).
    pub fn end_update(&self) {
        self.updating.store(false, Ordering::Relaxed);
    }

    /// Explicitly rebase the recorded message count baseline when history shrinks
    /// (e.g. after compaction or history trimming).
    pub fn rebase(&self, count: usize) {
        self.set_message_count(count);
    }

    /// Messages since the last summary update, for freshness hints.
    /// `None` when freshness is unknown — the baseline is in-memory only and
    /// resets to 0 on process load, so a restored session cannot say how old
    /// its carried-over summary is.
    pub fn messages_since_update(&self, current_count: usize) -> Option<usize> {
        let mut last = self
            .last_update_count
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if *last == 0 {
            None
        } else {
            if current_count < *last {
                *last = current_count;
            }
            Some(current_count - *last)
        }
    }

    /// Clear the session memory.
    pub fn clear(&self) {
        let mut guard = self.content.lock().unwrap_or_else(|e| e.into_inner());
        guard.clear();
        if self.file_path.as_os_str().is_empty() {
            return;
        }
        if let Err(error) = crate::engine::session_persistence::atomic_write(&self.file_path, "") {
            crate::log_lifecycle!(
                warn,
                "[session-memory] WARNING: failed to clear {}: {}",
                self.file_path.display(),
                error
            );
        }
    }

    /// Path to the backing file (for diagnostics).
    pub fn file_path(&self) -> &PathBuf {
        &self.file_path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_should_update_empty() {
        let dir = tempfile::tempdir().unwrap();
        let sm = SessionMemory::load_in(dir.path(), "unit-empty");
        assert!(!sm.should_update(5));
        assert!(sm.should_update(6));
    }

    #[tokio::test]
    async fn test_update_and_get() {
        let dir = tempfile::tempdir().unwrap();
        let sm = SessionMemory::load_in(dir.path(), "unit-update");
        let summary = "# Session Memory\n- Did stuff".to_string();
        sm.update(summary.clone()).await;
        assert_eq!(sm.get(), summary);
        sm.clear();
        assert!(sm.get().is_empty());
    }

    #[tokio::test]
    async fn test_should_update_rebases_after_history_shrinks() {
        use crate::engine::compact::session_memory_compact;
        use crate::models::message::{ApiUserMessage, Message, MessageContent};

        let dir = tempfile::tempdir().unwrap();
        let sm = SessionMemory::load_in(dir.path(), "unit-rebase");
        sm.update("# Memory\nA real summary with plenty of content.".to_string())
            .await;

        let mut mem: Vec<Message> = (0..50)
            .map(|i| Message {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now().to_rfc3339(),
                content: MessageContent::User {
                    message: ApiUserMessage {
                        role: "user".to_string(),
                        content: serde_json::Value::String(format!("msg {}", i)),
                    },
                    is_meta: false,
                    tool_use_result: None,
                },
            })
            .collect();

        sm.set_message_count(mem.len());
        assert_eq!(mem.len(), 50);

        // Perform zero-cost session memory compaction
        assert!(session_memory_compact(&mut mem, &sm.get()));
        // History shrank to 11 (compaction: 1 boundary + 10 recent messages).
        // Before the rebase fix, the update threshold condition (message_count >= last + UPDATE_INTERVAL)
        // was unsatisfiable for the rest of the session because last remained at 50 while count dropped to 11.
        assert_eq!(mem.len(), 11);

        // Self-healing rebase when checking should_update
        assert!(!sm.should_update(mem.len()));
        // Next interval fires UPDATE_INTERVAL messages after the new rebased baseline size.
        assert!(sm.should_update(mem.len() + UPDATE_INTERVAL));

        // Explicit rebase API call
        sm.rebase(mem.len());
        assert!(!sm.should_update(mem.len()));
        assert!(sm.should_update(mem.len() + UPDATE_INTERVAL));
    }

    #[tokio::test]
    async fn test_messages_since_update() {
        let dir = tempfile::tempdir().unwrap();
        let sm = SessionMemory::load_in(dir.path(), "unit-since");
        sm.update("# Memory\nA real summary with plenty of content.".to_string())
            .await;
        // Baseline resets to 0 on load → freshness unknown, not "0 old".
        assert_eq!(sm.messages_since_update(30), None);
        sm.set_message_count(20);
        assert_eq!(sm.messages_since_update(30), Some(10));
        // History shrank below the baseline → re-anchors to current count (0 since update).
        assert_eq!(sm.messages_since_update(5), Some(0));
    }

    #[tokio::test]
    async fn test_is_available() {
        let dir = tempfile::tempdir().unwrap();
        let sm = SessionMemory::load_in(dir.path(), "unit-available");
        sm.update("# Memory\nThis is a real summary with enough content.".to_string())
            .await;
        assert!(sm.is_available());
        sm.update("".to_string()).await;
        assert!(!sm.is_available());
    }

    #[tokio::test]
    async fn test_set_message_count() {
        let dir = tempfile::tempdir().unwrap();
        let sm = SessionMemory::load_in(dir.path(), "unit-count");
        sm.update(
            "# Memory\nThis is a real summary with enough content to pass the threshold."
                .to_string(),
        )
        .await;
        sm.set_message_count(10);
        assert!(!sm.should_update(19));
        assert!(sm.should_update(20));
    }

    #[tokio::test]
    async fn test_truncation() {
        let dir = tempfile::tempdir().unwrap();
        let sm = SessionMemory::load_in(dir.path(), "unit-truncation");
        let long = "X".repeat(10_000);
        sm.update(long.clone()).await;
        assert!(sm.get().len() < long.len());
        assert!(sm.get().contains("[Summary truncated"));
    }

    #[tokio::test]
    async fn test_invalid_session_id_disables_persistence_without_fallback_path() {
        let dir = tempfile::tempdir().unwrap();
        let sm = SessionMemory::load_in(dir.path(), "../invalid-session");

        assert!(sm.file_path().as_os_str().is_empty());
        sm.update("summary that remains in memory only".to_string())
            .await;
        assert_eq!(sm.get(), "summary that remains in memory only");
    }

    /// Regression: the old fire-and-forget `handle.spawn` could drop the
    /// summary on shutdown and ran blocking `std::fs` I/O on a tokio worker.
    /// `update` must await a `spawn_blocking` write so the file is durable
    /// before it returns.
    #[tokio::test]
    async fn test_update_persists_summary_to_disk() {
        let dir = crate::test_support::CanonTestDir::new();
        let sm = SessionMemory::load_in(dir.path(), "unit-persist");
        let summary = "# Session Memory\n- persisted before returning".to_string();
        sm.update(summary.clone()).await;
        assert_eq!(std::fs::read_to_string(sm.file_path()).unwrap(), summary);
    }

    /// Regression (#669): `load` used to derive `<state root>/sessions` from the
    /// eager `brand::home()`, which fabricated `./.kervan` and then created it.
    #[test]
    fn load_with_no_state_root_holds_the_empty_sentinel() {
        let _env = crate::brand_home::test_env::HomeEnv::new(None, None);
        let sm = SessionMemory::load("probe-session");
        assert!(sm.file_path().as_os_str().is_empty());
        assert_eq!(sm.get(), "");
    }

    /// Regression (issue #409 defect 3): the background summariser had no
    /// in-flight guard, so every tool-loop iteration in the update window
    /// spawned another billed summary call, and out-of-order completion could
    /// rewind `last_update_count`.
    #[test]
    fn test_in_flight_gate_admits_a_single_update() {
        let dir = tempfile::tempdir().unwrap();
        let sm = SessionMemory::load_in(dir.path(), "unit-gate");
        assert!(sm.try_begin_update(), "first claim must succeed");
        assert!(
            !sm.try_begin_update(),
            "second claim while an update is in flight must fail"
        );
        sm.end_update();
        assert!(sm.try_begin_update(), "claim after release must succeed");
    }
}
