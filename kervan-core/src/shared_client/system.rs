use super::WriterRef;
use super::JSONRPC_APP_ERROR;
use crate::SharedState;
use kervan_core::ipc;
use kervan_core::ipc::protocol::RequestId;
use kervan_core::ipc::protocol::JSONRPC_INVALID_PARAMS;
/// Serializes the whole read-modify-save-write cycle of `config.set`.
/// The RwLock read guard is dropped after cloning, so two concurrent sets
/// could otherwise each clone the same pre-mutation config and persist a
/// stale snapshot, leaving disk and live state diverged (TOCTOU lost update).
pub(super) static CONFIG_SET_MUTATION_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
/// Serializes `config.set` end to end (mutation + live reconciliation + reply)
/// so two concurrent MCP key mutations cannot reconcile in the reverse order of
/// their disk writes and leave the live runtime out of sync (#1375). Tokio's
/// mutex is used because the guard spans awaits; the std mutex above stays
/// scoped to the synchronous read-modify-save cycle shared with telemetry.
static CONFIG_SET_SERIAL_LOCK: std::sync::LazyLock<tokio::sync::Mutex<()>> =
    std::sync::LazyLock::new(|| tokio::sync::Mutex::new(()));
pub(super) async fn scm_model_list(writer: WriterRef<'_>, id: RequestId) {
    let result = ipc::handlers::model::handle_model_list();
    let mut conn_guard = writer.lock().await;
    super::log_send(conn_guard.send_response(id, result).await);
}

pub(super) async fn scm_model_route(writer: WriterRef<'_>, id: RequestId, task: String) {
    let result = ipc::handlers::model::handle_model_route(&task);
    let mut conn_guard = writer.lock().await;
    super::log_send(conn_guard.send_response(id, result).await);
}

pub(super) async fn scm_model_budget(writer: WriterRef<'_>, id: RequestId) {
    let result = ipc::handlers::model::handle_model_budget();
    let mut conn_guard = writer.lock().await;
    super::log_send(conn_guard.send_response(id, result).await);
}

pub(super) async fn scm_config_model(shared: &SharedState, writer: WriterRef<'_>, id: RequestId) {
    // Mask API key: show first 4 + last 4
    let mask_key = |key: &Option<String>| -> String {
        match key {
            Some(k) if k.len() > 8 => {
                let prefix = &k[..4];
                let suffix = &k[k.len() - 4..];
                format!("{}****{}", prefix, suffix)
            }
            Some(_k) => "****".to_string(),
            None => "(not configured)".to_string(),
        }
    };

    // Check if using model_profiles format
    let cfg = shared.config();
    let primary_model = if let Some(ref pname) = cfg.primary_profile {
        cfg.model_profiles
            .get(pname)
            .map(|p| p.model.clone())
            .unwrap_or_else(|| cfg.model.clone())
    } else {
        cfg.model.clone()
    };

    let primary_api_type = if let Some(ref pname) = cfg.primary_profile {
        cfg.model_profiles
            .get(pname)
            .map(|p| p.api_type.clone())
            .unwrap_or_else(|| cfg.api_type.clone())
    } else {
        cfg.api_type.clone()
    };

    let primary_key = if let Some(ref pname) = cfg.primary_profile {
        cfg.model_profiles
            .get(pname)
            .and_then(|p| p.api_key.clone())
    } else {
        // Check env for legacy key
        std::env::var("ANTHROPIC_API_KEY").ok()
    };

    let primary_base_url = if let Some(ref pname) = cfg.primary_profile {
        cfg.model_profiles
            .get(pname)
            .and_then(|p| p.base_url.clone())
            .or_else(|| std::env::var("ANTHROPIC_BASE_URL").ok())
    } else {
        cfg.openai_base_url
            .clone()
            .or_else(|| std::env::var("ANTHROPIC_BASE_URL").ok())
    };

    let primary_window = if let Some(ref pname) = cfg.primary_profile {
        cfg.model_profiles
            .get(pname)
            .map(|p| p.context_window)
            .unwrap_or(cfg.context_window)
    } else {
        cfg.context_window
    };

    let primary_threshold = if let Some(ref pname) = cfg.primary_profile {
        cfg.model_profiles
            .get(pname)
            .map(|p| p.auto_compact_threshold_ratio)
            .unwrap_or(cfg.auto_compact_threshold_ratio)
    } else {
        cfg.auto_compact_threshold_ratio
    };

    // Build fallback chain
    let fallback_chain: Vec<serde_json::Value> = if !cfg.fallback_profiles.is_empty() {
        cfg.fallback_profiles
            .iter()
            .filter_map(|name| {
                cfg.model_profiles.get(name).map(|p| {
                    serde_json::json!({
                        "name": name,
                        "model": p.model,
                        "api_type": p.api_type,
                        "context_window": p.context_window,
                        "api_key_masked": mask_key(&p.api_key),
                    })
                })
            })
            .collect()
    } else {
        cfg.fallback_models
            .iter()
            .map(|m| {
                serde_json::json!({
                    "name": m,
                    "model": m,
                })
            })
            .collect()
    };

    let result = serde_json::json!({
        "primary_model": primary_model,
        "primary_api_type": primary_api_type,
        "primary_api_key_masked": mask_key(&primary_key),
        "primary_base_url": primary_base_url,
        "primary_context_window": primary_window,
        "primary_threshold_ratio": primary_threshold,
        "fallback_chain": fallback_chain,
        "max_retries_per_model": cfg.max_retries_per_model,
    });
    let mut conn_guard = writer.lock().await;
    super::log_send(conn_guard.send_response(id, result).await);
}

