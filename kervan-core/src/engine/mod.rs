pub mod api_builder;
pub mod query_loop;
pub mod tool_loop;
// QueryEngine - core conversation loop

pub mod abort_helpers;
pub use abort_helpers::{cleanup_orphan_tool_uses, wait_for_abort};
pub mod catalog;
pub mod compact;
pub mod cost_tracker;
pub mod crash_report;
pub mod cron;
mod cron_schedule;
pub mod failover;
pub mod stream_ingest;

pub mod evolution;
pub mod fixture;
pub mod fixture_dispatch;
pub mod git_info;
pub mod kit;
pub mod memory;
pub mod projects;
pub mod query_engine;
pub mod session_snapshot;
pub mod shared_session;
pub mod task_manager;
pub mod transcript;
pub mod wake;
pub mod wake_webhook;
// Moved to the leaf `infra` module; re-exported for backward-compatible paths.
pub use crate::infra::file_cache;
pub mod session_dirs;
pub mod session_maintenance;
pub mod session_memory;
pub mod session_memory_bg;
pub mod session_persistence;
pub mod token_counter;
pub use crate::infra::tool_result_store;
pub mod cross_session_db;
pub mod export;
pub mod git_integration;

pub mod intent_predictor;
pub mod model_router;
pub mod prompt_injection;
pub mod sandbox;
pub mod security;
pub mod spec_engine;
pub mod team;
pub mod telemetry;
pub mod template;
pub mod tool_health;
pub mod tool_repair;
pub mod trust;
pub mod user_profile;
pub mod warmup;
