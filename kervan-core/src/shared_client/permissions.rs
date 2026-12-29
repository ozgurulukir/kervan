use super::JSONRPC_APP_ERROR;
use kervan_core::ipc::protocol::{RequestId, JSONRPC_INVALID_PARAMS};

use super::WriterRef;
use crate::SharedState;
use std::sync::Arc;

/// Persist the live permission context at `config_path`, serialized against
/// concurrent persisters (#1395). The manager lock is released before config
/// I/O, and the context is re-cloned fresh under the persist mutex.
pub(super) async fn persist_permission_context_at(
    config_path: std::path::PathBuf,
    manager: Arc<tokio::sync::RwLock<kervan_core::permissions::manager::PermissionManager>>,
) {
    if let Err(e) =
        kervan_core::permissions::persist_manager_context_to_config_at(&config_path, &manager).await
    {
        kervan_core::log_lifecycle!(
            warn,
            "[permissions] WARN: could not persist permission context to config: {}",
            e
        );
    }
}

/// Persist the daemon's live permission context at its configured path.
pub(super) async fn persist_permission_context(shared: &SharedState) {
    persist_permission_context_at(
        shared.config_path.clone(),
        Arc::clone(&shared.permission_manager),
    )
    .await;
}

/// Report live enforcement state from `PermissionManager` (#558).
pub(super) async fn scm_permission_status(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
) {
    let ctx = shared.permission_manager.read().await.get_context();

    let mut rule_list: Vec<serde_json::Value> = Vec::new();
    for (category, rules) in [
        ("allow", &ctx.always_allow_rules),
        ("deny", &ctx.always_deny_rules),
        ("ask", &ctx.always_ask_rules),
    ] {
        for (source, list) in rules {
            for (idx, rule) in list.iter().enumerate() {
                rule_list.push(serde_json::json!({
                    "id": format!("{category}-{source}-{idx}"),
                    "description": format!("{} rule for '{}' ({})", category, rule.tool_name, source),
                    "tool": rule.tool_name,
                    "action": rule.rule_content.as_deref().unwrap_or("*"),
                    "target_pattern": rule.rule_content.as_deref(),
                    "require_confirmation": category == "ask",
                    "auto_deny": category == "deny",
                    "category": category,
                    "source": source,
                }));
            }
        }
    }
    let count = rule_list.len();
    let mode = serde_json::to_value(&ctx.mode).unwrap_or(serde_json::json!("default"));
    let mut conn_guard = writer.lock().await;
    super::log_send(
        conn_guard
            .send_response(
                id,
                serde_json::json!({"rules": rule_list, "count": count, "mode": mode}),
            )
            .await,
    );
}

pub(super) async fn scm_permission_grant(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    tool: String,
    action: String,
    target: String,
    permanent: bool,
) {
    let rule_content = if target.is_empty() || target == "*" {
        None
    } else {
        Some(target.clone())
    };
    let category = match action.to_ascii_lowercase().as_str() {
        "deny" => "deny",
        "ask" => "ask",
        "allow" => "allow",
        other => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error(
                        Some(id),
                        JSONRPC_INVALID_PARAMS,
                        format!(
                        "Invalid permission action '{other}'. Expected 'allow', 'deny', or 'ask'."
                    ),
                    )
                    .await,
            );
            return;
        }
    };
    {
        let mgr = shared.permission_manager.write().await;
        if let Err(e) = mgr.add_rule(category, "user", &tool, rule_content.clone()) {
            drop(mgr);
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error(Some(id), JSONRPC_INVALID_PARAMS, e)
                    .await,
            );
            return;
        }
    }
    if permanent {
        persist_permission_context(shared).await;
    }
    let mut conn_guard = writer.lock().await;
    super::log_send(
        conn_guard
            .send_response(
                id,
                serde_json::json!({
                    "success": true,
                    "tool": tool,
                    "action": action,
                    "target": target,
                    "permanent": permanent
                }),
            )
            .await,
    );
}

pub(super) async fn scm_permission_revoke(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    tool: String,
    target: String,
) {
    let rule_content = if target.is_empty() || target == "*" {
        None
    } else {
        Some(target.as_str())
    };
    let removed = {
        let mgr = shared.permission_manager.write().await;
        mgr.remove_rule(None, &tool, rule_content).unwrap_or(0)
    };
    if removed > 0 {
        persist_permission_context(shared).await;
    }
    let mut conn_guard = writer.lock().await;
    super::log_send(
        conn_guard
            .send_response(
                id,
                serde_json::json!({"success": removed > 0, "removed": removed}),
            )
            .await,
    );
}

