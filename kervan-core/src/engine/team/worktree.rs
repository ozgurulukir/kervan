//! Ephemeral Git Worktree isolation engine for parallel multi-agent team tasks.
//!
//! Provides isolated working directories (`.kervan/worktrees/<team_id>-<agent_id>`)
//! for concurrent sub-agents in DAG waves, preventing working tree collisions
//! and performing pre-flight conflict checks before merging changes back.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::executor::TeamError;
use crate::utils::command::{run_command_async, run_command_async_with_env};

pub use crate::config::{GitAuthorConfig, GitMergeStrategy};

/// Worktree isolation configuration for parallel tasks.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorktreeConfig {
    /// Whether worktree isolation is enabled.
    #[serde(default)]
    pub enabled: bool,

    /// Optional base git reference to branch from (defaults to HEAD).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_ref: Option<String>,

    /// Whether to automatically merge successful task branches into target branch.
    #[serde(default = "default_auto_merge")]
    pub auto_merge: bool,

    /// Optional git author config for task commits and merges.
    /// If None, inherits user identity from `git config user.name` and `git config user.email`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_author: Option<GitAuthorConfig>,

    /// Merge strategy when integrating worktree branches back to base (`commit` or `squash`).
    #[serde(default)]
    pub merge_strategy: GitMergeStrategy,
}

fn default_auto_merge() -> bool {
    true
}

impl Default for WorktreeConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            base_ref: None,
            auto_merge: true,
            git_author: None,
            merge_strategy: GitMergeStrategy::default(),
        }
    }
}

/// Metadata describing an active ephemeral worktree.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorktreeInfo {
    pub team_id: String,
    pub agent_id: String,
    pub branch_name: String,
    pub path: PathBuf,
}

/// Outcome of attempting to merge a task branch back into the target branch.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum MergeOutcome {
    /// Branch was cleanly fast-forwarded.
    FastForward { commit_sha: String },
    /// Branch was cleanly merged via a 3-way merge.
    ThreeWaySuccess { commit_sha: String },
    /// Changes were squashed and staged into target working tree without committing.
    Squashed { staged_files: Vec<String> },
    /// Merge conflicts detected; working tree in repo root was preserved intact.
    Conflict {
        conflicted_files: Vec<String>,
        details: String,
    },
    /// No commit changes to merge.
    NoChanges,
}

/// Result of inspecting a worktree for local changes. `Unknown` is distinct
/// from `Clean`: a broken or unreadable git checkout must be preserved, not
/// force-deleted as if it were untouched residue (issue #453 finding 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorktreeDirtyState {
    Clean,
    Dirty,
    Unknown,
}

impl WorktreeDirtyState {
    /// True unless the worktree is provably clean.
    pub fn must_preserve(self) -> bool {
        !matches!(self, Self::Clean)
    }
}

/// Classification of the `git merge-tree --write-tree` pre-flight.
#[derive(Clone, Debug, PartialEq, Eq)]
enum MergePreflight {
    Clean,
    Conflict,
    CapabilityError(String),
}

/// Exit 1 (or an explicit CONFLICT marker) is a real conflict. Any other
/// non-zero exit — notably 129 for an unrecognised `--write-tree` option on
/// git < 2.38 — is a capability/environment error and must never be reported
/// as a conflict that skips a whole DAG (issue #453 finding 2).
fn classify_merge_preflight(stdout: &str, stderr: &str, code: Option<i32>) -> MergePreflight {
    if stdout.contains("CONFLICT") || stderr.contains("CONFLICT") || code == Some(1) {
        MergePreflight::Conflict
    } else if code == Some(0) {
        MergePreflight::Clean
    } else {
        let details = if !stderr.trim().is_empty() {
            stderr.trim()
        } else {
            stdout.trim()
        };
        MergePreflight::CapabilityError(details.to_string())
    }
}

/// Manages ephemeral git worktree allocations, commits, merges, and teardown.
pub struct WorktreeManager;

impl WorktreeManager {
    /// Check whether a given path is inside a git repository.
    pub async fn is_git_repo(path: &Path) -> bool {
        match run_command_async("git", &["rev-parse", "--is-inside-work-tree"], Some(path)).await {
            Ok(output) => output.success() && output.stdout.trim() == "true",
            Err(_) => false,
        }
    }

    /// Resolve the current branch or HEAD commit of the repository.
    pub async fn get_current_branch(repo_root: &Path) -> Result<String, TeamError> {
        let output = run_command_async(
            "git",
            &["rev-parse", "--abbrev-ref", "HEAD"],
            Some(repo_root),
        )
        .await
        .map_err(|e| TeamError::new("GIT_IO_ERROR", format!("Failed to read git branch: {}", e)))?;

        if !output.success() {
            return Err(TeamError::new(
                "GIT_ERROR",
                format!("git rev-parse failed: {}", output.stderr.trim()),
            ));
        }

        let branch = output.stdout.trim().to_string();
        if branch == "HEAD" {
            // Detached HEAD: resolve to exact commit SHA
            let sha_out = run_command_async("git", &["rev-parse", "HEAD"], Some(repo_root))
                .await
                .map_err(|e| {
                    TeamError::new("GIT_IO_ERROR", format!("Failed to read git HEAD: {}", e))
                })?;
            Ok(sha_out.stdout.trim().to_string())
        } else {
            Ok(branch)
        }
    }

