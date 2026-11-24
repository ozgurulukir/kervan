use super::*;

fn temp_store(name: &str) -> (tempfile::TempDir, MemoryStore) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(name);
    (dir, MemoryStore::load_with_path(path))
}

fn entry(id: &str, content: &str, category: MemoryCategory, importance: f64) -> MemoryEntry {
    MemoryEntry {
        id: id.to_string(),
        content: content.to_string(),
        category,
        created_at: chrono::Utc::now().to_rfc3339(),
        source: "test".to_string(),
        importance,
        recall_count: 0,
        last_recalled_at: None,
        archived: false,
    }
}

async fn seed(store: &MemoryStore, entries: Vec<MemoryEntry>) {
    // Bypass add() so tests control ids/importance directly.
    *store.entries.lock().await = entries;
}

#[tokio::test]
async fn fragment_includes_everything_within_budget() {
    let (_dir, store) = temp_store("memory.jsonl");
    seed(
        &store,
        vec![
            entry(
                "a1",
                "User prefers concise answers",
                MemoryCategory::Preference,
                0.8,
            ),
            entry(
                "a2",
                "Deploy target is the staging cluster",
                MemoryCategory::Fact,
                0.5,
            ),
        ],
    )
    .await;
    let frag = store
        .build_prompt_fragment_with(&DecayConfig {
            prompt_char_budget: 5000,
            ..DecayConfig::default()
        })
        .await
        .expect("fragment");
    assert!(frag.contains("[2/2 memories"));
    assert!(frag.contains("## Preferences"));
    assert!(frag.contains("- User prefers concise answers"));
    assert!(frag.contains("## Facts"));
    // Nothing omitted → no search pointer.
    assert!(!frag.contains("MemorySearch"));
}

#[tokio::test]
async fn fragment_ranks_by_importance_within_budget() {
    let (_dir, store) = temp_store("memory.jsonl");
    let filler = "f".repeat(120);
    let mut entries = vec![entry(
        "hi",
        "Critical: production DB is postgres on port 5433",
        MemoryCategory::Fact,
        1.0,
    )];
    for i in 0..20 {
        entries.push(entry(
            &format!("low{i}"),
            &format!("memory {i}: {filler}"),
            MemoryCategory::Fact,
            0.2,
        ));
    }
    seed(&store, entries).await;
    let frag = store
        .build_prompt_fragment_with(&DecayConfig {
            prompt_char_budget: 400,
            ..DecayConfig::default()
        })
        .await
        .expect("fragment");
    // The high-importance entry must survive the budget cut.
    assert!(frag.contains("postgres on port 5433"));
    assert!(frag.contains("[3/21 memories"));
    // Omitted entries are pointed at the recall tool.
    assert!(frag.contains("lower-priority memories not shown"));
    assert!(frag.contains("MemorySearch"));
    assert!(frag.len() < 700);
}

#[tokio::test]
async fn fragment_none_when_store_empty() {
    let (_dir, store) = temp_store("memory.jsonl");
    assert!(store
        .build_prompt_fragment_with(&DecayConfig::default())
        .await
        .is_none());
}

#[tokio::test]
async fn read_file_dedups_exact_content() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("memory.jsonl");
    let dup = entry("d1", "same content", MemoryCategory::Fact, 0.5);
    let dup2 = {
        let mut e = entry("d2", "same content", MemoryCategory::Fact, 0.5);
        e.created_at = chrono::Utc::now().to_rfc3339();
        e
    };
    std::fs::write(
        &path,
        format!(
            "{}\n{}\n{}\n",
            serde_json::to_string(&dup).unwrap(),
            serde_json::to_string(&dup2).unwrap(),
            serde_json::to_string(&entry("u", "unique", MemoryCategory::Fact, 0.5)).unwrap()
        ),
    )
    .unwrap();
    let store = MemoryStore::load_with_path(path);
    let list = store.list().await;
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].id, "d1");
    assert_eq!(list[1].id, "u");
}

#[tokio::test]
async fn add_with_importance_clamps_and_persists() {
    let (_dir, store) = temp_store("memory.jsonl");
    let outcome = store
        .add_with_importance(
            "User runs NixOS".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
            7.5,
        )
        .await
        .expect("add");
    assert!(outcome.created);
    assert!((outcome.entry.importance - 1.0).abs() < f64::EPSILON);
    // Reload from disk: the entry (with clamped importance) round-trips.
    let reloaded = MemoryStore::load_with_path(_dir.path().join("memory.jsonl"));
    let list = reloaded.list().await;
    assert_eq!(list.len(), 1);
    assert!((list[0].importance - 1.0).abs() < f64::EPSILON);
}

