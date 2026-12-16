use super::*;
use crate::engine::session_persistence::{
    load_session_state, persist_session_state, PersistedSession, SessionType,
    CURRENT_SCHEMA_VERSION,
};
use crate::engine::session_prune_policy::MAINTENANCE_SUBMITTER;
use crate::engine::session_transcript_reservation::TranscriptMaintenanceGuard;
use std::path::Path;
use std::time::Duration;

use crate::config::KervanConfig;
use crate::engine::session_persistence::{DEFAULT_ARCHIVE_AGE_DAYS, DEFAULT_ARCHIVE_MAX_DAYS};

fn days_ago(days: i64) -> String {
    (Utc::now() - chrono::Duration::days(days)).to_rfc3339()
}

fn write_session(sessions_dir: &Path, session_id: &str, days_old: i64) {
    persist_session_state(
        sessions_dir,
        &PersistedSession {
            schema_version: CURRENT_SCHEMA_VERSION,
            session_id: session_id.to_string(),
            cwd: "/tmp/ws".to_string(),
            model: "test-model".to_string(),
            created_at: days_ago(days_old),
            last_active: days_ago(days_old),
            messages: Vec::new(),
            memory_summary: None,
            session_type: SessionType::User,
            parent_id: None,
        },
    )
    .unwrap();
}

fn registry_in(dir: &Path) -> SessionRegistry {
    SessionRegistry::with_persistence_dir(dir.join("sessions"))
}

#[test]
fn policy_defaults_are_documented_values() {
    let policy = PrunePolicy::default();
    assert_eq!(policy.after_days, DEFAULT_ARCHIVE_AGE_DAYS);
    assert_eq!(policy.interval.as_secs(), 6 * 3600);
    assert_eq!(policy.archive_max_days, DEFAULT_ARCHIVE_MAX_DAYS);
    assert_eq!(
        policy.transcript_max_bytes,
        crate::engine::session_transcript_maintenance::DEFAULT_TRANSCRIPT_MAX_BYTES
    );
}

#[test]
fn policy_reads_the_config_knobs() {
    let config = KervanConfig {
        session_retention_days: 30,
        session_prune_interval_hours: 2,
        session_archive_max_days: 14,
        session_transcript_max_bytes: 8 * 1024 * 1024,
        ..KervanConfig::default()
    };
    let policy = PrunePolicy::from_config(&config);
    assert_eq!(policy.after_days, 30);
    assert_eq!(policy.interval.as_secs(), 2 * 3600);
    assert_eq!(policy.archive_max_days, 14);
    assert_eq!(policy.transcript_max_bytes, 8 * 1024 * 1024);
}

#[test]
fn zero_config_values_degrade_instead_of_pruning_everything() {
    let policy = PrunePolicy::new(0, 0, 0);
    assert_eq!(policy.after_days, DEFAULT_ARCHIVE_AGE_DAYS);
    assert_eq!(policy.interval, PrunePolicy::default().interval);
    assert_eq!(policy.archive_max_days, DEFAULT_ARCHIVE_MAX_DAYS);
    assert_eq!(
        policy.transcript_max_bytes,
        crate::engine::session_transcript_maintenance::DEFAULT_TRANSCRIPT_MAX_BYTES
    );
}

#[test]
fn an_absurd_window_is_clamped_instead_of_going_negative() {
    // `u64::MAX as i64` is -1: unclamped, every row would look stale and one
    // pass would archive every session on disk — or empty the archive.
    let policy = PrunePolicy::new(u64::MAX, 1, u64::MAX);
    assert_eq!(policy.after_days, MAX_RETENTION_DAYS);
    assert_eq!(policy.archive_max_days, MAX_RETENTION_DAYS);
    assert_eq!(
        i64::try_from(policy.after_days).expect("clamped window fits i64"),
        3_650
    );
}

#[test]
fn transcript_limit_zero_degrades_and_bounds_are_clamped() {
    use crate::engine::session_transcript_maintenance::{
        normalize_transcript_max_bytes, DEFAULT_TRANSCRIPT_MAX_BYTES, MAX_TRANSCRIPT_MAX_BYTES,
        MIN_TRANSCRIPT_MAX_BYTES,
    };
    assert_eq!(
        PrunePolicy::with_transcript_limit(7, 6, 30, 0).transcript_max_bytes,
        DEFAULT_TRANSCRIPT_MAX_BYTES
    );
    assert_eq!(
        PrunePolicy::with_transcript_limit(7, 6, 30, 1).transcript_max_bytes,
        MIN_TRANSCRIPT_MAX_BYTES
    );
    assert_eq!(
        PrunePolicy::with_transcript_limit(7, 6, 30, u64::MAX).transcript_max_bytes,
        MAX_TRANSCRIPT_MAX_BYTES
    );
    assert_eq!(
        normalize_transcript_max_bytes(0),
        DEFAULT_TRANSCRIPT_MAX_BYTES
    );
    assert_eq!(
        normalize_transcript_max_bytes(MIN_TRANSCRIPT_MAX_BYTES - 1),
        MIN_TRANSCRIPT_MAX_BYTES
    );
    assert_eq!(
        normalize_transcript_max_bytes(MAX_TRANSCRIPT_MAX_BYTES + 1),
        MAX_TRANSCRIPT_MAX_BYTES
    );
}

