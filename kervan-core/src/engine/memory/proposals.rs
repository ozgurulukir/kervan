//! Idle-time consolidation proposals with explicit operator approval (#1369).
//!
//! Stage two of consolidation: when the daemon is idle (at least one session,
//! all with `turn_busy=false`), a cheap model proposes one
//! `merge`/`close`/`rewrite` record per candidate cluster. Proposals are
//! append-only lines in `memory_proposals.jsonl` beside `memory.jsonl`, and
//! **nothing is applied without an explicit approve call**. Generation
//! errors are logged and skipped; a failed model call never rewrites memory.
//!
//! Split for the file-length ratchet: `proposals_generate.rs` owns clustering
//! and model calls, `proposals_apply.rs` owns pure approval application.

#[path = "proposals_apply.rs"]
pub mod apply;
#[path = "proposals_generate.rs"]
pub mod generate;

pub use apply::{apply_proposal_to_entries, ProposalApplyError, ProposalAuditLine};
pub use generate::{
    candidate_clusters, generate_proposals, parse_proposal_response, ProposalGenerationSummary,
};

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;
use tracing::warn;

use super::store::MemoryError;

/// Append-only proposal queue beside `memory.jsonl`.
pub const PROPOSALS_FILE: &str = "memory_proposals.jsonl";

pub fn proposals_path_for(memory_path: &Path) -> PathBuf {
    if memory_path.as_os_str().is_empty() {
        return PathBuf::new();
    }
    memory_path.with_file_name(PROPOSALS_FILE)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalKind {
    Merge,
    Close,
    Rewrite,
}

impl ProposalKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Close => "close",
            Self::Rewrite => "rewrite",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalStatus {
    #[default]
    Pending,
    Approved,
    Rejected,
    Stale,
}

impl ProposalStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::Stale => "stale",
        }
    }
}

/// One proposal line. A later line with the same `proposal_id` records the
/// terminal status or an error note, keeping the queue strictly append-only.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConsolidationProposal {
    pub proposal_id: String,
    pub kind: ProposalKind,
    pub entry_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposed_content: Option<String>,
    pub rationale: String,
    pub created_at: String,
    pub status: ProposalStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// `memory.jsonl` path this proposal belongs to, so approval routes to
    /// the right store in a registry-wide daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store_path: Option<String>,
}

/// Mutex-guarded append-only queue for one store's proposals.
pub struct ProposalQueue {
    path: PathBuf,
    lock: Arc<Mutex<()>>,
}

impl ProposalQueue {
    pub fn new(memory_path: PathBuf, lock: Arc<Mutex<()>>) -> Self {
        Self {
            path: proposals_path_for(&memory_path),
            lock,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Replay the queue: the last line for each `proposal_id` wins.
    /// Corrupt lines are logged and skipped so one bad line never breaks
    /// the queue.
    pub async fn load(&self) -> Result<BTreeMap<String, ConsolidationProposal>, MemoryError> {
        let mut out = BTreeMap::new();
        if self.path.as_os_str().is_empty() || !self.path.exists() {
            return Ok(out);
        }
        let content = tokio::fs::read_to_string(&self.path).await?;
        for (idx, line) in content.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str::<ConsolidationProposal>(line) {
                Ok(record) => {
                    out.insert(record.proposal_id.clone(), record);
                }
                Err(e) => warn!(
                    "memory.proposals: skipping corrupt line {} in {}: {}",
                    idx + 1,
                    self.path.display(),
                    e
                ),
            }
        }
        Ok(out)
    }

    pub async fn pending(&self) -> Result<Vec<ConsolidationProposal>, MemoryError> {
        let mut rows: Vec<_> = self
            .load()
            .await?
            .into_values()
            .filter(|p| p.status == ProposalStatus::Pending)
            .collect();
        rows.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then(a.proposal_id.cmp(&b.proposal_id))
        });
        Ok(rows)
    }

    /// Append one record under the queue mutex. A no-root store has no
    /// path and silently keeps no queue.
    pub async fn append(&self, record: &ConsolidationProposal) -> Result<(), MemoryError> {
        if self.path.as_os_str().is_empty() {
            return Ok(());
        }
        let line = serde_json::to_string(record)?;
        let _guard = self.lock.lock().await;
        let mut f = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .await?;
        f.write_all(format!("{line}\n").as_bytes()).await?;
        f.flush().await?;
        super::store::ensure_private_perms_async(&self.path).await;
        Ok(())
    }
}

/// Idle gate: true only when at least one session exists and every session
/// reports `turn_busy=false`.
#[async_trait]
pub trait IdleGate: Send + Sync {
    async fn is_idle(&self) -> bool;
}

/// Pure predicate over sampled `turn_busy` flags, shared by tests and the
/// live session-registry gate.
pub fn idle_from_busy_flags(flags: &[bool]) -> bool {
    !flags.is_empty() && flags.iter().all(|&busy| !busy)
}

pub struct SessionRegistryIdleGate {
    registry: Arc<crate::engine::shared_session::SessionRegistry>,
}

impl SessionRegistryIdleGate {
    pub fn new(registry: Arc<crate::engine::shared_session::SessionRegistry>) -> Self {
        Self { registry }
    }
}

#[async_trait]
impl IdleGate for SessionRegistryIdleGate {
    async fn is_idle(&self) -> bool {
        let sessions = self.registry.live_sessions().await;
        let mut flags = Vec::with_capacity(sessions.len());
        for (_, session) in sessions {
            flags.push(session.has_active_submitter().await);
        }
        idle_from_busy_flags(&flags)
    }
}

/// Stable proposal id for a cluster, independent of line order.
pub fn proposal_id_for(entry_ids: &[String]) -> String {
    let mut sorted = entry_ids.to_vec();
    sorted.sort();
    sorted.dedup();
    let mut hasher = Sha256::new();
    for id in sorted {
        hasher.update(id.as_bytes());
        hasher.update([0]);
    }
    let hex: String = hasher
        .finalize()
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("prop:{hex}")
}

#[cfg(test)]
#[path = "proposals_tests.rs"]
mod tests;
