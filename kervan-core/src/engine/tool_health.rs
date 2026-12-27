//! Tool health tracking — learns success/failure rates and auto-degrades failing tools.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Health record for a single tool.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolHealthRecord {
    pub tool_name: String,
    pub total_calls: u64,
    pub success_count: u64,
    pub failure_count: u64,
    pub timeout_count: u64,
    /// Recent failure reasons (last 10).
    pub recent_failures: Vec<String>,
    /// Current health status.
    pub status: ToolStatus,
    /// Consecutive failures (reset on success).
    pub consecutive_failures: u32,
    /// Timestamp of last status change.
    pub last_status_change: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ToolStatus {
    /// Tool is healthy — normal operation.
    Healthy,
    /// Tool is degraded — added warnings to prompts.
    Degraded,
    /// Tool is disabled — temporarily removed from available tools.
    Disabled,
}

/// Manages tool health across sessions.
/// Shared daemon-wide handle for the tracker (interior mutability via the
/// records Mutex means `Arc` alone is enough to share and mutate).
pub type ToolHealthHandle = std::sync::Arc<ToolHealthTracker>;

#[derive(Debug, Serialize, Deserialize)]
pub struct ToolHealthTracker {
    /// Interior mutability: the tracker is reached through a shared
    /// &QueryLoopConfig on the record path.
    pub records: std::sync::Mutex<HashMap<String, ToolHealthRecord>>,
    /// Threshold: consecutive failures before degrading.
    pub degrade_threshold: u32,
    /// Threshold: consecutive failures before disabling.
    pub disable_threshold: u32,
    /// Auto-recovery: after N minutes of being degraded, try healthy again.
    pub recovery_minutes: u32,
}

impl Default for ToolHealthTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl Clone for ToolHealthTracker {
    fn clone(&self) -> Self {
        Self {
            records: std::sync::Mutex::new(
                self.records
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .clone(),
            ),
            degrade_threshold: self.degrade_threshold,
            disable_threshold: self.disable_threshold,
            recovery_minutes: self.recovery_minutes,
        }
    }
}

/// Health rows are keyed by the canonical tool name so shell aliases
/// (`bash`/`sh`/`pwsh`) and the historical `Bash` row cannot split one
/// tool's history across records. Non-alias names pass through unchanged.
fn canonical_health_key(tool_name: &str) -> String {
    crate::tools::trait_def::canonical_tool_name(tool_name)
        .map(str::to_string)
        .unwrap_or_else(|| tool_name.to_string())
}

fn status_rank(status: &ToolStatus) -> u8 {
    match status {
        ToolStatus::Disabled => 2,
        ToolStatus::Degraded => 1,
        ToolStatus::Healthy => 0,
    }
}

impl ToolHealthTracker {
    pub fn new() -> Self {
        Self {
            records: std::sync::Mutex::new(HashMap::new()),
            degrade_threshold: 3,
            disable_threshold: 6,
            recovery_minutes: 30,
        }
    }

    /// Record a successful tool call.
    pub fn record_success(&self, tool_name: &str) {
        let key = canonical_health_key(tool_name);
        let mut records = self.records.lock().unwrap_or_else(|p| p.into_inner());
        let record = records
            .entry(key.clone())
            .or_insert_with(|| ToolHealthRecord::new(&key));
        record.total_calls += 1;
        record.success_count += 1;
        record.consecutive_failures = 0;
        // If was degraded, check if we should recover
        if record.status == ToolStatus::Degraded && record.success_count.is_multiple_of(5) {
            record.status = ToolStatus::Healthy;
            record.last_status_change = chrono::Utc::now().to_rfc3339();
        }
    }

    /// Record a failed tool call.
    pub fn record_failure(&self, tool_name: &str, reason: &str) {
        self.record_failure_with_kind(tool_name, reason, false);
    }

