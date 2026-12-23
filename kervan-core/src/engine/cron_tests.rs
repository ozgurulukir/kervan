//! Tests extracted from `cron.rs` (#1105 file-length ratchet):
//! test lines leave the production cap; production code is unchanged.

use super::*;

#[test]
fn test_parse_interval_minutes() {
    match parse_schedule("every 30m").unwrap() {
        Schedule::Interval(s) => assert_eq!(s, 1800),
        _ => panic!("Expected Interval"),
    }
}

#[test]
fn test_parse_interval_hours() {
    match parse_schedule("every 2h").unwrap() {
        Schedule::Interval(s) => assert_eq!(s, 7200),
        _ => panic!("Expected Interval"),
    }
}

#[test]
fn test_parse_interval_mixed() {
    match parse_schedule("every 1h30m").unwrap() {
        Schedule::Interval(s) => assert_eq!(s, 5400),
        _ => panic!("Expected Interval"),
    }
}

#[test]
fn test_parse_daily() {
    match parse_schedule("daily 09:30").unwrap() {
        Schedule::Daily { hour, minute } => {
            assert_eq!(hour, 9);
            assert_eq!(minute, 30);
        }
        _ => panic!("Expected Daily"),
    }
}

#[test]
fn test_parse_weekly() {
    match parse_schedule("weekly mon 08:00").unwrap() {
        Schedule::Weekly { day, hour, minute } => {
            assert_eq!(day, 0);
            assert_eq!(hour, 8);
            assert_eq!(minute, 0);
        }
        _ => panic!("Expected Weekly"),
    }
}

#[test]
fn test_reject_too_short_interval() {
    assert!(parse_schedule("every 30s").is_err());
}

#[test]
fn test_reject_invalid_format() {
    assert!(parse_schedule("at midnight").is_err());
}

#[test]
fn test_reject_duration_overflow() {
    assert!(parse_schedule("every 18446744073709551615d").is_err());
}

#[test]
fn test_atomic_cron_write_replaces_complete_state() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cron.json");
    atomic_write_json(&path, "[1]").unwrap();
    atomic_write_json(&path, "[2]").unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(), "[2]");
}

#[tokio::test]
async fn test_add_job_persist_failure_keeps_memory_unchanged() {
    // The config path's parent is a regular file, so create_dir_all (and
    // therefore every persist) fails: add_job must propagate the error
    // and leave the in-memory job list untouched.
    let dir = tempfile::tempdir().unwrap();
    let blocker = dir.path().join("not-a-dir");
    std::fs::write(&blocker, b"").unwrap();
    let manager = CronManager::new_with_path(blocker.join("cron.json"));

    let result = manager
        .add_job("j".into(), "p".into(), "every 1h".into(), None)
        .await;
    assert!(result.is_err(), "persist failure must surface");
    assert!(manager.list_jobs().await.is_empty());
}

