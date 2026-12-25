//! Unit tests for `engine::memory::temporal` (#1361).

use super::*;

fn entry(id: &str) -> MemoryEntry {
    let mut e = MemoryEntry::new(
        format!("content {id}"),
        MemoryCategory::Fact,
        "test".to_string(),
        0.5,
    );
    e.id = id.to_string();
    e.created_at = "2026-01-01T00:00:00+00:00".to_string();
    e
}

#[test]
fn derive_topic_key_table() {
    let cases: &[(&str, Option<&str>)] = &[
        (
            "deliverable:artifact:local:proj-agent-doc.md",
            Some("deliverable:artifact:local:proj-agent-doc.md"),
        ),
        // Sub-index suffix stripped: one topic per deliverable revision.
        (
            "deliverable:artifact:local:proj-agent-doc.md:#2",
            Some("deliverable:artifact:local:proj-agent-doc.md"),
        ),
        (
            "deliverable:artifact:local:proj-agent-doc.md:#12",
            Some("deliverable:artifact:local:proj-agent-doc.md"),
        ),
        // A non-numeric `:#…` tail is part of the urn, not a sub-index.
        (
            "deliverable:artifact:local:proj-agent-doc.md:#x",
            Some("deliverable:artifact:local:proj-agent-doc.md:#x"),
        ),
        ("incident:db-down", Some("incident:db-down")),
        ("auto", None),
        ("user", None),
        ("test", None),
        ("", None),
        ("deliverable:", None),
        ("incident:", None),
    ];
    for (source, expected) in cases {
        assert_eq!(
            derive_topic_key(source).as_deref(),
            *expected,
            "source {source:?}"
        );
    }
}

#[test]
fn is_active_validity_window() {
    let now = "2026-06-01T00:00:00+00:00";
    let mut e = entry("e1");
    assert!(is_active(&e, now), "open window is active");

    e.valid_until = Some("2026-05-31T23:59:59+00:00".to_string());
    assert!(!is_active(&e, now), "closed in the past is inactive");

    e.valid_until = Some(now.to_string());
    assert!(is_active(&e, now), "valid_until == now is still active");

    e.valid_until = Some("2026-06-01T00:00:01+00:00".to_string());
    assert!(is_active(&e, now), "valid_until in the future is active");

    // Offset-aware comparison: 01:00+02:00 is 23:00Z the day before.
    e.valid_until = Some("2026-06-01T01:00:00+02:00".to_string());
    assert!(!is_active(&e, now), "offset must be honored, not lexed");

    e.valid_until = None;
    e.valid_from = "2026-06-02T00:00:00+00:00".to_string();
    assert!(!is_active(&e, now), "not yet valid is inactive");

    // Empty valid_from falls back to created_at.
    e.valid_from = String::new();
    e.created_at = "2027-01-01T00:00:00+00:00".to_string();
    assert!(!is_active(&e, now), "future created_at is not yet valid");
}

#[test]
fn is_active_fails_closed_on_malformed_timestamps() {
    let now = "2026-06-01T00:00:00+00:00";
    let mut e = entry("m1");

    // A legacy non-RFC3339 valid_until must not be lexed into "active".
    e.valid_until = Some("2026-06-01 12:00:00".to_string());
    assert!(!is_active(&e, now), "unparseable valid_until hides entry");

    e.valid_until = None;
    e.valid_from = "2026-06-01 12:00:00".to_string();
    assert!(!is_active(&e, now), "unparseable valid_from hides entry");

    e.valid_from = String::new();
    assert!(
        !is_active(&e, "not-a-timestamp"),
        "unparseable now hides entry"
    );
}

