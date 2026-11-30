//! Session-registry retention at its public seam (#805).
//!
//! These pin retention at the public seam rather than through private helpers,
//! because that is where a caller meets it: two rules are load-bearing and both
//! have been wrong once. **Age is evidence of absence, and a live session
//! refutes it** — a caller-supplied keep set must protect a row, its own
//! transcripts, and an orphan transcript alike. And **a row is never dropped
//! while any part of its footprint is still on disk** — session ids are stable,
//! so leftover memory or tool results would be inherited by the next session
//! with that id.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use tempfile::TempDir;

use kervan_core::engine::session_maintenance::{prune_once, PrunePolicy};
use kervan_core::engine::session_persistence::{
    archive_stale_sessions_keeping, load_registry, persist_session_state,
    upsert_registry_entry_with_type, PersistedSession, SessionType, CURRENT_SCHEMA_VERSION,
};
use kervan_core::engine::shared_session::SessionRegistry;

fn sessions_dir(dir: &TempDir) -> std::path::PathBuf {
    let path = dir.path().join("sessions");
    fs::create_dir_all(&path).unwrap();
    path
}

/// An ancient timestamp: `resolve_last_active` parses RFC 3339, and the year
/// 2020 is comfortably older than any retention window a test would set.
const ANCIENT: &str = "2020-01-01T00:00:00Z";

fn write_session(dir: &Path, session_id: &str) {
    persist_session_state(
        dir,
        &PersistedSession {
            schema_version: CURRENT_SCHEMA_VERSION,
            session_id: session_id.to_string(),
            cwd: "/tmp/ws".to_string(),
            model: "test-model".to_string(),
            created_at: ANCIENT.to_string(),
            last_active: ANCIENT.to_string(),
            messages: Vec::new(),
            memory_summary: None,
            session_type: SessionType::User,
            parent_id: None,
        },
    )
    .unwrap();
}

fn set_file_mtime(path: &Path, modified: std::time::SystemTime) {
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_times(fs::FileTimes::new().set_modified(modified))
        .unwrap();
}

fn old_time() -> std::time::SystemTime {
    std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000)
}

fn session_ids(dir: &Path) -> Vec<String> {
    load_registry(dir)
        .sessions
        .iter()
        .map(|entry| entry.session_id.clone())
        .collect()
}

#[test]
fn a_keep_set_protects_the_row_its_transcript_and_an_orphan_transcript() {
    let temp = TempDir::new().unwrap();
    let dir = sessions_dir(&temp);

    // A stale row for a session the caller says is live.
    upsert_registry_entry_with_type(
        &dir,
        "live-1",
        "/tmp",
        ANCIENT,
        ANCIENT,
        SessionType::User,
        None,
    )
    .unwrap();
    fs::write(dir.join("live-1.json"), "{}").unwrap();
    let live_transcript = dir.join("live-1.jsonl");
    fs::write(&live_transcript, "line\n").unwrap();
    set_file_mtime(&live_transcript, old_time());
    // A live session whose index row is already gone: by the file walk's
    // definition its transcript is an "orphan", and it must survive too.
    let live_orphan = dir.join("live-orphan.jsonl");
    fs::write(&live_orphan, "line\n").unwrap();
    set_file_mtime(&live_orphan, old_time());

    // Genuinely dead state, one case per code path.
    write_session(&dir, "dead-1");
    let dead_orphan = dir.join("dead-orphan.jsonl");
    fs::write(&dead_orphan, "line\n").unwrap();
    set_file_mtime(&dead_orphan, old_time());

    let keep: HashSet<String> = ["live-1".to_string(), "live-orphan".to_string()]
        .into_iter()
        .collect();
    let archived = archive_stale_sessions_keeping(&dir, 7, &keep).unwrap();

    assert_eq!(
        archived,
        vec!["dead-1".to_string(), "dead-orphan".to_string()]
    );
    assert!(dir.join("live-1.json").exists());
    assert!(live_transcript.exists());
    assert!(live_orphan.exists());
    assert!(!dead_orphan.exists());
    assert_eq!(session_ids(&dir), vec!["live-1".to_string()]);
}

