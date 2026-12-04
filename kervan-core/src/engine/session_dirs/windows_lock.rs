//! Windows state-root lock using `LockFileEx` (#866).

use std::fs;
use std::io;
use std::path::PathBuf;

use super::{lock_refused, SingletonGuard};

/// Windows path: hold an exclusive `LockFileEx` range for the guard's
/// lifetime. The kernel releases it when the process dies, so a crashed
/// daemon's stale file neither blocks a restart nor opens a check-then-delete
/// race between two starters (#866). The pid inside is only a hint.
#[cfg(windows)]
pub(super) fn acquire_daemon_singleton_windows(
    path: PathBuf,
    pid: u32,
) -> io::Result<SingletonGuard> {
    use std::io::{Seek, SeekFrom, Write};
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        LockFileEx, LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY,
    };
    use windows_sys::Win32::System::IO::OVERLAPPED;

    let mut file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)?;
    // SAFETY: LockFileEx reads the OVERLAPPED for the duration of the call;
    // the handle stays open in the guard.
    let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
    // Windows byte-range locks are mandatory, so locking the pid bytes would
    // make `lock_owner_pid` (and every status read) fail. Lock one byte far
    // past the pid instead: it still names the holder uniquely.
    // The struct is zeroed; this fills the offset pair LockFileEx reads.
    overlapped.Anonymous.Anonymous.Offset = 4096;
    let locked = unsafe {
        LockFileEx(
            file.as_raw_handle(),
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            0,
            1,
            0,
            &mut overlapped,
        )
    };
    if locked == 0 {
        return Err(lock_refused(&path, io::Error::last_os_error(), pid));
    }
    file.set_len(0)?;
    file.seek(SeekFrom::Start(0))?;
    writeln!(file, "{pid}")?;
    file.sync_all()?;
    crate::platform::perms::secure_file(&path)?;
    Ok(SingletonGuard {
        path,
        pid,
        _lock: file,
    })
}
