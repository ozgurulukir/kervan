//! Deterministic catalog state reconstruction via event fold replay.
//!
//! Reconstructs exact past catalog states at any sequence number or RFC 3339 timestamp
//! by applying pure event folds up to the requested point.

use chrono::DateTime;
use serde::{Deserialize, Serialize};

use crate::engine::catalog::events::fold::apply;
use crate::engine::catalog::events::{CatalogEventLog, CatalogState};
use crate::engine::catalog::CatalogError;

/// Metadata describing a time-travel replay execution.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReplayInfo {
    pub requested: String,
    pub effective_seq: i64,
    pub head_seq: i64,
    pub events_applied: usize,
    pub notice: Option<String>,
}

/// Result of a time-travel replay containing the reconstructed state and metadata.
#[derive(Clone, Debug)]
pub struct ReplayResult {
    pub state: CatalogState,
    pub info: ReplayInfo,
}

/// Notice carried by every replay whose source log lost events to retention.
/// A replay always starts from an empty state, so pruning makes it incomplete.
fn truncation_notice(log: &CatalogEventLog) -> Result<Option<String>, CatalogError> {
    if !log.history_pruned()? {
        return Ok(None);
    }
    Ok(Some(match log.first_available_seq()? {
        Some(seq) => format!(
            "Event history was pruned; replay from an empty state omits changes before seq {}.",
            seq
        ),
        None => {
            "Event history was fully pruned; replay from an empty state omits all earlier changes."
                .to_string()
        }
    }))
}

fn join_notices(base: Option<String>, extra: Option<String>) -> Option<String> {
    match (base, extra) {
        (Some(a), Some(b)) => Some(format!("{} {}", a, b)),
        (a, b) => a.or(b),
    }
}

/// Replay events up to a given sequence number.
pub fn state_at_seq(log: &CatalogEventLog, target_seq: i64) -> Result<ReplayResult, CatalogError> {
    let head_seq = log.last_seq()?;
    let pruned = truncation_notice(log)?;

    if head_seq == 0 {
        return Ok(ReplayResult {
            state: CatalogState::new(),
            info: ReplayInfo {
                requested: target_seq.to_string(),
                effective_seq: 0,
                head_seq: 0,
                events_applied: 0,
                notice: join_notices(
                    Some("Event log is empty; state contains 0 entries.".to_string()),
                    pruned,
                ),
            },
        });
    }

    if target_seq <= 0 {
        return Ok(ReplayResult {
            state: CatalogState::new(),
            info: ReplayInfo {
                requested: target_seq.to_string(),
                effective_seq: 0,
                head_seq,
                events_applied: 0,
                notice: join_notices(
                    Some(format!(
                        "Requested sequence {} is before the first recorded event; state is empty.",
                        target_seq
                    )),
                    pruned,
                ),
            },
        });
    }

    let (effective_seq, notice) = if target_seq > head_seq {
        (
            head_seq,
            Some(format!(
                "Requested sequence {} exceeds head ({}); displaying state at head.",
                target_seq, head_seq
            )),
        )
    } else {
        (target_seq, None)
    };

    let events = log.read_up_to_seq(effective_seq)?;
    let mut state = CatalogState::new();
    for ev in &events {
        apply(&mut state, ev)?;
    }

    Ok(ReplayResult {
        state,
        info: ReplayInfo {
            requested: target_seq.to_string(),
            effective_seq,
            head_seq,
            events_applied: events.len(),
            notice: join_notices(notice, pruned),
        },
    })
}

/// Replay events up to the highest sequence at or before the given RFC 3339 timestamp.
pub fn state_at_timestamp(
    log: &CatalogEventLog,
    timestamp_spec: &str,
) -> Result<ReplayResult, CatalogError> {
    let head_seq = log.last_seq()?;

    // Parse and normalize timestamp
    let parsed_dt = DateTime::parse_from_rfc3339(timestamp_spec).map_err(|e| {
        CatalogError::Storage(format!(
            "Cannot parse timestamp '{}': {}. To fix, use RFC 3339 format like '2026-10-04T12:00:00Z'.",
            timestamp_spec, e
        ))
    })?;
    let rfc3339_str = parsed_dt.to_rfc3339();

    let seq_opt = log.find_seq_by_timestamp(&rfc3339_str)?;

    match seq_opt {
        None => Ok(ReplayResult {
            state: CatalogState::new(),
            info: ReplayInfo {
                requested: timestamp_spec.to_string(),
                effective_seq: 0,
                head_seq,
                events_applied: 0,
                notice: join_notices(
                    Some(format!(
                        "Timestamp '{}' is earlier than the first recorded event; state is empty.",
                        timestamp_spec
                    )),
                    truncation_notice(log)?,
                ),
            },
        }),
        Some(seq) => {
            let mut res = state_at_seq(log, seq)?;
            res.info.requested = timestamp_spec.to_string();
            Ok(res)
        }
    }
}

/// Dispatch replay by either sequence number or RFC 3339 timestamp specifier.
pub fn state_at(log: &CatalogEventLog, at_spec: &str) -> Result<ReplayResult, CatalogError> {
    let trimmed = at_spec.trim();
    if let Ok(seq) = trimmed.parse::<i64>() {
        state_at_seq(log, seq)
    } else {
        state_at_timestamp(log, trimmed)
    }
}

#[cfg(test)]
mod issue_1188_tests {
    use super::*;
    use crate::engine::catalog::events::{Precondition, UncommittedEvent};
    use tempfile::tempdir;

    #[test]
    fn replay_after_retention_prune_reports_truncated_history() {
        let temp = tempdir().unwrap();
        let log = CatalogEventLog::open(temp.path().join("events.db")).unwrap();
        for i in 1..=4 {
            log.append(
                "deliverable/proj/doc.txt",
                Precondition::Unconditional,
                vec![UncommittedEvent::deliverable_version_recorded(
                    format!("urn:kervan:artifact:proj:doc:{}", i),
                    format!("docs/doc-{}.txt", i),
                    format!("hash-{}", i),
                    None,
                    None,
                )
                .unwrap()],
            )
            .unwrap();
        }

        assert_eq!(log.prune_events_before_seq(3).unwrap(), 2);
        assert_eq!(log.first_available_seq().unwrap(), Some(3));

        let replay = state_at_seq(&log, 4).unwrap();
        let notice = replay
            .info
            .notice
            .expect("pruned history must be reported, not silently replayed");
        assert!(
            notice.contains("pruned") && notice.contains("seq 3"),
            "unexpected notice: {}",
            notice
        );
    }
}
