// Home session bootstrap (split from startup.rs).
use super::*;

/// Bootstrap the persistent home session ("home") in `sessions_dir`.
/// If home.json exists, ensures it is loaded and its type is SessionType::Home.
/// If not, creates and persists a new SessionType::Home session.
pub(crate) fn bootstrap_home_session_in(
    sessions_dir: &std::path::Path,
    home_cwd: &std::path::Path,
    default_model: &str,
) -> std::io::Result<engine::session_persistence::PersistedSession> {
    use engine::session_persistence::{
        self, PersistedSession, SessionType, CURRENT_SCHEMA_VERSION,
    };

    if let Some(mut existing) = session_persistence::load_session_state(sessions_dir, "home") {
        let mut modified = false;
        if existing.session_type != SessionType::Home {
            existing.session_type = SessionType::Home;
            modified = true;
        }
        let home_cwd_str = home_cwd.to_string_lossy().to_string();
        if existing.cwd != home_cwd_str {
            existing.cwd = home_cwd_str;
            modified = true;
        }
        if modified {
            session_persistence::persist_session_state(sessions_dir, &existing)?;
        }
        Ok(existing)
    } else {
        let now = chrono::Utc::now().to_rfc3339();
        let state = PersistedSession {
            schema_version: CURRENT_SCHEMA_VERSION,
            session_id: "home".to_string(),
            cwd: home_cwd.to_string_lossy().to_string(),
            model: default_model.to_string(),
            created_at: now.clone(),
            last_active: now,
            messages: Vec::new(),
            memory_summary: None,
            session_type: SessionType::Home,
            parent_id: None,
        };
        session_persistence::persist_session_state(sessions_dir, &state)?;
        kervan_core::log_lifecycle!(
            info,
            "[session-registry] bootstrapped home base session 'home' (cwd: {})",
            home_cwd.display()
        );
        Ok(state)
    }
}
