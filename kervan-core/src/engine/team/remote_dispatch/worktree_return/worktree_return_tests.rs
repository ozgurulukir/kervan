//! Hermetic tests for the #1442 remote worktree return leg.

use super::*;
use crate::utils::command::run_command_async;
use std::path::Path;
use tempfile::TempDir;

async fn git(args: &[&str], cwd: &Path) -> crate::utils::command::CommandOutput {
    let out = run_command_async("git", args, Some(cwd))
        .await
        .expect("git available");
    assert!(out.success(), "git {}: {}", args.join(" "), out.stderr);
    out
}

async fn init_repo(root: &Path) {
    git(&["init", "-q", "-b", "main"], root).await;
    std::fs::write(root.join("f.txt"), "base\n").unwrap();
    git(&["add", "-A"], root).await;
    git(
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@local",
            "commit",
            "-qm",
            "init",
        ],
        root,
    )
    .await;
}

/// Produce a real `git diff --binary` patch by editing a sibling clone.
async fn sample_patch(root: &Path) -> String {
    let sibling = TempDir::new().unwrap();
    git(
        &[
            "clone",
            "-q",
            &root.to_string_lossy(),
            &sibling.path().to_string_lossy(),
        ],
        root.parent().unwrap_or(root),
    )
    .await;
    std::fs::write(sibling.path().join("remote.txt"), "from peer\n").unwrap();
    git(&["add", "-A"], sibling.path()).await;
    git(
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@local",
            "commit",
            "-qm",
            "peer change",
        ],
        sibling.path(),
    )
    .await;
    let out = git(&["diff", "--binary", "HEAD~1", "HEAD"], sibling.path()).await;
    out.stdout
}

#[tokio::test]
async fn t_empty_patch_is_noop() {
    let response = RemoteWorktreeResponse::default();
    let (wt, err) = materialize_returned_worktree(Path::new("."), "t", "a", None, &response).await;
    assert!(wt.is_none());
    assert!(err.is_none());
}

#[tokio::test]
async fn t_oversized_patch_is_refused_before_creating_worktree() {
    let tmp = TempDir::new().unwrap();
    init_repo(tmp.path()).await;
    let response = RemoteWorktreeResponse {
        patch: Some("x".repeat(MAX_WORKTREE_PATCH_BYTES + 1)),
        ..Default::default()
    };
    let (wt, err) = materialize_returned_worktree(tmp.path(), "t", "a", None, &response).await;
    assert!(wt.is_none());
    assert!(err.unwrap().contains("cap"));
}

#[tokio::test]
async fn t_valid_patch_applies_into_fresh_local_worktree() {
    let tmp = TempDir::new().unwrap();
    init_repo(tmp.path()).await;
    let patch = sample_patch(tmp.path()).await;
    let response = RemoteWorktreeResponse {
        patch: Some(patch),
        execution_dir: Some("/peer/wt".into()),
        worktree_branch: Some("kervan/worktree/peer".into()),
        ..Default::default()
    };
    let (wt, err) =
        materialize_returned_worktree(tmp.path(), "team-1", "a1", None, &response).await;
    assert!(err.is_none(), "unexpected error: {err:?}");
    let wt = wt.expect("local worktree");
    assert_eq!(
        std::fs::read_to_string(wt.path.join("remote.txt")).unwrap(),
        "from peer\n"
    );
    assert!(wt.branch.starts_with("kervan/worktree/"));
    // The staging patch file is removed on success.
    let staging = wt.path.parent().unwrap().join(format!(
        "{}.remote-return.patch",
        wt.branch.replace('/', "_")
    ));
    assert!(!staging.exists());
}

#[tokio::test]
async fn t_traversal_patch_is_rejected_and_bytes_retained() {
    let tmp = TempDir::new().unwrap();
    init_repo(tmp.path()).await;
    let patch = "diff --git a/../escape.txt b/../escape.txt\nnew file mode 100644\n--- /dev/null\n+++ b/../escape.txt\n@@ -0,0 +1 @@\n+evil\n".to_string();
    let response = RemoteWorktreeResponse {
        patch: Some(patch.clone()),
        ..Default::default()
    };
    let (wt, err) =
        materialize_returned_worktree(tmp.path(), "team-2", "a2", None, &response).await;
    let err = err.expect("traversal patch must fail");
    assert!(err.contains("Failed to apply"), "error: {err}");
    let wt = wt.expect("local worktree retained on failure");
    let staging = wt.path.parent().unwrap().join(format!(
        "{}.remote-return.patch",
        wt.branch.replace('/', "_")
    ));
    assert_eq!(std::fs::read_to_string(&staging).unwrap(), patch);
}
