//! Telemetry & Performance Monitoring.
//!
//! This module provides usage statistics collection, trend analysis,
//! and data export capabilities for Kervan.
//!
//! # Architecture
//!
//! - `types` - Core data types: UsageStats, ToolUsageStat, SessionSnapshot, DailyStats, Trend
//! - `collector` - SQLite-backed data collection for turns and sessions
//! - `trends` - Trend analysis comparing time periods and forecasting
//! - `export` - Export to JSON, CSV, and Markdown summary
//!
//! # Example
//!
//! ```rust,ignore
//! use kervan_core::engine::telemetry::{
//!     TelemetryCollector, TrendAnalyzer, TelemetryExporter,
//!     UsageStats, ToolUsageStat, SessionSnapshot, DailyStats, Trend,
//! };
//!
//! // Create a collector
//! let collector = TelemetryCollector::new().unwrap();
//!
//! // Record a turn
//! collector.record_turn("session-1", 500, 200, 0.005, 1200,
//!     vec!["Bash".to_string(), "FileRead".to_string()]).unwrap();
//!
//! // Get aggregated stats
//! let stats = collector.get_stats().unwrap();
//! println!("Total turns: {}", stats.total_turns);
//!
//! // Analyze trends
//! let analyzer = TrendAnalyzer::new();
//! let trend = analyzer.analyze("turns", 7).unwrap();
//! println!("Trend: {}", trend.summary());
//!
//! // Export data
//! let exporter = TelemetryExporter::new(collector);
//! let json = exporter.export_json(Some("stats.json")).unwrap();
//! let summary = exporter.export_summary().unwrap();
//! ```

pub mod collector;
#[cfg(test)]
mod collector_p2_p3_tests;
mod collector_queries;
#[cfg(test)]
mod collector_tests;
pub mod events;
mod events_cursor;
pub mod export;
pub mod percentiles;
pub mod refusal_store;
#[cfg(test)]
mod refusal_store_tests;
pub mod retention;
pub mod schema;
pub mod shell_usage_store;
#[cfg(test)]
mod shell_usage_store_tests;
pub mod tool_health_store;
pub mod trend_types;
pub mod trends;
pub mod types;
pub mod types_events;

// Re-export main types for convenience
