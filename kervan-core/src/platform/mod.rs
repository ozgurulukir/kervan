//! Platform abstraction layer.
//!
//! Single home for code whose shape differs per-OS. Each facet lives in one
//! module with a cross-platform public API and `#[cfg]`-split internals, so
//! callers never branch on the target OS themselves.
//!
//! - [`canonical`] — canonical filesystem paths in operator spelling: strips
//!   Windows verbatim `\\?\` prefixes at the source so grants, boundary
//!   comparisons, denial messages, and dispatch pinning agree (#1354).
//! - [`paths`] — daemon local-socket path/name resolution (`XDG_RUNTIME_DIR`
//!   → temp fallback on unix, `%TEMP%\kervan-sockets` + `\\.\pipe\kervan-*`
//!   named pipes on Windows).
//! - [`perms`] — restrictive file-mode helpers (`0700`/`0600` on unix,
//!   no-op on Windows until the ACL phase).
//! - [`ipc`] — dual-transport IPC plumbing over `interprocess` local
//!   sockets: unix domain sockets on unix, named pipes on Windows. Identical
//!   newline-delimited framing on both.
//! - [`process`] — subprocess constructors that suppress console window
//!   allocation (`CREATE_NO_WINDOW`) on Windows.

pub mod canonical;
pub mod identity;
pub mod ipc;
#[cfg(windows)]
pub mod ipc_windows;
pub mod paths;
pub mod perms;
pub mod process;