#[tokio::test]
async fn add_exact_duplicate_is_idempotent() {
    let (_dir, store) = temp_store("memory.jsonl");
    let first = store
        .add(
            "User prefers dark mode".to_string(),
            MemoryCategory::Preference,
            "auto".to_string(),
        )
        .await
        .unwrap();
    assert!(first.created);
    let second = store
        .add(
            "User prefers dark mode".to_string(),
            MemoryCategory::Preference,
            "user".to_string(),
        )
        .await
        .unwrap();
    assert!(!second.created);
    assert_eq!(second.entry.id, first.entry.id);
    // Case-differences are a different fact, not a duplicate.
    let third = store
        .add(
            "user prefers dark mode".to_string(),
            MemoryCategory::Preference,
            "auto".to_string(),
        )
        .await
        .unwrap();
    assert!(third.created);
    let list = store.list().await;
    assert_eq!(list.len(), 2);
}

#[tokio::test]
async fn add_rejects_content_failing_security_scan() {
    let (_dir, store) = temp_store("memory.jsonl");
    let result = store
        .add(
            "The API key is sk-test0123456789abcdefghij".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
        )
        .await;
    match result {
        Err(MemoryError::Rejected(reason)) => {
            assert!(reason.contains("credential"));
        }
        other => panic!("expected Rejected, got {:?}", other.map(|o| o.entry.id)),
    }
    assert!(store.list().await.is_empty());
    assert!(!_dir.path().join("memory.jsonl").exists());
}

#[tokio::test]
async fn record_recall_boosts_importance_and_persists() {
    let (_dir, store) = temp_store("memory.jsonl");
    let e = store
        .add(
            "Deploy key lives in vault".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
        )
        .await
        .unwrap();
    assert!((e.entry.importance - 0.5).abs() < f64::EPSILON);
    store
        .record_recall(std::slice::from_ref(&e.entry.id), &DecayConfig::default())
        .await;
    let list = store.list().await;
    assert!((list[0].importance - 0.6).abs() < f64::EPSILON);
    assert_eq!(list[0].recall_count, 1);
    assert!(list[0].last_recalled_at.is_some());
    // The boost survives a reload from disk.
    let reloaded = MemoryStore::load_with_path(_dir.path().join("memory.jsonl"));
    let persisted = reloaded.list().await;
    assert_eq!(persisted.len(), 1);
    assert!((persisted[0].importance - 0.6).abs() < f64::EPSILON);
    assert_eq!(persisted[0].recall_count, 1);
}

#[tokio::test]
async fn record_recall_trailing_write_persists_last_boost_in_burst() {
    let (_dir, store) = temp_store("memory.jsonl");
    let e = store
        .add(
            "Burst recall memory".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
        )
        .await
        .unwrap();
    let id = e.entry.id.clone();

    // First recall writes immediately (importance 0.5 -> 0.6).
    store
        .record_recall(std::slice::from_ref(&id), &DecayConfig::default())
        .await;
    // Second recall inside the quiet window is debounced; its boost
    // (0.6 -> 0.7) must be persisted by the trailing write (#545).
    store
        .record_recall(std::slice::from_ref(&id), &DecayConfig::default())
        .await;
    assert!((store.list().await[0].importance - 0.7).abs() < 1e-9);

    tokio::time::sleep(std::time::Duration::from_millis(650)).await;
    let reloaded = MemoryStore::load_with_path(_dir.path().join("memory.jsonl"));
    let persisted = reloaded.list().await;
    assert_eq!(
        persisted[0].recall_count, 2,
        "trailing write must persist the final recall of the burst"
    );
    assert!((persisted[0].importance - 0.7).abs() < 1e-9);
}

