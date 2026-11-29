//! Filesystem predicates the daemon asks repeatedly (#788).

use std::time::Duration;

/// How long one `stat` may take before the path counts as gone.
///
/// Bounded because the caller (`projectsList`) is awaited *inline* in the
/// shared-client message loop: an entry on a hung network mount would otherwise
/// stall every other RPC on that connection, `abort` included.
const STAT_BUDGET: Duration = Duration::from_millis(250);

/// Does this path name a workspace directory the daemon could open?
///
/// A project registry entry is a pointer, not a guarantee (#788): `projects.json`
/// outlives the workspace it names — a `/tmp` checkout after a reboot, a renamed
/// repo, a deleted experiment — so every surface that offers an entry as something
/// to open has to ask this first, or it offers a refusal instead.
///
/// `await`ed on `tokio::fs` so no reactor thread parks on it, and bounded by
/// [`STAT_BUDGET`]. Anything other than "yes, a directory" — a missing path, a
/// regular file, a permission or I/O error, a timeout — counts as gone, the safe
/// direction: the caller uses this to decide whether to promise a workspace.
pub async fn cwd_exists(cwd: &str) -> bool {
    match tokio::time::timeout(STAT_BUDGET, tokio::fs::metadata(cwd)).await {
        Ok(Ok(meta)) => meta.is_dir(),
        Ok(Err(_)) | Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_cwd_exists_reports_a_gone_directory_and_a_live_one() {
        let temp = tempfile::tempdir().unwrap();
        let live = temp.path().to_string_lossy().to_string();
        assert!(cwd_exists(&live).await, "the tempdir is a live directory");

        let gone = temp.path().join("removed").to_string_lossy().to_string();
        assert!(!cwd_exists(&gone).await, "a path that never existed");

        // A regular FILE is not a workspace either: no tab can be opened on it,
        // so the sidebar must not offer one.
        let file = temp.path().join("not-a-dir");
        std::fs::write(&file, b"x").unwrap();
        assert!(!cwd_exists(&file.to_string_lossy()).await);
    }
}
