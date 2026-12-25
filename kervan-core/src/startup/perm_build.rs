// Permission state, team bridge and granted dirs (split from startup.rs).
use super::*;

/// Create the daemon permission gate and manager, seeding the manager from
/// config `extra["permissions"]`. Called BEFORE the tool registry is built:
/// TeamTool clones the headless kit at construction, so the
/// `teams.tool_permissions` bridge must already share this manager's rule
/// context.
pub(crate) async fn build_permission_state(
    kervan_config: &KervanConfig,
) -> (
    PermissionGate,
    Arc<tokio::sync::RwLock<permissions::manager::PermissionManager>>,
) {
    let permission_gate = PermissionGate::new();
    let permission_manager = Arc::new(tokio::sync::RwLock::new(
        permissions::manager::PermissionManager::default(),
    ));
    let perms_opt = kervan_config.permissions.clone().or_else(|| {
        kervan_config
            .extra
            .get("permissions")
            .and_then(|perms_val| {
                serde_json::from_value::<permissions::manager::ToolPermissionContext>(
                    perms_val.clone(),
                )
                .ok()
            })
    });
    if let Some(ctx) = perms_opt {
        // Startup has no contenders on the manager, so a plain async
        // write is safe (blocking_write would panic inside the runtime).
        let mgr = permission_manager.write().await;
        mgr.update_context(|c| *c = ctx);
    }
    // Arm state-root instruction/config write protection (#1097) on the
    // live daemon manager (and, via inheritance, every headless child
    // derived from it). No resolved root = nothing to protect.
    if let Some(root) = crate::brand::home_opt() {
        let mut mgr = permission_manager.write().await;
        mgr.enable_state_root_write_protection(root);
    }
    (permission_gate, permission_manager)
}

/// Resolve `teams.tool_permissions` into the headless permission bridge the
/// kit carries for team sub-agent engines. `ReadOnly` (the default) yields
/// `None`: sub-agents fail closed at their tools' own checks, as before.
/// `Inherit` derives a headless child manager that shares the daemon's live
/// rule context, so config allow/deny rules and mid-session "Always allow"
/// grants apply to sub-agents — and seeds it with `declared_toolbelt`
/// (issue #164): the toolbelt names the headless harness declares, turned
/// into whole-tool allow rules for headless-safe tools on the headless
/// instance ONLY, so the interactive session still prompts. `Bypass`
/// snapshots the context with the mode flipped to BypassPermissions — deny
/// rules still win, ask rules are skipped, and the snapshot is taken once
/// at startup (already allow-all short of deny rules, so no seeding).
pub(crate) async fn build_team_permission_bridge(
    teams_config: &crate::config::TeamsConfig,
    permission_manager: &Arc<tokio::sync::RwLock<permissions::manager::PermissionManager>>,
    granted_search_dirs: &permissions::GrantedSearchDirs,
    granted_write_dirs: &permissions::GrantedWriteDirs,
    declared_toolbelt: &[String],
) -> Option<permissions::PermissionBridge> {
    use permissions::manager::PermissionMode;

    match teams_config.tool_permissions {
        crate::config::TeamToolPermissions::ReadOnly => None,
        crate::config::TeamToolPermissions::Inherit => {
            // Headless derivation: the child shares the live rule context
            // (inherit semantics preserved) but carries the toolbelt seeds
            // on its own overlay, so interactive channels still prompt.
            let child = permission_manager
                .read()
                .await
                .headless_toolbelt_child(declared_toolbelt);
            let mut bridge = permissions::PermissionBridge::headless(
                Arc::new(tokio::sync::RwLock::new(child)),
                Arc::clone(granted_search_dirs),
                Arc::clone(granted_write_dirs),
            );
            // #1332: carry the worktree-scope knob (read once at startup, like
            // `tool_permissions`). Inert unless team dispatch scopes an agent.
            bridge.auto_grant_worktree_root = teams_config.auto_grant_worktree_root;
            Some(bridge)
        }
        crate::config::TeamToolPermissions::Bypass => {
            let parent = permission_manager.read().await;
            let mut ctx = parent.get_context();
            ctx.mode = PermissionMode::BypassPermissions;
            let mut child = permissions::manager::PermissionManager::new(ctx);
            // The snapshot carries only the rule context, so it must
            // inherit the parent's armed state-root protection (#1097) —
            // same inheritance as `headless_toolbelt_child`. Without
            // this, `teams.tool_permissions = bypass` is the one path
            // that can rewrite the state-root instruction/config files.
            if let Some(root) = parent.state_root_write_protection_root() {
                child.enable_state_root_write_protection(root.to_path_buf());
            }
            let mut bridge = permissions::PermissionBridge::headless(
                Arc::new(tokio::sync::RwLock::new(child)),
                Arc::clone(granted_search_dirs),
                Arc::clone(granted_write_dirs),
            );
            bridge.auto_grant_worktree_root = teams_config.auto_grant_worktree_root;
            Some(bridge)
        }
    }
}

/// Seed the read/write allow-lists from the resolved brand home plus config
/// grants. `home == None` (no `KERVAN_HOME`/`HOME`/`USERPROFILE`) seeds no home
/// root at all — config grants still apply. Pure over its inputs so the
/// HOME-unset case is testable without mutating process-wide env vars (#572).
///
/// `temp_root` is the OS temp dir (`std::env::temp_dir()` at the call site)
/// and `allow_temp_scratch_writes` the config knob, both injected so tests
/// never depend on the real temp dir and never mutate `TMPDIR` (#1082). The
/// temp root is a WRITE-only grant (the read side never gains it), gated by
/// the knob — `false` restores the cwd + state-root boundary exactly.
pub(crate) fn seed_granted_dirs_in(
    home: Option<PathBuf>,
    temp_root: &Path,
    allow_temp_scratch_writes: bool,
    granted_dirs: &permissions::GrantedSearchDirs,
    granted_write_dirs: &permissions::GrantedWriteDirs,
    additional_search_dirs: &[String],
    additional_write_dirs: &[String],
) {
    {
        let mut dirs = granted_dirs.write().unwrap_or_else(|e| e.into_inner());
        if let Some(ref home) = home {
            dirs.push(home.clone());
        }
        for d in additional_search_dirs {
            dirs.push(PathBuf::from(d));
        }
    }
    {
        let mut dirs = granted_write_dirs
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(home) = home {
            dirs.push(home);
        }
        if allow_temp_scratch_writes {
            dirs.push(temp_root.to_path_buf());
        }
        for d in additional_write_dirs {
            dirs.push(PathBuf::from(d));
        }
    }
}
