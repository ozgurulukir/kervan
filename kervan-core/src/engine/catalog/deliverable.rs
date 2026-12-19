//! Optimistic concurrency control and atomic deliverable persistence.
//!
//! Provides `record_deliverable` which coordinates versioned file writes,
//! conditional event log appends (`append_if`), and atomic pointer swaps.
//! Also provides `reconcile_pointers` for crash recovery and orphan GC.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};

use crate::brand;
use crate::engine::catalog::events::{
    validate_stream_id, CatalogEventLog, Compare, DeliverableVersionRecordedPayload, Precondition,
    UncommittedEvent,
};
use crate::engine::catalog::{CatalogError, IndexEntry};
use crate::fs_atomic;

/// Policy for handling deliverable version conflicts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ConflictPolicy {
    /// Keep both: persist the versioned file but do not advance the pointer.
    #[default]
    KeepBoth,
    /// Discard the conflicting versioned file from disk.
    Reject,
    /// Force append unconditionally and advance the pointer to the latest content.
    Supersede,
}

impl fmt::Display for ConflictPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::KeepBoth => write!(f, "keep_both"),
            Self::Reject => write!(f, "reject"),
            Self::Supersede => write!(f, "supersede"),
        }
    }
}

impl std::str::FromStr for ConflictPolicy {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "keep_both" | "keepboth" => Ok(Self::KeepBoth),
            "reject" => Ok(Self::Reject),
            "supersede" => Ok(Self::Supersede),
            other => Err(format!(
                "Unknown conflict policy '{}'. Valid: keep_both, reject, supersede",
                other
            )),
        }
    }
}

/// The result of recording a deliverable.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeliverableOutcome {
    /// Successfully committed and pointer updated.
    Recorded {
        version: i64,
        versioned_path: PathBuf,
        pointer_path: PathBuf,
        /// SHA-256 hex of the committed content, computed here so callers can
        /// register/annotate without re-reading or re-hashing (ADR #180).
        #[serde(default)]
        content_hash: String,
    },
    /// Identical content already committed as latest; pointer verified, no new event appended.
    Unchanged {
        version: i64,
        versioned_path: PathBuf,
        pointer_path: PathBuf,
        #[serde(default)]
        content_hash: String,
    },
    /// Precondition failed; conflict handled according to policy.
    Conflict {
        expected_version: Option<i64>,
        actual_version: Option<i64>,
        kept_as: Option<PathBuf>,
    },
}

/// Parameters for recording a deliverable.
pub struct DeliverableParams<'a> {
    pub cwd: &'a Path,
    pub project_slug: &'a str,
    pub pointer_rel: &'a Path,
    pub versioned_rel: &'a Path,
    pub content: &'a [u8],
    pub base_version: Option<i64>,
    pub policy: ConflictPolicy,
    pub urn: Option<String>,
    pub causation_id: Option<String>,
    pub correlation_id: Option<String>,
}

/// Format standard deliverable stream identity: deliverable/<project_slug>/<pointer_rel_path>
pub fn deliverable_stream_id(project_slug: &str, pointer_rel: &Path) -> String {
    let clean_ptr = pointer_rel
        .to_string_lossy()
        .replace('\\', "/")
        .trim_start_matches('/')
        .to_string();
    format!("deliverable/{}/{}", project_slug, clean_ptr)
}

