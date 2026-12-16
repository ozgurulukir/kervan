// Permission system - tool execution permission management

pub mod distributed_gate;
pub mod gate;
pub mod headless;
pub mod manager;
pub mod path_deny;

pub use distributed_gate::{
    ConsentDecision, CrossNodeConsentRequest, DistributedConsentError, DistributedConsentGate,
    RiskTier, DEFAULT_CONSENT_TIMEOUT_SECS,
};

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
        }
    }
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