#[tokio::test]
async fn switch_project_resets_recall_debounce() {
    let (dir, store) = temp_store("memory.jsonl");
    let first = store
        .add(
            "first project memory".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
        )
        .await
        .unwrap();
    // Arms the debounce timestamp (immediate leading-edge write).
    store
        .record_recall(
            std::slice::from_ref(&first.entry.id),
            &DecayConfig::default(),
        )
        .await;

    // A second project with its own memory file.
    let new_project = dir.path().join("new-project");
    std::fs::create_dir_all(new_project.join(".kervan")).unwrap();
    let second = entry(
        "second-id",
        "second project memory",
        MemoryCategory::Fact,
        0.5,
    );
    std::fs::write(
        new_project.join(".kervan").join("memory.jsonl"),
        serde_json::to_string(&second).unwrap() + "\n",
    )
    .unwrap();

    store.switch_project(&new_project).await;
    // Immediately recall on the new project: must NOT be skipped by the
    // debounce timestamp left over from the old project (#545).
    store
        .record_recall(&["second-id".to_string()], &DecayConfig::default())
        .await;

    tokio::time::sleep(std::time::Duration::from_millis(650)).await;
    let reloaded = MemoryStore::load_with_path(new_project.join(".kervan").join("memory.jsonl"));
    let persisted = reloaded.list().await;
    assert_eq!(persisted.len(), 1);
    assert_eq!(
        persisted[0].recall_count, 1,
        "recall right after a project switch must not be skipped"
    );
}

#[tokio::test]
async fn record_recall_with_no_matches_skips_rewrite() {
    let (_dir, store) = temp_store("memory.jsonl");
    store
        .add(
            "something".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
        )
        .await
        .unwrap();
    // Must not panic or touch the file.
    store
        .record_recall(&["zzzz".to_string()], &DecayConfig::default())
        .await;
    let list = store.list().await;
    assert_eq!(list[0].recall_count, 0);
}

#[tokio::test]
async fn memory_file_gets_owner_only_permissions() {
    let (_dir, store) = temp_store("memory.jsonl");
    store
        .add(
            "secret-ish memory".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
        )
        .await
        .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = std::fs::metadata(_dir.path().join("memory.jsonl")).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    }
}

#[tokio::test]
async fn high_concurrency_stress_test_100_concurrent_operations() {
    let (_dir, store) = temp_store("memory.jsonl");
    let store = std::sync::Arc::new(store);

    let mut handles = Vec::new();
    // 50 concurrent writers and 50 concurrent readers
    for i in 0..50 {
        let s = std::sync::Arc::clone(&store);
        handles.push(tokio::spawn(async move {
            s.add(
                format!("concurrent memory entry {}", i),
                MemoryCategory::Fact,
                "stress_test".to_string(),
            )
            .await
            .unwrap();
        }));
    }
    for _ in 0..50 {
        let s = std::sync::Arc::clone(&store);
        handles.push(tokio::spawn(async move {
            let _ = s.list().await;
        }));
    }

    for h in handles {
        h.await.unwrap();
    }

    let all = store.list().await;
    assert_eq!(all.len(), 50);

    // Verify reloaded store matches
    let path = _dir.path().join("memory.jsonl");
    let reloaded = MemoryStore::load_with_path(path);
    let reloaded_entries = reloaded.list().await;
    assert_eq!(reloaded_entries.len(), 50);
}

#[tokio::test]
async fn test_upsert_deliverable_decision_flow() {
    let (_dir, store) = temp_store("memory.jsonl");
    let source = "deliverable:urn:kervan:artifact:myproj:rfc-001.md";

    // 1. Initial insert
    let outcome1 = store
        .upsert_deliverable_decision(
            source,
            "[RFC-001] We adopt SQLite append-only log.".to_string(),
            0.85,
        )
        .await
        .unwrap();
    assert!(outcome1.created);
    assert_eq!(outcome1.entry.category, MemoryCategory::Decision);
    assert_eq!(outcome1.entry.importance, 0.85);
    assert_eq!(outcome1.entry.recall_count, 0);

    // 2. Exact same content -> idempotent (created: false, same id)
    let outcome2 = store
        .upsert_deliverable_decision(
            source,
            "[RFC-001] We adopt SQLite append-only log.".to_string(),
            0.85,
        )
        .await
        .unwrap();
    assert!(!outcome2.created);
    assert_eq!(outcome2.entry.id, outcome1.entry.id);

    let list_after_idempotent = store.list().await;
    assert_eq!(list_after_idempotent.len(), 1);

    // 3. Content updated in v2 of deliverable
    let outcome3 = store
        .upsert_deliverable_decision(
            source,
            "[RFC-001] We adopt SQLite in WAL mode with petgraph indexing.".to_string(),
            0.90,
        )
        .await
        .unwrap();
    assert!(!outcome3.created);
    assert_eq!(outcome3.entry.id, outcome1.entry.id);
    assert_eq!(outcome3.entry.importance, 0.90);
    assert_eq!(outcome3.entry.recall_count, 1);
    assert!(outcome3.entry.last_recalled_at.is_some());

    // Verify disk matches
    let path = _dir.path().join("memory.jsonl");
    let reloaded = MemoryStore::load_with_path(path);
    let entries = reloaded.list().await;
    assert_eq!(entries.len(), 1);
    assert_eq!(
        entries[0].content,
        "[RFC-001] We adopt SQLite in WAL mode with petgraph indexing."
    );
    assert_eq!(entries[0].recall_count, 1);

    // 4. Security rejection
    let rejected = store
        .upsert_deliverable_decision(
            source,
            "sk-123456789012345678901234567890".to_string(),
            0.85,
        )
        .await;
    assert!(rejected.is_err());
}

