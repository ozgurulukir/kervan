//! Persisted window bounds (#1240 ergonomics). The file lives under the
//! state root via `kervan_core::brand_home::state_path` — the only sanctioned
//! resolver — and the empty sentinel (no state root) reads nothing and
//! writes nothing.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Physical-pixel window rectangle restored on the next launch.
/// `maximized` defaults false so bounds files written before Wave 6 (which
/// had no such field) still load.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowBounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub maximized: bool,
}

impl WindowBounds {
    fn is_usable(&self) -> bool {
        self.width > 0 && self.height > 0
    }
}

/// `<state root>/desktop-window.json`, or the empty sentinel when no state
/// root resolves. Never joined onto: callers treat empty as "disabled".
pub fn bounds_path() -> PathBuf {
    kervan_core::brand_home::state_path("desktop-window.json")
}

/// Load bounds from an explicit path (hermetic seam). Any read/parse/shape
/// failure — including the empty sentinel — is `None`, never a panic.
pub fn load_from(path: &Path) -> Option<WindowBounds> {
    if path.as_os_str().is_empty() {
        return None;
    }
    let raw = std::fs::read_to_string(path).ok()?;
    let bounds: WindowBounds = serde_json::from_str(&raw).ok()?;
    bounds.is_usable().then_some(bounds)
}

/// Load bounds from the state-root file.
pub fn load() -> Option<WindowBounds> {
    load_from(&bounds_path())
}

/// Save bounds to an explicit path (hermetic seam), creating the parent
/// directory. The empty sentinel is refused instead of inventing a
/// cwd-relative file (#669).
pub fn save_to(path: &Path, bounds: &WindowBounds) -> io::Result<()> {
    if path.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "no state root: desktop window bounds are disabled for this process",
        ));
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let raw =
        serde_json::to_string(bounds).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    // Write-then-rename: a crash mid-write must not leave torn JSON at
    // `path` (load would discard the rect, but the atomic-rename rule
    // keeps the last good bounds instead).
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, raw)?;
    std::fs::rename(&tmp, path)
}

/// Save bounds to the state-root file; failures only warn (losing the last
/// window rect must never block exit).
pub fn save(bounds: &WindowBounds) {
    if let Err(error) = save_to(&bounds_path(), bounds) {
        tracing::warn!("cannot persist desktop window bounds: {error}");
    }
}

#[cfg(test)]
#[path = "window_state_tests.rs"]
mod tests;
