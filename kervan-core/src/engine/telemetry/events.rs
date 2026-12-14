//! Bounded, DLP-scrubbed `telemetryEvents` query (#800).

use rusqlite::Connection;

use crate::mesh::wire_scrubber::WireScrubber;

use super::types::{TelemetryEvent, TelemetryEventsPage, ToolCallRecord};

pub const DEFAULT_EVENTS_COUNT: usize = 50;
pub const MAX_EVENTS_COUNT: usize = 200;

/// Parsed keyset cursor `<timestamp>:<kind_rank>:<row_id>`.
/// `kind_rank`: 1 = tool_health event, 0 = turn event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CursorKey {
    timestamp: i64,
    kind_rank: u8,
    id: i64,
}

impl CursorKey {
    fn parse(raw: &str) -> Result<Self, String> {
        let mut parts = raw.split(':');
        let (Some(ts), Some(rank), Some(id), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err("Invalid telemetry cursor: expected '<ts>:<kind>:<id>'".to_string());
        };
        let timestamp = ts
            .parse::<i64>()
            .ok()
            .filter(|v| *v >= 0)
            .ok_or_else(|| "Invalid telemetry cursor timestamp".to_string())?;
        let kind_rank = rank
            .parse::<u8>()
            .ok()
            .filter(|r| *r <= 1)
            .ok_or_else(|| "Invalid telemetry cursor kind".to_string())?;
        let id = id
            .parse::<i64>()
            .ok()
            .filter(|v| *v >= 0)
            .ok_or_else(|| "Invalid telemetry cursor id".to_string())?;
        Ok(Self {
            timestamp,
            kind_rank,
            id,
        })
    }

    fn encode(self) -> String {
        format!("{}:{}:{}", self.timestamp, self.kind_rank, self.id)
    }

    fn sort_tuple(self) -> (i64, u8, i64) {
        (self.timestamp, self.kind_rank, self.id)
    }
}

fn scrub_opt(scrubber: &WireScrubber, text: Option<String>) -> Option<String> {
    text.map(|s| scrubber.scrub_text(&s))
}

/// Query recent turn outcomes and tool-health changes, scrubbed for DLP.
pub fn query_events(
    conn: &Connection,
    count: Option<u32>,
    cursor: Option<&str>,
    since: Option<i64>,
) -> Result<TelemetryEventsPage, String> {
    let limit = count
        .map(|c| (c as usize).clamp(1, MAX_EVENTS_COUNT))
        .unwrap_or(DEFAULT_EVENTS_COUNT);
    let cursor_key = match cursor {
        Some(raw) if !raw.trim().is_empty() => Some(CursorKey::parse(raw.trim())?),
        _ => None,
    };
    let since_ts = since.unwrap_or(i64::MIN);
    let fetch_each = limit + 1;
    let scrubber = WireScrubber::default();

    let mut combined: Vec<(CursorKey, TelemetryEvent)> = Vec::new();
    collect_turn_events(
        conn,
        since_ts,
        fetch_each,
        cursor_key,
        &scrubber,
        &mut combined,
    )?;
    collect_health_events(
        conn,
        since_ts,
        fetch_each,
        cursor_key,
        &scrubber,
        &mut combined,
    )?;

    combined.sort_by_key(|a| std::cmp::Reverse(a.0.sort_tuple()));
    let has_more = combined.len() > limit;
    combined.truncate(limit);
    let next_cursor = has_more
        .then(|| combined.last().map(|(k, _)| k.encode()))
        .flatten();
    let events = combined.into_iter().map(|(_, ev)| ev).collect();

    Ok(TelemetryEventsPage {
        events,
        next_cursor,
        has_more,
    })
}

fn build_paged_sql(
    base_select: &str,
    same_rank: u8,
    earlier_at_same_ts: bool,
    since_ts: i64,
    fetch_limit: usize,
    cursor: Option<CursorKey>,
) -> (String, Vec<rusqlite::types::Value>) {
    let lim = fetch_limit as i64;
    match cursor {
        None => (
            format!("{base_select} WHERE timestamp >= ?1 ORDER BY timestamp DESC, id DESC LIMIT ?2"),
            vec![since_ts.into(), lim.into()],
        ),
        Some(c) if c.kind_rank == same_rank => (
            format!("{base_select} WHERE timestamp >= ?1 AND (timestamp < ?2 OR (timestamp = ?2 AND id < ?3)) ORDER BY timestamp DESC, id DESC LIMIT ?4"),
            vec![since_ts.into(), c.timestamp.into(), c.id.into(), lim.into()],
        ),
        Some(c) if earlier_at_same_ts => (
            format!("{base_select} WHERE timestamp >= ?1 AND timestamp <= ?2 ORDER BY timestamp DESC, id DESC LIMIT ?3"),
            vec![since_ts.into(), c.timestamp.into(), lim.into()],
        ),
        Some(c) => (
            format!("{base_select} WHERE timestamp >= ?1 AND timestamp < ?2 ORDER BY timestamp DESC, id DESC LIMIT ?3"),
            vec![since_ts.into(), c.timestamp.into(), lim.into()],
        ),
    }
}