/// Record a deliverable following the 4-step atomic ordering:
/// 1. Atomic versioned file write.
/// 2. Conditional compare append (`append_if`).
/// 3. Atomic pointer swap (`replace_symlink_atomic`).
/// 4. Handle conflict or emit result.
pub fn record_deliverable(
    params: DeliverableParams<'_>,
    log: &CatalogEventLog,
) -> Result<DeliverableOutcome, CatalogError> {
    // `pointer_rel`/`versioned_rel` originate from agent-declared output paths;
    // without this check an absolute fragment would replace the `cwd` join base
    // and a `..` fragment would climb out of the project tree entirely.
    fs_atomic::validate_in_tree_rel(params.pointer_rel)
        .map_err(|e| CatalogError::InvalidPath(format!("pointer_rel: {}", e)))?;
    fs_atomic::validate_in_tree_rel(params.versioned_rel)
        .map_err(|e| CatalogError::InvalidPath(format!("versioned_rel: {}", e)))?;

    let full_versioned = params.cwd.join(params.versioned_rel);
    let full_pointer = params.cwd.join(params.pointer_rel);
    let stream_id = deliverable_stream_id(params.project_slug, params.pointer_rel);
    validate_stream_id(&stream_id)?;

    let content_hash = IndexEntry::compute_sha256(params.content);

    // Fast-path: idempotent check if the latest event on this stream already
    // has identical content. The caller's `versioned_rel` may name a fresh file
    // that was never written, so only the recorded version may back the pointer.
    let existing_events = log.read_stream(&stream_id)?;
    if let Some(last) = existing_events.last() {
        if let Ok(payload) =
            serde_json::from_str::<DeliverableVersionRecordedPayload>(&last.payload)
        {
            let recorded_rel = PathBuf::from(&payload.versioned_path);
            let recorded_versioned = params.cwd.join(&recorded_rel);
            let base_matches =
                params.base_version.is_none() || params.base_version == Some(last.version);
            if payload.content_hash == content_hash
                && base_matches
                && fs_atomic::validate_in_tree_rel(&recorded_rel).is_ok()
                && recorded_versioned.is_file()
            {
                // A failed swap must surface: returning Unchanged here would
                // claim success while the pointer still names an old version.
                fs_atomic::replace_symlink_atomic(&recorded_versioned, &full_pointer)?;
                return Ok(DeliverableOutcome::Unchanged {
                    version: last.version,
                    versioned_path: recorded_versioned,
                    pointer_path: full_pointer,
                    content_hash,
                });
            }
        }
    }

    // Step 1: Atomic versioned-file write
    fs_atomic::write_atomic(&full_versioned, params.content)?;

    // Step 2: Conditional compare append
    let urn = params.urn.unwrap_or_else(|| {
        format!(
            "{}deliverable:{}:{}",
            brand::URN_NAMESPACE,
            params.project_slug,
            params.pointer_rel.to_string_lossy()
        )
    });
    let event = UncommittedEvent::deliverable_version_recorded(
        urn,
        params.versioned_rel.to_string_lossy().to_string(),
        content_hash.clone(),
        params.causation_id,
        params.correlation_id,
    )?;

    let compare = Compare {
        stream_id: stream_id.clone(),
        expected_version: params.base_version,
    };

    match log.append_if(vec![compare], &stream_id, vec![event.clone()]) {
        Ok(committed) => {
            // Step 3: Atomic pointer swap
            fs_atomic::replace_symlink_atomic(&full_versioned, &full_pointer)?;
            Ok(DeliverableOutcome::Recorded {
                version: committed[0].version,
                versioned_path: full_versioned,
                pointer_path: full_pointer,
                content_hash,
            })
        }
        Err(CatalogError::PreconditionFailed(fail)) => match params.policy {
            ConflictPolicy::KeepBoth => Ok(DeliverableOutcome::Conflict {
                expected_version: params.base_version,
                actual_version: fail.actual,
                kept_as: Some(full_versioned),
            }),
            ConflictPolicy::Reject => {
                let _ = std::fs::remove_file(&full_versioned);
                Ok(DeliverableOutcome::Conflict {
                    expected_version: params.base_version,
                    actual_version: fail.actual,
                    kept_as: None,
                })
            }
            ConflictPolicy::Supersede => {
                let committed = log.append(&stream_id, Precondition::Unconditional, vec![event])?;
                fs_atomic::replace_symlink_atomic(&full_versioned, &full_pointer)?;
                Ok(DeliverableOutcome::Recorded {
                    version: committed[0].version,
                    versioned_path: full_versioned,
                    pointer_path: full_pointer,
                    content_hash,
                })
            }
        },
        Err(err) => Err(err),
    }
}

/// Asynchronous wrapper around `record_deliverable`.
#[allow(clippy::too_many_arguments)]
pub async fn record_deliverable_async(
    cwd: PathBuf,
    project_slug: String,
    pointer_rel: PathBuf,
    versioned_rel: PathBuf,
    content: Vec<u8>,
    base_version: Option<i64>,
    policy: ConflictPolicy,
    log: CatalogEventLog,
    urn: Option<String>,
    causation_id: Option<String>,
    correlation_id: Option<String>,
) -> Result<DeliverableOutcome, CatalogError> {
    tokio::task::spawn_blocking(move || {
        let params = DeliverableParams {
            cwd: &cwd,
            project_slug: &project_slug,
            pointer_rel: &pointer_rel,
            versioned_rel: &versioned_rel,
            content: &content,
            base_version,
            policy,
            urn,
            causation_id,
            correlation_id,
        };
        record_deliverable(params, &log)
    })
    .await
    .map_err(|e| CatalogError::Storage(format!("Join error: {}", e)))?
}

