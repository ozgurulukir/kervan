//! Short-TTL, batched cache of `detect_git_remote` per canonical workspace
//! path (#885). The `git` spawns run on one blocking thread, off the async
//! shared-client loop; a fresh cache hit costs no subprocess.

use crate::utils::fs::CACHE_TTL; // lib module: `crate::`, never `kervan_core::`
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type Detector = dyn Fn(&str) -> Option<String> + Send + Sync;
type Clock = dyn Fn() -> Instant + Send + Sync;

/// One cached probe: the origin (`None` = no/unreadable remote) and its stamp.
type Cached = (Option<String>, Instant);
/// The cache map, keyed by canonical workspace path.
type Remotes = HashMap<String, Cached>;

/// Short-TTL cache of a workspace's `origin` remote, keyed by canonical path.
///
/// One instance lives on the daemon's `SharedState`, so every IPC client shares
/// it. A path absent from a returned map means "not resolved" — the caller
/// treats that as a mismatch and fails closed rather than opening trust.
#[derive(Clone)]
pub struct GitRemoteCache {
    inner: Arc<Mutex<Remotes>>,
    ttl: Duration,
    clock: Arc<Clock>,
    detect: Arc<Detector>,
}

impl GitRemoteCache {
    /// Production: real clock, [`CACHE_TTL`], and the caller's detector
    /// (`detect_git_remote`), so `utils` does not depend on the trust module.
    pub fn new(detect: impl Fn(&str) -> Option<String> + Send + Sync + 'static) -> Self {
        Self::with_parts(CACHE_TTL, Instant::now, detect)
    }

