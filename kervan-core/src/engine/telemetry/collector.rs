//! Telemetry data collector backed by SQLite.
//!
//! The `TelemetryCollector` records per-turn and per-session metrics
//! to `~/.kervan/telemetry.db`. It provides aggregated queries for
//! usage stats, tool usage, daily stats, and session history.

use rusqlite::{params, Connection};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

use super::retention::{self, TelemetryRetentionPolicy, PRUNE_EVERY_N_TURNS};
use super::types::{
    parse_tool_calls, DailyStats, PromiseGuardRecord, SessionSnapshot, ShellUsageEntry,
    TelemetryEventsPage, ToolCallRecord, ToolUsageStat, TurnMetrics, TurnOutcome, UsageStats,
};
use crate::engine::tool_health::ToolHealthRecord;
use crate::mesh::wire_scrubber::WireScrubber;

/// Default path for the telemetry database: `$KERVAN_HOME/telemetry.db`, else
/// `<user home>/.kervan/telemetry.db`, else the empty "no state root" sentinel
/// (opening fails, `TelemetryCollector::new` reports it) — never `/tmp` or a
/// cwd-relative `./.kervan` (#669).
fn default_db_path() -> PathBuf {
    crate::brand::state_path("telemetry.db")
}

/// Collects and queries telemetry data from a local SQLite database.
pub struct TelemetryCollector {
    conn: Mutex<Connection>,
    stored_path: PathBuf,
    enabled: AtomicBool,
    retention: Mutex<TelemetryRetentionPolicy>,
    writes_since_prune: AtomicU64,
    /// Scrubber for any content-derived string that reaches the store (shell
    /// program names, #886). Default has no exact secrets registered; the
    /// daemon installs one built from `config.wire_secret_values()` so a
    /// configured secret never lands in `telemetry.db`.
    scrubber: WireScrubber,
}

impl TelemetryCollector {
    /// Path of the underlying telemetry database.
    pub fn db_path(&self) -> &std::path::Path {
        // Reconstructed from the connection is impossible; stored at open.
        self.stored_path.as_path()
    }

    /// Install the daemon's secret-aware scrubber (see the field doc).
    pub fn set_scrubber(&mut self, scrubber: WireScrubber) {
        self.scrubber = scrubber;
    }

    /// The scrubber applied to content-derived store writes (#886).
    pub fn scrubber(&self) -> &WireScrubber {
        &self.scrubber
    }

    /// Create a new collector using the default database path.
    /// Initializes the schema if needed.
    pub fn new() -> Result<Self, String> {
        Self::with_path(&default_db_path())
    }

