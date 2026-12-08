//! Persistent shell-usage counters (#886). Counters only — no command text or
//! arguments are ever stored.

use rusqlite::{params, Connection};

use crate::engine::security::shape_labels;
use crate::engine::telemetry::types::ShellUsageEntry;
use crate::mesh::wire_scrubber::WireScrubber;

const MAX_LOAD_ROWS: usize = 1000;
const MAX_PROGRAM_LEN: usize = 32;
/// Fixed cap on `programs[]` in the RPC payload (Q1 resolved). Applied to the
/// sorted program sums over ALL loaded rows, NOT in the SQL `LIMIT`.
pub const SHELL_USAGE_PROGRAM_CAP: usize = 50;

/// Collapse any basename outside `^[a-z0-9._+-]{1,32}$` to `other`, after the
/// DLP scrub. The scrubber is passed in (hoisted by the caller) so one instance
/// is reused per batch. A secret-shaped name (`sk-<>=20 alnum>`) scrubs to
/// `[REDACTED_SECRET]`, which fails the charset -> `other`.
pub fn bounded_program(raw: &str, scrubber: &WireScrubber) -> String {
    let scrubbed = scrubber.scrub_text(raw);
    let ok = !scrubbed.is_empty()
        && scrubbed.len() <= MAX_PROGRAM_LEN
        && scrubbed.chars().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '+' | '-')
        });
    if ok {
        scrubbed
    } else {
        "other".to_string()
    }
}

/// Upsert one invocation per `(program, mask)` entry. The vocabulary bound is
/// re-applied here at the write path — defense in depth against a future
/// caller that skips the collector-side [`bounded_program`] — using the
/// daemon's secret-aware scrubber, not a bare default.
pub fn save_shell_usage(
    conn: &Connection,
    entries: &[(String, u32)],
    now: i64,
    scrubber: &WireScrubber,
) -> Result<(), String> {
    if entries.is_empty() {
        return Ok(());
    }
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| format!("Failed to begin shell_usage transaction: {e}"))?;
    {
        let mut stmt = tx
            .prepare(
                "INSERT INTO shell_usage (program, shape_mask, invocations, last_used)
                 VALUES (?1, ?2, 1, ?3)
                 ON CONFLICT(program, shape_mask) DO UPDATE SET
                    invocations = invocations + 1,
                    last_used = excluded.last_used",
            )
            .map_err(|e| format!("Failed to prepare save_shell_usage: {e}"))?;
        for (program, mask) in entries {
            stmt.execute(params![
                bounded_program(program, scrubber),
                *mask as i64,
                now
            ])
            .map_err(|e| format!("Failed to persist shell_usage: {e}"))?;
        }
    }
    tx.commit()
        .map_err(|e| format!("Failed to commit shell_usage transaction: {e}"))?;
    Ok(())
}

/// Load up to `min(limit, MAX_LOAD_ROWS)` rows, most-used first. Because of this
/// cap, `shapes[]`/`programs[]` totals in the payload are over the top-1000 rows
/// by invocations, not a literal lifetime sum once the store exceeds 1000
/// `(program, mask)` rows.
pub fn load_shell_usage(conn: &Connection, limit: u32) -> Result<Vec<ShellUsageEntry>, String> {
    let cap = (limit as usize).min(MAX_LOAD_ROWS) as i64;
    let mut stmt = conn
        .prepare(
            "SELECT program, shape_mask, invocations FROM shell_usage
             ORDER BY invocations DESC, program ASC LIMIT ?1",
        )
        .map_err(|e| format!("Failed to prepare load_shell_usage: {e}"))?;
    let rows = stmt
        .query_map(params![cap], |row| {
            Ok(ShellUsageEntry {
                program: row.get(0)?,
                shape_mask: row.get::<_, i64>(1)?.max(0) as u32,
                invocations: row.get::<_, i64>(2)?.max(0) as u64,
            })
        })
        .map_err(|e| format!("Failed to load shell_usage: {e}"))?;
    let mut out = Vec::new();
    for row in rows {
        // A row that fails to decode is a store bug, not a missing program:
        // propagate it so a partial aggregate can never present as the truth.
        out.push(row.map_err(|e| format!("Failed to decode shell_usage row: {e}"))?);
    }
    Ok(out)
}

/// Pure reduction to the `telemetryStats.shell_usage` payload.
/// * `programs` — summed per program, sorted (invocations desc, name asc),
///   truncated to `program_cap`.
/// * `shapes` — for each row every set bit adds the row's `invocations` to that
///   bit's label; totals count **program-occurrences**, not Shell calls (one
///   `git status | head` call -> `pipe += 2`).
pub fn summarize(rows: &[ShellUsageEntry], program_cap: usize) -> serde_json::Value {
    let scrubber = WireScrubber::default();

    let mut program_totals: std::collections::BTreeMap<String, u64> = Default::default();
    for row in rows {
        *program_totals.entry(row.program.clone()).or_insert(0) += row.invocations;
    }
    let mut programs: Vec<(String, u64)> = program_totals.into_iter().collect();
    programs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    programs.truncate(program_cap);

    let mut shape_totals: std::collections::BTreeMap<&'static str, u64> = Default::default();
    for row in rows {
        for &(bit, label) in shape_labels() {
            if row.shape_mask & bit != 0 {
                *shape_totals.entry(label).or_insert(0) += row.invocations;
            }
        }
    }
    let mut shapes: Vec<(&'static str, u64)> = shape_totals.into_iter().collect();
    shapes.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));

    serde_json::json!({
        // Totals over the loaded rows (top-1000 by invocations), not filtered by `since`.
        "programs": programs.iter().map(|(p, n)| serde_json::json!({
            "program": scrubber.scrub_text(p), "invocations": n
        })).collect::<Vec<_>>(),
        "shapes": shapes.iter().map(|(s, n)| serde_json::json!({
            "shape": s, "invocations": n
        })).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_shell_usage_is_atomic_on_mid_batch_failure() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE shell_usage (
                program TEXT NOT NULL,
                shape_mask INTEGER NOT NULL,
                invocations INTEGER NOT NULL,
                last_used INTEGER NOT NULL,
                PRIMARY KEY (program, shape_mask)
            );
            CREATE TRIGGER abort_bad BEFORE INSERT ON shell_usage
            WHEN NEW.program = 'trigger_fail'
            BEGIN
                SELECT RAISE(ABORT, 'simulated failure');
            END;",
        )
        .unwrap();
        let scrubber = WireScrubber::default();
        let entries = vec![("git".to_string(), 1), ("trigger_fail".to_string(), 2)];
        let err = save_shell_usage(&conn, &entries, 123, &scrubber).unwrap_err();
        assert!(err.contains("simulated failure"), "{err}");
        let rows = load_shell_usage(&conn, 100).unwrap();
        assert!(
            rows.is_empty(),
            "mid-batch error must roll back partial rows: {rows:?}"
        );
    }
}