pub(super) async fn scm_config_show(shared: &SharedState, writer: WriterRef<'_>, id: RequestId) {
    // Serialize config with secret values masked
    let mut config_json = {
        let cfg = shared
            .kervan_config
            .read()
            .unwrap_or_else(|e| e.into_inner());
        serde_json::to_value(&*cfg).unwrap_or(serde_json::json!({}))
    };
    mask_secret_values(&mut config_json);

    let mut conn_guard = writer.lock().await;
    super::log_send(
        conn_guard
            .send_response(id, serde_json::json!({"config": config_json}))
            .await,
    );
}

/// Apply the memory-related config to all three live memory components.
/// Shared by `config.reload` (and directly tested) so none is left on stale
/// config after a reload (#545).
fn apply_memory_config(
    stores: &kervan_core::engine::memory::MemoryStoreRegistry,
    archive: &kervan_core::engine::memory::MemoryArchive,
    cleanup: &kervan_core::engine::memory::MemoryCleanupScheduler,
    config: &kervan_core::engine::memory::DecayConfig,
) {
    stores.set_decay_config_all(config.clone());
    archive.set_max_entries(config.max_entries);
    cleanup.update_config(config.clone());
}

/// Re-read the on-disk GLOBAL config into the daemon's live state and return
/// the JSON-RPC response body (`config` masked).
///
/// Split out of [`scm_config_reload`] so recovery (#370) can reload daemon-wide state without a session.
pub(crate) async fn reload_config(shared: &SharedState) -> Result<serde_json::Value, String> {
    let _ready_guard = kervan_core::engine::sd_notify::reloading_guard();
    // --config is resolved once at startup; re-resolving here would reload a
    // different file than the one the daemon is actually running (#942 follow-up).
    let config_path = shared.config_path.clone();
    let workspace_cwd = shared.workspace_cwd.clone();
    let mut candidate_cfg = {
        let cfg_guard = shared
            .kervan_config
            .read()
            .unwrap_or_else(|e| e.into_inner());
        cfg_guard.clone()
    };

    // Perform blocking config file I/O off the async runtime without holding
    // `shared.kervan_config` write lock (#751).
    let (reload_result, updated_cfg) = tokio::task::spawn_blocking(move || {
        let res = kervan_core::config::reload_config_from_path_with_cwd(
            &mut candidate_cfg,
            &config_path,
            Some(std::path::Path::new(&workspace_cwd)),
        );
        let cfg = if res.is_ok() {
            Some(candidate_cfg)
        } else {
            None
        };
        (res, cfg)
    })
    .await
    .map_err(|e| format!("Config reload task failed: {}", e))?;

    if let Some(ref new_cfg) = updated_cfg {
        let mut cfg_guard = shared
            .kervan_config
            .write()
            .unwrap_or_else(|e| e.into_inner());
        *cfg_guard = new_cfg.clone();
    }

    match reload_result {
        Ok(outcome) => {
            let current_cfg = updated_cfg.expect("updated_cfg must be present on Ok");
            kervan_core::engine::cost_tracker::init_global_pricing(&current_cfg);
            apply_memory_config(
                &shared.memory_stores,
                &shared.memory_archive,
                &shared.memory_cleanup,
                &current_cfg.memory,
            );
            super::telemetry::apply_live_config(shared, &current_cfg);
            shared
                .session_registry
                .set_stall_threshold_secs(current_cfg.turn_stall_threshold_secs);
            {
                // Apply permissions live (#420), resetting to defaults on removal.
                let pm = shared.permission_manager.write().await;
                let ctx = current_cfg.permissions.clone().unwrap_or_else(
                    kervan_core::permissions::manager::ToolPermissionContext::default,
                );
                pm.set_context(ctx);
            }

            // #329: re-seed the live skill trust snapshot + catalog prompt.
            let reloaded_gate = current_cfg.trust_gate.clone();
            crate::startup::reseed_skill_catalog(shared, &reloaded_gate).await;

            // #1333: reconcile the live MCP runtime with the freshly discovered
            // server set, so MCP config edits apply without a daemon restart.
            let non_reloadable = super::mcp::reload_mcp_reconcile(
                shared,
                &current_cfg,
                outcome.non_reloadable_ignored,
            )
            .await;
            Ok(super::mcp::reload_response(&current_cfg, non_reloadable))
        }
        Err(e) => Err(e.to_string()),
    }
}

