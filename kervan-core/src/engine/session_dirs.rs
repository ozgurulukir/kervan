//! State-root resolvers: where the daemon keeps its sessions and workspace.
//!
//! Split out of [`super::session_persistence`] so the persistence store and the
//! startup/sandbox paths share one home-dir rule (#669) without dragging the
//! whole store along.

use std::fs;
use std::path::{Path, PathBuf};

use tracing::warn;

/// Compute the default sessions directory: `$KERVAN_HOME/sessions/`, else
/// `<user home>/.kervan/sessions/`.
///
/// `None` when neither resolves (`env -i`, systemd, cron): a **write** path
/// must then seed nothing rather than creating `/tmp/.kervan` or a
/// cwd-relative `./.kervan`, which any local process can pre-create with
/// symlinks (#669).
pub fn default_sessions_dir() -> Option<PathBuf> {
    crate::brand::home_opt().map(|home| home.join("sessions"))
}

/// Compute the home scratchpad workspace directory: `<kervan_dir>/workspace`.
/// Creates the directory and ensures `.gitignore` is present so temporary scratch files are ignored.
pub fn default_home_workspace_dir_in(kervan_dir: &Path) -> PathBuf {
    let workspace = kervan_dir.join("workspace");
    if let Err(e) = fs::create_dir_all(&workspace) {
        warn!(
            "[session-persistence] WARNING: failed to create home workspace dir {}: {}",
            workspace.display(),
            e
        );
    } else {
        let _ = crate::platform::perms::secure_dir(&workspace);
        let gitignore = workspace.join(".gitignore");
        if !gitignore.exists() {
            let _ = fs::write(&gitignore, "*\n!.gitignore\n");
            let _ = crate::platform::perms::secure_file(&gitignore);
        }
    }
    workspace
}

/// Compute the default kervan base directory (`$KERVAN_HOME` when set, else
/// `<user home>/.kervan`) — the single state root every other resolver hangs
/// off — or `None` when no environment resolves one (#669).
///
/// Read-only: nothing here creates a directory. Seeding callers use the
/// `Option`-returning [`default_sessions_dir`] / [`default_home_workspace_dir`].
pub fn default_kervan_home_dir() -> Option<PathBuf> {
    crate::brand::home_opt()
}

/// Compute the default home scratchpad workspace directory
/// (`$KERVAN_HOME/workspace/`, else `<user home>/.kervan/workspace/`).
///
/// The empty "no state root" path is returned when neither resolves, and the
/// workspace is then never created: callers refuse the home-session workspace
/// instead of falling back to `./.kervan` or `/tmp` (#669).
pub fn default_home_workspace_dir() -> PathBuf {
    match crate::brand::home_opt() {
        Some(kervan_dir) => default_home_workspace_dir_in(&kervan_dir),
        None => {
            warn!(
                "[session-persistence] no state root: neither KERVAN_HOME nor \
                 HOME/USERPROFILE is set — the home workspace is disabled, nothing seeded"
            );
            PathBuf::new()
        }
    }
}
