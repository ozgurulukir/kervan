//! Catalog inspect/get entry details subcommand.

use std::path::Path;

use crate::engine::catalog::events::CatalogEventLog;
use crate::engine::catalog::history::state_at;
use crate::engine::catalog::CatalogStore;
use crate::ipc::protocol::{JsonRpcMessage, RequestId};
use crate::team_cli::args::{flag_value, unknown_flag_err};
use crate::team_cli::client::connect_to_daemon;

pub async fn cmd_catalog_inspect(args: &[String]) -> Result<(), String> {
    let mut target = None;
    let mut json = false;
    let mut at_spec = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => {
                json = true;
                i += 1;
            }
            "--at" => {
                let raw = flag_value(args, "--at", i)?;
                at_spec = Some(raw);
                i += 2;
            }
            arg if !arg.starts_with('-') && target.is_none() => {
                target = Some(arg.to_string());
                i += 1;
            }
            other => {
                return Err(unknown_flag_err(
                    other,
                    &["--json", "--at", "<urn_or_path>"],
                ));
            }
        }
    }

    let urn_or_path = target.ok_or_else(|| {
        "Usage: kervan-team catalog inspect <urn_or_path> [--at <seq|timestamp>] [--json]"
            .to_string()
    })?;

    let entry_val: serde_json::Value = if let Some(ref at) = at_spec {
        let db_path = Path::new(".kervan/catalog-events.db");
        if !db_path.exists() {
            return Err(format!(
                "Catalog event database not found at '{}'",
                db_path.display()
            ));
        }
        let log = CatalogEventLog::open_read_only(db_path)
            .map_err(|e| format!("Failed to open catalog events read-only: {e}"))?;
        let res = state_at(&log, at).map_err(|e| format!("Replay failed: {e}"))?;
        if let Some(ref notice) = res.info.notice {
            println!("Notice: {}", notice);
        }

        let entry = if urn_or_path.starts_with("urn:kervan:") {
            res.state.entries.get(&urn_or_path).cloned()
        } else {
            let p = Path::new(&urn_or_path);
            let clean_p = p.strip_prefix("./").unwrap_or(p);
            res.state
                .entries
                .values()
                .find(|e| e.relative_path == clean_p || e.relative_path == p)
                .cloned()
        };

        let e = entry
            .ok_or_else(|| format!("Entry not found in catalog at {}: {}", at, urn_or_path))?;
        serde_json::to_value(e).map_err(|err| err.to_string())?
    } else {
        // Try live daemon first
        let live_result: Result<serde_json::Value, String> = async {
            let mut conn = connect_to_daemon().await?;
            let params = serde_json::json!({
                "urn_or_path": urn_or_path,
            });
            conn.send_request("catalogGet", params, RequestId::Number(2))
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

        match live_result {
            Ok(v) => v,
            Err(_) => {
                let cat_db = Path::new(".kervan/catalog-events.db");
                let cat_file = Path::new(".kervan/catalog.jsonl");
                if !cat_db.exists() && !cat_file.exists() {
                    return Err(format!(
                        "Entry '{}' not found (daemon offline and catalog database/file does not exist).",
                        urn_or_path
                    ));
                }

                if let Ok(store) = CatalogStore::open(cat_file).await {
                    let entry_opt = if urn_or_path.starts_with("urn:kervan:") {
                        store.get(&urn_or_path).await
                    } else {
                        let p = Path::new(&urn_or_path);
                        let clean_p = p.strip_prefix("./").unwrap_or(p);
                        match store.find_by_path(clean_p).await {
                            Some(e) => Some(e),
                            None => store.find_by_path(p).await,
                        }
                    };

                    if let Some(entry) = entry_opt {
                        serde_json::to_value(entry).map_err(|e| e.to_string())?
                    } else if cat_file.exists() {
                        let content =
                            std::fs::read_to_string(cat_file).map_err(|e| e.to_string())?;
                        let mut found = None;
                        for line in content.lines() {
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            if let Ok(entry) = serde_json::from_str::<serde_json::Value>(trimmed) {
                                let urn_match =
                                    entry.get("urn").and_then(|v| v.as_str()) == Some(&urn_or_path);
                                let path_match =
                                    entry.get("relative_path").and_then(|v| v.as_str())
                                        == Some(&urn_or_path);
                                if urn_match || path_match {
                                    found = Some(entry);
                                    break;
                                }
                            }
                        }
                        found
                            .ok_or_else(|| format!("Entry not found in catalog: {}", urn_or_path))?
                    } else {
                        return Err(format!("Entry not found in catalog: {}", urn_or_path));
                    }
                } else if cat_file.exists() {
                    let content = std::fs::read_to_string(cat_file).map_err(|e| e.to_string())?;
                    let mut found = None;
                    for line in content.lines() {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        if let Ok(entry) = serde_json::from_str::<serde_json::Value>(trimmed) {
                            let urn_match =
                                entry.get("urn").and_then(|v| v.as_str()) == Some(&urn_or_path);
                            let path_match = entry.get("relative_path").and_then(|v| v.as_str())
                                == Some(&urn_or_path);
                            if urn_match || path_match {
                                found = Some(entry);
                                break;
                            }
                        }
                    }
                    found.ok_or_else(|| format!("Entry not found in catalog: {}", urn_or_path))?
                } else {
                    return Err(format!("Entry not found in catalog: {}", urn_or_path));
                }
            }
        }
    };

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&entry_val).unwrap_or_default()
        );
        return Ok(());
    }

    println!("\n🔍 Catalog Entry Details\n");
    println!(
        "URN:           {}",
        entry_val.get("urn").and_then(|v| v.as_str()).unwrap_or("-")
    );
    println!(
        "Name:          {}",
        entry_val
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("-")
    );
    println!(
        "Category:      {}",
        entry_val
            .get("category")
            .and_then(|v| v.as_str())
            .unwrap_or("-")
    );
    println!(
        "Path:          {}",
        entry_val
            .get("relative_path")
            .and_then(|v| v.as_str())
            .unwrap_or("-")
    );
    println!(
        "Content Hash:  {}",
        entry_val
            .get("content_hash")
            .and_then(|v| v.as_str())
            .unwrap_or("-")
    );
    println!(
        "Size (bytes):  {}",
        entry_val
            .get("size_bytes")
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
    );
    println!(
        "Created:       {}",
        entry_val
            .get("created_at")
            .and_then(|v| v.as_str())
            .unwrap_or("-")
    );
    println!(
        "Updated:       {}",
        entry_val
            .get("updated_at")
            .and_then(|v| v.as_str())
            .unwrap_or("-")
    );
    if let Some(prov) = entry_val.get("provenance") {
        println!("Provenance:");
        println!(
            "  Project:     {} (dirty: {})",
            prov.get("project_slug")
                .and_then(|v| v.as_str())
                .unwrap_or("-"),
            prov.get("git_dirty")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
        );
        println!(
            "  Git Commit:  {}",
            prov.get("git_commit")
                .and_then(|v| v.as_str())
                .unwrap_or("none")
        );
        println!(
            "  Team ID:     {}",
            prov.get("team_id")
                .and_then(|v| v.as_str())
                .unwrap_or("none")
        );
        println!(
            "  Agent ID:    {}",
            prov.get("agent_id")
                .and_then(|v| v.as_str())
                .unwrap_or("none")
        );
        println!(
            "  Model:       {}",
            prov.get("generator_model")
                .and_then(|v| v.as_str())
                .unwrap_or("none")
        );
    }
    if let Some(meta) = entry_val.get("metadata") {
        if meta.as_object().map(|o| !o.is_empty()).unwrap_or(false) {
            println!(
                "Metadata:      {}",
                serde_json::to_string_pretty(meta).unwrap_or_default()
            );
        }
    }
    println!();
    Ok(())
}
