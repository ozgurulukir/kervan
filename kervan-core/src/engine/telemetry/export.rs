//! Data export for telemetry data.
//!
//! `TelemetryExporter` can export collected telemetry data to
//! JSON, CSV, and Markdown summary formats.

use std::borrow::Borrow;

use super::collector::TelemetryCollector;
use super::types::{DailyStats, SessionSnapshot, ToolUsageStat, UsageStats};

/// Exports telemetry data to various formats.
pub struct TelemetryExporter<C = TelemetryCollector> {
    collector: C,
}

impl TelemetryExporter<TelemetryCollector> {
    /// Create a new exporter owning the given collector.
    pub fn new(collector: TelemetryCollector) -> Self {
        Self { collector }
    }
}

impl<'a> TelemetryExporter<&'a TelemetryCollector> {
    /// Create an exporter borrowing an existing shared collector (#799/#814).
    pub fn from_ref(collector: &'a TelemetryCollector) -> Self {
        Self { collector }
    }
}

impl<C: Borrow<TelemetryCollector>> TelemetryExporter<C> {
    fn collector(&self) -> &TelemetryCollector {
        self.collector.borrow()
    }

    /// Export all telemetry data as JSON.
    ///
    /// If `path` is provided, writes to that file; otherwise returns
    /// the JSON string without writing to disk.
    pub fn export_json(&self, path: Option<&str>) -> Result<String, String> {
        let collector = self.collector();
        let stats = collector.get_stats()?;
        let tool_usage = collector.get_tool_usage()?;
        let daily_stats = collector.get_daily_stats(365)?;
        let sessions = collector.get_sessions(1000)?;

        let export = ExportPayload {
            exported_at: chrono::Utc::now().to_rfc3339(),
            stats,
            tool_usage,
            daily_stats,
            sessions,
        };

        let json = serde_json::to_string_pretty(&export)
            .map_err(|e| format!("Serialization error: {}", e))?;

        if let Some(file_path) = path {
            std::fs::write(file_path, &json).map_err(|e| format!("Failed to write JSON: {}", e))?;
        }

        Ok(json)
    }

    /// Export telemetry data as CSV (returns CSV string).
    ///
    /// If `path` is provided, writes to that file; otherwise returns
    /// the CSV string. The CSV contains daily stats and tool usage.
    pub fn export_csv(&self, path: Option<&str>) -> Result<String, String> {
        let collector = self.collector();
        let daily_stats = collector.get_daily_stats(365)?;
        let tool_usage = collector.get_tool_usage()?;
        let sessions = collector.get_sessions(1000)?;

        let mut csv = String::new();

        // Section: Daily Stats
        csv.push_str("# Daily Statistics\n");
        csv.push_str("date,turns,tokens,cost,tools,sessions\n");
        for day in &daily_stats {
            csv.push_str(&format!(
                "{},{},{},{:.6},{},{}\n",
                day.date, day.turns, day.tokens, day.cost, day.tools, day.sessions
            ));
        }

        csv.push('\n');

        // Section: Tool Usage
        csv.push_str("# Tool Usage\n");
        csv.push_str("tool_name,call_count,success_count,error_count,avg_duration_ms\n");
        for tool in &tool_usage {
            csv.push_str(&format!(
                "{},{},{},{},{:.2}\n",
                tool.tool_name,
                tool.call_count,
                tool.success_count,
                tool.error_count,
                tool.avg_duration_ms
            ));
        }

        csv.push('\n');

        // Section: Sessions
        csv.push_str("# Sessions\n");
        csv.push_str("session_id,start_time,end_time,turns,tokens,cost,tools_used,files_changed\n");
        for session in &sessions {
            let end_time = session.end_time.map(|e| e.to_string()).unwrap_or_default();
            csv.push_str(&format!(
                "{},{},{},{},{},{:.6},{},{}\n",
                session.session_id,
                session.start_time,
                end_time,
                session.turns,
                session.tokens,
                session.cost,
                session.tools_used,
                session.files_changed
            ));
        }

        if let Some(file_path) = path {
            std::fs::write(file_path, &csv).map_err(|e| format!("Failed to write CSV: {}", e))?;
        }

        Ok(csv)
    }

