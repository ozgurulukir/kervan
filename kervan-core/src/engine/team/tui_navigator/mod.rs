//! Interactive TUI time-travel and causality navigator cockpit for kervan-team.

pub mod app;
pub mod causal_tree;
pub mod data;
pub mod inspector;
pub mod layout;
pub mod terminal;
pub mod timeline;

#[cfg(test)]
mod tests;

use std::path::Path;

pub use app::NavigatorApp;
pub use data::NavigatorData;
pub use terminal::TerminalGuard;

use crate::engine::catalog::events::CatalogEventLog;

/// Launch the interactive full-terminal cockpit navigator for a given target URN or path.
pub fn launch_navigator(target: &str, custom_db_path: Option<&Path>) -> Result<(), String> {
    // The fallback is the resolved state-root file path (#669): the empty
    // sentinel with no state root, never a cwd-relative `./.kervan`.
    let default_path = crate::brand::state_path("catalog-events.db");
    let db_path = custom_db_path.unwrap_or(default_path.as_path());

    if !db_path.exists() {
        return Err(format!(
            "Cannot open catalog event log at '{}' because the database does not exist. To fix, record artifacts first via kervan-team or the daemon.",
            db_path.display()
        ));
    }

    let log = CatalogEventLog::open_read_only(db_path)
        .map_err(|e| format!("Failed to open catalog events in read-only mode: {e}"))?;

    let data = NavigatorData::new(log, target)?;
    let mut guard = TerminalGuard::enter()?;
    let mut app = NavigatorApp::new(data);
    let mut out = terminal::get_stdout();

    let res = app.run(&mut out);
    guard.restore();
    res
}
