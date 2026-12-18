// Config and API client construction (split from startup.rs).
use super::*;

/// Load Kervan config following the 5-tier hierarchical precedence:
/// Defaults < Global Config < Project Config < Environment Variables < CLI Flags.
/// Resolves the primary model profile, and constructs (plus pre-warms) the unified API client.
pub(crate) fn load_config_and_api_client(opts: &CliOptions) -> (KervanConfig, Arc<UnifiedClient>) {
    let cli_overrides = config::ConfigCliOverrides {
        model: opts.cli_model.clone(),
        profile: opts.cli_profile.clone(),
    };
    let kervan_config = config::load_hierarchical_config(
        opts.config_path.as_deref(),
        std::path::Path::new(&opts.cwd_str),
        Some(&cli_overrides),
    );
    let effective_cfg = opts.config_path.clone().unwrap_or_else(config::config_path);
    kervan_core::log_lifecycle!(
        info,
        "[trust] gate enabled={} config={}",
        kervan_config.trust_gate.enabled,
        effective_cfg.display()
    );
    kervan_core::log_lifecycle!(
        info,
        "{}",
        kervan_core::platform::identity::startup_identity_summary()
    );
    // Process-wide accessors for truncation, instruction caps, and shell limits.
    config::init_tool_output_threshold(kervan_config.tool_output_threshold_chars);
    config::init_project_instruction_caps(
        kervan_config.project_instructions_max_total_bytes,
        kervan_config.project_instructions_max_file_bytes,
    );
    config::init_bash_max_timeout_ms(kervan_config.bash_max_timeout_ms);
    config::init_bash_env_allowlist(kervan_config.bash_env_allowlist.clone());
    // Warn once at boot if ambient build env vars are omitted by the Shell allowlist (#443).
    {
        let ambient: Vec<(std::ffi::OsString, std::ffi::OsString)> = std::env::vars_os().collect();
        let gaps = tools::builtins::bash_tool::env_allowlist_gaps(&ambient);
        if !gaps.addable.is_empty() {
            kervan_core::log_lifecycle!(warn, "Warning: these environment variables are set for the daemon but are NOT passed to Bash tool children: {}. Add them to \"bash_env_allowlist\" in config.json if builds need them.", gaps.addable.join(", "));
        }
        if !gaps.blocked.is_empty() {
            kervan_core::log_lifecycle!(warn, "Warning: these credential/loader variables are never passed to Bash tool children: {}. Point the tool at its own config instead (e.g. ~/.kube/config for kubectl).", gaps.blocked.join(", "));
        }
    }
    config::init_max_parallel_tools(kervan_config.max_parallel_tools);
    // Install the fleet event feed global so emit sites (wake, mailbox,
    // executor, remote dispatch) record activity. Before this install — and
    // in test runs, which never install — emits are no-ops.
    kervan_core::mesh::events_feed::init_global_default();

    // === P1-1: Model profiles support ===
    // Resolve the primary profile (auto-migrated from old format by normalize_profiles).
    // If model_profiles is populated, use the primary profile's api_type/key/base_url.
    // Otherwise, fall back to the old env-var-based logic for backward compatibility.
    //
    // resolve_api_key priority: profile.api_key → env var based on api_type
    // resolve_base_url priority: profile.base_url → env var based on api_type
    fn resolve_api_key(profile: &config::ModelProfile) -> String {
        // 1. Prefer profile.api_key (new format)
        if let Some(key) = &profile.api_key {
            if !key.is_empty() {
                return key.clone();
            }
        }
        // 2. Fall back to environment variable (backward compat)
        match profile.api_type.as_str() {
            "openai" => std::env::var("OPENAI_API_KEY").unwrap_or_default(),
            _ => std::env::var("ANTHROPIC_API_KEY").unwrap_or_default(),
        }
    }
    fn resolve_base_url(profile: &config::ModelProfile) -> Option<String> {
        if let Some(url) = &profile.base_url {
            if !url.is_empty() {
                return Some(url.clone());
            }
        }
        match profile.api_type.as_str() {
            "openai" => std::env::var("OPENAI_BASE_URL").ok(),
            _ => std::env::var("ANTHROPIC_BASE_URL").ok(),
        }
    }

    // Determine the effective primary profile for API client construction.
    // After normalize_profiles, primary_profile is always Some if model is set.
    let primary_profile_name = kervan_config
        .primary_profile
        .as_deref()
        .unwrap_or("primary");
    let primary_profile: config::ModelProfile = {
        kervan_config
            .model_profiles
            .get(primary_profile_name)
            .cloned()
            .unwrap_or_else(|| {
                // Fallback: construct from legacy fields
                config::ModelProfile {
                    model: kervan_config.model.clone(),
                    api_type: kervan_config.api_type.clone(),
                    api_key: None,
                    base_url: kervan_config.openai_base_url.clone(),
                    context_window: kervan_config.context_window,
                    auto_compact_threshold_ratio: kervan_config.auto_compact_threshold_ratio,
                    max_retries_per_model: kervan_config.max_retries_per_model,
                    unit_price: None,
                }
            })
    };

    // Get API key and config: use profile's api_type to pick env vars / credentials
    let api_client: Arc<UnifiedClient> = {
        let api_key = resolve_api_key(&primary_profile);
        // The resolved key may come from OPENAI_API_KEY / ANTHROPIC_API_KEY
        // rather than a config field, so `wire_secret_values()` alone cannot
        // see it (#1220). Add it to the exact-secret list before either
        // scrubber is built, without ever logging the value.
        let wire_secrets = kervan_config.wire_secret_values_with_api_key(&api_key);
        let base_url = resolve_base_url(&primary_profile);
        // An empty key previously passed silently and only surfaced as a
        // bare provider 401 at query time — fail loud here instead.
        if api_key.is_empty() {
            kervan_core::log_lifecycle!(
                warn,
                "{}",
                missing_api_key_warning(primary_profile_name, &primary_profile.api_type)
            );
        }
        match primary_profile.api_type.as_str() {
            "openai" => {
                kervan_core::log_lifecycle!(
                    info,
                    "Using OpenAI-compatible API (model: {}, base_url: {})",
                    primary_profile.model,
                    base_url.as_deref().unwrap_or("https://api.openai.com")
                );
                let config = ApiClientConfig {
                    api_key,
                    base_url,
                    max_retries: None,
                    api_path: None,
                };
                Arc::new(UnifiedClient::new_openai(config).with_scrubber(
                    kervan_core::mesh::wire_scrubber::WireScrubber::new(&wire_secrets),
                ))
            }
            _ => {
                let api_path = std::env::var("ANTHROPIC_API_PATH").ok();
                kervan_core::log_lifecycle!(
                    info,
                    "Using Anthropic API (model: {}, base_url: {})",
                    primary_profile.model,
                    base_url.as_deref().unwrap_or("https://api.anthropic.com")
                );
                let config = ApiClientConfig {
                    api_key,
                    base_url,
                    max_retries: None,
                    api_path,
                };
                Arc::new(UnifiedClient::new_anthropic(config).with_scrubber(
                    kervan_core::mesh::wire_scrubber::WireScrubber::new(&wire_secrets),
                ))
            }
        }
    };

    // Pre-warm the API connection pool in the background (TCP + TLS handshake
    // before the first real request, saving 100-300ms on first query).
    {
        let prewarm_client = Arc::clone(&api_client);
        tokio::spawn(async move {
            prewarm_client.prewarm().await;
        });
    }

    (kervan_config, api_client)
}
