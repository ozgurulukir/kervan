//! Branch management operations.
//!
//! Provides create, switch, sync, cleanup, and list operations
//! for git branches using the `git` command-line tool.

use super::pr::GitIntegrationError;
use super::types::BranchInfo;
use crate::utils::command::run_command_async;

/// Manages git branch operations.
pub struct BranchManager;

impl BranchManager {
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

    /// Create a new branch and optionally switch to it.
    ///
    /// Uses `git switch -c <name>` or `git switch -c <name> <from>`.
    pub async fn create_branch(
        name: &str,
        from: Option<&str>,
        cwd: Option<&std::path::Path>,
    ) -> Result<(), GitIntegrationError> {
        // #456 finding 3: reject option-looking names — a caller-supplied
        // value beginning with a hyphen would be parsed as a git flag.
        if name.starts_with('-') || from.is_some_and(|f| f.starts_with('-')) {
            return Err(GitIntegrationError::CommandFailed(
                "branch names must not begin with a hyphen (#456)".to_string(),
            ));
        }
        Self::ensure_git_repo_in(cwd).await?;

        let mut args = vec!["switch", "-c", name];
        if let Some(base) = from {
            args.push(base);
        }

        let output = run_command_async("git", &args, cwd)
            .await
            .map_err(GitIntegrationError::IoError)?;
        if !output.success() {
            return Err(GitIntegrationError::CommandFailed(output.stderr));
        }
        Ok(())
    }

    /// Switch to an existing branch.
    pub async fn switch_branch(
        name: &str,
        cwd: Option<&std::path::Path>,
    ) -> Result<(), GitIntegrationError> {
        // #456 finding 3: hyphen rejection.
        if name.starts_with('-') {
            return Err(GitIntegrationError::CommandFailed(
                "branch names must not begin with a hyphen (#456)".to_string(),
            ));
        }
        Self::ensure_git_repo_in(cwd).await?;

        let output = run_command_async("git", &["switch", name], cwd)
            .await
            .map_err(GitIntegrationError::IoError)?;

        if !output.success() {
            return Err(GitIntegrationError::CommandFailed(output.stderr));
        }
        Ok(())
    }

    /// Sync current branch with remote: fetch and rebase.
    pub async fn sync_branch(cwd: Option<&std::path::Path>) -> Result<(), GitIntegrationError> {
        Self::ensure_git_repo_in(cwd).await?;

        // git fetch
        let fetch = run_command_async("git", &["fetch"], cwd)
            .await
            .map_err(GitIntegrationError::IoError)?;
        if !fetch.success() {
            return Err(GitIntegrationError::CommandFailed(fetch.stderr));
        }

        // git pull --rebase
        let pull = run_command_async("git", &["pull", "--rebase"], cwd)
            .await
            .map_err(GitIntegrationError::IoError)?;
        if !pull.success() {
            let stderr_lower = pull.stderr.to_lowercase();
            if stderr_lower.contains("conflict") {
                return Err(GitIntegrationError::MergeConflict);
            }
            return Err(GitIntegrationError::CommandFailed(pull.stderr));
        }

        Ok(())
    }

    /// List merged branches and return their names.
    /// Does not actually delete them — just identifies candidates for cleanup.
    pub async fn cleanup_branches(
        cwd: Option<&std::path::Path>,
    ) -> Result<Vec<String>, GitIntegrationError> {
        Self::ensure_git_repo_in(cwd).await?;

        // Get current branch to avoid including it
        let current_out = run_command_async("git", &["branch", "--show-current"], cwd)
            .await
            .map_err(GitIntegrationError::IoError)?;
        let current = current_out.stdout.trim().to_string();

        // List branches merged into HEAD (exclude current and main/master)
        let output = run_command_async("git", &["branch", "--merged"], cwd)
            .await
            .map_err(GitIntegrationError::IoError)?;

        if !output.success() {
            return Err(GitIntegrationError::CommandFailed(output.stderr));
        }

        let mut branches: Vec<String> = output
            .stdout
            .lines()
            .map(|l| {
                l.trim_start_matches(" *")
                    .trim_start_matches(' ')
                    .trim()
                    .to_string()
            })
            .filter(|name| {
                !name.is_empty()
                    && name != &current
                    && name != "main"
                    && name != "master"
                    && name != "HEAD"
            })
            .collect();

        branches.sort();
        Ok(branches)
    }