    /// Create a new collector with a custom database path.
    /// Initializes the schema if needed.
    pub fn with_path(path: &PathBuf) -> Result<Self, String> {
        if path.as_os_str().is_empty() {
            return Err("Telemetry database path is empty (no state root)".to_string());
        }
        // Ensure parent directory exists
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed to create telemetry directory: {}", e))?;
            }
        }

        let conn = Connection::open(path)
            .map_err(|e| format!("Failed to open telemetry database: {}", e))?;

        let collector = Self {
            conn: Mutex::new(conn),
            stored_path: path.clone(),
            enabled: AtomicBool::new(true),
            retention: Mutex::new(TelemetryRetentionPolicy::default()),
            writes_since_prune: AtomicU64::new(0),
            scrubber: WireScrubber::default(),
        };
        collector.init_schema()?;
        Ok(collector)
    }

    /// Update the retention policy (global config only) (#800).
    pub fn set_retention_policy(&self, policy: TelemetryRetentionPolicy) {
        *self.retention.lock().unwrap_or_else(|e| e.into_inner()) = policy;
    }

    /// Run retention pruning now (#800).
    pub fn prune_now(&self) -> Result<usize, String> {
        let policy = self
            .retention
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let conn = self.conn.lock().map_err(|e| format!("Lock error: {}", e))?;
        retention::prune_conn(&conn, &policy, chrono::Utc::now().timestamp())
    }

    /// Enable or disable event recording on this collector.
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }

    /// Whether this collector currently records events.
    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// Flush pending writes before shutdown. Writes autocommits, but a WAL
    /// checkpoint makes the state durable on a `process::exit` path that skips
    /// the connection's Drop (#573 finding 4).
    pub fn flush(&self) {
        if let Ok(conn) = self.conn.lock() {
            let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        }
    }

    /// Initialize the database schema and run idempotent migrations.
    fn init_schema(&self) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| format!("Lock error: {}", e))?;
        super::schema::init_and_migrate(&conn)
    }

    // ── Recording ──────────────────────────────────────────────

    /// Record a single conversation turn (legacy helper, defaults to `completed`).
    pub fn record_turn(
        &self,
        session_id: &str,
        tokens_in: u64,
        tokens_out: u64,
        cost: f64,
        response_time_ms: u64,
        tools: Vec<String>,
    ) -> Result<(), String> {
        let calls = tools
            .into_iter()
            .map(|tool_name| ToolCallRecord::named(tool_name, "allow"))
            .collect();
        self.record_turn_detailed(
            session_id,
            tokens_in,
            tokens_out,
            cost,
            response_time_ms,
            TurnOutcome::Completed,
            None,
            "",
            calls,
        )
    }

    /// Record a turn with terminal outcome, nullable error code, model, and
    /// structured per-tool call records (#799), enforcing bounded retention (#800).
    #[allow(clippy::too_many_arguments)]
    pub fn record_turn_detailed(
        &self,
        session_id: &str,
        tokens_in: u64,
        tokens_out: u64,
        cost: f64,
        response_time_ms: u64,
        outcome: TurnOutcome,
        error_code: Option<&str>,
        model: &str,
        tool_calls: Vec<ToolCallRecord>,
    ) -> Result<(), String> {
        self.record_turn_detailed_with_nudge(
            session_id,
            tokens_in,
            tokens_out,
            cost,
            response_time_ms,
            outcome,
            error_code,
            model,
            tool_calls,
            None,
            None,
        )
    }

    /// Record a detailed turn plus the promise-guard firing it followed
    /// (#1058) and its spawning-path origin (#1106). `nudge_trigger` is
    /// scrubbed like every other free-text column even though the guard
    /// only ever writes its three literals; `origin` comes from the
    /// closed `TurnOrigin` enum, so its wire name needs no scrubbing.
    /// Backward-compatible wrapper: `TurnMetrics::default()` (`first_token_ms`
    /// NULL, `attempts` 1) keeps older callers unchanged (#1167).
    #[allow(clippy::too_many_arguments)]
    pub fn record_turn_detailed_with_nudge(
        &self,
        session_id: &str,
        tokens_in: u64,
        tokens_out: u64,
        cost: f64,
        response_time_ms: u64,
        outcome: TurnOutcome,
        error_code: Option<&str>,
        model: &str,
        tool_calls: Vec<ToolCallRecord>,
        nudge: Option<PromiseGuardRecord>,
        origin: Option<super::types::TurnOrigin>,
    ) -> Result<(), String> {
        self.record_turn_detailed_with_metrics(
            session_id,
            tokens_in,
            tokens_out,
            cost,
            response_time_ms,
            outcome,
            error_code,
            model,
            tool_calls,
            nudge,
            origin,
            TurnMetrics::default(),
        )
    }

    /// [`record_turn_detailed_with_nudge`] plus per-turn TTFT and attempt
    /// count (#1167), stored on `first_token_ms`/`attempts`. `attempts` is
    /// floored at 1 so a zero-attempt terminal row matches the legacy default.
    #[allow(clippy::too_many_arguments)]
    pub fn record_turn_detailed_with_metrics(
        &self,
        session_id: &str,
        tokens_in: u64,
        tokens_out: u64,
        cost: f64,
        response_time_ms: u64,
        outcome: TurnOutcome,
        error_code: Option<&str>,
        model: &str,
        tool_calls: Vec<ToolCallRecord>,
        nudge: Option<PromiseGuardRecord>,
        origin: Option<super::types::TurnOrigin>,
        metrics: TurnMetrics,
    ) -> Result<(), String> {
        if !self.is_enabled() {
            return Ok(());
        }
        let now = chrono::Utc::now().timestamp();
        let scrubber = &self.scrubber;
        let tool_names: Vec<&str> = tool_calls.iter().map(|c| c.tool_name.as_str()).collect();
        let tools_json = serde_json::to_string(&tool_names).unwrap_or_else(|_| "[]".to_string());
        let calls_json = serde_json::to_string(&tool_calls).unwrap_or_else(|_| "[]".to_string());
        let scrubbed_err = error_code.map(|c| scrubber.scrub_text(c));
        let scrubbed_model = scrubber.scrub_text(model);

        let policy = self
            .retention
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let conn = self.conn.lock().map_err(|e| format!("Lock error: {}", e))?;
        // Promise-guard fields (#1058): scrubbed trigger, plain numbers/flags.
        let (nudge_trigger, nudge_text_chars, nudge_user_is_question, nudge_retry_had_tool_call) =
            match nudge {
                Some(n) => (
                    Some(scrubber.scrub_text(n.trigger)),
                    Some(n.text_chars as i64),
                    Some(n.user_is_question as i64),
                    Some(n.retry_had_tool_call as i64),
                ),
                None => (None, None, None, None),
            };
        let attempts = metrics.attempts.max(1) as i64;
        let first_token_ms = metrics.first_token_ms.map(|v| v as i64);
        conn.execute(
            "INSERT INTO turns (session_id, timestamp, tokens_in, tokens_out, cost_usd, response_time_ms, tools_used, outcome, error_code, model, tool_calls, nudge_trigger, nudge_text_chars, nudge_user_is_question, retry_had_tool_call, origin, first_token_ms, attempts)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
            params![
                session_id,
                now,
                tokens_in as i64,
                tokens_out as i64,
                cost,
                response_time_ms as i64,
                tools_json,
                outcome.as_str(),
                scrubbed_err,
                scrubbed_model,
                calls_json,
                nudge_trigger,
                nudge_text_chars,
                nudge_user_is_question,
                nudge_retry_had_tool_call,
                origin.map(|o| o.as_str()),
                first_token_ms,
                attempts,
            ],
        )
        .map_err(|e| format!("Failed to record turn: {}", e))?;

        let count = self.writes_since_prune.fetch_add(1, Ordering::Relaxed) + 1;
        if count.is_multiple_of(PRUNE_EVERY_N_TURNS) {
            let _ = retention::prune_conn(&conn, &policy, now);
        }
        Ok(())
    }

    pub fn save_tool_health(&self, records: &[ToolHealthRecord]) -> Result<(), String> {
        if !self.is_enabled() {
            return Ok(());
        }
        let conn = self.conn.lock().map_err(|e| format!("Lock error: {}", e))?;
        super::tool_health_store::save_tool_health(&conn, records, &self.scrubber)
    }

    pub fn load_tool_health(&self) -> Result<Vec<ToolHealthRecord>, String> {
        let conn = self.conn.lock().map_err(|e| format!("Lock error: {}", e))?;
        super::tool_health_store::load_tool_health(&conn)
    }

    /// Persist shell-usage invocation counters (#886). Sync: the lock is never
    /// held across an `.await`.
    pub fn save_shell_usage(&self, entries: &[(String, u32)]) -> Result<(), String> {
        if !self.is_enabled() || entries.is_empty() {
            return Ok(());
        }
        let now = chrono::Utc::now().timestamp();
        let conn = self.conn.lock().map_err(|e| format!("Lock error: {}", e))?;
        super::shell_usage_store::save_shell_usage(&conn, entries, now, &self.scrubber)
    }

    /// Load the persisted shell-usage counters, most-used first (#886).
    pub fn load_shell_usage(&self, limit: u32) -> Result<Vec<ShellUsageEntry>, String> {
        let conn = self.conn.lock().map_err(|e| format!("Lock error: {}", e))?;
        super::shell_usage_store::load_shell_usage(&conn, limit)
    }

    /// Persist policy-refusal shape counters (#1403). Sync: no lock across await.
    pub fn save_policy_refusals(&self, entries: &[(String, String, u32)]) -> Result<(), String> {
        if !self.is_enabled() || entries.is_empty() {
            return Ok(());
        }
        let now = chrono::Utc::now().timestamp();
        let conn = self.conn.lock().map_err(|e| format!("Lock error: {}", e))?;
        super::refusal_store::save_policy_refusals(&conn, entries, now, &self.scrubber)
    }

    /// Load persisted policy-refusal counters, most-used first (#1403).
    pub fn load_policy_refusals(
        &self,
        limit: u32,
    ) -> Result<Vec<super::refusal_store::PolicyRefusalRow>, String> {
        let conn = self.conn.lock().map_err(|e| format!("Lock error: {}", e))?;
        super::refusal_store::load_policy_refusals(&conn, limit)
    }

    pub fn query_events(
        &self,
        count: Option<u32>,
        cursor: Option<&str>,
        since: Option<i64>,
    ) -> Result<TelemetryEventsPage, String> {
        let conn = self.conn.lock().map_err(|e| format!("Lock error: {}", e))?;
        super::events::query_events(&conn, count, cursor, since, &self.scrubber)
    }

    /// Record a completed session. Updates the session entry with final stats.
    #[allow(clippy::too_many_arguments)]
    pub fn record_session(
        &self,
        session_id: &str,
        start_time: i64,
        end_time: i64,
        turns: u64,
        total_tokens: u64,
        total_cost: f64,
        tools_used: u64,
        files_changed: u64,
    ) -> Result<(), String> {
        if !self.is_enabled() {
            return Ok(());
        }
        let conn = self.conn.lock().map_err(|e| format!("Lock error: {}", e))?;
        conn.execute(
            "INSERT INTO sessions (session_id, start_time, end_time, turns, total_tokens, total_cost, tools_used, files_changed)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(session_id) DO UPDATE SET
                end_time = excluded.end_time,
                turns = excluded.turns,
                total_tokens = excluded.total_tokens,
                total_cost = excluded.total_cost,
                tools_used = excluded.tools_used,
                files_changed = excluded.files_changed",
            params![
                session_id,
                start_time,
                end_time,
                turns as i64,
                total_tokens as i64,
                total_cost,
                tools_used as i64,
                files_changed as i64,
            ],
        )
        .map_err(|e| format!("Failed to record session: {}", e))?;

        Ok(())
    }

    // ── Queries ────────────────────────────────────────────────

    /// Get aggregated usage statistics across all sessions (or since `since`).
    pub fn get_stats(&self) -> Result<UsageStats, String> {
        self.get_stats_since(None)
    }

    pub fn get_stats_since(&self, since: Option<i64>) -> Result<UsageStats, String> {
        let conn = self.conn.lock().map_err(|e| format!("Lock error: {}", e))?;
        let since_ts = since.unwrap_or(i64::MIN);
        let mut stats = UsageStats::default();

        let mut stmt = conn
            .prepare(
                "SELECT COUNT(*), COALESCE(SUM(tokens_in + tokens_out), 0),
                        COALESCE(SUM(cost_usd), 0.0),
                        COALESCE(AVG(response_time_ms), 0.0),
                        MIN(timestamp), MAX(timestamp),
                        COALESCE(SUM(CASE WHEN outcome = 'failed' THEN 1 ELSE 0 END), 0),
                        COALESCE(SUM(CASE WHEN outcome = 'aborted' THEN 1 ELSE 0 END), 0)
                 FROM turns
                 WHERE timestamp >= ?1",
            )
            .map_err(|e| format!("Query error: {}", e))?;

        let row = stmt
            .query_row(params![since_ts], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, f64>(2)?,
                    row.get::<_, f64>(3)?,
                    row.get::<_, Option<i64>>(4)?,
                    row.get::<_, Option<i64>>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, i64>(7)?,
                ))
            })
            .map_err(|e| format!("Query error: {}", e))?;

        stats.total_turns = row.0 as u64;
        stats.total_tokens = row.1 as u64;
        stats.total_cost_usd = row.2;
        stats.avg_response_time_ms = row.3;
        stats.first_recorded_at = row.4;
        stats.last_recorded_at = row.5;
        stats.failed_turns = row.6.max(0) as u64;
        stats.aborted_turns = row.7.max(0) as u64;

        // Promise-guard aggregate (#1058): counts by trigger and how many
        // retry turns produced a tool call. NULL-trigger rows (ordinary
        // turns) are excluded by the WHERE; an empty window reads as 0,
        // never as a missing field.
        let mut nudge_stmt = conn
            .prepare(
                "SELECT nudge_trigger, COUNT(*), \
                        COALESCE(SUM(CASE WHEN retry_had_tool_call = 1 THEN 1 ELSE 0 END), 0) \
                 FROM turns \
                 WHERE timestamp >= ?1 AND nudge_trigger IS NOT NULL \
                 GROUP BY nudge_trigger",
            )
            .map_err(|e| format!("Query error: {}", e))?;
        let nudge_rows = nudge_stmt
            .query_map(params![since_ts], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })
            .map_err(|e| format!("Query error: {}", e))?;
        for entry in nudge_rows {
            let (trigger, count, retry_tool_calls) =
                entry.map_err(|e| format!("Query error: {}", e))?;
            *stats.promise_nudges_by_trigger.entry(trigger).or_insert(0) = count.max(0) as u64;
            stats.promise_nudge_retry_tool_calls += retry_tool_calls.max(0) as u64;
        }

        // Spawning-path split (#1106): per-origin turn counts and token
        // totals. NULL-origin ordinary turns are excluded (they are the
        // un-attributed remainder: total - sum(by_origin)).
        let mut origin_stmt = conn
            .prepare(
                "SELECT origin, COUNT(*), COALESCE(SUM(tokens_in + tokens_out), 0) \
                 FROM turns \
                 WHERE timestamp >= ?1 AND origin IS NOT NULL \
                 GROUP BY origin",
            )
            .map_err(|e| format!("Query error: {}", e))?;
        let origin_rows = origin_stmt
            .query_map(params![since_ts], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })
            .map_err(|e| format!("Query error: {}", e))?;
        for entry in origin_rows {
            let (origin, count, tokens) = entry.map_err(|e| format!("Query error: {}", e))?;
            *stats.turns_by_origin.entry(origin.clone()).or_insert(0) = count.max(0) as u64;
            *stats.tokens_by_origin.entry(origin).or_insert(0) = tokens.max(0) as u64;
        }

        let ttft = super::collector_queries::ttft_percentiles(&conn, since_ts)?;
        stats.ttft_ms_p50 = ttft.p50;
        stats.ttft_ms_p90 = ttft.p90;
        stats.ttft_ms_p99 = ttft.p99;
        stats.ttft_sample_count = ttft.samples;

        let mut tool_stmt = conn
            .prepare("SELECT tools_used FROM turns WHERE timestamp >= ?1")
            .map_err(|e| format!("Query error: {}", e))?;
        let tool_rows = tool_stmt
            .query_map(params![since_ts], |row| row.get::<_, String>(0))
            .map_err(|e| format!("Query error: {}", e))?;

        let mut tool_counts: std::collections::HashMap<String, u64> =
            std::collections::HashMap::new();
        let mut total_tools = 0u64;
        for tools_json in tool_rows.flatten() {
            if let Ok(tools) = serde_json::from_str::<Vec<String>>(&tools_json) {
                total_tools += tools.len() as u64;
                for tool in tools {
                    *tool_counts.entry(tool).or_insert(0) += 1;
                }
            }
        }
        stats.total_tools_called = total_tools;

        let session_count: i64 = if since.is_some() {
            conn.query_row(
                "SELECT COUNT(DISTINCT session_id) FROM turns WHERE timestamp >= ?1",
                params![since_ts],
                |row| row.get(0),
            )
            .unwrap_or(0)
        } else {
            conn.query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
                .unwrap_or(0)
        };
        stats.sessions_count = session_count as u64;
        stats.most_used_tool = tool_counts
            .into_iter()
            .max_by_key(|(_, count)| *count)
            .map(|(name, _)| name);
        let files_modified: i64 = conn
            .query_row(
                "SELECT COALESCE(SUM(files_changed), 0) FROM sessions",
                [],
                |row| row.get(0),
            )
            .unwrap_or(0);
        stats.files_modified = files_modified as u64;

        Ok(stats)
    }

    /// Get per-tool usage statistics across all turns.
    pub fn get_tool_usage(&self) -> Result<Vec<ToolUsageStat>, String> {
        let conn = self.conn.lock().map_err(|e| format!("Lock error: {}", e))?;

        let mut stmt = conn
            .prepare("SELECT tools_used, tool_calls FROM turns")
            .map_err(|e| format!("Query error: {}", e))?;

        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|e| format!("Query error: {}", e))?;

        let mut tool_map: std::collections::HashMap<String, (ToolUsageStat, u64)> =
            std::collections::HashMap::new();

        for (tools_json, calls_json) in rows.flatten() {
            // Tolerant parse (#1400): an unknown future `kind` must not
            // drop the whole turn — see `parse_tool_calls`.
            let calls = parse_tool_calls(&calls_json);
            if !calls.is_empty() {
                for call in calls.into_iter().filter(ToolCallRecord::is_accounted) {
                    let (entry, dur_sum) = tool_map
                        .entry(call.tool_name.clone())
                        .or_insert_with(|| (ToolUsageStat::new(call.tool_name), 0));
                    entry.call_count += 1;
                    if call.success {
                        entry.success_count += 1;
                    } else {
                        entry.error_count += 1;
                    }
                    *dur_sum += call.duration_ms;
                }
                continue;
            }
            if let Ok(tools) = serde_json::from_str::<Vec<String>>(&tools_json) {
                for tool in tools {
                    let (entry, _) = tool_map
                        .entry(tool.clone())
                        .or_insert_with(|| (ToolUsageStat::new(tool), 0));
                    entry.call_count += 1;
                    entry.success_count += 1;
                }
            }
        }

        let mut result: Vec<ToolUsageStat> = tool_map
            .into_values()
            .map(|(mut stat, dur_sum)| {
                if stat.call_count > 0 {
                    stat.avg_duration_ms = dur_sum as f64 / stat.call_count as f64;
                }
                stat
            })
            .collect();
        result.sort_by_key(|a| std::cmp::Reverse(a.call_count));

        Ok(result)
    }

    /// Get daily aggregated statistics for the last `days` days.
    pub fn get_daily_stats(&self, days: u32) -> Result<Vec<DailyStats>, String> {
        let conn = self.conn.lock().map_err(|e| format!("Lock error: {}", e))?;
        super::collector_queries::get_daily_stats(&conn, days)
    }

    /// Get session snapshots, most recent first, up to `limit`.
    pub fn get_sessions(&self, limit: u32) -> Result<Vec<SessionSnapshot>, String> {
        let conn = self.conn.lock().map_err(|e| format!("Lock error: {}", e))?;

        let mut stmt = conn
            .prepare(
                "SELECT session_id, start_time, end_time, turns,
                        total_tokens, total_cost, tools_used, files_changed
                 FROM sessions
                 ORDER BY start_time DESC
                 LIMIT ?1",
            )
            .map_err(|e| format!("Query error: {}", e))?;

        let rows = stmt
            .query_map(params![limit as i64], |row| {
                Ok(SessionSnapshot {
                    session_id: row.get(0)?,
                    start_time: row.get(1)?,
                    end_time: row.get(2)?,
                    turns: row.get::<_, i64>(3)? as u64,
                    tokens: row.get::<_, i64>(4)? as u64,
                    cost: row.get(5)?,
                    tools_used: row.get::<_, i64>(6)? as u64,
                    files_changed: row.get::<_, i64>(7)? as u64,
                })
            })
            .map_err(|e| format!("Query error: {}", e))?;

        let mut result = Vec::new();
        for row in rows {
            result.push(row.map_err(|e| format!("Row error: {}", e))?);
        }

        Ok(result)
    }
}
