use super::JSONRPC_APP_ERROR;
use std::sync::Arc;

use kervan_core::engine;
use kervan_core::engine::telemetry::collector::TelemetryCollector;
use kervan_core::engine::telemetry::retention::TelemetryRetentionPolicy;
use kervan_core::ipc::protocol::{RequestId, JSONRPC_INVALID_PARAMS};
use kervan_core::mesh::wire_scrubber::WireScrubber;
use serde_json::Value;

use super::{ScmFlow, WriterRef};
use crate::SharedState;

type RpcOut = Result<Value, (i32, String)>;

pub(crate) fn apply_live_config(shared: &SharedState, cfg: &kervan_core::config::KervanConfig) {
    if let Some(ref telemetry) = shared.telemetry {
        telemetry.set_enabled(cfg.telemetry_enabled);
        telemetry.set_retention_policy(TelemetryRetentionPolicy::from_config(cfg));
    }
}

async fn run_collector<T, F>(shared: &SharedState, op: F) -> Result<T, (i32, String)>
where
    T: Send + 'static,
    F: FnOnce(&TelemetryCollector) -> Result<T, (i32, String)> + Send + 'static,
{
    let existing: Option<Arc<TelemetryCollector>> = shared.telemetry.clone();
    tokio::task::spawn_blocking(move || match existing {
        Some(c) => op(&c),
        None => {
            let c = TelemetryCollector::new()
                .map_err(|e| (JSONRPC_APP_ERROR, format!("Telemetry unavailable: {e}")))?;
            op(&c)
        }
    })
    .await
    .map_err(|e| (JSONRPC_APP_ERROR, format!("Telemetry task failed: {e}")))?
}

/// Build the `telemetryStats` payload from a stats snapshot. Extracted so
/// the always-present fields can be regression-tested without a live
/// `SharedState` or collector (#1119 review fix).
fn stats_payload(stats: &engine::telemetry::types::UsageStats, enabled: bool) -> Value {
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
    })
}

pub(crate) async fn reply_stats(shared: &SharedState, since: Option<i64>) -> RpcOut {
    let enabled = shared
        .telemetry
        .as_ref()
        .map(|c| c.is_enabled())
        .unwrap_or_else(|| {
            shared
                .kervan_config
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .telemetry_enabled
        });
    let mut stats = run_collector(shared, move |c| {
        c.get_stats_since(since)
            .map_err(|e| (JSONRPC_APP_ERROR, format!("Failed to get stats: {e}")))
    })
    .await?;
    let scrubber = WireScrubber::default();
    stats.most_used_tool = stats.most_used_tool.map(|t| scrubber.scrub_text(&t));
    // Shell-usage counters over the loaded rows (top-1000 by usage), not
    // `since`-filtered. A shell-usage read error must never fail the stats call.
    let shell_rows = run_collector(shared, move |c| {
        c.load_shell_usage(1000).map_err(|e| {
            (
                JSONRPC_APP_ERROR,
                format!("Failed to load shell usage: {e}"),
            )
        })
    })
    .await;
    let shell_rows = shell_rows.unwrap_or_else(|(_, e)| {
        // The stats call still succeeds (the shell-usage read must never fail
        // it), but the degradation is witnessed: an absent section must mean
        // "no usage", never "read silently broken".
        tracing::warn!("load_shell_usage failed; omitting shell_usage from stats: {e}");
        Vec::new()
    });
    let mut payload = stats_payload(&stats, enabled);
    if !shell_rows.is_empty() {
        if let Some(obj) = payload.as_object_mut() {
            obj.insert(
                "shell_usage".to_string(),
                kervan_core::engine::telemetry::shell_usage_store::summarize(
                    &shell_rows,
                    kervan_core::engine::telemetry::shell_usage_store::SHELL_USAGE_PROGRAM_CAP,
                ),
            );
        }
    }
    Ok(payload)
}

pub(crate) async fn reply_trends(shared: &SharedState, days: u32) -> RpcOut {
    let daily = run_collector(shared, move |c| {
        c.get_daily_stats(days)
            .map_err(|e| (JSONRPC_APP_ERROR, format!("Failed to get trends: {e}")))
    })
    .await?;
    let daily_list: Vec<Value> = daily
        .iter()
        .map(|d| {
            serde_json::json!({
                "date": d.date,
                "turns": d.turns,
                "tokens": d.tokens,
                "cost": d.cost,
                "tools": d.tools,
                "sessions": d.sessions,
            })
        })
        .collect();
    Ok(serde_json::json!({"days": days, "daily": daily_list, "count": daily_list.len()}))
}

pub(crate) async fn reply_export(shared: &SharedState, format: &str) -> RpcOut {
    let fmt = format.to_string();
    let data = run_collector(shared, move |collector| {
        let exporter = engine::telemetry::export::TelemetryExporter::from_ref(collector);
        let raw = match fmt.to_lowercase().as_str() {
            "json" => exporter.export_json(None),
            "csv" => exporter.export_csv(None),
            "summary" | "md" | "markdown" => exporter.export_summary(),
            _ => {
                return Err((
                    JSONRPC_INVALID_PARAMS,
                    format!("Unknown export format: {fmt}. Use json, csv, or summary."),
                ))
            }
        }
        .map_err(|e| (JSONRPC_APP_ERROR, format!("Export failed: {e}")))?;
        Ok(WireScrubber::default().scrub_text(&raw))
    })
    .await?;
    Ok(serde_json::json!({"format": format, "data": data}))
}

pub(crate) async fn reply_events(
    shared: &SharedState,
    count: Option<u32>,
    cursor: Option<String>,
    since: Option<i64>,
) -> RpcOut {
    let page = run_collector(shared, move |c| {
        c.query_events(count, cursor.as_deref(), since)
            .map_err(|e| {
                let code = if e.contains("Invalid telemetry cursor") {
                    JSONRPC_INVALID_PARAMS
                } else {
                    JSONRPC_APP_ERROR
                };
                (code, e)
            })
    })
    .await?;
    serde_json::to_value(page)
        .map_err(|e| (JSONRPC_APP_ERROR, format!("Serialization failed: {e}")))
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
            let _ = conn_guard.send_response(id, val).await;
        }
        Err((code, msg)) => {
            let _ = conn_guard.send_error(Some(id), code, msg).await;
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
        let payload = stats_payload(&stats, true);
        assert_eq!(payload["turns_by_origin"]["cron"], 3);
        assert_eq!(payload["tokens_by_origin"]["cron"], 1200);
        assert_eq!(payload["promise_nudges_by_trigger"]["error"], 2);
        assert_eq!(payload["promise_nudge_retry_tool_calls"], 1);

        // An all-interactive window has empty maps, but the keys must
        // still be present so consumers never read "missing" as "none".
        let empty = stats_payload(&engine::telemetry::types::UsageStats::default(), false);
        assert_eq!(empty["turns_by_origin"], serde_json::json!({}));
        assert_eq!(empty["tokens_by_origin"], serde_json::json!({}));
        assert_eq!(empty["promise_nudges_by_trigger"], serde_json::json!({}));
        assert_eq!(empty["promise_nudge_retry_tool_calls"], 0);
        assert_eq!(empty["enabled"], false);
    }
}
