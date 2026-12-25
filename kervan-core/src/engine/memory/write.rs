//! Write-side topic policy for memory writes (#1362).
//!
//! Writes are keyed by `(topic_key, category)` within a store. A write
//! carrying a topic either no-ops (an active entry with the same topic,
//! category and content already exists), supersedes the active entries
//! for that topic (appending a new version and closing the previous
//! ones), or — under the `manual` policy — appends without closing
//! anything. Writes without a topic keep the legacy behavior: append
//! with exact-content dedup only.
//!
//! Supersede *closing* is gated by `memory.temporal_enabled` (#1361):
//! with it off, validity fields are persisted but not enforced, so
//! closing an entry would leave two visible versions in every read
//! path. Structured sources (deliverable decisions, incidents) fall
//! back to the legacy in-place update in that configuration, and the
//! `assist` policy degrades to `manual` for model/operator writes.

use serde::{Deserialize, Serialize};

use super::temporal::{derive_topic_key, is_open};
use super::{MemoryCategory, MemoryEntry};

/// Whether model/operator writes may supersede the active entry for a
/// topic. Structured sources (deliverable decisions, incidents) always
/// use topic semantics; this policy only governs `MemoryTool` and the
/// `memoryAdd` IPC writes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MemoryWritePolicy {
    /// Topic is stored, but model/operator writes never close the
    /// previous version — a changed write appends alongside it.
    #[default]
    Manual,
    /// A changed write for an existing topic supersedes the previous
    /// active entry (requires `temporal_enabled`; see module docs).
    Assist,
}

impl MemoryWritePolicy {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Assist => "assist",
        }
    }
}

/// Outcome of one store write, as reported to callers and recorded in
/// the audit trail (`memory_audit.jsonl`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteOutcomeKind {
    /// A new entry was appended and persisted.
    Created,
    /// An active entry with the same topic/category/content already
    /// existed; nothing was written.
    Noop,
    /// A new entry was appended and the previous active entry for the
    /// topic was closed (`valid_until` + `superseded_by`).
    Superseded,
    /// Legacy in-place update of an existing entry (structured sources
    /// with `temporal_enabled` off; no history is kept).
    Updated,
    /// The write was refused before persistence (content validation or
    /// a degraded store).
    Rejected,
}

impl WriteOutcomeKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Noop => "noop",
            Self::Superseded => "superseded",
            Self::Updated => "updated",
            Self::Rejected => "rejected",
        }
    }
}

/// Normalize a caller-supplied topic key: surrounding whitespace is
/// trimmed and an empty key means "no topic".
pub fn normalize_topic_key(topic_key: Option<String>) -> Option<String> {
    topic_key.and_then(|t| {
        let trimmed = t.trim().to_string();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    })
}

/// The topic a write is keyed by: the caller's explicit key when
/// present, else the topic derived from a structured `source`
/// (`deliverable:` / `incident:` prefixes, see
/// [`derive_topic_key`]). Unstructured sources (`auto`, `user`) with
/// no explicit key stay topicless.
pub fn effective_topic_key(explicit: Option<&str>, source: &str) -> Option<String> {
    match explicit.and_then(|t| {
        let trimmed = t.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    }) {
        Some(topic) => Some(topic),
        None => derive_topic_key(source),
    }
}

/// Whether a write may close the previous active entry for its topic
/// and append a successor. Structured sources supersede whenever
/// temporal filtering is enabled; model/operator writes additionally
/// require the `assist` policy.
pub fn supersede_allowed(
    policy: MemoryWritePolicy,
    temporal_enabled: bool,
    structured: bool,
) -> bool {
    temporal_enabled && (structured || policy == MemoryWritePolicy::Assist)
}

/// Active entries a topic write competes with: same category, open
/// validity window, not archived, and matching the topic — either by
/// stored `topic_key`, or (structured writes only) by exact `source`.
/// The source clause catches rows loaded before #1362 whose stored
/// topic was derived with the deliverable sub-index stripped, and
/// keeps distinct deliverable decisions (`:#1`, `:#2`, …) apart: each
/// decision's full source is its write topic, so one decision never
/// supersedes its sibling.
pub fn active_topic_candidates<'a>(
    entries: &'a [MemoryEntry],
    topic: &str,
    category: &MemoryCategory,
    structured_source: Option<&str>,
) -> Vec<&'a MemoryEntry> {
    entries
        .iter()
        .filter(|e| {
            !e.archived
                && is_open(e)
                && e.category == *category
                && (e.topic_key.as_deref() == Some(topic)
                    || structured_source == Some(e.source.as_str()))
        })
        .collect()
}

#[cfg(test)]
#[path = "write_tests.rs"]
mod tests;