#[test]
fn temp_path_is_unique_per_writer() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("memory.jsonl");
    let a = temp_path_for(&path);
    let b = temp_path_for(&path);
    assert_ne!(a, b, "each writer must get a distinct temp path");
    let name = a.file_name().unwrap().to_string_lossy();
    assert!(name.starts_with("memory.jsonl.tmp."), "got {name}");
    assert!(name.contains(&std::process::id().to_string()), "got {name}");
}

#[tokio::test]
async fn concurrent_rewrites_never_publish_a_partial_body() {
    // Two writers rewrite the same file concurrently (#561). Each body is
    // internally complete; the published file must equal one whole body,
    // never an interleaved or truncated mix.
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("memory.jsonl");

    for round in 0..8 {
        let writer_a: Vec<MemoryEntry> = (0..40)
            .map(|i| {
                entry(
                    &format!("a{i}"),
                    &format!("writer-a-{i}"),
                    MemoryCategory::Fact,
                    0.5,
                )
            })
            .collect();
        let writer_b: Vec<MemoryEntry> = (0..40)
            .map(|i| {
                entry(
                    &format!("b{i}"),
                    &format!("writer-b-{i}"),
                    MemoryCategory::Fact,
                    0.5,
                )
            })
            .collect();

        let (ra, rb) = tokio::join!(
            MemoryStore::write_all_async(&path, &writer_a),
            MemoryStore::write_all_async(&path, &writer_b),
        );
        ra.expect("writer A must succeed");
        rb.expect("writer B must succeed");

        let content = std::fs::read_to_string(&path).expect("read published file");
        let published: Vec<MemoryEntry> = content
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                serde_json::from_str::<MemoryEntry>(line)
                    .expect("every published line must be complete JSON")
            })
            .collect();
        assert_eq!(
            published.len(),
            40,
            "round {round}: published a partial body"
        );
        let all_a = published.iter().all(|e| e.content.starts_with("writer-a-"));
        let all_b = published.iter().all(|e| e.content.starts_with("writer-b-"));
        assert!(
            all_a || all_b,
            "round {round}: published an interleaved mix of two writers"
        );
    }
}

// Re-exec handshake for the two-process regression below. The child is the
// same test binary, selected by a unique name filter; these vars tell it
// which distinct entry set to publish and to which file (#561).
#[cfg(unix)]
const CHILD_ENV: &str = "KERVAN_MEMORY_CHILD";
#[cfg(unix)]
const CHILD_TAG_ENV: &str = "KERVAN_MEMORY_CHILD_TAG";
#[cfg(unix)]
const CHILD_PATH_ENV: &str = "KERVAN_MEMORY_CHILD_PATH";
#[cfg(unix)]
const CHILD_MODE_ENV: &str = "KERVAN_MEMORY_CHILD_MODE";
#[cfg(unix)]
const CHILD_FILTER: &str = "child_writer_process";

/// Child half of the two-process regressions below. Inert during a normal
/// `cargo test` run; only the parent's re-exec sets the sentinel. It never
/// spawns anything, so it cannot recurse.
#[cfg(unix)]
#[tokio::test]
async fn child_writer_process() {
    if std::env::var(CHILD_ENV).ok().as_deref() != Some("1") {
        return;
    }
    let tag = std::env::var(CHILD_TAG_ENV).expect("child tag");
    let path = std::path::PathBuf::from(std::env::var(CHILD_PATH_ENV).expect("child path"));
    let mode = std::env::var(CHILD_MODE_ENV).unwrap_or_default();
    if mode == "add" {
        // Exercise the real append path two store instances take in
        // production (daemon + CLI/team), not the whole-file rewriter.
        let store = MemoryStore::load_with_path(path);
        for i in 0..40 {
            store
                .add(
                    format!("writer-{tag}-{i}"),
                    MemoryCategory::Fact,
                    "test".to_string(),
                )
                .await
                .expect("child add must succeed");
        }
        return;
    }
    let entries: Vec<MemoryEntry> = (0..40)
        .map(|i| {
            entry(
                &format!("{tag}{i}"),
                &format!("writer-{tag}-{i}"),
                MemoryCategory::Fact,
                0.5,
            )
        })
        .collect();
    MemoryStore::write_all_async(&path, &entries)
        .await
        .expect("child write must succeed");
}

