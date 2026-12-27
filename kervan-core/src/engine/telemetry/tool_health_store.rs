//! Persistent storage for `ToolHealthTracker` snapshots & status changes (#799).

use rusqlite::{params, Connection};

use crate::engine::tool_health::{ToolHealthRecord, ToolStatus};
use crate::mesh::wire_scrubber::WireScrubber;

const MAX_PERSISTED_TOOLS: usize = 256;

fn status_str(status: &ToolStatus) -> &'static str {
    match status {
        ToolStatus::Healthy => "Healthy",
        ToolStatus::Degraded => "Degraded",
        ToolStatus::Disabled => "Disabled",
    }
}

fn parse_status(raw: &str) -> ToolStatus {
    match raw {
        "Degraded" => ToolStatus::Degraded,
        "Disabled" => ToolStatus::Disabled,
        _ => ToolStatus::Healthy,
    }
}

/// Canonical health key for a persisted row name (`Bash` → `Shell`), or the
/// name itself when it is not a known alias.
fn canonical_row_name(tool_name: &str) -> String {
    crate::tools::trait_def::canonical_tool_name(tool_name)
        .map(str::to_string)
        .unwrap_or_else(|| tool_name.to_string())
}

/// Persist all tracked tool-health records and emit `tool_health_events` on
/// status transitions.
pub fn save_tool_health(
    conn: &Connection,
    records: &[ToolHealthRecord],
    scrubber: &WireScrubber,
) -> Result<(), String> {
    let now = chrono::Utc::now().timestamp();

    for record in records.iter().take(MAX_PERSISTED_TOOLS) {
        let tool_name = canonical_row_name(&record.tool_name);
        let prev_status: Option<String> = conn
            .query_row(
                "SELECT status FROM tool_health_state WHERE tool_name = ?1",
                params![&tool_name],
                |row| row.get(0),
            )
            .ok();

        let next_status = status_str(&record.status);
        let scrubbed_failures: Vec<String> = record
            .recent_failures
            .iter()
            .map(|f| scrubber.scrub_text(f).chars().take(200).collect())
            .collect();
        let failures_json =
            serde_json::to_string(&scrubbed_failures).unwrap_or_else(|_| "[]".to_string());

        conn.execute(
            "INSERT INTO tool_health_state (
                tool_name, total_calls, success_count, failure_count, timeout_count,
                recent_failures, status, consecutive_failures, last_status_change, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(tool_name) DO UPDATE SET
                total_calls = excluded.total_calls,
                success_count = excluded.success_count,
                failure_count = excluded.failure_count,
                timeout_count = excluded.timeout_count,
                recent_failures = excluded.recent_failures,
                status = excluded.status,
                consecutive_failures = excluded.consecutive_failures,
                last_status_change = excluded.last_status_change,
                updated_at = excluded.updated_at",
            params![
                tool_name,
                record.total_calls as i64,
                record.success_count as i64,
                record.failure_count as i64,
                record.timeout_count as i64,
                failures_json,
                next_status,
                record.consecutive_failures as i64,
                record.last_status_change,
                now,
            ],
        )
        .map_err(|e| format!("Failed to persist tool_health_state: {e}"))?;

        let status_changed = match prev_status.as_deref() {
            Some(prev) => prev != next_status,
            None => record.status != ToolStatus::Healthy,
        };
        if status_changed {
            let detail = scrubbed_failures.last().cloned();
            conn.execute(
                "INSERT INTO tool_health_events (timestamp, tool_name, status, consecutive_failures, detail)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    now,
                    tool_name,
                    next_status,
                    record.consecutive_failures as i64,
                    detail,
                ],
            )
            .map_err(|e| format!("Failed to record tool_health_event: {e}"))?;
        }
    }

    // Prune stale alias rows whose canonical record was just saved: the
    // tracker merged a historical `Bash` row into `Shell` at load time, so
    // leaving the `Bash` row in place would re-merge (and re-count) it on
    // every subsequent restart. Rows are pruned only when their canonical
    // name is among the records saved here, so a partial save can never
    // discard history that was not merged into this batch.
    let saved_canonical: std::collections::HashSet<String> = records
        .iter()
        .take(MAX_PERSISTED_TOOLS)
        .map(|r| canonical_row_name(&r.tool_name))
        .collect();
    let existing_names: Vec<String> = {
        let mut stmt = conn
            .prepare("SELECT tool_name FROM tool_health_state")
            .map_err(|e| format!("Failed to prepare tool_health prune: {e}"))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| format!("Failed to list tool_health_state rows: {e}"))?;
        rows.flatten().collect()
    };
    for name in existing_names {
        let canonical = canonical_row_name(&name);
        if canonical != name && saved_canonical.contains(&canonical) {
            conn.execute(
                "DELETE FROM tool_health_state WHERE tool_name = ?1",
                params![name],
            )
            .map_err(|e| format!("Failed to prune stale tool_health row: {e}"))?;
        }
    }
    Ok(())
}

/// Load persisted tool-health records from `telemetry.db`.
pub fn load_tool_health(conn: &Connection) -> Result<Vec<ToolHealthRecord>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT tool_name, total_calls, success_count, failure_count, timeout_count,
                    recent_failures, status, consecutive_failures, last_status_change
             FROM tool_health_state
             ORDER BY updated_at DESC
             LIMIT ?1",
        )
        .map_err(|e| format!("Failed to prepare load_tool_health: {e}"))?;

    let rows = stmt
        .query_map(params![MAX_PERSISTED_TOOLS as i64], |row| {
            let failures_json: String = row.get(5)?;
            let recent_failures: Vec<String> =
                serde_json::from_str(&failures_json).unwrap_or_default();
            let status_raw: String = row.get(6)?;
            Ok(ToolHealthRecord {
                tool_name: row.get(0)?,
                total_calls: row.get::<_, i64>(1)?.max(0) as u64,
                success_count: row.get::<_, i64>(2)?.max(0) as u64,
                failure_count: row.get::<_, i64>(3)?.max(0) as u64,
                timeout_count: row.get::<_, i64>(4)?.max(0) as u64,
                recent_failures,
                status: parse_status(&status_raw),
                consecutive_failures: row.get::<_, i64>(7)?.max(0) as u32,
                last_status_change: row.get(8)?,
            })
        })
        .map_err(|e| format!("Failed to load tool_health_state: {e}"))?;

    let mut out = Vec::new();
    for row in rows.flatten() {
        out.push(row);
    }
    Ok(out)
}
