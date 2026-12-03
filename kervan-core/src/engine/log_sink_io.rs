//! Low-level safe file opening, rotation, and stdio redirection for `log_sink` (#813).

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::Path;

use chrono::Utc;

use super::rotated_generation_path;
use crate::platform::perms::{secure_dir, secure_file};

/// Refuse symlinks, FIFOs, sockets, and directories before opening a log path.
fn ensure_absent_or_regular_file(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(()),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("Refusing non-regular daemon log path: {}", path.display()),
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Open `path` for append with `0o600` permissions on Unix and symlink/FIFO refusal.
pub(super) fn open_private_append(path: &Path) -> io::Result<File> {
    ensure_absent_or_regular_file(path)?;
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = opts.open(path)?;
    if !file.metadata()?.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "Opened daemon log is not a regular file: {}",
                path.display()
            ),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = file.set_permissions(fs::Permissions::from_mode(0o600));
    }
    Ok(file)
}

/// Open `path` after rotating if existing size meets `max_bytes`, keeping up to
/// `keep` archives (`.1` .. `.keep`). Sets `rotated_at` only on actual rename.
pub fn open_and_rotate_at(
    path: &Path,
    max_bytes: u64,
    keep: usize,
) -> io::Result<(File, Option<String>)> {
    if path.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Daemon log path is empty (no state root)",
        ));
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            if matches!(fs::symlink_metadata(parent), Ok(m) if m.file_type().is_symlink()) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("Refusing symlinked daemon log dir: {}", parent.display()),
                ));
            }
            fs::create_dir_all(parent)?;
            let _ = secure_dir(parent);
        }
    }

    ensure_absent_or_regular_file(path)?;
    let mut rotated_at = None;
    let oversized = fs::symlink_metadata(path)
        .is_ok_and(|m| m.is_file() && m.len() >= max_bytes && max_bytes > 0);
    if oversized && keep > 0 {
        let oldest = rotated_generation_path(path, keep);
        ensure_absent_or_regular_file(&oldest)?;
        match fs::remove_file(&oldest) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        for gen in (1..keep).rev() {
            let src = rotated_generation_path(path, gen);
            let dst = rotated_generation_path(path, gen + 1);
            ensure_absent_or_regular_file(&src)?;
            ensure_absent_or_regular_file(&dst)?;
            if fs::symlink_metadata(&src).is_ok_and(|m| m.is_file()) {
                fs::rename(&src, &dst)?;
            }
        }
        let gen1 = rotated_generation_path(path, 1);
        ensure_absent_or_regular_file(&gen1)?;
        if fs::symlink_metadata(path).is_ok_and(|m| m.is_file()) {
            fs::rename(path, &gen1)?;
            let _ = secure_file(&gen1);
            rotated_at = Some(Utc::now().to_rfc3339());
        }
    }

    let file = open_private_append(path)?;
    Ok((file, rotated_at))
}

#[cfg(unix)]
pub(super) fn dup2_retry(raw: libc::c_int, target: libc::c_int) -> io::Result<()> {
    loop {
        let rc = unsafe { libc::dup2(raw, target) };
        if rc >= 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::EINTR) {
            return Err(err);
        }
    }
}

/// Redirect Unix fd `target` to `file`. Consumes `file` so when `raw == target`,
/// `file` is forgotten instead of closed.
#[cfg(unix)]
pub(super) fn redirect_fd(file: File, target: libc::c_int) {
    use std::os::unix::io::AsRawFd;
    let raw = file.as_raw_fd();
    if raw == target {
        std::mem::forget(file);
    } else {
        let _ = dup2_retry(raw, target);
    }
}

#[cfg(unix)]
pub(super) fn redirect_stdout_devnull() {
    if let Ok(devnull) = File::open("/dev/null") {
        redirect_fd(devnull, 1);
    }
}

/// Redirect Windows `STD_ERROR_HANDLE` to a cloned handle of `file`, dropping
/// any prior rotated handle we installed so `.3` deletion never hits `ACCESS_DENIED`.
#[cfg(windows)]
pub(super) fn redirect_windows_stderr(file: &File, close_inherited: bool) {
    use std::ffi::c_void;
    use std::os::windows::io::{AsRawHandle, OwnedHandle};
    use std::sync::Mutex;

    const STD_ERROR_HANDLE: u32 = (-12i32) as u32;
    const INVALID_HANDLE: isize = -1;
    unsafe extern "system" {
        fn GetStdHandle(n_std_handle: u32) -> *mut c_void;
        fn SetStdHandle(n_std_handle: u32, h_handle: *mut c_void) -> i32;
        fn CloseHandle(h_object: *mut c_void) -> i32;
    }

    static STDERR_HANDLE: Mutex<Option<OwnedHandle>> = Mutex::new(None);
    let Ok(dup) = file.try_clone() else {
        return;
    };
    let owned: OwnedHandle = dup.into();
    let new_raw = owned.as_raw_handle();
    let mut guard = STDERR_HANDLE.lock().unwrap_or_else(|e| e.into_inner());
    let prev_inherited = if close_inherited && guard.is_none() {
        unsafe { GetStdHandle(STD_ERROR_HANDLE) }
    } else {
        std::ptr::null_mut()
    };
    if unsafe { SetStdHandle(STD_ERROR_HANDLE, new_raw) } != 0 {
        *guard = Some(owned);
        if !prev_inherited.is_null()
            && prev_inherited as isize != INVALID_HANDLE
            && prev_inherited != new_raw
        {
            unsafe {
                CloseHandle(prev_inherited);
            }
        }
    }
}
