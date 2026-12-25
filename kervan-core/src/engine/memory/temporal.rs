//! Bi-temporal validity helpers for [`MemoryEntry`] (#1361).
//!
//! When a fact changes, the old row is *closed* (`valid_until` set,
//! `superseded_by` pointing at its successor) instead of being overwritten
//! in place or left active forever. Validity is orthogonal to the
//! `archived` flag — an entry can be superseded, archived, both, or
//! neither — and archive/restore flows never touch these fields, so
//! restoring a superseded entry does not resurrect it as active.
//!
//! Read paths gate on `DecayConfig::temporal_enabled` (default false):
//! while disabled, validity fields are persisted but not enforced and
//! every read behaves exactly as before these fields existed. The
//! write-side decisions that close/link entries land separately; this
//! module owns the pure helpers they will call under the store's persist
//! lock (`store.rs` snapshot-rewrite + degraded-refusal discipline).

use std::cmp::Ordering;

use super::{MemoryCategory, MemoryEntry};

/// Derive the bi-temporal topic key from a structured `source` string.
///
/// Only two prefixes carry a topic:
/// - `deliverable:<urn>` → `deliverable:<urn>`, with a trailing sub-index
///   suffix `:#<digits>` (e.g. `deliverable:<urn>:#2`, the per-decision
///   index an extraction batch appends) stripped, so every decision parsed
///   from one deliverable revision shares one topic. A non-numeric `:#…`
///   tail is part of the urn and stays.
/// - `incident:<key>` → `incident:<key>` verbatim.
///
/// `auto`, `user`, and every other source have no topic (`None`), as do
/// empty rests (`deliverable:`, `incident:`).
pub fn derive_topic_key(source: &str) -> Option<String> {
    if let Some(rest) = source.strip_prefix("deliverable:") {
        if rest.is_empty() {
            return None;
        }
        let topic_rest = match rest.rfind(":#") {
            Some(idx)
                if !rest[idx + 2..].is_empty()
                    && rest[idx + 2..].chars().all(|c| c.is_ascii_digit()) =>
            {
                &rest[..idx]
            }
            _ => rest,
        };
        if topic_rest.is_empty() {
            None
        } else {
            Some(format!("deliverable:{topic_rest}"))
        }
    } else if let Some(rest) = source.strip_prefix("incident:") {
        if rest.is_empty() {
            None
        } else {
            Some(source.to_string())
        }
    } else {
        None
    }
}

/// Effective start of validity: the explicit `valid_from` when set, else
/// `created_at` (an empty `valid_from` means "valid since creation").
pub fn effective_valid_from(entry: &MemoryEntry) -> &str {
    if entry.valid_from.is_empty() {
        &entry.created_at
    } else {
        &entry.valid_from
    }
}

/// Whether `entry` is inside its validity window at `now_iso` (RFC3339):
/// `valid_from` (or `created_at`) not in the future, and `valid_until`
/// unset or not yet past. The `archived` flag is not consulted —
/// superseded and archived are orthogonal axes.
pub fn is_active(entry: &MemoryEntry, now_iso: &str) -> bool {
    let from = effective_valid_from(entry);
    if !from.is_empty() && cmp_iso(from, now_iso) == Ordering::Greater {
        return false;
    }
    match entry.valid_until.as_deref() {
        None | Some("") => true,
        Some(until) => cmp_iso(until, now_iso) != Ordering::Less,
    }
}

/// Whether a read path should show `entry` at `now_iso`: not archived,
/// and — only when temporal filtering is enabled — temporally active.
/// With filtering disabled this is exactly `!entry.archived`.
pub fn is_visible(entry: &MemoryEntry, now_iso: &str, temporal_enabled: bool) -> bool {
    !entry.archived && (!temporal_enabled || is_active(entry, now_iso))
}

