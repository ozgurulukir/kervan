//! Bi-temporal validity tests (#1361): schema defaults on legacy rows,
//! topic derivation on load, config-gated read filtering across the
//! prompt fragment / search / listing paths, and archive+restore of a
//! superseded entry staying closed. Hermetic: tempdir stores only.

use super::tests::{entry, seed, temp_store};
use super::*;

const CLOSED_AT: &str = "2020-01-01T00:00:00+00:00";

fn superseded_pair() -> (MemoryEntry, MemoryEntry) {
    let mut old = entry(
        "oldentry1",
        "postgres runs on port 5433 (old)",
        MemoryCategory::Fact,
        1.0,
    );
    old.topic_key = Some("deliverable:urn:test".to_string());
    old.valid_until = Some(CLOSED_AT.to_string());
    old.superseded_by = Some("newentry1".to_string());
    let mut new = entry(
        "newentry1",
        "postgres runs on port 5433 (new)",
        MemoryCategory::Fact,
        0.5,
    );
    new.topic_key = Some("deliverable:urn:test".to_string());
    new.supersedes = Some("oldentry1".to_string());
    (old, new)
}

fn temporal_config() -> DecayConfig {
    DecayConfig {
        temporal_enabled: true,
        ..DecayConfig::default()
    }
}

#[tokio::test]
async fn old_format_rows_load_with_defaults_and_derived_topic() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("memory.jsonl");
    // Pre-#1361 row shape: no topic_key / valid_* / supersedes fields.
    let rows = [
        r#"{"id":"d1","content":"deliverable decision one","category":"decision","created_at":"2026-01-01T00:00:00+00:00","source":"deliverable:artifact:local:proj-agent-doc.md:#2","importance":0.85,"recall_count":0,"last_recalled_at":null,"archived":false}"#,
        r#"{"id":"i1","content":"incident case one","category":"fact","created_at":"2026-01-01T00:00:00+00:00","source":"incident:db-down","importance":0.85,"recall_count":0,"last_recalled_at":null,"archived":false}"#,
        r#"{"id":"u1","content":"user fact one","category":"fact","created_at":"2026-01-01T00:00:00+00:00","source":"user","importance":0.5,"recall_count":0,"last_recalled_at":null,"archived":false}"#,
    ];
    let body = format!("{}\n", rows.join("\n"));
    std::fs::write(&path, &body).unwrap();

    let store = MemoryStore::load_with_path(path.clone());
    let list = store.list().await;
    assert_eq!(list.len(), 3);
    // Sub-index suffix stripped from the deliverable topic on load.
    assert_eq!(
        list[0].topic_key.as_deref(),
        Some("deliverable:artifact:local:proj-agent-doc.md")
    );
    assert_eq!(list[1].topic_key.as_deref(), Some("incident:db-down"));
    assert_eq!(
        list[2].topic_key, None,
        "unstructured sources stay topicless"
    );
    for e in &list {
        assert_eq!(e.valid_from, "");
        assert_eq!(e.valid_until, None);
        assert_eq!(e.supersedes, None);
        assert_eq!(e.superseded_by, None);
    }
    // Derivation is in-memory only: no file rewrite on load.
    assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
    // ...and default validity fields do not add keys when serialized,
    // keeping disabled listing JSON byte-identical to pre-temporal rows.
    assert_eq!(serde_json::to_string(&list[2]).unwrap(), rows[2]);
}

#[tokio::test]
async fn legacy_rows_rewrite_without_extra_keys_when_default() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("memory.jsonl");
    let row = r#"{"id":"u1","content":"user fact one","category":"fact","created_at":"2026-01-01T00:00:00+00:00","source":"user","importance":0.5,"recall_count":0,"last_recalled_at":null,"archived":false}"#;
    let body = format!("{row}\n");
    std::fs::write(&path, &body).unwrap();

    let store = MemoryStore::load_with_path(path.clone());
    store
        .record_recall(&["u1".to_string()], &DecayConfig::default())
        .await;
    let rewritten = std::fs::read_to_string(&path).unwrap();
    let old_keys: Vec<String> = serde_json::from_str::<serde_json::Value>(row)
        .unwrap()
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    let new_keys: Vec<String> = serde_json::from_str::<serde_json::Value>(rewritten.trim())
        .unwrap()
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    assert_eq!(new_keys, old_keys, "rewrite adds no bi-temporal keys");
}

