//! Catalog listing and index synchronization subcommands.

use std::io::Write;
use std::path::Path;

use crate::ipc::protocol::{JsonRpcMessage, RequestId};
use crate::team_cli::args::{flag_value, unknown_flag_err};
use crate::team_cli::client::connect_to_daemon;

pub async fn cmd_catalog_list(args: &[String]) -> Result<(), String> {
    let mut category: Option<String> = None;
    let mut project: Option<String> = None;
    let mut limit: usize = 50;
    let mut stale_only = false;
    let mut at_spec: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--category" | "-c" => {
                let raw = flag_value(args, "--category", i)?;
                category = Some(raw);
                i += 2;
            }
            "--project" | "-p" => {
                let raw = flag_value(args, "--project", i)?;
                project = Some(raw);
                i += 2;
            }
            "--limit" | "-l" => {
                let raw = flag_value(args, "--limit", i)?;
                limit = raw.parse().map_err(|_| {
                    format!(
                        "--limit requires a number, got '{}'. Example: --limit 20",
                        raw
                    )
                })?;
                i += 2;
            }
            "--stale-only" => {
                stale_only = true;
                i += 1;
            }
            "--at" => {
                let raw = flag_value(args, "--at", i)?;
                at_spec = Some(raw);
                i += 2;
            }
            other => {
                return Err(unknown_flag_err(
                    other,
                    &[
                        "--category",
                        "-c",
                        "--project",
                        "-p",
                        "--limit",
                        "-l",
                        "--stale-only",
                        "--at",
                    ],
                ));
            }
        }
    }

    let entries_val = if let Some(ref at) = at_spec {
        let db_path = Path::new(".kervan/catalog-events.db");
        if !db_path.exists() {
            writeln!(
                std::io::stdout(),
                "No catalog found at .kervan/catalog-events.db"
            )
            .map_err(|e| format!("Failed to write catalog list notice to stdout: {}", e))?;
            return Ok(());
        }
        let log = crate::engine::catalog::events::CatalogEventLog::open_read_only(db_path)
            .map_err(|e| format!("Failed to open catalog events read-only: {e}"))?;
        let res = crate::engine::catalog::history::state_at(&log, at)
            .map_err(|e| format!("Time-travel query failed: {e}"))?;

        let mut list = Vec::new();
        for entry in res.state.entries.values() {
            if let Some(ref cat) = category {
                if entry.category.to_string() != *cat {
                    continue;
                }
            }
            if let Some(ref prj) = project {
                if entry.provenance.project_slug != *prj {
                    continue;
                }
            }
            if let Ok(v) = serde_json::to_value(entry) {
                list.push(v);
            }
        }
        list.truncate(limit);
        serde_json::Value::Array(list)
    } else {
        // Try live daemon first
        let live_result: Result<serde_json::Value, String> = async {
            let mut conn = connect_to_daemon().await?;
            let params = serde_json::json!({
                "category": category,
                "project": project,
                "limit": limit,
            });
            conn.send_request("catalogList", params, RequestId::Number(2))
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
            Ok(v) => v
                .get("entries")
                .cloned()
                .unwrap_or_else(|| serde_json::json!([])),
            Err(_) => {
                // Offline fallback: read event database first, then export jsonl
                let cat_db = Path::new(".kervan/catalog-events.db");
                let cat_file = Path::new(".kervan/catalog.jsonl");
                if !cat_db.exists() && !cat_file.exists() {
                    writeln!(
                        std::io::stdout(),
                        "No catalog found (daemon offline and .kervan/catalog-events.db / catalog.jsonl do not exist)."
                    )
                    .map_err(|e| {
                        format!("Failed to write catalog list notice to stdout: {}", e)
                    })?;
                    return Ok(());
                }

                if let Ok(store) = crate::engine::catalog::CatalogStore::open(cat_file).await {
                    let parsed_cat = category.as_deref().and_then(|c| c.parse().ok());
                    let query = crate::engine::catalog::CatalogQuery {
                        category: parsed_cat,
                        project: project.clone(),
                        limit: Some(limit),
                        ..Default::default()
                    };
                    let entries = store.query(&query).await;
                    let val_list: Vec<serde_json::Value> = entries
                        .into_iter()
                        .filter_map(|e| serde_json::to_value(e).ok())
                        .collect();
                    serde_json::Value::Array(val_list)
                } else if cat_file.exists() {
                    let content = std::fs::read_to_string(cat_file).map_err(|e| e.to_string())?;
                    let mut list = Vec::new();
                    for line in content.lines() {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        if let Ok(entry) = serde_json::from_str::<serde_json::Value>(trimmed) {
                            if let Some(ref cat) = category {
                                if entry.get("category").and_then(|v| v.as_str())
                                    != Some(cat.as_str())
                                {
                                    continue;
                                }
                            }
                            if let Some(ref prj) = project {
                                let entry_prj = entry
                                    .get("provenance")
                                    .and_then(|p| p.get("project_slug"))
                                    .and_then(|v| v.as_str());
                                if entry_prj != Some(prj.as_str()) {
                                    continue;
                                }
                            }
                            list.push(entry);
                        }
                    }
                    list.truncate(limit);
                    serde_json::Value::Array(list)
                } else {
                    serde_json::Value::Array(vec![])
                }
            }
        }
    };

    let array = entries_val.as_array().cloned().unwrap_or_default();
    if array.is_empty() {
        writeln!(std::io::stdout(), "Catalog is empty or no matches found.")
            .map_err(|e| format!("Failed to write catalog list notice to stdout: {}", e))?;
        return Ok(());
    }

    let mut filtered_entries = Vec::new();
    for entry in array {
        if stale_only {
            let urn_or_path = entry
                .get("urn")
                .and_then(|v| v.as_str())
                .or_else(|| entry.get("relative_path").and_then(|v| v.as_str()))
                .unwrap_or("");
            if let Some(status_val) = super::check_artifact_freshness(urn_or_path, None).await {
                let is_fresh = status_val
                    .get("status")
                    .or_else(|| status_val.get("type"))
                    .and_then(|v| v.as_str())
                    == Some("fresh");
                if is_fresh {
                    continue;
                }
            }
        }
        filtered_entries.push(entry);
    }

    if filtered_entries.is_empty() && stale_only {
        writeln!(std::io::stdout(), "No stale catalog entries found.")
            .map_err(|e| format!("Failed to write catalog list notice to stdout: {}", e))?;
        return Ok(());
    }

    let at_suffix = at_spec
        .as_deref()
        .map(|s| format!(" (at {})", s))
        .unwrap_or_default();
    writeln!(
        std::io::stdout(),
        "\n📦 Centralized Project Catalog{} (showing {})\n",
        at_suffix,
        filtered_entries.len()
    )
    .map_err(|e| format!("Failed to write catalog list header to stdout: {}", e))?;
    writeln!(
        std::io::stdout(),
        "  {:<12} | {:<28} | {:<30}",
        "CATEGORY",
        "NAME",
        "PATH / TARGET"
    )
    .map_err(|e| format!("Failed to write catalog list header to stdout: {}", e))?;
    writeln!(
        std::io::stdout(),
        "  {:-<12}-|-{:-<28}-|-{:-<30}",
        "",
        "",
        ""
    )
    .map_err(|e| format!("Failed to write catalog list header to stdout: {}", e))?;

    for entry in filtered_entries {
        let cat = entry
            .get("category")
            .and_then(|v| v.as_str())
            .unwrap_or("-");
        let name = entry.get("name").and_then(|v| v.as_str()).unwrap_or("-");
        let path = entry
            .get("relative_path")
            .and_then(|v| v.as_str())
            .unwrap_or("-");
        let urn = entry.get("urn").and_then(|v| v.as_str()).unwrap_or("");
        let target = if path != "-" { path } else { urn };

        let short_name = if name.len() > 28 {
            let truncated =
                crate::tools::builtins::unified_search_types::truncate_to_char_boundary(name, 25);
            format!("{}...", truncated)
        } else {
            name.to_string()
        };

        writeln!(
            std::io::stdout(),
            "  {:<12} | {:<28} | {}",
            cat,
            short_name,
            target
        )
        .map_err(|e| format!("Failed to write catalog list row to stdout: {}", e))?;
    }
    writeln!(std::io::stdout())
        .map_err(|e| format!("Failed to write catalog list to stdout: {}", e))?;
    Ok(())
}

