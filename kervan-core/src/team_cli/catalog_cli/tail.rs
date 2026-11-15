//! Catalog live and offline event streaming and tailing subcommand.

use std::io::Write;
use std::path::Path;

use crate::engine::catalog::events::{CatalogEventLog, EventWatcher, WatchFilter};
use crate::ipc::protocol::{JsonRpcMessage, RequestId};
use crate::team_cli::args::{flag_value, unknown_flag_err};
use crate::team_cli::client::connect_to_daemon;

pub fn format_event_record(
    seq: i64,
    recorded_at: &str,
    event_type: &str,
    stream_id: &str,
    version: i64,
    payload: &str,
) -> String {
    let summary = if let Ok(v) = serde_json::from_str::<serde_json::Value>(payload) {
        let urn = v.pointer("/entry/urn").and_then(|u| u.as_str());
        let path = v.pointer("/entry/relative_path").and_then(|p| p.as_str());
        match (urn, path) {
            (Some(u), Some(p)) => format!(" -> {} ({})", u, p),
            (Some(u), None) => format!(" -> {}", u),
            (None, Some(p)) => format!(" -> {}", p),
            (None, None) => String::new(),
        }
    } else {
        String::new()
    };
    format!(
        "[{:>5}] {:<20} | {:<24} | {} (v{}){}",
        seq, recorded_at, event_type, stream_id, version, summary
    )
}

pub async fn cmd_catalog_tail(args: &[String]) -> Result<(), String> {
    let mut from_seq: Option<i64> = None;
    let mut follow = false;
    let mut limit: usize = 50;
    let mut stream_prefix: Option<String> = None;
    let mut event_types: Option<Vec<String>> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--from" => {
                let raw = flag_value(args, "--from", i)?;
                let seq: i64 = raw.parse().map_err(|_| {
                    format!(
                        "--from requires a sequence number, got '{}'. Example: --from 20",
                        raw
                    )
                })?;
                from_seq = Some(seq);
                i += 2;
            }
            "--follow" | "-f" => {
                follow = true;
                i += 1;
            }
            "--limit" | "-n" => {
                let raw = flag_value(args, "--limit", i)?;
                limit = raw.parse().map_err(|_| {
                    format!(
                        "--limit requires a number, got '{}'. Example: --limit 20",
                        raw
                    )
                })?;
                i += 2;
            }
            "--prefix" => {
                let raw = flag_value(args, "--prefix", i)?;
                stream_prefix = Some(raw);
                i += 2;
            }
            "--type" => {
                let raw = flag_value(args, "--type", i)?;
                event_types.get_or_insert_with(Vec::new).push(raw);
                i += 2;
            }
            other => {
                return Err(unknown_flag_err(
                    other,
                    &[
                        "--from", "--follow", "-f", "--limit", "-n", "--prefix", "--type",
                    ],
                ));
            }
        }
    }

    // Try live daemon first
    let live_attempt = async {
        let mut conn = connect_to_daemon().await?;
        let params = serde_json::json!({
            "from_seq": from_seq,
            "stream_prefix": stream_prefix,
            "event_types": event_types,
        });
        conn.send_request("catalogWatch", params, RequestId::Number(1))
            .await
            .map_err(|e| format!("IPC send error: {}", e))?;
        let resp = conn
            .recv_message()
            .await
            .map_err(|e| format!("IPC recv error: {}", e))?;
        match resp {
            JsonRpcMessage::Response(_) => Ok(conn),
            JsonRpcMessage::ErrorResponse(e) => Err(e.error.message),
            _ => Err("Unexpected response from daemon".to_string()),
        }
    }
    .await;

    match live_attempt {
        Ok(mut conn) => {
            writeln!(
                std::io::stdout(),
                "Tailing catalog events via live daemon..."
            )
            .map_err(|e| format!("Failed to write catalog tail header to stdout: {}", e))?;
            let mut delivered = 0;
            loop {
                match conn.recv_message().await {
                    Ok(JsonRpcMessage::Notification(notif)) if notif.method == "catalog/event" => {
                        let seq = notif
                            .params
                            .get("seq")
                            .and_then(|v| v.as_i64())
                            .unwrap_or(0);
                        let recorded_at = notif
                            .params
                            .get("recorded_at")
                            .and_then(|v| v.as_str())
                            .unwrap_or("-");
                        let event_type = notif
                            .params
                            .get("event_type")
                            .and_then(|v| v.as_str())
                            .unwrap_or("-");
                        let stream_id = notif
                            .params
                            .get("stream_id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("-");
                        let version = notif
                            .params
                            .get("version")
                            .and_then(|v| v.as_i64())
                            .unwrap_or(0);
                        let payload = notif
                            .params
                            .get("payload")
                            .and_then(|v| v.as_str())
                            .unwrap_or("{}");
                        writeln!(
                            std::io::stdout(),
                            "{}",
                            format_event_record(
                                seq,
                                recorded_at,
                                event_type,
                                stream_id,
                                version,
                                payload
                            )
                        )
                        .map_err(|e| format!("Failed to write catalog event to stdout: {}", e))?;
                        delivered += 1;
                        if !follow && delivered >= limit {
                            break;
                        }
                    }
                    Ok(_) => {}
                    Err(e) => {
                        eprintln!("Connection closed: {}", e);
                        break;
                    }
                }
            }
            Ok(())
        }
        Err(_) => {
            let db_path = Path::new(".kervan/catalog-events.db");
            if !db_path.exists() {
                return Err("Catalog event database not found at .kervan/catalog-events.db and daemon is offline".into());
            }
            let log = CatalogEventLog::open(db_path)
                .map_err(|e| format!("Failed to open catalog event log: {e}"))?;
            let filter = WatchFilter {
                stream_prefix,
                event_types,
            };

            if follow {
                writeln!(
                    std::io::stdout(),
                    "Tailing catalog events via SQLite WAL (offline)..."
                )
                .map_err(|e| format!("Failed to write catalog tail header to stdout: {}", e))?;
                let mut watcher = EventWatcher::new(log, from_seq, filter)
                    .map_err(|e| format!("Failed to create watcher: {e}"))?;
                while let Ok(Some(ev)) = watcher.next_event().await {
                    writeln!(
                        std::io::stdout(),
                        "{}",
                        format_event_record(
                            ev.seq,
                            &ev.recorded_at,
                            &ev.event_type,
                            &ev.stream_id,
                            ev.version,
                            &ev.payload
                        )
                    )
                    .map_err(|e| format!("Failed to write catalog event to stdout: {}", e))?;
                }
            } else {
                let events = log
                    .read_all_filtered(from_seq, Some(limit), &filter)
                    .map_err(|e| format!("Failed to read events: {e}"))?;
                for ev in events {
                    writeln!(
                        std::io::stdout(),
                        "{}",
                        format_event_record(
                            ev.seq,
                            &ev.recorded_at,
                            &ev.event_type,
                            &ev.stream_id,
                            ev.version,
                            &ev.payload
                        )
                    )
                    .map_err(|e| format!("Failed to write catalog event to stdout: {}", e))?;
                }
            }
            Ok(())
        }
    }
}
