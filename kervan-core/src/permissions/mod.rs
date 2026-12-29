// Permission system - tool execution permission management

pub mod distributed_gate;
pub mod gate;
pub mod headless;
pub mod manager;
pub mod path_deny;
mod persist;

pub use distributed_gate::{
    ConsentDecision, CrossNodeConsentRequest, DistributedConsentError, DistributedConsentGate,
    RiskTier, DEFAULT_CONSENT_TIMEOUT_SECS,
};
pub use persist::{persist_manager_context_to_config, persist_manager_context_to_config_at};

use std::sync::Arc;

use manager::PermissionManager;

/// Manager + gate pair handed to a query engine so its tools can prompt the
/// user interactively. Cloned per turn into the query loop; the gate shares
/// its pending-request map across clones, but each prompt is keyed by the
/// owning `session_id`, so a `permissionResponse` only resolves prompts raised
/// by the session that sent it.
/// Live allow-list of extra directories the Glob/Grep search tools may read
/// beyond the project cwd. Seeded at startup from
/// `ToolPermissionContext::additional_search_dirs` (config
/// `extra["permissions"]`), grown by interactive "Always allow" grants in the
/// executor, and read by the tools themselves on every call — so grants apply
/// to later calls without a restart.
///
/// A worktree-scoped headless bridge (#1332) gets its own FRESH cell
/// (see [`PermissionBridge::for_worktree_root`]) carrying a copy of this list
/// plus the agent's worktree root, so the grant lives exactly as long as
/// that agent's engine and never leaks into the daemon-wide list.
pub type GrantedSearchDirs = Arc<std::sync::RwLock<Vec<std::path::PathBuf>>>;

/// Live allow-list of extra directories the FileWrite/FileEdit tools may
/// write beyond the project cwd — the write twin of [`GrantedSearchDirs`],
/// kept as a DISTINCT list so a read grant can never become a write grant.
/// Seeded at startup from `ToolPermissionContext::additional_write_dirs`
/// (config `extra["permissions"]`) plus the default `~/.kervan` parity,
/// grown by interactive "Always allow" grants in the executor, and read by
/// the tools themselves on every call. Whole-tool allow rules never extend
/// this list — only interactive directory grants do.
pub type GrantedWriteDirs = Arc<std::sync::RwLock<Vec<std::path::PathBuf>>>;

/// The prompt timeout and grant-persistence settings are NOT carried here —
/// they live on `ToolPermissionContext` (config `extra["permissions"]`) and
/// are read live from the shared manager at each prompt, so config changes
/// apply without an engine restart.
#[derive(Clone)]
pub struct PermissionBridge {
    pub manager: Arc<tokio::sync::RwLock<PermissionManager>>,
    pub gate: gate::PermissionGate,
    /// Session that owns this bridge's prompts. Pending approvals are keyed by
    /// `(session_id, tool_use_id)` so only this session may answer them. Empty
    /// for headless bridges, which never prompt a human.
    pub session_id: String,
    /// Out-of-cwd directories Glob/Grep are allowed to search (see
    /// [`GrantedSearchDirs`]).
    pub granted_dirs: GrantedSearchDirs,
    /// Out-of-cwd directories FileWrite/FileEdit are allowed to write (see
    /// [`GrantedWriteDirs`]).
    pub granted_write_dirs: GrantedWriteDirs,
    /// Whether a human can actually answer prompts on this bridge. Only the
    /// daemon's interactive main session sets true. A headless bridge
    /// (team sub-agents, background tasks, and cron/wake follow-ups carry
    /// one, via the headless kit) still applies the manager's allow/deny
    /// rules, but an uncovered Ask fails closed immediately in the
    /// executor instead of parking on the gate for `ask_timeout_secs`.
    pub interactive: bool,
    /// Workspace trust scope resolved by the trust gate for this session's
    /// workspace (see `engine::trust`). `Unchecked` when the gate did not
    /// evaluate this session (shadow mode, internal sessions). Consumed by
    /// permission resolution from Phase 2 on; Phase 1 only carries it.
    pub trust_scope: crate::engine::trust::TrustScopeStatus,
    /// #334 (policy B): global `trust_gate.allow_skill_scripts` opt-in.
    /// DEFAULT FALSE — when false the read-only trust-scope denial is
    /// exactly as before. Not project-overridable: it is stamped from the
    /// GLOBAL config, so a repo-local config can never grant itself
    /// bundled-script execution.
    pub allow_skill_scripts: bool,
    /// #334: the live set of directories of ACTIVATED directory-format
    /// skills (see [`crate::tools::builtins::SkillScriptDirs`]). Shared with
    /// the `SkillTool`, so an activation on this session makes its
    /// directory eligible for the read-only allowance without a restart.
    /// `None` = no cell wired (library/test callers): the allowance is
    /// inert.
    pub skill_script_dirs: Option<crate::tools::builtins::SkillScriptDirs>,
    /// #1332: `teams.auto_grant_worktree_root` (default false), stamped from
    /// the global config at startup by `build_team_permission_bridge`. When
    /// true, team dispatch scopes each worktree agent's bridge to its own
    /// worktree root via [`PermissionBridge::for_worktree_root`]. Inert on
    /// the interactive bridge and on the `read_only` policy (the bridge
    /// exists there, but `auto_grant_worktree_root` stays false).
    pub auto_grant_worktree_root: bool,
    /// #1332: canonical root of the worktree this headless bridge is scoped
    /// to, set ONLY by [`PermissionBridge::for_worktree_root`]. `None` for
    /// the daemon's interactive bridge and for every unscoped headless
    /// bridge, so the worktree-scope allowances keyed on it can never
    /// widen them. Also names the agent's actual scope in headless denial
    /// messages.
    pub worktree_root: Option<std::path::PathBuf>,
}

