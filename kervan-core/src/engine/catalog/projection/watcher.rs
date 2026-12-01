//! Filesystem watcher integration using [`notify`] and [`notify_debouncer_full`].
//!
//! Watches static prefixes of catalog `scope_paths`, coalesces bursts with 300 ms debounce,
//! filters paths using `.gitignore`, and translates filesystem events into projection invalidations.

use notify::RecursiveMode;
use notify_debouncer_full::{new_debouncer, DebounceEventResult, Debouncer, RecommendedCache};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub const DEFAULT_DEBOUNCE_MS: u64 = 300;

/// Messages emitted by the filesystem watcher to the freshness projection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WatcherEvent {
    /// Source files changed (paths relative to workspace root if possible).
    PathsChanged(Vec<PathBuf>),
    /// Git metadata changed (`.git/HEAD`, `.git/refs`, `.git/index`), requiring artifact rechecks.
    GitStateChanged,
    /// Watcher overflow, buffer loss, or inotify gap requiring full projection rescan (all Yellow).
    RescanNeeded,
}

/// Extracts the static directory or file prefix from a glob pattern.
///
/// Strips glob meta-characters (`*`, `?`, `[`, `{`) and returns the longest concrete leading path.
/// Examples:
/// - `"src/**"` -> `"src"`
/// - `"docs/report.html"` -> `"docs/report.html"`
/// - `"tests/*/*.rs"` -> `"tests"`
/// - `"*.md"` -> `"."`
pub fn extract_static_prefix(scope_pattern: &str) -> PathBuf {
    let clean = scope_pattern.trim();
    if clean.is_empty() {
        return PathBuf::from(".");
    }

    // Find first glob wildcard
    let first_glob = clean.find(['*', '?', '[', '{']);

    match first_glob {
        None => PathBuf::from(clean),
        Some(idx) => {
            let prefix = &clean[..idx];
            if let Some(last_slash) = prefix.rfind('/') {
                let dir = &prefix[..last_slash];
                if dir.is_empty() {
                    if clean.starts_with('/') {
                        PathBuf::from("/")
                    } else {
                        PathBuf::from(".")
                    }
                } else {
                    PathBuf::from(dir)
                }
            } else {
                PathBuf::from(".")
            }
        }
    }
}

/// Checks whether a path corresponds to a significant git state transition.
pub fn is_git_state_change(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    let path_str = raw.replace('\\', "/");
    path_str.contains(".git/HEAD")
        || path_str.contains(".git/refs/")
        || path_str.contains(".git/index")
        || path_str.ends_with(".git/HEAD")
        || path_str.ends_with(".git/index")
}

/// Checks whether a path should be ignored by the watcher.
pub fn should_ignore_path(path: &Path, repo_root: &Path) -> bool {
    let raw = path.to_string_lossy();
    let path_str = raw.replace('\\', "/");

    // Special handling for .git
    if path_str.contains(".git") {
        // We DO NOT ignore HEAD, refs, or index changes
        return !is_git_state_change(path);
    }

    // Ignore typical temporary and build artifacts
    if path_str.contains("/target/")
        || path_str.contains("/node_modules/")
        || path_str.contains("/.kervan/catalog-events.db")
        || path_str.ends_with('~')
        || path_str.ends_with(".swp")
        || path_str.ends_with(".tmp")
    {
        return true;
    }

    // Check .gitignore if present in repo_root
    let gitignore_path = repo_root.join(".gitignore");
    if gitignore_path.exists() {
        let (gi, _) = ignore::gitignore::Gitignore::new(&gitignore_path);
        let rel_path = path.strip_prefix(repo_root).unwrap_or(path);
        if gi.matched(rel_path, path.is_dir()).is_ignore() {
            return true;
        }
    }

    false
}

/// Active filesystem watcher for catalog freshness projections.
pub struct CatalogWatcher {
    _debouncer: Debouncer<notify::RecommendedWatcher, RecommendedCache>,
    is_active: Arc<AtomicBool>,
}