#[tokio::test]
async fn temporal_fields_round_trip_through_rewrite() {
    let (_dir, store) = temp_store("memory.jsonl");
    // Keep closed rows visible through the whole-file rewrite.
    store.set_decay_config(DecayConfig {
        temporal_enabled: false,
        ..DecayConfig::default()
    });
    let (mut old, new) = superseded_pair();
    old.valid_from = "2019-06-01T00:00:00+00:00".to_string();
    seed(&store, vec![old.clone(), new.clone()]).await;

    // record_recall persists a whole-file snapshot rewrite. Opt out of
    // temporal filtering so the closed row survives the rewrite.
    let off_config = DecayConfig {
        temporal_enabled: false,
        ..DecayConfig::default()
    };
    store
        .record_recall(&["oldentry1".to_string()], &off_config)
        .await;

    let reloaded = MemoryStore::load_with_path(_dir.path().join("memory.jsonl"));
    reloaded.set_decay_config(off_config.clone());
    let list = reloaded.list().await;
    let got_old = list
        .iter()
        .find(|e| e.id == "oldentry1")
        .expect("closed entry survives the rewrite");
    assert_eq!(got_old.topic_key, old.topic_key);
    assert_eq!(got_old.valid_from, old.valid_from);
    assert_eq!(got_old.valid_until, old.valid_until);
    assert_eq!(got_old.superseded_by, old.superseded_by);
    let got_new = list
        .iter()
        .find(|e| e.id == "newentry1")
        .expect("successor survives the rewrite");
    assert_eq!(got_new.topic_key, new.topic_key);
    assert_eq!(got_new.supersedes, new.supersedes);
    assert_eq!(got_new.valid_until, None);
}

#[tokio::test]
async fn temporal_enabled_hides_closed_entry_from_all_read_paths() {
    let (_dir, store) = temp_store("memory.jsonl");
    let (old, new) = superseded_pair();
    seed(&store, vec![old, new]).await;
    store.set_decay_config(temporal_config());

    let frag = store
        .build_prompt_fragment_with(&temporal_config())
        .await
        .expect("fragment");
    assert!(frag.contains("5433 (new)"), "successor shown:\n{frag}");
    assert!(
        !frag.contains("(old)"),
        "closed entry hidden from fragment:\n{frag}"
    );

    let hits = store.search_scored("postgres port", None, false, 10).await;
    assert_eq!(
        hits.iter().map(|(_, e)| e.id.as_str()).collect::<Vec<_>>(),
        vec!["newentry1"],
        "closed entry hidden from search"
    );

    let listed = store.list().await;
    assert_eq!(
        listed.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
        vec!["newentry1"],
        "closed entry hidden from listing"
    );

    // The default `build_prompt_fragment()` reads the store's own config.
    let frag_default = store
        .build_prompt_fragment()
        .await
        .expect("fragment from store config");
    assert!(frag_default.contains("5433 (new)"));
    assert!(!frag_default.contains("(old)"));
}

#[tokio::test]
async fn temporal_disabled_reads_match_pre_temporal_output() {
    let (_dir, store) = temp_store("memory.jsonl");
    let (old, new) = superseded_pair();
    seed(&store, vec![old.clone(), new.clone()]).await;
    // Opt out of the new default to exercise the legacy read behavior.
    let off_config = DecayConfig {
        temporal_enabled: false,
        ..DecayConfig::default()
    };
    assert!(DecayConfig::default().temporal_enabled);
    assert!(!off_config.temporal_enabled);
    store.set_decay_config(off_config.clone());

    let frag = store
        .build_prompt_fragment_with(&off_config)
        .await
        .expect("fragment");
    assert!(frag.contains("(old)"), "closed entry still shown:\n{frag}");
    assert!(frag.contains("(new)"));

    // Byte-identical to the same store with validity fields erased.
    let (_dir2, plain) = temp_store("memory.jsonl");
    let mut old_plain = old;
    old_plain.valid_until = None;
    old_plain.superseded_by = None;
    let mut new_plain = new;
    new_plain.supersedes = None;
    seed(&plain, vec![old_plain, new_plain]).await;
    plain.set_decay_config(off_config.clone());
    let plain_frag = plain
        .build_prompt_fragment_with(&off_config)
        .await
        .expect("fragment");
    assert_eq!(frag, plain_frag);

    let hits = store.search_scored("postgres port", None, false, 10).await;
    let plain_hits = plain.search_scored("postgres port", None, false, 10).await;
    assert_eq!(hits.len(), 2, "search unchanged while disabled");
    assert_eq!(
        hits.iter()
            .map(|(s, e)| (*s, e.id.clone()))
            .collect::<Vec<_>>(),
        plain_hits
            .iter()
            .map(|(s, e)| (*s, e.id.clone()))
            .collect::<Vec<_>>(),
        "search scores and order unchanged while disabled"
    );
    assert_eq!(
        store.list().await.len(),
        2,
        "listing unchanged while disabled"
    );
}

