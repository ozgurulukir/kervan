//! Retention and bounded pruning for `telemetry.db` (#800).

use rusqlite::{params, Connection};

use crate::config::KervanConfig;

pub const DEFAULT_TELEMETRY_MAX_ROWS: u64 = 50_000;
pub const MIN_TELEMETRY_MAX_ROWS: u64 = 100;
pub const MAX_TELEMETRY_MAX_ROWS: u64 = 1_000_000;

pub const DEFAULT_TELEMETRY_RETENTION_DAYS: u64 = 90;
pub const MAX_TELEMETRY_RETENTION_DAYS: u64 = 3_650;
pub const PRUNE_EVERY_N_TURNS: u64 = 100;
const MAX_HEALTH_EVENTS: u64 = 10_000;

pub const fn default_telemetry_max_rows() -> u64 {
    DEFAULT_TELEMETRY_MAX_ROWS
}

pub const fn default_telemetry_retention_days() -> u64 {
    DEFAULT_TELEMETRY_RETENTION_DAYS
}

/// Global-config-only retention caps for `turns` and `tool_health_events`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TelemetryRetentionPolicy {
    pub max_rows: u64,
    pub retention_days: u64,
}

impl Default for TelemetryRetentionPolicy {
    fn default() -> Self {
        Self {
            max_rows: DEFAULT_TELEMETRY_MAX_ROWS,
            retention_days: DEFAULT_TELEMETRY_RETENTION_DAYS,
        }
    }
}

impl TelemetryRetentionPolicy {
    pub fn from_config(config: &KervanConfig) -> Self {
        Self::new(config.telemetry_max_rows, config.telemetry_retention_days)
    }

    pub fn new(max_rows: u64, retention_days: u64) -> Self {
        let max_rows = if max_rows == 0 {
            DEFAULT_TELEMETRY_MAX_ROWS
        } else {
            max_rows.clamp(MIN_TELEMETRY_MAX_ROWS, MAX_TELEMETRY_MAX_ROWS)
        };
        let retention_days = if retention_days == 0 {
            DEFAULT_TELEMETRY_RETENTION_DAYS
        } else {
            retention_days.min(MAX_TELEMETRY_RETENTION_DAYS)
        };
        Self {
            max_rows,
            retention_days,
        }
    }
}

/// Delete expired and excess rows from `turns` and `tool_health_events`.
pub fn prune_conn(
    conn: &Connection,
    policy: &TelemetryRetentionPolicy,
    now_secs: i64,
) -> Result<usize, String> {
    let cutoff = now_secs.saturating_sub((policy.retention_days as i64).saturating_mul(86_400));
    let mut removed = 0usize;

    removed += conn
        .execute("DELETE FROM turns WHERE timestamp < ?1", params![cutoff])
        .map_err(|e| format!("Failed to age-prune telemetry turns: {e}"))?;
    removed += conn
        .execute(
            "DELETE FROM tool_health_events WHERE timestamp < ?1",
            params![cutoff],
        )
        .map_err(|e| format!("Failed to age-prune tool_health_events: {e}"))?;

    removed += conn
        .execute(
            "DELETE FROM turns WHERE id NOT IN (SELECT id FROM turns ORDER BY id DESC LIMIT ?1)",
            params![policy.max_rows as i64],
        )
        .map_err(|e| format!("Failed to cap telemetry turns: {e}"))?;

    let health_cap = policy.max_rows.min(MAX_HEALTH_EVENTS);
    removed += conn
        .execute(
            "DELETE FROM tool_health_events WHERE id NOT IN (SELECT id FROM tool_health_events ORDER BY id DESC LIMIT ?1)",
            params![health_cap as i64],
        )
        .map_err(|e| format!("Failed to cap tool_health_events: {e}"))?;

    Ok(removed)
}

/// Open and initialize the daemon's telemetry collector: apply config-driven
/// enabled/retention settings, prune stale rows, and restore persisted tool
/// health records (#799, #800).
pub fn open_for_daemon(
    config: &KervanConfig,
    tool_health: &crate::engine::tool_health::ToolHealthTracker,
) -> Option<std::sync::Arc<super::collector::TelemetryCollector>> {
    match super::collector::TelemetryCollector::new() {
        Ok(mut c) => {
            c.set_enabled(config.telemetry_enabled);
            c.set_retention_policy(TelemetryRetentionPolicy::from_config(config));
            // Same exact-secret list as the wire (#643), so a configured
            // secret can never land in telemetry.db via a program name (#886).
            c.set_scrubber(crate::mesh::wire_scrubber::WireScrubber::new(
                &config.wire_secret_values(),
            ));
            let _ = c.prune_now();
            if let Ok(saved) = c.load_tool_health() {
                tool_health.load_records(saved);
            }
            Some(std::sync::Arc::new(c))
        }
        Err(e) => {
            crate::log_lifecycle!(warn, "Telemetry disabled (DB open failed): {}", e);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PROJECT_OVERRIDABLE_KEYS;

    #[test]
    fn retention_keys_are_global_only() {
        assert!(!PROJECT_OVERRIDABLE_KEYS.contains(&"telemetry_max_rows"));
        assert!(!PROJECT_OVERRIDABLE_KEYS.contains(&"telemetry_retention_days"));

        let mut cfg = KervanConfig::default();
        cfg.merge_project_override(&serde_json::json!({
            "telemetry_max_rows": 100,
            "telemetry_retention_days": 1,
        }));
        assert_eq!(cfg.telemetry_max_rows, DEFAULT_TELEMETRY_MAX_ROWS);
        assert_eq!(
            cfg.telemetry_retention_days,
            DEFAULT_TELEMETRY_RETENTION_DAYS
        );
    }

    #[test]
    fn zero_and_extreme_values_normalize_safely() {
        let zero = TelemetryRetentionPolicy::new(0, 0);
        assert_eq!(zero, TelemetryRetentionPolicy::default());

        let small = TelemetryRetentionPolicy::new(5, 1);
        assert_eq!(small.max_rows, MIN_TELEMETRY_MAX_ROWS);

        let huge = TelemetryRetentionPolicy::new(u64::MAX, u64::MAX);
        assert_eq!(huge.max_rows, MAX_TELEMETRY_MAX_ROWS);
        assert_eq!(huge.retention_days, MAX_TELEMETRY_RETENTION_DAYS);
    }
}