impl PermissionBridge {
    /// A bridge for engines with no human attached: fresh gate nobody
    /// answers, `interactive` false. The manager decides everything; rules
    /// that fall through to Ask fail closed at the executor.
    ///
    /// The manager handed in is normally a headless-derived child
    /// ([`PermissionManager::headless_toolbelt_child`]) that shares the
    /// live rule context plus the harness-declared toolbelt seeds
    /// (`permissions::headless`) — so `inherit` semantics hold while the
    /// interactive session's own manager keeps prompting.
    pub fn headless(
        manager: Arc<tokio::sync::RwLock<PermissionManager>>,
        granted_dirs: GrantedSearchDirs,
        granted_write_dirs: GrantedWriteDirs,
    ) -> Self {
        Self {
            manager,
            gate: gate::PermissionGate::new(),
            session_id: String::new(),
            granted_dirs,
            granted_write_dirs,
            interactive: false,
            trust_scope: crate::engine::trust::TrustScopeStatus::Unchecked,
            // #334: headless bridges start with the allowance OFF; a caller
            // holding the global config (`build_team_permission_bridge` in
            // main) stamps the real values.
            allow_skill_scripts: false,
            skill_script_dirs: None,
            auto_grant_worktree_root: false,
            worktree_root: None,
        }
    }

    /// Derive a headless bridge whose permission scope is the worktree at
    /// `root` (#1332): the agent's runtime grant for its own checkout.
    ///
    /// The granted read/write lists are copied into **fresh cells** — the
    /// daemon-wide `Arc`s are never mutated, so no interactive session,
    /// sibling agent or later run inherits this root. The canonical root is
    /// appended to BOTH lists (distinct buckets preserved: the read list
    /// gains it for Glob/Grep/FileRead, the write list for
    /// FileWrite/FileEdit/NotebookEdit).
    ///
    /// Fail closed: a root that is empty, missing, not a directory or
    /// unresolvable is an `Err(String)` — never a lexical guess. The manager
    /// handle is shared (so live rules and mid-session grants still apply),
    /// `interactive` stays `false`, and `trust_scope` / skill-script settings
    /// are carried over. Step-0 `path_deny` + state-root protection, deny
    /// rules and explicit `always_ask_rules` stay authoritative: this
    /// constructor only adds a boundary grant; it removes no check.
    ///
    /// Runtime-only: nothing here is persisted to `config.json`.
    pub fn for_worktree_root(&self, root: &std::path::Path) -> Result<Self, String> {
        if root.as_os_str().is_empty() {
            return Err("worktree root is empty".to_string());
        }
        // One canonical spelling for the scope root, both grant lists, and
        // the denial note: the platform helper strips Windows verbatim
        // prefixes at the source so grants and messages match (#1354).
        let canonical = crate::platform::canonical::canonicalize_existing_prefix(root);
        let meta = std::fs::metadata(&canonical).map_err(|e| {
            format!(
                "worktree root '{}' cannot be resolved: {}",
                root.display(),
                e
            )
        })?;
        if !meta.is_dir() {
            return Err(format!(
                "worktree root '{}' is not a directory",
                root.display()
            ));
        }
        // Copy the inherited grants into fresh cells — never mutate the
        // shared daemon-wide Arcs.
        let copied = |dirs: &std::sync::RwLock<Vec<std::path::PathBuf>>| {
            let mut out = dirs.read().unwrap_or_else(|e| e.into_inner()).clone();
            if !out.iter().any(|d| d == &canonical) {
                out.push(canonical.clone());
            }
            Arc::new(std::sync::RwLock::new(out))
        };
        let mut scoped = Self::headless(
            Arc::clone(&self.manager),
            copied(&self.granted_dirs),
            copied(&self.granted_write_dirs),
        );
        scoped.session_id = self.session_id.clone();
        scoped.trust_scope = self.trust_scope;
        scoped.allow_skill_scripts = self.allow_skill_scripts;
        scoped.skill_script_dirs = self.skill_script_dirs.clone();
        scoped.auto_grant_worktree_root = self.auto_grant_worktree_root;
        scoped.worktree_root = Some(canonical);
        Ok(scoped)
    }
}