    /// Record a failed tool call, distinguishing timeouts so `timeout_count`
    /// is tracked accurately (#799) and scrubbing secrets before storing.
    pub fn record_failure_with_kind(&self, tool_name: &str, reason: &str, timed_out: bool) {
        let scrubbed = crate::mesh::wire_scrubber::WireScrubber::default().scrub_text(reason);
        let key = canonical_health_key(tool_name);
        let mut records = self.records.lock().unwrap_or_else(|p| p.into_inner());
        let record = records
            .entry(key.clone())
            .or_insert_with(|| ToolHealthRecord::new(&key));
        record.total_calls += 1;
        record.failure_count += 1;
        if timed_out {
            record.timeout_count += 1;
        }
        record.consecutive_failures += 1;
        record.recent_failures.push(scrubbed);
        if record.recent_failures.len() > 10 {
            record.recent_failures.drain(0..1);
        }
        // Check thresholds
        if record.consecutive_failures >= self.disable_threshold {
            record.status = ToolStatus::Disabled;
            record.last_status_change = chrono::Utc::now().to_rfc3339();
        } else if record.consecutive_failures >= self.degrade_threshold {
            record.status = ToolStatus::Degraded;
            record.last_status_change = chrono::Utc::now().to_rfc3339();
        }
    }

    /// Export all tracked records for persistence (#799).
    pub fn export_records(&self) -> Vec<ToolHealthRecord> {
        self.records
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .cloned()
            .collect()
    }

    /// Seed the tracker from persisted records on daemon boot (#799).
    /// Names are canonicalized on the way in, so a historical `Bash` row and
    /// a `Shell` row persisted by older builds merge into one record instead
    /// of splitting the tool's history. A record already tracked before this
    /// load wins untouched (the previous `or_insert` behavior); only rows
    /// that collide within this batch merge.
    pub fn load_records(&self, persisted: Vec<ToolHealthRecord>) {
        let mut map = self.records.lock().unwrap_or_else(|p| p.into_inner());
        let mut inserted: std::collections::HashSet<String> = std::collections::HashSet::new();
        for mut rec in persisted {
            let key = canonical_health_key(&rec.tool_name);
            rec.tool_name = key.clone();
            if inserted.contains(&key) {
                let existing = map.get_mut(&key).expect("inserted key must exist");
                existing.total_calls += rec.total_calls;
                existing.success_count += rec.success_count;
                existing.failure_count += rec.failure_count;
                existing.timeout_count += rec.timeout_count;
                existing.consecutive_failures =
                    existing.consecutive_failures.max(rec.consecutive_failures);
                existing.recent_failures.extend(rec.recent_failures);
                if existing.recent_failures.len() > 10 {
                    let excess = existing.recent_failures.len() - 10;
                    existing.recent_failures.drain(0..excess);
                }
                if status_rank(&rec.status) > status_rank(&existing.status) {
                    existing.status = rec.status;
                    existing.last_status_change = rec.last_status_change;
                }
            } else if !map.contains_key(&key) {
                map.insert(key.clone(), rec);
                inserted.insert(key);
            }
        }
    }

