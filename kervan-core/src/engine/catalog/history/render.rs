//! Text and JSON formatters for catalog history and causal explanations.

use serde::{Deserialize, Serialize};

use crate::engine::catalog::events::types::{
    CatalogEventRecord, EntryInvalidatedPayload, EntryRecordedPayload, EntryRevalidatedPayload,
};
use crate::engine::catalog::history::graph::WhyExplanation;

/// High-level presentation model of a historical catalog event.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct HistoryRecord {
    pub seq: i64,
    pub stream_id: String,
    pub version: i64,
    pub event_type: String,
    pub recorded_at: String,
    pub causation_id: Option<String>,
    pub summary: String,
    pub details: serde_json::Value,
}

impl HistoryRecord {
    pub fn from_event(ev: &CatalogEventRecord) -> Self {
        let (summary, details) = match ev.event_type.as_str() {
            "EntryRecorded" | "catalog.entry_created" => {
                if let Ok(p) = serde_json::from_str::<EntryRecordedPayload>(&ev.payload) {
                    let hash_preview = if p.entry.content_hash.len() > 16 {
                        &p.entry.content_hash[..16]
                    } else {
                        &p.entry.content_hash
                    };
                    (
                        format!(
                            "Recorded version {} (hash: {}, inputs: {})",
                            ev.version,
                            hash_preview,
                            p.inputs.len()
                        ),
                        serde_json::to_value(&p).unwrap_or_default(),
                    )
                } else {
                    ("Recorded entry".to_string(), serde_json::Value::Null)
                }
            }
            "EntryInvalidated" | "catalog.entry_invalidated" => {
                if let Ok(p) = serde_json::from_str::<EntryInvalidatedPayload>(&ev.payload) {
                    let desc = if let Some(ref up) = p.upstream {
                        format!("Invalidated by {} ({})", up, p.cause)
                    } else {
                        format!("Invalidated ({})", p.cause)
                    };
                    (desc, serde_json::to_value(&p).unwrap_or_default())
                } else {
                    ("Entry invalidated".to_string(), serde_json::Value::Null)
                }
            }
            "EntryRevalidated" | "catalog.entry_revalidated" => {
                if let Ok(p) = serde_json::from_str::<EntryRevalidatedPayload>(&ev.payload) {
                    (
                        format!(
                            "Revalidated (basis: {})",
                            p.verdict_basis.as_deref().unwrap_or("unspecified")
                        ),
                        serde_json::to_value(&p).unwrap_or_default(),
                    )
                } else {
                    ("Entry revalidated".to_string(), serde_json::Value::Null)
                }
            }
            "EntryRemoved" | "catalog.entry_removed" => (
                "Entry removed from catalog".to_string(),
                serde_json::Value::Null,
            ),
            "DeliverableVersionRecorded" => {
                let details = serde_json::from_str(&ev.payload).unwrap_or(serde_json::Value::Null);
                (
                    format!("Recorded deliverable version {}", ev.version),
                    details,
                )
            }
            other => (format!("Event: {}", other), serde_json::Value::Null),
        };

        Self {
            seq: ev.seq,
            stream_id: ev.stream_id.clone(),
            version: ev.version,
            event_type: ev.event_type.clone(),
            recorded_at: ev.recorded_at.clone(),
            causation_id: ev.causation_id.clone(),
            summary,
            details,
        }
    }
}

/// Render a list of history records in human-readable plain text.
pub fn render_history_text(urn: &str, records: &[HistoryRecord]) -> String {
    if records.is_empty() {
        return format!("No history records found for URN '{}'.", urn);
    }

    let mut out = format!("History for URN '{}' ({} events):\n\n", urn, records.len());
    for r in records {
        let cause_str = r
            .causation_id
            .as_deref()
            .map(|c| format!(" [cause: {}]", c))
            .unwrap_or_default();
        out.push_str(&format!(
            "  [seq {:>4}] {:<18} (v{}) at {}{}\n      └─ {}\n",
            r.seq, r.event_type, r.version, r.recorded_at, cause_str, r.summary
        ));
    }
    out
}

/// Render a list of history records as JSON.
pub fn render_history_json(urn: &str, records: &[HistoryRecord]) -> serde_json::Value {
    serde_json::json!({
        "urn": urn,
        "count": records.len(),
        "events": records,
    })
}

/// Render a WhyExplanation in human-readable plain text.
pub fn render_why_text(explanation: &WhyExplanation) -> String {
    let mut out = String::new();
    if !explanation.is_stale {
        out.push_str(&format!(
            "URN '{}' is FRESH.\nNo staleness detected across dependencies or git status.\n",
            explanation.target_urn
        ));
        return out;
    }

    out.push_str(&format!(
        "Causal staleness analysis for '{}' (STALE):\n\n",
        explanation.target_urn
    ));

    if explanation.chain.is_empty() {
        if let Some(ref root) = explanation.root_cause {
            out.push_str(&format!("  Direct cause: {}\n", root));
        } else {
            out.push_str("  Direct cause: Entry is marked dirty with no causal events recorded.\n");
        }
    } else {
        out.push_str("  Causal Chain (leaf -> root):\n");
        for (i, step) in explanation.chain.iter().enumerate() {
            let seq_str = step
                .seq
                .map(|s| format!("[seq {:>3}] ", s))
                .unwrap_or_else(|| "      ".to_string());
            let cause_str = step
                .causation_id
                .as_deref()
                .map(|c| format!(" [cause: {}]", c))
                .unwrap_or_default();
            let indent = "    ".repeat(i.min(4));
            out.push_str(&format!(
                "  {}{}{}: {} ({}){}\n",
                indent, seq_str, step.relation, step.node, step.description, cause_str
            ));
        }

        if let Some(ref root) = explanation.root_cause {
            let seq_info = explanation
                .root_seq
                .map(|s| format!(" at sequence {}", s))
                .unwrap_or_default();
            let cause_info = explanation
                .root_causation_id
                .as_deref()
                .map(|c| format!(" [cause: {}]", c))
                .unwrap_or_default();
            out.push_str(&format!(
                "\n  Root Cause: {}{}{}\n",
                root, seq_info, cause_info
            ));
        }
    }

    for note in &explanation.notes {
        out.push_str(&format!("  Note: {}\n", note));
    }

    out
}

/// Render a WhyExplanation as structured JSON.
pub fn render_why_json(explanation: &WhyExplanation) -> serde_json::Value {
    serde_json::to_value(explanation).unwrap_or_default()
}
