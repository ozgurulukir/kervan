//! Filesystem predicates the daemon asks repeatedly (#788).

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How long one batch of `stat`s may run before the caller gets an "unknown".
///
/// A `stat` on a mount that has stopped answering cannot be cancelled: `tokio::fs`
/// runs it on the blocking pool and dropping the future does not stop the thread.
/// So the budget bounds the *answer*, never the thread — which is why the batch is
/// also exclusive (see [`BATCH_IN_FLIGHT`]) and reports per-entry, so a caller can
/// still say something useful about the paths it did reach.
const STAT_BUDGET: Duration = Duration::from_millis(250);

/// Set while a batch is running on the blocking pool.
///
/// Lettable: at most **one** blocked thread may exist daemon-wide, whatever the
/// mount does. Without this, every `projectsList` (the web sidebar asks once per
/// tab init) would spawn one more uncancellable `stat` on a dead mount until the
/// 512-slot blocking pool was full, and then every `spawn_blocking` user in the
/// daemon — transcripts, memory, the catalog — would queue behind it forever.
static BATCH_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

/// Does each path name a directory? `None` means "not asked".
///
/// `None` is not a failure of the path, it is a statement about the daemon: either
/// an earlier batch has not come back (the mount is not answering, and a second
/// batch would only cost a second thread) or the budget ran out before this entry
/// was reached. Callers must not read `None` as "gone": the wire shape of this
/// answer is `exists: Option<bool>`, and an absent field already means "openable,
/// I was not told otherwise".
pub async fn cwd_exists_many(paths: Vec<String>) -> Vec<Option<bool>> {
    let count = paths.len();
    let unknown = || vec![None; count];
    if BATCH_IN_FLIGHT.swap(true, Ordering::AcqRel) {
        return unknown();
    }
    let batch = tokio::task::spawn_blocking(move || {
        let deadline = Instant::now() + STAT_BUDGET;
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
    match tokio::time::timeout(STAT_BUDGET, batch).await {
        Ok(Ok(answers)) => answers,
        // The batch outlived the budget: its thread is pinned on a `stat` that will
        // not return, and it clears the flag itself when it finally does.
        Err(_) => unknown(),
        // The blocking task died (panic or shutdown) before clearing the flag.
        Ok(Err(_)) => {
            BATCH_IN_FLIGHT.store(false, Ordering::Release);
            unknown()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One test, not five: two of the cases share the process-wide [`BATCH_IN_FLIGHT`]
    /// flag, and a second test running in parallel would see the poisoned budget.
    #[tokio::test]
    async fn test_cwd_exists_many_answers_what_it_can_and_admits_what_it_cannot() {
        let temp = tempfile::tempdir().unwrap();
        let live = temp.path().to_string_lossy().to_string();
        let gone = temp.path().join("removed").to_string_lossy().to_string();
        let file = temp.path().join("not-a-dir");
        std::fs::write(&file, b"x").unwrap();

        // Nothing to ask: no answer, and no batch started.
        assert!(cwd_exists_many(vec![]).await.is_empty());

        let answers = cwd_exists_many(vec![
            live.clone(),
            gone.clone(),
            file.to_string_lossy().into(),
        ])
        .await;
        assert_eq!(
            answers,
            vec![Some(true), Some(false), Some(false)],
            "a live directory, a path that never existed, and a regular file"
        );

        // A batch already outstanding means the mount is not answering: the second
        // caller is told "unknown" rather than being given a second stuck thread.
        BATCH_IN_FLIGHT.store(true, Ordering::Release);
        let unknown = cwd_exists_many(vec![live]).await;
        BATCH_IN_FLIGHT.store(false, Ordering::Release);
        assert_eq!(unknown, vec![None], "Unknown is not Gone");
    }
}