/// Regression for #561: two *distinct processes* append through `add` (the
/// production path for a daemon and a CLI/team run sharing one file). No
/// entry may be lost, so the published file must contain both writers'
/// entries — the union, 80 in total.
#[cfg(unix)]
#[tokio::test]
async fn concurrent_adds_from_separate_processes_lose_no_entry() {
    if std::env::var(CHILD_ENV).is_ok() {
        return;
    }

    let exe = std::env::current_exe().expect("test binary path");
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("memory.jsonl");

    let spawn_child = |tag: &str| {
        std::process::Command::new(&exe)
            .arg(CHILD_FILTER)
            .env(CHILD_ENV, "1")
            .env(CHILD_MODE_ENV, "add")
            .env(CHILD_TAG_ENV, tag)
            .env(CHILD_PATH_ENV, &path)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("spawn child writer")
    };

    let a = spawn_child("a");
    let b = spawn_child("b");
    let out_a = a.wait_with_output().expect("wait for child A");
    let out_b = b.wait_with_output().expect("wait for child B");
    assert!(
        out_a.status.success(),
        "child A failed: {}",
        String::from_utf8_lossy(&out_a.stderr)
    );
    assert!(
        out_b.status.success(),
        "child B failed: {}",
        String::from_utf8_lossy(&out_b.stderr)
    );

    let content = std::fs::read_to_string(&path).expect("read published file");
    let published: Vec<MemoryEntry> = content
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str::<MemoryEntry>(line)
                .expect("every published line must be complete JSON")
        })
        .collect();
    assert_eq!(published.len(), 80, "concurrent add lost an entry");
    let contents: std::collections::HashSet<&str> =
        published.iter().map(|e| e.content.as_str()).collect();
    for tag in ["a", "b"] {
        for i in 0..40 {
            let expected = format!("writer-{tag}-{i}");
            assert!(contents.contains(expected.as_str()), "lost {expected}");
        }
    }
}

/// A whole-file rewrite from two *distinct processes* must publish one
/// complete body (last rename wins) — never a truncated line or an
/// interleaved mix. `tokio::join!` in one process shares a PID, so it
/// cannot catch a temp path that collides across PIDs.
#[cfg(unix)]
#[tokio::test]
async fn concurrent_whole_file_rewrites_never_publish_a_torn_body() {
    // Never run the parent flow inside a re-exec'd child, even if a filter
    // mistake would otherwise select it.
    if std::env::var(CHILD_ENV).is_ok() {
        return;
    }

    let exe = std::env::current_exe().expect("test binary path");
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("memory.jsonl");

    let spawn_child = |tag: &str| {
        std::process::Command::new(&exe)
            .arg(CHILD_FILTER)
            .env(CHILD_ENV, "1")
            .env(CHILD_TAG_ENV, tag)
            .env(CHILD_PATH_ENV, &path)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("spawn child writer")
    };

    // Spawn both before waiting so the writes genuinely overlap.
    let a = spawn_child("a");
    let b = spawn_child("b");
    let out_a = a.wait_with_output().expect("wait for child A");
    let out_b = b.wait_with_output().expect("wait for child B");
    assert!(
        out_a.status.success(),
        "child A failed: {}",
        String::from_utf8_lossy(&out_a.stderr)
    );
    assert!(
        out_b.status.success(),
        "child B failed: {}",
        String::from_utf8_lossy(&out_b.stderr)
    );

    let content = std::fs::read_to_string(&path).expect("read published file");
    let published: Vec<MemoryEntry> = content
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str::<MemoryEntry>(line)
                .expect("every published line must be complete JSON")
        })
        .collect();
    assert_eq!(published.len(), 40, "published a partial body");
    let all_a = published.iter().all(|e| e.content.starts_with("writer-a-"));
    let all_b = published.iter().all(|e| e.content.starts_with("writer-b-"));
    assert!(
        all_a || all_b,
        "published an interleaved mix of two processes"
    );
}