#[tokio::test]
async fn a_restore_in_flight_blocks_the_pass() {
    // The live-set snapshot is only sound if no session can be created or
    // restored between the snapshot and the walk; `lifecycle_guard` is what
    // closes that window, and this test fails if a pass stops taking it.
    let dir = crate::test_support::CanonTestDir::new();
    let registry = std::sync::Arc::new(registry_in(dir.path()));
    write_session(registry.persistence_dir(), "dead-1", 8);

    let guard = registry.lifecycle_guard().await;
    let for_task = std::sync::Arc::clone(&registry);
    let handle = tokio::spawn(async move { prune_once(&for_task, &PrunePolicy::default()).await });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(
        !handle.is_finished(),
        "a pass must wait for the in-flight restore to finish"
    );
    drop(guard);
    assert_eq!(handle.await.unwrap(), vec!["dead-1".to_string()]);
}

fn set_mtime(path: &Path, modified: std::time::SystemTime) {
    let file = std::fs::File::options().write(true).open(path).unwrap();
    file.set_times(std::fs::FileTimes::new().set_modified(modified))
        .unwrap();
}

#[test]
fn archive_prune_deletes_only_expired_generations() {
    let dir = crate::test_support::CanonTestDir::new();
    let sessions_dir = dir.path().join("sessions");
    let archive = session_persistence::archive_dir(&sessions_dir);
    std::fs::create_dir_all(&archive).unwrap();
    let old = archive.join("old-1.json");
    let old_transcript = archive.join("old-1.jsonl");
    let new = archive.join("new-1.json");
    std::fs::write(&old, "{}").unwrap();
    std::fs::write(&old_transcript, "line\n").unwrap();
    std::fs::write(&new, "{}").unwrap();
    let ancient = std::time::SystemTime::now() - Duration::from_secs(60 * 86_400);
    set_mtime(&old, ancient);
    set_mtime(&old_transcript, ancient);

    let deleted = prune_archive(&sessions_dir, 30).unwrap();
    assert_eq!(deleted, 2, "both artifacts of the expired generation go");
    assert!(!old.exists());
    assert!(!old_transcript.exists());
    assert!(new.exists(), "a fresh archived generation survives");
    assert_eq!(prune_archive(&sessions_dir, 30).unwrap(), 0, "idempotent");

    // A live row with an old timestamp is never touched: it lives beside
    // `archive/`, not inside it.
    write_session(&sessions_dir, "live-old", 90);
    prune_archive(&sessions_dir, 30).unwrap();
    assert!(load_session_state(&sessions_dir, "live-old").is_some());
}

#[tokio::test]
async fn an_archived_generation_gets_a_fresh_grace_window() {
    // The archiver preserves the source mtime, so judging archive age by that
    // mtime deleted an old session in the same pass that archived it when the
    // archive window was shorter than the retention window (#861).
    let dir = crate::test_support::CanonTestDir::new();
    let registry = registry_in(dir.path());
    let sessions_dir = registry.persistence_dir().clone();
    write_session(&sessions_dir, "old-grace", 90);
    let source = sessions_dir.join("old-grace.json");
    set_mtime(
        &source,
        std::time::SystemTime::now() - Duration::from_secs(90 * 86_400),
    );

    let pruned = prune_once(&registry, &PrunePolicy::new(7, 1, 1)).await;
    assert_eq!(pruned, vec!["old-grace".to_string()]);
    assert!(!source.exists(), "the row left the live sessions directory");
    assert_eq!(
        session_persistence::archived_session_count(&sessions_dir),
        1,
        "a just-archived generation must get the archive window from now"
    );
}

#[test]
fn archive_prune_refuses_an_empty_state_root() {
    // `sessions_dir == ""` would make `archive_dir` a cwd-relative `./archive`;
    // the guard must return before reading or deleting anything (#669).
    assert_eq!(prune_archive(Path::new(""), 30).unwrap(), 0);
}

#[test]
fn baseline_and_memory_artifacts_group_with_their_generation() {
    let dir = crate::test_support::CanonTestDir::new();
    let sessions_dir = dir.path().join("sessions");
    let archive = session_persistence::archive_dir(&sessions_dir);
    std::fs::create_dir_all(&archive).unwrap();
    let snapshot = archive.join("g-1.json");
    let baseline = archive.join("g-1.baseline.json");
    let memory = archive.join("g-1.memory.md");
    let ancient = std::time::SystemTime::now() - Duration::from_secs(60 * 86_400);
    for path in [&snapshot, &baseline, &memory] {
        std::fs::write(path, "x").unwrap();
        set_mtime(path, ancient);
    }

    // Longest-suffix matching must fold all three into one generation, not
    // count `g-1.baseline` as a separate archived session.
    assert_eq!(
        session_persistence::archived_session_count(&sessions_dir),
        1
    );
    assert_eq!(prune_archive(&sessions_dir, 30).unwrap(), 3);
    assert!(!snapshot.exists() && !baseline.exists() && !memory.exists());
}

