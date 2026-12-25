// Session id resolution (split from startup.rs).
use super::*;

/// Stable per-project session id for the daemon's main engine:
/// `{cwd_hash}-main`.  Deterministic, so it needs no scanning and never
/// adopts a client surface's session (see docs/internals/README.md); a legacy
/// 8-char-hash `-main` session is migrated forward on boot.
pub(crate) fn resolve_session_id(cwd_str: &str) -> String {
    resolve_session_id_in(
        &engine::session_persistence::default_sessions_dir().unwrap_or_default(),
        cwd_str,
    )
}

/// Directory-injectable variant of [`resolve_session_id`] (test seam).
pub(crate) fn resolve_session_id_in(sessions_dir: &std::path::Path, cwd_str: &str) -> String {
    let cwd_key = crate::cwd_hash(cwd_str);
    let session_id = format!("{}-main", cwd_key);
    let legacy_id = format!("{}-main", crate::legacy_cwd_hash(cwd_str));
    // No-op unless a legacy main session actually exists. With no state root
    // there is nothing to migrate — the id stays deterministic, and no
    // cwd-relative sessions directory is consulted (#669).
    if !sessions_dir.as_os_str().is_empty() {
        if let Err(error) = engine::session_persistence::migrate_legacy_session(
            sessions_dir,
            &legacy_id,
            &session_id,
            cwd_str,
        ) {
            kervan_core::log_lifecycle!(
                warn,
                "[session-registry] WARNING: legacy main-session migration skipped: {}",
                error
            );
        }
    }
    kervan_core::log_lifecycle!(
        info,
        session_id = %session_id,
        cwd = %cwd_str,
        "Session ID: {} (cwd: {})",
        session_id,
        cwd_str
    );
    session_id
}
