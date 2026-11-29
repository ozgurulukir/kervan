//! Filesystem predicates the daemon asks repeatedly (#788).

/// Does this path name a workspace directory the daemon could open?
///
/// A project registry entry is a pointer, not a guarantee (#788): `projects.json`
/// outlives the workspace it names — a `/tmp` checkout after a reboot, a renamed
/// repo, a deleted experiment — so every surface that offers an entry as something
/// to open has to ask this first, or it offers a refusal instead.
///
/// `await`ed, one call per entry: this is a filesystem fact, and the daemon must
/// not park a reactor thread on it. A path that cannot be stat'ed, or that is not
/// a directory, counts as gone — the safe direction, because the caller uses this
/// to decide whether to promise a workspace that may not be there.
pub async fn cwd_exists(cwd: &str) -> bool {
    match tokio::fs::metadata(cwd).await {
        Ok(meta) => meta.is_dir(),
        Err(_) => false,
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
