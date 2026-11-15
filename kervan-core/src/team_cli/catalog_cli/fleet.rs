//! Catalog fleet status reporting and rendering.

use std::io::Write;
use std::sync::Arc;

use crate::engine::catalog::FederatedCatalog;
use crate::engine::projects::ProjectRegistry;
use crate::ipc::protocol::{JsonRpcMessage, RequestId};

use super::super::args::unknown_flag_err;
use super::super::client::connect_to_daemon;

pub async fn cmd_catalog_fleet(args: &[String]) -> Result<(), String> {
    cmd_catalog_fleet_in(args, None).await
}

pub async fn cmd_catalog_fleet_in(
    args: &[String],
    registry_override: Option<Arc<ProjectRegistry>>,
) -> Result<(), String> {
    let mut as_json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => {
                as_json = true;
                i += 1;
            }
            other => {
                return Err(unknown_flag_err(other, &["--json"]));
            }
        }
    }

    if let Some(registry) = registry_override {
        let fed = FederatedCatalog::new(registry);
        let report = fed
            .fleet_status()
            .await
            .map_err(|e| format!("Failed to aggregate fleet catalog status: {}", e))?;
        write_report_into(&mut std::io::stdout(), &report, as_json)?;
        return Ok(());
    }

    // Try live daemon first
    let live_result: Result<serde_json::Value, String> = async {
        let mut conn = connect_to_daemon().await?;
        conn.send_request(
            "catalogFleetStatus",
            serde_json::json!({}),
            RequestId::Number(10),
        )
        .await
        .map_err(|e| format!("IPC send error: {}", e))?;
        let resp = conn
            .recv_message()
            .await
            .map_err(|e| format!("IPC recv error: {}", e))?;
        match resp {
            JsonRpcMessage::Response(r) => Ok(r.result),
            JsonRpcMessage::ErrorResponse(e) => Err(e.error.message),
            _ => Err("Unexpected response from daemon".to_string()),
        }
    }
    .await;

    if let Ok(val) = live_result {
        render_fleet_result(val, as_json)?;
        return Ok(());
    }
    if let Err(e) = &live_result {
        eprintln!(
            "Warning: live daemon unreachable ({e}); aggregating from the \
             local registry instead — output may not match the running fleet."
        );
    }

    let registry = Arc::new(ProjectRegistry::new());
    let fed = FederatedCatalog::new(registry);
    let report = fed
        .fleet_status()
        .await
        .map_err(|e| format!("Failed to aggregate fleet catalog status: {}", e))?;

    write_report_into(&mut std::io::stdout(), &report, as_json)?;

    Ok(())
}

/// Render a live-daemon fleet status payload.
pub fn render_fleet_result(val: serde_json::Value, as_json: bool) -> Result<(), String> {
    render_fleet_result_into(&mut std::io::stdout(), &mut std::io::stderr(), val, as_json)
}

pub fn render_fleet_result_into(
    out: &mut impl Write,
    err: &mut impl Write,
    val: serde_json::Value,
    as_json: bool,
) -> Result<(), String> {
    let raw = serde_json::to_string_pretty(&val)
        .map_err(|e| format!("Failed to serialize fleet status payload: {}", e))?;
    if as_json {
        writeln!(out, "{}", raw)
            .map_err(|e| format!("Failed to write fleet status JSON to stdout: {}", e))?;
        return Ok(());
    }
    match serde_json::from_value::<crate::engine::catalog::FleetStatusReport>(val) {
        Ok(report) => write!(out, "{}", report.render_text())
            .map_err(|e| format!("Failed to write fleet status table to stdout: {}", e))?,
        Err(e) => {
            writeln!(
                err,
                "Warning: daemon fleet status schema does not match this CLI \
                 (deserialization failed: {}). Printing raw JSON instead — \
                 upgrade the CLI binary and the daemon together.",
                e
            )
            .map_err(|e| format!("Failed to write fleet status warning to stderr: {}", e))?;
            writeln!(out, "{}", raw)
                .map_err(|e| format!("Failed to write fleet status JSON to stdout: {}", e))?;
        }
    }
    Ok(())
}

pub fn write_report_into(
    out: &mut impl Write,
    val: &crate::engine::catalog::FleetStatusReport,
    as_json: bool,
) -> Result<(), String> {
    if as_json {
        let raw = serde_json::to_string_pretty(val)
            .map_err(|e| format!("Failed to serialize fleet status report: {}", e))?;
        writeln!(out, "{}", raw)
            .map_err(|e| format!("Failed to write fleet status JSON to stdout: {}", e))?;
        return Ok(());
    }
    write!(out, "{}", val.render_text())
        .map_err(|e| format!("Failed to write fleet status table to stdout: {}", e))?;
    Ok(())
}
