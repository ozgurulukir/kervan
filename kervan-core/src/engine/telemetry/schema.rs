//! SQLite schema initialization and idempotent column migrations (#799, #800).

use std::collections::HashSet;

use rusqlite::Connection;

const BASE_SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS turns (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    timestamp INTEGER NOT NULL,
    tokens_in INTEGER NOT NULL DEFAULT 0,
    tokens_out INTEGER NOT NULL DEFAULT 0,
    cost_usd REAL NOT NULL DEFAULT 0.0,
    response_time_ms INTEGER NOT NULL DEFAULT 0,
    tools_used TEXT NOT NULL DEFAULT '[]',
    outcome TEXT NOT NULL DEFAULT 'completed',
    error_code TEXT,
    model TEXT NOT NULL DEFAULT '',
    tool_calls TEXT NOT NULL DEFAULT '[]',
    nudge_trigger TEXT,
    nudge_text_chars INTEGER,
    nudge_user_is_question INTEGER,
    retry_had_tool_call INTEGER,
    origin TEXT,
    first_token_ms INTEGER,
    attempts INTEGER NOT NULL DEFAULT 1
);

CREATE TABLE IF NOT EXISTS sessions (
    session_id TEXT PRIMARY KEY,
    start_time INTEGER NOT NULL,
    end_time INTEGER,
    turns INTEGER NOT NULL DEFAULT 0,
    total_tokens INTEGER NOT NULL DEFAULT 0,
    total_cost REAL NOT NULL DEFAULT 0.0,
    tools_used INTEGER NOT NULL DEFAULT 0,
    files_changed INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS tool_health_state (
    tool_name TEXT PRIMARY KEY,
    total_calls INTEGER NOT NULL DEFAULT 0,
    success_count INTEGER NOT NULL DEFAULT 0,
    failure_count INTEGER NOT NULL DEFAULT 0,
    timeout_count INTEGER NOT NULL DEFAULT 0,
    recent_failures TEXT NOT NULL DEFAULT '[]',
    status TEXT NOT NULL DEFAULT 'Healthy',
    consecutive_failures INTEGER NOT NULL DEFAULT 0,
    last_status_change TEXT NOT NULL DEFAULT '',
    updated_at INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS tool_health_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    timestamp INTEGER NOT NULL,
    tool_name TEXT NOT NULL,
    status TEXT NOT NULL,
    consecutive_failures INTEGER NOT NULL DEFAULT 0,
    detail TEXT
);

CREATE TABLE IF NOT EXISTS shell_usage (
    program     TEXT    NOT NULL,
    shape_mask  INTEGER NOT NULL DEFAULT 0,
    invocations INTEGER NOT NULL DEFAULT 0,
    last_used   INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(program, shape_mask)
);

-- Policy refusals (#1403): counters only. `programs` is a comma-joined,
-- bounded list of argv0 basenames, never command text, arguments, or paths.
CREATE TABLE IF NOT EXISTS policy_refusals (
    refusal_kind TEXT    NOT NULL,
    programs     TEXT    NOT NULL,
    shape_mask   INTEGER NOT NULL DEFAULT 0,
    refusals     INTEGER NOT NULL DEFAULT 0,
    last_used    INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(refusal_kind, programs, shape_mask)
);

CREATE INDEX IF NOT EXISTS idx_turns_session ON turns(session_id);
CREATE INDEX IF NOT EXISTS idx_turns_timestamp ON turns(timestamp);
CREATE INDEX IF NOT EXISTS idx_sessions_start ON sessions(start_time);
CREATE INDEX IF NOT EXISTS idx_tool_health_events_ts ON tool_health_events(timestamp);
CREATE INDEX IF NOT EXISTS idx_shell_usage_invocations ON shell_usage(invocations);
CREATE INDEX IF NOT EXISTS idx_policy_refusals_refusals ON policy_refusals(refusals);
";

const TURN_MIGRATIONS: &[(&str, &str)] = &[
    (
        "outcome",
        "ALTER TABLE turns ADD COLUMN outcome TEXT NOT NULL DEFAULT 'completed'",
    ),
    ("error_code", "ALTER TABLE turns ADD COLUMN error_code TEXT"),
    (
        "model",
        "ALTER TABLE turns ADD COLUMN model TEXT NOT NULL DEFAULT ''",
    ),
    (
        "tool_calls",
        "ALTER TABLE turns ADD COLUMN tool_calls TEXT NOT NULL DEFAULT '[]'",
    ),
    // Promise-guard measurement (#1058): nullable, no backfill — a row
    // without a trigger is an ordinary turn, never an error.
    (
        "nudge_trigger",
        "ALTER TABLE turns ADD COLUMN nudge_trigger TEXT",
    ),
    (
        "nudge_text_chars",
        "ALTER TABLE turns ADD COLUMN nudge_text_chars INTEGER",
    ),
    (
        "nudge_user_is_question",
        "ALTER TABLE turns ADD COLUMN nudge_user_is_question INTEGER",
    ),
    (
        "retry_had_tool_call",
        "ALTER TABLE turns ADD COLUMN retry_had_tool_call INTEGER",
    ),
    // Spawning-path attribution (#1106): nullable, no backfill — NULL
    // is an ordinary (user-driven) turn, mirroring the nudge columns.
    ("origin", "ALTER TABLE turns ADD COLUMN origin TEXT"),
    // TTFT & retry attempts (#1167): nullable first-token latency with no
    // backfill (legacy rows have no measurement), attempts default 1 for
    // every historical row (a recorded turn always made at least one call).
    (
        "first_token_ms",
        "ALTER TABLE turns ADD COLUMN first_token_ms INTEGER",
    ),
    (
        "attempts",
        "ALTER TABLE turns ADD COLUMN attempts INTEGER NOT NULL DEFAULT 1",
    ),
];

/// Initialize tables and apply idempotent column migrations for pre-P2 DBs.
pub fn init_and_migrate(conn: &Connection) -> Result<(), String> {
    let _ = conn.busy_timeout(std::time::Duration::from_secs(5));
    let _ = conn.execute_batch("PRAGMA journal_mode = WAL;");
    conn.execute_batch(BASE_SCHEMA_SQL)
        .map_err(|e| format!("Failed to init telemetry schema: {e}"))?;

    let mut stmt = conn
        .prepare("PRAGMA table_info(turns)")
        .map_err(|e| format!("Failed to inspect turns columns: {e}"))?;
    let cols: HashSet<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|e| format!("Failed to read turns columns: {e}"))?
        .filter_map(Result::ok)
        .collect();

    for (name, sql) in TURN_MIGRATIONS {
        if !cols.contains(*name) {
            conn.execute(sql, [])
                .map_err(|e| format!("Failed to migrate turns.{name}: {e}"))?;
        }
    }
    conn.execute_batch("CREATE INDEX IF NOT EXISTS idx_turns_outcome ON turns(outcome);")
        .map_err(|e| format!("Failed to create turns.outcome index: {e}"))?;
    Ok(())
}
