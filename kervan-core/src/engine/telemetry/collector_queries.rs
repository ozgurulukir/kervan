//! SQL aggregate helpers split out of `collector.rs` to keep the file under
//! its length ratchet (#1167).

use rusqlite::{params, Connection};

use super::percentiles::{self, TtftPercentiles};
use super::types::DailyStats;

/// Daily aggregated statistics for the last `days` days.
pub(super) fn get_daily_stats(conn: &Connection, days: u32) -> Result<Vec<DailyStats>, String> {
    let cutoff = chrono::Utc::now().timestamp() - (days as i64 * 86400);

    let mut stmt = conn
        .prepare(
            "SELECT date(timestamp, 'unixepoch') as day,
                    COUNT(*) as turn_count,
                    COALESCE(SUM(tokens_in + tokens_out), 0) as total_tokens,
                    COALESCE(SUM(cost_usd), 0.0) as total_cost,
                    COUNT(DISTINCT session_id) as session_count
             FROM turns
             WHERE timestamp >= ?1
             GROUP BY day
             ORDER BY day ASC",
        )
        .map_err(|e| format!("Query error: {}", e))?;

    let rows = stmt
        .query_map(params![cutoff], |row| {
            Ok(DailyStats {
                date: row.get(0)?,
                turns: row.get::<_, i64>(1)? as u64,
                tokens: row.get::<_, i64>(2)? as u64,
                cost: row.get(3)?,
                tools: 0, // we'll fill these in a second pass
                sessions: row.get::<_, i64>(4)? as u64,
            })
        })
        .map_err(|e| format!("Query error: {}", e))?;

    let mut result: Vec<DailyStats> = Vec::new();
    for row in rows {
        let mut ds = row.map_err(|e| format!("Row error: {}", e))?;

        // Count tools for this day
        let tool_count: i64 = conn
            .query_row(
                "SELECT COALESCE(SUM(json_array_length(tools_used)), 0)
                 FROM turns
                 WHERE date(timestamp, 'unixepoch') = ?1",
                params![ds.date],
                |row| row.get(0),
            )
            .unwrap_or(0);
        ds.tools = tool_count as u64;

        result.push(ds);
    }

    Ok(result)
}

/// TTFT percentile summary over non-null `first_token_ms` rows in a window (#1167).
pub(super) fn ttft_percentiles(
    conn: &Connection,
    since_ts: i64,
) -> Result<TtftPercentiles, String> {
    let mut stmt = conn
        .prepare(
            "SELECT first_token_ms FROM turns
             WHERE timestamp >= ?1 AND first_token_ms IS NOT NULL",
        )
        .map_err(|e| format!("Query error: {}", e))?;
    let samples: Vec<u64> = stmt
        .query_map(params![since_ts], |row| row.get::<_, i64>(0))
        .map_err(|e| format!("Query error: {}", e))?
        .filter_map(Result::ok)
        .filter(|v| *v >= 0)
        .map(|v| v as u64)
        .collect();
    Ok(percentiles::summarize(samples))
}
