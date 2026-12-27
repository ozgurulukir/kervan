use super::*;

pub(super) fn temp_store(name: &str) -> (tempfile::TempDir, MemoryStore) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(name);
    (dir, MemoryStore::load_with_path(path))
}

pub(super) fn entry(
    id: &str,
    content: &str,
    category: MemoryCategory,
    importance: f64,
) -> MemoryEntry {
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
        ..Default::default()
    }
}

pub(super) async fn seed(store: &MemoryStore, entries: Vec<MemoryEntry>) {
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
async fn read_file_dedup_keeps_successor_of_closed_or_archived_duplicate() {
    // Validity-aware load dedup (#1362 review, B1): a same-content row
    // following a closed or archived earlier row is a legitimate
    // successor (revert A→B→A, or re-save after archiving), not a blind
    // duplicate — only duplicates of a *visible* row are dropped.
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("memory.jsonl");
    let mut closed = entry("c1", "reverted fact", MemoryCategory::Fact, 0.5);
    closed.valid_until = Some("2020-01-01T00:00:00+00:00".to_string());
    let successor = entry("c2", "reverted fact", MemoryCategory::Fact, 0.5);
    let mut archived = entry("a1", "archived fact", MemoryCategory::Fact, 0.5);
    archived.archived = true;
    let revived = entry("a2", "archived fact", MemoryCategory::Fact, 0.5);
    // A blind duplicate of the visible successor still drops.
    let blind_dup = entry("c3", "reverted fact", MemoryCategory::Fact, 0.5);
    std::fs::write(
        &path,
        [
            serde_json::to_string(&closed).unwrap(),
            serde_json::to_string(&successor).unwrap(),
            serde_json::to_string(&archived).unwrap(),
            serde_json::to_string(&revived).unwrap(),
            serde_json::to_string(&blind_dup).unwrap(),
        ]
        .join("\n")
            + "\n",
    )
    .unwrap();
    let store = MemoryStore::load_with_path(path);
    store.set_decay_config(DecayConfig {
        temporal_enabled: false,
        ..DecayConfig::default()
    });
    let list = store.list().await;
    let ids: Vec<&str> = list.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, vec!["c1", "c2", "a1", "a2"]);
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

    tokio::time::sleep(std::time::Duration::from_millis(520)).await;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let mut persisted;
    loop {
        persisted = MemoryStore::load_with_path(_dir.path().join("memory.jsonl"))
            .list()
            .await;
        if persisted.first().is_some_and(|m| m.recall_count == 2)
            || std::time::Instant::now() >= deadline
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(
        persisted[0].recall_count, 2,
        "trailing write must persist the final recall of the burst"
    );
    assert!((persisted[0].importance - 0.7).abs() < 1e-9);
}

#[test]
fn decayed_score_does_not_reapply_maintenance_decay() {
    // #1189: `apply_decay` advances the same anchor `decayed_score` reads, so
    // prompt ranking must not exponentiate an already-decayed stored value.
    let config = DecayConfig {
        decay_rate: 0.9,
        archive_threshold: 0.0,
        ..DecayConfig::default()
    };
    let mut ranked = entry("mnop3456", "ranked once", MemoryCategory::Fact, 1.0);
    // A 2020 anchor with a 0.5 rate underflows to 0.0 and makes this test
    // pass even if maintenance never advances the anchor (#1189).
    ranked.created_at = (chrono::Utc::now() - chrono::Duration::hours(49)).to_rfc3339();
    let before = decayed_score(&ranked, &config);
    assert!(
        before > 0.0 && before < 1.0,
        "the pre-decay score must be falsifiable: {before}"
    );

    apply_decay(std::slice::from_mut(&mut ranked), &config);

    let after = decayed_score(&ranked, &config);
    assert!(
        (after - before).abs() < 1e-9,
        "maintenance already applied this decay: {before} → {after}"
    );
    assert!(
        ranked.last_recalled_at.is_some(),
        "maintenance must advance the anchor that ranking reads"
    );
    assert!(
        (after - ranked.importance).abs() < 1e-9,
        "ranking must not decay the stored value a second time"
    );
}

#[test]
fn decayed_score_agrees_with_maintenance_for_subdaily_anchor() {
    // #1246: ranking shares `days_since_anchor` with maintenance, so a 7h
    // anchor must rank with fractional-day decay — and maintenance must
    // land on exactly that ranked value instead of skipping the pass.
    let config = DecayConfig {
        decay_rate: 0.9,
        archive_threshold: 0.0,
        cleanup_interval_hours: 7,
        ..DecayConfig::default()
    };
    let mut ranked = entry("mnop3457", "ranked subdaily", MemoryCategory::Fact, 1.0);
    ranked.created_at = (chrono::Utc::now() - chrono::Duration::hours(7)).to_rfc3339();

    let expected = 0.9_f64.powf(7.0 / 24.0);
    let before = decayed_score(&ranked, &config);
    assert!(
        (before - expected).abs() < 0.001,
        "7h-old entry must rank at decay_rate^(7/24)={expected}, got {before}"
    );

    apply_decay(std::slice::from_mut(&mut ranked), &config);
    assert!(
        (ranked.importance - before).abs() < 0.001,
        "maintenance must apply the same sub-daily decay ranking predicted: {} vs {before}",
        ranked.importance
    );
    let after = decayed_score(&ranked, &config);
    assert!(
        (after - ranked.importance).abs() < 1e-9,
        "ranking must not decay the maintained value a second time: {after} vs {}",
        ranked.importance
    );
}
