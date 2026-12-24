//! Bi-temporal validity helpers for [`MemoryEntry`] (#1361).
//!
//! A memory fact can change over time. Instead of overwriting the old row in
//! place or leaving both versions active forever, a writer *closes* the
//! previous version (`valid_until` set, `superseded_by` linked to its
//! successor) and links the successor back (`supersedes`). Validity is
//! orthogonal to `archived`: an entry can be superseded, archived, both, or
//! neither, and archive/restore flows never touch these fields — restoring a
//! superseded entry therefore cannot resurrect it as active.
//!
//! This module owns the pure helpers (topic derivation, active check, the
//! close/link mutation, fresh-entry construction). It performs no I/O: a
//! writer that persists a close/link must do so under the store's persist
//! lock, refuse on a degraded store, and use the whole-file
//! snapshot-rewrite + rollback pattern in `store.rs`. Whether read paths
//! enforce validity at all is gated by `DecayConfig::temporal_enabled`
//! (default `false` = fields persisted but not enforced).

use super::{MemoryCategory, MemoryEntry};

/// Current time as an RFC3339 string — the `now` every read-path filter and
/// close/link mutation compares against.
pub fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339()
}

/// Derive the bi-temporal topic key from a structured `source` prefix.
///
/// - `deliverable:<urn>` → `deliverable:<urn>`. A trailing sub-index suffix
///   `:#<digits>` (minted by the decision extractor when one deliverable
///   yields several decisions, `extractor.rs`) is stripped: `#1`, `#2`, …
///   are distinct decisions *about the same deliverable*, so they share one
///   topic and one supersede chain. A non-numeric `:#…` tail is part of the
///   URN and kept.
/// - `incident:<key>` → `incident:<key>` (the whole dedup key is the topic).
/// - Anything else (`auto`, `user`, …) → `None`: unstructured sources carry
///   no derivable topic. Writers may still set `topic_key` explicitly
///   (e.g. `user:model-provider`); derivation never overwrites a set value.
pub fn derive_topic_key(source: &str) -> Option<String> {
    if let Some(rest) = source.strip_prefix("deliverable:") {
        if rest.is_empty() {
            return None;
        }
        let base = match rest.rfind(":#") {
            Some(idx)
                if idx > 0
                    && !rest[idx + 2..].is_empty()
                    && rest[idx + 2..].chars().all(|c| c.is_ascii_digit()) =>
            {
                &rest[..idx]
            }
            _ => rest,
        };
        (!base.is_empty()).then(|| format!("deliverable:{base}"))
    } else if let Some(rest) = source.strip_prefix("incident:") {
        (!rest.is_empty()).then(|| source.to_string())
    } else {
        None
    }
}

/// The instant an entry becomes valid: `valid_from`, or `created_at` when
/// `valid_from` is empty (the on-disk default for pre-#1361 rows).
pub fn effective_valid_from(entry: &MemoryEntry) -> &str {
    if entry.valid_from.is_empty() {
        &entry.created_at
    } else {
        &entry.valid_from
    }
}

/// Whether an entry is the active version at `now_iso`:
/// `valid_until.is_none() || valid_until >= now`.
///
/// Timestamps are compared as instants when both parse as RFC3339 (so equal
/// instants written with different offsets compare equal); an unparseable
/// value falls back to lexicographic comparison. An empty `valid_until`
/// counts as unset (active), matching the empty-`valid_from` convention.
pub fn is_active(entry: &MemoryEntry, now_iso: &str) -> bool {
    let Some(valid_until) = entry.valid_until.as_deref() else {
        return true;
    };
    if valid_until.is_empty() {
        return true;
    }
    match (
        chrono::DateTime::parse_from_rfc3339(valid_until),
        chrono::DateTime::parse_from_rfc3339(now_iso),
    ) {
        (Ok(until), Ok(now)) => until >= now,
        _ => valid_until >= now_iso,
    }
}

/// Close `entry` as superseded by `successor_id` at `now_iso`: sets
/// `valid_until` and `superseded_by`, deriving `topic_key` from `source`
/// when it is not already set.
pub fn close_entry(entry: &mut MemoryEntry, successor_id: &str, now_iso: &str) {
    if entry.topic_key.is_none() {
        entry.topic_key = derive_topic_key(&entry.source);
    }
    entry.valid_until = Some(now_iso.to_string());
    entry.superseded_by = Some(successor_id.to_string());
}