impl CatalogWatcher {
    /// Create and start a new debounced filesystem watcher.
    ///
    /// Watches given `scope_prefixes` rooted at `workspace_root`.
    /// Sends [`WatcherEvent`] notifications over `event_tx`.
    pub fn start<F>(
        workspace_root: PathBuf,
        scope_prefixes: Vec<PathBuf>,
        debounce_duration: Duration,
        mut on_event: F,
    ) -> Result<Self, notify::Error>
    where
        F: FnMut(WatcherEvent) + Send + 'static,
    {
        let is_active = Arc::new(AtomicBool::new(true));
        let active_flag = is_active.clone();
        let ws_root = workspace_root.clone();

        let mut debouncer =
            new_debouncer(debounce_duration, None, move |res: DebounceEventResult| {
                if !active_flag.load(Ordering::Relaxed) {
                    return;
                }

                match res {
                    Ok(events) => {
                        let mut changed_paths = Vec::new();
                        let mut has_git_state = false;
                        let mut need_rescan = false;

                        for debounced in events {
                            if debounced.event.need_rescan() {
                                need_rescan = true;
                                break;
                            }

                            for p in &debounced.event.paths {
                                if is_git_state_change(p) {
                                    has_git_state = true;
                                } else if !should_ignore_path(p, &ws_root) {
                                    changed_paths.push(p.clone());
                                }
                            }
                        }

                        if need_rescan {
                            on_event(WatcherEvent::RescanNeeded);
                        } else {
                            if has_git_state {
                                on_event(WatcherEvent::GitStateChanged);
                            }
                            if !changed_paths.is_empty() {
                                on_event(WatcherEvent::PathsChanged(changed_paths));
                            }
                        }
                    }
                    Err(errors) => {
                        // On watcher errors or buffer overflows, request rescan
                        for err in errors {
                            crate::log_lifecycle!(
                                warn,
                                "[WARN] [catalog-watcher] notify error: {}",
                                err
                            );
                        }
                        on_event(WatcherEvent::RescanNeeded);
                    }
                }
            })?;

        // Deduplicate and watch static prefix roots
        let mut watched_roots = HashSet::new();
        for pfx in scope_prefixes {
            let full_path = if pfx.is_absolute() {
                pfx
            } else {
                workspace_root.join(pfx)
            };

            if full_path.exists() && watched_roots.insert(full_path.clone()) {
                let _ = debouncer.watch(&full_path, RecursiveMode::Recursive);
            }
        }

        // Also watch .git if present
        let git_dir = workspace_root.join(".git");
        if git_dir.exists() && watched_roots.insert(git_dir.clone()) {
            let _ = debouncer.watch(&git_dir, RecursiveMode::Recursive);
        }

        Ok(Self {
            _debouncer: debouncer,
            is_active,
        })
    }

    /// Stop the watcher.
    pub fn stop(&self) {
        self.is_active.store(false, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_static_prefix() {
        assert_eq!(extract_static_prefix("src/**"), PathBuf::from("src"));
        assert_eq!(
            extract_static_prefix("src/lib.rs"),
            PathBuf::from("src/lib.rs")
        );
        assert_eq!(extract_static_prefix("docs/*.html"), PathBuf::from("docs"));
        assert_eq!(extract_static_prefix("a/b/c?/*"), PathBuf::from("a/b"));
        assert_eq!(extract_static_prefix("*.md"), PathBuf::from("."));
        assert_eq!(extract_static_prefix(""), PathBuf::from("."));
    }

    #[test]
    fn test_is_git_state_change() {
        assert!(is_git_state_change(Path::new(".git/HEAD")));
        assert!(is_git_state_change(Path::new(".git/index")));
        assert!(is_git_state_change(Path::new(".git/refs/heads/master")));
        assert!(!is_git_state_change(Path::new(".git/objects/12/3456")));
        assert!(!is_git_state_change(Path::new("src/main.rs")));
    }
}
