//! Process-liveness probes for the daemon singleton (#866).
//!
//! Split out of `session_dirs.rs` so the Windows-only `windows-sys` imports and
//! the platform `cfg`s do not push that file past its length cap.

#[cfg(unix)]
pub(super) fn process_is_alive(pid: u32) -> bool {
    use std::io;
    // pid 0 would probe our process group and `> i32::MAX` casts negative,
    // which `kill` also interprets as a group — neither is a daemon pid.
    if pid == 0 || pid > i32::MAX as u32 {
        return false;
    }
    // SAFETY: signal 0 probes existence only; no signal is delivered.
    let result = unsafe { libc::kill(pid as libc::pid_t, 0) };
    result == 0 || std::io::Error::last_os_error().kind() == io::ErrorKind::PermissionDenied
}

#[cfg(windows)]
pub(super) fn process_is_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    if pid == 0 {
        return false;
    }
    // SAFETY: OpenProcess either returns a valid handle we close exactly once,
    // or null. The exit-code pointer is valid for the duration of the call.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            // Access denied still proves the process exists; anything else
            // (invalid parameter = dead pid) is a stale lock. Fail closed.
            return std::io::Error::last_os_error().raw_os_error()
                == Some(ERROR_ACCESS_DENIED as i32);
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        // If the probe cannot read the exit code, assume the process is alive:
        // reclaiming is the destructive choice, so fail closed.
        ok == 0 || code == STILL_ACTIVE as u32
    }
}

#[cfg(all(not(unix), not(windows)))]
pub(super) fn process_is_alive(_pid: u32) -> bool {
    // No liveness probe on this platform: fail closed rather than reclaim a
    // lock that might still be held.
    true
}
