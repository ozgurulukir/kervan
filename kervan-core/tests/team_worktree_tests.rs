use tempfile::TempDir;

use kervan_core::engine::team::worktree::{
    GitAuthorConfig, GitMergeStrategy, MergeOutcome, WorktreeManager,
};
use kervan_core::utils::command::run_command_async;

async fn init_test_git_repo() -> TempDir {
    let dir = TempDir::new().expect("create temp dir");
    let path = dir.path();

    let init = run_command_async("git", &["init", "-b", "main"], Some(path))
        .await
        .expect("git init");
    assert!(init.success(), "git init failed: {}", init.stderr);

    let config_name = run_command_async("git", &["config", "user.name", "Test User"], Some(path))
        .await
        .expect("git config user.name");
    assert!(config_name.success());

    let config_email = run_command_async(
        "git",
        &["config", "user.email", "test@example.com"],
        Some(path),
    )
    .await
    .expect("git config user.email");
    assert!(config_email.success());

    let config_autocrlf =
        run_command_async("git", &["config", "core.autocrlf", "false"], Some(path))
            .await
            .expect("git config core.autocrlf");
    assert!(config_autocrlf.success());

    // Create initial commit so HEAD is valid
    let readme = path.join("README.md");
    tokio::fs::write(&readme, "# Kervan Worktree Test\n")
        .await
        .expect("write readme");

    let add = run_command_async("git", &["add", "README.md"], Some(path))
        .await
        .expect("git add");
    assert!(add.success());

    let commit = run_command_async("git", &["commit", "-m", "initial commit"], Some(path))
        .await
        .expect("git commit");
    assert!(commit.success());

    dir
}

#[tokio::test]
async fn test_worktree_manager_create_commit_merge_ff_cleanup() {
    let repo_dir = init_test_git_repo().await;
    let repo = repo_dir.path();

    assert!(WorktreeManager::is_git_repo(repo).await);
    let current_branch = WorktreeManager::get_current_branch(repo)
        .await
        .expect("get current branch");
    assert_eq!(current_branch, "main");

    // 1. Create worktree
    let wt = WorktreeManager::create_worktree(repo, "team-100", "worker-a", None)
        .await
        .expect("create worktree");
    assert_eq!(wt.team_id, "team-100");
    assert_eq!(wt.agent_id, "worker-a");
    assert!(wt.path.exists());
    assert_eq!(wt.branch_name, "kervan/worktree/team-100-worker-a");

    // 2. Make changes in worktree
    let feature_file = wt.path.join("feature_a.rs");
    tokio::fs::write(&feature_file, "pub fn feature_a() -> i32 { 42 }\n")
        .await
        .expect("write feature file");

    // 3. Commit changes (inherits user git config)
    let commit_sha = WorktreeManager::commit_task(&wt.path, "feat: implement feature a", None)
        .await
        .expect("commit task");
    assert!(commit_sha.is_some());

    // 4. Merge into main (fast-forward)
    let outcome = WorktreeManager::merge_task_branch(
        repo,
        "main",
        &wt.branch_name,
        GitMergeStrategy::Commit,
        None,
        &[],
    )
    .await
    .expect("merge task branch");
    match outcome {
        MergeOutcome::FastForward { ref commit_sha } => {
            assert!(!commit_sha.is_empty());
        }
        _ => panic!("Expected FastForward outcome, got: {:?}", outcome),
    }

    // Verify file exists in repo root
    let merged_file = repo.join("feature_a.rs");
    assert!(merged_file.exists());
    let content = tokio::fs::read_to_string(&merged_file)
        .await
        .expect("read merged file");
    assert!(content.contains("pub fn feature_a()"));

    // 5. Cleanup
    WorktreeManager::cleanup_worktree_force(repo, &wt.path, &wt.branch_name)
        .await
        .expect("cleanup worktree");
    assert!(!wt.path.exists());

    // Verify branch was deleted
    let branch_check = run_command_async(
        "git",
        &["rev-parse", "--verify", &wt.branch_name],
        Some(repo),
    )
    .await
    .expect("check branch");
    assert!(!branch_check.success());
}

