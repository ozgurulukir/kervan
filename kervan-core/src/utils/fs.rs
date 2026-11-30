//! Filesystem predicates the daemon asks repeatedly (#788, #791).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::watch;
use tracing::warn;

/// How long a batch may spend `stat`-ing before it stops asking about the rest.
pub const STAT_BUDGET: Duration = Duration::from_millis(250);

/// How long a completed batch's answers are reused before the registry is
/// stat-ed again (#791). Long enough to cover a burst of tab restores, short
/// enough that a removed directory is noticed within half a second.
pub const CACHE_TTL: Duration = Duration::from_millis(500);

/// How much longer the caller waits than the batch's own budget.
///
/// Answers are published entry by entry (see [`CwdExistsCache::cwd_exists_many`]),
/// so this only decides whether a batch that is *about* to finish is waited for.
const GRACE: Duration = Duration::from_millis(100);

/// Short-TTL cache and single-flight coordinator for registry `stat` batches.
///
/// One instance lives on the daemon's `SharedState`, so every IPC client shares
/// both the cache and the in-flight batch. Three properties are load-bearing:
///
/// - **one** blocking thread, whatever the registry holds and however the mount
///   behaves: a caller arriving while a batch runs joins that batch's answers
///   instead of starting another (the old behaviour answered "unknown" to every
///   entry, which made a burst of tab restores render `exists: undefined`);
/// - answers are published **entry by entry**, so a batch pinned on one `stat`
///   still hands back everything it answered before that entry;
/// - only a **complete** answer is cached. A partial one from a stalled mount is
///   never frozen into the TTL as if it were truth.
///
/// A `stat` on a mount that stopped answering cannot be cancelled: `tokio::fs`
/// runs it on the blocking pool and dropping the future does not stop the thread.
/// So the single flight deliberately stays claimed until the worker returns. If
/// it never does, the stalled entry and every entry after it stay unreported for
/// the life of the daemon; entries before the stall keep being served from the
/// pinned batch's published answers, and once a caller has timed out the batch
/// later callers no longer wait for it. A retry would buy one more pinned thread
/// each time until tokio's pool filled and every other `spawn_blocking` user
/// queued behind the mount. A restart is the only honest recovery.
///
/// `None` means "the daemon could not answer for this entry" — the one that
/// stalled, the ones after it that were never reached, or every entry when a
/// batch for a different registry shape is outstanding. It never means "this
/// workspace is gone". The wire contract is `exists: Option<bool>`
/// (`ts-ipc/protocol/projects.ts`): absent means "openable, I was not told
/// otherwise". `false` is any `stat` that came back without a directory (ENOENT,
/// ENOTDIR, EACCES, EIO — and a transient EMFILE, collapsed here rather than
/// matched by kind).
#[derive(Clone)]
pub struct CwdExistsCache {
    inner: Arc<Mutex<Inner>>,
    /// Injected so a TTL test can advance time without sleeping.
    clock: Arc<dyn Fn() -> Instant + Send + Sync>,
}

impl Default for CwdExistsCache {
    fn default() -> Self {
        Self::new()
    }
}

/// One cached batch: the cwd vector it answered, the answers, and the stamp.
type CachedAnswer = (Vec<String>, Vec<Option<bool>>, Instant);

struct Inner {
    /// Last complete answer, keyed by the registry's cwd vector. At most one —
    /// the cache cannot grow with the number of calls.
    cached: Option<CachedAnswer>,
    /// The one outstanding batch, if any.
    flight: Option<Arc<Flight>>,
}

struct Flight {
    /// The registry shape this batch is answering. A caller with a different
    /// shape must not reuse these answers (a newly registered project must
    /// never be served the old shape), nor start a second blocking thread.
    paths: Vec<String>,
    /// Answers published by the worker as each `stat` returns.
    answers: Arc<Mutex<Vec<Option<bool>>>>,
    /// Flipped when the worker finishes or the owner gives up waiting, so
    /// joiners can wait without holding the state lock across an await. Once
    /// flipped, joiners read whatever the worker has published so far.
    done: watch::Sender<bool>,
}

impl Flight {
    fn new(paths: Vec<String>) -> Self {
        let count = paths.len();
        Self {
            paths,
            answers: Arc::new(Mutex::new(vec![None; count])),
            done: watch::Sender::new(false),
        }
    }
}

impl CwdExistsCache {
    pub fn new() -> Self {
        Self::with_clock(Instant::now)
    }

