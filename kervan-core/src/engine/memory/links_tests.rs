//! Tests for 1-hop provenance / supersede link expansion (#1366).
//! Hermetic: tempdir-backed stores only, never the real `~/.kervan`.

use super::*;
use crate::engine::memory::store::{MemoryCategory, MemoryEntry, MemoryStore};
use crate::engine::memory::DecayConfig;

const CLOSED_AT: &str = "2020-01-01T00:00:00+00:00";

fn entry(id: &str, content: &str, source: &str) -> MemoryEntry {
    let mut e = MemoryEntry::new(
        content.to_string(),
        MemoryCategory::Decision,
        source.to_string(),
        0.5,
    );
    e.id = id.to_string();
    e.created_at = "2026-01-01T00:00:00+00:00".to_string();
    e
}

fn temp_store() -> (tempfile::TempDir, MemoryStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = MemoryStore::load_with_path(dir.path().join("memory.jsonl"));
    (dir, store)
}

fn ids(scored: &ScoredSearch) -> Vec<&str> {
    scored.entries.iter().map(|(_, e)| e.id.as_str()).collect()
}

#[test]
fn provenance_link_key_reuses_topic_and_covers_evolution() {
    let mut e = entry(
        "d2",
        "decision",
        "deliverable:urn:kervan:artifact:proj:rfc.md:#2",
    );
    assert_eq!(
        provenance_link_key(&e).as_deref(),
        Some("deliverable:urn:kervan:artifact:proj:rfc.md")
    );
    // An explicit topic_key can only confirm the source's provenance.
    let base = "deliverable:urn:kervan:artifact:proj:rfc.md";
    e.topic_key = Some(base.to_string());
    assert_eq!(provenance_link_key(&e).as_deref(), Some(base));
    e.topic_key = Some("user:db-port".to_string());
    assert_eq!(
        provenance_link_key(&e),
        None,
        "non-provenance topic vetoes link key"
    );
    e.source = "auto".to_string();
    assert_eq!(provenance_link_key(&e), None);
    e.topic_key = Some(base.to_string());
    assert_eq!(
        provenance_link_key(&e),
        None,
        "auto source cannot claim provenance"
    );
    assert_eq!(provenance_link_key(&entry("u", "x", "user")), None);
    assert_eq!(provenance_link_key(&entry("a", "x", "auto")), None);
    assert_eq!(
        provenance_link_key(&entry("i", "x", "incident:db-down")).as_deref(),
        Some("incident:db-down")
    );
    assert_eq!(
        provenance_link_key(&entry("ev", "x", "evolution:ev-42")).as_deref(),
        Some("evolution:ev-42")
    );
    assert_eq!(provenance_link_key(&entry("ev", "x", "evolution:")), None);
}

#[tokio::test]
async fn deliverable_siblings_are_linked_after_keyword_hit() {
    let (_dir, store) = temp_store();
    let base = "deliverable:urn:kervan:artifact:proj:rfc-001.md";
    for (id, idx, content) in [
        ("d1", 1, "Decision one: use postgres for events"),
        ("d2", 2, "Decision two: cobalt queue for retries"),
        ("d3", 3, "Decision three: keep redis for cache"),
    ] {
        let e = entry(id, content, &format!("{base}:#{idx}"));
        store.seed_for_tests(e).await;
    }

    let res = store
        .search_scored_with_links("cobalt", None, false, 5)
        .await;
    assert_eq!(
        ids(&res),
        vec!["d2", "d1", "d3"],
        "hit first, siblings via expansion"
    );
    assert!(res.entries[0].0 > LINK_WEIGHT);
    assert!((res.entries[1].0 - LINK_WEIGHT).abs() < 1e-9);
    assert_eq!(res.linked, vec!["d1", "d3"]);
}