#[tokio::test]
async fn test_worktree_parallel_three_way_merge() {
    let repo_dir = init_test_git_repo().await;
    let repo = repo_dir.path();

    // 1. Create two parallel worktrees
    let wt1 = WorktreeManager::create_worktree(repo, "team-200", "worker-1", None)
        .await
        .expect("create wt1");
    let wt2 = WorktreeManager::create_worktree(repo, "team-200", "worker-2", None)
        .await
        .expect("create wt2");

    // Worker 1 writes service_a.rs
    tokio::fs::write(wt1.path.join("service_a.rs"), "pub struct ServiceA;\n")
        .await
        .expect("write service_a");
    let sha1 = WorktreeManager::commit_task(&wt1.path, "feat: service a", None)
        .await
        .expect("commit wt1");
    assert!(sha1.is_some());

    // Worker 2 writes service_b.rs
    tokio::fs::write(wt2.path.join("service_b.rs"), "pub struct ServiceB;\n")
        .await
        .expect("write service_b");
    let sha2 = WorktreeManager::commit_task(&wt2.path, "feat: service b", None)
        .await
        .expect("commit wt2");
    assert!(sha2.is_some());

    // 2. Merge Worker 1 (FastForward)
    let outcome1 = WorktreeManager::merge_task_branch(
        repo,
        "main",
        &wt1.branch_name,
        GitMergeStrategy::Commit,
        None,
        &[],
    )
    .await
    .expect("merge wt1");
    assert!(matches!(outcome1, MergeOutcome::FastForward { .. }));

    // 3. Merge Worker 2 (3-Way Merge via git merge-tree preflight)
    let outcome2 = WorktreeManager::merge_task_branch(
        repo,
        "main",
        &wt2.branch_name,
        GitMergeStrategy::Commit,
        None,
        &[],
    )
    .await
    .expect("merge wt2");
    match outcome2 {
        MergeOutcome::ThreeWaySuccess { ref commit_sha } => {
            assert!(!commit_sha.is_empty());
        }
        _ => panic!("Expected ThreeWaySuccess, got: {:?}", outcome2),
    }

    // Verify both files exist in main repository root
    assert!(repo.join("service_a.rs").exists());
    assert!(repo.join("service_b.rs").exists());

    // Cleanup both worktrees
    WorktreeManager::cleanup_worktree_force(repo, &wt1.path, &wt1.branch_name)
        .await
        .expect("cleanup wt1");
    WorktreeManager::cleanup_worktree_force(repo, &wt2.path, &wt2.branch_name)
        .await
        .expect("cleanup wt2");
}

#[tokio::test]
async fn test_worktree_conflict_leaves_main_intact() {
    let repo_dir = init_test_git_repo().await;
    let repo = repo_dir.path();

    // Create a base file to conflict on
    let shared_path = repo.join("shared.txt");
    tokio::fs::write(&shared_path, "base line 1\nbase line 2\n")
        .await
        .expect("write shared");
    let _ = run_command_async("git", &["add", "shared.txt"], Some(repo)).await;
    let _ = run_command_async("git", &["commit", "-m", "add shared.txt"], Some(repo)).await;

    // Create two worktrees
    let wt1 = WorktreeManager::create_worktree(repo, "team-300", "worker-1", None)
        .await
        .expect("create wt1");
    let wt2 = WorktreeManager::create_worktree(repo, "team-300", "worker-2", None)
        .await
        .expect("create wt2");

    // Worker 1 changes line 1
    tokio::fs::write(
        wt1.path.join("shared.txt"),
        "worker 1 version\nbase line 2\n",
    )
    .await
    .expect("write wt1 edit");
    WorktreeManager::commit_task(&wt1.path, "edit from worker 1", None)
        .await
        .expect("commit wt1");

    // Worker 2 changes the exact same line differently
    tokio::fs::write(
        wt2.path.join("shared.txt"),
        "worker 2 version\nbase line 2\n",
    )
    .await
    .expect("write wt2 edit");
    WorktreeManager::commit_task(&wt2.path, "edit from worker 2", None)
        .await
        .expect("commit wt2");

    // Merge worker 1 -> fast-forwards
    let outcome1 = WorktreeManager::merge_task_branch(
        repo,
        "main",
        &wt1.branch_name,
        GitMergeStrategy::Commit,
        None,
        &[],
    )
    .await
    .expect("merge wt1");
    assert!(matches!(outcome1, MergeOutcome::FastForward { .. }));

    // Merge worker 2 -> should detect Conflict before touching main tree!
    let outcome2 = WorktreeManager::merge_task_branch(
        repo,
        "main",
        &wt2.branch_name,
        GitMergeStrategy::Commit,
        None,
        &[],
    )
    .await
    .expect("merge wt2");
    match outcome2 {
        MergeOutcome::Conflict {
            ref conflicted_files,
            ref details,
        } => {
            assert!(
                conflicted_files.contains(&"shared.txt".to_string()),
                "Expected conflicted_files to contain shared.txt, got {:?}",
                conflicted_files
            );
            assert!(details.contains("CONFLICT") || details.contains("shared.txt"));
        }
        _ => panic!("Expected Conflict outcome, got: {:?}", outcome2),
    }

    // Verify main working tree remains pristine with worker 1's content, no conflict markers!
    let main_content = tokio::fs::read_to_string(&shared_path)
        .await
        .expect("read main shared.txt");
    assert_eq!(main_content, "worker 1 version\nbase line 2\n");
    assert!(!main_content.contains("<<<<<<<"));
    assert!(!main_content.contains("======="));
    assert!(!main_content.contains(">>>>>>>"));

    // Cleanup
    WorktreeManager::cleanup_worktree_force(repo, &wt1.path, &wt1.branch_name)
        .await
        .expect("cleanup wt1");
    WorktreeManager::cleanup_worktree_force(repo, &wt2.path, &wt2.branch_name)
        .await
        .expect("cleanup wt2");
}