pub(super) async fn scm_config_reload(shared: &SharedState, writer: WriterRef<'_>, id: RequestId) {
    match reload_config(shared).await {
        Ok(resp) => {
            let mut conn_guard = writer.lock().await;
            super::log_send(conn_guard.send_response(id, resp).await);
            super::log_send(
                conn_guard
                    .send_notification(
                        "config/reloaded",
                        serde_json::json!({
                            "reloaded_at": chrono::Utc::now().to_rfc3339(),
                        }),
                    )
                    .await,
            );
        }
        Err(message) => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error(Some(id), JSONRPC_INVALID_PARAMS, message)
                    .await,
            );
        }
    }
}

/// Serialized global config read-modify-write at the path the daemon was
/// started with. `config_path` is injected from `SharedState` so `config.set`
/// never silently writes the env/default file behind an operator's `--config`
/// (#942 follow-up). The guard stays inside this synchronous helper so it is
/// dropped before any await in the caller.
fn mutate_config_at_path(
    config_path: &std::path::Path,
    workspace_cwd: &std::path::Path,
    live_config: &std::sync::RwLock<kervan_core::config::KervanConfig>,
    key: &str,
    value: serde_json::Value,
    confirm: bool,
) -> Result<
    (serde_json::Value, kervan_core::config::KervanConfig),
    kervan_core::config::ConfigMutationError,
> {
    let _mutation_guard = CONFIG_SET_MUTATION_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut ret = None;
    let mut err = None;
    let res = kervan_core::config::modify_config_file(config_path, |disk_cfg| {
        match kervan_core::config::apply_config_mutation(disk_cfg, key, value.clone(), confirm) {
            Ok(ret_val) => {
                ret = Some(ret_val);
                Ok(())
            }
            Err(e) => {
                err = Some(e);
                Err(std::io::Error::other("mutation rejected"))
            }
        }
    });
    match res {
        Ok((new_cfg, _)) => {
            // `modify_config_file` returns the RAW global config + mutation.
            // Re-apply the workspace + env tiers so the live effective
            // model/max_turns/budget do not silently revert to disk values.
            // The on-disk file was already saved by modify_config_file; only
            // the live state gets the overrides.
            let mut live_cfg = new_cfg;
            kervan_core::config::apply_project_and_env_overrides(
                &mut live_cfg,
                Some(workspace_cwd),
            );
            let mut cfg_guard = live_config.write().unwrap_or_else(|e| e.into_inner());
            *cfg_guard = live_cfg.clone();
            Ok((ret.unwrap(), live_cfg))
        }
        Err(e) => Err(match err {
            Some(mutation_err) => mutation_err,
            None => kervan_core::config::ConfigMutationError::IoError(e.to_string()),
        }),
    }
}