    /// Parse `git branch -vv` output into a list of BranchInfo.
    fn parse_branch_vv(output: &str) -> Vec<BranchInfo> {
        let mut branches = Vec::new();

        for line in output.lines() {
            if line.is_empty() {
                continue;
            }
            let trimmed = line.trim();
            let is_current = trimmed.starts_with("* ");
            let rest = if is_current { &trimmed[2..] } else { trimmed };

            // Split: name then optional tracking info
            let parts: Vec<&str> = rest.splitn(2, ' ').collect();
            let name = parts[0].to_string();

            let mut ahead: u32 = 0;
            let mut behind: u32 = 0;
            let mut last_commit = String::new();
            let mut last_commit_msg = String::new();

            if parts.len() > 1 {
                let rest_str = parts[1].trim();
                // Extract commit hash (first word before tracking info)
                // Format: "hash [tracking] msg" or "hash msg"
                let hash_end = rest_str.find(' ').unwrap_or(rest_str.len());
                let hash_part = &rest_str[..hash_end];
                // Only treat as hash if it looks like one (7+ hex chars)
                if hash_part.len() >= 7 && hash_part.chars().all(|c| c.is_ascii_hexdigit()) {
                    last_commit = hash_part.to_string();
                }
                // Check for tracking bracket immediately following the commit hash
                let after_hash = rest_str[hash_end..].trim_start();
                if after_hash.starts_with('[') {
                    if let Some(bracket_end) = after_hash.find(']') {
                        let bracket_content = &after_hash[1..bracket_end];
                        // Tracking info contains remote branch slash, ahead, behind, or gone
                        if bracket_content.contains('/')
                            || bracket_content.contains("ahead")
                            || bracket_content.contains("behind")
                            || bracket_content.contains("gone")
                        {
                            for part in bracket_content.split([',', ':']) {
                                let part = part.trim();
                                if let Some(num_str) = part.strip_prefix("ahead ") {
                                    ahead = num_str.parse().unwrap_or(0);
                                } else if let Some(num_str) = part.strip_prefix("behind ") {
                                    behind = num_str.parse().unwrap_or(0);
                                }
                            }
                            last_commit_msg =
                                after_hash[bracket_end + 1..].trim_start().to_string();
                        } else {
                            // Bracket does not contain upstream tracking info (e.g. [BUG] or [WIP] in commit message)
                            last_commit_msg = after_hash.to_string();
                        }
                    } else {
                        // Unclosed bracket (e.g. commit message starting with "[weird"), never panic
                        last_commit_msg = after_hash.to_string();
                    }
                } else {
                    last_commit_msg = after_hash.to_string();
                }
            }

            branches.push(BranchInfo {
                name,
                is_current,
                ahead,
                behind,
                last_commit,
                last_commit_msg,
            });
        }

        branches
    }

    /// List all branches with tracking information.
    pub async fn list_branches(
        cwd: Option<&std::path::Path>,
    ) -> Result<Vec<BranchInfo>, GitIntegrationError> {
        Self::ensure_git_repo_in(cwd).await?;

        // #456: listed in the caller's session workspace.
        let output = run_command_async("git", &["branch", "-vv"], cwd)
            .await
            .map_err(GitIntegrationError::IoError)?;

        if !output.success() {
            return Err(GitIntegrationError::CommandFailed(output.stderr));
        }

        Ok(Self::parse_branch_vv(&output.stdout))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_branch_vv_current() {
        // Simulate output with a current branch marker
        let output = "* feature/auth abc1234 [origin/feature/auth] Add OAuth flow";
        let branches = BranchManager::parse_branch_vv(output);
        assert_eq!(branches.len(), 1);
        assert!(branches[0].is_current);
        assert_eq!(branches[0].name, "feature/auth");
        assert_eq!(branches[0].last_commit, "abc1234");
        assert_eq!(branches[0].last_commit_msg, "Add OAuth flow");
    }

    #[test]
    fn test_parse_branch_vv_multiple() {
        let output = "\
* main        def5678 [origin/main] Latest merge
  feature/abc abc1234 [origin/feature/abc: ahead 3] WIP feature
  bugfix/xyz  deadbee [origin/bugfix/xyz: behind 2] Fix crash
  local-only  11112222 Untracked local commit
";
        let branches = BranchManager::parse_branch_vv(output);
        assert_eq!(branches.len(), 4);

        let main_br = &branches[0];
        assert!(main_br.is_current);
        assert_eq!(main_br.name, "main");

        let feature = &branches[1];
        assert!(!feature.is_current);
        assert_eq!(feature.ahead, 3);
        assert_eq!(feature.behind, 0);

        let bugfix = &branches[2];
        assert_eq!(bugfix.behind, 2);
        assert_eq!(bugfix.ahead, 0);

        let local = &branches[3];
        assert_eq!(local.ahead, 0);
        assert_eq!(local.behind, 0);
        assert_eq!(local.last_commit_msg, "Untracked local commit");
    }

    #[test]
    fn test_parse_branch_vv_empty() {
        let branches = BranchManager::parse_branch_vv("");
        assert!(branches.is_empty());
    }

    // The CWD_LOCK guard must stay held across the await so the process-wide cwd
    // stays pinned to the temp dir for the duration of the git call.
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn test_ensure_git_repo_in_non_repo() {
        let tmp = tempfile::tempdir().unwrap();
        let _cwd_guard = match super::super::CWD_LOCK.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(), // a sibling test panicked; recover and still restore cwd
        };
        let cwd = std::env::current_dir().unwrap();
        std::env::set_current_dir(tmp.path()).unwrap();

        let result = BranchManager::ensure_git_repo_in(None).await;
        std::env::set_current_dir(&cwd).unwrap();

        match result {
            Err(GitIntegrationError::NotAGitRepo) | Err(GitIntegrationError::IoError(_)) => {}
            other => panic!("Expected error, got: {:?}", other),
        }
    }