/// #1332: the worktree root a team sub-agent's cwd should be scoped to, or
/// `None` when the agent does not run in its own worktree.
///
/// Returns the CANONICAL `agent_cwd` as the root, and only when it differs
/// from the canonical launch cwd. In team dispatch that is exactly an
/// isolated local worktree (the one dispatch creates per agent); a remote
/// isolated agent keeps `agent_cwd == launch_cwd` because its worktree is
/// created on the peer host, so it returns `None` — nothing is granted and
/// those agents keep the unscoped headless semantics.
pub fn worktree_scope_root(
    launch_cwd: &std::path::Path,
    agent_cwd: &std::path::Path,
) -> Option<std::path::PathBuf> {
    // Same canonical spelling as `for_worktree_root`'s grants and the denial
    // note — verbatim prefixes stripped by one helper (#1354).
    let launch = crate::platform::canonical::canonicalize_existing_prefix(launch_cwd);
    let agent = crate::platform::canonical::canonicalize_existing_prefix(agent_cwd);
    (agent != launch).then_some(agent)
}

/// #1332: derive the agent's worktree-scoped bridge in place, returning the
/// canonical root it was scoped to. A `None` permission bridge (`read_only`)
/// is untouched and returns `Ok(None)` — never a scoped bridge. Fails closed
/// on an unresolvable root (the inner error message is returned verbatim).
pub fn scope_bridge_to_worktree(
    permission: &mut Option<PermissionBridge>,
    root: &std::path::Path,
) -> Result<Option<std::path::PathBuf>, String> {
    let Some(bridge) = permission.as_ref() else {
        return Ok(None);
    };
    let scoped = bridge.for_worktree_root(root)?;
    let canonical = scoped.worktree_root.clone();
    *permission = Some(scoped);
    Ok(canonical)
}

/// Write the current permission rules to ~/.kervan/config.json
/// (`permissions`), preserving every other config field. Mirrors
/// the idiom of the permission.* RPC handlers.
///
/// The load-modify-save cycle runs under the config mutex via
/// `modify_config_file` (#1182): loading outside the lock and only locking
/// the save let a concurrent writer's update be overwritten by this
/// stale snapshot.
pub fn persist_context_to_config(ctx: &manager::ToolPermissionContext) {
    if let Err(e) = persist_context_to_config_at(&crate::config::config_path(), ctx) {
        crate::log_lifecycle!(
            warn,
            "[permissions] WARN: could not persist allow-always rule to config: {}",
            e
        );
    }
}

/// Write the current permission rules to a specific config path.
pub fn persist_context_to_config_at(
    path: &std::path::Path,
    ctx: &manager::ToolPermissionContext,
) -> Result<(), std::io::Error> {
    crate::config::modify_config_file(path, |cfg| {
        cfg.permissions = Some(ctx.clone());
        cfg.extra.remove("permissions");
        Ok(())
    })?;
    Ok(())
}

#[cfg(test)]
mod worktree_scope_tests;
