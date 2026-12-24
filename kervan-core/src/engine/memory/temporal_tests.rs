use super::*;

fn bare(id: &str, source: &str) -> MemoryEntry {
    MemoryEntry {
        id: id.to_string(),
        source: source.to_string(),
        ..MemoryEntry::default()
    }
}

#[test]
fn derive_topic_key_table() {
    // deliverable:<urn> is its own topic; the extractor's sub-index suffix
    // (:#1, :#2, … for several decisions from one deliverable) is stripped
    // so those decisions share one topic/supersede chain.
    assert_eq!(
        derive_topic_key("deliverable:urn:kervan:artifact:proj:rfc-001.md"),
        Some("deliverable:urn:kervan:artifact:proj:rfc-001.md".to_string())
    );
    assert_eq!(
        derive_topic_key("deliverable:urn:kervan:artifact:proj:rfc-001.md:#2"),
        Some("deliverable:urn:kervan:artifact:proj:rfc-001.md".to_string())
    );
    assert_eq!(
        derive_topic_key("deliverable:urn:kervan:artifact:proj:rfc-001.md:#12"),
        Some("deliverable:urn:kervan:artifact:proj:rfc-001.md".to_string())
    );
    // A non-numeric :# tail is part of the URN, not a sub-index.
    assert_eq!(
        derive_topic_key("deliverable:urn:kervan:artifact:proj:spec:#abc"),
        Some("deliverable:urn:kervan:artifact:proj:spec:#abc".to_string())
    );
    assert_eq!(derive_topic_key("deliverable:"), None);

    // incident:<key> keeps the whole dedup key as the topic.
    assert_eq!(
        derive_topic_key("incident:urn:a:urn:b:0123abcd"),
        Some("incident:urn:a:urn:b:0123abcd".to_string())
    );
    assert_eq!(derive_topic_key("incident:"), None);

    // Unstructured sources derive nothing; an explicit topic_key such as
    // "user:model-provider" is a writer choice, never a derivation.
    assert_eq!(derive_topic_key("auto"), None);
    assert_eq!(derive_topic_key("user"), None);
    assert_eq!(derive_topic_key("user:model-provider"), None);
    assert_eq!(derive_topic_key(""), None);
}

#[test]
fn is_active_boundary_and_formats() {
    let now = "2026-06-01T12:00:00Z";
    let mut e = bare("a1", "auto");
    assert!(is_active(&e, now), "no valid_until is active");

    e.valid_until = Some("2999-01-01T00:00:00Z".to_string());
    assert!(is_active(&e, now), "future valid_until is active");

    e.valid_until = Some(now.to_string());
    assert!(is_active(&e, now), "valid_until == now is still active");

    // The same instant written with an offset compares equal, not lesser.
    e.valid_until = Some("2026-06-01T14:00:00+02:00".to_string());
    assert!(is_active(&e, now));

    e.valid_until = Some("2026-06-01T11:59:59Z".to_string());
    assert!(!is_active(&e, now), "past valid_until is closed");

    e.valid_until = Some(String::new());
    assert!(is_active(&e, now), "empty valid_until counts as unset");
}

#[test]
fn effective_valid_from_falls_back_to_created_at() {
    let mut e = bare("a1", "auto");
    e.created_at = "2026-01-01T00:00:00Z".to_string();
    assert_eq!(effective_valid_from(&e), "2026-01-01T00:00:00Z");
    e.valid_from = "2026-02-01T00:00:00Z".to_string();
    assert_eq!(effective_valid_from(&e), "2026-02-01T00:00:00Z");
}

#[test]
fn supersede_pair_closes_and_links_both_directions() {
    let now = "2026-06-01T12:00:00Z";
    let mut prev = bare("prev0001", "deliverable:urn:kervan:artifact:p:rfc.md:#1");
    let mut succ = bare("succ0002", "deliverable:urn:kervan:artifact:p:rfc.md:#2");
    supersede(&mut prev, &mut succ, now);

    assert_eq!(prev.valid_until.as_deref(), Some(now));
    assert_eq!(prev.superseded_by.as_deref(), Some("succ0002"));
    assert_eq!(
        prev.topic_key.as_deref(),
        Some("deliverable:urn:kervan:artifact:p:rfc.md")
    );
    assert_eq!(succ.supersedes.as_deref(), Some("prev0001"));
    assert_eq!(succ.valid_from, now, "empty valid_from is stamped");
    assert_eq!(succ.topic_key, prev.topic_key);
    // valid_until is an inclusive end: still active at the exact close
    // instant, closed from the next second on.
    assert!(is_active(&prev, now));
    assert!(!is_active(&prev, "2026-06-01T12:00:01Z"));
    assert!(is_active(&succ, now));
}

