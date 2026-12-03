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
    use std::os::fd::AsRawFd;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("state");
    fs::create_dir_all(&root).unwrap();
    let lock = root.join(DAEMON_LOCK_FILE);

    // Simulate a live daemon: it holds the advisory lock while naming its
    // pid. The test binary's parent is alive for the duration.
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
    assert_eq!(
        acquire_daemon_singleton(&root).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(
        lock_owner_pid(&lock),
        Some(parent),
        "a refused start leaves the owner's lock intact"
    );
    drop(holder);

    // A crash leftover is a pid file with no advisory lock: reclaim it.
    fs::write(&lock, "garbage").unwrap();
    assert!(!other_daemon_owns(&root));
    let guard = acquire_daemon_singleton(&root).unwrap();
    assert_eq!(lock_owner_pid(&lock), Some(std::process::id()));
    drop(guard);
    assert!(!lock.exists());
}