#[test]
fn a_recreated_id_is_archived_into_the_next_generation() {
    // Session ids are stable (`<cwd-hash>-<client>`), so the same id is
    // archived, re-created by the next client, and archived again. Failing the
    // second pass on `AlreadyExists` would keep that row in the index forever.
    let temp = TempDir::new().unwrap();
    let dir = sessions_dir(&temp);

    write_session(&dir, "again-1");
    assert_eq!(
        archive_stale_sessions_keeping(&dir, 7, &HashSet::new()).unwrap(),
        vec!["again-1".to_string()]
    );
    write_session(&dir, "again-1");
    assert_eq!(
        archive_stale_sessions_keeping(&dir, 7, &HashSet::new()).unwrap(),
        vec!["again-1".to_string()]
    );

    let archive = dir.join("archive");
    assert!(
        archive.join("again-1.json").exists(),
        "first generation kept"
    );
    assert!(
        archive.join("again-1.1.json").exists(),
        "second generation lands beside it"
    );
    assert!(session_ids(&dir).is_empty(), "the row is gone, not retried");
}

#[test]
fn a_footprint_of_only_memory_or_tool_results_is_archived_not_dropped() {
    // `session.info`'s snapshot files are not the whole footprint: a row can be
    // down to `<id>.memory.md` and a tool-results directory. Dropping such a row
    // without moving them would let the next session with the same id inherit
    // the memory of the one the pass just declared dead.
    let temp = TempDir::new().unwrap();
    let dir = sessions_dir(&temp);

    upsert_registry_entry_with_type(
        &dir,
        "memory-only",
        "/tmp",
        "garbage-created",
        "garbage-active",
        SessionType::User,
        None,
    )
    .unwrap();
    let memory = dir.join("memory-only.memory.md");
    fs::write(&memory, "## inherited summary\n").unwrap();
    set_file_mtime(&memory, old_time());
    let tool_results = dir.join("memory-only");
    fs::create_dir_all(&tool_results).unwrap();
    let blob = tool_results.join("result-1.txt");
    fs::write(&blob, "tool output").unwrap();
    set_file_mtime(&blob, old_time());

    let archived = archive_stale_sessions_keeping(&dir, 7, &HashSet::new()).unwrap();

    assert_eq!(archived, vec!["memory-only".to_string()]);
    assert!(!memory.exists(), "memory.md must move with the row");
    assert!(!tool_results.exists(), "tool results must move too");
    let archive = dir.join("archive");
    assert!(archive.join("memory-only.memory.md").exists());
    assert!(archive.join("memory-only").is_dir());
    assert!(session_ids(&dir).is_empty());
}

#[test]
fn a_row_with_no_timestamp_and_no_state_cannot_hide_behind_the_parse_failure() {
    // A malformed timestamp loses its exemption once there is no artifact to
    // date it by: the row describes a session with nothing on disk.
    let temp = TempDir::new().unwrap();
    let dir = sessions_dir(&temp);

    upsert_registry_entry_with_type(
        &dir,
        "phantom",
        "/tmp",
        "garbage-created",
        "garbage-active",
        SessionType::User,
        None,
    )
    .unwrap();

    let archived = archive_stale_sessions_keeping(&dir, 7, &HashSet::new()).unwrap();
    assert_eq!(archived, vec!["phantom".to_string()]);
    assert!(session_ids(&dir).is_empty());
}