#[tokio::test]
async fn supersede_chain_lifts_only_direct_active_neighbor() {
    let (_dir, store) = temp_store();
    let mut a = entry("a", "alpha port 5433", "auto");
    a.valid_until = Some(CLOSED_AT.to_string());
    a.superseded_by = Some("b".to_string());
    let mut b = entry("b", "beta port 5433", "auto");
    b.supersedes = Some("a".to_string());
    b.superseded_by = Some("c".to_string());
    let mut c = entry("c", "cobalt port 5433", "auto");
    c.supersedes = Some("b".to_string());
    for e in [a, b, c] {
        store.seed_for_tests(e).await;
    }

    for temporal_enabled in [false, true] {
        store.set_decay_config(DecayConfig {
            temporal_enabled,
            ..DecayConfig::default()
        });
        let res = store
            .search_scored_with_links("cobalt", None, false, 5)
            .await;
        assert_eq!(ids(&res), vec!["c", "b"]);
        assert_eq!(res.linked, vec!["b"], "A is closed and 2 hops away");
    }
}

#[tokio::test]
async fn closed_keyword_hit_is_a_normal_hit_not_linked() {
    let (_dir, store) = temp_store();
    store.set_decay_config(DecayConfig {
        temporal_enabled: false,
        ..DecayConfig::default()
    });
    let mut a = entry("a", "alpha decision", "auto");
    a.valid_until = Some(CLOSED_AT.to_string());
    a.superseded_by = Some("c".to_string());
    let mut c = entry("c", "cobalt decision", "auto");
    c.supersedes = Some("a".to_string());
    store.seed_for_tests(a).await;
    store.seed_for_tests(c).await;

    let res = store
        .search_scored_with_links("alpha cobalt", None, false, 5)
        .await;
    assert_eq!(ids(&res), vec!["a", "c"]);
    assert!(res.linked.is_empty(), "closed hit reports as a normal hit");
    assert!(res.entries.iter().all(|(s, _)| *s > LINK_WEIGHT));
}

#[tokio::test]
async fn auto_and_user_entries_never_gain_provenance_bonus() {
    let (_dir, store) = temp_store();
    let mut hit = entry("u1", "cobalt user preference", "user");
    hit.topic_key = Some("user:db-port".to_string());
    let mut other = entry("u2", "redis preference", "user");
    other.topic_key = Some("user:db-port".to_string());
    store.seed_for_tests(hit).await;
    store.seed_for_tests(other).await;
    store
        .seed_for_tests(entry("a1", "redis auto note", "auto"))
        .await;

    let res = store
        .search_scored_with_links("cobalt", None, false, 5)
        .await;
    assert_eq!(ids(&res), vec!["u1"]);
    assert!(res.linked.is_empty());
}

#[tokio::test]
async fn auto_entry_with_provenance_shaped_topic_key_is_never_linked() {
    let (_dir, store) = temp_store();
    let base = "deliverable:urn:kervan:artifact:proj:rfc.md";
    let mut spoof = entry("a1", "unrelated auto note", "auto");
    spoof.topic_key = Some(base.to_string());
    for e in [
        entry("d1", "cobalt decision", &format!("{base}:#1")),
        spoof,
        entry("d2", "sibling decision", &format!("{base}:#2")),
    ] {
        store.seed_for_tests(e).await;
    }

    let res = store
        .search_scored_with_links("cobalt", None, false, 5)
        .await;
    assert_eq!(ids(&res), vec!["d1", "d2"]);
    assert_eq!(res.linked, vec!["d2"]);
}

#[tokio::test]
async fn incident_and_evolution_siblings_are_linked() {
    let (_dir, store) = temp_store();
    for e in [
        entry("i1", "db-down detected", "incident:db-down"),
        entry("i2", "cobalt db-down mitigation", "incident:db-down"),
        entry("e1", "skill bumped", "evolution:ev-42"),
        entry("e2", "cobalt skill tuned", "evolution:ev-42"),
    ] {
        store.seed_for_tests(e).await;
    }

    let res = store
        .search_scored_with_links("cobalt", None, false, 5)
        .await;
    assert_eq!(res.linked, vec!["e1", "i1"]);
}

