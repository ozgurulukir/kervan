//! Bi-temporal validity helpers for [`MemoryEntry`] (#1361).
//!
//! When a fact changes, a future write-side change will *close* the old row
//! (`valid_until` set, `superseded_by` pointing at its successor) instead of
//! overwriting it in place or leaving both active. Validity is orthogonal to the
//! `archived` flag — an entry can be superseded, archived, both, or
//! neither — and archive/restore flows never touch these fields, so
//! restoring a superseded entry does not resurrect it as active.
//!
//! Read paths gate on `DecayConfig::temporal_enabled` (default false):
//! while disabled, validity fields are persisted but not enforced and
//! every read behaves exactly as before these fields existed. The
//! write-side decisions that close/link entries live in `store_write.rs`
//! (#1362) and call the pure helpers here under the store's persist
//! lock (snapshot-rewrite + degraded-refusal discipline).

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
/// unset or not yet past. Unparseable validity timestamps fail closed
/// (the entry is hidden), so a malformed `valid_until` cannot leak a
/// closed version. The `archived` flag is not consulted — superseded
/// and archived are orthogonal axes.
pub fn is_active(entry: &MemoryEntry, now_iso: &str) -> bool {
    let Ok(now) = chrono::DateTime::parse_from_rfc3339(now_iso) else {
        return false;
    };
    let from = effective_valid_from(entry);
    if !from.is_empty() {
        match chrono::DateTime::parse_from_rfc3339(from) {
            Ok(start) if start <= now => {}
            _ => return false,
        }
    }
    match entry.valid_until.as_deref() {
        None | Some("") => true,
        Some(until) => chrono::DateTime::parse_from_rfc3339(until)
            .map(|end| end >= now)
            .unwrap_or(false),
    }
}

/// Whether `entry` has an open validity window (`valid_until` unset or
/// empty), regardless of the current instant. Write-side supersede
/// targets are open entries; a closed entry is never closed twice.
pub fn is_open(entry: &MemoryEntry) -> bool {
    entry.valid_until.as_deref().is_none_or(|v| v.is_empty())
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
/// successor. The one repair case: a legacy row carrying `superseded_by`
/// but no `valid_until` still reads as open (visibility keys on
/// `valid_until`), so stamp the close instant now while keeping the
/// original successor link. Returns whether this call closed the entry.
pub fn close_entry(entry: &mut MemoryEntry, successor_id: &str, now_iso: &str) -> bool {
    if entry.superseded_by.is_some() {
        if entry.valid_until.as_deref().is_none_or(|v| v.is_empty()) {
            entry.valid_until = Some(now_iso.to_string());
            return true;
        }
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
/// coincide, the predecessor was already closed, or the successor is
/// already closed / linked to a predecessor.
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
    if entries[succ_idx].valid_until.is_some() || entries[succ_idx].supersedes.is_some() {
        return false;
    }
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

#[cfg(test)]
#[path = "temporal_tests.rs"]
mod tests;