/// Report produced by pointer reconciliation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReconcileReport {
    pub pointers_checked: usize,
    pub pointers_repaired: usize,
    pub orphans_removed: usize,
}

/// Reconciles pointers from the event log and garbage-collects uncommitted orphan files.
/// Safe and idempotent to run on every daemon startup.
pub fn reconcile_pointers(
    cwd: &Path,
    project_slug: &str,
    log: &CatalogEventLog,
) -> Result<ReconcileReport, CatalogError> {
    let mut report = ReconcileReport::default();
    let prefix = format!("deliverable/{}/", project_slug);

    let all_records = log.read_all(None, None)?;
    let mut stream_records: HashMap<String, Vec<DeliverableVersionRecordedPayload>> =
        HashMap::new();
    let mut valid_versioned_files: HashSet<PathBuf> = HashSet::new();
    let mut artifact_parents: HashSet<PathBuf> = HashSet::new();

    for r in all_records {
        if r.stream_id.starts_with(&prefix) && r.event_type == "DeliverableVersionRecorded" {
            if let Ok(payload) =
                serde_json::from_str::<DeliverableVersionRecordedPayload>(&r.payload)
            {
                let vpath = PathBuf::from(&payload.versioned_path);
                valid_versioned_files.insert(vpath.clone());
                if let Some(p) = cwd.join(&vpath).parent() {
                    artifact_parents.insert(p.to_path_buf());
                }
                stream_records.entry(r.stream_id).or_default().push(payload);
            }
        }
    }

    // Also include versioned files recorded in catalog.jsonl snapshot (#510)
    for jsonl_candidate in &[cwd.join("catalog.jsonl"), cwd.join(".kervan/catalog.jsonl")] {
        if jsonl_candidate.exists() {
            if let Ok(snapshot_entries) =
                crate::engine::catalog::events::import_catalog_snapshot(jsonl_candidate)
            {
                for entry in snapshot_entries {
                    if let Some(versions) =
                        entry.metadata.get("versions").and_then(|v| v.as_array())
                    {
                        for v in versions {
                            if let Some(vpath_str) =
                                v.get("versioned_path").and_then(|s| s.as_str())
                            {
                                let vpath = PathBuf::from(vpath_str);
                                // A tampered snapshot must not steer GC outside
                                // the project tree via an absolute or `..` path.
                                if fs_atomic::validate_in_tree_rel(&vpath).is_err() {
                                    continue;
                                }
                                valid_versioned_files.insert(vpath.clone());
                                if let Some(p) = cwd.join(&vpath).parent() {
                                    artifact_parents.insert(p.to_path_buf());
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    let mut valid_pointer_files: HashSet<PathBuf> = HashSet::new();
    for stream_id in stream_records.keys() {
        let pointer_rel_str = stream_id.strip_prefix(&prefix).unwrap_or("");
        if !pointer_rel_str.is_empty() {
            valid_pointer_files.insert(PathBuf::from(pointer_rel_str));
        }
    }

    // 1. Repair pointers
    for (stream_id, records) in &stream_records {
        report.pointers_checked += 1;
        let pointer_rel_str = stream_id.strip_prefix(&prefix).unwrap_or("");
        if pointer_rel_str.is_empty() {
            continue;
        }

        let full_pointer = cwd.join(pointer_rel_str);
        if let Some(latest) = records.last() {
            let full_target = cwd.join(&latest.versioned_path);
            if full_target.exists() {
                // Verify whether pointer exists and resolves to full_target
                let needs_repair = match std::fs::canonicalize(&full_pointer) {
                    Ok(resolved) => match std::fs::canonicalize(&full_target) {
                        Ok(target_resolved) => resolved != target_resolved,
                        Err(_) => true,
                    },
                    Err(_) => true,
                };

                if needs_repair {
                    fs_atomic::replace_symlink_atomic(&full_target, &full_pointer)?;
                    report.pointers_repaired += 1;
                }
            }
        }
    }

    /// Check if a filename matches the strict versioned-deliverable naming
    /// form: `..._YYYYMMDDTHHMMSSZ...` (optionally followed by `_v<digits>`).
    /// All slicing is done on byte slices obtained through `get`/`as_bytes` so
    /// a multibyte filename can never panic on a non-char boundary. A bare
    /// `_v<digit>` suffix is deliberately NOT enough: files like `notes_v2.md`
    /// are user data, not deliverables.
    fn is_versioned_deliverable_name(name: &str) -> bool {
        let Some(t_idx) = name.find('T') else {
            return false;
        };
        let bytes = name.as_bytes();

        // `T` must be immediately preceded by an `_` and 8 ASCII date digits.
        if t_idx < 9 || bytes.get(t_idx - 9) != Some(&b'_') {
            return false;
        }
        let Some(date_part) = name.get(t_idx - 8..t_idx) else {
            return false;
        };
        if !date_part.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }

        // `T` must be immediately followed by 6 ASCII time digits and `Z`.
        let Some(time_part) = name.get(t_idx + 1..t_idx + 8) else {
            return false;
        };
        let tb = time_part.as_bytes();
        tb.len() == 7 && tb[..6].iter().all(|b| b.is_ascii_digit()) && tb[6] == b'Z'
    }

    // 2. GC orphan files: scan directories containing artifacts and remove files not in valid_versioned_files
    for dir in artifact_parents {
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                let file_name = entry.file_name();
                let name_str = file_name.to_string_lossy();
                let is_temp_symlink = name_str.starts_with(".tmp_symlink_");
                let is_symlink = entry.file_type().map(|ft| ft.is_symlink()).unwrap_or(false);

                if is_temp_symlink {
                    if std::fs::remove_file(&path).is_ok() {
                        crate::log_lifecycle!(
                            info,
                            "[catalog] GC removed temporary symlink: {}",
                            path.display()
                        );
                        report.orphans_removed += 1;
                    }
                } else if path.is_file() {
                    let rel_path = path.strip_prefix(cwd).unwrap_or(&path).to_path_buf();
                    // #510: Only GC files matching versioned deliverable naming pattern.
                    // Never delete foreign or user-owned files in artifact directories.
                    if is_versioned_deliverable_name(&name_str)
                        // Conflict sidecars preserve content that lost a
                        // version conflict. They share the versioned stem but
                        // are not catalog entries, so the orphan rule would
                        // delete the only copy (issue #565).
                        && !name_str.ends_with(".sidecar")
                        && !valid_versioned_files.contains(&rel_path)
                        && !valid_pointer_files.contains(&rel_path)
                        && !is_symlink
                        && std::fs::remove_file(&path).is_ok()
                    {
                        crate::log_lifecycle!(
                            info,
                            "[catalog] GC removed orphan deliverable: {}",
                            path.display()
                        );
                        report.orphans_removed += 1;
                    }
                }
            }
        }
    }

    Ok(report)
}

/// Asynchronous wrapper around `reconcile_pointers`.
pub async fn reconcile_pointers_async(
    cwd: PathBuf,
    project_slug: String,
    log: CatalogEventLog,
) -> Result<ReconcileReport, CatalogError> {
    tokio::task::spawn_blocking(move || reconcile_pointers(&cwd, &project_slug, &log))
        .await
        .map_err(|e| CatalogError::Storage(format!("Join error: {}", e)))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn params<'a>(
        cwd: &'a Path,
        pointer_rel: &'a Path,
        versioned_rel: &'a Path,
        content: &'a [u8],
    ) -> DeliverableParams<'a> {
        DeliverableParams {
            cwd,
            project_slug: "proj",
            pointer_rel,
            versioned_rel,
            content,
            base_version: None,
            policy: ConflictPolicy::default(),
            urn: None,
            causation_id: None,
            correlation_id: None,
        }
    }

    #[test]
    fn record_deliverable_rejects_parent_directory_rels() {
        let dir = tempdir().unwrap();
        let log = CatalogEventLog::open(dir.path().join("log.db")).unwrap();

        let result = record_deliverable(
            params(
                dir.path(),
                Path::new("docs/latest.txt"),
                Path::new("../../escape.txt"),
                b"content",
            ),
            &log,
        );

        match result {
            Err(CatalogError::InvalidPath(msg)) => assert!(msg.contains("versioned_rel")),
            other => panic!("expected InvalidPath, got {:?}", other.map(|_| ())),
        }
        assert!(!dir.path().parent().unwrap().join("escape.txt").exists());
    }

    #[test]
    fn record_deliverable_rejects_absolute_pointer_rel() {
        let dir = tempdir().unwrap();
        let log = CatalogEventLog::open(dir.path().join("log.db")).unwrap();

        // cwd.join("/abs") replaces the base entirely, and the stream-id slug
        // cleanup would mask the absoluteness — rejection must happen first.
        let outside = Path::new("/tmp/kervan-deliverable-escape-test");
        let result = record_deliverable(
            params(
                dir.path(),
                outside,
                Path::new("docs/artifact.txt"),
                b"content",
            ),
            &log,
        );

        match result {
            Err(CatalogError::InvalidPath(msg)) => assert!(msg.contains("pointer_rel")),
            other => panic!("expected InvalidPath, got {:?}", other.map(|_| ())),
        }
        assert!(!outside.exists());
    }

    #[test]
    fn reconcile_keeps_conflict_sidecars_but_still_removes_orphans() {
        let dir = tempdir().unwrap();
        let log = CatalogEventLog::open(dir.path().join("log.db")).unwrap();
        record_deliverable(
            params(
                dir.path(),
                Path::new("docs/latest.txt"),
                Path::new("docs/artifacts/report_20260101T120000Z.md"),
                b"v1",
            ),
            &log,
        )
        .unwrap();

        let artifacts = dir.path().join("docs/artifacts");
        let sidecar = artifacts.join("report_20260101T120000Z.md.conflict-deadbeef.sidecar");
        std::fs::write(&sidecar, b"losing content").unwrap();
        let orphan = artifacts.join("orphan_20260102T120000Z.md");
        std::fs::write(&orphan, b"orphan").unwrap();

        let report = reconcile_pointers(dir.path(), "proj", &log).unwrap();

        assert!(sidecar.exists(), "conflict sidecar must survive GC");
        assert!(!orphan.exists(), "genuine orphan must still be removed");
        assert_eq!(report.orphans_removed, 1);
    }

    #[test]
    fn record_deliverable_accepts_in_tree_rels() {
        let dir = tempdir().unwrap();
        let log = CatalogEventLog::open(dir.path().join("log.db")).unwrap();

        let result = record_deliverable(
            params(
                dir.path(),
                Path::new("docs/latest.txt"),
                Path::new("docs/artifacts/a.txt"),
                b"content",
            ),
            &log,
        );

        assert!(matches!(result, Ok(DeliverableOutcome::Recorded { .. })));
        assert!(dir.path().join("docs/latest.txt").exists());
    }

    #[test]
    fn issue_1188_unchanged_fast_path_uses_recorded_version_and_propagates_swap_errors() {
        let dir = tempdir().unwrap();
        let log = CatalogEventLog::open(dir.path().join("log.db")).unwrap();
        let pointer = Path::new("docs/latest.txt");
        let recorded = Path::new("docs/artifacts/v1.txt");
        let first = record_deliverable(params(dir.path(), pointer, recorded, b"v1"), &log).unwrap();
        assert!(matches!(first, DeliverableOutcome::Recorded { .. }));

        // Same bytes, but the caller supplies a versioned path that was never written.
        let fresh = Path::new("docs/artifacts/v2-never-written.txt");
        let second = record_deliverable(params(dir.path(), pointer, fresh, b"v1"), &log).unwrap();
        let (version, versioned_path) = match &second {
            DeliverableOutcome::Unchanged {
                version,
                versioned_path,
                ..
            } => (*version, versioned_path.clone()),
            other => panic!("expected Unchanged, got {:?}", other),
        };
        assert_eq!(version, 1);
        assert_eq!(versioned_path, dir.path().join(recorded));
        assert!(!dir.path().join(fresh).exists());
        assert_eq!(std::fs::read(dir.path().join(pointer)).unwrap(), b"v1");

        // A stale base_version must not be swallowed by the fast path.
        let mut stale = params(dir.path(), pointer, fresh, b"v1");
        stale.base_version = Some(99);
        assert!(matches!(
            record_deliverable(stale, &log),
            Ok(DeliverableOutcome::Conflict { .. })
        ));

        // A failed pointer swap must surface rather than report Unchanged.
        std::fs::remove_file(dir.path().join(pointer)).unwrap();
        std::fs::create_dir(dir.path().join(pointer)).unwrap();
        let err = record_deliverable(params(dir.path(), pointer, recorded, b"v1"), &log)
            .expect_err("pointer swap failure must be propagated");
        assert!(matches!(
            err,
            CatalogError::Io(_) | CatalogError::Storage(_)
        ));
    }
}
