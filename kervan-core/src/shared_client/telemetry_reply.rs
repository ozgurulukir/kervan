use super::telemetry::{run_collector, stats_payload, RpcOut};
use super::JSONRPC_APP_ERROR;
use crate::SharedState;
use kervan_core::engine;
use kervan_core::ipc::protocol::JSONRPC_INVALID_PARAMS;
use kervan_core::mesh::wire_scrubber::WireScrubber;
use serde_json::Value;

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
    // Policy-refusal shape counters (#1403): lifetime, not `since`-filtered.
    // A read failure degrades to zero counts with a witness log, never fails
    // the stats call.
    let refusal_rows = run_collector(shared, move |c| {
        c.load_policy_refusals(1000).map_err(|e| {
            (
                JSONRPC_APP_ERROR,
                format!("Failed to load policy refusals: {e}"),
            )
        })
    })
    .await;
    let refusal_rows = refusal_rows.unwrap_or_else(|(_, e)| {
        tracing::warn!("load_policy_refusals failed; reporting zero policy_refusals in stats: {e}");
        Vec::new()
    });
    if let Some(obj) = payload.as_object_mut() {
        obj.insert(
            "policy_refusals".to_string(),
            kervan_core::engine::telemetry::refusal_store::summarize(&refusal_rows),
        );
    }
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