#[tokio::test]
async fn a_reserved_rewrite_blocks_restore_until_the_guard_drops() {
    let dir = crate::test_support::CanonTestDir::new();
    let registry = std::sync::Arc::new(registry_in(dir.path()));
    let sessions_dir = registry.persistence_dir().clone();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let now = Utc::now().to_rfc3339();
    persist_session_state(
        &sessions_dir,
        &PersistedSession {
            schema_version: CURRENT_SCHEMA_VERSION,
            session_id: "reserved-restore".to_string(),
            cwd: ws.to_string_lossy().to_string(),
            model: "test-model".to_string(),
            created_at: now.clone(),
            last_active: now,
            messages: Vec::new(),
            memory_summary: None,
            session_type: SessionType::User,
            parent_id: None,
        },
    )
    .unwrap();
    let guard = TranscriptMaintenanceGuard::new(
        &registry,
        Vec::new(),
        vec!["reserved-restore".to_string()],
    );
    let task_registry = std::sync::Arc::clone(&registry);
    let mut handle = tokio::spawn(async move {
        task_registry
            .get_or_create_with_restore(
                "reserved-restore",
                || crate::engine::shared_session::tests::make_engine(ws, "reserved-restore"),
                None,
            )
            .await
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        !handle.is_finished(),
        "restore must wait while the transcript rewrite is reserved"
    );
    drop(guard);
    let (session, is_new, _, _) = tokio::time::timeout(Duration::from_secs(2), &mut handle)
        .await
        .expect("restore resumes after the guard drops")
        .unwrap();
    assert!(is_new);
    assert!(registry.contains("reserved-restore").await);
    assert_eq!(session.engine_read().await.get_cwd(), dir.path().join("ws"));
}

#[tokio::test]
async fn maintenance_guard_releases_submitter_and_reservation_on_cancel_or_panic() {
    let dir = crate::test_support::CanonTestDir::new();
    let registry = std::sync::Arc::new(registry_in(dir.path()));
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let (session, _) = registry
        .get_or_create("guard-cancel", || {
            crate::engine::shared_session::tests::make_engine(ws, "guard-cancel")
        })
        .await;
    let task_registry = std::sync::Arc::clone(&registry);
    let task_session = std::sync::Arc::clone(&session);
    let handle = tokio::spawn(async move {
        assert!(
            task_session
                .try_acquire_submitter(MAINTENANCE_SUBMITTER)
                .await
        );
        let _guard = TranscriptMaintenanceGuard::new(
            &task_registry,
            vec![task_session],
            vec!["guard-cancel".to_string()],
        );
        std::future::pending::<()>().await;
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        while !registry
            .transcript_reservations()
            .is_reserved("guard-cancel")
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("task takes the reservation");
    assert!(!session.try_acquire_submitter(7).await);
    handle.abort();
    let _ = handle.await;
    assert!(!registry
        .transcript_reservations()
        .is_reserved("guard-cancel"));
    assert!(
        session.try_acquire_submitter(7).await,
        "sentinel released after cancellation"
    );
    session.release_submitter(7).await;

    let task_registry = std::sync::Arc::clone(&registry);
    let task_session = std::sync::Arc::clone(&session);
    let panicking = tokio::spawn(async move {
        assert!(
            task_session
                .try_acquire_submitter(MAINTENANCE_SUBMITTER)
                .await
        );
        let _guard = TranscriptMaintenanceGuard::new(
            &task_registry,
            vec![task_session],
            vec!["guard-cancel".to_string()],
        );
        panic!("simulated rewrite panic");
    });
    assert!(panicking.await.is_err());
    assert!(!registry
        .transcript_reservations()
        .is_reserved("guard-cancel"));
    assert!(
        session.try_acquire_submitter(8).await,
        "sentinel released after panic"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn another_daemon_owns_the_root_blocks_the_whole_pass() {
    let dir = crate::test_support::CanonTestDir::new();
    let registry = std::sync::Arc::new(registry_in(dir.path()));
    write_session(registry.persistence_dir(), "other-daemon-live", 90);
    let parent = unsafe { libc::getppid() } as u32;
    std::fs::write(
        dir.path().join(session_dirs::DAEMON_LOCK_FILE),
        format!("{parent}\n"),
    )
    .unwrap();

    let pruned = prune_once(&registry, &PrunePolicy::default()).await;
    assert!(
        pruned.is_empty(),
        "a second daemon must not archive anything"
    );
    assert!(
        load_session_state(registry.persistence_dir(), "other-daemon-live").is_some(),
        "the other daemon's stale-looking live row must survive"
    );
}
