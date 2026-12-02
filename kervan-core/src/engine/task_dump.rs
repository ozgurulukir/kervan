//! On-demand bounded task dump (`SIGUSR1` / `SIGQUIT`) for wedged daemons (#806).

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Instant;

use serde::Serialize;

use super::process_stats::{sample_process_stats, ProcessStats};
use super::session_snapshot::session_kind;
use super::shared_session::SessionRegistry;
use super::turn_progress::StallIncident;
use crate::fs_atomic::write_atomic_private;
use crate::mesh::wire_scrubber::WireScrubber;

static SCRUBBER: LazyLock<WireScrubber> = LazyLock::new(WireScrubber::default);

/// Path of the single overwritten task-dump artifact under the brand state root.
pub fn task_dump_path() -> PathBuf {
    crate::brand::state_path("diag/task-dump.json")
}

#[derive(Debug, Serialize)]
struct TaskDumpSession {
    session_id: String,
    kind: String,
    model: String,
    attached_clients: usize,
    turn_busy: bool,
    turn_started_at: Option<String>,
    last_progress_at: Option<String>,
    turn_stalled: bool,
    recent_tools: Vec<String>,
}

#[derive(Debug, Serialize)]
struct TaskDumpPayload {
    captured_at: String,
    pid: u32,
    version: &'static str,
    uptime_s: u64,
    process: ProcessStats,
    stalled_sessions: usize,
    recent_stalls: Vec<StallIncident>,
    sessions: Vec<TaskDumpSession>,
}

/// Sample active tasks without ever awaiting an `engine_read()` lock (#806):
/// if a turn is wedged holding `engine_write()`, `try_engine_read()` returns
/// `None` so `SIGUSR1` / `SIGQUIT` still writes the dump promptly.
pub async fn write_task_dump_to(
    path: &Path,
    registry: &SessionRegistry,
    started_at: Instant,
) -> Result<PathBuf, String> {
    if path.as_os_str().is_empty() {
        return Err("Task dump path is empty (no state root)".to_string());
    }
    let live = registry.live_sessions().await;
    let threshold = registry.stall_threshold_secs();
    let mut stalled_sessions = 0usize;
    let mut sessions = Vec::with_capacity(live.len());
    for (id, session) in live {
        let model = session
            .try_engine_read()
            .map(|e| e.get_model().to_string())
            .unwrap_or_default();
        let clients = session.client_count().await;
        let busy = session.has_active_submitter().await;
        let view = session.peek_progress_for_busy(busy, threshold).await;
        if view.turn_stalled {
            stalled_sessions += 1;
        }
        sessions.push(TaskDumpSession {
            session_id: SCRUBBER.scrub_text(&id),
            kind: session_kind(&id).to_string(),
            model: SCRUBBER.scrub_text(&model),
            attached_clients: clients,
            turn_busy: busy,
            turn_started_at: view.turn_started_at,
            last_progress_at: view.last_progress_at,
            turn_stalled: view.turn_stalled,
            recent_tools: view
                .recent_tools
                .into_iter()
                .map(|t| SCRUBBER.scrub_text(&t))
                .collect(),
        });
    }

    let payload = TaskDumpPayload {
        captured_at: chrono::Utc::now().to_rfc3339(),
        pid: std::process::id(),
        version: env!("CARGO_PKG_VERSION"),
        uptime_s: started_at.elapsed().as_secs(),
        process: sample_process_stats(),
        stalled_sessions,
        recent_stalls: registry.recent_stalls(),
        sessions,
    };
    let json = serde_json::to_string_pretty(&payload)
        .map_err(|e| format!("Failed to serialize task dump: {e}"))?;
    let target = path.to_path_buf();
    let write_target = target.clone();
    tokio::task::spawn_blocking(move || write_atomic_private(&write_target, json.as_bytes()))
        .await
        .map_err(|e| format!("Task dump write join failed: {e}"))?
        .map_err(|e| format!("Failed to write task dump: {e}"))?;
    Ok(target)
}

pub async fn write_task_dump(
    registry: &SessionRegistry,
    started_at: Instant,
) -> Result<PathBuf, String> {
    write_task_dump_to(&task_dump_path(), registry, started_at).await
}

/// Listen for `SIGUSR1` and `SIGQUIT` on Unix and write a bounded task dump.
pub fn spawn_signal_task(registry: Arc<SessionRegistry>, started_at: Instant) {
    #[cfg(unix)]
    tokio::spawn(async move {
        use tokio::signal::unix::{signal, SignalKind};
        let Ok(mut sigusr1) = signal(SignalKind::user_defined1()) else {
            return;
        };
        let mut sigquit = signal(SignalKind::quit()).ok();
        loop {
            tokio::select! {
                _ = sigusr1.recv() => {},
                _ = async {
                    match sigquit.as_mut() {
                        Some(s) => { let _ = s.recv().await; }
                        None => std::future::pending::<()>().await,
                    }
                } => {},
            }
            match write_task_dump(&registry, started_at).await {
                Ok(p) => {
                    crate::log_lifecycle!(warn, path = %p.display(), "Wrote on-demand task dump")
                }
                Err(e) => crate::log_lifecycle!(warn, error = %e, "Failed to write task dump"),
            }
        }
    });
    #[cfg(not(unix))]
    let _ = (registry, started_at);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brand_home::test_env::HomeEnv;

    #[tokio::test]
    async fn task_dump_writes_within_state_root_overwrites_and_scrubs_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let _env = HomeEnv::new(None, Some(dir.path()));
        let expected = dir.path().join("diag").join("task-dump.json");
        assert_eq!(task_dump_path(), expected);

        let reg = SessionRegistry::with_persistence_dir(dir.path().join("sessions"));
        reg.record_stall_for_test("sess-sk-abcdefghij0123456789ABCDEF", 42, "m-secret");

        let p1 = write_task_dump(&reg, Instant::now()).await.unwrap();
        assert!(p1.starts_with(dir.path()));
        let first = std::fs::read_to_string(&p1).unwrap();
        assert!(!first.contains("sk-abcdefghij0123456789ABCDEF"));
        assert!(first.contains("[REDACTED_SECRET]"));
        assert!(!first.contains("\"cwd\""));

        // Second invocation overwrites in place instead of growing unbounded files.
        let p2 = write_task_dump(&reg, Instant::now()).await.unwrap();
        assert_eq!(p1, p2);
        let entries: Vec<_> = std::fs::read_dir(dir.path().join("diag"))
            .unwrap()
            .filter_map(Result::ok)
            .collect();
        assert_eq!(entries.len(), 1);
    }

    #[tokio::test]
    async fn task_dump_refuses_empty_sentinel() {
        let reg = SessionRegistry::with_persistence_dir(PathBuf::new());
        let err = write_task_dump_to(Path::new(""), &reg, Instant::now())
            .await
            .unwrap_err();
        assert!(err.contains("empty"));
    }

    #[tokio::test]
    async fn task_dump_completes_even_when_engine_write_lock_is_held() {
        let dir = tempfile::tempdir().unwrap();
        let _env = HomeEnv::new(None, Some(dir.path()));
        let reg = SessionRegistry::with_persistence_dir(dir.path().join("sessions"));
        let (sess, _) = reg
            .get_or_create("wedged", || {
                crate::engine::shared_session::tests::make_engine(
                    dir.path().to_path_buf(),
                    "wedged",
                )
            })
            .await;
        let _held_write = sess.engine_write().await;
        let dumped = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            write_task_dump(&reg, Instant::now()),
        )
        .await
        .expect("task dump must not hang while engine_write is held")
        .unwrap();
        assert!(dumped.exists());
    }
}