pub(super) async fn scm_config_set(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    key: String,
    value: serde_json::Value,
    confirm: bool,
) {
    let _serial_guard = CONFIG_SET_SERIAL_LOCK.lock().await;
    let (mutation_result, updated_cfg) = match mutate_config_at_path(
        &shared.config_path,
        std::path::Path::new(&shared.workspace_cwd),
        &shared.kervan_config,
        &key,
        value,
        confirm,
    ) {
        Ok((ret, live_cfg)) => {
            super::telemetry::apply_live_config(shared, &live_cfg);
            (Ok(ret), Some(live_cfg))
        }
        Err(e) => (Err(e), None),
    };

    match mutation_result {
        Ok(ret_val) => {
            let mut non_reloadable_ignored = Vec::new();
            if let Some(new_cfg) = updated_cfg {
                shared
                    .memory_stores
                    .set_decay_config_all(new_cfg.memory.clone());
                shared
                    .memory_archive
                    .set_max_entries(new_cfg.memory.max_entries);
                shared.memory_cleanup.update_config(new_cfg.memory.clone());
                shared
                    .session_registry
                    .set_stall_threshold_secs(new_cfg.turn_stall_threshold_secs);
                {
                    let pm = shared.permission_manager.write().await;
                    let ctx = new_cfg.permissions.clone().unwrap_or_default();
                    pm.set_context(ctx);
                }
                if key.starts_with("trust_gate.") {
                    crate::startup::reseed_skill_catalog(shared, &new_cfg.trust_gate).await;
                }
                // #1375: `config/reloaded` must mean the live MCP runtime
                // actually reconciled, not just that the file changed (#1355).
                if super::mcp::is_mcp_config_key(&key) {
                    non_reloadable_ignored =
                        super::mcp::reload_mcp_reconcile(shared, &new_cfg, Vec::new()).await;
                }
            }
            let mut val_for_resp = ret_val;
            mask_secret_values(&mut val_for_resp);
            let mut resp_json = serde_json::json!({
                "success": true,
                "key": key,
                "value": val_for_resp,
            });
            if !non_reloadable_ignored.is_empty() {
                resp_json["non_reloadable_ignored"] =
                    serde_json::to_value(&non_reloadable_ignored).unwrap();
            }
            if key == "openai_base_url" || key == "api_type" || key == "wake.webhook_bind" {
                let warn = format!(
                    "Setting '{key}' requires a daemon restart to take effect on the running daemon/API client."
                );
                kervan_core::log_lifecycle!(warn, "[config] Warning: {warn}");
                resp_json["warning"] = serde_json::Value::String(warn);
            }
            let mut conn_guard = writer.lock().await;
            super::log_send(conn_guard.send_response(id, resp_json).await);
            super::log_send(
                conn_guard
                    .send_notification(
                        "config/reloaded",
                        serde_json::json!({
                            "key": key,
                        }),
                    )
                    .await,
            );
        }
        Err(e) => {
            let mut conn_guard = writer.lock().await;
            use kervan_core::config::ConfigMutationError as Cme;
            let code = match e {
                Cme::SecretNotAllowed
                | Cme::UnknownKey(_)
                | Cme::NotSettable { .. }
                | Cme::ConfirmationRequired(_)
                | Cme::InvalidValue { .. } => JSONRPC_INVALID_PARAMS,
                Cme::IoError(_) => JSONRPC_APP_ERROR,
            };
            super::log_send(conn_guard.send_error(Some(id), code, e.to_string()).await);
        }
    }
}

/// `evolution.stats` (#382): read-only aggregate over the trajectory store.
/// A missing/empty store returns zeroes, never an error — the panel exists to
/// answer "is attribution happening at all?".
pub(super) async fn scm_evolution_stats(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
) {
    let stats = shared.evolution_engine.trajectory_stats().await;
    let mut payload = serde_json::to_value(&stats).unwrap_or_else(|_| serde_json::json!({}));
    if let Some(object) = payload.as_object_mut() {
        object.insert("success".to_string(), serde_json::json!(true));
    }
    let mut conn_guard = writer.lock().await;
    super::log_send(conn_guard.send_response(id, payload).await);
}

pub(super) async fn scm_evolution_export(
    shared: &SharedState,
    session_cwd: &std::path::Path,
    writer: WriterRef<'_>,
    id: RequestId,
    path: String,
) {
    let export = match super::export_path::contain_export_path(&path, session_cwd).await {
        Ok(contained) => {
            shared
                .evolution_engine
                .export_training_data_to(&contained)
                .await
        }
        Err(reason) => Err(reason),
    };
    let mut conn_guard = writer.lock().await;
    match export {
        Ok(result) => {
            super::log_send(
                conn_guard
                    .send_response(
                        id,
                        serde_json::json!({
                            "success": true,
                            "path": result.path,
                            "rows": result.rows,
                            "rated_rows": result.rated_rows,
                        }),
                    )
                    .await,
            );
        }
        Err(e) => {
            super::log_send(conn_guard.send_error(Some(id), JSONRPC_APP_ERROR, e).await);
        }
    }
}

