use std::path::PathBuf;
use std::sync::Arc;
use tempfile::tempdir;

use kervan_core::engine::catalog::entry::{IndexCategory, IndexEntry, Provenance};
use kervan_core::engine::catalog::events::{
    CatalogEventLog, Compare, Precondition, UncommittedEvent,
};

fn make_test_entry(urn: &str, name: &str) -> IndexEntry {
    IndexEntry {
        urn: urn.to_string(),
        category: IndexCategory::Artifact,
        name: name.to_string(),
        relative_path: PathBuf::from(format!("artifacts/{}.txt", name)),
        content_hash: format!("hash_{}", name),
        size_bytes: 128,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        provenance: Provenance::default(),
        metadata: serde_json::json!({}),
    }
}

#[test]
fn test_precondition_matrix() {
    let log = CatalogEventLog::new_in_memory().unwrap();
    let stream = "entry/urn:kervan:artifact:proj:1";

    let ev1 = UncommittedEvent::entry_recorded(
        make_test_entry("urn:kervan:artifact:proj:1", "item1"),
        vec![],
        None,
        None,
    )
    .unwrap();

    // 1. Present on non-existent stream must fail
    let err = log
        .append(stream, Precondition::Present, vec![ev1.clone()])
        .unwrap_err();
    assert!(err.to_string().contains("Precondition failed"));

    // 2. AtVersion(1) on non-existent stream must fail
    let err = log
        .append(stream, Precondition::AtVersion(1), vec![ev1.clone()])
        .unwrap_err();
    assert!(err.to_string().contains("Precondition failed"));

    // 3. Absent on non-existent stream must succeed
    let committed = log
        .append(stream, Precondition::Absent, vec![ev1.clone()])
        .unwrap();
    assert_eq!(committed.len(), 1);
    assert_eq!(committed[0].version, 1);

    // 4. Absent on existing stream must fail
    let ev2 = UncommittedEvent::entry_recorded(
        make_test_entry("urn:kervan:artifact:proj:1", "item1_v2"),
        vec![],
        None,
        None,
    )
    .unwrap();
    let err = log
        .append(stream, Precondition::Absent, vec![ev2.clone()])
        .unwrap_err();
    assert!(err.to_string().contains("Precondition failed"));

    // 5. Present on existing stream must succeed
    let committed2 = log
        .append(stream, Precondition::Present, vec![ev2.clone()])
        .unwrap();
    assert_eq!(committed2[0].version, 2);

    // 6. AtVersion(2) on stream at version 2 must succeed
    let ev3 = UncommittedEvent::entry_recorded(
        make_test_entry("urn:kervan:artifact:proj:1", "item1_v3"),
        vec![],
        None,
        None,
    )
    .unwrap();
    let committed3 = log
        .append(stream, Precondition::AtVersion(2), vec![ev3.clone()])
        .unwrap();
    assert_eq!(committed3[0].version, 3);

    // 7. AtVersion(2) on stream at version 3 must fail
    let err = log
        .append(stream, Precondition::AtVersion(2), vec![ev3.clone()])
        .unwrap_err();
    assert!(err.to_string().contains("Precondition failed"));

    // 8. Unconditional always succeeds
    let committed4 = log
        .append(stream, Precondition::Unconditional, vec![ev3])
        .unwrap();
    assert_eq!(committed4[0].version, 4);
}

#[test]
fn test_batch_atomicity_failure_rolls_back() {
    let log = CatalogEventLog::new_in_memory().unwrap();
    let stream = "entry/urn:kervan:artifact:proj:batch";

    let valid_ev1 = UncommittedEvent::entry_recorded(
        make_test_entry("urn:kervan:artifact:proj:batch", "b1"),
        vec![],
        None,
        None,
    )
    .unwrap();

    let invalid_json_ev = UncommittedEvent {
        event_type: "EntryRecorded".to_string(),
        schema_ver: 1,
        payload: "INVALID_NOT_JSON".to_string(), // Violates CHECK (json_valid(payload))
        causation_id: None,
        correlation_id: None,
    };

    let valid_ev2 = UncommittedEvent::entry_recorded(
        make_test_entry("urn:kervan:artifact:proj:batch", "b2"),
        vec![],
        None,
        None,
    )
    .unwrap();

    // Appending a batch where the second item fails SQLite CHECK constraint
    let result = log.append(
        stream,
        Precondition::Unconditional,
        vec![valid_ev1, invalid_json_ev, valid_ev2],
    );
    assert!(result.is_err(), "Batch append must fail");

    // Zero rows must be persisted
    let stream_events = log.read_stream(stream).unwrap();
    assert_eq!(
        stream_events.len(),
        0,
        "No events should be persisted on mid-batch error"
    );
    assert_eq!(log.last_seq().unwrap(), 0);
}