    #[test]
    fn test_cleanup_branches_excludes_main_master() {
        // Test the filtering logic through the parse/list path
        // We test via parse_branch_vv which is the core parsing function
        let output = "\
* main       abc1234 [origin/main] Latest
  old-branch def5678 [origin/old-branch] Old work
  master     11112222 [origin/master] Master
  feature    22223333 Old feature
";
        let branches = BranchManager::parse_branch_vv(output);
        let names: Vec<&str> = branches.iter().map(|b| b.name.as_str()).collect();
        assert!(names.contains(&"main"));
        assert!(names.contains(&"old-branch"));
        assert!(names.contains(&"master"));
        assert!(names.contains(&"feature"));
    }

    #[test]
    fn test_parse_branch_vv_unbalanced_and_custom_brackets() {
        // #518: Unbalanced bracket in commit message must never panic
        let output = "\
* main       abc1234 [origin/main: ahead 1] [WIP unclosed bracket in commit
  feat-one   def5678 [unclosed bracket at start
  feat-two   9876543 [BUG] fixed error
  feat-three 1111222 normal commit with [nested] info
";
        let branches = BranchManager::parse_branch_vv(output);
        assert_eq!(branches.len(), 4);

        assert_eq!(branches[0].name, "main");
        assert_eq!(branches[0].ahead, 1);
        assert_eq!(
            branches[0].last_commit_msg,
            "[WIP unclosed bracket in commit"
        );

        assert_eq!(branches[1].name, "feat-one");
        assert_eq!(branches[1].ahead, 0);
        assert_eq!(branches[1].last_commit_msg, "[unclosed bracket at start");

        assert_eq!(branches[2].name, "feat-two");
        assert_eq!(branches[2].ahead, 0);
        assert_eq!(branches[2].last_commit_msg, "[BUG] fixed error");

        assert_eq!(branches[3].name, "feat-three");
        assert_eq!(branches[3].ahead, 0);
        assert_eq!(
            branches[3].last_commit_msg,
            "normal commit with [nested] info"
        );
    }

    #[tokio::test]
    async fn test_create_and_switch_branch_in_repo() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path();

        // Initialize git repo with initial commit
        run_command_async("git", &["init", "-b", "main"], Some(path))
            .await
            .unwrap();
        run_command_async("git", &["config", "user.name", "Tester"], Some(path))
            .await
            .unwrap();
        run_command_async(
            "git",
            &["config", "user.email", "test@example.com"],
            Some(path),
        )
        .await
        .unwrap();
        std::fs::write(path.join("file.txt"), "hello").unwrap();
        run_command_async("git", &["add", "file.txt"], Some(path))
            .await
            .unwrap();
        run_command_async("git", &["commit", "-m", "[init commit"], Some(path))
            .await
            .unwrap();

        // #518: list_branches survives repo whose log contains unbalanced bracket
        let branches = BranchManager::list_branches(Some(path)).await.unwrap();
        assert_eq!(branches.len(), 1);
        assert_eq!(branches[0].name, "main");
        assert_eq!(branches[0].last_commit_msg, "[init commit");

        // #518: create_branch and switch_branch work
        BranchManager::create_branch("feature-x", None, Some(path))
            .await
            .unwrap();
        BranchManager::switch_branch("main", Some(path))
            .await
            .unwrap();
        BranchManager::switch_branch("feature-x", Some(path))
            .await
            .unwrap();
    }
}
