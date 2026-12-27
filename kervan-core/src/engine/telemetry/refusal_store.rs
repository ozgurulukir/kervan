//! Persistent policy-refusal counters (#1403).
//!
//! A refused command may carry secrets in its arguments or paths, so this
//! store keeps **shape only**: a closed refusal kind, a bounded, scrubbed
//! list of argv0 basenames, and the shell-shape bitmask from `shell_usage`.
//! No command text, argument, or path is ever written here.

use rusqlite::{params, Connection};

use crate::engine::security::{shape_labels, shell_usage_of};
use crate::engine::telemetry::shell_usage_store::bounded_program;
use crate::mesh::wire_scrubber::WireScrubber;

const MAX_LOAD_ROWS: usize = 1000;
/// Cap on distinct argv0 basenames in one refusal's shape key.
pub const MAX_PROGRAMS_IN_SHAPE: usize = 8;

/// Closed vocabulary of refusal kinds: the 11 `SecurityError` command
/// variants plus the permission-denial class and a catch-all for other
/// pre-execution validation refusals.
pub const REFUSAL_KINDS: &[&str] = &[
    "nesting_too_deep",
    "fork_bomb",
    "piped_into_interpreter",
    "filesystem_formatting",
    "blocked_command",
    "init_runlevel",
    "block_device_write",
    "protected_write",
    "recursive_force_delete",
    "dd_block_device_write",
    "world_writable_root",
    "permission_denied",
    "other_validation",
];

pub fn is_known_refusal_kind(kind: &str) -> bool {
    REFUSAL_KINDS.contains(&kind)
}

/// One persisted `(refusal_kind, programs, shape_mask)` counter row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PolicyRefusalRow {
    pub refusal_kind: String,
    pub programs: String,
    pub shape_mask: u32,
    pub refusals: u64,
}

/// Derive the shape key for one refused Shell command. `refusal_kind` must be
/// in [`REFUSAL_KINDS`]; anything else is rejected rather than stored as an
/// unbounded string. The command text is reduced by `shell_usage_of`, then
/// every basename passes through `bounded_program` with the daemon's
/// secret-aware scrubber.
pub fn refusal_shape(
    cmd: &str,
    refusal_kind: &str,
    scrubber: &WireScrubber,
) -> Option<(String, String, u32)> {
    if !is_known_refusal_kind(refusal_kind) {
        return None;
    }
    let (programs, mask) = shell_usage_of(cmd);
    let mut bounded: Vec<String> = Vec::new();
    for program in programs {
        let name = bounded_program(&program, scrubber);
        if !bounded.contains(&name) {
            bounded.push(name);
        }
        if bounded.len() >= MAX_PROGRAMS_IN_SHAPE {
            break;
        }
    }
    if bounded.is_empty() {
        bounded.push("other".to_string());
    }
    Some((refusal_kind.to_string(), bounded.join(","), mask))
}

/// Re-apply the program vocabulary bound at the write path, defense in depth
/// against a future caller that skips [`refusal_shape`].
fn sanitize_programs(raw: &str, scrubber: &WireScrubber) -> String {
    let mut bounded: Vec<String> = Vec::new();
    for name in raw.split(',') {
        let name = bounded_program(name, scrubber);
        if !bounded.contains(&name) {
            bounded.push(name);
        }
        if bounded.len() >= MAX_PROGRAMS_IN_SHAPE {
            break;
        }
    }
    if bounded.is_empty() {
        "other".to_string()
    } else {
        bounded.join(",")
    }
}

