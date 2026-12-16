use super::JSONRPC_APP_ERROR;
use std::sync::Arc;

use kervan_core::engine;
use kervan_core::engine::telemetry::collector::TelemetryCollector;
use kervan_core::engine::telemetry::retention::TelemetryRetentionPolicy;
use kervan_core::ipc::protocol::RequestId;
use serde_json::Value;

pub(crate) use super::telemetry_reply::{reply_events, reply_export, reply_stats, reply_trends};
use super::{ScmFlow, WriterRef};
use crate::SharedState;

pub(super) type RpcOut = Result<Value, (i32, String)>;

pub(crate) fn apply_live_config(shared: &SharedState, cfg: &kervan_core::config::KervanConfig) {
    if let Some(ref telemetry) = shared.telemetry {
        telemetry.set_enabled(cfg.telemetry_enabled);
        telemetry.set_retention_policy(TelemetryRetentionPolicy::from_config(cfg));
    }
}

pub(super) async fn run_collector<T, F>(shared: &SharedState, op: F) -> Result<T, (i32, String)>
where
    T: Send + 'static,
    F: FnOnce(&TelemetryCollector) -> Result<T, (i32, String)> + Send + 'static,
{
    let existing: Option<Arc<TelemetryCollector>> = shared.telemetry.clone();
    // Read the daemon's live config before crossing into spawn_blocking: the
    // RwLock guard is not Send, and re-reading the file here would both create
    // a default config on a fresh install and bypass live config edits (#1187).
    let wire_secrets: Vec<String> = if existing.is_some() {
        Vec::new()
    } else {
        shared
            .kervan_config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .wire_secret_values()
    };
    tokio::task::spawn_blocking(move || match existing {
        Some(c) => op(&c),
        None => {
            let mut c = TelemetryCollector::new()
                .map_err(|e| (JSONRPC_APP_ERROR, format!("Telemetry unavailable: {e}")))?;
            c.set_scrubber(kervan_core::mesh::wire_scrubber::WireScrubber::new(
                &wire_secrets,
            ));
            op(&c)
        }
    })
    .await
    .map_err(|e| (JSONRPC_APP_ERROR, format!("Telemetry task failed: {e}")))?
}

/// Build the `telemetryStats` payload from a stats snapshot. Extracted so
/// the always-present fields can be regression-tested without a live
/// `SharedState` or collector (#1119 review fix).
pub(super) fn stats_payload(stats: &engine::telemetry::types::UsageStats, enabled: bool) -> Value {
    serde_json::json!({
        "total_turns": stats.total_turns,
        "total_tokens": stats.total_tokens,
        "total_cost_usd": stats.total_cost_usd,
        "total_tools_called": stats.total_tools_called,
        "sessions_count": stats.sessions_count,
        "files_modified": stats.files_modified,
        "avg_response_time_ms": stats.avg_response_time_ms,
        "most_used_tool": stats.most_used_tool,
        "first_recorded_at": stats.first_recorded_at,
        "last_recorded_at": stats.last_recorded_at,
        "failed_turns": stats.failed_turns,
        "aborted_turns": stats.aborted_turns,
        "enabled": enabled,
        // Per-origin aggregates are computed by get_stats_since and
        // declared on TelemetryStatsResult; the hand-built RPC payload
        // used to drop them, so `telemetryStats` never exposed the
        // #1106 attribution (#1119 review fix). Always present, empty
        // maps for all-interactive windows.
        "turns_by_origin": stats.turns_by_origin,
        "tokens_by_origin": stats.tokens_by_origin,
        "promise_nudges_by_trigger": stats.promise_nudges_by_trigger,
        "promise_nudge_retry_tool_calls": stats.promise_nudge_retry_tool_calls,
        // Per-turn TTFT percentiles (#1167): always present, null when the
        // window has no non-null first_token_ms samples.
        "ttft_ms_p50": stats.ttft_ms_p50,
        "ttft_ms_p90": stats.ttft_ms_p90,
        "ttft_ms_p99": stats.ttft_ms_p99,
        "ttft_sample_count": stats.ttft_sample_count,
    })
}

/// Persist a telemetry toggle at the daemon's startup config path. The path is
/// injected so `telemetry.setEnabled` cannot write the env/default file when
/// the daemon was launched with `--config` (#942 follow-up).
fn persist_telemetry_enabled(
    config_path: &std::path::Path,
    workspace_cwd: &std::path::Path,
    enabled: bool,
) -> Result<kervan_core::config::KervanConfig, (i32, String)> {
    let _guard = super::system::CONFIG_SET_MUTATION_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let (new_cfg, _) = kervan_core::config::modify_config_file(config_path, |disk_cfg| {
        disk_cfg.telemetry_enabled = enabled;
        Ok(())
    })
    .map_err(|e| {
        (
            JSONRPC_APP_ERROR,
            format!("Failed to persist telemetry_enabled: {e}"),
        )
    })?;
    let mut live_cfg = new_cfg;
    kervan_core::config::apply_project_and_env_overrides(&mut live_cfg, Some(workspace_cwd));
    Ok(live_cfg)
}

