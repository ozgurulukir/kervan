//! State-root resolution — the one place that answers "where does kervan keep
//! its per-user state?" (#669).
//!
//! The rule, in full: the `KERVAN_HOME` override wins when set (trimmed; a
//! blank value falls through — issue #181 semantics, mirrored by the TS
//! `brandHomeOpt()` helper), else `HOME_DIR_NAME` under the user home
//! (`HOME`, else `USERPROFILE`). When neither resolves — `env -i`, a bare
//! systemd unit, a cron entry without `HOME` — there is **no** state root, and
//! callers must seed nothing. The pre-#669 fallbacks (`/tmp/.kervan`, and
//! `./.kervan`) were worse than no state at all: they handed any local process
//! a writable directory it could pre-create with symlinks, and every reader
//! resolved it differently.
//!
//! Four shapes, one per caller kind:
//!
//! - [`home_opt`] — `Option<PathBuf>`, the state root itself, for callers that
//!   can express "no root".
//! - [`state_dir`] — `Option<PathBuf>` for *directory* stores (sessions,
//!   workspace, skills, templates, fixtures, events, mesh sandbox).
//! - [`state_path`] — the **empty-`PathBuf` sentinel** for constructors whose
//!   signature forces a `PathBuf`: such a caller reads nothing and its writes
//!   fail, instead of inventing a location. Never `join` a name onto it — that
//!   is what [`state_dir`] exists for.
//! - [`user_home_opt`] — the real user home, *ignoring* `KERVAN_HOME`, for
//!   guards (`$HOME/.ssh` stays the operator's tree however kervan is
//!   relocated) and `~` expansion, which mean the user's home literally.
//!
//! There is deliberately **no eager `PathBuf` variant**: it could only invent
//! something for "no root", and every invention (`.`, `/tmp`) is the bug.
//!
//! Everything here is a *read*. Nothing in this module creates a directory, a
//! file, or an env var; seeding decisions belong to the caller that can refuse.
//! `brand` re-exports these so `crate::brand::home_opt()` remains the public
//! name.

use std::path::PathBuf;

use crate::brand::{env, HOME_DIR_NAME};

/// The state root: the `KERVAN_HOME` override when set, else `HOME_DIR_NAME`
/// under the user home, else `None`.
///
/// There is deliberately **no** eager-path variant of this: a `PathBuf` shape
/// has to invent something for "no root", and every such invention (`/tmp`,
/// `.`) is a writable directory a local process can pre-create with symlinks
/// (#669). Callers that need a `PathBuf` take [`state_path`] (file, empty
/// sentinel) or [`state_dir`] (`Option`), and decide what absence means.
pub fn home_opt() -> Option<PathBuf> {
    home_opt_from(
        std::env::var(env("HOME")).ok(),
        std::env::var("HOME").ok(),
        std::env::var("USERPROFILE").ok(),
    )
}

/// Pure resolver behind [`home_opt`] — takes the raw env values so it can be
/// tested hermetically without mutating process-wide environment variables.
fn home_opt_from(
    override_value: Option<String>,
    home_value: Option<String>,
    userprofile_value: Option<String>,
) -> Option<PathBuf> {
    if let Some(dir) = normalized_env_dir(override_value) {
        return Some(PathBuf::from(dir));
    }
    // `HOME=""` / `HOME="   "` (systemd `Environment=HOME=`, some CI images)
    // must read as "unset", not as a relative root: `.kervan` — the same rule
    // the override already follows (#669).
    normalized_env_dir(home_value)
        .or_else(|| normalized_env_dir(userprofile_value))
        .map(|h| PathBuf::from(h).join(HOME_DIR_NAME))
}

/// The **real** user home (`HOME`, else `USERPROFILE`) — [`home_opt`] without
/// the `KERVAN_HOME` override.
///
/// Two kinds of caller need this instead of [`home_opt`]: guards that compare
/// against the operator's own tree (a permission grant must never cover
/// `$HOME/.ssh`, and relocating kervan's state root must not relocate the tree
/// the guard protects), and `~` expansion / toolchain probes (`$HOME/.cargo`),
/// which mean the user's home literally. State paths — everything kervan reads
/// and writes — must not use it: `KERVAN_HOME` wins for those (#669).
pub fn user_home_opt() -> Option<PathBuf> {
    normalized_env_dir(std::env::var("HOME").ok())
        .or_else(|| normalized_env_dir(std::env::var("USERPROFILE").ok()))
        .map(PathBuf::from)
}

