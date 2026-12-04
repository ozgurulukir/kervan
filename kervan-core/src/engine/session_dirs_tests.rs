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

/// The two ownership scenarios live on separate state roots on purpose. A
/// reclaim may never depend on this process having released its *own* lock
/// some microseconds earlier: the kernel lock is the authority, and a test that
/// reuses the file it just locked makes lock-release timing load-bearing - the
/// shape that reddened the macOS smoke job intermittently (`#855` follow-up).
#[cfg(unix)]
#[test]
fn a_live_foreign_owner_blocks_a_second_daemon() {
    use std::os::fd::AsRawFd;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("state");
    fs::create_dir_all(&root).unwrap();
    let lock = root.join(DAEMON_LOCK_FILE);

    // Simulate a live daemon: it holds the advisory lock while naming its pid.
    // The test binary's parent is alive for the duration.
    let holder = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock)
        .unwrap();
    let parent = unsafe { libc::getppid() } as u32;
    fs::write(&lock, format!("{parent}\n")).unwrap();
    assert_eq!(
        unsafe { libc::flock(holder.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );

    assert!(other_daemon_owns(&root));
    let refused = acquire_daemon_singleton(&root).unwrap_err();
    assert_eq!(refused.kind(), io::ErrorKind::AlreadyExists);
    assert!(
        refused.to_string().contains(&format!("pid {parent}")),
        "the refusal must name the owner it found: {refused}"
    );
    assert_eq!(
        lock_owner_pid(&lock),
        Some(parent),
        "a refused start leaves the owner's lock intact"
    );
    assert!(
        lock.exists(),
        "a refused start never removes the owner's file"
    );
    drop(holder);
}

/// A pid hint with no advisory lock is a crash leftover: the next start
/// reclaims it instead of failing closed. Both leftovers are unparseable or
/// dead by construction, so neither depends on which pids this host has.
#[cfg(unix)]
#[test]
fn a_crash_leftover_lock_is_reclaimed() {
    for leftover in ["garbage", "4000000000"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("state");
        fs::create_dir_all(&root).unwrap();
        let lock = root.join(DAEMON_LOCK_FILE);
        fs::write(&lock, leftover).unwrap();

        assert!(
            !other_daemon_owns(&root),
            "an unlocked {leftover:?} hint owns nothing"
        );
        let guard = acquire_daemon_singleton(&root).unwrap();
        assert_eq!(lock_owner_pid(&lock), Some(std::process::id()));
        drop(guard);
        assert!(!lock.exists(), "the guard removes the lock it owns");
    }
}

#[test]
fn liveness_probe_distinguishes_this_process_from_an_impossible_pid() {
    assert!(process_is_alive(std::process::id()));
    assert!(!process_is_alive(u32::MAX));
}

/// On Windows the marker is the authority, so a hint naming a dead pid must be
/// reclaimed automatically. The old probe returned `true` unconditionally and
/// left the operator to delete `daemon.lock` by hand (#866).
#[test]
fn a_dead_pid_hint_is_reclaimed_on_every_platform() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("state");
    fs::create_dir_all(&root).unwrap();
    let lock = root.join(DAEMON_LOCK_FILE);
    fs::write(&lock, format!("{}\n", u32::MAX)).unwrap();

    assert!(!other_daemon_owns(&root));
    let guard = acquire_daemon_singleton(&root).expect("a dead pid is a crash leftover");
    assert_eq!(lock_owner_pid(&lock), Some(std::process::id()));
    drop(guard);
    assert!(!lock.exists());
}

/// The refusal is built from what the lock file can *prove*: a hint naming
/// this process, a hint naming a live daemon, or a hint naming nobody. The
/// last is what a stale `daemon.lock` - or a lock taken by a process that
/// wrote no hint - looks like, and it must not invent a daemon identity.
#[cfg(unix)]
#[test]
fn a_refused_lock_names_only_the_holder_it_can_prove() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("state");
    fs::create_dir_all(&root).unwrap();
    let lock = root.join(DAEMON_LOCK_FILE);
    let me = std::process::id();
    let refused = |pid: u32| lock_refused(&lock, io::Error::from(io::ErrorKind::WouldBlock), pid);

    let unnamed = refused(me);
    assert_eq!(unnamed.kind(), io::ErrorKind::AlreadyExists);
    assert!(
        unnamed
            .to_string()
            .contains("a process daemon.lock does not name"),
        "{unnamed}"
    );

    fs::write(&lock, format!("{me}\n")).unwrap();
    assert!(refused(me).to_string().contains("this process"));

    let parent = unsafe { libc::getppid() } as u32;
    fs::write(&lock, format!("{parent}\n")).unwrap();
    assert!(refused(me).to_string().contains(&format!("pid {parent}")));
}