pub async fn cmd_catalog_sync(args: &[String]) -> Result<(), String> {
    let mut category: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--category" | "-c" => {
                let raw = flag_value(args, "--category", i)?;
                category = Some(raw);
                i += 2;
            }
            other => {
                return Err(unknown_flag_err(other, &["--category", "-c"]));
            }
        }
    }

    println!("\n🔄 Synchronizing Kervan Catalog Across Ecosystem Layers...\n");
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let cat_file = cwd.join(".kervan").join("catalog.jsonl");
    let store = crate::engine::catalog::CatalogStore::open(&cat_file)
        .await
        .map_err(|e| format!("Failed to open catalog store: {}", e))?;
    store
        .set_trust_gate(crate::config::load_global_config().trust_gate)
        .await;

    let report = if let Some(ref cat_str) = category {
        let cat: crate::engine::catalog::IndexCategory = cat_str
            .parse()
            .map_err(|e| format!("Invalid category '{}': {}", cat_str, e))?;
        store.sync_category(cat, &cwd).await
    } else {
        store.sync_all(&cwd).await
    }
    .map_err(|e| format!("Sync error: {}", e))?;

    println!("  Scanned:    {} item(s)", report.scanned);
    println!("  Registered: {} new item(s)", report.registered);
    println!("  Updated:    {} modified item(s)", report.updated);
    println!("  Unchanged:  {} item(s)", report.unchanged);
    if !report.errors.is_empty() {
        println!("  Errors ({}):", report.errors.len());
        for err in &report.errors {
            println!("    - {}", err);
        }
    }
    println!("\n✨ Sync finished.\n");
    Ok(())
}
