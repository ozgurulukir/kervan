//! Structured memory upserts (#1362): deliverable decisions and
//! incidents. Both key on their full structured `source` as the
//! write topic — deliverable decisions include the `:#<n>`
//! sub-index, so sibling decisions from one deliverable never
//! supersede each other — and share one core (`upsert_structured`).
//! With `temporal_enabled` on, changed content appends a successor
//! closing the previous version; with it off, the legacy in-place
//! update applies (#1361). Dedup-promising, so both refuse on a
//! degraded store inside the persist critical section (#667).

use super::store::{AddOutcome, MemoryCategory, MemoryEntry, MemoryError};
use super::store_write::WriteAudit;
use super::temporal::is_open;
use super::write::{active_topic_candidates, validate_topic_key, WriteOutcomeKind};
use crate::engine::security::validate_memory_content;

impl super::store::MemoryStore {
    /// Upsert a decision extracted from a deliverable artifact,
    /// keyed by its provenance `source` under
    /// `MemoryCategory::Decision`: unchanged → no-op; changed →
    /// append-new-version closing the old entry (`temporal_enabled`
    /// on) or legacy in-place update (off); absent → created.
    pub async fn upsert_deliverable_decision(
        &self,
        source: &str,
        content: String,
        importance: f64,
    ) -> Result<AddOutcome, MemoryError> {
        self.upsert_structured(
            content,
            MemoryCategory::Decision,
            source.to_string(),
            importance,
        )
        .await
    }

    /// Upsert an episodic incident under `MemoryCategory::Fact` with
    /// `source = incident:<dedup_key>` and importance 0.85, using the
    /// same topic semantics as deliverable decisions.
    pub async fn upsert_incident(
        &self,
        incident: &super::incidents::EpisodicIncident,
    ) -> Result<AddOutcome, MemoryError> {
        let source = format!("incident:{}", incident.dedup_key());
        self.upsert_structured(
            incident.render_markdown(),
            MemoryCategory::Fact,
            source,
            0.85,
        )
        .await
    }

    /// Structured write core. The stored `topic_key` is the full
    /// source; the candidate scan also matches legacy rows by exact
    /// source (see `active_topic_candidates`).
    async fn upsert_structured(
        &self,
        content: String,
        category: MemoryCategory,
        source: String,
        importance: f64,
    ) -> Result<AddOutcome, MemoryError> {
        let topic = Some(source.clone());
        let audit = WriteAudit::new(self, topic.clone(), &source, &category);
        let config = self.decay_config();
        // Validation and every audit line run inside the persist lock,
        // so a concurrent `switch_project` cannot misfile a rejection
        // into the wrong project's audit trail.
        let _persist = self.persist.lock().await;
        // The structured topic is the full `source`, persisted verbatim;
        // it passes the same scan as operator topics before storage.
        if let Err(reason) = validate_topic_key(&source) {
            WriteAudit::new(self, None, &source, &category)
                .log(WriteOutcomeKind::Rejected, None)
                .await;
            return Err(MemoryError::Rejected(reason));
        }
        if let Err(e) = validate_memory_content(&content) {
            audit.log(WriteOutcomeKind::Rejected, None).await;
            return Err(MemoryError::Rejected(e.to_string()));
        }
        if let Err(e) = self.refuse_degraded_rewrite().await {
            audit.log(WriteOutcomeKind::Rejected, None).await;
            return Err(e);
        }

        let (noop_entry, candidates, legacy_target) = {
            let entries = self.entries.lock().await;
            let cands = active_topic_candidates(
                &entries,
                &source,
                &category,
                Some(&source),
                config.temporal_enabled,
            );
            let noop = cands
                .iter()
                .find(|e| e.content == content)
                .map(|e| (*e).clone());
            // Legacy in-place target (temporal off): prefer an open
            // entry over a closed one so a store that ran with
            // temporal filtering on updates the visible version.
            let legacy = entries
                .iter()
                .filter(|e| !e.archived && e.source == source && e.category == category)
                .find(|e| is_open(e))
                .or_else(|| {
                    entries
                        .iter()
                        .find(|e| !e.archived && e.source == source && e.category == category)
                })
                .cloned();
            (noop, cands.into_iter().cloned().collect::<Vec<_>>(), legacy)
        };

        if config.temporal_enabled {
            if let Some(existing) = noop_entry {
                let id = existing.id.clone();
                audit.log(WriteOutcomeKind::Noop, Some(id)).await;
                return Ok(AddOutcome {
                    entry: existing,
                    created: false,
                    kind: WriteOutcomeKind::Noop,
                });
            }

            let mut entry = MemoryEntry::new(content, category.clone(), source.clone(), importance);
            entry.topic_key = topic.clone();
            if candidates.is_empty() {
                return match self.persist_append(entry).await {
                    Ok(outcome) => {
                        let id = outcome.entry.id.clone();
                        audit.log(WriteOutcomeKind::Created, Some(id)).await;
                        Ok(outcome)
                    }
                    Err(e) => {
                        audit.log(WriteOutcomeKind::Rejected, None).await;
                        Err(e)
                    }
                };
            }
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

        // Temporal filtering off: legacy in-place semantics (#1361).
        if let Some(target) = legacy_target {
            if target.content == content {
                let id = target.id.clone();
                audit.log(WriteOutcomeKind::Noop, Some(id)).await;
                return Ok(AddOutcome {
                    entry: target,
                    created: false,
                    kind: WriteOutcomeKind::Noop,
                });
            }
            return match self.persist_in_place(&target.id, content, importance).await {
                Ok(outcome) => {
                    let id = outcome.entry.id.clone();
                    audit.log(WriteOutcomeKind::Updated, Some(id)).await;
                    Ok(outcome)
                }
                Err(e) => {
                    audit.log(WriteOutcomeKind::Rejected, None).await;
                    Err(e)
                }
            };
        }

        let mut entry = MemoryEntry::new(content, category.clone(), source.clone(), importance);
        entry.topic_key = topic.clone();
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
