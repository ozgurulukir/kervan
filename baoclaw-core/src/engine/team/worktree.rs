//! Ephemeral Git Worktree isolation engine for parallel multi-agent team tasks.
//!
//! Provides isolated working directories (`.baoclaw/worktrees/<team_id>-<agent_id>`)
//! for concurrent sub-agents in DAG waves, preventing working tree collisions
//! and performing pre-flight conflict checks before merging changes back.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use super::executor::TeamError;
use crate::utils::command::run_command_async;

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
            .join(".baoclaw")
            .join("worktrees")
            .join(format!("{}-{}", safe_team_id, safe_agent_id));
        let branch_name = format!("baoclaw/worktree/{}-{}", safe_team_id, safe_agent_id);

        // Ensure parent directory exists and has a .gitignore to keep parent repo clean
        let parent_dir = repo_root.join(".baoclaw").join("worktrees");
        let _ = tokio::fs::create_dir_all(&parent_dir).await;
        let gitignore_file = parent_dir.join(".gitignore");
        if !gitignore_file.exists() {
            let _ = tokio::fs::write(&gitignore_file, "*\n!.gitignore\n").await;
        }

        // Clean up prior residue if branch or dir exists
        let _ = Self::cleanup_worktree(repo_root, &worktree_dir, &branch_name).await;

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
    /// 3. Hermetic fallback (`"BaoClaw SubAgent"`, `"subagent@baoclaw.local"`) only if git config is empty.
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
            .unwrap_or_else(|| "BaoClaw SubAgent".to_string());

        let resolved_email = custom_email
            .or(git_email)
            .unwrap_or_else(|| "subagent@baoclaw.local".to_string());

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
    pub async fn merge_task_branch(
        repo_root: &Path,
        target_branch: &str,
        source_branch: &str,
        strategy: GitMergeStrategy,
        author: Option<&GitAuthorConfig>,
    ) -> Result<MergeOutcome, TeamError> {
        // Check if source branch has any new commits relative to target
        let rev_range = format!("{}..{}", target_branch, source_branch);
        let log = run_command_async("git", &["log", &rev_range, "--oneline"], Some(repo_root))
            .await
            .map_err(|e| {
                TeamError::new("GIT_IO_ERROR", format!("Failed to log branch diff: {}", e))
            })?;

        if log.stdout.trim().is_empty() {
            return Ok(MergeOutcome::NoChanges);
        }

        // Pre-flight check via git merge-tree (does NOT touch working tree)
        let test_merge = run_command_async(
            "git",
            &[
                "merge-tree",
                "--write-tree",
                "--name-only",
                target_branch,
                source_branch,
            ],
            Some(repo_root),
        )
        .await
        .map_err(|e| {
            TeamError::new(
                "GIT_IO_ERROR",
                format!("Failed to execute merge-tree: {}", e),
            )
        })?;

        if !test_merge.success()
            || test_merge.stdout.contains("CONFLICT")
            || test_merge.stderr.contains("CONFLICT")
        {
            let conflicted_files = Self::extract_conflicts(&test_merge.stdout, &test_merge.stderr);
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

        match strategy {
            GitMergeStrategy::Squash => {
                // Pre-flight verified clean: squash-merge into repo_root working tree without committing
                let squash = run_command_async(
                    "git",
                    &["merge", "--squash", source_branch],
                    Some(repo_root),
                )
                .await
                .map_err(|e| {
                    TeamError::new("GIT_IO_ERROR", format!("Failed to squash merge: {}", e))
                })?;

                if !squash.success() {
                    let _ = run_command_async("git", &["reset", "--hard", "HEAD"], Some(repo_root))
                        .await;
                    return Err(TeamError::new(
                        "SQUASH_MERGE_FAILED",
                        squash.stderr.trim().to_string(),
                    ));
                }

                // Query staged files
                let diff_out =
                    run_command_async("git", &["diff", "--cached", "--name-only"], Some(repo_root))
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
                let is_ancestor = run_command_async(
                    "git",
                    &["merge-base", "--is-ancestor", target_branch, source_branch],
                    Some(repo_root),
                )
                .await
                .map(|o| o.success())
                .unwrap_or(false);

                if is_ancestor {
                    let ff = run_command_async(
                        "git",
                        &["merge", "--ff-only", source_branch],
                        Some(repo_root),
                    )
                    .await
                    .map_err(|e| {
                        TeamError::new("GIT_IO_ERROR", format!("Failed to fast-forward: {}", e))
                    })?;

                    if ff.success() {
                        let sha_out =
                            run_command_async("git", &["rev-parse", "HEAD"], Some(repo_root))
                                .await
                                .map_err(|e| {
                                    TeamError::new(
                                        "GIT_IO_ERROR",
                                        format!("Failed to get SHA: {}", e),
                                    )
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
                let merge = run_command_async("git", &merge_args, Some(repo_root))
                    .await
                    .map_err(|e| {
                        TeamError::new("GIT_IO_ERROR", format!("Failed to merge branch: {}", e))
                    })?;

                if !merge.success() {
                    let _ = run_command_async("git", &["merge", "--abort"], Some(repo_root)).await;
                    return Err(TeamError::new(
                        "MERGE_FAILED",
                        merge.stderr.trim().to_string(),
                    ));
                }

                let sha_out = run_command_async("git", &["rev-parse", "HEAD"], Some(repo_root))
                    .await
                    .map_err(|e| {
                        TeamError::new("GIT_IO_ERROR", format!("Failed to get SHA: {}", e))
                    })?;

                Ok(MergeOutcome::ThreeWaySuccess {
                    commit_sha: sha_out.stdout.trim().to_string(),
                })
            }
        }
    }

    /// Clean up a specific worktree and delete its ephemeral branch.
    pub async fn cleanup_worktree(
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
        let expected_base = repo_root.join(".baoclaw").join("worktrees");
        if worktree_path.starts_with(&expected_base) && worktree_path.exists() {
            let _ = tokio::fs::remove_dir_all(worktree_path).await;
        }
        let _ = run_command_async("git", &["worktree", "prune"], Some(repo_root)).await;
        Ok(())
    }

    /// Prune orphaned worktrees and dangling branches in `.baoclaw/worktrees/`.
    pub async fn cleanup_orphans(repo_root: &Path) -> Result<usize, TeamError> {
        if !Self::is_git_repo(repo_root).await {
            return Ok(0);
        }

        let base_dir = repo_root.join(".baoclaw").join("worktrees");
        let mut pruned = 0;

        if base_dir.exists() {
            if let Ok(mut entries) = tokio::fs::read_dir(&base_dir).await {
                while let Ok(Some(entry)) = entries.next_entry().await {
                    let path = entry.path();
                    if path.is_dir() {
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
        }

        let _ = run_command_async("git", &["worktree", "prune"], Some(repo_root)).await;

        // Delete all dangling baoclaw/worktree/* branches
        if let Ok(branches_out) = run_command_async(
            "git",
            &[
                "for-each-ref",
                "--format=%(refname:short)",
                "refs/heads/baoclaw/worktree/",
            ],
            Some(repo_root),
        )
        .await
        {
            for branch in branches_out
                .stdout
                .lines()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
            {
                let _ = run_command_async("git", &["branch", "-D", branch], Some(repo_root)).await;
            }
        }

        Ok(pruned)
    }

    /// Sanitize an identifier for safe filesystem path and git branch name usage.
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
        if cleaned.is_empty() {
            "unnamed".to_string()
        } else {
            cleaned
        }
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