    /// Create an ephemeral worktree for a specific sub-agent task.
    pub async fn create_worktree(
        repo_root: &Path,
        team_id: &str,
        agent_id: &str,
        base_ref: Option<&str>,
    ) -> Result<WorktreeInfo, TeamError> {
        if !Self::is_git_repo(repo_root).await {
            return Err(TeamError::new(
                "NOT_A_GIT_REPO",
                format!(
                    "Cannot create worktree because '{}' is not a git repository. To fix, run 'git init' or disable isolate_worktrees.",
                    repo_root.display()
                ),
            ));
        }

        let safe_team_id = Self::sanitize_identifier(team_id);
        let safe_agent_id = Self::sanitize_identifier(agent_id);
        let worktree_dir = repo_root
            .join(".kervan")
            .join("worktrees")
            .join(format!("{}-{}", safe_team_id, safe_agent_id));
        let branch_name = format!("kervan/worktree/{}-{}", safe_team_id, safe_agent_id);

        // Ensure parent directory exists and has a .gitignore to keep parent repo clean
        let parent_dir = repo_root.join(".kervan").join("worktrees");
        let _ = tokio::fs::create_dir_all(&parent_dir).await;
        let gitignore_file = parent_dir.join(".gitignore");
        if !gitignore_file.exists() {
            let _ = tokio::fs::write(&gitignore_file, "*\n!.gitignore\n").await;
        }

        // Clean up prior residue if branch or dir exists (#515). Preserve any
        // residue that may hold agent work: uncommitted changes on disk OR
        // commits on the worktree branch that were never merged elsewhere.
        // A clean worktree can still carry committed-but-unmerged work, so a
        // dirty-only check is not enough — re-running with the same ids must
        // archive that branch instead of force-deleting it.
        let dir_exists = worktree_dir.exists();
        let dirty = if dir_exists {
            Self::has_uncommitted_changes(&worktree_dir).await
        } else {
            WorktreeDirtyState::Clean
        };
        // Enumeration failures must fail closed: treat the branch as unmerged
        // so residue is archived instead of force-deleted when git cannot
        // prove it safe.
        let unmerged_branch = match Self::find_unmerged_worktree_branches(repo_root).await {
            Ok(unmerged) => unmerged.contains(&branch_name),
            Err(e) => {
                crate::log_lifecycle!(
                    warn,
                    "[team] WARN: cannot enumerate worktree branches ({e}); preserving residue"
                );
                true
            }
        };
        let branch_exists = Self::local_branch_tips(repo_root)
            .await
            .map(|tips| tips.iter().any(|(name, _)| name == &branch_name))
            .unwrap_or(true);

        if (dir_exists && dirty.must_preserve()) || unmerged_branch {
            // Nanosecond timestamp + pid keeps archive names unique across
            // rapid re-runs; a 1-second stamp collided and the rename/branch
            // move silently failed, destroying the residue (#515).
            let stamp = format!(
                "{}_{}",
                chrono::Utc::now().format("%Y%m%d_%H%M%S_%f"),
                std::process::id()
            );
            if dir_exists {
                let file_name = worktree_dir
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy();
                let archived_dir = parent_dir.join(format!("{}_archived_{stamp}", file_name));
                crate::log_lifecycle!(
                    info,
                    "[team] Preserving worktree residue from '{}' to '{}' (dirty: {:?}, unmerged: {})",
                    worktree_dir.display(),
                    archived_dir.display(),
                    dirty,
                    unmerged_branch
                );
                if let Err(e) = tokio::fs::rename(&worktree_dir, &archived_dir).await {
                    crate::log_lifecycle!(
                        warn,
                        "[team] WARN: failed to archive worktree '{}' to '{}': {e}",
                        worktree_dir.display(),
                        archived_dir.display()
                    );
                }
                if let Err(e) =
                    run_command_async("git", &["worktree", "prune"], Some(repo_root)).await
                {
                    crate::log_lifecycle!(warn, "[team] WARN: git worktree prune failed: {e}");
                }
            }
            // Rename the branch so its commits survive and the name is free
            // for the fresh worktree that follows.
            if branch_exists {
                let archived_branch = format!("{branch_name}-archived-{stamp}");
                match run_command_async(
                    "git",
                    &["branch", "-m", &branch_name, &archived_branch],
                    Some(repo_root),
                )
                .await
                {
                    Ok(out) if out.success() => {}
                    Ok(out) => crate::log_lifecycle!(
                        warn,
                        "[team] WARN: failed to rename branch '{branch_name}' to '{archived_branch}': {}",
                        out.stderr.trim()
                    ),
                    Err(e) => crate::log_lifecycle!(warn, "[team] WARN: git branch -m failed: {e}"),
                }
            }
        } else {
            let _ = Self::cleanup_worktree_force(repo_root, &worktree_dir, &branch_name).await;
        }

        let base = base_ref.unwrap_or("HEAD");
        let path_str = worktree_dir.to_string_lossy().to_string();
        let args = ["worktree", "add", "-b", &branch_name, &path_str, base];

        let output = run_command_async("git", &args, Some(repo_root))
            .await
            .map_err(|e| {
                TeamError::new(
                    "GIT_IO_ERROR",
                    format!("Failed to run git worktree add: {}", e),
                )
            })?;

        if !output.success() {
            return Err(TeamError::new(
                "WORKTREE_CREATE_FAILED",
                format!(
                    "Failed to create worktree at '{}': {}",
                    worktree_dir.display(),
                    output.stderr.trim()
                ),
            ));
        }

        Ok(WorktreeInfo {
            team_id: team_id.to_string(),
            agent_id: agent_id.to_string(),
            branch_name,
            path: worktree_dir,
        })
    }