    /// Generate a Markdown summary of current usage statistics.
    pub fn export_summary(&self) -> Result<String, String> {
        let collector = self.collector();
        let stats = collector.get_stats()?;
        let tool_usage = collector.get_tool_usage()?;
        let daily_stats = collector.get_daily_stats(7)?;

        let mut md = String::new();

        md.push_str("# 📊 Kervan Telemetry Summary\n\n");

        // General stats
        md.push_str("## Overview\n\n");
        md.push_str("| Metric | Value |\n");
        md.push_str("|--------|-------|\n");
        md.push_str(&format!("| Total Turns | {} |\n", stats.total_turns));
        md.push_str(&format!(
            "| Total Tokens | {} |\n",
            format_number(stats.total_tokens as f64)
        ));
        md.push_str(&format!(
            "| Total Cost (USD) | ${:.4} |\n",
            stats.total_cost_usd
        ));
        md.push_str(&format!(
            "| Total Tools Called | {} |\n",
            stats.total_tools_called
        ));
        md.push_str(&format!("| Sessions Count | {} |\n", stats.sessions_count));
        md.push_str(&format!("| Files Modified | {} |\n", stats.files_modified));
        md.push_str(&format!(
            "| Avg Response Time | {:.0} ms |\n",
            stats.avg_response_time_ms
        ));
        if let Some(p50) = stats.ttft_ms_p50 {
            let ms = |v: Option<u64>| v.map_or_else(|| "n/a".to_string(), |n| format!("{n} ms"));
            md.push_str(&format!(
                "| TTFT p50 / p90 / p99 | {} / {} / {} ({} samples) |\n",
                ms(Some(p50)),
                ms(stats.ttft_ms_p90),
                ms(stats.ttft_ms_p99),
                stats.ttft_sample_count
            ));
        }
        if let Some(ref tool) = stats.most_used_tool {
            md.push_str(&format!("| Most Used Tool | `{}` |\n", tool));
        }
        if let Some(first) = stats.first_recorded_at {
            let ts = format_unix(first);
            md.push_str(&format!("| First Recorded | {} |\n", ts));
        }
        if let Some(last) = stats.last_recorded_at {
            let ts = format_unix(last);
            md.push_str(&format!("| Last Recorded | {} |\n", ts));
        }

        // Tool usage breakdown
        if !tool_usage.is_empty() {
            md.push_str("\n## Tool Usage\n\n");
            md.push_str("| Tool | Calls | Success Rate |\n");
            md.push_str("|------|-------|-------------|\n");
            for tool in tool_usage.iter().take(10) {
                md.push_str(&format!(
                    "| `{}` | {} | {:.0}% |\n",
                    tool.tool_name,
                    tool.call_count,
                    tool.success_rate() * 100.0
                ));
            }
            if tool_usage.len() > 10 {
                md.push_str(&format!(
                    "| ... | ... | ({} more tools) |\n",
                    tool_usage.len() - 10
                ));
            }
        }

        // Daily trend (last 7 days)
        if !daily_stats.is_empty() {
            md.push_str("\n## Last 7 Days\n\n");
            md.push_str("| Date | Turns | Tokens | Cost | Tools |\n");
            md.push_str("|------|-------|--------|------|-------|\n");
            for day in &daily_stats {
                md.push_str(&format!(
                    "| {} | {} | {} | ${:.4} | {} |\n",
                    day.date, day.turns, day.tokens, day.cost, day.tools
                ));
            }

            // Simple bar chart
            if daily_stats.len() > 1 {
                md.push_str("\n### Daily Turn Volume\n\n```\n");
                let max_turns = daily_stats
                    .iter()
                    .map(|d| d.turns)
                    .max()
                    .unwrap_or(1)
                    .max(1);
                for day in &daily_stats {
                    let bar_len = (day.turns as f64 / max_turns as f64 * 40.0) as usize;
                    let bar = "█".repeat(bar_len);
                    let day_short = if day.date.len() >= 10 {
                        &day.date[5..10]
                    } else {
                        &day.date
                    };
                    md.push_str(&format!("{} ▏{} {} turns\n", day_short, bar, day.turns));
                }
                md.push_str("```\n");
            }
        }

        md.push_str(&format!(
            "\n---\n*Generated at {}*\n",
            chrono::Utc::now().to_rfc3339()
        ));

        Ok(md)
    }
}

/// Payload for JSON export.
#[derive(serde::Serialize, serde::Deserialize)]
struct ExportPayload {
    exported_at: String,
    stats: UsageStats,
    tool_usage: Vec<ToolUsageStat>,
    daily_stats: Vec<DailyStats>,
    sessions: Vec<SessionSnapshot>,
}

/// Format a number with K/M suffixes.
fn format_number(n: f64) -> String {
    if n >= 1_000_000.0 {
        format!("{:.1}M", n / 1_000_000.0)
    } else if n >= 1_000.0 {
        format!("{:.1}K", n / 1_000.0)
    } else {
        format!("{:.0}", n)
    }
}

/// Format a Unix timestamp to a readable string.
fn format_unix(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|dt| dt.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| ts.to_string())
}

#[cfg(test)]
#[path = "export_tests.rs"]
mod tests;