#[tokio::test]
async fn test_worktree_orphan_cleanup() {
    let repo_dir = init_test_git_repo().await;
    let repo = repo_dir.path();

    // Create 2 worktrees
    let wt1 = WorktreeManager::create_worktree(repo, "team-400", "worker-1", None)
        .await
        .expect("create wt1");
    let wt2 = WorktreeManager::create_worktree(repo, "team-400", "worker-2", None)
        .await
        .expect("create wt2");

    assert!(wt1.path.exists());
    assert!(wt2.path.exists());

    // Prune orphans
    let cleaned = WorktreeManager::cleanup_orphans(repo)
        .await
        .expect("cleanup orphans");
    assert_eq!(cleaned, 2);

    assert!(!wt1.path.exists());
    assert!(!wt2.path.exists());
}

#[tokio::test]
async fn test_worktree_non_git_repo_fails_fast() {
    let temp_dir = TempDir::new().expect("create temp dir");
    let non_git = temp_dir.path();

    let res = WorktreeManager::create_worktree(non_git, "t1", "a1", None).await;
    assert!(res.is_err());
    let err = res.err().unwrap();
    assert_eq!(err.code, "NOT_A_GIT_REPO");
    assert!(err.message.contains("is not a git repository"));
}

#[tokio::test]
async fn test_worktree_author_inheritance_and_custom_override() {
    let repo_dir = init_test_git_repo().await;
    let repo = repo_dir.path();

    // 1. Inherit from user's git config
    let (name, email) = WorktreeManager::resolve_git_author(repo, None).await;
    assert_eq!(name, "Test User");
    assert_eq!(email, "test@example.com");

    // 2. Custom author override
    let custom = GitAuthorConfig {
        name: Some("Automation Bot".to_string()),
        email: Some("bot@acme.corp".to_string()),
    };
    let (c_name, c_email) = WorktreeManager::resolve_git_author(repo, Some(&custom)).await;
    assert_eq!(c_name, "Automation Bot");
    assert_eq!(c_email, "bot@acme.corp");

    // 3. Verify commit_task creates commit with author matching custom config
    let wt = WorktreeManager::create_worktree(repo, "team-500", "worker-bot", None)
        .await
        .expect("create wt");
    tokio::fs::write(wt.path.join("bot_file.txt"), "bot content\n")
        .await
        .expect("write bot file");
    let sha = WorktreeManager::commit_task(&wt.path, "feat: bot work", Some(&custom))
        .await
        .expect("commit with bot author");
    assert!(sha.is_some());

    let author_out = run_command_async(
        "git",
        &["log", "-n", "1", "--format=%an <%ae>"],
        Some(&wt.path),
    )
    .await
    .expect("git log author");
    assert_eq!(author_out.stdout.trim(), "Automation Bot <bot@acme.corp>");

    WorktreeManager::cleanup_worktree_force(repo, &wt.path, &wt.branch_name)
        .await
        .expect("cleanup");
}

