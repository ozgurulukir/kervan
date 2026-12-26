//! Grant bookkeeping for boundary approvals and one-time directory access.

use crate::tools::allow_always::AllowAlwaysGrant;

use super::PermissionChannels;

pub(super) async fn record_dir_grant(
    granted_dirs: &crate::permissions::GrantedSearchDirs,
    manager_lock: &tokio::sync::RwLock<crate::permissions::manager::PermissionManager>,
    grant_dir: std::path::PathBuf,
    is_write: bool,
    persist_grants: bool,
) {
    push_granted_dir(granted_dirs, grant_dir.clone());
    let dir_str = grant_dir.to_string_lossy().to_string();
    let ctx = {
        let manager = manager_lock.write().await;
        manager.update_context(|c| {
            let list = if is_write {
                &mut c.additional_write_dirs
            } else {
                &mut c.additional_search_dirs
            };
            if !list.contains(&dir_str) {
                list.push(dir_str.clone());
            }
        });
        persist_grants.then(|| manager.get_context())
    };
    if let Some(ctx) = ctx {
        crate::permissions::persist_context_to_config(&ctx);
    }
}

/// Record an "Always allow" decision. The grant scope is EXACTLY the target
/// the prompt showed — a single-file approval grants that file, never its
/// parent directory (issue #417: approving `FileWrite ~/.ssh/authorized_keys`
/// used to widen to `~/.ssh` and persist it into config.json forever). A
/// directory (Glob/Grep `path`), which is what the prompt displayed.
pub(super) async fn record_allow_always_grant(
    permission: &PermissionChannels,
    tool_name: &str,
    grant: AllowAlwaysGrant,
    search_grant: Option<std::path::PathBuf>,
    write_grant: Option<std::path::PathBuf>,
    persist_grants: bool,
) {
    if let Some(target) = search_grant {
        record_dir_grant(
            &permission.bridge.granted_dirs,
            &permission.bridge.manager,
            target,
            false,
            persist_grants,
        )
        .await;
    } else if let Some(target) = write_grant {
        record_dir_grant(
            &permission.bridge.granted_write_dirs,
            &permission.bridge.manager,
            target,
            true,
            persist_grants,
        )
        .await;
    } else {
        let rule = match grant {
            AllowAlwaysGrant::WholeTool => None,
            AllowAlwaysGrant::Exact(rule) => Some(rule),
            // Nothing to persist: an approval the deriver could not scope
            // covers this call only.
            AllowAlwaysGrant::OneShot => return,
        };
        let ctx = {
            let manager = permission.bridge.manager.write().await;
            manager.add_allow_always_rule("user", tool_name, rule);
            persist_grants.then(|| manager.get_context())
        };
        if let Some(ctx) = ctx {
            crate::permissions::persist_context_to_config(&ctx);
        }
    }
}

/// Whether `target` is covered by a live grant. Grants may be directories
/// (Glob/Grep `path` targets) or EXACT file paths (single-file "Always
/// allow" approvals, issue #417) — hence the `d == target` arm: a file
/// grant covers exactly that file, never its siblings.
pub(super) fn dir_granted(
    granted_dirs: &crate::permissions::GrantedSearchDirs,
    target: &std::path::Path,
) -> bool {
    let guard = match granted_dirs.read() {
        Ok(g) => g,
        Err(_) => return false,
    };
    if guard.is_empty() {
        return false;
    }
    guard.iter().any(|d| d == target || target.starts_with(d))
}

pub(super) fn push_granted_dir(
    granted_dirs: &crate::permissions::GrantedSearchDirs,
    dir: std::path::PathBuf,
) {
    if let Ok(mut dirs) = granted_dirs.write() {
        dirs.push(dir);
    }
}

/// One-shot search-dir grant: pushes `dir` on creation and removes exactly
/// that entry (by identity, not position) when dropped — safe under the
/// parallel execution of concurrency-safe tools, and leak-free if the
/// executor future is dropped mid-call.
pub(super) struct OneShotGrantGuard {
    granted_dirs: crate::permissions::GrantedSearchDirs,
    dir: std::path::PathBuf,
}

impl OneShotGrantGuard {
    pub(super) fn push(
        granted_dirs: &crate::permissions::GrantedSearchDirs,
        dir: std::path::PathBuf,
    ) -> Self {
        push_granted_dir(granted_dirs, dir.clone());
        Self {
            granted_dirs: crate::permissions::GrantedSearchDirs::clone(granted_dirs),
            dir,
        }
    }
}

impl Drop for OneShotGrantGuard {
    fn drop(&mut self) {
        if let Ok(mut dirs) = self.granted_dirs.write() {
            if let Some(pos) = dirs.iter().position(|d| d == &self.dir) {
                dirs.remove(pos);
            }
        }
    }
}
