//! State-root resolvers: where the daemon keeps its sessions and workspace.
//!
//! Split out of [`super::session_persistence`] so the persistence store and the
//! startup/sandbox paths share one home-dir rule (#669) without dragging the
//! whole store along.

use std::fs;
use std::io;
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

// ── Daemon singleton (#812) ────────────────────────────────────────────────

/// Lock file under the state root; its contents are the owning daemon's pid.
pub const DAEMON_LOCK_FILE: &str = "daemon.lock";

/// Ownership of the state-root lock. Dropping removes the file only while it
/// still names this process, so a newer owner can never be evicted by an old
/// guard.
#[derive(Debug)]
pub struct SingletonGuard {
    path: PathBuf,
    pid: u32,
}

impl Drop for SingletonGuard {
    fn drop(&mut self) {
        if lock_owner_pid(&self.path) == Some(self.pid) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Acquire the daemon singleton for `root` (the state root, not the sessions
/// directory). `O_EXCL` makes the decision atomic across processes; a stale
/// lock is reclaimed only when its pid is dead or unparseable. A live owner is
/// always refused — fail closed (#812).
pub fn acquire_daemon_singleton(root: &Path) -> io::Result<SingletonGuard> {
    if root.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no state root (KERVAN_HOME / HOME): daemon singleton is disabled",
        ));
    }
    fs::create_dir_all(root)?;
    crate::platform::perms::secure_dir(root)?;
    let path = root.join(DAEMON_LOCK_FILE);
    let pid = std::process::id();

    for _ in 0..2 {
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                use std::io::Write;
                let written = (|| {
                    writeln!(file, "{pid}")?;
                    file.sync_all()?;
                    crate::platform::perms::secure_file(&path)
                })();
                if let Err(error) = written {
                    let _ = fs::remove_file(&path);
                    return Err(error);
                }
                return Ok(SingletonGuard { path, pid });
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                match lock_owner_pid(&path) {
                    Some(owner) if owner != pid && process_is_alive(owner) => {
                        return Err(io::Error::new(
                            io::ErrorKind::AlreadyExists,
                            format!(
                                "another kervan daemon (pid {owner}) owns state root {}; stop it before starting a second daemon",
                                root.display()
                            ),
                        ));
                    }
                    Some(owner) if owner == pid => {
                        return Err(io::Error::new(
                            io::ErrorKind::AlreadyExists,
                            "this process already owns the state-root daemon lock",
                        ));
                    }
                    // Unparseable or dead pid: crash leftover, reclaim once.
                    _ => {
                        fs::remove_file(&path)?;
                    }
                }
            }
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not reclaim a stale daemon lock",
    ))
}

/// Pid named by a lock file, if it is a regular file with a parseable pid.
/// `symlink_metadata` refuses a symlink a local process could pre-plant.
pub fn lock_owner_pid(lock_path: &Path) -> Option<u32> {
    let metadata = fs::symlink_metadata(lock_path).ok()?;
    if !metadata.is_file() {
        return None;
    }
    fs::read_to_string(lock_path)
        .ok()?
        .trim()
        .parse::<u32>()
        .ok()
}

/// True when a *different*, live daemon holds the lock for this state root.
/// Used by the retention pass to avoid archiving another daemon's live rows.
pub fn other_daemon_owns(root: &Path) -> bool {
    match lock_owner_pid(&root.join(DAEMON_LOCK_FILE)) {
        Some(owner) if owner != std::process::id() => process_is_alive(owner),
        _ => false,
    }
}

#[cfg(unix)]
fn process_is_alive(pid: u32) -> bool {
    // pid 0 would probe our process group and `> i32::MAX` casts negative,
    // which `kill` also interprets as a group — neither is a daemon pid.
    if pid == 0 || pid > i32::MAX as u32 {
        return false;
    }
    // SAFETY: signal 0 probes existence only; no signal is delivered.
    let result = unsafe { libc::kill(pid as libc::pid_t, 0) };
    result == 0 || std::io::Error::last_os_error().kind() == io::ErrorKind::PermissionDenied
}

#[cfg(not(unix))]
fn process_is_alive(_pid: u32) -> bool {
    // No portable dependency-free liveness probe: fail closed. A stale lock
    // on Windows is reclaimed by the operator after the daemon exits.
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brand_home::test_env::HomeEnv;

    #[test]
    fn singleton_uses_only_the_injected_state_root() {
        let temp = tempfile::tempdir().unwrap();
        let _env = HomeEnv::new(Some(temp.path()), None);
        let root = default_kervan_home_dir().expect("injected home resolves a state root");
        assert_eq!(root, temp.path().join(".kervan"));

        let guard = acquire_daemon_singleton(&root).unwrap();
        assert_eq!(
            lock_owner_pid(&root.join(DAEMON_LOCK_FILE)),
            Some(std::process::id())
        );
        assert!(acquire_daemon_singleton(&root).is_err());
        drop(guard);
        assert!(!root.join(DAEMON_LOCK_FILE).exists());
    }

    #[test]
    fn empty_state_root_is_refused_without_touching_any_directory() {
        assert!(acquire_daemon_singleton(Path::new("")).is_err());
        assert!(!other_daemon_owns(Path::new("")));
    }

    #[cfg(unix)]
    #[test]
    fn live_foreign_owner_blocks_and_a_crash_leftover_is_reclaimed() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("state");
        fs::create_dir_all(&root).unwrap();
        let lock = root.join(DAEMON_LOCK_FILE);

        // The test binary's parent is alive for the duration of the test.
        let parent = unsafe { libc::getppid() } as u32;
        fs::write(&lock, format!("{parent}\n")).unwrap();
        assert!(other_daemon_owns(&root));
        assert_eq!(
            acquire_daemon_singleton(&root).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(
            lock_owner_pid(&lock),
            Some(parent),
            "a refused start leaves the owner's lock intact"
        );

        fs::write(&lock, "garbage").unwrap();
        assert!(!other_daemon_owns(&root));
        let guard = acquire_daemon_singleton(&root).unwrap();
        drop(guard);
        assert!(!lock.exists());
    }
}