#[tokio::test]
async fn no_hit_query_abstains_with_empty_linked() {
    let (_dir, store) = temp_store();
    for e in [
        entry("d1", "decision one", "deliverable:urn:x:#1"),
        entry("d2", "decision two", "deliverable:urn:x:#2"),
    ] {
        store.seed_for_tests(e).await;
    }

    let res = store
        .search_scored_with_links("nonexistent", None, false, 5)
        .await;
    assert!(res.entries.is_empty());
    assert!(res.linked.is_empty());

    let empty = store.search_scored_with_links("   ", None, false, 5).await;
    assert!(empty.entries.is_empty());
    assert!(empty.linked.is_empty());
}

#[test]
fn link_weight_is_documented_small_constant() {
    assert!((LINK_WEIGHT - 0.1).abs() < 1e-9);
}

#[tokio::test]
async fn hits_always_outrank_linked_neighbors_even_with_lower_scores() {
    let (_dir, store) = temp_store();
    let base = "deliverable:urn:kervan:artifact:proj:rfc.md";
    // Every keyword hit scores 1/20 = 0.05 (importance 0.0), below LINK_WEIGHT.
    let mut hit = entry("hit", "cobalt", &format!("{base}:#1"));
    hit.importance = 0.0;
    store.seed_for_tests(hit).await;
    for i in 0..19 {
        let mut e = entry(&format!("h{i:02}"), "cobalt", "auto");
        e.importance = 0.0;
        store.seed_for_tests(e).await;
    }
    for (id, idx) in [("n1", 2), ("n2", 3), ("n3", 4)] {
        let e = entry(id, "unrelated sibling", &format!("{base}:#{idx}"));
        store.seed_for_tests(e).await;
    }
    let diluted = format!(
        "cobalt {}",
        (0..19)
            .map(|i| format!("w{i:02}"))
            .collect::<Vec<_>>()
            .join(" ")
    );

    let tight = store
        .search_scored_with_links(&diluted, None, false, 5)
        .await;
    assert_eq!(tight.entries.len(), 5);
    assert!(
        tight.entries[0].0 < LINK_WEIGHT,
        "hit score below link weight"
    );
    assert!(tight.linked.is_empty(), "neighbors never displace hits");

    let wide = store
        .search_scored_with_links(&diluted, None, false, 25)
        .await;
    assert_eq!(wide.entries.len(), 23);
    assert_eq!(wide.linked, vec!["n1", "n2", "n3"]);
    assert!(
        wide.entries[20].0 > wide.entries[19].0,
        "neighbor's higher score still ranks after every keyword hit"
    );
}

#[tokio::test]
async fn category_filter_applies_to_linked_neighbors() {
    let (_dir, store) = temp_store();
    let base = "deliverable:urn:kervan:artifact:proj:rfc.md";
    let mut hit = entry("d1", "cobalt decision", &format!("{base}:#1"));
    hit.category = MemoryCategory::Decision;
    let mut sibling = entry("d2", "other sibling", &format!("{base}:#2"));
    sibling.category = MemoryCategory::Fact;
    store.seed_for_tests(hit).await;
    store.seed_for_tests(sibling).await;

    let res = store
        .search_scored_with_links("cobalt", Some(MemoryCategory::Decision), false, 5)
        .await;
    assert_eq!(ids(&res), vec!["d1"]);
    assert!(res.linked.is_empty());
}

#[tokio::test]
async fn load_path_normalizes_provenance_for_link_expansion() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    let rows = [
        r#"{"id":"d1","content":"decision one","category":"decision","created_at":"2026-01-01T00:00:00+00:00","source":"deliverable:artifact:local:proj-rfc.md:#1","importance":0.5,"recall_count":0,"last_recalled_at":null,"archived":false}"#,
        r#"{"id":"d2","content":"cobalt decision two","category":"decision","created_at":"2026-01-01T00:00:00+00:00","source":"deliverable:artifact:local:proj-rfc.md:#2","importance":0.5,"recall_count":0,"last_recalled_at":null,"archived":false}"#,
    ];
    std::fs::write(&path, format!("{}\n", rows.join("\n"))).unwrap();

    let store = MemoryStore::load_with_path(path);
    let res = store
        .search_scored_with_links("cobalt", None, false, 5)
        .await;
    assert_eq!(ids(&res), vec!["d2", "d1"]);
    assert_eq!(res.linked, vec!["d1"]);
}