fn collect_turn_events(
    conn: &Connection,
    since_ts: i64,
    fetch_limit: usize,
    cursor: Option<CursorKey>,
    scrubber: &WireScrubber,
    out: &mut Vec<(CursorKey, TelemetryEvent)>,
) -> Result<(), String> {
    const BASE: &str = "SELECT id, session_id, timestamp, tokens_in, tokens_out, cost_usd, \
         response_time_ms, outcome, error_code, model, tool_calls, tools_used, \
         nudge_trigger, nudge_text_chars, nudge_user_is_question, retry_had_tool_call, origin FROM turns";
    let (sql, bound) = build_paged_sql(BASE, 0, true, since_ts, fetch_limit, cursor);
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("Failed to query turn events: {e}"))?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(bound.iter()), |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, f64>(5)?,
                row.get::<_, i64>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, String>(10)?,
                row.get::<_, String>(11)?,
                row.get::<_, Option<String>>(12)?,
                row.get::<_, Option<i64>>(13)?,
                row.get::<_, Option<i64>>(14)?,
                row.get::<_, Option<i64>>(15)?,
                row.get::<_, Option<String>>(16)?,
            ))
        })
        .map_err(|e| format!("Failed to map turn events: {e}"))?;

    for row in rows.flatten() {
        let key = CursorKey {
            timestamp: row.2,
            kind_rank: 0,
            id: row.0,
        };
        let mut tool_calls: Vec<ToolCallRecord> = serde_json::from_str(&row.10).unwrap_or_default();
        if tool_calls.is_empty() {
            let names: Vec<String> = serde_json::from_str(&row.11).unwrap_or_default();
            tool_calls = names
                .into_iter()
                .map(|tool_name| ToolCallRecord::named(tool_name, "unknown"))
                .collect();
        }
        for tc in &mut tool_calls {
            tc.tool_name = scrubber.scrub_text(&tc.tool_name);
            tc.permission_decision = scrubber.scrub_text(&tc.permission_decision);
        }
        out.push((
            key,
            TelemetryEvent {
                id: row.0,
                kind: "turn".to_string(),
                timestamp: row.2,
                session_id: Some(scrubber.scrub_text(&row.1)),
                model: (!row.9.is_empty()).then(|| scrubber.scrub_text(&row.9)),
                outcome: Some(scrubber.scrub_text(&row.7)),
                error_code: scrub_opt(scrubber, row.8),
                duration_ms: Some(row.6.max(0) as u64),
                tokens_in: Some(row.3.max(0) as u64),
                tokens_out: Some(row.4.max(0) as u64),
                cost_usd: Some(row.5),
                tool_calls,
                tool_name: None,
                tool_status: None,
                detail: None,
                // Promise-guard firing (#1058): scrubbed trigger, plain
                // counters/flags; absent (None) on ordinary turns.
                nudge_trigger: scrub_opt(scrubber, row.12),
                nudge_text_chars: row.13.map(|v| v.max(0) as u64),
                nudge_user_is_question: row.14.map(|v| v != 0),
                retry_had_tool_call: row.15.map(|v| v != 0),
                // Spawning-path origin (#1106): closed-enum wire names
                // from the store; scrubbed like every other field.
                origin: scrub_opt(scrubber, row.16),
            },
        ));
    }
    Ok(())
}

fn collect_health_events(
    conn: &Connection,
    since_ts: i64,
    fetch_limit: usize,
    cursor: Option<CursorKey>,
    scrubber: &WireScrubber,
    out: &mut Vec<(CursorKey, TelemetryEvent)>,
) -> Result<(), String> {
    const BASE: &str = "SELECT id, timestamp, tool_name, status, consecutive_failures, detail FROM tool_health_events";
    let (sql, bound) = build_paged_sql(BASE, 1, false, since_ts, fetch_limit, cursor);
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("Failed to query tool_health_events: {e}"))?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(bound.iter()), |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, Option<String>>(5)?,
            ))
        })
        .map_err(|e| format!("Failed to map tool_health_events: {e}"))?;

    for row in rows.flatten() {
        let key = CursorKey {
            timestamp: row.1,
            kind_rank: 1,
            id: row.0,
        };
        out.push((
            key,
            TelemetryEvent {
                id: row.0,
                kind: "tool_health".to_string(),
                timestamp: row.1,
                session_id: None,
                model: None,
                outcome: None,
                error_code: None,
                duration_ms: None,
                tokens_in: None,
                tokens_out: None,
                cost_usd: None,
                tool_calls: Vec::new(),
                tool_name: Some(scrubber.scrub_text(&row.2)),
                tool_status: Some(scrubber.scrub_text(&row.3)),
                detail: scrub_opt(scrubber, row.5)
                    .or_else(|| Some(format!("consecutive_failures={}", row.4.max(0)))),
                nudge_trigger: None,
                nudge_text_chars: None,
                nudge_user_is_question: None,
                retry_had_tool_call: None,
                origin: None,
            },
        ));
    }
    Ok(())
}
