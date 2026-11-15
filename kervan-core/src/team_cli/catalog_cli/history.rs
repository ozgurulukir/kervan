//! History and why provenance catalog CLI subcommands.

use std::path::Path;

use crate::engine::catalog::events::CatalogEventLog;
use crate::engine::catalog::history::{
    render_history_json, render_history_text, render_why_json, render_why_text, state_at,
    state_at_seq, CausalityGraph, HistoryRecord, WhyExplanation,
};
use crate::ipc::protocol::{JsonRpcMessage, RequestId};
use crate::team_cli::args::{flag_value, unknown_flag_err};
use crate::team_cli::client::connect_to_daemon;

pub async fn cmd_catalog_history(args: &[String]) -> Result<(), String> {
    let mut target = None;
    let mut at_spec = None;
    let mut json = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--at" => {
                let raw = flag_value(args, "--at", i)?;
                at_spec = Some(raw);
                i += 2;
            }
            "--json" => {
                json = true;
                i += 1;
            }
            arg if !arg.starts_with('-') && target.is_none() => {
                target = Some(arg.to_string());
                i += 1;
            }
            other => {
                return Err(unknown_flag_err(
                    other,
                    &["--at", "--json", "<urn_or_path>"],
                ));
            }
        }
    }

    let target_urn = target.ok_or_else(|| {
        "Usage: kervan-team catalog history <urn_or_path> [--at <seq|timestamp>] [--json]"
            .to_string()
    })?;

    // Try live daemon first
    let live_result: Result<serde_json::Value, String> = async {
        let mut conn = connect_to_daemon().await?;
        let params = serde_json::json!({
            "urn_or_path": target_urn,
            "at": at_spec,
            "limit": 100,
        });
        conn.send_request("catalogHistory", params, RequestId::Number(5))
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
        if json {
            println!("{}", serde_json::to_string_pretty(&val).unwrap_or_default());
            return Ok(());
        }
        if let Some(events_val) = val.get("events") {
            if let Ok(records) = serde_json::from_value::<Vec<HistoryRecord>>(events_val.clone()) {
                println!("{}", render_history_text(&target_urn, &records));
                return Ok(());
            }
        }
    }

    // Offline fallback: direct SQLite read
    let db_path = Path::new(".kervan/catalog-events.db");
    if !db_path.exists() {
        return Err(format!(
            "Catalog event database not found at '{}'",
            db_path.display()
        ));
    }
    let log = CatalogEventLog::open_read_only(db_path)
        .map_err(|e| format!("Failed to open catalog events read-only: {e}"))?;

    let max_seq = if let Some(ref at) = at_spec {
        if let Ok(seq) = at.trim().parse::<i64>() {
            Some(seq)
        } else {
            log.find_seq_by_timestamp(at).map_err(|e| e.to_string())?
        }
    } else {
        None
    };

    let resolved_urn = if target_urn.starts_with("urn:kervan:") {
        target_urn
    } else {
        let head_seq = log.last_seq().map_err(|e| e.to_string())?;
        let res = state_at_seq(&log, head_seq).map_err(|e| e.to_string())?;
        let p = Path::new(&target_urn);
        let clean = p.strip_prefix("./").unwrap_or(p);
        res.state
            .entries
            .values()
            .find(|e| e.relative_path == clean || e.relative_path == p)
            .map(|e| e.urn.clone())
            .ok_or_else(|| format!("Could not resolve path '{}' to a catalog URN.", target_urn))?
    };

    let raw_events = log
        .read_history_for_urn(&resolved_urn, max_seq)
        .map_err(|e| e.to_string())?;

    let records: Vec<HistoryRecord> = raw_events.iter().map(HistoryRecord::from_event).collect();

    if json {
        let j = render_history_json(&resolved_urn, &records);
        println!("{}", serde_json::to_string_pretty(&j).unwrap_or_default());
    } else {
        println!("{}", render_history_text(&resolved_urn, &records));
    }
    Ok(())
}

pub async fn cmd_catalog_why(args: &[String]) -> Result<(), String> {
    let mut target = None;
    let mut at_spec = None;
    let mut json = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--at" => {
                let raw = flag_value(args, "--at", i)?;
                at_spec = Some(raw);
                i += 2;
            }
            "--json" => {
                json = true;
                i += 1;
            }
            arg if !arg.starts_with('-') && target.is_none() => {
                target = Some(arg.to_string());
                i += 1;
            }
            other => {
                return Err(unknown_flag_err(
                    other,
                    &["--at", "--json", "<urn_or_path>"],
                ));
            }
        }
    }

    let target_urn = target.ok_or_else(|| {
        "Usage: kervan-team catalog why <urn_or_path> [--at <seq|timestamp>] [--json]".to_string()
    })?;

    // Try live daemon first
    let live_result: Result<serde_json::Value, String> = async {
        let mut conn = connect_to_daemon().await?;
        let params = serde_json::json!({
            "urn_or_path": target_urn,
            "at": at_spec,
        });
        conn.send_request("catalogWhy", params, RequestId::Number(6))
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
        if json {
            println!("{}", serde_json::to_string_pretty(&val).unwrap_or_default());
            return Ok(());
        }
        if let Ok(why) = serde_json::from_value::<WhyExplanation>(val.clone()) {
            println!("{}", render_why_text(&why));
            return Ok(());
        }
    }

    // Offline fallback: direct SQLite read
    let db_path = Path::new(".kervan/catalog-events.db");
    if !db_path.exists() {
        return Err(format!(
            "Catalog event database not found at '{}'",
            db_path.display()
        ));
    }
    let log = CatalogEventLog::open_read_only(db_path)
        .map_err(|e| format!("Failed to open catalog events read-only: {e}"))?;

    let (res, max_seq) = if let Some(ref at) = at_spec {
        let r = state_at(&log, at).map_err(|e| format!("Replay failed: {e}"))?;
        let s = r.info.effective_seq;
        (r, Some(s))
    } else {
        let head_seq = log.last_seq().map_err(|e| e.to_string())?;
        let r = state_at_seq(&log, head_seq).map_err(|e| format!("Replay failed: {e}"))?;
        (r, None)
    };

    if let Some(ref notice) = res.info.notice {
        println!("Notice: {}", notice);
    }

    let resolved_urn = if target_urn.starts_with("urn:kervan:") {
        target_urn
    } else {
        let p = Path::new(&target_urn);
        let clean = p.strip_prefix("./").unwrap_or(p);
        res.state
            .entries
            .values()
            .find(|e| e.relative_path == clean || e.relative_path == p)
            .map(|e| e.urn.clone())
            .ok_or_else(|| format!("Could not resolve path '{}' to a catalog URN.", target_urn))?
    };

    let events = log
        .read_up_to_seq(max_seq.unwrap_or(i64::MAX))
        .map_err(|e| e.to_string())?;

    let graph = CausalityGraph::build_from_events(&events)
        .map_err(|e| format!("Failed to build causality graph: {e}"))?;

    let explanation = graph
        .why(&resolved_urn, Some(&res.state))
        .map_err(|e| format!("Why explanation error: {e}"))?;

    if json {
        let j = render_why_json(&explanation);
        println!("{}", serde_json::to_string_pretty(&j).unwrap_or_default());
    } else {
        println!("{}", render_why_text(&explanation));
    }
    Ok(())
}
