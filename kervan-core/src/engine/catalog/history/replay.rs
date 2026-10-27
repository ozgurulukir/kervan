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

/// Replay events up to a given sequence number.
pub fn state_at_seq(log: &CatalogEventLog, target_seq: i64) -> Result<ReplayResult, CatalogError> {
    let head_seq = log.last_seq()?;

    if head_seq == 0 {
        return Ok(ReplayResult {
            state: CatalogState::new(),
            info: ReplayInfo {
                requested: target_seq.to_string(),
                effective_seq: 0,
                head_seq: 0,
                events_applied: 0,
                notice: Some("Event log is empty; state contains 0 entries.".to_string()),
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
                notice: Some(format!(
                    "Requested sequence {} is before the first recorded event; state is empty.",
                    target_seq
                )),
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
            notice,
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
                notice: Some(format!(
                    "Timestamp '{}' is earlier than the first recorded event; state is empty.",
                    timestamp_spec
                )),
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
