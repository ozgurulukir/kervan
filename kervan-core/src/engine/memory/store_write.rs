//! Topic-aware model/operator writes for [`MemoryStore`] (#1362);
//! structured upserts live in `store_upsert.rs`. Shared discipline:
//! `validate_memory_content` before persistence, mutations under the
//! `persist` lock (order persist → entries → file_path → audit) with
//! snapshot-rewrite rollback, topic writes refusing on a degraded
//! store, and every outcome recorded in `memory_audit.jsonl`.
//! Supersede closing requires `temporal_enabled` (#1361): with it
//! off, structured writes keep the legacy in-place update (see
//! `store_upsert.rs`) and `assist` degrades to `manual`, logged once
//! per store.

use super::store::{AddOutcome, MemoryCategory, MemoryEntry, MemoryError};
use super::temporal::is_open;
use super::write::{
    active_topic_candidates, effective_topic_key, supersede_allowed, validate_topic_key,
    MemoryWritePolicy, WriteOutcomeKind,
};
use crate::engine::security::validate_memory_content;

/// Audit context for one write: the topic/source/category every
/// outcome line for this write carries, so call sites stay one line.
pub(super) struct WriteAudit<'a> {
    store: &'a super::store::MemoryStore,
    topic: Option<String>,
    source: &'a str,
    category: &'a MemoryCategory,
}

impl<'a> WriteAudit<'a> {
    pub(super) fn new(
        store: &'a super::store::MemoryStore,
        topic: Option<String>,
        source: &'a str,
        category: &'a MemoryCategory,
    ) -> Self {
        Self {
            store,
            topic,
            source,
            category,
        }
    }

    pub(super) async fn log(&self, outcome: WriteOutcomeKind, entry_id: Option<String>) {
        self.store
            .audit(
                outcome,
                entry_id,
                self.topic.clone(),
                self.source,
                self.category,
            )
            .await;
    }
}

impl super::store::MemoryStore {
    /// Add a memory with an explicit importance score. Content must
    /// pass the memory security scan; an exact-content duplicate
    /// already in this store is idempotent (`created: false`). A
    /// topic derived from a structured `source` still applies (see
    /// [`Self::add_with_topic`]); a topicless append is allowed on a
    /// degraded store (see [`Self::add`] for the full policy).
    pub async fn add_with_importance(
        &self,
        content: String,
        category: MemoryCategory,
        source: String,
        importance: f64,
    ) -> Result<AddOutcome, MemoryError> {
        self.add_operator(content, category, source, importance, None)
            .await
    }

    /// Add a memory under an explicit topic key (#1362), keyed by
    /// `(topic_key, category)`: identical active content no-ops;
    /// changed content supersedes the previous active entry under
    /// `memory.write_policy = assist` with `temporal_enabled` on, and
    /// appends alongside it under `manual`. No usable topic keeps the
    /// legacy append + exact-content dedup. Topic-carrying writes
    /// refuse on a degraded store, and the topic key itself must pass
    /// the memory security scan (see `validate_topic_key`).
    pub async fn add_with_topic(
        &self,
        content: String,
        category: MemoryCategory,
        source: String,
        importance: f64,
        topic_key: Option<String>,
    ) -> Result<AddOutcome, MemoryError> {
        self.add_operator(content, category, source, importance, topic_key)
            .await
    }