    fn with_clock(clock: impl Fn() -> Instant + Send + Sync + 'static) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                cached: None,
                flight: None,
            })),
            clock: Arc::new(clock),
        }
    }

    /// Does each path name a directory? `None` means "not asked".
    pub async fn cwd_exists_many(&self, paths: Vec<String>, budget: Duration) -> Vec<Option<bool>> {
        self.run_with(paths, budget, |path| {
            std::fs::metadata(path).map(|m| m.is_dir()).unwrap_or(false)
        })
        .await
    }

    /// The batch with the `stat` injected so a test can stall one entry without
    /// needing a hung mount (production always passes [`std::fs::metadata`]).
    async fn run_with<F>(&self, paths: Vec<String>, budget: Duration, stat: F) -> Vec<Option<bool>>
    where
        F: Fn(&str) -> bool + Send + Sync + 'static,
    {
        if paths.is_empty() {
            return Vec::new();
        }
        let now = (self.clock)();
        {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(answers) = fresh_answers(&inner.cached, &paths, now) {
                return answers;
            }
        }

        let (flight, is_owner) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            // A worker may have finished between the check above and this lock;
            // re-read the clock so its just-published answer counts as fresh.
            if let Some(answers) = fresh_answers(&inner.cached, &paths, (self.clock)()) {
                return answers;
            }
            match inner.flight.clone() {
                Some(flight) => (flight, false),
                None => {
                    let flight = Arc::new(Flight::new(paths.clone()));
                    inner.flight = Some(Arc::clone(&flight));
                    (flight, true)
                }
            }
        };

        if is_owner {
            return self.run_flight(flight, budget, stat).await;
        }
        if flight.paths != paths {
            // A different shape cannot be answered by this batch, and a second
            // blocking thread must not be bought for it. Serve our own last
            // snapshot if there is one, otherwise admit we did not ask.
            return self.last_snapshot_or_unknown(&paths);
        }
        if !wait_for(&flight, budget).await {
            warn!("projectsList: joined stat batch over budget; entries after the stall stay unreported");
        }
        read_answers(&flight)
    }

    async fn run_flight<F>(
        &self,
        flight: Arc<Flight>,
        budget: Duration,
        stat: F,
    ) -> Vec<Option<bool>>
    where
        F: Fn(&str) -> bool + Send + Sync + 'static,
    {
        let answers = Arc::clone(&flight.answers);
        let inner = Arc::clone(&self.inner);
        let clock = Arc::clone(&self.clock);
        let done = flight.done.clone();
        let paths = flight.paths.clone();
        let handle = tokio::task::spawn_blocking(move || {
            let start = Instant::now();
            for (index, path) in paths.iter().enumerate() {
                if start.elapsed() >= budget {
                    break;
                }
                let openable = stat(path);
                // Poisoning is not an invariant here: a panicked writer leaves
                // the answers it had already published, which is what a caller
                // wants to read anyway.
                answers.lock().unwrap_or_else(|e| e.into_inner())[index] = Some(openable);
            }
            let published = answers.lock().unwrap_or_else(|e| e.into_inner()).clone();
            {
                let mut guard = inner.lock().unwrap_or_else(|e| e.into_inner());
                // A stalled batch is not truth: never freeze a partial answer.
                if published.iter().all(|answer| answer.is_some()) {
                    guard.cached = Some((paths, published, (clock)()));
                }
                guard.flight = None;
            }
            done.send_replace(true);
        });

        match tokio::time::timeout(budget.saturating_add(GRACE), handle).await {
            Ok(Ok(())) => {}
            // Defensive: release builds abort on panic, so a `JoinError` here is
            // a task cancelled by a shutting-down runtime. Clear the flight, or
            // `exists` would be withheld for the life of the process.
            Ok(Err(err)) => {
                warn!("projectsList: stat batch ended without finishing: {err}");
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if guard
                    .flight
                    .as_ref()
                    .is_some_and(|f| Arc::ptr_eq(f, &flight))
                {
                    guard.flight = None;
                }
                flight.done.send_replace(true);
            }
            // The batch is pinned on a `stat` that has not returned; it clears
            // the flight if it ever does. This is the arm that turns `exists`
            // off for the life of the daemon if the mount never answers, so it
            // must be visible — worded for the common case of a late finish.
            Err(_) => {
                // Release the joiners now: a worker pinned on a `stat` may not
                // return for the life of the daemon, and each later caller would
                // otherwise wait out another full budget for answers that are
                // already published. They read the partial answers instead.
                flight.done.send_replace(true);
                warn!(
                    "projectsList: stat batch over budget; entries after the stall stay \
                     unreported until it returns, and until a restart if it never does"
                );
            }
        }
        read_answers(&flight)
    }

    fn last_snapshot_or_unknown(&self, paths: &[String]) -> Vec<Option<bool>> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        match &inner.cached {
            Some((key, answers, _)) if key == paths => answers.clone(),
            _ => vec![None; paths.len()],
        }
    }
}

fn fresh_answers(
    cached: &Option<CachedAnswer>,
    paths: &[String],
    now: Instant,
) -> Option<Vec<Option<bool>>> {
    match cached {
        Some((key, answers, created))
            if key == paths
                && matches!(now.checked_duration_since(*created), Some(age) if age < CACHE_TTL) =>
        {
            Some(answers.clone())
        }
        _ => None,
    }
}

async fn wait_for(flight: &Flight, budget: Duration) -> bool {
    // Subscribe *before* reading: a check-then-subscribe can miss a `done` sent
    // in between, leaving the joiner waiting a full budget for a batch that
    // already finished. `borrow_and_update` marks the current value seen, so a
    // `changed()` below only waits for a genuinely later completion.
    let mut receiver = flight.done.subscribe();
    if *receiver.borrow_and_update() {
        return true;
    }
    tokio::time::timeout(budget.saturating_add(GRACE), receiver.changed())
        .await
        .is_ok()
}

fn read_answers(flight: &Flight) -> Vec<Option<bool>> {
    flight
        .answers
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

#[cfg(test)]
mod tests;
