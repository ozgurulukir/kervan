//! On-disk fixture registry (Plan 24D slice D1a).
//!
//! Every `*.json` file in the fixture directory declares one fixture. Load
//! is tolerant: unreadable, malformed, invalid, or duplicate files are
//! skipped with a human-readable reason in [`LoadReport`] instead of failing
//! the whole registry, so one bad pilot file cannot take the daemon's
//! scheduler down. Dotfiles (e.g. the engine's `.state.json`, which shares
//! the directory) are ignored entirely.

use super::spec::{validate_fixture, FixtureSpec};
use std::path::{Path, PathBuf};

/// Outcome of a registry load: how many fixtures loaded, and which files
/// were skipped with a human-readable reason each.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LoadReport {
    /// Number of valid fixtures loaded.
    pub loaded: usize,
    /// `(file_name, reason)` for every skipped `*.json` file.
    pub skipped: Vec<(String, String)>,
}

/// In-memory fixture registry loaded from a directory of `*.json` fixture
/// files. Tolerant by design: per-file failures skip that file (recorded in
/// [`LoadReport`]) rather than failing the load.
#[derive(Clone, Debug, Default)]
pub struct FixtureRegistry {
    fixtures: Vec<FixtureSpec>,
    report: LoadReport,
}

impl FixtureRegistry {
    /// Loads every non-dotfile `*.json` fixture in `dir` (sorted by path for
    /// a deterministic order).
    ///
    /// - Missing directory → `Ok(empty registry)` (fixtures are an optional
    ///   loop; absence is not an error).
    /// - Unreadable directory (permissions, not-a-dir) → `Err`.
    /// - Unreadable/malformed/invalid *file* → skipped with reason.
    /// - Unknown toolbelt entries → warn-and-keep (`eprintln!` in the
    ///   engine's namespaced `[fixture] WARNING` idiom).
    pub fn load(dir: &Path) -> std::io::Result<Self> {
        let mut registry = Self::default();
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // Optional loop, optional directory: empty registry.
                return Ok(registry);
            }
            Err(e) => return Err(e),
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .collect();
        paths.sort();
        for path in paths {
            let Some(name) = path
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_string)
            else {
                continue;
            };
            if !name.ends_with(".json") || name.starts_with('.') {
                // Dotfiles are engine/bookkeeping state, never fixtures
                // (`.state.json` lives in the same directory).
                continue;
            }
            let content = match std::fs::read_to_string(&path) {
                Ok(content) => content,
                Err(e) => {
                    registry
                        .report
                        .skipped
                        .push((name.clone(), format!("unreadable: {e}")));
                    continue;
                }
            };
            let spec: FixtureSpec = match serde_json::from_str(&content) {
                Ok(spec) => spec,
                Err(e) => {
                    registry
                        .report
                        .skipped
                        .push((name.clone(), format!("invalid fixture JSON: {e}")));
                    continue;
                }
            };
            if let Err(reason) = validate_fixture(&spec) {
                registry.report.skipped.push((name.clone(), reason));
                continue;
            }
            if registry.fixtures.iter().any(|f| f.id == spec.id) {
                registry
                    .report
                    .skipped
                    .push((name.clone(), format!("duplicate fixture id '{}'", spec.id)));
                continue;
            }
            if !spec.toolbelt.is_empty() {
                // Names are validated at dispatch time (per-agent allowed_tools
                // policy): unknown names simply match no tool, so warn-and-keep
                // is safe.
                eprintln!(
                    "[fixture] WARNING: fixture '{}': toolbelt {:?} — unknown names match no \
                     tool at dispatch; kept as-is",
                    spec.id, spec.toolbelt
                );
            }
            registry.report.loaded += 1;
            registry.fixtures.push(spec);
        }
        eprintln!(
            "[fixture] loaded {} fixture(s) from {} ({} skipped)",
            registry.report.loaded,
            dir.display(),
            registry.report.skipped.len()
        );
        Ok(registry)
    }

    /// Crate-test constructor: build a registry straight from specs without
    /// touching the filesystem.
    #[cfg(test)]
    pub(crate) fn from_specs(specs: &[FixtureSpec]) -> Self {
        Self {
            fixtures: specs.to_vec(),
            report: LoadReport::default(),
        }
    }

    /// Look up a loaded fixture by id.
    pub fn get(&self, id: &str) -> Option<&FixtureSpec> {
        self.fixtures.iter().find(|f| f.id == id)
    }

    /// All loaded fixtures, in deterministic (sorted-path) order.
    pub fn all(&self) -> &[FixtureSpec] {
        &self.fixtures
    }

    /// The load report (loaded count + skip reasons).
    pub fn load_report(&self) -> &LoadReport {
        &self.report
    }
}

