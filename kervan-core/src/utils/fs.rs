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
///
/// Ownership is the blocking task's: it is set before the spawn and cleared by the
/// closure on its last line. Dropping the caller's future cannot strand it, because a
/// future only yields at an await point, the sole await in [`batch`] comes after the
/// closure owns the flag, and dropping a `JoinHandle` detaches rather than cancels.
/// The `timeout` arm that fires early leaves it set on purpose, since the thread is
/// still pinned — that is the documented outcome above, and it warns when it happens.
///
/// Two paths can still strand it, both of them faults rather than load: a panic
/// *between* the swap and the spawn, and a closure that panics *after* the caller has
/// timed out and stopped waiting (a `JoinError` only exists for someone still
/// awaiting it). Only an unwinding build reaches either — release builds are
/// `panic = "abort"` — and both need a restart, like the pinned case.
static BATCH_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

/// Does each path name a directory? `None` means "not asked".
///
/// Two properties matter, and both are load-bearing for `projectsList`, which is
/// awaited inline in the shared-client message loop:
///
/// - **one** blocking thread, whatever the registry holds and however the mount
///   behaves (see [`BATCH_IN_FLIGHT`]);
/// - answers are published **entry by entry**, so a batch pinned on one `stat`
///   still hands back everything it answered before that entry. `None` therefore
///   means "the daemon could not answer for this entry" — the one that stalled, the
///   ones after it that were never reached, or every entry when another batch is
///   already outstanding. It never means "this workspace is gone".
///
/// `None` is a statement about the daemon, never about the path. The wire contract
/// for it is `exists: Option<bool>` (`ts-ipc/protocol/projects.ts`): the daemon
/// omits the field and a surface must treat that as "openable, I was not told
/// otherwise", never as a negative.
///
/// `false` is any `stat` that came back without a directory: ENOENT, ENOTDIR, EACCES,
/// EIO — and, because it is collapsed here rather than matched by kind, a transient
/// EMFILE too. That is why the surfaces word it "cannot be opened from this host"
/// rather than "does not exist".
pub async fn cwd_exists_many(paths: Vec<String>, budget: Duration) -> Vec<Option<bool>> {
    batch(paths, budget, |path| {
        std::fs::metadata(path).map(|m| m.is_dir()).unwrap_or(false)
    })
    .await
}

/// The batch, with the `stat` injected so a test can make one entry stall without
/// needing a hung mount (production always passes [`std::fs::metadata`]).
async fn batch<F>(paths: Vec<String>, budget: Duration, stat: F) -> Vec<Option<bool>>
where
    F: Fn(&str) -> bool + Send + 'static,
{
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
            let openable = stat(path);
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
            warn!("projectsList: stat batch ended without finishing: {err}");
            BATCH_IN_FLIGHT.store(false, Ordering::Release);
        }
        // The batch is pinned on a `stat` that has not returned; it clears the flag
        // if it ever does. Whatever it already answered is in the slot below. This is
        // also the arm that turns `exists` off for the life of the daemon if the mount
        // never answers, so it must be visible — worded for the common case, a batch
        // that finishes late and recovers, without hiding the one that never does.
        Err(_) => {
            warn!(
                "projectsList: stat batch over budget; entries after the stall stay \
                 unreported until it returns, and until a restart if it never does"
            )
        }
    }
    // Bound before returning: a temporary in tail position outlives `answers`.
    let published = answers.lock().unwrap_or_else(|e| e.into_inner()).clone();
    published
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Holds [`BATCH_IN_FLIGHT`] for a scope and releases it on drop — the
    /// `brand_home::test_env` discipline for process-wide state, so a panicking
    /// test cannot leave `exists` disabled for the rest of the run.
    struct FlagGuard;

    impl FlagGuard {
        fn hold() -> Self {
            // Restoring "whatever was there" would re-store a stale `true` over a
            // batch that had since finished, so require a clean flag instead.
            assert!(
                !BATCH_IN_FLIGHT.swap(true, Ordering::AcqRel),
                "a batch was already in flight"
            );
            Self
        }
    }

    impl Drop for FlagGuard {
        fn drop(&mut self) {
            BATCH_IN_FLIGHT.store(false, Ordering::Release);
        }
    }

    /// One test, not six: almost every phase here takes the process-wide flag, and
    /// `#[tokio::test]` runs each test on its own runtime in parallel — two of these
    /// running at once would see each other as "the mount is not answering".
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
        // The zero-budget batch above returns before its closure is guaranteed to
        // have run, so wait for the flag the way the stall phase does — `hold()`
        // asserts it is clear, and a congested blocking pool is not a bug.
        for _ in 0..300 {
            if !BATCH_IN_FLIGHT.load(Ordering::Acquire) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        {
            let _held = FlagGuard::hold();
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

        // The headline promise, without a hung mount: an entry that stalls its `stat`
        // leaves `None` for itself and for everything after it, while the entries
        // before it still come back.
        let answers = batch(
            vec!["live".into(), "stall".into(), "after".into()],
            Duration::from_millis(50),
            |path| {
                if path == "stall" {
                    std::thread::sleep(Duration::from_millis(400));
                }
                true
            },
        )
        .await;
        assert_eq!(
            answers,
            vec![Some(true), None, None],
            "the answer before the stall survives; the stalled entry and the one \
             after it are 'could not answer', which is not a negative"
        );

        // The stalled thread is still pinned; it clears the flag when it returns.
        for _ in 0..300 {
            if !BATCH_IN_FLIGHT.load(Ordering::Acquire) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            !BATCH_IN_FLIGHT.load(Ordering::Acquire),
            "the stalled batch released the flag when it finished"
        );
    }
}
