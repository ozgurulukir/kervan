//! Pure write-policy helpers (#1362): topic normalization/effective
//! key resolution, the supersede gating matrix, and active-candidate
//! matching (topic clause, structured-source clause, category and
//! validity filters).

use super::*;
use crate::engine::memory::MemoryEntry;

fn entry(id: &str, content: &str, category: MemoryCategory) -> MemoryEntry {
    let mut e = MemoryEntry::new(content.to_string(), category, "test".to_string(), 0.5);
    e.id = id.to_string();
    e
}

#[test]
fn normalize_topic_key_trims_and_drops_empty() {
    assert_eq!(normalize_topic_key(None), None);
    assert_eq!(normalize_topic_key(Some(String::new())), None);
    assert_eq!(normalize_topic_key(Some("   ".to_string())), None);
    assert_eq!(
        normalize_topic_key(Some("  user:model-provider  ".to_string())),
        Some("user:model-provider".to_string())
    );
}

#[test]
fn effective_topic_key_prefers_explicit_then_derived() {
    // Explicit wins over a structured source.
    assert_eq!(
        effective_topic_key(Some("user:db-port"), "deliverable:urn:x"),
        Some("user:db-port".to_string())
    );
    // An empty explicit key falls back to the derived topic.
    assert_eq!(
        effective_topic_key(Some("  "), "incident:db-down"),
        Some("incident:db-down".to_string())
    );
    assert_eq!(
        effective_topic_key(None, "deliverable:artifact:local:proj-a.md:#2"),
        Some("deliverable:artifact:local:proj-a.md".to_string()),
        "deliverable sub-index is stripped by derivation"
    );
    assert_eq!(
        effective_topic_key(None, "incident:db-down"),
        Some("incident:db-down".to_string())
    );
    assert_eq!(effective_topic_key(None, "auto"), None);
    assert_eq!(effective_topic_key(None, "user"), None);
}

#[test]
fn supersede_allowed_matrix() {
    use MemoryWritePolicy::*;
    // Structured sources supersede whenever temporal filtering is on,
    // under either policy.
    assert!(supersede_allowed(Manual, true, true));
    assert!(supersede_allowed(Assist, true, true));
    assert!(!supersede_allowed(Manual, false, true));
    assert!(!supersede_allowed(Assist, false, true));
    // Model/operator writes need assist AND temporal.
    assert!(supersede_allowed(Assist, true, false));
    assert!(!supersede_allowed(Assist, false, false));
    assert!(!supersede_allowed(Manual, true, false));
    assert!(!supersede_allowed(Manual, false, false));
}

