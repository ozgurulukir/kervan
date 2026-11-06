//! Platform abstraction layer.
//!
//! Single home for code whose shape differs per-OS. Each facet lives in one
//! module with a cross-platform public API and `#[cfg]`-split internals, so
//! callers never branch on the target OS themselves.
//!
//! - [`paths`] — daemon local-socket path/name resolution (`XDG_RUNTIME_DIR`
//!   → temp fallback on unix, `%TEMP%\kervan-sockets` + `\\.\pipe\kervan-*`
//!   named pipes on Windows).
//! - [`perms`] — restrictive file-mode helpers (`0700`/`0600` on unix,
//!   no-op on Windows until the ACL phase).
//! - [`ipc`] — dual-transport IPC plumbing over `interprocess` local
//!   sockets: unix domain sockets on unix, named pipes on Windows. Identical
//!   newline-delimited framing on both.

pub mod ipc;
pub mod paths;
pub mod perms;

/// Runtime OS check for diagnostics and behavior notes.
pub fn is_windows() -> bool {
    cfg!(windows)
}

#[cfg(test)]
mod tests {
    use super::is_windows;

    #[test]
    fn is_windows_matches_compile_target() {
        assert_eq!(is_windows(), cfg!(windows));
    }
}