pub(crate) async fn reply_set_enabled(shared: &SharedState, enabled: bool) -> RpcOut {
    let kervan_config = Arc::clone(&shared.kervan_config);
    let workspace_cwd = shared.workspace_cwd.clone();
    let cfg_path = shared.config_path.clone();
    let telemetry = shared.telemetry.clone();
    tokio::task::spawn_blocking(move || -> Result<(), (i32, String)> {
        let live_cfg =
            persist_telemetry_enabled(&cfg_path, std::path::Path::new(&workspace_cwd), enabled)?;
        {
            let mut cfg_guard = kervan_config.write().unwrap_or_else(|e| e.into_inner());
            *cfg_guard = live_cfg;
        }
        if let Some(ref t) = telemetry {
            t.set_enabled(enabled);
        }
        Ok(())
    })
    .await
    .map_err(|e| (JSONRPC_APP_ERROR, format!("Config update task failed: {e}")))??;

    Ok(serde_json::json!({
        "success": true,
        "enabled": enabled,
        "message": format!("Telemetry {}", if enabled { "enabled" } else { "disabled" }),
    }))
}

async fn send_rpc_out(writer: WriterRef<'_>, id: RequestId, out: RpcOut) -> ScmFlow {
    let mut conn_guard = writer.lock().await;
    match out {
        Ok(val) => {
            super::log_send(conn_guard.send_response(id, val).await);
        }
        Err((code, msg)) => {
            super::log_send(conn_guard.send_error(Some(id), code, msg).await);
        }
    }
    ScmFlow::Continue
}

pub(super) async fn scm_telemetry_stats(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    since: Option<i64>,
) -> ScmFlow {
    send_rpc_out(writer, id, reply_stats(shared, since).await).await
}

pub(super) async fn scm_telemetry_trends(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    days: u32,
) -> ScmFlow {
    send_rpc_out(writer, id, reply_trends(shared, days).await).await
}

pub(super) async fn scm_telemetry_export(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    format: String,
) -> ScmFlow {
    send_rpc_out(writer, id, reply_export(shared, &format).await).await
}

pub(super) async fn scm_telemetry_events(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    count: Option<u32>,
    cursor: Option<String>,
    since: Option<i64>,
) -> ScmFlow {
    send_rpc_out(writer, id, reply_events(shared, count, cursor, since).await).await
}

pub(super) async fn scm_telemetry_set_enabled(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    enabled: bool,
) {
    let _ = send_rpc_out(writer, id, reply_set_enabled(shared, enabled).await).await;
}

#[cfg(test)]
mod config_path_authority_tests {
    use super::*;

    #[test]
    fn telemetry_toggle_persists_to_injected_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        kervan_core::config::KervanConfig::default()
            .save_to(&path)
            .unwrap();

        let live_cfg = persist_telemetry_enabled(&path, dir.path(), true)
            .expect("toggle succeeds at the injected path");
        assert!(live_cfg.telemetry_enabled);
        assert!(
            kervan_core::config::load_config_from(&path).telemetry_enabled,
            "the injected path must carry the persisted toggle"
        );
    }

    #[test]
    fn telemetry_stats_payload_always_carries_origin_maps() {
        let mut stats = engine::telemetry::types::UsageStats::default();
        stats.turns_by_origin.insert("cron".to_string(), 3);
        stats.tokens_by_origin.insert("cron".to_string(), 1200);
        stats
            .promise_nudges_by_trigger
            .insert("error".to_string(), 2);
        stats.promise_nudge_retry_tool_calls = 1;
        stats.ttft_ms_p50 = Some(120);
        stats.ttft_ms_p90 = Some(240);
        stats.ttft_ms_p99 = Some(300);
        stats.ttft_sample_count = 5;
        let payload = stats_payload(&stats, true);
        assert_eq!(payload["turns_by_origin"]["cron"], 3);
        assert_eq!(payload["tokens_by_origin"]["cron"], 1200);
        assert_eq!(payload["promise_nudges_by_trigger"]["error"], 2);
        assert_eq!(payload["promise_nudge_retry_tool_calls"], 1);
        assert_eq!(payload["ttft_ms_p50"], 120);
        assert_eq!(payload["ttft_ms_p90"], 240);
        assert_eq!(payload["ttft_ms_p99"], 300);
        assert_eq!(payload["ttft_sample_count"], 5);

        // An all-interactive window has empty maps, but the keys must
        // still be present so consumers never read "missing" as "none".
        let empty = stats_payload(&engine::telemetry::types::UsageStats::default(), false);
        assert_eq!(empty["turns_by_origin"], serde_json::json!({}));
        assert_eq!(empty["tokens_by_origin"], serde_json::json!({}));
        assert_eq!(empty["promise_nudges_by_trigger"], serde_json::json!({}));
        assert_eq!(empty["promise_nudge_retry_tool_calls"], 0);
        assert!(empty["ttft_ms_p50"].is_null());
        assert!(empty["ttft_ms_p90"].is_null());
        assert!(empty["ttft_ms_p99"].is_null());
        assert_eq!(empty["ttft_sample_count"], 0);
        assert_eq!(empty["enabled"], false);
    }
}