/// Link `entry` as the successor of `predecessor`: sets `supersedes`, stamps
/// `valid_from` when empty, and fills `topic_key` from the entry's own
/// source derivation, falling back to the predecessor's topic so a chain
/// stays on one topic even when the successor's source is unstructured.
pub fn link_successor(entry: &mut MemoryEntry, predecessor: &MemoryEntry, now_iso: &str) {
    if entry.topic_key.is_none() {
        entry.topic_key = derive_topic_key(&entry.source).or_else(|| predecessor.topic_key.clone());
    }
    if entry.valid_from.is_empty() {
        entry.valid_from = now_iso.to_string();
    }
    entry.supersedes = Some(predecessor.id.clone());
}

/// Close `previous` and link `successor` to it in one step (see
/// [`close_entry`] / [`link_successor`]). Pure in-memory mutation — the
/// caller owns locking, degraded-store refusal, and persistence.
pub fn supersede(previous: &mut MemoryEntry, successor: &mut MemoryEntry, now_iso: &str) {
    let successor_id = successor.id.clone();
    close_entry(previous, &successor_id, now_iso);
    link_successor(successor, previous, now_iso);
}

/// Close/link the pair identified by id inside an entries slice. Returns
/// `false` — without mutating anything — when either id is absent or both
/// ids are the same entry. This is the mutation a store writer calls under
/// the persist lock before its snapshot rewrite.
pub fn close_and_link(
    entries: &mut [MemoryEntry],
    previous_id: &str,
    successor_id: &str,
    now_iso: &str,
) -> bool {
    if previous_id == successor_id {
        return false;
    }
    let (Some(prev_pos), Some(succ_pos)) = (
        entries.iter().position(|e| e.id == previous_id),
        entries.iter().position(|e| e.id == successor_id),
    ) else {
        return false;
    };
    let (lo, hi) = if prev_pos < succ_pos {
        (prev_pos, succ_pos)
    } else {
        (succ_pos, prev_pos)
    };
    let (left, right) = entries.split_at_mut(hi);
    let (first, second) = (&mut left[lo], &mut right[0]);
    if prev_pos < succ_pos {
        supersede(first, second, now_iso);
    } else {
        supersede(second, first, now_iso);
    }
    true
}

/// A fresh entry with temporal defaults populated: `topic_key` derived from
/// `source`, `valid_from` = `created_at`, no validity end, no supersede
/// links. `importance` is clamped to `0.0..=1.0`. Used by every store
/// creation site so in-memory and on-disk rows agree from the first write.
pub fn new_entry(
    content: String,
    category: MemoryCategory,
    source: String,
    importance: f64,
) -> MemoryEntry {
    let created_at = now_iso();
    let topic_key = derive_topic_key(&source);
    MemoryEntry {
        id: uuid::Uuid::new_v4().to_string()[..8].to_string(),
        content,
        category,
        valid_from: created_at.clone(),
        created_at,
        source,
        importance: importance.clamp(0.0, 1.0),
        recall_count: 0,
        last_recalled_at: None,
        archived: false,
        topic_key,
        valid_until: None,
        supersedes: None,
        superseded_by: None,
    }
}

/// Defaults for struct-update syntax (`..Default::default()`) in fixtures:
/// empty identity/content, `Fact`, default importance, and unset temporal
/// fields (empty `valid_from` reads as `created_at`). Production creation
/// goes through [`new_entry`], never this impl.
impl Default for MemoryEntry {
    fn default() -> Self {
        Self {
            id: String::new(),
            content: String::new(),
            category: MemoryCategory::Fact,
            created_at: String::new(),
            source: String::new(),
            importance: super::store::DEFAULT_IMPORTANCE,
            recall_count: 0,
            last_recalled_at: None,
            archived: false,
            topic_key: None,
            valid_from: String::new(),
            valid_until: None,
            supersedes: None,
            superseded_by: None,
        }
    }
}

#[cfg(test)]
#[path = "temporal_tests.rs"]
mod tests;