/// `<state root>/<file>` for a constructor whose signature forces a
/// [`PathBuf`], or the **empty sentinel** when no state root resolves: such a
/// caller reads nothing and its writes fail, instead of seeding `/tmp/.kervan`
/// or a cwd-relative `./.kervan`.
///
/// The sentinel is a *file* answer: never `join` a name onto it, or the result
/// silently becomes a cwd-relative path (that is why the write paths refuse an
/// empty path explicitly). Directory-valued resolvers return `Option<PathBuf>`
/// from [`home_opt`] instead.
pub fn state_path(file: &str) -> PathBuf {
    match home_opt() {
        Some(root) => root.join(file),
        None => {
            crate::log_lifecycle!(
                warn,
                "[kervan] no state root: neither {} nor HOME/USERPROFILE is set — '{file}' is \
                 disabled for this process (nothing read, nothing written)",
                env("HOME")
            );
            PathBuf::new()
        }
    }
}

/// `<state root>/<dir>` for a **directory**-valued store whose caller can
/// express "no root", or `None`.
///
/// This is the directory counterpart of [`state_path`], and the reason never to
/// `join` a name onto that sentinel: joining onto the empty path yields a
/// cwd-relative name, which is exactly the fallback #669 deletes. A caller that
/// cannot express absence (`fn x() -> PathBuf`) must change shape or refuse the
/// operation, not paper over `None`.
pub fn state_dir(dir: &str) -> Option<PathBuf> {
    home_opt().map(|root| root.join(dir))
}

/// Normalized home-dir env value: trimmed, empty/whitespace → `None`.
fn normalized_env_dir(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// Test-only plumbing for the home env vars. `std::env` is process-global and
/// `cargo test` runs one process with parallel threads, so **every** test that
/// touches `KERVAN_HOME` / `HOME` / `USERPROFILE` goes through this lock — one
/// lock for the whole crate, not one per module (two uncoordinated locks do not
/// serialize anything).
#[cfg(any(test, feature = "test-support"))]
pub mod test_env {
    use std::ffi::OsString;
    use std::path::Path;
    use std::sync::{Mutex, MutexGuard};

    /// The crate-wide home-env lock every home-mutating test takes.
    static HOME_ENV_LOCK: Mutex<()> = Mutex::new(());

    /// Home env vars [`HomeEnv`] saves, restores, and owns while it is alive.
    fn guarded_keys() -> [String; 3] {
        [
            crate::brand::env("HOME"),
            "HOME".to_string(),
            "USERPROFILE".to_string(),
        ]
    }

    fn apply(key: &str, value: Option<&Path>) {
        match value {
            Some(p) => std::env::set_var(key, p),
            None => std::env::remove_var(key),
        }
    }

    /// Holds the home-env lock and installs `home` / `kervan_home` for the
    /// duration of a test; restores every saved value on drop, including when an
    /// assertion panics. `None` *unsets* the variable (`env -i` semantics) and
    /// `USERPROFILE` is always cleared, so no test can fall through to the
    /// developer's real Windows-style home.
    pub struct HomeEnv {
        saved: Vec<(String, Option<OsString>)>,
        _guard: MutexGuard<'static, ()>,
    }

    impl HomeEnv {
        pub fn new(home: Option<&Path>, kervan_home: Option<&Path>) -> Self {
            let guard = HOME_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let saved = guarded_keys()
                .into_iter()
                .map(|key| {
                    let previous = std::env::var_os(&key);
                    (key, previous)
                })
                .collect();
            apply("HOME", home);
            apply(&crate::brand::env("HOME"), kervan_home);
            apply("USERPROFILE", None);
            Self {
                saved,
                _guard: guard,
            }
        }
    }

    impl Drop for HomeEnv {
        fn drop(&mut self) {
            for (key, previous) in self.saved.drain(..) {
                match previous {
                    Some(value) => std::env::set_var(&key, value),
                    None => std::env::remove_var(&key),
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "brand_home_tests.rs"]
mod tests;