    /// Resolve git author (name, email) with the following priority:
    /// 1. Custom author override from config if provided.
    /// 2. User's repo or global git configuration (`git config user.name`, `git config user.email`).
    /// 3. Hermetic fallback (`"Kervan SubAgent"`, `"subagent@kervan.local"`) only if git config is empty.
    pub async fn resolve_git_author(
        repo_root: &Path,
        custom_author: Option<&GitAuthorConfig>,
    ) -> (String, String) {
        let custom_name = custom_author
            .and_then(|a| a.name.clone())
            .filter(|s| !s.trim().is_empty());
        let custom_email = custom_author
            .and_then(|a| a.email.clone())
            .filter(|s| !s.trim().is_empty());

        if let (Some(name), Some(email)) = (custom_name.clone(), custom_email.clone()) {
            return (name, email);
        }

        let git_name = run_command_async("git", &["config", "user.name"], Some(repo_root))
            .await
            .ok()
            .map(|o| o.stdout.trim().to_string())
            .filter(|s| !s.is_empty());

        let git_email = run_command_async("git", &["config", "user.email"], Some(repo_root))
            .await
            .ok()
            .map(|o| o.stdout.trim().to_string())
            .filter(|s| !s.is_empty());

        let resolved_name = custom_name
            .or(git_name)
            .unwrap_or_else(|| "Kervan SubAgent".to_string());

        let resolved_email = custom_email
            .or(git_email)
            .unwrap_or_else(|| "subagent@kervan.local".to_string());

        (resolved_name, resolved_email)
    }

    /// Commit all changes within an ephemeral worktree.
    pub async fn commit_task(
        worktree_path: &Path,
        message: &str,
        author: Option<&GitAuthorConfig>,
    ) -> Result<Option<String>, TeamError> {
        // Check if there are changes to commit
        let status = run_command_async("git", &["status", "--porcelain"], Some(worktree_path))
            .await
            .map_err(|e| {
                TeamError::new(
                    "GIT_IO_ERROR",
                    format!("Failed to check worktree status: {}", e),
                )
            })?;

        if status.stdout.trim().is_empty() {
            return Ok(None);
        }

        // Stage all changes
        let add = run_command_async("git", &["add", "-A"], Some(worktree_path))
            .await
            .map_err(|e| {
                TeamError::new(
                    "GIT_IO_ERROR",
                    format!("Failed to stage worktree changes: {}", e),
                )
            })?;
        if !add.success() {
            return Err(TeamError::new(
                "GIT_ADD_FAILED",
                add.stderr.trim().to_string(),
            ));
        }

        // Commit with resolved author identity (inherits user config by default)
        let (author_name, author_email) = Self::resolve_git_author(worktree_path, author).await;
        let clean_name = author_name.replace(['\n', '\r'], "");
        let clean_email = author_email.replace(['\n', '\r'], "");
        let name_arg = format!("user.name={}", clean_name);
        let email_arg = format!("user.email={}", clean_email);
        let commit_args = ["-c", &name_arg, "-c", &email_arg, "commit", "-m", message];
        let commit = run_command_async("git", &commit_args, Some(worktree_path))
            .await
            .map_err(|e| {
                TeamError::new("GIT_IO_ERROR", format!("Failed to commit worktree: {}", e))
            })?;

        if !commit.success() {
            return Err(TeamError::new(
                "GIT_COMMIT_FAILED",
                commit.stderr.trim().to_string(),
            ));
        }

        let sha_out = run_command_async("git", &["rev-parse", "HEAD"], Some(worktree_path))
            .await
            .map_err(|e| {
                TeamError::new("GIT_IO_ERROR", format!("Failed to get commit SHA: {}", e))
            })?;

        Ok(Some(sha_out.stdout.trim().to_string()))
    }

    /// Atomically merge a task branch back into target_branch in repo_root.
    /// `git_env` overrides env for every `git` call (empty in prod; tests
    /// inject a fake git without mutating process-global PATH, #1152).
    pub async fn merge_task_branch(
        repo_root: &Path,
        target_branch: &str,
        source_branch: &str,
        strategy: GitMergeStrategy,
        author: Option<&GitAuthorConfig>,
        git_env: &[(&str, &str)],
    ) -> Result<MergeOutcome, TeamError> {
        // Check if source branch has any new commits relative to target
        let rev_range = format!("{}..{}", target_branch, source_branch);
        let log = run_command_async_with_env(
            "git",
            &["log", &rev_range, "--oneline"],
            Some(repo_root),
            git_env,
        )
        .await
        .map_err(|e| TeamError::new("GIT_IO_ERROR", format!("Failed to log branch diff: {}", e)))?;

        // A failing `git log` (missing branch, corrupt ref, ...) is an error,
        // never "no changes": treating it as empty history would fall through
        // to the success path and destroy the worktree.
        if !log.success() {
            return Err(TeamError::new(
                "GIT_LOG_FAILED",
                format!(
                    "Failed to inspect history of '{}' relative to '{}': {}",
                    source_branch,
                    target_branch,
                    log.stderr.trim()
                ),
            ));
        }

        if log.stdout.trim().is_empty() {
            return Ok(MergeOutcome::NoChanges);
        }

        // Pre-flight check via git merge-tree (does NOT touch working tree)
        let test_merge = run_command_async_with_env(
            "git",
            &[
                "merge-tree",
                "--write-tree",
                "--name-only",
                target_branch,
                source_branch,
            ],
            Some(repo_root),
            git_env,
        )
        .await
        .map_err(|e| {
            TeamError::new(
                "GIT_IO_ERROR",
                format!("Failed to execute merge-tree: {}", e),
            )
        })?;

        let preflight_code = test_merge.status.code();
        match classify_merge_preflight(&test_merge.stdout, &test_merge.stderr, preflight_code) {
            MergePreflight::Clean => {}
            MergePreflight::Conflict => {
                let conflicted_files =
                    Self::extract_conflicts(&test_merge.stdout, &test_merge.stderr);
                let details = if !test_merge.stderr.trim().is_empty() {
                    test_merge.stderr.trim().to_string()
                } else {
                    test_merge.stdout.trim().to_string()
                };
                return Ok(MergeOutcome::Conflict {
                    conflicted_files,
                    details,
                });
            }
            MergePreflight::CapabilityError(details) => {
                let code = preflight_code
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "unknown".to_string());
                return Err(TeamError::new(
                    "GIT_MERGE_TREE_UNAVAILABLE",
                    format!(
                        "git merge-tree pre-flight failed (exit {code}): {details}. Requires git >= 2.38 with `merge-tree --write-tree`; upgrade git or disable worktree isolation."
                    ),
                ));
            }
        }