#[test]
fn test_concurrent_writers_no_lost_events() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("concurrent.db");

    let log = Arc::new(CatalogEventLog::open(&db_path).unwrap());

    let mut handles = Vec::new();
    let num_threads = 4;
    let appends_per_thread = 50;

    for t in 0..num_threads {
        let log_clone = log.clone();
        let handle = std::thread::spawn(move || {
            let stream = format!("entry/urn:kervan:artifact:proj:thread_{}", t);
            for i in 0..appends_per_thread {
                let ev = UncommittedEvent::entry_recorded(
                    make_test_entry(&format!("urn:kervan:artifact:proj:t{}_{}", t, i), "item"),
                    vec![],
                    None,
                    None,
                )
                .unwrap();
                log_clone
                    .append(&stream, Precondition::Unconditional, vec![ev])
                    .unwrap();
            }
        });
        handles.push(handle);
    }

    for h in handles {
        h.join().unwrap();
    }

    let all = log.read_all(None, None).unwrap();
    assert_eq!(all.len(), num_threads * appends_per_thread);

    // Verify each stream has contiguous 1..=50 versions
    for t in 0..num_threads {
        let stream = format!("entry/urn:kervan:artifact:proj:thread_{}", t);
        let stream_events = log.read_stream(&stream).unwrap();
        assert_eq!(stream_events.len(), appends_per_thread);
        for (idx, ev) in stream_events.iter().enumerate() {
            assert_eq!(ev.version, (idx + 1) as i64);
        }
    }
}

// ── Crash Test Worker & Runner ──────────────────────────────────────────────

#[test]
fn child_crash_writer_worker() {
    if std::env::var("KERVAN_TEST_CRASH_WORKER").is_err() {
        return;
    }

    let db_path = std::env::var("KERVAN_TEST_DB_PATH").expect("DB path required");
    let log = CatalogEventLog::open(&db_path).expect("open failed");
    let stream = "entry/urn:kervan:artifact:proj:crash_stream";

    let mut i = 0;
    loop {
        i += 1;
        let ev = UncommittedEvent::entry_recorded(
            make_test_entry(
                "urn:kervan:artifact:proj:crash_stream",
                &format!("item_{}", i),
            ),
            vec![],
            None,
            None,
        )
        .unwrap();
        let _ = log.append(stream, Precondition::Unconditional, vec![ev]);
    }
}

#[cfg(unix)]
#[test]
fn test_crash_sigkill_durability_and_contiguous_versions() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("crash_test.db");

    // Initialize DB first
    {
        let _ = CatalogEventLog::open(&db_path).unwrap();
    }

    let exe = std::env::current_exe().expect("current exe");

    for _ in 0..10 {
        let mut child = std::process::Command::new(&exe)
            .arg("--exact")
            .arg("child_crash_writer_worker")
            .arg("--nocapture")
            .env("KERVAN_TEST_CRASH_WORKER", "1")
            .env("KERVAN_TEST_DB_PATH", db_path.to_str().unwrap())
            .spawn()
            .expect("spawn worker");

        let pid = child.id() as i32;
        // Let worker run briefly
        std::thread::sleep(std::time::Duration::from_millis(50));

        // Send SIGKILL
        unsafe {
            libc::kill(pid, libc::SIGKILL);
        }
        let _ = child.wait();
    }

    // Reopen database and verify contiguous versions and integrity
    let reopened = CatalogEventLog::open(&db_path).expect("reopen after sigkill");
    let stream = "entry/urn:kervan:artifact:proj:crash_stream";
    let events = reopened.read_stream(stream).expect("read stream");

    assert!(
        !events.is_empty(),
        "expected worker to commit at least one event before sigkill"
    );

    // All committed events must have strictly contiguous versions 1..=N
    for (idx, ev) in events.iter().enumerate() {
        assert_eq!(ev.version, (idx + 1) as i64);
        assert_eq!(ev.event_type, "EntryRecorded");
        // Verify payload parses valid JSON
        assert!(serde_json::from_str::<serde_json::Value>(&ev.payload).is_ok());
    }
}

#[test]
fn test_stream_version_and_append_if() {
    let log = CatalogEventLog::new_in_memory().unwrap();
    let stream_a = "deliverable/proj/a.txt";
    let stream_b = "deliverable/proj/b.txt";

    // 1. Initial version is None
    assert_eq!(log.stream_version(stream_a).unwrap(), None);

    let ev1 = UncommittedEvent::deliverable_version_recorded(
        "urn:1".to_string(),
        "artifacts/a_v1.txt".to_string(),
        "hash1".to_string(),
        None,
        None,
    )
    .unwrap();

    // 2. append_if with absent precondition on stream_a and stream_b succeeds
    let cmp = vec![Compare::absent(stream_a), Compare::absent(stream_b)];
    let committed = log
        .append_if(cmp, stream_a, vec![ev1.clone()])
        .expect("append_if should succeed");
    assert_eq!(committed.len(), 1);
    assert_eq!(committed[0].version, 1);
    assert_eq!(log.stream_version(stream_a).unwrap(), Some(1));

    // 3. append_if with stale Compare (asserting absent on stream_a) must fail
    let cmp_stale = vec![Compare::absent(stream_a)];
    let ev2 = UncommittedEvent::deliverable_version_recorded(
        "urn:2".to_string(),
        "artifacts/a_v2.txt".to_string(),
        "hash2".to_string(),
        None,
        None,
    )
    .unwrap();
    let err = log
        .append_if(cmp_stale, stream_a, vec![ev2.clone()])
        .expect_err("stale compare must fail");
    assert!(err.to_string().contains("Precondition failed"));

    // 4. append_if with Compare at exact version 1 succeeds
    let cmp_v1 = vec![Compare::at_version(stream_a, 1)];
    let committed2 = log
        .append_if(cmp_v1, stream_a, vec![ev2])
        .expect("compare at version 1 must succeed");
    assert_eq!(committed2[0].version, 2);
    assert_eq!(log.stream_version(stream_a).unwrap(), Some(2));
}