#[test]
fn supersede_successor_inherits_predecessor_topic() {
    // An unstructured successor source still lands on the predecessor's
    // topic, so the chain stays groupable.
    let now = "2026-06-01T12:00:00Z";
    let mut prev = bare("prev0001", "incident:key-1");
    let mut succ = bare("succ0002", "auto");
    supersede(&mut prev, &mut succ, now);
    assert_eq!(succ.topic_key.as_deref(), Some("incident:key-1"));
}

#[test]
fn close_and_link_slice_mutates_only_on_match() {
    let now = "2026-06-01T12:00:00Z";
    let mut entries = vec![bare("prev0001", "auto"), bare("succ0002", "auto")];
    let before: Vec<String> = entries
        .iter()
        .map(|e| serde_json::to_string(e).unwrap())
        .collect();

    assert!(!close_and_link(&mut entries, "prev0001", "missing0", now));
    assert!(!close_and_link(&mut entries, "prev0001", "prev0001", now));
    let after: Vec<String> = entries
        .iter()
        .map(|e| serde_json::to_string(e).unwrap())
        .collect();
    assert_eq!(after, before, "a refused link must not mutate");

    // Successor listed before predecessor exercises the split path.
    let mut reversed = vec![bare("succ0002", "auto"), bare("prev0001", "auto")];
    assert!(close_and_link(&mut reversed, "prev0001", "succ0002", now));
    assert_eq!(reversed[1].superseded_by.as_deref(), Some("succ0002"));
    assert_eq!(reversed[0].supersedes.as_deref(), Some("prev0001"));
}

#[test]
fn new_entry_populates_temporal_defaults() {
    let e = new_entry(
        "fact".to_string(),
        MemoryCategory::Fact,
        "deliverable:urn:kervan:artifact:p:rfc.md:#3".to_string(),
        7.5,
    );
    assert_eq!(
        e.topic_key.as_deref(),
        Some("deliverable:urn:kervan:artifact:p:rfc.md")
    );
    assert_eq!(e.valid_from, e.created_at);
    assert!(e.valid_until.is_none());
    assert!(e.supersedes.is_none() && e.superseded_by.is_none());
    assert!(
        (e.importance - 1.0).abs() < f64::EPSILON,
        "importance clamps"
    );
    assert_eq!(e.id.len(), 8);
}

#[test]
fn serde_old_rows_default_and_new_rows_round_trip() {
    // Pre-#1361 row: no temporal fields at all.
    let old = r#"{"id":"old00001","content":"c","category":"fact","created_at":"2026-01-01T00:00:00Z","source":"auto","importance":0.5,"recall_count":0,"last_recalled_at":null,"archived":false}"#;
    let parsed: MemoryEntry = serde_json::from_str(old).unwrap();
    assert!(parsed.topic_key.is_none());
    assert_eq!(parsed.valid_from, "");
    assert!(parsed.valid_until.is_none());
    assert!(parsed.supersedes.is_none() && parsed.superseded_by.is_none());

    // New row: every temporal field survives a round trip.
    let mut e = bare("new00001", "incident:k");
    e.topic_key = Some("incident:k".to_string());
    e.valid_from = "2026-01-01T00:00:00Z".to_string();
    e.valid_until = Some("2026-06-01T00:00:00Z".to_string());
    e.supersedes = Some("prev0001".to_string());
    e.superseded_by = Some("succ0002".to_string());
    let json = serde_json::to_string(&e).unwrap();
    let back: MemoryEntry = serde_json::from_str(&json).unwrap();
    assert_eq!(back.topic_key, e.topic_key);
    assert_eq!(back.valid_from, e.valid_from);
    assert_eq!(back.valid_until, e.valid_until);
    assert_eq!(back.supersedes, e.supersedes);
    assert_eq!(back.superseded_by, e.superseded_by);
}
