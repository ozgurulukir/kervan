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

/// Ownership of the state-root lock. On Unix the guard holds an advisory
/// `flock` for the process lifetime, so two daemons cannot both win even while
/// a stale pid is being reclaimed. Dropping removes the file only while it
/// still names this process; the `_lock` field is dropped last, releasing the
/// advisory lock.
#[derive(Debug)]
pub struct SingletonGuard {
    path: PathBuf,
    pid: u32,
    #[cfg(unix)]
    _lock: fs::File,
}

impl Drop for SingletonGuard {
    fn drop(&mut self) {
        if lock_owner_pid(&self.path) == Some(self.pid) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Acquire the daemon singleton for `root` (the state root, not the sessions
/// directory). On Unix an exclusive, non-blocking `flock` is the decision
/// point: it is atomic across processes and released by the kernel on crash,
/// so the reclaim path has no check-then-delete window. A live owner is always
/// refused — fail closed (#812).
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

    #[cfg(unix)]
    {
        acquire_daemon_singleton_unix(path, pid)
    }

    #[cfg(not(unix))]
    {
        acquire_daemon_singleton_marker(path, pid)
    }
}

/// Unix path: hold `LOCK_EX | LOCK_NB` on the lock file for the guard's
/// lifetime. The pid file is a human-readable hint; the kernel lock is the
/// authority, so an empty or stale file cannot let a second daemon in.
#[cfg(unix)]
fn acquire_daemon_singleton_unix(path: PathBuf, pid: u32) -> io::Result<SingletonGuard> {
    use std::io::{Seek, SeekFrom, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let mut file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        // Do not truncate before the flock: a failed acquire must leave the
        // owner's pid hint intact.
        .truncate(false)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)?;
    // Restrict the file before it contains the pid.
    file.set_permissions(fs::Permissions::from_mode(0o600))?;

    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err(lock_refused(&path, io::Error::last_os_error(), pid));
    }

    // We own the lock: refresh the pid hint and flush it.
    file.set_len(0)?;
    file.seek(SeekFrom::Start(0))?;
    writeln!(file, "{pid}")?;
    file.sync_all()?;
    Ok(SingletonGuard {
        path,
        pid,
        _lock: file,
    })
}

/// Error for a refused state-root lock. The kernel lock is the authority, so
/// the pid hint may only *name* a holder it can prove: this process, a live
/// daemon, or nobody. A hint that names nobody is what a stale `daemon.lock`
/// (or a lock taken by a process that wrote no hint) looks like, and the
/// message says exactly that instead of inventing a daemon identity.
#[cfg(unix)]
fn lock_refused(lock_path: &Path, error: io::Error, pid: u32) -> io::Error {
    let root = lock_path.parent().unwrap_or(lock_path);
    let kind = match error.kind() {
        io::ErrorKind::WouldBlock => io::ErrorKind::AlreadyExists,
        kind => kind,
    };
    let holder = match lock_owner_pid(lock_path) {
        Some(owner) if owner == pid => "this process".to_string(),
        Some(owner) if process_is_alive(owner) => format!("another kervan daemon (pid {owner})"),
        _ => "a process daemon.lock does not name".to_string(),
    };
    io::Error::new(
        kind,
        format!(
            "{holder} holds the state-root lock for {}; stop it before starting a second daemon",
            root.display()
        ),
    )
}

/// Non-Unix fallback: a create-new marker plus a fail-closed liveness probe.
/// Windows has no dependency-free advisory lock, so an existing marker is
/// treated as live until the operator removes it after a crash.
#[cfg(not(unix))]
fn acquire_daemon_singleton_marker(path: PathBuf, pid: u32) -> io::Result<SingletonGuard> {
    let root = path.parent().unwrap_or(&path);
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
#[path = "session_dirs_tests.rs"]
mod tests;