    /// Model/operator write core. Never structured: these callers
    /// supersede only under the `assist` policy.
    async fn add_operator(
        &self,
        content: String,
        category: MemoryCategory,
        source: String,
        importance: f64,
        topic_key: Option<String>,
    ) -> Result<AddOutcome, MemoryError> {
        let topic = effective_topic_key(topic_key.as_deref(), &source);
        let audit = WriteAudit::new(self, topic.clone(), &source, &category);
        let config = self.decay_config();
        // Validation and every audit line run inside the persist lock,
        // so a concurrent `switch_project` cannot misfile a rejection
        // into the wrong project's audit trail.
        let _persist = self.persist.lock().await;
        // The topic is persisted verbatim in `memory.jsonl` and the
        // audit trail, so it passes the same security scan as content
        // (plus a length/control-char cap) before anything is stored.
        // A rejected topic is never written to the audit either.
        if let Some(t) = &topic {
            if let Err(reason) = validate_topic_key(t) {
                WriteAudit::new(self, None, &source, &category)
                    .log(WriteOutcomeKind::Rejected, None)
                    .await;
                return Err(MemoryError::Rejected(reason));
            }
        }
        if let Err(e) = validate_memory_content(&content) {
            audit.log(WriteOutcomeKind::Rejected, None).await;
            return Err(MemoryError::Rejected(e.to_string()));
        }

        // A topic write promises dedup/supersede against disk; a
        // degraded store cannot see the disk, so it refuses instead
        // of silently becoming a blind append (#1362, #667).
        if topic.is_some() {
            if let Err(e) = self.refuse_degraded_rewrite().await {
                audit.log(WriteOutcomeKind::Rejected, None).await;
                return Err(e);
            }
        }

        let (noop_entry, candidates) = {
            let entries = self.entries.lock().await;
            match &topic {
                Some(topic) => {
                    let cands = active_topic_candidates(
                        &entries,
                        topic,
                        &category,
                        None,
                        config.temporal_enabled,
                    );
                    let noop = cands
                        .iter()
                        .find(|e| e.content == content)
                        .map(|e| (*e).clone());
                    (noop, cands.into_iter().cloned().collect::<Vec<_>>())
                }
                None => (None, Vec::new()),
            }
        };
        if let Some(existing) = noop_entry {
            let id = existing.id.clone();
            audit.log(WriteOutcomeKind::Noop, Some(id)).await;
            return Ok(AddOutcome {
                entry: existing,
                created: false,
                kind: WriteOutcomeKind::Noop,
            });
        }

        if topic.is_none() {
            // Legacy exact-content dedup. With temporal filtering on,
            // a superseded entry is invisible to readers, so it must
            // not swallow a re-write of its content either.
            let existing = {
                let entries = self.entries.lock().await;
                entries
                    .iter()
                    .filter(|e| !e.archived && (!config.temporal_enabled || is_open(e)))
                    .find(|e| e.content == content)
                    .cloned()
            };
            if let Some(existing) = existing {
                let id = existing.id.clone();
                audit.log(WriteOutcomeKind::Noop, Some(id)).await;
                return Ok(AddOutcome {
                    entry: existing,
                    created: false,
                    kind: WriteOutcomeKind::Noop,
                });
            }
        }

        let mut entry = MemoryEntry::new(content, category.clone(), source.clone(), importance);
        entry.topic_key = topic.clone();

        let may_supersede = topic.is_some()
            && !candidates.is_empty()
            && supersede_allowed(config.write_policy, config.temporal_enabled, false);
        if topic.is_some()
            && config.write_policy == MemoryWritePolicy::Assist
            && !config.temporal_enabled
        {
            self.log_assist_degraded_once();
        }

        if may_supersede {
            let predecessor_ids: Vec<String> = candidates.iter().map(|e| e.id.clone()).collect();
            return match self.persist_supersede(entry, &predecessor_ids).await {
                Ok(outcome) => {
                    let id = outcome.entry.id.clone();
                    audit.log(WriteOutcomeKind::Superseded, Some(id)).await;
                    Ok(outcome)
                }
                Err(e) => {
                    audit.log(WriteOutcomeKind::Rejected, None).await;
                    Err(e)
                }
            };
        }

        match self.persist_append(entry).await {
            Ok(outcome) => {
                let id = outcome.entry.id.clone();
                audit.log(WriteOutcomeKind::Created, Some(id)).await;
                Ok(outcome)
            }
            Err(e) => {
                audit.log(WriteOutcomeKind::Rejected, None).await;
                Err(e)
            }
        }
    }
}