#[tokio::test]
async fn test_worktree_squash_merge_preserves_staging_ownership() {
    let repo_dir = init_test_git_repo().await;
    let repo = repo_dir.path();

    let head_before = run_command_async("git", &["rev-parse", "HEAD"], Some(repo))
        .await
        .expect("rev-parse head")
        .stdout
        .trim()
        .to_string();

    let wt = WorktreeManager::create_worktree(repo, "team-600", "worker-squash", None)
        .await
        .expect("create wt");

    tokio::fs::write(
        wt.path.join("uncommitted_feat.rs"),
        "pub fn uncommitted() {}\n",
    )
    .await
    .expect("write uncommitted_feat");

    let _ = WorktreeManager::commit_task(&wt.path, "feat: squash task", None)
        .await
        .expect("commit task in wt");

    // Merge with Squash strategy
    let outcome = WorktreeManager::merge_task_branch(
        repo,
        "main",
        &wt.branch_name,
        GitMergeStrategy::Squash,
        None,
        &[],
    )
    .await
    .expect("merge squash");

    match outcome {
        MergeOutcome::Squashed { ref staged_files } => {
            assert!(staged_files.contains(&"uncommitted_feat.rs".to_string()));
        }
        _ => panic!("Expected Squashed outcome, got {:?}", outcome),
    }

    // Verify HEAD commit did NOT move (no auto-commit created on main!)
    let head_after = run_command_async("git", &["rev-parse", "HEAD"], Some(repo))
        .await
        .expect("rev-parse head")
        .stdout
        .trim()
        .to_string();
    assert_eq!(head_before, head_after);

    // Verify file is staged in index
    let status = run_command_async("git", &["status", "--porcelain"], Some(repo))
        .await
        .expect("git status");
    assert!(status.stdout.contains("A  uncommitted_feat.rs"));

    WorktreeManager::cleanup_worktree_force(repo, &wt.path, &wt.branch_name)
        .await
        .expect("cleanup");
}

#[tokio::test]
async fn test_worktree_sanitizes_identifiers_and_prevents_traversal() {
    let repo_dir = init_test_git_repo().await;
    let repo = repo_dir.path();

    // Verify sanitize_identifier logic directly. Sanitization that changes
    // the id appends a digest of the original (#641), so distinct raw ids
    // (`reviewer:1` vs `reviewer_1`) can no longer collide on one worktree
    // path/branch while the value stays filesystem- and branch-safe.
    let slashed = WorktreeManager::sanitize_identifier("agent/with/slashes");
    assert!(
        slashed.starts_with("agent_with_slashes-"),
        "digest suffix expected: {slashed}"
    );
    assert!(!slashed.contains('/') && !slashed.contains(".."));
    let traversal = WorktreeManager::sanitize_identifier("../../traversal..");
    assert!(traversal.starts_with("______traversal__-"));
    assert!(
        !traversal.contains(".."),
        "no traversal residue: {traversal}"
    );
    // The empty id's "unnamed" substitution counts as a change, so it also
    // carries the digest — a literal `unnamed` id stays suffix-free.
    let empty = WorktreeManager::sanitize_identifier("");
    assert!(empty.starts_with("unnamed-"));

    // Injective mapping: distinct raw ids never share a sanitized value.
    assert_ne!(
        WorktreeManager::sanitize_identifier("reviewer:1"),
        WorktreeManager::sanitize_identifier("reviewer_1")
    );
    // Adversarial review of #641: a raw id crafted to equal another id's
    // sanitized output (digest-shaped suffix) must itself get a digest —
    // otherwise the collision — and the shared worktree path — come back.
    let digest = WorktreeManager::sanitize_identifier("reviewer_1");
    let crafted = format!("{digest}-tail");
    // A plain tail on the sanitized value is still pure-safe and distinct.
    assert_ne!(WorktreeManager::sanitize_identifier(&crafted), digest);
    // The exact collision shape: a raw id equal to another id's sanitized
    // output (which ends in a digest shape) must be re-digested, not passed
    // through suffix-free.
    let target = WorktreeManager::sanitize_identifier("reviewer:1");
    assert!(target.ends_with(|c: char| c.is_ascii_hexdigit()));
    let sanitized_collision = WorktreeManager::sanitize_identifier(&target);
    assert_ne!(
        sanitized_collision, target,
        "a digest-shaped raw id must be re-digested: {target}"
    );
    // Unchanged ids carry no suffix and stay stable across calls.
    assert_eq!(
        WorktreeManager::sanitize_identifier("clean-id_2"),
        "clean-id_2"
    );
    assert_eq!(
        WorktreeManager::sanitize_identifier("agent/with/slashes"),
        slashed
    );

    // Create worktree with potentially hazardous identifiers
    let wt = WorktreeManager::create_worktree(repo, "team/dangerous", "worker..bad", None)
        .await
        .expect("create wt with special chars");

    // Verify it stays contained within .kervan/worktrees/
    let expected_parent = repo.join(".kervan").join("worktrees");
    assert!(wt.path.starts_with(&expected_parent));
    assert!(wt.path.exists());
    assert!(!wt.branch_name.contains('/'.to_string().repeat(2).as_str()));
    assert!(!wt.branch_name.contains(".."));

    WorktreeManager::cleanup_worktree_force(repo, &wt.path, &wt.branch_name)
        .await
        .expect("cleanup");
    assert!(!wt.path.exists());
}