/// Recursively mask string values under secret-bearing keys (api_key /
/// token / secret / password) anywhere in the config tree — including the
/// flattened `extra` map, where third-party sections like `telegram` keep
/// their credentials. Numbers and non-secret keys pass through untouched.
pub(crate) fn mask_secret_values(value: &mut serde_json::Value) {
    const SHORT_MASK: &str = "****";
    match value {
        serde_json::Value::Object(map) => {
            for (key, v) in map.iter_mut() {
                let key = key.to_lowercase();
                let secret_key = key.contains("api_key")
                    || key.contains("apikey")
                    || key.contains("api-key")
                    || key.contains("token")
                    || key.contains("secret")
                    || key.contains("password");
                if secret_key {
                    if let serde_json::Value::String(s) = v {
                        if !s.is_empty() && !s.contains(SHORT_MASK) {
                            *s = if s.chars().count() > 8 {
                                let chars: Vec<char> = s.chars().collect();
                                let head: String = chars[..4].iter().collect();
                                let tail: String = chars[chars.len() - 4..].iter().collect();
                                format!("{}{}{}", head, SHORT_MASK, tail)
                            } else {
                                SHORT_MASK.to_string()
                            };
                        }
                        continue;
                    }
                }
                mask_secret_values(v);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items.iter_mut() {
                mask_secret_values(item);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
pub(crate) mod mask_tests {
    use super::mask_secret_values;
    use serde_json::json;

    #[test]
    fn memory_config_reload_updates_store_archive_and_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(kervan_core::engine::memory::MemoryStore::load_with_path(
            dir.path().join("memory.jsonl"),
        ));
        let archive =
            std::sync::Arc::new(kervan_core::engine::memory::MemoryArchive::load_with_path(
                dir.path().join("memory_archive.jsonl"),
            ));
        let cleanup = kervan_core::engine::memory::MemoryCleanupScheduler::new(
            std::sync::Arc::clone(&store),
            std::sync::Arc::clone(&archive),
            kervan_core::engine::memory::DecayConfig::default(),
        );

        let cfg = kervan_core::engine::memory::DecayConfig {
            max_entries: 42,
            cleanup_interval_hours: 7,
            ..Default::default()
        };
        let stores = kervan_core::engine::memory::MemoryStoreRegistry::new(store.clone());
        super::apply_memory_config(&stores, &archive, &cleanup, &cfg);

        assert_eq!(store.decay_config(), cfg);
        assert_eq!(archive.max_entries(), 42);
        assert_eq!(cleanup.decay_config(), cfg);
    }

    #[test]
    fn test_masks_nested_extra_secrets() {
        // Configs flatten unknown sections (e.g. telegram) into `extra`;
        // their credentials must not survive config.show. Both spellings
        // are pinned: the gateway config fields renamed to camelCase
        // (commit round: allowedChatIds / appSecret …), and the matcher
        // must stay spelling-agnostic or the renamed keys would leak
        // plaintext into the config.show / config.reload / config.set
        // responses.
        let mut v = json!({
            "model": "m",
            "extra": {
                "telegram": { "token": "123456:ABC-DEF-GHI", "allowedChatIds": [1] },
                "feishu": {
                    "app_secret": "supersecret",
                    "appSecret": "camelSecret",
                    "botOpenId": "ou_plain"
                }
            }
        });
        mask_secret_values(&mut v);
        assert_eq!(v["extra"]["telegram"]["token"], "1234****-GHI");
        assert_eq!(v["extra"]["feishu"]["app_secret"], "supe****cret");
        // The camelCase rename must not bypass the matcher.
        assert_eq!(v["extra"]["feishu"]["appSecret"], "came****cret");
        // Non-secret keys pass through untouched.
        assert_eq!(v["extra"]["feishu"]["botOpenId"], "ou_plain");
        assert_eq!(v["extra"]["telegram"]["allowedChatIds"][0], 1);
    }

    #[test]
    fn test_masks_api_keys_everywhere() {
        let mut v = json!({
            "api_key": "sk-ant-verylongkeyvalue",
            "model_profiles": {
                "inferx": { "api_key": "ark-live-key-12345678", "model": "gpt" }
            }
        });
        mask_secret_values(&mut v);
        assert_eq!(v["api_key"], "sk-a****alue");
        assert_eq!(v["model_profiles"]["inferx"]["api_key"], "ark-****5678");
        assert_eq!(v["model_profiles"]["inferx"]["model"], "gpt");
    }

    #[test]
    fn test_leaves_non_secrets_untouched() {
        let mut v = json!({
            "max_tokens": 16384,
            "model": "claude",
            "openai_base_url": "https://api.example.com"
        });
        mask_secret_values(&mut v);
        // Numeric token counts are not secrets.
        assert_eq!(v["max_tokens"], 16384);
        assert_eq!(v["model"], "claude");
        assert_eq!(v["openai_base_url"], "https://api.example.com");
    }

    #[test]
    fn test_substring_key_match_is_conservative() {
        // Any key containing "token"/"secret"/... is treated as secret when
        // the value is a string — over-masking config.show is acceptable,
        // under-masking is not.
        let mut v = json!({ "token_count_hint": "aggregate only" });
        mask_secret_values(&mut v);
        assert_eq!(v["token_count_hint"], "aggr****only");
    }

    #[test]
    fn test_masks_inside_arrays_and_skips_already_masked() {
        let mut v = json!({
            "profiles": [ { "password": "hunter2" }, { "password": "correct-horse-battery" } ]
        });
        mask_secret_values(&mut v);
        assert_eq!(v["profiles"][0]["password"], "****");
        assert_eq!(v["profiles"][1]["password"], "corr****tery");

        let mut twice = json!({ "token": "abcd****wxyz" });
        mask_secret_values(&mut twice);
        assert_eq!(
            twice["token"], "abcd****wxyz",
            "double-masking must not mangle"
        );
    }
}

#[cfg(test)]
mod config_path_authority_tests {
    use super::*;
    use std::ffi::OsString;
    use std::path::Path;
    use std::sync::{Mutex, MutexGuard};

    static CONFIG_PATH_ENV_LOCK: Mutex<()> = Mutex::new(());

    /// This is a *bin* test module: the lib's `brand_home::test_env::HomeEnv`
    /// is `pub(crate)` and cfg-gated, so it cannot be used here. Pinning
    /// `KERVAN_CONFIG_PATH` at a temp file keeps the test hermetic without
    /// touching HOME or the real state root.
    struct ConfigPathEnvGuard {
        saved: Option<OsString>,
        _guard: MutexGuard<'static, ()>,
    }

    impl ConfigPathEnvGuard {
        fn set(path: &Path) -> Self {
            let guard = CONFIG_PATH_ENV_LOCK
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let saved = std::env::var_os("KERVAN_CONFIG_PATH");
            std::env::set_var("KERVAN_CONFIG_PATH", path);
            Self {
                saved,
                _guard: guard,
            }
        }
    }

    impl Drop for ConfigPathEnvGuard {
        fn drop(&mut self) {
            match &self.saved {
                Some(value) => std::env::set_var("KERVAN_CONFIG_PATH", value),
                None => std::env::remove_var("KERVAN_CONFIG_PATH"),
            }
        }
    }

    #[test]
    fn config_set_mutates_injected_path_and_leaves_env_default_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let injected = dir.path().join("--config.json");
        let _config_env = ConfigPathEnvGuard::set(&dir.path().join("env-default.json"));
        let default_path = kervan_core::config::config_path();
        assert_ne!(injected, default_path, "test needs distinct paths");

        let baseline = kervan_core::config::KervanConfig::default();
        baseline.save_to(&default_path).unwrap();
        baseline.save_to(&injected).unwrap();
        let live = std::sync::RwLock::new(baseline);

        let (ret, _) = mutate_config_at_path(
            &injected,
            dir.path(),
            &live,
            "tool_output_threshold_chars",
            serde_json::json!(123_456),
            false,
        )
        .expect("mutation succeeds at the injected path");

        assert_eq!(ret, serde_json::json!(123_456));
        assert_eq!(
            kervan_core::config::load_config_from(&injected).tool_output_threshold_chars,
            123_456,
        );
        assert_eq!(
            kervan_core::config::load_config_from(&default_path).tool_output_threshold_chars,
            kervan_core::config::KervanConfig::default().tool_output_threshold_chars,
            "env/default config must not be written",
        );
        assert_eq!(
            live.read()
                .unwrap_or_else(|e| e.into_inner())
                .tool_output_threshold_chars,
            123_456
        );
    }
}
