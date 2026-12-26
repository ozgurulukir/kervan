//! Append-only write audit trail for the memory store (#1362).
//!
//! Every store write outcome lands as one JSON line in
//! `memory_audit.jsonl` beside `memory.jsonl`: the outcome
//! (`created`, `noop`, `superseded`, `updated`, `rejected`), the entry
//! id when one was persisted, the topic key, source and category, and
//! a timestamp. Raw content is never recorded — the audit trail
//! proves *what happened to which entry*, not what it said.
//!
//! Appends take the store's audit mutex (the same mutex-guarded append
//! pattern as trajectory recording in `engine::evolution`) and never
//! fail the memory write they describe: a failed audit append is
//! logged and swallowed, because losing an audit line must not lose
//! the memory.

use serde::Serialize;
use std::path::{Path, PathBuf};
use tokio::sync::Mutex;
use tracing::warn;

use super::write::WriteOutcomeKind;
use super::MemoryCategory;

/// Audit file name, written beside `memory.jsonl` in the same
/// directory so a project store and its audit trail travel together.
pub const AUDIT_FILE: &str = "memory_audit.jsonl";

/// The audit path for a store rooted at `memory_path`. An empty memory
/// path (the no-root store) yields an empty path; callers skip the
/// audit write entirely in that case.
pub fn audit_path_for(memory_path: &Path) -> PathBuf {
    if memory_path.as_os_str().is_empty() {
        return PathBuf::new();
    }
    memory_path.with_file_name(AUDIT_FILE)
}

/// One audit-trail line. Ids, topics and outcomes only — no content.
#[derive(Debug, Serialize)]
pub struct MemoryAuditRecord {
    pub timestamp: String,
    pub outcome: &'static str,
    /// Entry the outcome persisted, when it persisted one. `None` for
    /// no-ops against a missing entry is impossible (a no-op names the
    /// existing entry); refusals name none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub topic_key: Option<String>,
    pub source: String,
    pub category: String,
    /// Operator-approved consolidation proposal that produced this line
    /// (#1369). Absent for ordinary writes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal_id: Option<String>,
}

impl MemoryAuditRecord {
    pub fn new(
        outcome: WriteOutcomeKind,
        entry_id: Option<String>,
        topic_key: Option<String>,
        source: &str,
        category: &MemoryCategory,
    ) -> Self {
        Self {
            timestamp: chrono::Utc::now().to_rfc3339(),
            outcome: outcome.as_str(),
            entry_id,
            topic_key,
            source: source.to_string(),
            category: category.to_string(),
            proposal_id: None,
        }
    }

    /// Attach the proposal id for an operator-approved apply/reject line.
    pub fn with_proposal_id(mut self, proposal_id: &str) -> Self {
        self.proposal_id = Some(proposal_id.to_string());
        self
    }
}

/// Append one record to the audit trail for the store at
/// `memory_path`, serialized by `lock`. Best-effort by contract: any
/// failure is logged and swallowed so the memory write that produced
/// the outcome still succeeds (#1362).
pub async fn append_audit(lock: &Mutex<()>, memory_path: &Path, record: &MemoryAuditRecord) {
    let audit_path = audit_path_for(memory_path);
    if audit_path.as_os_str().is_empty() {
        return;
    }
    let Ok(line) = serde_json::to_string(record) else {
        warn!("memory audit record failed to serialize; audit line dropped");
        return;
    };
    let _guard = lock.lock().await;
    use tokio::io::AsyncWriteExt;
    let result = async {
        let mut f = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&audit_path)
            .await?;
        f.write_all(format!("{line}\n").as_bytes()).await?;
        f.flush().await?;
        Ok::<(), std::io::Error>(())
    }
    .await;
    match result {
        Ok(()) => {
            super::store::ensure_private_perms_async(&audit_path).await;
        }
        Err(e) => {
            warn!(
                "memory audit append to {} failed: {} — the memory write itself is unaffected",
                audit_path.display(),
                e
            );
        }
    }
}
