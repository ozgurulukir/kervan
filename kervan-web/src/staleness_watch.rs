//! Half-upgrade watch over deployed artifacts and checkout sources (#1297).
//!
//! Split from `identity` (build line + source scan) so both files stay under
//! the length ratchet. `identity` re-exports everything here, so existing
//! `identity::*` paths (binary, tests) keep working unchanged.

use crate::identity::{
    iso8601, modified_at, never_cancelled, newer_sources_bounded_cancellable,
    newest_mtime_under_bounded_cancellable, MAX_WALK_DEPTH, MAX_WALK_ENTRIES,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::SystemTime;

/// One detected cause of "this process no longer matches what is on disk".
#[derive(Clone, Debug, PartialEq)]
pub enum StaleCause {
    /// `src/*.rs` newer than the process — only reachable from a checkout.
    Sources(Vec<PathBuf>),
    /// The running executable file was replaced after boot (#1297); carries
    /// its mtime so a second replacement re-warns instead of matching the
    /// debounced signature forever (M1, PR #1310 review; millisecond
    /// resolution — replacements within 1 ms render one signature).
    Executable(PathBuf, SystemTime),
    /// A UI-bundle file is newer than the process (#1297); carries the
    /// newest such mtime so the warning can name *when* it changed.
    UiAssets { dir: PathBuf, newest: SystemTime },
}

impl StaleCause {
    /// Stable one-line rendering folded into the debounced signature and the
    /// warning text; paths keep the full form (`/tmp/...` fixtures included).
    fn describe(&self) -> String {
        match self {
            Self::Sources(newer) => {
                // Name the modules (capped at `MAX_NAMED_FILES`) so the
                // warning stays actionable without the legacy formatter.
                let shown: Vec<String> = newer
                    .iter()
                    .take(crate::identity::MAX_NAMED_FILES)
                    .map(|path| path.display().to_string())
                    .collect();
                let rest = newer.len() - shown.len();
                let more = if rest > 0 {
                    format!(" (+{rest} more)")
                } else {
                    String::new()
                };
                format!(
                    "{} src module(s) newer than this process: {}{}",
                    newer.len(),
                    shown.join(", "),
                    more
                )
            }
            Self::Executable(exe, modified) => {
                format!(
                    "executable {} was replaced after this process started (modified {})",
                    exe.display(),
                    iso8601(*modified)
                )
            }
            Self::UiAssets { dir, newest } => format!(
                "UI assets under {} changed after this process started (newest {})",
                dir.display(),
                iso8601(*newest)
            ),
        }
    }
}

/// Pure detection core: every cause observable right now. Kept free of
/// process state (`current_exe`, env, cwd) so tests pin it with tempdirs.
pub fn detect_stale_causes(
    src_dir: &Path,
    exe: Option<&Path>,
    ui_dir: Option<&Path>,
    started_at: SystemTime,
) -> Vec<StaleCause> {
    detect_stale_causes_cancellable(src_dir, exe, ui_dir, started_at, never_cancelled())
        .unwrap_or_default()
}

/// Cancellable form of [`detect_stale_causes`] (#1329): `None` means a walk
/// was aborted by `cancel`, so the result is incomplete and must not be
/// reported as either stale or fresh.
pub(crate) fn detect_stale_causes_cancellable(
    src_dir: &Path,
    exe: Option<&Path>,
    ui_dir: Option<&Path>,
    started_at: SystemTime,
    cancel: &AtomicBool,
) -> Option<Vec<StaleCause>> {
    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    let mut causes = Vec::new();
    let newer = newer_sources_bounded_cancellable(
        src_dir,
        started_at,
        MAX_WALK_DEPTH,
        MAX_WALK_ENTRIES,
        cancel,
    )?;
    if !newer.is_empty() {
        causes.push(StaleCause::Sources(newer));
    }
    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    if let Some(exe) = exe {
        if let Some(modified) = modified_at(exe).filter(|m| *m > started_at) {
            causes.push(StaleCause::Executable(exe.to_path_buf(), modified));
        }
    }
    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    if let Some(ui_dir) = ui_dir {
        let newest = newest_mtime_under_bounded_cancellable(
            ui_dir,
            MAX_WALK_DEPTH,
            MAX_WALK_ENTRIES,
            cancel,
        )?;
        if let Some(newest) = newest {
            if newest > started_at {
                causes.push(StaleCause::UiAssets {
                    dir: ui_dir.to_path_buf(),
                    newest,
                });
            }
        }
    }
    Some(causes)
}

/// Boot line naming every watch root and whether it resolved, so a missing
/// checkout on an install reads as an expected state, not a silent gap
/// (#1297). A root renders its path plain when it exists, `(absent)` when
/// it does not; `src_dir` is the CARGO_MANIFEST_DIR join, not canonicalized.
pub fn watch_roots_line(src_dir: &Path, exe: Option<&Path>, ui_dir: Option<&Path>) -> String {
    let render = |label: &str, root: Option<&Path>| match root {
        Some(root) if root.exists() => format!("{label}={}", root.display()),
        Some(root) => {
            // The UI sentinel (`__kervan_ui_missing__`) must not read as a
            // watched directory that merely happens not to exist yet.
            format!("{label}={} (absent)", root.display())
        }
        None => format!("{label}=(absent)"),
    };
    format!(
        "[web] Staleness watch roots: {}, {}, {}",
        render("src", Some(src_dir)),
        render("exe", exe),
        render("ui", ui_dir),
    )
}

/// Debounces the warning by the detected-cause signature: a changed set
/// warns once, an unchanged set stays quiet, and an empty set is never
/// announced. Causes are re-detected on every `check` (exe path, UI dir and
/// source dir are re-stat'ed), so a replacement mid-run is seen within one
/// interval; the signature itself only gates repeat warnings.
pub struct StalenessWatch {
    src_dir: PathBuf,
    started_at: SystemTime,
    exe: Option<PathBuf>,
    ui_dir: Option<PathBuf>,
    signature: Option<String>,
}

impl StalenessWatch {
    pub fn new(src_dir: PathBuf, started_at: SystemTime) -> Self {
        Self::with_artifacts(src_dir, started_at, None, None)
    }

    /// Production constructor: also watch the deployed executable and UI
    /// bundle, the only staleness signals an install has (#1297).
    pub fn with_artifacts(
        src_dir: PathBuf,
        started_at: SystemTime,
        exe: Option<PathBuf>,
        ui_dir: Option<PathBuf>,
    ) -> Self {
        Self {
            src_dir,
            started_at,
            exe,
            ui_dir,
            signature: None,
        }
    }

    pub fn watch_roots_line(&self) -> String {
        watch_roots_line(&self.src_dir, self.exe.as_deref(), self.ui_dir.as_deref())
    }

    pub fn check(&mut self) -> Option<String> {
        self.check_cancellable(never_cancelled())
    }

    /// Cooperative-cancel form of [`Self::check`] (#1329). A cancelled walk
    /// returns `None` without touching the debounce signature, so the next
    /// run re-detects from scratch rather than treating partial work as fresh.
    pub fn check_cancellable(&mut self, cancel: &AtomicBool) -> Option<String> {
        let causes = detect_stale_causes_cancellable(
            &self.src_dir,
            self.exe.as_deref(),
            self.ui_dir.as_deref(),
            self.started_at,
            cancel,
        )?;
        if causes.is_empty() {
            // Forget the last set: the same artifact can be replaced again
            // and must warn again instead of being debounced forever (#1254).
            self.signature = None;
            return None;
        }
        let signature = causes
            .iter()
            .map(StaleCause::describe)
            .collect::<Vec<_>>()
            .join("\0");
        if self.signature.as_deref() == Some(signature.as_str()) {
            return None;
        }
        self.signature = Some(signature);
        let mut warning = format!(
            "STALE GATEWAY: {} (started {}); restart kervan-web to pick it up.",
            causes
                .iter()
                .map(StaleCause::describe)
                .collect::<Vec<_>>()
                .join("; "),
            iso8601(self.started_at)
        );
        // Checkout builds can still act on the source signal: a restart
        // alone will not compile the newer modules, it needs a rebuild.
        // `causes` already holds the scan (single tree walk per check).
        if causes
            .iter()
            .any(|cause| matches!(cause, StaleCause::Sources(_)))
        {
            warning.push_str(" Rebuild and restart kervan-web to pick them up.");
        }
        Some(warning)
    }
}