/// Drop temporally closed entries when filtering is enabled; the identity
/// when disabled. The `archived` flag is left alone (orthogonal axis) —
/// this backs `MemoryStore::list`, which has never filtered archived rows.
pub fn filter_temporally_active(
    entries: Vec<MemoryEntry>,
    temporal_enabled: bool,
) -> Vec<MemoryEntry> {
    if !temporal_enabled {
        return entries;
    }
    let now_iso = chrono::Utc::now().to_rfc3339();
    entries
        .into_iter()
        .filter(|e| is_active(e, &now_iso))
        .collect()
}

/// Close `entry` at `now_iso`, linking it to its successor. First close
/// wins: an already-superseded entry keeps its original close instant and
/// successor. Returns whether this call closed the entry.
pub fn close_entry(entry: &mut MemoryEntry, successor_id: &str, now_iso: &str) -> bool {
    if entry.superseded_by.is_some() {
        return false;
    }
    entry.valid_until = Some(now_iso.to_string());
    entry.superseded_by = Some(successor_id.to_string());
    true
}

/// Link a successor back to the entry it supersedes, materializing
/// `valid_from` from `created_at` when unset so the chain's start instant
/// is explicit on the successor row.
pub fn link_successor(entry: &mut MemoryEntry, predecessor_id: &str) {
    entry.supersedes = Some(predecessor_id.to_string());
    if entry.valid_from.is_empty() {
        entry.valid_from = entry.created_at.clone();
    }
}

/// Close `predecessor_id` and link `successor_id` in one slice mutation.
/// Returns `false` without mutating when either id is absent, the ids
/// coincide, or the predecessor was already closed.
pub fn apply_supersede(
    entries: &mut [MemoryEntry],
    predecessor_id: &str,
    successor_id: &str,
    now_iso: &str,
) -> bool {
    if predecessor_id == successor_id {
        return false;
    }
    let Some(pred_idx) = entries.iter().position(|e| e.id == predecessor_id) else {
        return false;
    };
    let Some(succ_idx) = entries.iter().position(|e| e.id == successor_id) else {
        return false;
    };
    if !close_entry(&mut entries[pred_idx], successor_id, now_iso) {
        return false;
    }
    link_successor(&mut entries[succ_idx], predecessor_id);
    true
}

/// Fill a missing `topic_key` from `source` after a load. Loaders call
/// this per entry; it never rewrites the file — the derived key persists
/// at the next ordinary rewrite.
pub fn normalize_loaded_entry(entry: &mut MemoryEntry) {
    if entry.topic_key.is_none() {
        entry.topic_key = derive_topic_key(&entry.source);
    }
}

impl MemoryEntry {
    /// Mint a fresh entry: new id, `created_at` now, topic derived from
    /// `source`, validity window open (`valid_from` empty means
    /// `created_at`, `valid_until` unset). The single construction site
    /// for store writers, so temporal defaults cannot drift between the
    /// add and upsert paths. `importance` is clamped to `0.0..=1.0`.
    pub fn new(content: String, category: MemoryCategory, source: String, importance: f64) -> Self {
        let topic_key = derive_topic_key(&source);
        Self {
            id: uuid::Uuid::new_v4().to_string()[..8].to_string(),
            content,
            category,
            created_at: chrono::Utc::now().to_rfc3339(),
            source,
            topic_key,
            importance: importance.clamp(0.0, 1.0),
            recall_count: 0,
            last_recalled_at: None,
            archived: false,
            valid_from: String::new(),
            valid_until: None,
            supersedes: None,
            superseded_by: None,
        }
    }
}

/// Compare two ISO8601 timestamps as instants when both parse as RFC3339
/// (offset-aware), falling back to lexicographic order for legacy strings
/// that do not parse.
fn cmp_iso(a: &str, b: &str) -> Ordering {
    match (
        chrono::DateTime::parse_from_rfc3339(a),
        chrono::DateTime::parse_from_rfc3339(b),
    ) {
        (Ok(x), Ok(y)) => x.cmp(&y),
        _ => a.cmp(b),
    }
}

#[cfg(test)]
mod tests {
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
}
