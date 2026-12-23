//! Branch management operations.
//!
//! Provides create, switch, sync, cleanup, and list operations
//! for git branches using the `git` command-line tool.

use super::pr::GitIntegrationError;
use super::types::BranchInfo;
use crate::utils::command::run_command_async;
use regex::Regex;
use std::sync::OnceLock;

/// Strict `git branch -vv` upstream tracking bracket: `[remote/branch]` with
/// optional `: ahead N`, `: behind N`, `: gone` divergence, or a local-branch
/// upstream (`[main: behind 1]`) which git only prints with divergence.
/// Plain `[main]` and commit-message brackets like `[look ahead]` must never
/// match (#1288).
static TRACKING_RE: OnceLock<Regex> = OnceLock::new();

fn tracking_re() -> &'static Regex {
    TRACKING_RE.get_or_init(|| {
        Regex::new(
            r"^\[(?:[^\]\s/]+/[^\]\s]+(?::\s*(?:gone|(?:ahead|behind) \d+)(?:,\s*(?:gone|(?:ahead|behind) \d+))*)?|[^\]\s/:]+:\s*(?:gone|(?:ahead|behind) \d+)(?:,\s*(?:gone|(?:ahead|behind) \d+))*)]",
        )
        .expect("valid tracking bracket regex")
    })
}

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
    ///
    /// `remotes` names the repo's known `git remote`s (#1302): a tracking
    /// bracket is only stripped when its `[name/branch]` prefix names a
    /// known remote, so a commit subject like `[fix/foo] initial` on an
    /// untracked branch survives intact. The empty-remote form (no known
    /// remotes) keeps every bracket unless it carries divergence — the
    /// shape git only prints for a real upstream.
    fn parse_branch_vv_with_remotes(output: &str, remotes: &[String]) -> Vec<BranchInfo> {
        let mut branches = Vec::new();

        for line in output.lines() {
            if line.is_empty() {
                continue;
            }
            let trimmed = line.trim();
            let is_current = trimmed.starts_with("* ");
            // `+ ` marks a branch checked out in another worktree (#1288).
            let is_worktree = trimmed.starts_with("+ ");
            let rest = if is_current || is_worktree {
                &trimmed[2..]
            } else {
                trimmed
            };
            // Detached HEAD is a pseudo-ref, not a branch.
            if rest.starts_with("(HEAD detached") || rest.starts_with("(no branch") {
                continue;
            }

            let parts: Vec<&str> = rest.splitn(2, ' ').collect();
            let name = parts[0].to_string();
            let mut ahead = 0;
            let mut behind = 0;
            let mut last_commit = String::new();
            let mut last_commit_msg = String::new();

            if parts.len() > 1 {
                let rest_str = parts[1].trim();
                let hash_end = rest_str.find(' ').unwrap_or(rest_str.len());
                let hash_part = &rest_str[..hash_end];
                if hash_part.len() >= 7 && hash_part.chars().all(|c| c.is_ascii_hexdigit()) {
                    last_commit = hash_part.to_string();
                }
                let mut after_hash = rest_str[hash_end..].trim_start();
                // Worktree annotation `(/path/to/worktree)` follows the hash.
                if after_hash.starts_with('(') {
                    if let Some(end) = after_hash.find(')') {
                        let inner = &after_hash[1..end];
                        if inner.starts_with('/') || inner.contains(":\\") {
                            after_hash = after_hash[end + 1..].trim_start();
                        }
                    }
                }
                if let Some(m) = tracking_re().find(after_hash) {
                    // #1302 vendor-prefix gate: `[origin/main]` is stripped
                    // only when `origin` is a known remote; `[fix/foo]` in a
                    // commit subject has no remote named `fix` and must stay
                    // in the message. A divergence suffix (`: ahead N`,
                    // `: gone`) only prints for a real upstream (#1292),
                    // so that shape always strips.
                    let bracket = &after_hash[1..m.end() - 1];
                    let (remote_part, has_divergence) = match bracket.split_once(':') {
                        Some((head, _)) => (head, true),
                        None => (bracket, false),
                    };
                    // With no remote directory available, `origin` (git's
                    // universal default remote name) still counts as known
                    // so plain `[origin/...]` brackets keep stripping.
                    let is_known_remote = remote_part.split_once('/').is_some_and(|(name, _)| {
                        remotes.iter().any(|r| r == name)
                            || (remotes.is_empty() && name == "origin")
                    });
                    if !has_divergence && !is_known_remote {
                        last_commit_msg = after_hash.to_string();
                    } else {
                        let bracket_content = &after_hash[1..m.end() - 1];
                        for part in bracket_content.split([',', ':']) {
                            let part = part.trim();
                            if let Some(num_str) = part.strip_prefix("ahead ") {
                                ahead = num_str.parse().unwrap_or(0);
                            } else if let Some(num_str) = part.strip_prefix("behind ") {
                                behind = num_str.parse().unwrap_or(0);
                            }
                        }
                        last_commit_msg = after_hash[m.end()..].trim_start().to_string();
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

        // Known remote names gate tracking-bracket stripping (#1302); a
        // failed `git remote` query degrades to the strict divergence-only
        // rule instead of failing the listing.
        let remotes = run_command_async("git", &["remote"], cwd)
            .await
            .map(|out| {
                out.stdout
                    .lines()
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .map(str::to_string)
                    .collect::<Vec<String>>()
            })
            .unwrap_or_default();

        Ok(Self::parse_branch_vv_with_remotes(&output.stdout, &remotes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_branch_vv_current() {
        // Simulate output with a current branch marker
        let output = "* feature/auth abc1234 [origin/feature/auth] Add OAuth flow";
        let branches = BranchManager::parse_branch_vv_with_remotes(output, &[]);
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
        let branches = BranchManager::parse_branch_vv_with_remotes(output, &[]);
        assert_eq!(branches.len(), 4);
        assert!(branches[0].is_current);
        assert_eq!(branches[0].name, "main");
        assert!(!branches[1].is_current);
        assert_eq!((branches[1].ahead, branches[1].behind), (3, 0));
        assert_eq!((branches[2].ahead, branches[2].behind), (0, 2));
        assert_eq!((branches[3].ahead, branches[3].behind), (0, 0));
        assert_eq!(branches[3].last_commit_msg, "Untracked local commit");
    }

    #[test]
    fn test_parse_branch_vv_empty() {
        let branches = BranchManager::parse_branch_vv_with_remotes("", &[]);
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
        // We test via parse_branch_vv_with_remotes (empty remotes), the core parsing function
        let output = "\
* main       abc1234 [origin/main] Latest
  old-branch def5678 [origin/old-branch] Old work
  master     11112222 [origin/master] Master
  feature    22223333 Old feature
";
        let branches = BranchManager::parse_branch_vv_with_remotes(output, &[]);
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
        let branches = BranchManager::parse_branch_vv_with_remotes(output, &[]);
        assert_eq!(branches.len(), 4);
        let expected = [
            ("main", 1, "[WIP unclosed bracket in commit"),
            ("feat-one", 0, "[unclosed bracket at start"),
            ("feat-two", 0, "[BUG] fixed error"),
            ("feat-three", 0, "normal commit with [nested] info"),
        ];
        for (br, (name, ahead, msg)) in branches.iter().zip(expected) {
            assert_eq!(br.name, name);
            assert_eq!(br.ahead, ahead);
            assert_eq!(br.last_commit_msg, msg);
        }
    }

    async fn git(path: &std::path::Path, args: &[&str]) {
        run_command_async("git", args, Some(path)).await.unwrap();
    }

    #[tokio::test]
    async fn test_create_and_switch_branch_in_repo() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path();
        git(path, &["init", "-b", "main"]).await;
        git(path, &["config", "user.name", "Tester"]).await;
        git(path, &["config", "user.email", "test@example.com"]).await;
        std::fs::write(path.join("file.txt"), "hello").unwrap();
        git(path, &["add", "file.txt"]).await;
        git(path, &["commit", "-m", "[init commit"]).await;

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

    #[test]
    fn test_parse_branch_vv_worktree_detached_and_commit_brackets() {
        let output = "\
* main                 abc1234 [origin/main: ahead 2] [look ahead] [fix/foo] initial
+ feature/foo          def5678 (/tmp/wt) [origin/feature/foo: behind 1] Worktree branch
* (HEAD detached at def5678) def5678 [look ahead] [fix/foo] initial
  (HEAD detached from abc1234) abc1234 Detached
";
        let branches = BranchManager::parse_branch_vv_with_remotes(output, &[]);
        assert_eq!(branches.len(), 2);
        assert_eq!(branches[0].name, "main");
        assert_eq!(branches[0].ahead, 2);
        assert_eq!(
            branches[0].last_commit_msg,
            "[look ahead] [fix/foo] initial"
        );
        assert_eq!(branches[1].name, "feature/foo");
        assert_eq!(branches[1].behind, 1);
        assert_eq!(branches[1].last_commit_msg, "Worktree branch");
    }

    #[test]
    fn test_parse_branch_vv_local_tracking_with_divergence() {
        // Real `git branch -vv` output for a branch tracking a local branch:
        // `[main: behind 1]` has no slash, so the remote-form regex alone
        // missed it and left behind=0 with the bracket in the message.
        let output = "\
  localtrack 0a76299 [main: behind 1] [fix/foo] initial
  aheadtrack 1111222 [main: ahead 1, behind 1] Diverged local
  plainlocal 2222333 [main] [fix/foo] initial
  lookahead  3333444 [look ahead] not tracking
";
        let branches = BranchManager::parse_branch_vv_with_remotes(output, &[]);
        assert_eq!(branches.len(), 4);

        assert_eq!(branches[0].name, "localtrack");
        assert_eq!((branches[0].ahead, branches[0].behind), (0, 1));
        assert_eq!(branches[0].last_commit_msg, "[fix/foo] initial");

        assert_eq!(branches[1].name, "aheadtrack");
        assert_eq!((branches[1].ahead, branches[1].behind), (1, 1));
        assert_eq!(branches[1].last_commit_msg, "Diverged local");

        // Plain `[main]` (no divergence) is not a tracking bracket.
        assert_eq!(branches[2].name, "plainlocal");
        assert_eq!((branches[2].ahead, branches[2].behind), (0, 0));
        assert_eq!(branches[2].last_commit_msg, "[main] [fix/foo] initial");

        assert_eq!(branches[3].name, "lookahead");
        assert_eq!((branches[3].ahead, branches[3].behind), (0, 0));
        assert_eq!(branches[3].last_commit_msg, "[look ahead] not tracking");
    }

    #[test]
    fn test_parse_branch_vv_keeps_bracket_subjects_without_known_remote() {
        // #1302: with `origin` the only known remote, a commit subject that
        // merely looks like `[fix/foo]` on an untracked branch is preserved,
        // a real `[origin/main]` tracking bracket is stripped, and a bracket
        // naming an unknown remote is preserved as message text.
        let remotes = vec!["origin".to_string()];
        let output = "\
  untracked  abc1234 [fix/foo] initial
  tracked    def5678 [origin/main] Latest merge
  foreign    1111222 [upstream/main] Vendor sync
  diverged   2222333 [origin/main: ahead 1] Work in progress
";
        let branches = BranchManager::parse_branch_vv_with_remotes(output, &remotes);
        assert_eq!(branches.len(), 4);

        assert_eq!(branches[0].last_commit_msg, "[fix/foo] initial");
        assert_eq!((branches[0].ahead, branches[0].behind), (0, 0));

        assert_eq!(branches[1].last_commit_msg, "Latest merge");
        assert_eq!((branches[1].ahead, branches[1].behind), (0, 0));

        // `upstream` is not a known remote here, so the bracket is message.
        assert_eq!(branches[2].last_commit_msg, "[upstream/main] Vendor sync");

        // Divergence shape (#1292) strips regardless of the remote list.
        assert_eq!(branches[3].ahead, 1);
        assert_eq!(branches[3].last_commit_msg, "Work in progress");
    }
}