/// Default fixture directory: `<baoclaw_home>/_fixture/`.
pub fn default_fixture_dir() -> PathBuf {
    crate::engine::session_persistence::default_baoclaw_home_dir().join("_fixture")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_reads_valid_files_and_reports_skips() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("morning-brief.json"),
            r#"{"id":"morning-brief","schedule":{"daily_at":"07:30"},"template":"Brief."}"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("mailbox-duty.json"),
            r#"{"id":"mailbox-duty","trigger":{"wake":{}},"template":"Triage.","toolbelt":["mailbox"]}"#,
        )
        .unwrap();
        // Invalid: no schedule and no trigger.
        std::fs::write(
            dir.path().join("gateless.json"),
            r#"{"id":"gateless","template":"No gate."}"#,
        )
        .unwrap();

        let registry = FixtureRegistry::load(dir.path()).unwrap();
        let report = registry.load_report();
        assert_eq!(report.loaded, 2);
        assert_eq!(report.skipped.len(), 1);
        assert_eq!(report.skipped[0].0, "gateless.json");
        assert!(report.skipped[0].1.contains("schedule/trigger"));

        assert!(registry.get("morning-brief").is_some());
        assert!(registry.get("mailbox-duty").is_some());
        assert!(registry.get("gateless").is_none());
        assert_eq!(registry.all().len(), 2);
        // Warn-and-keep: the mailbox-duty toolbelt entry survives.
        assert_eq!(
            registry.get("mailbox-duty").unwrap().toolbelt,
            vec!["mailbox".to_string()]
        );
    }

    #[test]
    fn load_skips_malformed_json_and_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("a-fixture.json"),
            r#"{"id":"a-fixture","schedule":{"every_hours":6},"template":"A"}"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("b-fixture.json"),
            r#"{"id":"a-fixture","schedule":{"every_hours":6},"template":"dup"}"#,
        )
        .unwrap();
        std::fs::write(dir.path().join("broken.json"), "{not json").unwrap();
        std::fs::write(dir.path().join("notes.txt"), "ignored: not json").unwrap();

        let registry = FixtureRegistry::load(dir.path()).unwrap();
        let report = registry.load_report();
        assert_eq!(report.loaded, 1);
        assert_eq!(report.skipped.len(), 2);
        let reasons: Vec<&str> = report.skipped.iter().map(|(_, r)| r.as_str()).collect();
        assert!(reasons.iter().any(|r| r.contains("duplicate fixture id")));
        assert!(reasons.iter().any(|r| r.contains("invalid fixture JSON")));
        assert_eq!(registry.all()[0].id, "a-fixture");
    }

    #[test]
    fn load_ignores_dotfiles_like_the_engine_state_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("a-fixture.json"),
            r#"{"id":"a-fixture","schedule":{"every_hours":6},"template":"A"}"#,
        )
        .unwrap();
        // The engine persists run state into the same directory; a state file
        // is not a fixture and must neither load nor surface as a skip.
        std::fs::write(
            dir.path().join(".state.json"),
            r#"{"a-fixture":"2026-10-16T09:00:00Z"}"#,
        )
        .unwrap();

        let registry = FixtureRegistry::load(dir.path()).unwrap();
        assert_eq!(registry.load_report().loaded, 1);
        assert!(registry.load_report().skipped.is_empty());
        assert_eq!(registry.all().len(), 1);
    }

    #[test]
    fn load_missing_dir_is_empty_registry() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nope");
        let registry = FixtureRegistry::load(&missing).unwrap();
        assert_eq!(registry.load_report().loaded, 0);
        assert!(registry.all().is_empty());
    }

    #[test]
    fn default_fixture_dir_is_under_baoclaw_home() {
        // Composed the same way as the other engine state dirs:
        // `default_baoclaw_home_dir().join(<subdir>)`.
        let dir = default_fixture_dir();
        assert!(dir.ends_with("_fixture"));
    }
}