pub(super) async fn scm_permissions_info(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
) {
    let ctx = shared.permission_manager.read().await.get_context();
    let perms = serde_json::to_value(&ctx).unwrap_or(serde_json::json!({
        "mode": "default",
        "always_allow_rules": {},
        "always_deny_rules": {},
        "always_ask_rules": {}
    }));
    let mut conn_guard = writer.lock().await;
    super::log_send(conn_guard.send_response(id, perms).await);
}

pub(super) async fn scm_permissions_add_rule(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    category: String,
    tool_name: String,
    rule_content: Option<String>,
) {
    {
        let mgr = shared.permission_manager.write().await;
        if let Err(e) = mgr.add_rule(&category, "config", &tool_name, rule_content.clone()) {
            drop(mgr);
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error(Some(id), JSONRPC_INVALID_PARAMS, e)
                    .await,
            );
            return;
        }
    }
    persist_permission_context(shared).await;
    let mut conn_guard = writer.lock().await;
    super::log_send(
        conn_guard
            .send_response(
                id,
                serde_json::json!({
                    "success": true,
                    "message": "Rule added and persisted to config.",
                    "category": category,
                    "tool_name": tool_name,
                    "rule_content": rule_content
                }),
            )
            .await,
    );
}

pub(super) async fn scm_permissions_remove_rule(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    category: String,
    tool_name: String,
    rule_content: Option<String>,
) {
    let removed = {
        let mgr = shared.permission_manager.write().await;
        match mgr.remove_rule(Some(&category), &tool_name, rule_content.as_deref()) {
            Ok(count) => count,
            Err(e) => {
                drop(mgr);
                let mut conn_guard = writer.lock().await;
                super::log_send(
                    conn_guard
                        .send_error(Some(id), JSONRPC_INVALID_PARAMS, e)
                        .await,
                );
                return;
            }
        }
    };
    if removed > 0 {
        persist_permission_context(shared).await;
    }
    let mut conn_guard = writer.lock().await;
    super::log_send(
        conn_guard
            .send_response(
                id,
                serde_json::json!({
                    "success": removed > 0,
                    "message": format!("Removed {} rule(s)", removed),
                    "category": category,
                    "tool_name": tool_name,
                    "rule_content": rule_content
                }),
            )
            .await,
    );
}

pub(super) async fn scm_permissions_set_auto_allow(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    channel: String,
    enabled: bool,
) {
    // Persisted knob for clients that answer their own
    // permission prompts (the surface toggle; see ToolPermissionContext::
    // auto_allow_channels). Enforcement is client-side.
    {
        let mgr = shared.permission_manager.write().await;
        mgr.update_context(|c| {
            c.auto_allow_channels.insert(channel.clone(), enabled);
        });
    }
    persist_permission_context(shared).await;
    let mut conn_guard = writer.lock().await;
    super::log_send(
        conn_guard
            .send_response(
                id,
                serde_json::json!({
                    "success": true,
                    "channel": channel,
                    "enabled": enabled,
                    "message": format!(
                        "Auto-allow for channel '{}' {}",
                        channel,
                        if enabled { "enabled" } else { "disabled" }
                    )
                }),
            )
            .await,
    );
}

pub(super) async fn scm_permissions_set_ask_timeout(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    seconds: u64,
) {
    // Persisted prompt-timeout knob, read live by the
    // executor at every prompt. Reject out-of-range
    // values with an error instead of clamping.
    if (5..=3600).contains(&seconds) {
        {
            let mgr = shared.permission_manager.write().await;
            mgr.update_context(|c| c.ask_timeout_secs = seconds);
        }
        persist_permission_context(shared).await;
        let mut conn_guard = writer.lock().await;
        super::log_send(
            conn_guard
                .send_response(
                    id,
                    serde_json::json!({
                        "success": true,
                        "seconds": seconds,
                        "message": format!(
                            "Permission ask timeout set to {}s",
                            seconds
                        )
                    }),
                )
                .await,
        );
    } else {
        let mut conn_guard = writer.lock().await;
        super::log_send(
            conn_guard
                .send_error(
                    Some(id),
                    JSONRPC_APP_ERROR,
                    format!("ask timeout must be 5-3600 seconds, got {}", seconds),
                )
                .await,
        );
    }
}

pub(super) async fn scm_permissions_set_persist_grants(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    enabled: bool,
) {
    // Persisted knob: when false, allow-always grants
    // still allow the current tool but are not written
    // back to config.json.
    {
        let mgr = shared.permission_manager.write().await;
        mgr.update_context(|c| c.persist_grants = enabled);
    }
    persist_permission_context(shared).await;
    let mut conn_guard = writer.lock().await;
    super::log_send(
        conn_guard
            .send_response(
                id,
                serde_json::json!({
                    "success": true,
                    "enabled": enabled,
                    "message": format!(
                        "Allow-always grant persistence {}",
                        if enabled { "enabled" } else { "disabled" }
                    )
                }),
            )
            .await,
    );
}