    /// Check if a tool is available (not disabled). A Disabled/Degraded
    /// record older than `recovery_minutes` is lazily reset to Healthy —
    /// the tool gets a fresh start and its next failure re-degrades it.
    /// Forget a tool's record entirely: its next call starts from a clean
    /// slate. Used when an MCP server slot reconnects — transport failures
    /// accumulated while it was down say nothing about the tool itself.
    pub fn reset_tool(&self, tool_name: &str) {
        self.records
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&canonical_health_key(tool_name));
    }

    pub fn is_available(&self, tool_name: &str) -> bool {
        let key = canonical_health_key(tool_name);
        let mut records = self.records.lock().unwrap_or_else(|p| p.into_inner());
        match records.get_mut(&key) {
            Some(record) => {
                self.maybe_recover(record);
                record.status != ToolStatus::Disabled
            }
            None => true, // unknown tools are available by default
        }
    }

    /// If `record` has sat in a non-Healthy status longer than
    /// `recovery_minutes`, reset it to Healthy (consecutive failures
    /// cleared). Callers must hold the records lock in write mode.
    fn maybe_recover(&self, record: &mut ToolHealthRecord) {
        if record.status == ToolStatus::Healthy {
            return;
        }
        let Ok(changed) = chrono::DateTime::parse_from_rfc3339(&record.last_status_change) else {
            return;
        };
        let elapsed = chrono::Utc::now().signed_duration_since(changed);
        if elapsed.num_minutes() >= self.recovery_minutes as i64 {
            record.status = ToolStatus::Healthy;
            record.consecutive_failures = 0;
            record.last_status_change = chrono::Utc::now().to_rfc3339();
        }
    }

    /// Get warning message for degraded tools (to inject into system prompt).
    pub fn get_warnings(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        for record in self
            .records
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values_mut()
        {
            self.maybe_recover(record);
            match record.status {
                ToolStatus::Degraded => {
                    let rate = if record.total_calls > 0 {
                        record.failure_count as f64 / record.total_calls as f64 * 100.0
                    } else {
                        0.0
                    };
                    warnings.push(format!(
                        "⚠️ Tool '{}' is degraded (failure rate: {:.0}%, {} consecutive failures). Consider using an alternative.",
                        record.tool_name, rate, record.consecutive_failures
                    ));
                }
                ToolStatus::Disabled => {
                    warnings.push(format!(
                        "🚫 Tool '{}' is temporarily disabled due to repeated failures. Last failures: {}",
                        record.tool_name,
                        record.recent_failures.last().unwrap_or(&"unknown".to_string())
                    ));
                }
                ToolStatus::Healthy => {}
            }
        }
        warnings
    }

    /// Get list of currently disabled tool names.
    pub fn disabled_tools(&self) -> Vec<String> {
        self.records
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .filter(|(_, r)| r.status == ToolStatus::Disabled)
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// Get list of degraded tool names.
    pub fn degraded_tools(&self) -> Vec<String> {
        self.records
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .filter(|(_, r)| r.status == ToolStatus::Degraded)
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// Point-in-time view for inspection surfaces (the `toolHealth` RPC):
    /// lazily recovers every record first so the view matches what
    /// `is_available`/`get_warnings` would do, then returns clones in a
    /// stable order — problem tools first (Disabled, then Degraded),
    /// Healthy by call count descending.
    pub fn snapshot(&self) -> ToolHealthSnapshot {
        fn status_rank(status: &ToolStatus) -> u8 {
            match status {
                ToolStatus::Disabled => 0,
                ToolStatus::Degraded => 1,
                ToolStatus::Healthy => 2,
            }
        }
        let mut tools: Vec<ToolHealthRecord> = {
            let mut map = self.records.lock().unwrap_or_else(|p| p.into_inner());
            for record in map.values_mut() {
                self.maybe_recover(record);
            }
            map.values().cloned().collect()
        };
        tools.sort_by(|a, b| {
            status_rank(&a.status)
                .cmp(&status_rank(&b.status))
                .then_with(|| b.total_calls.cmp(&a.total_calls))
                .then_with(|| a.tool_name.cmp(&b.tool_name))
        });
        ToolHealthSnapshot {
            tools,
            degrade_threshold: self.degrade_threshold,
            disable_threshold: self.disable_threshold,
            recovery_minutes: self.recovery_minutes,
        }
    }
}

/// JSON-ready snapshot returned by `ToolHealthTracker::snapshot`.
#[derive(Debug, Serialize)]
pub struct ToolHealthSnapshot {
    pub tools: Vec<ToolHealthRecord>,
    pub degrade_threshold: u32,
    pub disable_threshold: u32,
    pub recovery_minutes: u32,
}

impl ToolHealthRecord {
    fn new(name: &str) -> Self {
        Self {
            tool_name: name.to_string(),
            total_calls: 0,
            success_count: 0,
            failure_count: 0,
            timeout_count: 0,
            recent_failures: Vec::new(),
            status: ToolStatus::Healthy,
            consecutive_failures: 0,
            last_status_change: chrono::Utc::now().to_rfc3339(),
        }
    }
}

#[cfg(test)]
#[path = "tool_health_tests.rs"]
mod tests;