#[test]
fn is_visible_combines_archived_and_temporal_axes() {
    let now = "2026-06-01T00:00:00+00:00";
    let mut closed = entry("c1");
    closed.valid_until = Some("2020-01-01T00:00:00+00:00".to_string());
    assert!(
        is_visible(&closed, now, false),
        "disabled: validity ignored"
    );
    assert!(!is_visible(&closed, now, true), "enabled: closed hidden");

    let mut archived = entry("a1");
    archived.archived = true;
    assert!(!is_visible(&archived, now, false));
    assert!(!is_visible(&archived, now, true));
    // …but archived does not make an active entry temporally inactive.
    assert!(is_active(&archived, now));
}

#[test]
fn apply_supersede_closes_and_links_once() {
    let now = "2026-06-01T00:00:00+00:00";
    let mut entries = vec![entry("old1"), entry("new1")];
    assert!(apply_supersede(&mut entries, "old1", "new1", now));
    assert_eq!(entries[0].valid_until.as_deref(), Some(now));
    assert_eq!(entries[0].superseded_by.as_deref(), Some("new1"));
    assert_eq!(entries[1].supersedes.as_deref(), Some("old1"));
    assert_eq!(
        entries[1].valid_from, entries[1].created_at,
        "successor materializes valid_from from created_at"
    );

    // First close wins: a second supersede is a no-op.
    assert!(!apply_supersede(
        &mut entries,
        "old1",
        "new1",
        "2027-01-01T00:00:00+00:00"
    ));
    assert_eq!(entries[0].valid_until.as_deref(), Some(now));

    // Missing ids mutate nothing.
    let mut lone = vec![entry("solo1")];
    assert!(!apply_supersede(&mut lone, "solo1", "ghost1", now));
    assert!(!apply_supersede(&mut lone, "ghost1", "solo1", now));
    assert!(!apply_supersede(&mut lone, "solo1", "solo1", now));
    assert_eq!(lone[0].valid_until, None);
    assert_eq!(lone[0].superseded_by, None);
}

#[test]
fn apply_supersede_refuses_already_closed_successor() {
    let now = "2026-06-01T00:00:00+00:00";
    let mut entries = vec![entry("old1"), entry("new1")];
    entries[1].valid_until = Some("2025-01-01T00:00:00+00:00".to_string());
    assert!(!apply_supersede(&mut entries, "old1", "new1", now));
    assert_eq!(entries[0].valid_until, None);
    assert_eq!(entries[0].superseded_by, None);
    assert_eq!(entries[1].supersedes, None);

    // A successor already linked to another predecessor is not relinked.
    entries[1].valid_until = None;
    entries[1].supersedes = Some("other".to_string());
    assert!(!apply_supersede(&mut entries, "old1", "new1", now));
    assert_eq!(entries[0].valid_until, None);
    assert_eq!(entries[1].supersedes.as_deref(), Some("other"));
}

#[test]
fn close_entry_repairs_half_closed_legacy_row() {
    // A legacy row with `superseded_by` set but `valid_until` unset
    // still reads as open; closing it stamps the instant while keeping
    // the original successor link (first close still wins after that).
    let now = "2026-06-01T00:00:00+00:00";
    let mut e = entry("old1");
    e.superseded_by = Some("new1".to_string());
    assert!(close_entry(&mut e, "other", now));
    assert_eq!(e.valid_until.as_deref(), Some(now));
    assert_eq!(e.superseded_by.as_deref(), Some("new1"));
    assert!(!close_entry(&mut e, "other", "2027-01-01T00:00:00+00:00"));
    assert_eq!(e.valid_until.as_deref(), Some(now));
}

#[test]
fn normalize_loaded_entry_derives_only_when_missing() {
    let mut e = entry("n1");
    e.source = "incident:db-down".to_string();
    normalize_loaded_entry(&mut e);
    assert_eq!(e.topic_key.as_deref(), Some("incident:db-down"));

    // An explicit persisted key is never overwritten by derivation.
    e.topic_key = Some("pinned:topic".to_string());
    normalize_loaded_entry(&mut e);
    assert_eq!(e.topic_key.as_deref(), Some("pinned:topic"));
}
