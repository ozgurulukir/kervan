//! Filesystem predicates the daemon asks repeatedly (#788).

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How long a batch may spend `stat`-ing before it stops asking about the rest.
pub const STAT_BUDGET: Duration = Duration::from_millis(250);

/// How much longer the caller waits than the batch's own deadline.
///
/// Without it the caller times out first — its timer starts before the blocking
/// task does — and throws away the entries the batch already answered.
const GRACE: Duration = Duration::from_millis(100);

/// Set while a batch is running on the blocking pool.
///
/// A `stat` on a mount that has stopped answering cannot be cancelled: `tokio::fs`
/// runs it on the blocking pool and dropping the future does not stop the thread.
/// So this flag is what keeps a dead mount from costing one pool thread per refresh
/// — without it, the sidebar's per-tab `projectsList` would add an uncancellable
/// thread each time until tokio's 512-slot pool filled and every `spawn_blocking`
/// user in the daemon (transcripts, memory, catalog) queued behind the mount.
///
/// If that `stat` never returns, the flag stays set for the life of the daemon and
/// every later list answers "not asked" — deliberately. A cooldown that retried
/// would buy one more pinned thread per attempt, which is the shape this exists to
/// avoid; a restart is the only honest recovery.
static BATCH_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

/// Does each path name a directory? `None` means "not asked".
///
/// `None` is a statement about the daemon, never about the path: an earlier batch
/// has not come back (see [`BATCH_IN_FLIGHT`]), the budget ran out before this
/// entry was reached, or the batch died. Callers must not read it as "gone" — the
/// wire contract for it is `exists: Option<bool>` (`ts-ipc/protocol/projects.ts`),
/// and an absent field there means "openable, I was not told otherwise".
///
/// The batch runs on **one** blocking thread whichever way the registry is walked,
/// which is the whole point: `stat` is the one filesystem call here that a hung
/// mount can pin forever.
pub async fn cwd_exists_many(paths: Vec<String>, budget: Duration) -> Vec<Option<bool>> {
    if paths.is_empty() {
        return Vec::new();
    }
    let count = paths.len();
    let unknown = || vec![None; count];
    if BATCH_IN_FLIGHT.swap(true, Ordering::Acquire) {
        return unknown();
    }
    let batch = tokio::task::spawn_blocking(move || {
        let deadline = Instant::now() + budget;
        let answers: Vec<Option<bool>> = paths
            .iter()
            .map(|path| {
                if Instant::now() >= deadline {
                    return None;
                }
                Some(std::fs::metadata(path).map(|m| m.is_dir()).unwrap_or(false))
            })
            .collect();
        BATCH_IN_FLIGHT.store(false, Ordering::Release);
        answers
    });
    match tokio::time::timeout(budget + GRACE, batch).await {
        Ok(Ok(answers)) => answers,
        // The batch outlived its budget: its thread is pinned on a `stat` that has
        // not returned, and clears the flag itself if it ever does.
        Err(_) => unknown(),
        // Defensive: release builds are `panic = "abort"`, so a `JoinError` here is
        // a task cancelled by a shutting-down runtime. Clear the flag anyway — a
        // flag left set would silently disable `exists` for the whole process.
        Ok(Err(err)) => {
            eprintln!("projectsList: stat batch ended without an answer: {err}");
            BATCH_IN_FLIGHT.store(false, Ordering::Release);
            unknown()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Holds [`BATCH_IN_FLIGHT`] for a scope and puts it back on drop — the same
    /// discipline `brand_home::test_env` applies to env vars, since this flag is
    /// process-wide state that a panicking test must not leave flipped.
    struct FlagGuard(bool);

    impl Drop for FlagGuard {
        fn drop(&mut self) {
            BATCH_IN_FLIGHT.store(self.0, Ordering::Release);
        }
    }

    /// One test, not four: two of these phases touch the process-wide flag.
    #[tokio::test]
    async fn test_cwd_exists_many_answers_what_it_can_and_admits_what_it_cannot() {
        let temp = tempfile::tempdir().unwrap();
        let live = temp.path().to_string_lossy().to_string();
        let gone = temp.path().join("removed").to_string_lossy().to_string();
        let file = temp.path().join("not-a-dir");
        std::fs::write(&file, b"x").unwrap();

        // Nothing to ask: no answer, and — the part worth asserting — no batch, so
        // an empty registry cannot deny a concurrent caller its turn.
        assert!(cwd_exists_many(vec![], STAT_BUDGET).await.is_empty());
        assert!(
            !BATCH_IN_FLIGHT.load(Ordering::Acquire),
            "an empty batch must not take the flag"
        );

        // A generous budget here: this phase is about the answers, not the timer.
        let answers = cwd_exists_many(
            vec![
                live.clone(),
                gone.clone(),
                file.to_string_lossy().into_owned(),
            ],
            Duration::from_secs(30),
        )
        .await;
        assert_eq!(
            answers,
            vec![Some(true), Some(false), Some(false)],
            "a live directory, a path that never existed, and a regular file"
        );

        // A batch already outstanding means the mount is not answering: the second
        // caller is told "unknown" rather than being given a second pinned thread.
        let _guard = FlagGuard(false);
        BATCH_IN_FLIGHT.store(true, Ordering::Release);
        assert_eq!(
            cwd_exists_many(vec![live], Duration::from_secs(30)).await,
            vec![None],
            "Unknown is not Gone"
        );
    }
}