#[test]
fn write_policy_serializes_lowercase_with_manual_default() {
    assert_eq!(
        serde_json::to_string(&MemoryWritePolicy::Manual).unwrap(),
        "\"manual\""
    );
    assert_eq!(
        serde_json::to_string(&MemoryWritePolicy::Assist).unwrap(),
        "\"assist\""
    );
    assert_eq!(
        serde_json::from_str::<MemoryWritePolicy>("\"assist\"").unwrap(),
        MemoryWritePolicy::Assist
    );
    assert_eq!(MemoryWritePolicy::default(), MemoryWritePolicy::Manual);
    let config: crate::engine::memory::DecayConfig = serde_json::from_str("{}").unwrap();
    assert_eq!(config.write_policy, MemoryWritePolicy::Manual);
    let config: crate::engine::memory::DecayConfig =
        serde_json::from_str(r#"{"write_policy":"assist"}"#).unwrap();
    assert_eq!(config.write_policy, MemoryWritePolicy::Assist);
}

#[test]
fn active_candidates_match_topic_category_and_open_window() {
    let mut active = entry("a1", "port 5433", MemoryCategory::Fact);
    active.topic_key = Some("user:db-port".to_string());
    let mut wrong_category = entry("a2", "port 5433", MemoryCategory::Preference);
    wrong_category.topic_key = Some("user:db-port".to_string());
    let mut closed = entry("a3", "port 5432", MemoryCategory::Fact);
    closed.topic_key = Some("user:db-port".to_string());
    closed.valid_until = Some("2020-01-01T00:00:00+00:00".to_string());
    let mut archived = entry("a4", "port 5431", MemoryCategory::Fact);
    archived.topic_key = Some("user:db-port".to_string());
    archived.archived = true;
    let mut other_topic = entry("a5", "port 5430", MemoryCategory::Fact);
    other_topic.topic_key = Some("user:other".to_string());

    let entries = vec![active, wrong_category, closed, archived, other_topic];
    let got = active_topic_candidates(&entries, "user:db-port", &MemoryCategory::Fact, None, true);
    assert_eq!(
        got.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
        vec!["a1"],
        "only the open, unarchived, same-category topic match is a candidate"
    );
}

#[test]
fn active_candidates_structured_source_clause_catches_legacy_rows() {
    // A pre-#1362 deliverable row: stored topic has the sub-index
    // stripped (load derivation), source keeps it.
    let mut legacy = entry("d1", "decision one", MemoryCategory::Decision);
    legacy.source = "deliverable:artifact:local:proj-a.md:#1".to_string();
    legacy.topic_key = Some("deliverable:artifact:local:proj-a.md".to_string());
    // The sibling decision from the same deliverable.
    let mut sibling = entry("d2", "decision two", MemoryCategory::Decision);
    sibling.source = "deliverable:artifact:local:proj-a.md:#2".to_string();
    sibling.topic_key = Some("deliverable:artifact:local:proj-a.md:#2".to_string());

    let entries = vec![legacy, sibling];
    let got = active_topic_candidates(
        &entries,
        "deliverable:artifact:local:proj-a.md:#1",
        &MemoryCategory::Decision,
        Some("deliverable:artifact:local:proj-a.md:#1"),
        true,
    );
    assert_eq!(
        got.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
        vec!["d1"],
        "the #1 write supersedes the legacy #1 row, never its #2 sibling"
    );

    // Without the structured-source clause (operator writes), the
    // stripped legacy topic does not match the full-source topic.
    let got = active_topic_candidates(
        &entries,
        "deliverable:artifact:local:proj-a.md:#1",
        &MemoryCategory::Decision,
        None,
        true,
    );
    assert!(got.is_empty());
}

#[test]
fn active_candidates_include_closed_rows_when_temporal_off() {
    // With temporal filtering off, closed rows are still visible to
    // reads, so a topic rewrite identical to a closed row must no-op
    // against it instead of appending a duplicate (#1362 review).
    let mut closed = entry("c1", "port 5432", MemoryCategory::Fact);
    closed.topic_key = Some("user:db-port".to_string());
    closed.valid_until = Some("2020-01-01T00:00:00+00:00".to_string());
    let entries = vec![closed];

    let got = active_topic_candidates(&entries, "user:db-port", &MemoryCategory::Fact, None, false);
    assert_eq!(
        got.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
        vec!["c1"],
        "temporal off: the closed-but-visible row is a candidate"
    );
    let got = active_topic_candidates(&entries, "user:db-port", &MemoryCategory::Fact, None, true);
    assert!(got.is_empty(), "temporal on: closed rows never compete");
}

#[test]
fn validate_topic_key_applies_content_scan_and_caps() {
    assert!(validate_topic_key("user:db-port").is_ok());
    assert!(validate_topic_key("deliverable:artifact:local:proj-a.md:#1").is_ok());
    // Credential-shaped topics are refused by the same scan as content.
    assert!(validate_topic_key("sk-123456789012345678901234567890").is_err());
    // Invisible Unicode and control characters are refused.
    assert!(validate_topic_key("user:db\u{200b}port").is_err());
    assert!(validate_topic_key("user:db\nport").is_err());
    // Length cap bounds whole-file-rewrite bloat.
    let too_long = "t".repeat(MAX_TOPIC_KEY_CHARS + 1);
    assert!(validate_topic_key(&too_long).is_err());
    assert!(validate_topic_key(&"t".repeat(MAX_TOPIC_KEY_CHARS)).is_ok());
}