        match strategy {
            GitMergeStrategy::Squash => {
                // Pre-flight verified clean: squash-merge into repo_root working tree without committing
                let squash = run_command_async_with_env(
                    "git",
                    &["merge", "--squash", source_branch],
                    Some(repo_root),
                    git_env,
                )
                .await
                .map_err(|e| {
                    TeamError::new("GIT_IO_ERROR", format!("Failed to squash merge: {}", e))
                })?;

                if !squash.success() {
                    // `git merge --squash` refuses before mutating anything, so
                    // the failure branch is the dirty-tree branch by definition.
                    // Never `reset --hard` here: repo_root is the operator's
                    // live checkout and a reset would discard their staged and
                    // unstaged changes. Propagate the error untouched.
                    return Err(TeamError::new(
                        "SQUASH_MERGE_FAILED",
                        squash.stderr.trim().to_string(),
                    ));
                }

                // Query staged files
                let diff_out = run_command_async_with_env(
                    "git",
                    &["diff", "--cached", "--name-only"],
                    Some(repo_root),
                    git_env,
                )
                .await
                .map(|o| {
                    o.stdout
                        .lines()
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();

                Ok(MergeOutcome::Squashed {
                    staged_files: diff_out,
                })
            }
            GitMergeStrategy::Commit => {
                // Check if target is ancestor of source (eligible for fast-forward)
                let is_ancestor = run_command_async_with_env(
                    "git",
                    &["merge-base", "--is-ancestor", target_branch, source_branch],
                    Some(repo_root),
                    git_env,
                )
                .await
                .map(|o| o.success())
                .unwrap_or(false);

                if is_ancestor {
                    let ff = run_command_async_with_env(
                        "git",
                        &["merge", "--ff-only", source_branch],
                        Some(repo_root),
                        git_env,
                    )
                    .await
                    .map_err(|e| {
                        TeamError::new("GIT_IO_ERROR", format!("Failed to fast-forward: {}", e))
                    })?;

                    if ff.success() {
                        let sha_out = run_command_async_with_env(
                            "git",
                            &["rev-parse", "HEAD"],
                            Some(repo_root),
                            git_env,
                        )
                        .await
                        .map_err(|e| {
                            TeamError::new("GIT_IO_ERROR", format!("Failed to get SHA: {}", e))
                        })?;
                        return Ok(MergeOutcome::FastForward {
                            commit_sha: sha_out.stdout.trim().to_string(),
                        });
                    }
                }

                // Clean 3-way merge is verified, perform merge in repo root with resolved author
                let (author_name, author_email) = Self::resolve_git_author(repo_root, author).await;
                let clean_name = author_name.replace(['\n', '\r'], "");
                let clean_email = author_email.replace(['\n', '\r'], "");
                let name_arg = format!("user.name={}", clean_name);
                let email_arg = format!("user.email={}", clean_email);
                let merge_args = [
                    "-c",
                    &name_arg,
                    "-c",
                    &email_arg,
                    "merge",
                    "--no-edit",
                    source_branch,
                ];
                let merge =
                    run_command_async_with_env("git", &merge_args, Some(repo_root), git_env)
                        .await
                        .map_err(|e| {
                            TeamError::new("GIT_IO_ERROR", format!("Failed to merge branch: {}", e))
                        })?;

                if !merge.success() {
                    let _ = run_command_async_with_env(
                        "git",
                        &["merge", "--abort"],
                        Some(repo_root),
                        git_env,
                    )
                    .await;
                    return Err(TeamError::new(
                        "MERGE_FAILED",
                        merge.stderr.trim().to_string(),
                    ));
                }

                let sha_out = run_command_async_with_env(
                    "git",
                    &["rev-parse", "HEAD"],
                    Some(repo_root),
                    git_env,
                )
                .await
                .map_err(|e| TeamError::new("GIT_IO_ERROR", format!("Failed to get SHA: {}", e)))?;

                Ok(MergeOutcome::ThreeWaySuccess {
                    commit_sha: sha_out.stdout.trim().to_string(),
                })
            }
        }
    }

    /// Clean up a worktree and its ephemeral branch only when provably safe:
    /// the checkout has no uncommitted changes and the branch carries no
    /// commits that were never merged elsewhere. Refuses without touching
    /// anything otherwise. Callers that must force removal (after their own
    /// preservation checks) use [`Self::cleanup_worktree_force`] explicitly.
    pub async fn cleanup_worktree(
        repo_root: &Path,
        worktree_path: &Path,
        branch_name: &str,
    ) -> Result<(), TeamError> {
        if worktree_path.exists()
            && Self::has_uncommitted_changes(worktree_path)
                .await
                .must_preserve()
        {
            return Err(TeamError::new(
                "WORKTREE_DIRTY",
                format!(
                    "Refusing to clean worktree '{}': uncommitted or unreadable changes present",
                    worktree_path.display()
                ),
            ));
        }
        if Self::find_unmerged_worktree_branches(repo_root)
            .await?
            .contains(branch_name)
        {
            return Err(TeamError::new(
                "WORKTREE_BRANCH_UNMERGED",
                format!(
                    "Refusing to clean worktree branch '{branch_name}': commits are not merged elsewhere"
                ),
            ));
        }
        Self::cleanup_worktree_force(repo_root, worktree_path, branch_name).await
    }

    /// Force-remove a worktree, force-delete its branch and drop the directory.
    /// Destructive by design: callers must have already preserved any
    /// uncommitted changes or unmerged commits. Prefer [`Self::cleanup_worktree`]
    /// unless those checks were performed by the caller.
    pub async fn cleanup_worktree_force(
        repo_root: &Path,
        worktree_path: &Path,
        branch_name: &str,
    ) -> Result<(), TeamError> {
        let path_str = worktree_path.to_string_lossy().to_string();
        let _ = run_command_async(
            "git",
            &["worktree", "remove", "--force", &path_str],
            Some(repo_root),
        )
        .await;
        let _ = run_command_async("git", &["branch", "-D", branch_name], Some(repo_root)).await;
        let expected_base = repo_root.join(".kervan").join("worktrees");
        if worktree_path.starts_with(&expected_base) && worktree_path.exists() {
            let _ = tokio::fs::remove_dir_all(worktree_path).await;
        }
        let _ = run_command_async("git", &["worktree", "prune"], Some(repo_root)).await;
        Ok(())
    }

    /// Prune orphaned worktrees and dangling branches in `.kervan/worktrees/`.
    ///
    /// Preservation rules: a worktree checkout or its branch is kept whenever
    /// it may hold agent work — commits not reachable from any non-worktree
    /// branch, or uncommitted changes on disk. Only provably-merged or
    /// untouched residue (crashed runs whose work was already integrated) is
    /// deleted. When in doubt, keep and warn.
    pub async fn cleanup_orphans(repo_root: &Path) -> Result<usize, TeamError> {
        if !Self::is_git_repo(repo_root).await {
            return Ok(0);
        }

        let base_dir = repo_root.join(".kervan").join("worktrees");
        let mut pruned = 0;

        // Branches whose commits live nowhere else must survive: deleting
        // them would drop the agent's committed work beyond recovery.
        let mut preserved_branches = match Self::find_unmerged_worktree_branches(repo_root).await {
            Ok(branches) => branches,
            Err(e) => {
                // Fail closed: without a reliable branch census, pruning could
                // delete committed-but-unmerged agent work.
                crate::log_lifecycle!(
                    warn,
                    "[team] WARN: cannot enumerate worktree branches ({e}); skipping prune"
                );
                return Ok(0);
            }
        };

        if base_dir.exists() {
            if let Ok(mut entries) = tokio::fs::read_dir(&base_dir).await {
                while let Ok(Some(entry)) = entries.next_entry().await {
                    let path = entry.path();
                    if !path.is_dir() {
                        continue;
                    }
                    let branch = Self::branch_at(&path).await;
                    if branch
                        .as_deref()
                        .is_some_and(|b| preserved_branches.contains(b))
                    {
                        // Keep the checkout of an unmerged branch so the
                        // operator can inspect and merge it manually.
                        continue;
                    }
                    let dirty_state = Self::has_uncommitted_changes(&path).await;
                    if dirty_state.must_preserve() {
                        if let Some(ref branch) = branch {
                            preserved_branches.insert(branch.clone());
                        }
                        crate::log_lifecycle!(
                            info,
                            "[team] Preserving worktree '{}' (dirty state: {:?})",
                            path.display(),
                            dirty_state
                        );
                        continue;
                    }
                    let path_str = path.to_string_lossy().to_string();
                    let _ = run_command_async(
                        "git",
                        &["worktree", "remove", "--force", &path_str],
                        Some(repo_root),
                    )
                    .await;
                    let _ = tokio::fs::remove_dir_all(&path).await;
                    pruned += 1;
                }
            }
        }

        let _ = run_command_async("git", &["worktree", "prune"], Some(repo_root)).await;

        // Delete only kervan/worktree/* branches without unique work left.
        let branch_tips = match Self::local_branch_tips(repo_root).await {
            Ok(tips) => tips,
            Err(e) => {
                crate::log_lifecycle!(
                    warn,
                    "[team] WARN: cannot enumerate local branches ({e}); skipping deletes"
                );
                return Ok(pruned);
            }
        };
        for (branch, _) in branch_tips {
            if !branch.starts_with("kervan/worktree/") || preserved_branches.contains(&branch) {
                continue;
            }
            let _ = run_command_async("git", &["branch", "-D", &branch], Some(repo_root)).await;
        }

        Ok(pruned)
    }

    /// Whether the checkout at `path` has staged or unstaged changes
    /// (including untracked files). A git failure or non-zero exit reports
    /// `Unknown` so callers preserve the worktree instead of force-deleting
    /// unreadable or broken-metadata checkouts.
    pub async fn has_uncommitted_changes(path: &Path) -> WorktreeDirtyState {
        match run_command_async("git", &["status", "--porcelain"], Some(path)).await {
            Ok(output) if output.success() => {
                if output.stdout.trim().is_empty() {
                    WorktreeDirtyState::Clean
                } else {
                    WorktreeDirtyState::Dirty
                }
            }
            Ok(output) => {
                crate::log_lifecycle!(
                    warn,
                    "[team] Cannot determine dirty state of worktree '{}' (git status exited {}): {}",
                    path.display(),
                    output.status,
                    output.stderr.trim()
                );
                WorktreeDirtyState::Unknown
            }
            Err(e) => {
                crate::log_lifecycle!(
                    warn,
                    "[team] Cannot determine dirty state of worktree '{}': {}",
                    path.display(),
                    e
                );
                WorktreeDirtyState::Unknown
            }
        }
    }

    /// Resolve the branch checked out at `path`, if `path` is a git working tree.
    async fn branch_at(path: &Path) -> Option<String> {
        let output = run_command_async("git", &["rev-parse", "--abbrev-ref", "HEAD"], Some(path))
            .await
            .ok()?;
        if !output.success() {
            return None;
        }
        let branch = output.stdout.trim().to_string();
        if branch.is_empty() {
            None
        } else {
            Some(branch)
        }
    }

    /// List all local branches as `(name, tip sha)` pairs.
    ///
    /// Callers making deletion decisions must handle the error rather than
    /// treating it as "no branches"; an unreadable ref database fails closed.
    async fn local_branch_tips(repo_root: &Path) -> Result<Vec<(String, String)>, TeamError> {
        let output = run_command_async(
            "git",
            &[
                "for-each-ref",
                "--format=%(objectname) %(refname:short)",
                "refs/heads/",
            ],
            Some(repo_root),
        )
        .await
        .map_err(|e| TeamError::new("GIT_IO_ERROR", format!("cannot list local branches: {e}")))?;
        if !output.success() {
            return Err(TeamError::new(
                "GIT_IO_ERROR",
                format!("cannot list local branches: {}", output.stderr.trim()),
            ));
        }
        Ok(output
            .stdout
            .lines()
            .filter_map(|line| {
                let (tip, name) = line.trim().split_once(' ')?;
                Some((name.to_string(), tip.to_string()))
            })
            .collect())
    }

    /// Collect `kervan/worktree/*` branches that carry commits not reachable
    /// from any non-worktree branch (i.e. their work was never merged).
    async fn find_unmerged_worktree_branches(
        repo_root: &Path,
    ) -> Result<HashSet<String>, TeamError> {
        let branch_tips = Self::local_branch_tips(repo_root).await?;
        // Compare against stable branches only: sibling worktree branches are
        // themselves candidates for deletion, so they must not mask each
        // other's unmerged commits.
        let stable_tips: Vec<&str> = branch_tips
            .iter()
            .filter(|(name, _)| !name.starts_with("kervan/worktree/"))
            .map(|(_, tip)| tip.as_str())
            .collect();

        let mut unmerged = HashSet::new();
        for (name, tip) in &branch_tips {
            if !name.starts_with("kervan/worktree/") {
                continue;
            }
            if Self::has_commits_outside(repo_root, tip, &stable_tips).await {
                unmerged.insert(name.clone());
                crate::log_lifecycle!(
                    info,
                    "[team] Preserving unmerged worktree branch '{name}' (commits not reachable from any branch)"
                );
            }
        }
        Ok(unmerged)
    }

    /// Whether `tip` has commits not reachable from any of `other_tips`.
    /// Fails closed (reports unmerged) when git cannot decide.
    async fn has_commits_outside(repo_root: &Path, tip: &str, other_tips: &[&str]) -> bool {
        if other_tips.is_empty() {
            return true;
        }
        let mut args = vec!["rev-list", tip, "--not"];
        args.extend_from_slice(other_tips);
        match run_command_async("git", &args, Some(repo_root)).await {
            Ok(output) => output.success() && !output.stdout.trim().is_empty(),
            Err(_) => true,
        }
    }

    /// Sanitize an identifier for safe filesystem path and git branch name
    /// usage (#641): when sanitization changed the raw value — or the raw
    /// value already ends in a digest-shaped suffix — a digest of the
    /// original is appended, so distinct raw ids (`reviewer:1`,
    /// `reviewer_1`, and a crafted `reviewer_1-<digest>`) cannot share a
    /// worktree path or branch (the second creation used to archive the
    /// first agent's live checkout out from under it).
    pub fn sanitize_identifier(raw: &str) -> String {
        let cleaned: String = raw
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let mut out = if cleaned.is_empty() {
            "unnamed".to_string()
        } else {
            cleaned
        };
        // Adversarial review of #641: a raw id that already ends in a
        // digest-shaped suffix (`-<16 hex>`) must ALSO get its own digest —
        // otherwise it maps suffix-free to exactly another id's sanitized
        // value and the two share one worktree path/branch (the original
        // #641 collision resurrected via a crafted id such as
        // "reviewer_1-2435e260eac78943").
        let ends_with_digest_shape = out.len() >= 17
            && out[out.len() - 17..].starts_with('-')
            && out[out.len() - 16..].chars().all(|c| c.is_ascii_hexdigit());
        if out != raw || ends_with_digest_shape {
            // Deterministic within a toolchain (fixed SipHash keys; std
            // does not promise stability across Rust releases — a toolchain
            // upgrade re-digests, and existing dirs/branches become residue
            // handled by the #515 archive path, never deletion).
            use std::collections::hash_map::DefaultHasher;
            use std::hash::{Hash, Hasher};
            let mut hasher = DefaultHasher::new();
            raw.hash(&mut hasher);
            out.push_str(&format!("-{:016x}", hasher.finish()));
        }
        out
    }

    fn extract_conflicts(stdout: &str, stderr: &str) -> Vec<String> {
        let mut files = Vec::new();
        for line in stdout.lines().chain(stderr.lines()) {
            let trimmed = line.trim();
            if trimmed.starts_with("CONFLICT") {
                if let Some(pos) = trimmed.rfind(" in ") {
                    let file = trimmed[pos + 4..].trim().to_string();
                    if !files.contains(&file) {
                        files.push(file);
                    }
                }
            }
        }
        files
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Create a throwaway git repo with one commit (containing `f.txt`) on `main`.
    async fn init_repo() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let init = run_command_async("git", &["init", "-b", "main"], Some(&root))
            .await
            .unwrap();
        assert!(init.success(), "git init failed: {}", init.stderr);
        std::fs::write(root.join("f.txt"), "base\n").unwrap();
        git_commit(&root, "init").await;
        (dir, root)
    }

    /// Stage everything and commit with a fixed hermetic identity.
    async fn git_commit(root: &Path, message: &str) {
        let add = run_command_async("git", &["add", "-A"], Some(root))
            .await
            .unwrap();
        assert!(add.success(), "git add failed: {}", add.stderr);
        let commit = run_command_async(
            "git",
            &[
                "-c",
                "user.name=Kervan Test",
                "-c",
                "user.email=test@kervan.local",
                "commit",
                "-m",
                message,
            ],
            Some(root),
        )
        .await
        .unwrap();
        assert!(commit.success(), "git commit failed: {}", commit.stderr);
    }

    async fn git_status(root: &Path) -> String {
        let status = run_command_async("git", &["status", "--porcelain"], Some(root))
            .await
            .unwrap();
        status.stdout
    }

    async fn branch_exists(root: &Path, branch: &str) -> bool {
        let refname = format!("refs/heads/{}", branch);
        let out = run_command_async("git", &["rev-parse", "--verify", &refname], Some(root))
            .await
            .unwrap();
        out.success()
    }

    #[tokio::test]
    async fn squash_merge_failure_leaves_operator_checkout_intact() {
        // #410: a failed squash merge must not `reset --hard` the operator's
        // checkout. The failure branch is the dirty-tree branch by definition.
        let (_dir, root) = init_repo().await;

        let wt = WorktreeManager::create_worktree(&root, "t", "a", None)
            .await
            .unwrap();
        std::fs::write(wt.path.join("f.txt"), "agent edit\n").unwrap();
        assert!(WorktreeManager::commit_task(&wt.path, "agent change", None)
            .await
            .unwrap()
            .is_some());

        // Operator has an uncommitted modification to the same file.
        std::fs::write(root.join("f.txt"), "operator edit\n").unwrap();

        let target = WorktreeManager::get_current_branch(&root).await.unwrap();
        let outcome = WorktreeManager::merge_task_branch(
            &root,
            &target,
            &wt.branch_name,
            GitMergeStrategy::Squash,
            None,
            &[],
        )
        .await;

        let err = outcome.expect_err("squash over a dirty checkout must fail");
        assert_eq!(err.code, "SQUASH_MERGE_FAILED");
        assert_eq!(
            std::fs::read_to_string(root.join("f.txt")).unwrap(),
            "operator edit\n",
            "operator's unstaged change must survive the failed squash"
        );
        assert!(
            git_status(&root).await.contains("M f.txt"),
            "operator's modification must still be present"
        );
    }

    #[tokio::test]
    async fn merge_task_branch_errors_when_history_lookup_fails() {
        // #410: a failing `git log` must be an error, never "no changes"
        // (which falls into the success arm and destroys the worktree).
        let (_dir, root) = init_repo().await;
        let target = WorktreeManager::get_current_branch(&root).await.unwrap();

        let outcome = WorktreeManager::merge_task_branch(
            &root,
            &target,
            "kervan/worktree/missing",
            GitMergeStrategy::Commit,
            None,
            &[],
        )
        .await;

        let err = outcome.expect_err("missing source branch must error");
        assert_eq!(err.code, "GIT_LOG_FAILED");
    }

    #[tokio::test]
    async fn cleanup_orphans_preserves_unmerged_and_dirty_worktrees() {
        // #410: cleanup_orphans must not delete worktree branches whose
        // commits are unreachable from any other branch, nor dirty checkouts.
        let (_dir, root) = init_repo().await;

        // Agent A: committed but unmerged work — must survive.
        let wt_a = WorktreeManager::create_worktree(&root, "t", "a", None)
            .await
            .unwrap();
        std::fs::write(wt_a.path.join("a.txt"), "work\n").unwrap();
        WorktreeManager::commit_task(&wt_a.path, "a work", None)
            .await
            .unwrap()
            .unwrap();

        // Agent B: never wrote anything — residue, must be pruned.
        let wt_b = WorktreeManager::create_worktree(&root, "t", "b", None)
            .await
            .unwrap();

        // Agent C: committed work already merged into the target branch —
        // residue, must be pruned.
        let wt_c = WorktreeManager::create_worktree(&root, "t", "c", None)
            .await
            .unwrap();
        std::fs::write(wt_c.path.join("c.txt"), "c\n").unwrap();
        WorktreeManager::commit_task(&wt_c.path, "c work", None)
            .await
            .unwrap()
            .unwrap();
        let merge = run_command_async(
            "git",
            &[
                "-c",
                "user.name=Kervan Test",
                "-c",
                "user.email=test@kervan.local",
                "merge",
                "--no-edit",
                &wt_c.branch_name,
            ],
            Some(&root),
        )
        .await
        .unwrap();
        assert!(merge.success(), "merging agent C failed: {}", merge.stderr);

        // Agent D: uncommitted changes on disk — must survive.
        let wt_d = WorktreeManager::create_worktree(&root, "t", "d", None)
            .await
            .unwrap();
        std::fs::write(wt_d.path.join("d.txt"), "wip\n").unwrap();

        WorktreeManager::cleanup_orphans(&root).await.unwrap();

        assert!(
            wt_a.path.exists(),
            "unmerged committed worktree must survive"
        );
        assert!(branch_exists(&root, &wt_a.branch_name).await);
        assert!(!wt_b.path.exists(), "empty worktree must be pruned");
        assert!(!branch_exists(&root, &wt_b.branch_name).await);
        assert!(!wt_c.path.exists(), "merged worktree must be pruned");
        assert!(!branch_exists(&root, &wt_c.branch_name).await);
        assert!(wt_d.path.exists(), "dirty worktree must survive");
        assert!(branch_exists(&root, &wt_d.branch_name).await);
        assert!(std::fs::read_to_string(wt_d.path.join("d.txt")).unwrap() == "wip\n");
    }

    #[tokio::test]
    async fn create_worktree_archives_committed_unmerged_work_on_rerun() {
        // #515: a clean worktree can still hold committed-but-unmerged work.
        // Re-running with the same ids must archive that branch and checkout,
        // not force-delete them.
        let (_dir, root) = init_repo().await;

        let wt1 = WorktreeManager::create_worktree(&root, "team-rerun", "agent-y", None)
            .await
            .unwrap();
        std::fs::write(
            wt1.path.join("committed_work.txt"),
            "unique committed agent work\n",
        )
        .unwrap();
        WorktreeManager::commit_task(&wt1.path, "agent work", None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            WorktreeManager::has_uncommitted_changes(&wt1.path).await,
            WorktreeDirtyState::Clean,
            "commit_task leaves the worktree clean"
        );

        // Re-run with identical ids.
        let wt2 = WorktreeManager::create_worktree(&root, "team-rerun", "agent-y", None)
            .await
            .unwrap();
        assert!(wt2.path.exists(), "a fresh worktree must be created");

        // The committed-but-unmerged branch survives under an archived name.
        let tips = WorktreeManager::local_branch_tips(&root).await.unwrap();
        assert!(
            tips.iter()
                .any(|(name, _)| name.starts_with("kervan/worktree/team-rerun-agent-y-archived-")),
            "unmerged branch must survive under an archived name: {tips:?}"
        );

        // The committed file also survives in an archived worktree directory.
        let parent = root.join(".kervan").join("worktrees");
        let mut found = false;
        if let Ok(mut entries) = tokio::fs::read_dir(&parent).await {
            while let Ok(Some(entry)) = entries.next_entry().await {
                let path = entry.path();
                if path.is_dir() && path.to_string_lossy().contains("_archived_") {
                    if let Ok(content) = std::fs::read_to_string(path.join("committed_work.txt")) {
                        if content.contains("unique committed agent work") {
                            found = true;
                            break;
                        }
                    }
                }
            }
        }
        assert!(
            found,
            "committed-but-unmerged work must survive in an archived worktree"
        );
    }

    #[test]
    fn classify_merge_preflight_distinguishes_conflict_from_capability_error() {
        assert_eq!(
            classify_merge_preflight("", "", Some(0)),
            MergePreflight::Clean
        );
        assert_eq!(
            classify_merge_preflight("file.txt\n", "", Some(1)),
            MergePreflight::Conflict
        );
        assert_eq!(
            classify_merge_preflight("", "CONFLICT (content): x", Some(1)),
            MergePreflight::Conflict
        );
        match classify_merge_preflight(
            "",
            "error: unknown option `write-tree'\nusage: git merge-tree ...",
            Some(129),
        ) {
            MergePreflight::CapabilityError(details) => {
                assert!(details.contains("unknown option"), "got: {details}");
            }
            other => panic!("old git must be a capability error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn has_uncommitted_changes_is_three_state() {
        let (_dir, root) = init_repo().await;
        assert_eq!(
            WorktreeManager::has_uncommitted_changes(&root).await,
            WorktreeDirtyState::Clean
        );
        std::fs::write(root.join("untracked.txt"), "wip\n").unwrap();
        assert_eq!(
            WorktreeManager::has_uncommitted_changes(&root).await,
            WorktreeDirtyState::Dirty
        );

        // A directory with no git metadata cannot be inspected: fail closed.
        let outside = tempfile::tempdir().unwrap();
        assert_eq!(
            WorktreeManager::has_uncommitted_changes(outside.path()).await,
            WorktreeDirtyState::Unknown
        );
        assert!(WorktreeDirtyState::Unknown.must_preserve());
        assert!(!WorktreeDirtyState::Clean.must_preserve());
    }

    #[tokio::test]
    async fn cleanup_orphans_preserves_worktree_with_broken_git_metadata() {
        let (_dir, root) = init_repo().await;
        let wt = WorktreeManager::create_worktree(&root, "team-x", "broken", None)
            .await
            .unwrap();
        // Simulate an interrupted worktree add / dubious-ownership condition:
        // the linked worktree's git pointer is unreadable.
        std::fs::write(wt.path.join(".git"), "not a gitdir: ...\n").unwrap();

        assert_eq!(
            WorktreeManager::has_uncommitted_changes(&wt.path).await,
            WorktreeDirtyState::Unknown
        );

        WorktreeManager::cleanup_orphans(&root).await.unwrap();
        assert!(
            wt.path.exists(),
            "broken-metadata worktree must be preserved, not force-deleted"
        );
    }

    #[tokio::test]
    async fn cleanup_worktree_refuses_dirty_worktree() {
        let (_dir, root) = init_repo().await;
        let wt = WorktreeManager::create_worktree(&root, "team-dirty", "agent", None)
            .await
            .unwrap();

        // Leave uncommitted work in the checkout.
        std::fs::write(wt.path.join("wip.txt"), "uncommitted\n").unwrap();
        assert_eq!(
            WorktreeManager::has_uncommitted_changes(&wt.path).await,
            WorktreeDirtyState::Dirty
        );

        let err = WorktreeManager::cleanup_worktree(&root, &wt.path, &wt.branch_name)
            .await
            .expect_err("checked cleanup must refuse a dirty worktree");
        assert_eq!(err.code, "WORKTREE_DIRTY");
        assert!(wt.path.exists(), "dirty worktree must not be removed");
        assert!(
            branch_exists(&root, &wt.branch_name).await,
            "branch must not be deleted"
        );
    }
}