    /// Test/injection seam: a fake clock and detector keep it hermetic. Private:
    /// only `new` (production) and this module's tests call it; the bin crate
    /// injects a resolved map at the label instead.
    fn with_parts(
        ttl: Duration,
        clock: impl Fn() -> Instant + Send + Sync + 'static,
        detect: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(HashMap::new())),
            ttl,
            clock: Arc::new(clock),
            detect: Arc::new(detect),
        }
    }

    /// Resolve the current origin for `paths`, reusing fresh entries and running
    /// the detector for the rest on ONE blocking thread. Async because the caller
    /// is the shared-client loop. A path absent from the returned map means "not
    /// resolved" — the label treats that as a mismatch and fails closed to `none`.
    pub async fn current_remotes(&self, paths: Vec<String>) -> HashMap<String, Option<String>> {
        let now = (self.clock)();
        let mut out: HashMap<String, Option<String>> = HashMap::new();
        let mut misses: Vec<String> = Vec::new();
        {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            for p in paths {
                if out.contains_key(&p) {
                    continue;
                }
                match guard.get(&p) {
                    Some((value, stamped))
                        if now.saturating_duration_since(*stamped) < self.ttl =>
                    {
                        out.insert(p, value.clone());
                    }
                    _ => misses.push(p),
                }
            }
        }
        if !misses.is_empty() {
            let detect = Arc::clone(&self.detect);
            // Counted before the move: the batch is handed to the blocking
            // thread, so the join-error log below cannot borrow it back.
            let miss_count = misses.len();
            // The only subprocess path, and it is off the async worker.
            let resolved = tokio::task::spawn_blocking(move || {
                misses
                    .into_iter()
                    .map(|p| {
                        let value = detect(&p);
                        (p, value)
                    })
                    .collect::<Vec<_>>()
            })
            .await;
            // A join error (detector panic, runtime shutdown) means "not
            // resolved": those paths stay absent and the label fails closed to
            // `none`, never opens trust by accident. The direction is
            // deliberate; the silence is not — a daemon host with broken `git`
            // would paint every recorded-remote row red with no daemon-side
            // trace saying why.
            let resolved = match resolved {
                Ok(resolved) => resolved,
                Err(e) => {
                    tracing::warn!(
                        "git remote probe task failed; {} paths unresolved (labels fail closed): {e}",
                        miss_count
                    );
                    Vec::new()
                }
            };
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            for (p, value) in resolved {
                guard.insert(p.clone(), (value.clone(), now));
                out.insert(p, value);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A clock the test can advance without sleeping.
    fn fake_clock() -> (
        Arc<Mutex<Instant>>,
        impl Fn() -> Instant + Send + Sync + 'static,
    ) {
        let cell = Arc::new(Mutex::new(Instant::now()));
        let reader = Arc::clone(&cell);
        (cell, move || *reader.lock().unwrap())
    }

    /// A detector that returns a fixed value and counts how many times it ran.
    #[allow(clippy::type_complexity)]
    fn counting_detector(
        value: Option<&'static str>,
    ) -> (
        Arc<AtomicUsize>,
        impl Fn(&str) -> Option<String> + Send + Sync + 'static,
    ) {
        let count = Arc::new(AtomicUsize::new(0));
        let tally = Arc::clone(&count);
        let fixed = value.map(str::to_string);
        (count, move |_p| {
            tally.fetch_add(1, Ordering::SeqCst);
            fixed.clone()
        })
    }

    #[tokio::test]
    async fn an_empty_batch_never_calls_the_detector() {
        let (count, detect) = counting_detector(Some("git@host:a"));
        let (_cell, clock) = fake_clock();
        let cache = GitRemoteCache::with_parts(CACHE_TTL, clock, detect);

        let out = cache.current_remotes(Vec::new()).await;

        assert!(out.is_empty());
        assert_eq!(count.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_second_call_within_the_ttl_is_a_cache_hit() {
        let (count, detect) = counting_detector(Some("git@host:a"));
        let (_cell, clock) = fake_clock();
        let cache = GitRemoteCache::with_parts(CACHE_TTL, clock, detect);
        let paths = vec!["/ws".to_string()];

        let first = cache.current_remotes(paths.clone()).await;
        let second = cache.current_remotes(paths.clone()).await;

        assert_eq!(first, second);
        assert_eq!(
            first.get("/ws").and_then(|v| v.as_deref()),
            Some("git@host:a")
        );
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn after_the_ttl_expires_it_re_probes() {
        let (count, detect) = counting_detector(Some("git@host:a"));
        let (cell, clock) = fake_clock();
        let cache = GitRemoteCache::with_parts(CACHE_TTL, clock, detect);
        let paths = vec!["/ws".to_string()];

        cache.current_remotes(paths.clone()).await;
        *cell.lock().unwrap() += CACHE_TTL + Duration::from_millis(1);
        cache.current_remotes(paths.clone()).await;

        assert_eq!(count.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_none_answer_is_cached_like_any_other_value() {
        let (count, detect) = counting_detector(None);
        let (_cell, clock) = fake_clock();
        let cache = GitRemoteCache::with_parts(CACHE_TTL, clock, detect);
        let paths = vec!["/ws".to_string()];

        let first = cache.current_remotes(paths.clone()).await;
        let second = cache.current_remotes(paths.clone()).await;

        assert_eq!(first.get("/ws"), Some(&None));
        assert_eq!(first, second);
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn the_map_carries_every_requested_key() {
        let (_count, detect) = counting_detector(Some("git@host:a"));
        let (_cell, clock) = fake_clock();
        let cache = GitRemoteCache::with_parts(CACHE_TTL, clock, detect);
        let paths = vec!["/a".to_string(), "/b".to_string(), "/c".to_string()];

        let out = cache.current_remotes(paths.clone()).await;

        assert_eq!(out.len(), paths.len());
        for p in &paths {
            assert!(out.contains_key(p), "missing key {p}");
        }
    }

    /// A probe task that dies (detector panic, runtime shutdown) is a join
    /// error: the paths stay absent from the map — the label reads that as
    /// "no remote" and fails closed — and nothing is cached, so the next call
    /// probes again instead of treating the outage as an answer.
    #[tokio::test]
    async fn a_dying_probe_task_leaves_paths_uncached_and_absent() {
        #[allow(clippy::type_complexity)]
        let panicking = |p: &str| -> Option<String> {
            let _ = p;
            panic!("detector task died");
        };
        let (_cell, clock) = fake_clock();
        let cache = GitRemoteCache::with_parts(CACHE_TTL, clock, panicking);
        let paths = vec!["/ws".to_string()];

        let first = cache.current_remotes(paths.clone()).await;
        assert!(!first.contains_key("/ws"));

        // Nothing was cached as a hit, so the retry probes again — and fails
        // closed the same way rather than replaying a stale answer.
        let second = cache.current_remotes(paths).await;
        assert!(!second.contains_key("/ws"));
    }
}
