//! Catalog artifact freshness status subcommand and helpers.

use std::path::{Path, PathBuf};

use crate::engine::catalog::CatalogStore;
use crate::ipc::protocol::{JsonRpcMessage, RequestId};
use crate::team_cli::client::connect_to_daemon;

pub async fn check_artifact_freshness(
    urn_or_path: &str,
    catalog_path_override: Option<&Path>,
) -> Option<serde_json::Value> {
    let current_dir = std::env::current_dir()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| ".".to_string());

    if catalog_path_override.is_none() {
        let live_result: Result<serde_json::Value, String> =
            tokio::time::timeout(std::time::Duration::from_millis(5000), async {
                let mut conn = connect_to_daemon().await?;
                let params = serde_json::json!({
                    "urn_or_path": urn_or_path,
                    "cwd": current_dir,
                });
                conn.send_request("catalogFreshness", params, RequestId::Number(3))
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
            })
            .await
            .map_err(|_| "IPC timeout".to_string())
            .and_then(|r| r);

        if let Ok(val) = live_result {
            return Some(val);
        }
    }

    let default_cat_file = PathBuf::from(".kervan/catalog.jsonl");
    let cat_file = catalog_path_override.unwrap_or(&default_cat_file);
    let cat_db = cat_file.with_file_name("catalog-events.db");

    if cat_file.exists() || cat_db.exists() {
        if let Ok(store) = CatalogStore::open(cat_file).await {
            let default_root = PathBuf::from(".");
            let root = catalog_path_override
                .and_then(|p| p.parent())
                .unwrap_or(&default_root);
            let status = if urn_or_path.starts_with("urn:kervan:") {
                store.check_freshness(urn_or_path, root, None).await
            } else {
                let p = Path::new(urn_or_path);
                let clean_p = p.strip_prefix("./").unwrap_or(p);
                match store.find_freshness_by_path(clean_p, root, None).await {
                    Some(s) => Some(s),
                    None => store.find_freshness_by_path(p, root, None).await,
                }
            };

            if let Some(st) = status {
                return serde_json::to_value(&st).ok();
            }
        }
    }

    None
}

pub async fn cmd_catalog_status(urn_or_path: &str) -> Result<(), String> {
    cmd_catalog_status_in(urn_or_path, None).await
}

pub async fn cmd_catalog_status_in(
    urn_or_path: &str,
    catalog_path_override: Option<&Path>,
) -> Result<(), String> {
    let status_val = check_artifact_freshness(urn_or_path, catalog_path_override)
        .await
        .ok_or_else(|| format!("Entry '{}' not found in catalog.", urn_or_path))?;

    println!("\n🌿 Catalog Freshness Status for: {}\n", urn_or_path);
    let type_str = status_val
        .get("status")
        .or_else(|| status_val.get("type"))
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");
    match type_str {
        "fresh" => {
            println!("Status:       ✅ FRESH");
            println!("Description:  Artifact matches upstream inputs and git commit exactly.");
        }
        "stale" => {
            println!("Status:       ⚠️  STALE");
            if let Some(details) = status_val.get("details") {
                let reason_type = details
                    .get("type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown");
                println!("Reason:       {}", reason_type);
                if let Some(msg) = details.get("message").and_then(|v| v.as_str()) {
                    println!("Details:      {}", msg);
                }
            }
        }
        "expired" => {
            println!("Status:       ⏰ EXPIRED (TTL elapsed)");
        }
        "dirty" => {
            println!("Status:       🚨 DIRTY (Upstream dependency changed)");
        }
        "missing" => {
            println!("Status:       ❌ MISSING (File does not exist on disk)");
        }
        other => {
            println!("Status:       {}", other);
        }
    }
    println!();
    Ok(())
}
