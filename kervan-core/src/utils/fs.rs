//! Filesystem predicates the daemon asks repeatedly (#788).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tracing::warn;

/// How long a batch may spend `stat`-ing before it stops asking about the rest.
pub const STAT_BUDGET: Duration = Duration::from_millis(250);

/// How much longer the caller waits than the batch's own budget.
///
/// Answers are published entry by entry (see [`cwd_exists_many`]), so this only
/// decides whether a batch that is *about* to finish is waited for. It is not what
/// makes a partial answer possible.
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
/// Two properties matter, and both are load-bearing for `projectsList`, which is
/// awaited inline in the shared-client message loop:
///
/// - **one** blocking thread, whatever the registry holds and however the mount
///   behaves (see [`BATCH_IN_FLIGHT`]);
/// - answers are published **entry by entry**, so a batch pinned on one `stat`
///   still hands back everything it answered before that entry. A `None` therefore
///   means exactly "this one was not asked" — the entry after the stuck one, or
///   every entry when another batch is already outstanding.
///
/// `None` is a statement about the daemon, never about the path. The wire contract
/// for it is `exists: Option<bool>` (`ts-ipc/protocol/projects.ts`): the daemon
/// omits the field and a surface must treat that as "openable, I was not told
/// otherwise", never as a negative.
pub async fn cwd_exists_many(paths: Vec<String>, budget: Duration) -> Vec<Option<bool>> {
    if paths.is_empty() {
        return Vec::new();
    }
    let count = paths.len();
    let unknown = || vec![None; count];
    if BATCH_IN_FLIGHT.swap(true, Ordering::Acquire) {
        return unknown();
    }
    let answers = Arc::new(Mutex::new(vec![None; count]));
    let sink = Arc::clone(&answers);
    let batch = tokio::task::spawn_blocking(move || {
        let start = Instant::now();
        for (index, path) in paths.iter().enumerate() {
            if start.elapsed() >= budget {
                break;
            }
            let openable = std::fs::metadata(path).map(|m| m.is_dir()).unwrap_or(false);
            // Poisoning is not an invariant here: a panicked writer leaves behind
            // exactly the answers it had already published, which is what the
            // caller wants to read anyway.
            let mut slot = sink.lock().unwrap_or_else(|e| e.into_inner());
            slot[index] = Some(openable);
        }
        BATCH_IN_FLIGHT.store(false, Ordering::Release);
    });
    match tokio::time::timeout(budget.saturating_add(GRACE), batch).await {
        Ok(Ok(())) => {}
        // Defensive: release builds abort on panic, so a `JoinError` here is a task
        // cancelled by a shutting-down runtime. Clear the flag ourselves, or `exists`
        // would be withheld for the life of the process.
        Ok(Err(err)) => {
            warn!("projectsList: stat batch ended without an answer: {err}");
            BATCH_IN_FLIGHT.store(false, Ordering::Release);
        }
        // The batch is pinned on a `stat` that has not returned; it clears the flag
        // if it ever does. Whatever it already answered is in the slot below.
        Err(_) => {}
    }
    // Bound before returning: a temporary in tail position outlives `answers`.
    let published = answers.lock().unwrap_or_else(|e| e.into_inner()).clone();
    published
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Holds [`BATCH_IN_FLIGHT`] for a scope and puts back the value it found on
    /// drop — the same discipline `brand_home::test_env` applies to env vars, since
    /// this is process-wide state a panicking test must not leave flipped.
    struct FlagGuard(bool);

    impl FlagGuard {
        fn take() -> Self {
            Self(BATCH_IN_FLIGHT.swap(true, Ordering::AcqRel))
        }
    }

    impl Drop for FlagGuard {
        fn drop(&mut self) {
            BATCH_IN_FLIGHT.store(self.0, Ordering::Release);
        }
    }

    /// One test, not five: two of these phases touch the process-wide flag.
    #[tokio::test]
    async fn test_cwd_exists_many_answers_what_it_can_and_admits_what_it_cannot() {
        let temp = tempfile::tempdir().unwrap();
        let live = temp.path().to_string_lossy().into_owned();
        let gone = temp.path().join("removed").to_string_lossy().into_owned();
        let file = temp.path().join("not-a-dir");
        std::fs::write(&file, b"x").unwrap();

        // Nothing to ask: no answer, and — the part worth asserting — no batch, so an
        // empty registry cannot deny a concurrent caller its turn.
        assert!(cwd_exists_many(vec![], STAT_BUDGET).await.is_empty());
        assert!(
            !BATCH_IN_FLIGHT.load(Ordering::Acquire),
            "an empty batch must not take the flag"
        );

        // A generous budget here: this phase is about the answers, not the timer.
        let answers = cwd_exists_many(
            vec![live.clone(), gone, file.to_string_lossy().into_owned()],
            Duration::from_secs(30),
        )
        .await;
        assert_eq!(
            answers,
            vec![Some(true), Some(false), Some(false)],
            "a live directory, a path that never existed, and a regular file"
        );

        // A budget already spent answers nothing, and says so per entry rather than
        // guessing: this is the shape a pinned batch produces.
        let exhausted = cwd_exists_many(vec![live.clone()], Duration::ZERO).await;
        assert_eq!(
            exhausted,
            vec![None],
            "an unanswered entry is not a negative"
        );

        // A batch already outstanding means the mount is not answering: the second
        // caller is told "unknown" rather than being given a second pinned thread.
        {
            let _held = FlagGuard::take();
            assert_eq!(
                cwd_exists_many(vec![live], Duration::from_secs(30)).await,
                vec![None],
                "Unknown is not Gone"
            );
        }
        assert!(
            !BATCH_IN_FLIGHT.load(Ordering::Acquire),
            "the guard puts the flag back"
        );
    }
}