/// Upsert one row per `(refusal_kind, programs, shape_mask)` entry. Atomic:
/// a mid-batch failure rolls back the whole batch.
pub fn save_policy_refusals(
    conn: &Connection,
    entries: &[(String, String, u32)],
    now: i64,
    scrubber: &WireScrubber,
) -> Result<(), String> {
    if entries.is_empty() {
        return Ok(());
    }
    for (kind, _, _) in entries {
        if !is_known_refusal_kind(kind) {
            return Err(format!("Unknown policy refusal kind: {kind}"));
        }
    }
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| format!("Failed to begin policy_refusals transaction: {e}"))?;
    {
        let mut stmt = tx
            .prepare(
                "INSERT INTO policy_refusals (refusal_kind, programs, shape_mask, refusals, last_used)
                 VALUES (?1, ?2, ?3, 1, ?4)
                 ON CONFLICT(refusal_kind, programs, shape_mask) DO UPDATE SET
                    refusals = refusals + 1,
                    last_used = excluded.last_used",
            )
            .map_err(|e| format!("Failed to prepare save_policy_refusals: {e}"))?;
        for (kind, programs, mask) in entries {
            stmt.execute(params![
                kind,
                sanitize_programs(programs, scrubber),
                *mask as i64,
                now
            ])
            .map_err(|e| format!("Failed to persist policy_refusals: {e}"))?;
        }
    }
    tx.commit()
        .map_err(|e| format!("Failed to commit policy_refusals transaction: {e}"))?;
    Ok(())
}

/// Load up to `min(limit, MAX_LOAD_ROWS)` rows, most-used first.
pub fn load_policy_refusals(
    conn: &Connection,
    limit: u32,
) -> Result<Vec<PolicyRefusalRow>, String> {
    let cap = (limit as usize).min(MAX_LOAD_ROWS) as i64;
    let mut stmt = conn
        .prepare(
            "SELECT refusal_kind, programs, shape_mask, refusals FROM policy_refusals
             ORDER BY refusals DESC, refusal_kind ASC, programs ASC LIMIT ?1",
        )
        .map_err(|e| format!("Failed to prepare load_policy_refusals: {e}"))?;
    let rows = stmt
        .query_map(params![cap], |row| {
            Ok(PolicyRefusalRow {
                refusal_kind: row.get(0)?,
                programs: row.get(1)?,
                shape_mask: row.get::<_, i64>(2)?.max(0) as u32,
                refusals: row.get::<_, i64>(3)?.max(0) as u64,
            })
        })
        .map_err(|e| format!("Failed to load policy_refusals: {e}"))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| format!("Failed to decode policy_refusals row: {e}"))?);
    }
    Ok(out)
}

/// Pure reduction to the `telemetryStats.policy_refusals` payload over the
/// loaded rows (top-`MAX_LOAD_ROWS` by refusals). `total` sums one row per
/// refusal and `by_kind` sums refusals per closed refusal kind; both undercount
/// once the store exceeds `MAX_LOAD_ROWS` distinct shapes. `shapes` sums per
/// shape bit (a refusal with several shape bits contributes to each).
pub fn summarize(rows: &[PolicyRefusalRow]) -> serde_json::Value {
    let scrubber = WireScrubber::default();
    let mut total = 0u64;
    let mut by_kind: std::collections::BTreeMap<&str, u64> = Default::default();
    let mut shapes: std::collections::BTreeMap<&'static str, u64> = Default::default();
    for row in rows {
        total += row.refusals;
        *by_kind.entry(row.refusal_kind.as_str()).or_insert(0) += row.refusals;
        for &(bit, label) in shape_labels() {
            if row.shape_mask & bit != 0 {
                *shapes.entry(label).or_insert(0) += row.refusals;
            }
        }
    }
    let mut by_kind: Vec<(&str, u64)> = by_kind.into_iter().collect();
    by_kind.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let mut shapes: Vec<(&'static str, u64)> = shapes.into_iter().collect();
    shapes.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    serde_json::json!({
        "total": total,
        "by_kind": by_kind.iter().map(|(kind, n)| serde_json::json!({
            "kind": scrubber.scrub_text(kind), "refusals": n
        })).collect::<Vec<_>>(),
        "shapes": shapes.iter().map(|(shape, n)| serde_json::json!({
            "shape": shape, "refusals": n
        })).collect::<Vec<_>>(),
    })
}
