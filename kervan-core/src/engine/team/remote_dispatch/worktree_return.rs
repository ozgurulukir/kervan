//! Remote worktree return leg (#1442): materializes the patch a peer produced
//! from its isolated worktree into a local worktree of the caller's checkout,
//! so the normal `merge_one_agent_worktree` harvest merges it (or fails loudly).
//!
//! Peer-supplied patch bytes are untrusted: they are size-capped, applied with
//! `git apply` (which rejects absolute paths and `..` traversal and runs no git
//! hooks), and never committed by this leg — the executor's existing
//! `apply_agent_outcome` + `merge_one_agent_worktree` path owns commit/merge/
//! conflict handling and cleanup.

use crate::engine::team::worktree::WorktreeManager;
use crate::utils::command::run_command_async;
use std::path::{Path, PathBuf};

use super::MAX_WORKTREE_PATCH_BYTES;

/// Worktree fields advertised by the executing node's attested response.
#[derive(Debug, Default)]
pub(super) struct RemoteWorktreeResponse {
    pub execution_dir: Option<String>,
    pub worktree_branch: Option<String>,
    pub patch: Option<String>,
    pub retained_reason: Option<String>,
}

/// Parses the worktree return fields from a scrubbed response payload.
pub(super) fn parse_worktree_response(data: &serde_json::Value) -> RemoteWorktreeResponse {
    let str_field = |key: &str| {
        data.get(key)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    RemoteWorktreeResponse {
        execution_dir: str_field("execution_dir"),
        worktree_branch: str_field("worktree_branch"),
        patch: str_field("worktree_patch"),
        retained_reason: str_field("worktree_retained_reason"),
    }
}

/// The local worktree created to receive a peer's patch.
#[derive(Clone, Debug)]
pub(super) struct ReturnedWorktree {
    pub path: PathBuf,
    pub branch: String,
}

/// Applies a returned patch onto a fresh local worktree of `cwd`.
///
/// Returns `(worktree, error)`: `worktree` is `None` when no patch was
/// advertised or creation failed; `error` is `Some` on any failure, with the
/// local and peer paths named. On apply failure the patch file is left in the
/// worktrees parent directory so the returned bytes stay inspectable and the
/// local worktree is preserved by the harvest path.
pub(super) async fn materialize_returned_worktree(
    cwd: &Path,
    team_id: &str,
    agent_id: &str,
    base_ref: Option<&str>,
    response: &RemoteWorktreeResponse,
) -> (Option<ReturnedWorktree>, Option<String>) {
    let Some(patch) = response.patch.as_deref().filter(|p| !p.is_empty()) else {
        return (None, None);
    };
    if patch.len() > MAX_WORKTREE_PATCH_BYTES {
        return (
            None,
            Some(format!(
                "Remote worktree patch for agent '{agent_id}' is {} bytes (cap {}); refusing to apply. Peer execution dir: {:?}, branch: {:?}",
                patch.len(),
                MAX_WORKTREE_PATCH_BYTES,
                response.execution_dir,
                response.worktree_branch
            )),
        );
    }
    let wt = match WorktreeManager::create_worktree(cwd, team_id, agent_id, base_ref).await {
        Ok(wt) => wt,
        Err(e) => {
            return (
                None,
                Some(format!(
                    "Failed to create local worktree to receive remote agent '{agent_id}' patch: {e}. \
                     Peer execution dir: {:?}, branch: {:?}",
                    response.execution_dir, response.worktree_branch
                )),
            );
        }
    };
    let returned = ReturnedWorktree {
        path: wt.path,
        branch: wt.branch_name,
    };

    // Keep the patch file outside the worktree tree proper (in the worktrees
    // parent) so `git status` of the checkout is unaffected by our scaffolding,
    // yet the path is still inside the caller's repo for inspection.
    let patch_path = returned
        .path
        .parent()
        .unwrap_or(&returned.path)
        .join(format!(
            "{}.remote-return.patch",
            returned.branch.replace('/', "_")
        ));
    if let Err(e) = tokio::fs::write(&patch_path, patch).await {
        return (
            Some(returned.clone()),
            Some(format!(
                "Failed to stage remote patch for agent '{agent_id}' at '{}': {e}. Local worktree '{}' preserved; peer execution dir {:?}",
                patch_path.display(),
                returned.path.display(),
                response.execution_dir
            )),
        );
    }
    let patch_arg = patch_path.to_string_lossy().to_string();
    for flag in ["--check", ""] {
        let mut args = vec!["apply"];
        if !flag.is_empty() {
            args.push(flag);
        }
        args.push(&patch_arg);
        let failure = match run_command_async("git", &args, Some(&returned.path)).await {
            Ok(out) if out.success() => None,
            Ok(out) => Some(out.stderr.trim().to_string()),
            Err(e) => Some(e.to_string()),
        };
        if let Some(details) = failure {
            return (
                Some(returned.clone()),
                Some(format!(
                    "Failed to apply remote worktree patch for agent '{agent_id}' (git apply{flag}): {details}. \
                     Patch preserved at '{}'; local worktree '{}' retained; peer execution dir {:?}, branch {:?}",
                    patch_path.display(),
                    returned.path.display(),
                    response.execution_dir,
                    response.worktree_branch
                )),
            );
        }
    }
    let _ = tokio::fs::remove_file(&patch_path).await;
    (Some(returned), None)
}

#[cfg(test)]
mod worktree_return_tests;