#[test]
fn a_malformed_timestamp_with_state_still_falls_back_to_the_file_mtime() {
    // The other half of the same rule (#562): state on disk keeps the row, and
    // its mtime decides.
    let temp = TempDir::new().unwrap();
    let dir = sessions_dir(&temp);

    upsert_registry_entry_with_type(
        &dir,
        "bad-both",
        "/tmp",
        "garbage-created",
        "garbage-active",
        SessionType::User,
        None,
    )
    .unwrap();
    let path = dir.join("bad-both.jsonl");
    fs::write(&path, "line\n").unwrap();
    set_file_mtime(&path, old_time());

    let archived = archive_stale_sessions_keeping(&dir, 7, &HashSet::new()).unwrap();
    assert_eq!(archived, vec!["bad-both".to_string()]);
}

#[cfg(unix)]
#[test]
fn a_dangling_symlink_in_the_archive_does_not_wedge_the_row() {
    // `Path::exists` follows symlinks, so a dangling link looks free while the
    // mover's own symlink refusal rejects it — the "stuck row, warn every pass"
    // symptom. The stem choice must use `symlink_metadata`.
    let temp = TempDir::new().unwrap();
    let dir = sessions_dir(&temp);
    write_session(&dir, "sym-1");
    let archive = dir.join("archive");
    fs::create_dir_all(&archive).unwrap();
    std::os::unix::fs::symlink("nowhere", archive.join("sym-1.json")).unwrap();

    let archived = archive_stale_sessions_keeping(&dir, 7, &HashSet::new()).unwrap();

    assert_eq!(archived, vec!["sym-1".to_string()]);
    assert!(archive.join("sym-1.1.json").exists());
    assert!(session_ids(&dir).is_empty());
}

#[tokio::test]
async fn a_pass_removes_stale_rows_and_records_the_batch() {
    let temp = TempDir::new().unwrap();
    let registry = SessionRegistry::with_persistence_dir(temp.path().join("sessions"));
    write_session(registry.persistence_dir(), "dead-1");
    persist_session_state(
        registry.persistence_dir(),
        &PersistedSession {
            schema_version: CURRENT_SCHEMA_VERSION,
            session_id: "fresh-1".to_string(),
            cwd: "/tmp/ws".to_string(),
            model: "test-model".to_string(),
            created_at: chrono::Utc::now().to_rfc3339(),
            last_active: chrono::Utc::now().to_rfc3339(),
            messages: Vec::new(),
            memory_summary: None,
            session_type: SessionType::User,
            parent_id: None,
        },
    )
    .unwrap();

    let pruned = prune_once(&registry, &PrunePolicy::default()).await;

    assert_eq!(pruned, vec!["dead-1".to_string()]);
    let stats = registry.prune_stats().await;
    assert_eq!(stats.pruned_total, 1);
    assert_eq!(stats.last_batch, 1);
    assert!(stats.last_prune_at.is_some());
    assert_eq!(session_ids(registry.persistence_dir()), vec!["fresh-1"]);
}

#[tokio::test]
async fn a_row_with_no_timestamp_and_no_state_cannot_buy_immortality() {
    let temp = TempDir::new().unwrap();
    let registry = SessionRegistry::with_persistence_dir(temp.path().join("sessions"));
    fs::create_dir_all(registry.persistence_dir()).unwrap();
    upsert_registry_entry_with_type(
        registry.persistence_dir(),
        "phantom",
        "/tmp/ws",
        "garbage-created",
        "garbage-active",
        SessionType::User,
        None,
    )
    .unwrap();

    assert_eq!(
        prune_once(&registry, &PrunePolicy::default()).await,
        vec!["phantom".to_string()]
    );
    assert!(session_ids(registry.persistence_dir()).is_empty());
}

#[tokio::test]
async fn a_pass_over_a_rootless_state_root_does_nothing() {
    // `""` models "no state root": the pass must do nothing at all rather than
    // invent a `./archive` (the #669 guard itself lives in the path helpers).
    let registry = SessionRegistry::with_persistence_dir(std::path::PathBuf::new());
    assert!(prune_once(&registry, &PrunePolicy::default())
        .await
        .is_empty());
    assert_eq!(registry.prune_stats().await.last_batch, 0);
    assert!(!std::path::Path::new("archive").exists());
}
