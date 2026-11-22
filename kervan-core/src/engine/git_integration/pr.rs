//! PR (Pull Request) management via GitHub CLI (`gh`).
//!
//! Provides create/list operations for pull requests using the `gh`
//! command-line tool. Merging is performed by the team executor, not here.

use super::types::PrInfo;
use crate::utils::command::run_command_async;

/// Error type for git integration operations.
#[derive(Debug, thiserror::Error)]
pub enum GitIntegrationError {
    #[error("gh CLI not found — please install GitHub CLI: https://cli.github.com")]
    GhCliNotFound,
    #[error("not inside a git repository")]
    NotAGitRepo,
    #[error("authentication failed — run `gh auth login` first")]
    AuthenticationFailed,
    #[error("merge conflict detected — resolve conflicts before merging")]
    MergeConflict,
    #[error("git command failed: {0}")]
    CommandFailed(String),
    #[error("JSON parse error: {0}")]
    JsonParseError(#[from] serde_json::Error),
    #[error("IO error: {0}")]
    IoError(#[from] std::io::Error),
    #[error("UTF-8 error: {0}")]
    Utf8Error(#[from] std::string::FromUtf8Error),
}

/// Manages GitHub pull requests using the `gh` CLI tool.
pub struct PrManager;

impl PrManager {
    /// Check whether `gh` CLI is available.
    pub async fn is_gh_available() -> bool {
        run_command_async("gh", &["--version"], None)
            .await
            .map(|o| o.success())
            .unwrap_or(false)
    }

    /// Ensure the `gh` CLI is installed, returning a friendly error otherwise.
    async fn ensure_gh() -> Result<(), GitIntegrationError> {
        if !Self::is_gh_available().await {
            return Err(GitIntegrationError::GhCliNotFound);
        }
        Ok(())
    }

    /// #456: the repo check runs in the CALLER's workspace.
    async fn ensure_git_repo_in(cwd: Option<&std::path::Path>) -> Result<(), GitIntegrationError> {
        let output = run_command_async("git", &["rev-parse", "--is-inside-work-tree"], cwd)
            .await
            .map_err(|_| GitIntegrationError::NotAGitRepo)?;
        if !output.success() {
            return Err(GitIntegrationError::NotAGitRepo);
        }
        Ok(())
    }

    /// Create a new pull request.
    ///
    /// # Arguments
    /// * `title` - PR title
    /// * `body` - PR description (optional)
    /// * `base` - Target branch (optional, defaults to repo default)
    ///
    /// Returns the created PR info parsed from `gh pr create --json` output.
    pub async fn create_pr(
        title: &str,
        body: Option<&str>,
        base: Option<&str>,
        head: Option<&str>,
        cwd: Option<&std::path::Path>,
    ) -> Result<PrInfo, GitIntegrationError> {
        Self::ensure_gh().await?;
        Self::ensure_git_repo_in(cwd).await?;

        let args = [
            "pr",
            "create",
            "--title",
            title,
            "--json",
            "number,title,body,state,baseRefName,headRefName,author{login},createdAt,url",
        ];

        let mut dynamic_args: Vec<String> = Vec::new();
        if let Some(b) = body {
            dynamic_args.push("--body".to_string());
            dynamic_args.push(b.to_string());
        }
        if let Some(b) = base {
            dynamic_args.push("--base".to_string());
            dynamic_args.push(b.to_string());
        }
        if let Some(h) = head {
            dynamic_args.push("--head".to_string());
            dynamic_args.push(h.to_string());
        }

        // Build the full args slice
        let dynamic_refs: Vec<&str> = dynamic_args.iter().map(|s| s.as_str()).collect();
        let all_args: Vec<&str> = args.iter().chain(dynamic_refs.iter()).copied().collect();

        // #456: the PR is created in the caller's session workspace, never
        // the daemon process cwd.
        let output = run_command_async("gh", &all_args, cwd)
            .await
            .map_err(GitIntegrationError::IoError)?;

        if !output.success() {
            let stderr_lower = output.stderr.to_lowercase();

            if stderr_lower.contains("auth") || stderr_lower.contains("unauthorized") {
                return Err(GitIntegrationError::AuthenticationFailed);
            }
            if stderr_lower.contains("conflict") {
                return Err(GitIntegrationError::MergeConflict);
            }
            return Err(GitIntegrationError::CommandFailed(output.stderr));
        }

        let pr: PrInfo = serde_json::from_str(output.stdout.trim())?;
        Ok(pr)
    }

    /// List pull requests with optional state filter.
    ///
    /// # Arguments
    /// * `state` - Filter by state: "open", "closed", "merged", or None for all
    pub async fn list_prs(
        state: Option<&str>,
        cwd: Option<&std::path::Path>,
    ) -> Result<Vec<PrInfo>, GitIntegrationError> {
        Self::ensure_gh().await?;
        Self::ensure_git_repo_in(cwd).await?;

        let args = [
            "pr",
            "list",
            "--json",
            "number,title,body,state,baseRefName,headRefName,author{login},createdAt,url",
        ];

        let mut dynamic_args: Vec<String> = Vec::new();
        if let Some(s) = state {
            dynamic_args.push("--state".to_string());
            dynamic_args.push(s.to_string());
        }
        dynamic_args.push("--limit".to_string());
        dynamic_args.push("100".to_string());

        let dynamic_refs: Vec<&str> = dynamic_args.iter().map(|s| s.as_str()).collect();
        let all_args: Vec<&str> = args.iter().chain(dynamic_refs.iter()).copied().collect();

        // #456: listed in the caller's session workspace.
        let output = run_command_async("gh", &all_args, cwd)
            .await
            .map_err(GitIntegrationError::IoError)?;

        if !output.success() {
            return Err(GitIntegrationError::CommandFailed(output.stderr));
        }

        let prs: Vec<PrInfo> = serde_json::from_str(output.stdout.trim())?;
        Ok(prs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The CWD_LOCK guard must stay held across the await so the process-wide cwd
    // stays pinned to the temp dir for the duration of the git call.
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn test_ensure_git_repo_in_non_repo() {
        // Create a temp dir that is NOT a git repo
        let tmp = tempfile::tempdir().unwrap();
        let _cwd_guard = match super::super::CWD_LOCK.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(), // a sibling test panicked; recover and still restore cwd
        };
        let cwd = std::env::current_dir().unwrap();
        std::env::set_current_dir(tmp.path()).unwrap();

        let result = PrManager::ensure_git_repo_in(None).await;

        std::env::set_current_dir(&cwd).unwrap();

        match result {
            Err(GitIntegrationError::NotAGitRepo) => {} // expected
            Err(GitIntegrationError::IoError(_)) => {}  // also acceptable (git not installed)
            other => panic!("Expected NotAGitRepo or IoError, got: {:?}", other),
        }
    }
}