#[tokio::test]
async fn test_remove_and_toggle_roundtrip_persists() {
    // Memory/disk round-trip guard: mutation + persist keep disk in sync.
    // (The no-lock-across-I/O property itself is enforced by review, not
    // mechanically here.)
    let dir = tempfile::tempdir().unwrap();
    let manager = CronManager::new_with_path(dir.path().join("cron.json"));
    let job = manager
        .add_job("j".into(), "p".into(), "every 1h".into(), None)
        .await
        .unwrap();
    assert!(manager.remove_job(&job.id).await);
    assert!(!manager.remove_job(&job.id).await);
    assert!(manager.list_jobs().await.is_empty());

    let job2 = manager
        .add_job("j2".into(), "p".into(), "every 1h".into(), None)
        .await
        .unwrap();
    assert_eq!(manager.toggle_job(&job2.id).await, Some(false));
    assert_eq!(manager.toggle_job(&job2.id).await, Some(true));
    // Disk reflects the re-enabled state.
    let on_disk = std::fs::read_to_string(dir.path().join("cron.json")).unwrap();
    assert!(on_disk.contains("\"enabled\": true"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_concurrent_adds_persist_every_job() {
    // Regression guard for the persist-serialization fix: concurrent
    // mutators must not drop each other's writes from disk (the old
    // snapshot-outside-lock pattern lost updates under last-writer-wins).
    // multi_thread flavor is required: on the default current-thread
    // runtime each add_job runs atomically between awaits, so the race
    // can never manifest and the guard would pass with the lock stripped.
    let dir = tempfile::tempdir().unwrap();
    let manager = Arc::new(CronManager::new_with_path(dir.path().join("cron.json")));

    let mut handles = Vec::new();
    for i in 0..50 {
        let manager = Arc::clone(&manager);
        handles.push(tokio::spawn(async move {
            manager
                .add_job(format!("job-{i}"), "p".into(), "every 1h".into(), None)
                .await
                .unwrap();
        }));
    }
    for handle in handles {
        handle.await.unwrap();
    }

    let memory = manager.list_jobs().await;
    assert_eq!(memory.len(), 50, "every concurrent add must land in memory");
    let on_disk = std::fs::read_to_string(dir.path().join("cron.json")).unwrap();
    let persisted: Vec<CronJob> = serde_json::from_str(&on_disk).unwrap();
    assert_eq!(
        persisted.len(),
        50,
        "every concurrent add must survive on disk"
    );
    let mut memory_ids: Vec<_> = memory.iter().map(|j| j.id.clone()).collect();
    let mut disk_ids: Vec<_> = persisted.iter().map(|j| j.id.clone()).collect();
    memory_ids.sort();
    disk_ids.sort();
    assert_eq!(memory_ids, disk_ids, "memory and disk must match exactly");
}

#[test]
fn interval_due_respects_seeded_last_run() {
    let now = Instant::now();
    let interval = Duration::from_secs(60);
    assert!(
        !interval_is_due(None, now, interval),
        "an unseen job waits one full interval after start"
    );
    assert!(!interval_is_due(
        Some(now - Duration::from_secs(10)),
        now,
        interval
    ));
    assert!(interval_is_due(
        Some(now - Duration::from_secs(61)),
        now,
        interval
    ));
}

#[test]
fn elapsed_since_last_run_parses_persisted_timestamp() {
    let now = chrono::DateTime::parse_from_rfc3339("2026-01-01T00:02:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    assert_eq!(
        elapsed_since_last_run(Some("2026-01-01T00:01:00Z"), now),
        Some(60)
    );
    assert_eq!(elapsed_since_last_run(None, now), None);
    assert_eq!(elapsed_since_last_run(Some("not-a-timestamp"), now), None);
    assert_eq!(
        elapsed_since_last_run(Some("2026-01-01T00:03:00Z"), now),
        Some(0),
        "future timestamps clamp to zero"
    );
}

#[tokio::test]
async fn health_counts_reports_jobs_enabled_in_flight_and_last_fire_age() {
    let dir = tempfile::tempdir().unwrap();
    let manager = CronManager::new_with_path(dir.path().join("cron.json"));
    let (jobs, enabled, in_flight, last_fire_age) = manager.health_counts().await;
    assert_eq!((jobs, enabled, in_flight), (0, 0, 0));
    assert_eq!(last_fire_age, None, "no enabled job has fired yet");

    // Seed persisted state directly: one enabled job fired 90s ago,
    // one disabled job fired more recently (must not win the age).
    {
        let recent = (chrono::Utc::now() - chrono::Duration::seconds(90)).to_rfc3339();
        let fresher = (chrono::Utc::now() - chrono::Duration::seconds(5)).to_rfc3339();
        let mut jobs = manager.jobs.lock().await;
        jobs.push(CronJob {
            id: "enabled-1".to_string(),
            name: "enabled".to_string(),
            prompt: "p".to_string(),
            schedule: "every 1h".to_string(),
            cwd: Some("/tmp".to_string()),
            enabled: true,
            created_at: recent.clone(),
            last_run: Some(recent),
            last_result: None,
        });
        jobs.push(CronJob {
            id: "disabled-1".to_string(),
            name: "disabled".to_string(),
            prompt: "p".to_string(),
            schedule: "every 1h".to_string(),
            cwd: Some("/tmp".to_string()),
            enabled: false,
            created_at: fresher.clone(),
            last_run: Some(fresher),
            last_result: None,
        });
    }
    manager
        .in_flight
        .lock()
        .await
        .insert("enabled-1".to_string());

    let (jobs, enabled, in_flight, last_fire_age) = manager.health_counts().await;
    assert_eq!((jobs, enabled, in_flight), (2, 1, 1));
    let age = last_fire_age.expect("enabled job fired");
    assert!(
        (85..=95).contains(&age),
        "age {age} should track the 90s fire"
    );
}

#[test]
fn claim_run_slot_prevents_overlapping_runs() {
    let mut slots = HashSet::new();
    assert!(claim_run_slot(&mut slots, "job-1"));
    assert!(!claim_run_slot(&mut slots, "job-1"), "overlap blocked");
    assert!(claim_run_slot(&mut slots, "job-2"), "other jobs unaffected");
    slots.remove("job-1");
    assert!(
        claim_run_slot(&mut slots, "job-1"),
        "slot released after the run ends"
    );
}

/// #1305: a persisted enabled job with an unparseable schedule (`every 10`
/// has no unit) is reported once at load; valid and disabled jobs are not.
/// The detection runs on the loaded state in `CronManager::new_with_path`,
/// so reloading the tempdir file exercises the boot path.
#[tokio::test]
async fn unparseable_persisted_schedule_is_reported_once_at_load() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cron.json");
    let bad = CronJob {
        id: "bad-1".to_string(),
        name: "broken".to_string(),
        prompt: "p".to_string(),
        schedule: "every 10".to_string(),
        cwd: Some("/tmp".to_string()),
        enabled: true,
        created_at: chrono::Utc::now().to_rfc3339(),
        last_run: None,
        last_result: None,
    };
    let good = CronJob {
        id: "good-1".to_string(),
        name: "fine".to_string(),
        prompt: "p".to_string(),
        schedule: "every 1h".to_string(),
        cwd: Some("/tmp".to_string()),
        enabled: true,
        created_at: chrono::Utc::now().to_rfc3339(),
        last_run: None,
        last_result: None,
    };
    let disabled_bad = CronJob {
        id: "off-1".to_string(),
        name: "off".to_string(),
        prompt: "p".to_string(),
        schedule: "every 10".to_string(),
        cwd: Some("/tmp".to_string()),
        enabled: false,
        created_at: chrono::Utc::now().to_rfc3339(),
        last_run: None,
        last_result: None,
    };
    std::fs::write(
        &path,
        serde_json::to_string(&[bad, good, disabled_bad]).unwrap(),
    )
    .unwrap();

    // Reloading from disk is the load path: `new_with_path` warns once per
    // unparseable enabled schedule (count-pinned by
    // `bad_schedule_warns_exactly_once_across_load_and_scheduler_start`).
    let manager = CronManager::new_with_path(path);
    let jobs = manager.jobs.lock().await.clone();
    assert_eq!(jobs.len(), 3);
    let reported: Vec<&str> = unparseable_schedules(&jobs)
        .iter()
        .map(|j| j.id.as_str())
        .collect();
    assert_eq!(
        reported,
        ["bad-1"],
        "only the enabled broken job is reported"
    );
}

/// #1305 acceptance: exactly one WARN per bad persisted job across the
/// full load+boot sequence (`new_with_path` load, then `start_scheduler`).
/// Runs on `current_thread` so the thread-local subscriber guard captures
/// warnings emitted across `.await` points without `block_in_place` or a
/// fixed sleep (#1323). Disabled jobs keep the documented skip (no warn).
#[tokio::test(flavor = "current_thread")]
async fn bad_schedule_warns_exactly_once_across_load_and_scheduler_start() {
    use std::io::{self, Write};
    use tracing_subscriber::fmt::MakeWriter;
    use tracing_subscriber::layer::SubscriberExt;

    #[derive(Clone, Default)]
    struct SharedBuf(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
    struct BufWriter(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
    impl Write for BufWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    impl<'a> MakeWriter<'a> for SharedBuf {
        type Writer = BufWriter;
        fn make_writer(&'a self) -> Self::Writer {
            BufWriter(std::sync::Arc::clone(&self.0))
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cron.json");
    let job = |id: &str, name: &str, schedule: &str, enabled: bool| CronJob {
        id: id.to_string(),
        name: name.to_string(),
        prompt: "p".to_string(),
        schedule: schedule.to_string(),
        cwd: Some("/tmp".to_string()),
        enabled,
        created_at: chrono::Utc::now().to_rfc3339(),
        last_run: None,
        last_result: None,
    };
    std::fs::write(
        &path,
        serde_json::to_string(&[
            job("bad-1", "broken", "every 10", true),
            job("good-1", "fine", "every 1h", true),
            job("off-1", "off", "every 10", false),
        ])
        .unwrap(),
    )
    .unwrap();

    let buf = SharedBuf::default();
    let subscriber = tracing_subscriber::registry()
        .with(tracing_subscriber::EnvFilter::new("warn"))
        .with(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(buf.clone()),
        );
    {
        let _guard = tracing::subscriber::set_default(subscriber);
        let manager = Arc::new(CronManager::new_with_path(path));
        let run_fn: Arc<
            dyn Fn(String, Option<String>) -> tokio::task::JoinHandle<String> + Send + Sync,
        > = Arc::new(|_, _| tokio::spawn(async move { String::new() }));
        let scheduler = tokio::spawn(manager.start_scheduler(run_fn));
        // On `current_thread`, yielding drives `start_scheduler` through its
        // startup path. Poll until the WARN is actually captured with a
        // timeout bound, so a scheduler that stops early cannot pass by
        // accident (no sleep, no global subscriber: #1323).
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let captured = buf.0.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if String::from_utf8_lossy(&captured).contains("has unparseable schedule 'every 10'") {
                break;
            }
            if std::time::Instant::now() >= deadline {
                break;
            }
            tokio::task::yield_now().await;
        }
        scheduler.abort();
        let _ = scheduler.await;
    }
    let text = String::from_utf8_lossy(&buf.0.lock().unwrap_or_else(|e| e.into_inner()).clone())
        .into_owned();
    assert_eq!(
        text.matches("has unparseable schedule 'every 10'").count(),
        1,
        "exactly one warn for the bad enabled job; got:\n{text}"
    );
    assert!(
        text.contains("bad-1") && text.contains("every 10"),
        "warn names the job and raw schedule: {text}"
    );
    assert!(
        !text.contains("off-1") && !text.contains("good-1"),
        "disabled/valid jobs never warn: {text}"
    );
}