#[tokio::test]
async fn legacy_store_rows_stay_visible_under_new_defaults() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("memory.jsonl");
    // Pre-#1361 rows: empty valid_from (absent), no closed windows.
    let rows = [
        r#"{"id":"d1","content":"deliverable decision one","category":"decision","created_at":"2026-01-01T00:00:00+00:00","source":"deliverable:artifact:local:proj-agent-doc.md:#2","importance":0.85,"recall_count":0,"last_recalled_at":null,"archived":false}"#,
        r#"{"id":"i1","content":"incident case one","category":"fact","created_at":"2026-01-01T00:00:00+00:00","source":"incident:db-down","importance":0.85,"recall_count":0,"last_recalled_at":null,"archived":false}"#,
        r#"{"id":"u1","content":"user fact one","category":"fact","created_at":"2026-01-01T00:00:00+00:00","source":"user","importance":0.5,"recall_count":0,"last_recalled_at":null,"archived":false}"#,
    ];
    std::fs::write(&path, format!("{}\n", rows.join("\n"))).unwrap();
    let store = MemoryStore::load_with_path(path);
    assert_eq!(
        store.decay_config(),
        DecayConfig::default(),
        "new defaults apply to an existing store"
    );

    let listed = store.list().await;
    assert_eq!(listed.len(), 3, "every legacy row stays visible");
    let frag = store.build_prompt_fragment().await.expect("fragment");
    for content in [
        "deliverable decision one",
        "incident case one",
        "user fact one",
    ] {
        assert!(
            frag.contains(content),
            "fragment missing {content:?}:\n{frag}"
        );
    }
    assert_eq!(
        store.search_scored("one", None, false, 10).await.len(),
        3,
        "search sees every legacy row"
    );
}

#[tokio::test]
async fn unparseable_created_at_fails_closed_under_default_temporal_filter() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("memory.jsonl");
    // `created_at` is a required string but not format-validated on load,
    // so a malformed legacy timestamp is reachable and fails closed when
    // `effective_valid_from` falls back to it.
    std::fs::write(
        &path,
        r#"{"id":"bad","content":"undated legacy fact","category":"fact","created_at":"not-a-timestamp","source":"user","importance":0.5,"recall_count":0,"last_recalled_at":null,"archived":false}"#,
    )
    .unwrap();
    let store = MemoryStore::load_with_path(path);
    assert!(store.list().await.is_empty(), "malformed timestamp hidden");
    store.set_decay_config(DecayConfig {
        temporal_enabled: false,
        ..DecayConfig::default()
    });
    assert_eq!(store.list().await.len(), 1, "opt-out restores visibility");
}

#[tokio::test]
async fn archive_restore_of_superseded_entry_stays_closed() {
    let (_dir, store) = temp_store("memory.jsonl");
    let adir = tempfile::tempdir().expect("tempdir");
    let archive = crate::engine::memory::MemoryArchive::load_with_path(
        adir.path().join("memory_archive.jsonl"),
    );
    let (old, new) = superseded_pair();
    seed(&store, vec![old, new]).await;
    store.set_decay_config(temporal_config());

    let archived = store
        .archive_by_id("oldentry1", &archive)
        .await
        .expect("archive succeeds")
        .expect("closed entry found in active store");
    assert_eq!(archived.valid_until.as_deref(), Some(CLOSED_AT));

    let restored = store
        .restore_from_archive("oldentry1", &archive)
        .await
        .expect("restore succeeds")
        .expect("entry restored from archive");
    assert!(!restored.archived);
    assert_eq!(
        restored.valid_until.as_deref(),
        Some(CLOSED_AT),
        "restore must not clear validity"
    );

    // Back in the active store but still superseded: no read path shows it.
    let frag = store
        .build_prompt_fragment_with(&temporal_config())
        .await
        .expect("fragment");
    assert!(frag.contains("(new)"));
    assert!(
        !frag.contains("(old)"),
        "restored superseded entry must not resurrect:\n{frag}"
    );
    assert_eq!(
        store
            .list()
            .await
            .iter()
            .map(|e| e.id.as_str())
            .collect::<Vec<_>>(),
        vec!["newentry1"]
    );
}
