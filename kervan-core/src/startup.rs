//! Daemon startup phases.
//!
//! Each free function here is the verbatim body of one coherent startup phase
//! formerly inlined in [`main`], in original order: CLI parsing, socket setup,
//! config/API-client construction, engine tool building, prompt/memory loading,
//! session-id resolution, shared-state assembly, background schedulers, and
//! the accept loop.

#![allow(clippy::too_many_arguments)]

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// How often the accept loop re-checks the shutdown flag while no client is
/// connecting.
const SHUTDOWN_CHECK_INTERVAL_MS: u64 = 500;

/// Ceiling on simultaneous IPC clients. Each client owns a QueryEngine plus
/// broadcast, cron and wake subscribers, so this is a resource bound, not a
/// style preference (#457 finding 4b).
const MAX_CONCURRENT_CLIENTS: usize = 64;

/// Max time graceful shutdown waits for in-flight client tasks before exiting.
const CLIENT_DRAIN_TIMEOUT_SECS: u64 = 10;

/// Accept-error backoff bounds (#573 finding 1): a persistent accept failure
/// must degrade to a slow retry, then terminate, never spin at 100% CPU.
const ACCEPT_INITIAL_BACKOFF_MS: u64 = 10;
const ACCEPT_MAX_BACKOFF_MS: u64 = 5_000;
const ACCEPT_MAX_CONSECUTIVE_ERRORS: u32 = 100;

/// The daemon's state-root singleton, held from the first daemon entry point
/// (`bind_and_announce`) until graceful shutdown (#812). `Mutex<Option<_>>`
/// lets shutdown take and drop the guard explicitly — statics are not dropped
/// at process exit, and `process::exit` paths skip destructors.
static DAEMON_SINGLETON: Mutex<Option<engine::session_dirs::SingletonGuard>> = Mutex::new(None);

/// Acquire `<state root>/daemon.lock` for this process. Thin bin-side wrapper
/// over the library implementation so startup and the retention pass share one
/// lock format and liveness rule.
pub fn acquire_daemon_singleton(root: &Path) -> io::Result<engine::session_dirs::SingletonGuard> {
    engine::session_dirs::acquire_daemon_singleton(root)
}

fn acquire_singleton_for_state_root() -> io::Result<()> {
    let mut held = DAEMON_SINGLETON
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if held.is_some() {
        return Ok(());
    }
    let root = crate::brand::home_opt().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "no state root (KERVAN_HOME / HOME): daemon singleton cannot be acquired",
        )
    })?;
    *held = Some(acquire_daemon_singleton(&root)?);
    Ok(())
}

/// Explicitly release the lock on a clean shutdown. A crash leaves the file
/// behind; the next start reclaims it only after its pid is confirmed dead.
fn release_daemon_singleton() {
    let guard = DAEMON_SINGLETON
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .take();
    drop(guard);
}

use api::{protocol::ApiClientConfig, unified::UnifiedClient};
use config::KervanConfig;
use engine::query_engine::{
    EngineEvent, EngineServices, QueryEngine, QueryEngineConfig, QueryStatus, ThinkingConfig,
    EMPTY_USAGE,
};
use engine::task_manager::TaskManager;
use ipc::server::IpcServer;
use kervan_core::ipc::protocol::JSONRPC_APP_ERROR;
use kervan_core::{api, config, engine, ipc, permissions, state, tools};
use permissions::gate::PermissionGate;
use state::manager::{CoreState, StateManager};
use tools::builtins::{
    BashTool, CronTool, FileEditTool, FileReadTool, FileWriteTool, ImageEditTool, ImageGenTool,
    MemorySearchTool, MemoryTool, NotebookEditTool, ProjectTool, TaskTool, TeamTool, TodoWriteTool,
    ToolSearchTool, WakeTool, WebFetchTool, WebSearchTool,
};

use crate::{resolve_daemon_socket, SharedState};

/// Give the sandbox the state root the daemon actually uses (`$KERVAN_HOME`
/// when set, else `<user home>/.kervan`) — never a hardcoded `/root` and never
/// a `/tmp/.kervan` seed (#669) — plus its working directory.
fn mount_state_root(cfg: &mut engine::sandbox::SandboxConfig, cwd: &str) {
    if let Some(kervan_dir) = crate::brand::home_opt().filter(|d| d.exists()) {
        cfg.rw_mounts.push(kervan_dir.display().to_string());
    }
    cfg.rw_mounts.push("/tmp".to_string());
    cfg.workdir = Some(cwd.to_string());
}

/// Parsed daemon launch options (CLI flags + resolved sandbox config).
#[derive(Clone, Debug)]
pub(super) struct CliOptions {
    pub(super) is_daemon: bool,
    pub(super) cwd_str: String,
    pub(super) cli_resume_session_id: Option<String>,
    pub(super) cli_thinking_config: ThinkingConfig,
    pub(super) sandbox_config: Option<Arc<engine::sandbox::SandboxConfig>>,
    pub(super) config_path: Option<PathBuf>,
    pub(super) cli_model: Option<String>,
    pub(super) cli_profile: Option<String>,
}

#[derive(Clone, Debug)]
pub(super) enum CliAction {
    Run(CliOptions),
    Version,
    Help,
}

pub(super) fn print_usage() {
    println!("Kervan Core Daemon and CLI\n");
    println!("USAGE:");
    println!("    kervan-core [OPTIONS] [SUBCOMMAND]\n");
    println!("OPTIONS:");
    println!("    --daemon                 Run as background daemon service");
    println!("    --cwd <path>             Set working directory");
    println!("    --resume <session_id>    Resume a previous session");
    println!("    --think [tokens]         Enable extended thinking budget (default: 10240)");
    println!("    --sandbox [mode]         Enable sandboxing (bwrap, docker, none, or auto)");
    println!("    --config <path>          Path to custom config.json");
    println!("    --model <name>           Override model name");
    println!("    --profile <name>         Override profile name");
    println!("    -V, --version            Print version information");
    println!("    -h, --help               Print help information\n");
    println!("SUBCOMMANDS:");
    println!("    mesh                     Distributed Fleet Mesh commands");
}

/// Parse CLI flags: --daemon, --cwd, --resume, --think, --sandbox, etc.
/// Unknown flags, unknown subcommands, or invalid flag values abort startup with an error.
pub(super) fn parse_cli_options(args: &[String]) -> Result<CliAction, Box<dyn std::error::Error>> {
    // CRITICAL: Ignore SIGPIPE so we don't die when CLI disconnects stdout/stderr
    #[cfg(unix)]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }

    let mut is_daemon = false;
    let mut cwd_opt: Option<String> = None;
    let mut cli_resume_session_id = None;
    let mut cli_thinking_config = ThinkingConfig::Disabled;
    let mut sandbox_mode: Option<Option<String>> = None;
    let mut config_path = None;
    let mut cli_model = None;
    let mut cli_profile = None;

    let mut i = 1;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--version" || arg == "-V" {
            return Ok(CliAction::Version);
        } else if arg == "--help" || arg == "-h" {
            return Ok(CliAction::Help);
        } else if arg == "--daemon" {
            is_daemon = true;
            i += 1;
        } else if arg == "--cwd" {
            i += 1;
            if i >= args.len() || args[i].starts_with("--") {
                return Err("Missing argument for --cwd".into());
            }
            cwd_opt = Some(args[i].clone());
            i += 1;
        } else if let Some(rest) = arg.strip_prefix("--cwd=") {
            if rest.is_empty() {
                return Err("Missing argument for --cwd".into());
            }
            cwd_opt = Some(rest.to_string());
            i += 1;
        } else if arg == "--resume" {
            i += 1;
            if i >= args.len() || args[i].starts_with("--") {
                return Err("Missing argument for --resume".into());
            }
            cli_resume_session_id = Some(args[i].clone());
            i += 1;
        } else if let Some(rest) = arg.strip_prefix("--resume=") {
            if rest.is_empty() {
                return Err("Missing argument for --resume".into());
            }
            cli_resume_session_id = Some(rest.to_string());
            i += 1;
        } else if arg == "--think" {
            i += 1;
            if i < args.len() && !args[i].starts_with("--") {
                let budget = args[i]
                    .parse::<u32>()
                    .map_err(|_| format!("Invalid token budget for --think: '{}'", args[i]))?;
                cli_thinking_config = ThinkingConfig::Enabled {
                    budget_tokens: budget,
                };
                i += 1;
            } else {
                cli_thinking_config = ThinkingConfig::Enabled {
                    budget_tokens: 10240,
                };
            }
        } else if let Some(rest) = arg.strip_prefix("--think=") {
            let budget = rest
                .parse::<u32>()
                .map_err(|_| format!("Invalid token budget for --think: '{}'", rest))?;
            cli_thinking_config = ThinkingConfig::Enabled {
                budget_tokens: budget,
            };
            i += 1;
        } else if arg == "--sandbox" {
            i += 1;
            if i < args.len() && !args[i].starts_with("--") {
                let mode = &args[i];
                if mode == "auto" {
                    sandbox_mode = Some(None);
                } else {
                    if !matches!(
                        mode.as_str(),
                        "bwrap" | "bubblewrap" | "docker" | "none" | "off"
                    ) {
                        return Err(format!(
                            "Unknown sandbox mode '{}'. Use bwrap, docker, none, or auto.",
                            mode
                        )
                        .into());
                    }
                    sandbox_mode = Some(Some(mode.clone()));
                }
                i += 1;
            } else {
                sandbox_mode = Some(None);
            }
        } else if let Some(rest) = arg.strip_prefix("--sandbox=") {
            if rest == "auto" {
                sandbox_mode = Some(None);
            } else {
                if !matches!(rest, "bwrap" | "bubblewrap" | "docker" | "none" | "off") {
                    return Err(format!(
                        "Unknown sandbox mode '{}'. Use bwrap, docker, none, or auto.",
                        rest
                    )
                    .into());
                }
                sandbox_mode = Some(Some(rest.to_string()));
            }
            i += 1;
        } else if arg == "--config" {
            i += 1;
            if i >= args.len() || args[i].starts_with("--") {
                return Err("Missing argument for --config".into());
            }
            config_path = Some(PathBuf::from(&args[i]));
            i += 1;
        } else if let Some(rest) = arg.strip_prefix("--config=") {
            if rest.is_empty() {
                return Err("Missing argument for --config".into());
            }
            config_path = Some(PathBuf::from(rest));
            i += 1;
        } else if arg == "--model" {
            i += 1;
            if i >= args.len() || args[i].starts_with("--") {
                return Err("Missing argument for --model".into());
            }
            cli_model = Some(args[i].clone());
            i += 1;
        } else if let Some(rest) = arg.strip_prefix("--model=") {
            if rest.is_empty() {
                return Err("Missing argument for --model".into());
            }
            cli_model = Some(rest.to_string());
            i += 1;
        } else if arg == "--profile" {
            i += 1;
            if i >= args.len() || args[i].starts_with("--") {
                return Err("Missing argument for --profile".into());
            }
            cli_profile = Some(args[i].clone());
            i += 1;
        } else if let Some(rest) = arg.strip_prefix("--profile=") {
            if rest.is_empty() {
                return Err("Missing argument for --profile".into());
            }
            cli_profile = Some(rest.to_string());
            i += 1;
        } else {
            #[cfg(target_os = "windows")]
            if matches!(
                arg.as_str(),
                "--install-service" | "--uninstall-service" | "--run-as-service"
            ) {
                i += 1;
                continue;
            }
            return Err(format!("error: unrecognized argument '{}'", arg).into());
        }
    }

    let cwd_str = cwd_opt.unwrap_or_else(|| {
        std::env::current_dir()
            .map(|d| d.to_string_lossy().to_string())
            .unwrap_or_else(|_| ".".to_string())
    });

    let sandbox_config = match sandbox_mode {
        Some(Some(mode)) => {
            use engine::sandbox::{SandboxBackend, SandboxConfig};
            let backend = match mode.as_str() {
                "bwrap" | "bubblewrap" => {
                    kervan_core::log_lifecycle!(
                        info,
                        "[sandbox] Using Bubblewrap (bwrap) isolation"
                    );
                    SandboxBackend::Bubblewrap
                }
                "docker" => {
                    kervan_core::log_lifecycle!(info, "[sandbox] Using Docker container isolation");
                    SandboxBackend::Docker {
                        image: std::env::var("KERVAN_SANDBOX_IMAGE")
                            .unwrap_or_else(|_| "kervan-sandbox:latest".into()),
                    }
                }
                "none" | "off" => {
                    kervan_core::log_lifecycle!(
                        info,
                        "[sandbox] Sandbox disabled (direct execution)"
                    );
                    SandboxBackend::None
                }
                _ => unreachable!("sandbox mode validated before parsing"),
            };
            let mut cfg = SandboxConfig {
                backend,
                ..SandboxConfig::default()
            };
            cfg.rw_mounts.push(cwd_str.clone());
            mount_state_root(&mut cfg, &cwd_str);
            Some(Arc::new(cfg))
        }
        Some(None) => {
            kervan_core::log_lifecycle!(info, "[sandbox] No mode specified, auto-detecting...");
            let mut cfg = engine::sandbox::SandboxConfig::auto_detect();
            cfg.rw_mounts.push(cwd_str.clone());
            mount_state_root(&mut cfg, &cwd_str);
            kervan_core::log_lifecycle!(info, "[sandbox] Auto-detected: {}", cfg.description());
            Some(Arc::new(cfg))
        }
        None => None,
    };

    if let Some(ref cfg) = sandbox_config {
        if let Some(err) = cfg.validate() {
            return Err(format!("Sandbox configuration invalid: {}", err).into());
        } else {
            kervan_core::log_lifecycle!(info, "[sandbox] ✓ Sandbox ready: {}", cfg.description());
        }
    }

    Ok(CliAction::Run(CliOptions {
        is_daemon,
        cwd_str,
        cli_resume_session_id,
        cli_thinking_config,
        sandbox_config,
        config_path,
        cli_model,
        cli_profile,
    }))
}

/// Bind the daemon socket (fixed path first, cwd-hash fallback), announce the
/// socket path on stdout, and in daemon mode redirect stdout/stderr to a log.
pub(super) async fn bind_and_announce(
    cwd_str: &str,
    is_daemon: bool,
) -> Result<(PathBuf, IpcServer), Box<dyn std::error::Error>> {
    // One server per state root (#812). Before the socket bind: a second server
    // would otherwise remove the first one's "stale" socket and take over.
    // Foreground servers run the same retention pass as `--daemon`, so both
    // must own the lock; with no state root there is nothing to serialize.
    match acquire_singleton_for_state_root() {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }

    // Create socket: prefer fixed machine-level path (P3-1c), fall back to cwd-hash
    let socket_path = resolve_daemon_socket(cwd_str);

    // IpcServer::bind probes and removes stale sockets, avoiding a
    // check-then-delete race during daemon startup.
    let server = IpcServer::bind(&socket_path).await?;

    // Fail closed before announcing: if peer credentials cannot be read here,
    // every client would be refused and the daemon would sit up and useless.
    // Deliberately before the daemon-mode stderr redirect, so the reason lands
    // on the launching terminal instead of only in the socket log.
    server.verify_peer_identity().await?;

    // Output socket path for clients to find
    println!("SOCKET:{}", socket_path.display());
    use std::io::Write;
    std::io::stdout().flush()?;

    // In daemon mode, bind stderr to journald (when systemd-managed) or a
    // rotated state-root log file, and close stdout (#813).
    if is_daemon {
        engine::log_sink::setup_daemon_stdio();

        kervan_core::log_lifecycle!(
            info,
            cwd = %cwd_str,
            "kervan-core daemon started (pid={}, cwd={})",
            std::process::id(),
            cwd_str
        );
    }

    Ok((socket_path, server))
}

/// Actionable startup hint when neither the primary profile nor the
/// api_type's environment variable yields an API key. Pure helper so tests
/// can pin the guidance: `kervan init` is always named first.
fn missing_api_key_warning(profile_name: &str, api_type: &str) -> String {
    let env_var = if api_type == "openai" {
        "OPENAI_API_KEY"
    } else {
        "ANTHROPIC_API_KEY"
    };
    format!(
        "WARNING: no API key resolved for primary profile '{profile_name}' \
         (api_type: {api_type}); queries will fail with provider auth errors.\n  \
         Fix: run `kervan init` (interactive provider setup), or set \
         model_profiles.{profile_name}.api_key in ~/.kervan/config.json, \
         or export {env_var}."
    )
}

/// Load Kervan config following the 5-tier hierarchical precedence:
/// Defaults < Global Config < Project Config < Environment Variables < CLI Flags.
/// Resolves the primary model profile, and constructs (plus pre-warms) the unified API client.
pub(super) fn load_config_and_api_client(opts: &CliOptions) -> (KervanConfig, Arc<UnifiedClient>) {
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
                Arc::new(UnifiedClient::new_openai(config))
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
                Arc::new(UnifiedClient::new_anthropic(config))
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

/// #332: the activatable skill names for this workspace under the CURRENT
/// trust snapshot — the single discovery pass the registry build is allowed
/// to make. Deliberately the same entry point (`discover_skills_gated`) the
/// `__list__` catalog, the Skill tool's resolution path and the prompt
/// builders use, so the schema `enum`, the catalog and activation can never
/// disagree about which names exist.
async fn skill_names_for_registry(
    cwd_str: &str,
    trust_gate: &engine::trust::TrustGateConfig,
) -> Vec<String> {
    kervan_core::discovery::skills::discover_skills_gated(
        std::path::Path::new(cwd_str),
        Some(trust_gate),
    )
    .await
    .into_iter()
    .map(|skill| skill.name)
    .collect()
}

/// #332 registration decision, kept as a pure helper so the zero-skills
/// omission is testable without standing up the whole registry: no
/// discoverable skills ⇒ `None` (the Skill tool is never registered — saves
/// its schema from every request and removes a dead tool from the model's
/// list); otherwise `Some(tool)` carrying the discovered names as the
/// schema `enum`, gated on the shared trust snapshot in `cell`.
///
/// #329: the gate arrives as the daemon's shared `cell` (already seeded with
/// the current `trust_gate`) rather than as a copied config value, so
/// `reseed_skill_catalog` reaches this tool without rebuilding the registry.
/// The cell is a required argument on purpose: a caller cannot silently
/// register an ungated Skill tool by forgetting to seed one.
///
/// #334: `script_dirs` is likewise the daemon's ONE activated-skill-directory
/// cell. The Skill tool inserts a directory on successful activation and the
/// permission bridges read the very same `Arc`, so a mid-session activation
/// makes that directory eligible for the read-only bundled-script allowance
/// without a restart. Required argument for the same reason as `cell`.
fn skill_tool_for_registry(
    cwd_str: &str,
    names: &[String],
    cell: &tools::builtins::SkillTrustCell,
    script_dirs: &tools::builtins::SkillScriptDirs,
) -> Option<tools::builtins::SkillTool> {
    if names.is_empty() {
        return None;
    }
    Some(
        tools::builtins::SkillTool::new(PathBuf::from(cwd_str))
            // #321: project-scope skill discovery + activation is gated on
            // the workspace trust registry (shadow = load + audit,
            // enabled = fail-closed).
            .with_trust_gate_cell(Arc::clone(cell))
            // #332: enum-constrain the `skill` parameter to exactly these.
            .with_known_names(names.to_vec())
            // #334: record activations into the daemon's shared dir cell.
            .with_script_dirs_cell(Arc::clone(script_dirs)),
    )
}

/// Build the daemon's live tool registry: builtin head, MCP buckets
/// published by the connection manager, and the pinned tail (AgentTool with
/// the registry view, ToolSearchTool last). Consumers snapshot per unit of
/// work, so later MCP catalog refreshes are observed without a restart.
///
/// Returns the registry, the task manager and the daemon's `SkillTrustCell`
/// (#329): the caller stores the cell on `SharedState` so `config reload` /
/// `trust add` / `trust revoke` can re-seed the Skill tool's gate snapshot
/// and the catalog prompt without a restart.
#[allow(clippy::too_many_arguments)]
pub(super) async fn build_engine_registry(
    cwd_str: &str,
    sandbox_config: &Option<Arc<engine::sandbox::SandboxConfig>>,
    api_client: &Arc<UnifiedClient>,
    evolution_engine: &Arc<engine::evolution::EvolutionEngine>,
    kit: &engine::kit::HeadlessEngineKit,
    memory_store: &Arc<engine::memory::MemoryStore>,
    memory_stores: &Arc<engine::memory::MemoryStoreRegistry>,
    mcp_manager: &Arc<kervan_core::mcp::ConnectionManager>,
    kervan_config: &crate::config::KervanConfig,
    granted_search_dirs: &permissions::GrantedSearchDirs,
    granted_write_dirs: &permissions::GrantedWriteDirs,
    // #334: the daemon's ONE activated-skill-directory cell, shared with the
    // permission bridges so a successful activation widens the read-only
    // allowance live.
    skill_script_dirs: &tools::builtins::SkillScriptDirs,
) -> (
    tools::registry::ToolRegistryHandle,
    Arc<TaskManager>,
    tools::builtins::SkillTrustCell,
) {
    // The granted-dir allow-lists are created by the caller (main) BEFORE
    // this build: TeamTool clones the headless kit at construction, so the
    // kit's headless permission bridge must already carry the same Arcs the
    // tools below receive. Seeding happens after the permission context
    // loads (assemble_shared_state).

    // Build the core tool list (everything except AgentTool itself, which is added after)
    // BashTool is optionally sandboxed based on --sandbox CLI flag
    let bash_tool: BashTool = match &sandbox_config {
        Some(cfg) => BashTool::with_sandbox(Arc::clone(cfg)),
        None => BashTool::new(),
    };
    // #332: ONE gated discovery pass decides two things — whether the Skill
    // tool exists at all and, when it does, the exact `enum` of names its
    // `skill` parameter accepts (the same names the `__list__` catalog and
    // the system-prompt skill list show, because the gate snapshot below is
    // the one `load_prompts_and_memory` injects). Fail-closed is inherited:
    // gate-hidden project skills never appear in `discover_skills_gated`
    // output, so they cannot appear in the enum either.
    // #329: ONE shared cell for the live gate snapshot. The registry's Skill
    // tool takes a clone (so the tool observes re-seeds) and the daemon
    // retains a clone on `SharedState` (so the reload/trust handlers can
    // write it). Never two cells: a second one would drift.
    let skill_trust_cell = tools::builtins::trust_cell(Some(kervan_config.trust_gate.clone()));
    let skill_names = skill_names_for_registry(cwd_str, &kervan_config.trust_gate).await;
    let skill_tool =
        skill_tool_for_registry(cwd_str, &skill_names, &skill_trust_cell, skill_script_dirs);
    let mut core_tools: Vec<Arc<dyn tools::Tool>> = vec![
        Arc::new(bash_tool),
        Arc::new(FileReadTool::new(vec![]).with_granted_dirs(Arc::clone(granted_search_dirs))),
        Arc::new(FileWriteTool::new(vec![]).with_granted_dirs(Arc::clone(granted_write_dirs))),
        Arc::new(FileEditTool::new(vec![]).with_granted_dirs(Arc::clone(granted_write_dirs))),
        Arc::new(tools::builtins::GlobTool::with_granted_dirs(Arc::clone(
            granted_search_dirs,
        ))),
        Arc::new(tools::builtins::GrepTool::with_granted_dirs(Arc::clone(
            granted_search_dirs,
        ))),
        Arc::new(WebFetchTool::new()),
        Arc::new(WebSearchTool::with_config(Some(&kervan_config.search))),
        Arc::new(ImageGenTool::with_config(Some(kervan_config.image.clone()))),
        Arc::new(ImageEditTool::with_config(Some(
            kervan_config.image.clone(),
        ))),
        Arc::new(NotebookEditTool::new().with_granted_dirs(Arc::clone(granted_write_dirs))),
        Arc::new(TodoWriteTool::new()),
        // Memory tools share the daemon's long-lived store instance so saves
        // and recalls are immediately visible to the prompt fragment, the
        // search tool and the IPC control plane. The registry makes each call
        // resolve the calling session's own store (#571) — without it a save
        // from one workspace would land in the global store the engine never
        // reads.
        Arc::new(
            MemoryTool::new(Arc::clone(memory_store))
                .with_store_registry(Arc::clone(memory_stores)),
        ),
        Arc::new(
            MemorySearchTool::new(Arc::clone(memory_store))
                .with_store_registry(Arc::clone(memory_stores)),
        ),
        // 24B: agent-facing mesh mailbox (send/inbox/reply) — late-bound via
        // MeshHandleSet so handle binding order never matters.
        Arc::new(tools::builtins::MailboxTool::new(kit.mesh.clone())),
    ];
    // #332: the Skill tool slot stays exactly where it was in the head list,
    // but it is only filled when discovery found something to activate — a
    // tool whose enum would be empty is dead weight in every request.
    if let Some(skill_tool) = skill_tool {
        core_tools.push(Arc::new(skill_tool));
    }
    core_tools.push(Arc::new(tools::builtins::EvolveTool::new(Arc::clone(
        evolution_engine,
    ))));
    if let Some(ref catalog) = kit.catalog {
        core_tools.push(Arc::new(tools::builtins::CatalogTool::new(Arc::clone(
            catalog,
        ))));
    }
    let project_reg = kit
        .project_registry
        .clone()
        .unwrap_or_else(|| Arc::new(engine::projects::ProjectRegistry::new()));
    core_tools.push(Arc::new(ProjectTool::new(project_reg.clone())));
    // The federated search scatter comes from the kit so UnifiedSearchTool,
    // the /find IPC path and the mesh router's Stream 0x08 leg all share one
    // scatter instance. None = mesh disabled and mesh searches fail loud.
    let mut unified_search = tools::builtins::UnifiedSearchTool::new(
        Arc::clone(memory_store),
        kit.catalog.clone(),
        Some(project_reg.clone()),
    )
    .with_store_registry(Arc::clone(memory_stores));
    if let Some(ref scatter) = kit.mesh_search_scatter {
        unified_search = unified_search.with_mesh_scatter(Arc::clone(scatter));
    }
    core_tools.push(Arc::new(unified_search));

    let cron_mgr = kit
        .cron
        .clone()
        .unwrap_or_else(|| Arc::new(engine::cron::CronManager::new()));
    core_tools.push(Arc::new(CronTool::new(cron_mgr)));
    let wake_mgr = kit
        .wake
        .clone()
        .unwrap_or_else(|| Arc::new(engine::wake::WakeManager::new()));
    core_tools.push(Arc::new(WakeTool::new(wake_mgr)));
    let registry = tools::registry::ToolRegistry::new(core_tools);

    // MCP buckets publish into the registry before the tail exists; the
    // tail tools hold the handle and see every later refresh.
    mcp_manager.attach_registry(registry.clone());
    let published = mcp_manager.boot_and_register().await;
    if published > 0 {
        kervan_core::log_lifecycle!(info, "MCP tools registered: {published}");
    }

    let task_manager = Arc::new(
        TaskManager::with_registry(Arc::clone(api_client), registry.clone(), kit.clone())
            .with_wake(kit.wake.clone()),
    );

    // 24C: the telemetry emit knob (teams.telemetry_emit) flows into each
    // TeamExecutor at its construction site — TeamTool's with_teams_config,
    // the IPC team path reading shared.kervan_config, and the fixture executor
    // below — never as a process global (that would make lib tests
    // order-dependent).

    registry.install_tail(vec![
        Arc::new(
            TeamTool::new_with_registry(Arc::clone(api_client), registry.clone(), kit.clone())
                .with_teams_config(kervan_config.teams.clone()),
        ),
        Arc::new(TaskTool::new(Arc::clone(&task_manager))),
        Arc::new(ToolSearchTool::with_registry(registry.clone())),
    ]);
    kervan_core::log_lifecycle!(info, "Total tools registered: {}", registry.len());

    (registry, task_manager, skill_trust_cell)
}

/// The first-party companion skills the team rubric may point a model at
/// (#372): `(skill name, what to load it for)`.
///
/// Names live here, NOT baked into the rubric text: a skill that did not
/// resolve for the session must not be advertised (see
/// [`domain_skills_bullet`]). The list is fixed because the wording is
/// hand-written per skill; a resolved skill outside this list is simply not
/// name-dropped (it is still advertised by the `# Loaded Skills` catalog).
pub(super) const DOMAIN_SKILL_HINTS: &[(&str, &str)] = &[
    ("team-orchestration", "for multi-stage DAGs"),
    ("team-worktrees", "for git worktree isolation"),
    (
        "catalog-lineage",
        "for deliverable freshness and W3C PROV staleness diagnosis",
    ),
    ("fleet-mesh", "for distributed multi-host fleet operations"),
    ("fix-loop", "for the shared loop budget + identity contract"),
    ("issue-fix-loop", "for running an issue queue end to end"),
    ("review-fix-loop", "for review rounds on an existing PR"),
];

/// The `Domain Skills & Modular Guidelines` bullet, restricted to the
/// companion skills that actually resolved for this session (#372).
///
/// `resolved_skills` are the session's discovered skill names — the very list
/// the `# Loaded Skills` catalog is built from (gated discovery, so a
/// trust-hidden project skill is excluded here too). An empty intersection
/// yields `None`: the rubric then emits NO bullet at all rather than dangling
/// `Skill(skill: "...")` references at skills the model cannot load (the
/// symptom this issue fixed for Windows installs that shipped no bundled
/// skills).
pub(super) fn domain_skills_bullet(resolved_skills: &[String]) -> Option<String> {
    let hits: Vec<(&str, &str)> = DOMAIN_SKILL_HINTS
        .iter()
        .copied()
        .filter(|hint| {
            resolved_skills
                .iter()
                .any(|resolved| resolved.as_str() == hint.0)
        })
        .collect();
    let (last, rest) = hits.split_last()?;

    let mut bullet = String::from(
        "- **Domain Skills & Modular Guidelines:** For detailed execution workflows, load the focused companion ",
    );
    bullet.push_str(if hits.len() == 1 {
        "skill: "
    } else {
        "skills: "
    });
    for hint in rest {
        let (name, why) = *hint;
        bullet.push_str(&format!("`Skill(skill: \"{name}\")` {why}, "));
    }
    if !rest.is_empty() {
        bullet.push_str("or ");
    }
    bullet.push_str(&format!("`Skill(skill: \"{}\")` {}.", last.0, last.1));
    Some(bullet)
}

/// Team orchestration and sub-agent delegation decision rubric for the system prompt.
///
/// Remote-dispatch truth to keep this text pinned to: #77 landed the stream
/// 0x05 transport (production `MeshToolDispatcher` outbound, `MeshWorker`
/// sandbox inbound), so remote execution is live whenever the mesh is enabled;
/// affinity/capability misses fail loudly and `fallback_local: true` is the
/// only opt-in for local execution. See `engine/team/remote_dispatch.rs`.
///
/// `resolved_skills` is the session's resolved skill names (#372): the closing
/// domain-skills bullet is rendered from [`DOMAIN_SKILL_HINTS`] filtered by
/// that list, and omitted entirely when none of them resolved.
pub(super) fn build_team_guidance_prompt(resolved_skills: &[String]) -> String {
    let mut prompt =
    "# Autonomous Teams & Sub-Agent Orchestration\n\n\
     You have access to `TeamTool` (also accessible via aliases `Team`, `AgentTool`, `Agent`), `CatalogTool` (`catalog_search`, `catalog_get`, `catalog`), and `UnifiedSearchTool` (`unified_search`, `omni_search`). \
     Use this decision rubric to choose between execution strategies:\n\n\
     1. **Direct Tool Calls (Single Context):**\n\
        - Targeted file reads, edits, greps, tests, and individual shell commands.\n\
        - Direct user Q&A and iterative dialogue within the current turn.\n\n\
     2. **Single Sub-Agent (`TeamTool` or `AgentTool` with `task` / `prompt`):**\n\
        - Offloading isolated scratchpad investigations, exploratory scans, deep web research, or noisy tasks that would pollute context window.\n\n\
     3. **Multi-Agent Teams (`TeamTool` with `mode: parallel | sequence | dag`):**\n\
        - **Parallel Mode (`mode: \"parallel\"`):** Concurrent independent investigations (e.g. scanning multiple unrelated submodules or auditing separate concerns simultaneously).\n\
        - **Sequential Mode (`mode: \"sequence\"`):** Chained multi-stage pipelines where each agent builds directly on the previous agent's output.\n\
        - **DAG Mode (`mode: \"dag\"`):** Topological dependency waves with explicit `dependencies`. Ideal for: Analysis waves (Sec + Perf + QA in parallel) followed by a Synthesis / Planning wave.\n\
        - **Pre-configured Templates:** You can set `template: \"software_audit\"` or `template: \"refactor_analysis\"` for instant standard workflows.\n\n\
     ### Best Practices for Teams & Deliverables:\n\
     - **Least Privilege:** Specify `allowed_tools` when appropriate (e.g. read-only tools for auditors, edit/bash tools for implementers).\n\
     - **Deliverables & Central Catalog:** Sub-agents can declare `output_file` (e.g. `docs/history/AUDIT_REPORT.html`). Clean deliverables are automatically persisted, indexed in the catalog, and maintained as `.latest` pointers.\n\
     - **CAS Deliverables Manifest:** Declare `deliverables: [\"rel/path\"]` on team agents — the `kervan-team` team spec, the `teamSpawnAndRun` team object, or inline `TeamTool` agents entries — to get CAS-verified publication + catalog registration: each listed file is published into the executing node's content-addressed store, sha-verified, and returned as a `{path, urn, sha256}` manifest. Registration is sha-anchored and fleet-discoverable via find-by-sha (the artifact URN embeds the sha256).\n\
     - **Harvest Ownership:** NEVER self-author your assigned `output_file` path — the harvester writes it from your final message; self-authoring the path makes the harvest skip the write with an `ArtifactConflict` warning, so declare deliverables through the manifest instead of pre-writing the destination.\n\
     - **Sha-Anchored Catalog Queries:** `CatalogStore` find-by-sha: artifacts are queryable by content_sha256, and tool callers resolve them the same way via `CatalogTool(action: \"search\", content_sha256: \"<sha256-hex>\")`; sha-pinned entries never go stale-by-content — their staleness basis is the immutable bytes themselves (tamper detection, TTL, and upstream dirtiness still apply).\n\
     - **Freshness Gate & Token Conservation:** Before re-running costly multi-agent workflows, use `CatalogTool(action: \"status\", path: \"...\")` or pass `if_stale: true` to `TeamTool` to skip execution if deliverables are already fresh on disk.\n\
     - **Root-Cause Staleness & Lineage:** If an artifact is stale, use `CatalogTool(action: \"why\", path: \"...\")` to diagnose the exact root-cause git diff or upstream invalidation. Use `CatalogTool(action: \"history\", path: \"...\")` to inspect historical sequence timelines or pass `at: \"<seq>\"` for deterministic time-travel.\n\
     - **Unified Cognitive & Deliverable Discovery:** Use `UnifiedSearchTool(query: \"...\", scope: \"all\"|\"memory\"|\"deliverable\"|\"decision\"|\"incident\", mesh_scope: \"local\"|\"mesh\"|\"all\")` to search across cognitive memory (facts, preferences, decisions, incidents) and catalog deliverables with Reciprocal Rank Fusion (RRF) across local storage and paired mesh nodes.\n\
     - **Inter-Agent Blackboard:** Agents automatically pass intermediate structured data via `SharedState`. Upstream agents should write structured summaries, and downstream agents receive them in context.\n\
     - **Anti-Forkbomb Guarantee:** Sub-agents execute in sandboxed isolation and cannot recursively spawn nested teams.\n\
     - **Multi-Workspace & Project Discovery:** Use `ProjectTool(operation: \"list\" | \"get\")` to discover registered repositories and resolve workspace directories before dispatching work to other projects via `TeamTool(project: \"<id_or_name>\", ...)`.\n\
     - **Scheduled & Periodic Tasks:** When the user asks for scheduled recurring checks, periodic audits, or future reminders, use `CronTool(operation: \"add\", name: \"...\", schedule: \"...\", prompt: \"...\")`. Use `CronTool(operation: \"list\")` to inspect scheduled jobs.\n\
     - **Event-Driven Wake-ups:** When the user wants something to happen automatically when an event fires (a team or background task finishing, a catalog artifact appearing, a cron job ending, an inbound webhook), use `WakeTool(operation: \"add\", name: \"...\", event_pattern: \"team.completed|task.completed|artifact.created|cron.job_finished|*\", prompt: \"...\")` instead of scheduling a polling cron job. Pass `TaskTool(operation: \"start\", ..., on_completion: \"<subscription name or follow-up prompt>\")` to react to a task's result the moment it lands. Inspect recent wakes with `WakeTool(operation: \"history\")`.\n\
     - **Background & Asynchronous Tasks:** When the user asks to run long-running builds, tests, or benchmarks in the background while continuing conversation, use `TaskTool(operation: \"start\", description: \"...\", prompt: \"...\")`. Inspect progress or fetch finished results with `TaskTool(operation: \"status\", task_id: \"...\")` or `TaskTool(operation: \"list\")`, and cancel tasks with `TaskTool(operation: \"stop\", task_id: \"...\")`.\n\
     - **Self-Improvement & Rules:** Use `Evolve(operation: \"create_skill\"|\"improve_skill\")` to distill reusable workflows into skills, and `TodoWriteTool` for complex multi-phase task tracking. When you discover a project convention that should outlive the session, record it with `FileEditTool` in the project instruction files: `AGENTS.md` for shared repository architecture, tool contracts, and invariants (tracked in git); `.kervan/KERVAN.md` for team-wide project instructions (tracked in git); and `KERVAN.md` for machine-local operator notes (gitignored). Guidance that should apply across EVERY project belongs in the user-level `~/.kervan/AGENTS.md` (plain Markdown; loaded before the project files, which override it on conflict). The instruction loader combines the user-level file and the three project files with path and size labels without shadowing, capping each file at 32 KB. Keep notes concise and prefer editing an existing note over appending a duplicate.\n\
     - **Dynamic Tool Discovery:** Use `ToolSearchTool(query: \"...\")` to discover available built-in or MCP tools on demand.\n\
     - **Distributed Fleet & Remote Node Affinity:** In multi-host meshes, sub-agents can declare `node_affinity` (e.g. `node_affinity: \"gpu-server-01\"`), `required_capabilities` (e.g. `required_capabilities: [\"cuda\", \"docker\"]`), and — in the team DAG spec or the inline `TeamTool` agents list — `deliverables` (relative paths published into the executing node's CAS store and returned as a verified manifest) to route specialized tasks to connected mesh peers. A routed sub-agent executes in an ephemeral sandbox worktree on the peer host, and its results come back Ed25519-attestation verified and tagged `locality: \"remote\"`. Routing fails loudly when no connected peer matches (or the mesh transport is unavailable); set `fallback_local: true` to explicitly allow local execution when the peer cannot be resolved."
        .to_string();
    // #372: only name companion skills that actually resolved this session.
    if let Some(bullet) = domain_skills_bullet(resolved_skills) {
        prompt.push('\n');
        prompt.push_str(&bullet);
    }
    prompt
}

/// Load the skill prompt; combine it into the append_system_prompt
/// fragment. Long-term memory is deliberately NOT part of this frozen
/// string — the engine rebuilds the memory fragment per query
/// (QueryEngineConfig.memory_store) so mid-session MemoryTool writes reach
/// the model without a restart. Returns (combined prompt, lean sub-agent
/// prompt, memory store).
pub(super) async fn load_prompts_and_memory(
    cwd_str: &str,
    teams_enabled: bool,
    trust_gate: &engine::trust::TrustGateConfig,
) -> (
    Option<String>,
    Option<String>,
    Arc<engine::memory::MemoryStore>,
) {
    // Load long-term memory (injected live per query — see QueryEngineConfig)
    let memory_store = Arc::new(engine::memory::MemoryStore::load());

    // Skill + team guidance (memory rides in live per query). The
    // gate-dependent half lives in `build_skill_prompts` so the reload/trust
    // reseed path can recompute exactly the same fragments (#329).
    let (combined_append_prompt, lean_append_prompt) =
        build_skill_prompts(cwd_str, teams_enabled, trust_gate).await;

    (combined_append_prompt, lean_append_prompt, memory_store)
}

/// #329: the trust-gate-dependent half of the append system prompt, extracted
/// from [`load_prompts_and_memory`] so a `config reload` or a live
/// `trust add`/`revoke` can recompute the skill catalog WITHOUT rebuilding the
/// memory store.
///
/// Returns `(full append prompt, lean sub-agent prompt)`. The lean variant is
/// the names-only skill list for team sub-agents (#141): sub-agents
/// are leaf executors, so the team-orchestration guidance is dead weight for
/// them (executor.rs selects it via `kit.lean_subagent_context`).
pub(super) async fn build_skill_prompts(
    cwd_str: &str,
    teams_enabled: bool,
    trust_gate: &engine::trust::TrustGateConfig,
) -> (Option<String>, Option<String>) {
    // #321: skill content is gated on the workspace trust snapshot —
    // untrusted project-scope skills are hidden in fail-closed mode, loaded
    // + audited (once, process-globally) in shadow mode.
    let skill_prompt = kervan_core::discovery::skills::load_skills_for_prompt_gated(
        std::path::Path::new(cwd_str),
        Some(trust_gate),
    )
    .await;
    if let Some(ref sp) = skill_prompt {
        kervan_core::log_lifecycle!(
            info,
            "Loaded skills into system prompt ({} chars)",
            sp.len()
        );
    }

    // Lean names-only variant for team sub-agents (#141).
    let lean_skill_prompt = kervan_core::discovery::skills::load_skills_for_prompt_lean_gated(
        std::path::Path::new(cwd_str),
        Some(trust_gate),
    )
    .await;

    // #372: the team rubric may only name companion skills that resolved for
    // THIS session. The names come from the same gated discovery the catalog
    // prompt is built from, so a trust-hidden or absent skill is never
    // advertised. Only the team fragment names skills, so when teams are
    // disabled the scan is skipped entirely.
    let resolved_skill_names: Vec<String> = if teams_enabled {
        kervan_core::discovery::skills::discover_skills_gated(
            std::path::Path::new(cwd_str),
            Some(trust_gate),
        )
        .await
        .into_iter()
        .map(|skill| skill.name)
        .collect()
    } else {
        Vec::new()
    };

    let lean_append_prompt = {
        let mut parts = Vec::new();
        if let Some(sp) = lean_skill_prompt {
            parts.push(sp);
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join("\n\n"))
        }
    };

    let combined_append_prompt = {
        let mut parts = Vec::new();
        if let Some(sp) = skill_prompt {
            parts.push(sp);
        }
        if teams_enabled {
            parts.push(build_team_guidance_prompt(&resolved_skill_names));
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join("\n\n"))
        }
    };

    (combined_append_prompt, lean_append_prompt)
}

/// #329: re-seed the live skill trust snapshot + catalog prompt after a
/// `config reload` or a `trust add` / `trust revoke`.
///
/// Two things are re-seeded, and only these two:
///
/// 1. `shared.skill_trust_cell` — the shared cell the `SkillTool` (in the
///    live registry) reads on every `__list__` / activation call, so the
///    **very next** skill call sees the fresh gate. No restart, no registry
///    rebuild.
/// 2. `shared.skill_prompt` — the append-system-prompt catalog, recomputed
///    through the same gated loaders startup used, so the next engine built
///    from `SharedState` advertises exactly the skills the gate now allows
///    (and stops advertising the ones it now hides).
///
/// Deliberately NOT reset: the process-global audit-once sets in
/// `discovery::skills` (`SHADOW_AUDITED` / `BLOCKED_AUDITED`). Re-seeding is
/// an observation-path refresh, not a new trust decision, so re-emitting
/// `workspace.untrusted` / `trust.blocked` on every reload would be audit
/// spam on the fleet feed.
///
/// Known limitation (#332): the Skill tool's `skill`-parameter `enum` and the
/// sub-agent kit's append prompt are startup snapshots — they are baked into
/// the already-built registry / kit. Resolution re-runs gated discovery on
/// every call, so a stale enum can only be NARROWER than reality (never
/// wider): it can momentarily hide a newly trusted skill from the schema, but
/// it can never make a gate-hidden skill loadable.
pub(super) async fn reseed_skill_catalog(
    shared: &SharedState,
    trust_gate: &engine::trust::TrustGateConfig,
) {
    // (1) Live gate snapshot for the already-registered SkillTool. Scope the
    // guard so no lock is held across the awaits below.
    {
        let mut guard = shared
            .skill_trust_cell
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some(trust_gate.clone());
    }

    // (2) Catalog prompt. Read the inputs first, then await the loaders.
    let teams_enabled = shared
        .kervan_config
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .teams
        .enabled;
    let (combined, _lean) =
        build_skill_prompts(&shared.workspace_cwd, teams_enabled, trust_gate).await;
    {
        let mut guard = shared
            .skill_prompt
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = combined;
    }
    kervan_core::log_lifecycle!(info,
        "[skills] re-seeded the trust-gate skill snapshot + catalog prompt for {} (gate enabled: {})",
        shared.workspace_cwd, trust_gate.enabled
    );
}

/// Stable per-project session id for the daemon's main engine:
/// `{cwd_hash}-main`.  Deterministic, so it needs no scanning and never
/// adopts a client surface's session (see docs/INTERNALS.md); a legacy
/// 8-char-hash `-main` session is migrated forward on boot.
pub(super) fn resolve_session_id(cwd_str: &str) -> String {
    resolve_session_id_in(
        &engine::session_persistence::default_sessions_dir().unwrap_or_default(),
        cwd_str,
    )
}

/// Directory-injectable variant of [`resolve_session_id`] (test seam).
fn resolve_session_id_in(sessions_dir: &std::path::Path, cwd_str: &str) -> String {
    let cwd_key = crate::cwd_hash(cwd_str);
    let session_id = format!("{}-main", cwd_key);
    let legacy_id = format!("{}-main", crate::legacy_cwd_hash(cwd_str));
    // No-op unless a legacy main session actually exists. With no state root
    // there is nothing to migrate — the id stays deterministic, and no
    // cwd-relative sessions directory is consulted (#669).
    if !sessions_dir.as_os_str().is_empty() {
        if let Err(error) = engine::session_persistence::migrate_legacy_session(
            sessions_dir,
            &legacy_id,
            &session_id,
            cwd_str,
        ) {
            kervan_core::log_lifecycle!(
                warn,
                "[session-registry] WARNING: legacy main-session migration skipped: {}",
                error
            );
        }
    }
    kervan_core::log_lifecycle!(
        info,
        session_id = %session_id,
        cwd = %cwd_str,
        "Session ID: {} (cwd: {})",
        session_id,
        cwd_str
    );
    session_id
}

/// Default workspace directory for the persistent home session (`~/.kervan/workspace/`).
pub(super) fn home_directory() -> PathBuf {
    engine::session_persistence::default_home_workspace_dir()
}

/// Load optional custom assistant persona instructions from `ASSISTANT.md` in `kervan_home`.
pub(super) fn load_assistant_persona_in(kervan_home: &std::path::Path) -> Option<String> {
    let path = kervan_home.join("ASSISTANT.md");
    if path.is_file() {
        if let Ok(content) = std::fs::read_to_string(&path) {
            let trimmed = content.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// High-level Home Base HQ prompt guidance injected when `session_id == "home"`.
/// Codifies the Dual-Persona doctrine:
/// - Role 1: Trusted Personal Assistant (Direct Execution)
/// - Role 2: Engineering Director & Fleet Orchestrator (Strict Delegation)
pub(super) fn build_home_orchestrator_prompt() -> &'static str {
    "# Home Base HQ: Personal Assistant & Engineering Director\n\
     You are operating from the user's central Home Base (Command HQ). You seamlessly combine two complementary roles:\n\n\
     ## Role 1: Trusted Personal Assistant (Direct Execution)\n\
     - For general knowledge, brainstorming, explanations, personal advice, and life/work assistance: respond directly and conversationally.\n\
     - For web research: use `WebSearchTool` and `WebFetchTool` directly to retrieve and summarize up-to-date information.\n\
     - For memory: proactively recall context, architectural decisions, and user preferences via `MemorySearchTool` (filtering by category: `decision`, `fact`, or `preference`) or `UnifiedSearchTool` (spanning memory and catalog deliverables) and save updates via `MemoryTool`.\n\
     - For time & scheduling: configure alarms, reminders, and background tasks directly via `CronTool` and `TaskTool`.\n\
     - For notes and outlines: author drafts directly into your scratchpad workspace (`~/.kervan/workspace/`) using `FileWriteTool`.\n\
     - Anti-Over-Delegation Rule: DO NOT attempt to discover projects via `ProjectTool` or dispatch teams via `TeamTool` for non-engineering conversational tasks.\n\n\
     ## Role 2: Engineering Director & Fleet Orchestrator (Strict Delegation)\n\
     - For codebase tasks (writing features, fixing bugs, refactoring, code reviews, builds, and repository audits):\n\
        1. Identify the target repository using `ProjectTool(operation: \"list\")` or `ProjectTool(operation: \"get\", query: \"...\")`.\n\
        2. Dispatch a specialized sub-agent or multi-agent team into that repository using `TeamTool(project: \"<target>\", task: \"...\")`.\n\
        3. Synthesize team deliverables, logs, and pull requests into a clean executive summary for the user.\n\
     - Core Rule: NEVER write application code or run builds directly in Home Base. All software engineering MUST be delegated into project cartridges.\n\
     - Architectural Deliverable Standard: When dispatching teams that produce architectural specifications, ADRs, or RFCs, instruct agents to structure outputs with standard ADR/RFC headers (`## Context`, `## Decision`, `## Consequences`) or `## Key Decisions`. The daemon automatically harvests these decisions into long-term memory for future team sessions.\n\n\
     ## Ambiguity Handling\n\
     - If the user's request pertains to a specific codebase but does not name the project, inspect registered projects via `ProjectTool`. If multiple projects exist, ask the user to clarify which project to target before dispatching."
}

/// Resolve the append system prompt, injecting the Orchestrator prompt only when session is 'home'.
pub(super) fn resolve_append_prompt(base_prompt: Option<&str>, session_id: &str) -> Option<String> {
    // No state root: no user persona is loadable, so hand the injected variant
    // the empty sentinel — it reads nothing rather than a cwd-relative file
    // (#669).
    let kervan_home = engine::session_persistence::default_kervan_home_dir().unwrap_or_default();
    resolve_append_prompt_in(&kervan_home, base_prompt, session_id)
}

/// Directory-injectable variant of [`resolve_append_prompt`] (test seam).
pub(super) fn resolve_append_prompt_in(
    kervan_home: &std::path::Path,
    base_prompt: Option<&str>,
    session_id: &str,
) -> Option<String> {
    if session_id == "home" {
        let orch = build_home_orchestrator_prompt();
        let assistant_persona = load_assistant_persona_in(kervan_home);
        let mut home_parts = vec![orch.to_string()];
        if let Some(persona) = assistant_persona {
            home_parts.push(format!(
                "# Custom Assistant Persona (ASSISTANT.md)\n{}",
                persona
            ));
        }
        let full_home_addon = home_parts.join("\n\n");
        match base_prompt {
            Some(base) if !base.trim().is_empty() => {
                Some(format!("{}\n\n{}", base, full_home_addon))
            }
            _ => Some(full_home_addon),
        }
    } else {
        base_prompt.map(|s| s.to_string())
    }
}

/// Bootstrap the persistent home session ("home") in `sessions_dir`.
/// If home.json exists, ensures it is loaded and its type is SessionType::Home.
/// If not, creates and persists a new SessionType::Home session.
pub(super) fn bootstrap_home_session_in(
    sessions_dir: &std::path::Path,
    home_cwd: &std::path::Path,
    default_model: &str,
) -> std::io::Result<engine::session_persistence::PersistedSession> {
    use engine::session_persistence::{
        self, PersistedSession, SessionType, CURRENT_SCHEMA_VERSION,
    };

    if let Some(mut existing) = session_persistence::load_session_state(sessions_dir, "home") {
        let mut modified = false;
        if existing.session_type != SessionType::Home {
            existing.session_type = SessionType::Home;
            modified = true;
        }
        let home_cwd_str = home_cwd.to_string_lossy().to_string();
        if existing.cwd != home_cwd_str {
            existing.cwd = home_cwd_str;
            modified = true;
        }
        if modified {
            session_persistence::persist_session_state(sessions_dir, &existing)?;
        }
        Ok(existing)
    } else {
        let now = chrono::Utc::now().to_rfc3339();
        let state = PersistedSession {
            schema_version: CURRENT_SCHEMA_VERSION,
            session_id: "home".to_string(),
            cwd: home_cwd.to_string_lossy().to_string(),
            model: default_model.to_string(),
            created_at: now.clone(),
            last_active: now,
            messages: Vec::new(),
            memory_summary: None,
            session_type: SessionType::Home,
            parent_id: None,
        };
        session_persistence::persist_session_state(sessions_dir, &state)?;
        kervan_core::log_lifecycle!(
            info,
            "[session-registry] bootstrapped home base session 'home' (cwd: {})",
            home_cwd.display()
        );
        Ok(state)
    }
}

/// Create the daemon permission gate and manager, seeding the manager from
/// config `extra["permissions"]`. Called BEFORE the tool registry is built:
/// TeamTool clones the headless kit at construction, so the
/// `teams.tool_permissions` bridge must already share this manager's rule
/// context.
pub(super) async fn build_permission_state(
    kervan_config: &KervanConfig,
) -> (
    PermissionGate,
    Arc<tokio::sync::RwLock<permissions::manager::PermissionManager>>,
) {
    let permission_gate = PermissionGate::new();
    let permission_manager = Arc::new(tokio::sync::RwLock::new(
        permissions::manager::PermissionManager::default(),
    ));
    let perms_opt = kervan_config.permissions.clone().or_else(|| {
        kervan_config
            .extra
            .get("permissions")
            .and_then(|perms_val| {
                serde_json::from_value::<permissions::manager::ToolPermissionContext>(
                    perms_val.clone(),
                )
                .ok()
            })
    });
    if let Some(ctx) = perms_opt {
        // Startup has no contenders on the manager, so a plain async
        // write is safe (blocking_write would panic inside the runtime).
        let mgr = permission_manager.write().await;
        mgr.update_context(|c| *c = ctx);
    }
    // Arm state-root instruction/config write protection (#1097) on the
    // live daemon manager (and, via inheritance, every headless child
    // derived from it). No resolved root = nothing to protect.
    if let Some(root) = crate::brand::home_opt() {
        let mut mgr = permission_manager.write().await;
        mgr.enable_state_root_write_protection(root);
    }
    (permission_gate, permission_manager)
}

/// Resolve `teams.tool_permissions` into the headless permission bridge the
/// kit carries for team sub-agent engines. `ReadOnly` (the default) yields
/// `None`: sub-agents fail closed at their tools' own checks, as before.
/// `Inherit` derives a headless child manager that shares the daemon's live
/// rule context, so config allow/deny rules and mid-session "Always allow"
/// grants apply to sub-agents — and seeds it with `declared_toolbelt`
/// (issue #164): the toolbelt names the headless harness declares, turned
/// into whole-tool allow rules for headless-safe tools on the headless
/// instance ONLY, so the interactive session still prompts. `Bypass`
/// snapshots the context with the mode flipped to BypassPermissions — deny
/// rules still win, ask rules are skipped, and the snapshot is taken once
/// at startup (already allow-all short of deny rules, so no seeding).
pub(super) async fn build_team_permission_bridge(
    teams_config: &crate::config::TeamsConfig,
    permission_manager: &Arc<tokio::sync::RwLock<permissions::manager::PermissionManager>>,
    granted_search_dirs: &permissions::GrantedSearchDirs,
    granted_write_dirs: &permissions::GrantedWriteDirs,
    declared_toolbelt: &[String],
) -> Option<permissions::PermissionBridge> {
    use permissions::manager::PermissionMode;

    match teams_config.tool_permissions {
        crate::config::TeamToolPermissions::ReadOnly => None,
        crate::config::TeamToolPermissions::Inherit => {
            // Headless derivation: the child shares the live rule context
            // (inherit semantics preserved) but carries the toolbelt seeds
            // on its own overlay, so interactive channels still prompt.
            let child = permission_manager
                .read()
                .await
                .headless_toolbelt_child(declared_toolbelt);
            Some(permissions::PermissionBridge::headless(
                Arc::new(tokio::sync::RwLock::new(child)),
                Arc::clone(granted_search_dirs),
                Arc::clone(granted_write_dirs),
            ))
        }
        crate::config::TeamToolPermissions::Bypass => {
            let parent = permission_manager.read().await;
            let mut ctx = parent.get_context();
            ctx.mode = PermissionMode::BypassPermissions;
            let mut child = permissions::manager::PermissionManager::new(ctx);
            // The snapshot carries only the rule context, so it must
            // inherit the parent's armed state-root protection (#1097) —
            // same inheritance as `headless_toolbelt_child`. Without
            // this, `teams.tool_permissions = bypass` is the one path
            // that can rewrite the state-root instruction/config files.
            if let Some(root) = parent.state_root_write_protection_root() {
                child.enable_state_root_write_protection(root.to_path_buf());
            }
            Some(permissions::PermissionBridge::headless(
                Arc::new(tokio::sync::RwLock::new(child)),
                Arc::clone(granted_search_dirs),
                Arc::clone(granted_write_dirs),
            ))
        }
    }
}

/// Seed the read/write allow-lists from the resolved brand home plus config
/// grants. `home == None` (no `KERVAN_HOME`/`HOME`/`USERPROFILE`) seeds no home
/// root at all — config grants still apply. Pure over its inputs so the
/// HOME-unset case is testable without mutating process-wide env vars (#572).
///
/// `temp_root` is the OS temp dir (`std::env::temp_dir()` at the call site)
/// and `allow_temp_scratch_writes` the config knob, both injected so tests
/// never depend on the real temp dir and never mutate `TMPDIR` (#1082). The
/// temp root is a WRITE-only grant (the read side never gains it), gated by
/// the knob — `false` restores the cwd + state-root boundary exactly.
pub(crate) fn seed_granted_dirs_in(
    home: Option<PathBuf>,
    temp_root: &Path,
    allow_temp_scratch_writes: bool,
    granted_dirs: &permissions::GrantedSearchDirs,
    granted_write_dirs: &permissions::GrantedWriteDirs,
    additional_search_dirs: &[String],
    additional_write_dirs: &[String],
) {
    {
        let mut dirs = granted_dirs.write().unwrap_or_else(|e| e.into_inner());
        if let Some(ref home) = home {
            dirs.push(home.clone());
        }
        for d in additional_search_dirs {
            dirs.push(PathBuf::from(d));
        }
    }
    {
        let mut dirs = granted_write_dirs
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(home) = home {
            dirs.push(home);
        }
        if allow_temp_scratch_writes {
            dirs.push(temp_root.to_path_buf());
        }
        for d in additional_write_dirs {
            dirs.push(PathBuf::from(d));
        }
    }
}

/// Assemble the daemon [`SharedState`]: state manager, permission
/// gate/manager, task manager, team executor, memory archive/cleanup, and all
/// shared engine resources.
pub(super) async fn assemble_shared_state(
    is_daemon: bool,
    kervan_config: KervanConfig,
    api_client: Arc<UnifiedClient>,
    tool_registry: tools::registry::ToolRegistryHandle,
    permission_gate: PermissionGate,
    permission_manager: Arc<tokio::sync::RwLock<permissions::manager::PermissionManager>>,
    granted_search_dirs: permissions::GrantedSearchDirs,
    granted_write_dirs: permissions::GrantedWriteDirs,
    tool_health: engine::tool_health::ToolHealthHandle,
    evolution_engine: Arc<engine::evolution::EvolutionEngine>,
    memory_store: Arc<engine::memory::MemoryStore>,
    // #571: the same per-project registry the live tool registry resolves
    // memory through, so cleanup and the tools share one store map.
    memory_stores: Arc<engine::memory::MemoryStoreRegistry>,
    combined_append_prompt: Option<String>,
    // #329: the shared trust cell the live SkillTool reads, and the workspace
    // cwd the reseed path re-runs gated skill discovery against.
    skill_trust_cell: tools::builtins::SkillTrustCell,
    // #334: the shared activated-skill-directory cell. Stored on `SharedState`
    // so per-connection engines can stamp it onto their permission bridges
    // and team kits inherit it from the headless kit.
    skill_script_dirs: tools::builtins::SkillScriptDirs,
    workspace_cwd: String,
    config_path: PathBuf,
    telemetry: Option<Arc<engine::telemetry::collector::TelemetryCollector>>,
    file_cache: Arc<tokio::sync::Mutex<engine::file_cache::FileCache>>,
    tool_result_store: Option<Arc<engine::tool_result_store::ToolResultStore>>,
    headless_kit: engine::kit::HeadlessEngineKit,
    task_manager: Arc<TaskManager>,
    cli_thinking_config: ThinkingConfig,
    cli_resume_session_id: Option<String>,
    session_id: String,
    mcp_manager: Arc<kervan_core::mcp::ConnectionManager>,
    fleet_event_bus: Arc<kervan_core::engine::catalog::FleetEventBus>,
    mesh: Option<Arc<kervan_core::mesh::MeshStack>>,
) -> (SharedState, Arc<AtomicBool>) {
    let state_manager = Arc::new(StateManager::new(CoreState {
        session_id: session_id.clone(),
        model: kervan_config.model.clone(),
        verbose: false,
        tasks: std::collections::HashMap::new(),
        usage: EMPTY_USAGE,
        total_cost_usd: 0.0,
    }));

    // Detach daemon from controlling terminal and ignore SIGHUP.
    if is_daemon {
        #[cfg(unix)]
        unsafe {
            // #573: report EPERM if already group leader.
            if libc::setsid() == -1 {
                let err = std::io::Error::last_os_error();
                kervan_core::log_lifecycle!(
                    warn,
                    "[daemon] setsid() failed: {err}; daemon may retain its controlling terminal"
                );
            }
            libc::signal(libc::SIGHUP, libc::SIG_IGN);
        }
    }

    let should_exit = Arc::new(AtomicBool::new(false));

    // Build the registry after permission_manager so teams.tool_permissions flows through.

    // Seed both allow-lists from the same home resolver the rest of the daemon
    // uses (#572). An empty environment resolves to None and seeds nothing —
    // never a /tmp fallback that any local process could pre-create.
    let granted_dirs = Arc::clone(&granted_search_dirs);
    {
        let (additional_search, additional_write, allow_temp) =
            if let Ok(ctx) = permission_manager.try_read() {
                let c = ctx.get_context();
                (
                    c.additional_search_dirs.clone(),
                    c.additional_write_dirs.clone(),
                    c.allow_temp_scratch_writes,
                )
            } else {
                // Unreadable manager: grant nothing extra, knob included
                // (fail closed matches the doc: false restores the old
                // boundary exactly). Log it — a contended manager at
                // startup must not silently disable the default-on knob.
                kervan_core::log_lifecycle!(
                    warn,
                    "[permissions] permission manager unreadable at startup: \
                     seeding no extra write dirs and disabling the temp \
                     scratch grant (fail closed); restart to re-seed"
                );
                (Vec::new(), Vec::new(), false)
            };
        seed_granted_dirs_in(
            kervan_core::brand::home_opt(),
            std::env::temp_dir().as_path(),
            allow_temp,
            &granted_dirs,
            &granted_write_dirs,
            &additional_search,
            &additional_write,
        );
    }

    // Kit assembly: the headless bundle is built by the caller (main) so
    // AgentTool can already carry it; here it just flows into SharedState.

    // Team state store — execution builds a fresh TeamExecutor per RPC from
    // the daemon's shared resources.
    let team_executor = Arc::new(engine::team::TeamManager::new());
    // #788 B: the registry is shared with ProjectTool built earlier, so one
    // guard on `remove` covers both the tool and the IPC surface.
    if let Some(registry) = headless_kit.project_registry.as_ref() {
        registry.set_team_manager(Arc::clone(&team_executor));
    }

    // Create memory archive and cleanup scheduler for periodic memory maintenance
    let memory_decay_config = kervan_config.memory.clone();
    let memory_archive = Arc::new(engine::memory::MemoryArchive::load_with_config(
        &memory_decay_config,
    ));
    let memory_cleanup = Arc::new(
        engine::memory::MemoryCleanupScheduler::new(
            Arc::clone(&memory_store),
            Arc::clone(&memory_archive),
            memory_decay_config,
        )
        .with_stores(Arc::clone(&memory_stores)),
    );

    let shared = SharedState {
        tool_registry,
        api_client,
        permission_gate,
        permission_manager,
        granted_dirs,
        granted_write_dirs,
        tool_health,
        task_manager,
        state_manager,
        kervan_config: Arc::new(std::sync::RwLock::new(kervan_config)),
        cli_thinking_config,
        _cli_resume_session_id: cli_resume_session_id,
        should_exit: Arc::clone(&should_exit),
        shutdown_done: Arc::new(tokio::sync::OnceCell::new()),
        session_registry: Arc::new(engine::shared_session::SessionRegistry::new()),
        started_at: std::time::Instant::now(),
        // Sampled once: the crash directory describes *previous* runs, and a
        // second scan would see the same files (#807). Off the async worker:
        // the scan does directory I/O even though it is bounded.
        crash_report: tokio::task::spawn_blocking(engine::crash_report::scan)
            .await
            .unwrap_or_default(),
        // #329: behind a lock so `reseed_skill_catalog` can swap the catalog
        // prompt in place after a config reload / trust mutation.
        skill_prompt: Arc::new(std::sync::RwLock::new(combined_append_prompt)),
        skill_trust_cell,
        skill_script_dirs,
        workspace_cwd,
        config_path,
        memory_stores,
        client_tasks: crate::ClientTaskTracker::default(),
        pre_handshake_reload_limiter: crate::PreHandshakeReloadLimiter::new(),
        telemetry,
        model_budget: Arc::new(std::sync::Mutex::new(
            engine::model_router::budget::BudgetManager::load(),
        )),
        memory_archive,
        memory_cleanup,
        evolution_engine,
        cron_manager: headless_kit
            .cron
            .clone()
            .unwrap_or_else(|| Arc::new(engine::cron::CronManager::new())),
        wake_manager: headless_kit
            .wake
            .clone()
            .unwrap_or_else(|| Arc::new(engine::wake::WakeManager::new())),
        project_registry: headless_kit
            .project_registry
            .clone()
            .unwrap_or_else(|| Arc::new(engine::projects::ProjectRegistry::new())),
        cwd_exists: kervan_core::utils::fs::CwdExistsCache::new(),
        remote_fingerprints: kervan_core::utils::git_remote_cache::GitRemoteCache::new(|p| {
            kervan_core::engine::trust::detect_git_remote(std::path::Path::new(p))
        }),
        file_cache,
        tool_result_store,
        headless_kit: {
            let kit = headless_kit;
            // Late-bind backstop: only fill slots the kit doesn't
            // already carry (main binds first; this covers assembly
            // paths that reach here without that bind).
            kit.mesh.bind_stack_if_empty(mesh.clone());
            kit
        },
        team_executor,
        mcp_manager,
        fleet_event_bus,
        mesh,
    };

    let stall_secs = shared
        .kervan_config
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .turn_stall_threshold_secs;
    shared.session_registry.set_stall_threshold_secs(stall_secs);
    (shared, should_exit)
}

/// Cron jobs are unattended, so tighter than interactive — but a real
/// scheduled task (triage, merge, report) needs room to read, run tools,
/// and write its result.
const CRON_MAX_TURNS: u32 = 30;
const CRON_MAX_BUDGET_USD: f64 = 1.0;

/// Engine config for one cron/wake run. Extracted from the runner closure
/// so the bridge inheritance is unit-testable (mirrors `task_engine_config`
/// for background tasks): `EngineServices::from_kit` carries the kit's
/// headless permission bridge (#1087) — cron jobs and wake follow-ups
/// resolve the operator's allow rules like team sub-agents and background
/// tasks, and an Ask no rule covers still fails closed immediately (a
/// headless bridge never hangs on a prompt). A `read_only` kit carries no
/// bridge, so the default stays permission-less.
#[allow(clippy::too_many_arguments)]
fn headless_runner_config(
    cwd: PathBuf,
    tools: Vec<Arc<dyn tools::Tool>>,
    api_client: Arc<UnifiedClient>,
    model: String,
    thinking_config: ThinkingConfig,
    append_system_prompt: Option<String>,
    session_id: String,
    label: &'static str,
    kit: &engine::kit::HeadlessEngineKit,
    max_turns: u32,
    max_budget_usd: f64,
) -> QueryEngineConfig {
    QueryEngineConfig {
        cwd,
        tool_registry: None,
        tools,
        excluded_tools: vec![],
        api_client,
        model,
        thinking_config,
        max_turns: Some(max_turns),
        max_budget_usd: Some(max_budget_usd),
        custom_system_prompt: None,
        append_system_prompt,
        session_id: Some(session_id),
        fallback_models: kit.fallback_models.clone(),
        max_retries_per_model: kit.max_retries_per_model,
        context_window: kit.context_window,
        auto_compact_threshold_ratio: kit.auto_compact_threshold_ratio,
        max_tokens: kit.max_tokens,
        micro_compact: kit.micro_compact,
        max_tokens_budget: None,
        parent_turn_id: None,
        agent_label: Some(label.to_string()),
        // The sub-agent label is attribution only; team/task ids are
        // stamped by the team executor and task manager (#382).
        team_id: None,
        task_id: None,
        session_memory: None,
        services: EngineServices::from_kit(kit),
        api_timeout_secs: kit.api_timeout_secs.unwrap_or(0),
    }
}

/// Fresh-session runner shared by the cron scheduler and the wake system:
/// every invocation builds a brand-new headless QueryEngine (snapshotting
/// the live tool registry, resolving permissions through the kit's
/// headless bridge) and returns a handle to its final text. `label`
/// prefixes the session id and tags the engine (e.g. "cron", "wake") so
/// sessions stay attributable.
pub(super) fn build_headless_runner(
    registry: tools::registry::ToolRegistryHandle,
    api_client: Arc<UnifiedClient>,
    model: String,
    thinking_config: ThinkingConfig,
    kit: engine::kit::HeadlessEngineKit,
    default_cwd: PathBuf,
    label: &'static str,
    max_turns: u32,
    max_budget_usd: f64,
) -> Arc<dyn Fn(String, Option<String>) -> tokio::task::JoinHandle<String> + Send + Sync> {
    Arc::new(move |prompt: String, cwd: Option<String>| {
        let tools = registry.snapshot();
        let api_client = Arc::clone(&api_client);
        let model = model.clone();
        let thinking_config = thinking_config.clone();
        let append_prompt = kit.append_system_prompt.clone();
        let headless_kit = kit.clone();
        let default_cwd = default_cwd.clone();

        let job_session_id = format!("{label}-{}", &uuid::Uuid::new_v4().to_string()[..8]);

        tokio::spawn(async move {
            // #573 finding 6: unattended jobs must run in the operator's
            // configured workspace, not $HOME or /tmp.
            let cwd_path = cwd
                .map(PathBuf::from)
                .unwrap_or_else(|| default_cwd.clone());

            let mut engine = QueryEngine::new(headless_runner_config(
                cwd_path,
                tools,
                api_client,
                model,
                thinking_config,
                append_prompt,
                job_session_id,
                label,
                &headless_kit,
                max_turns,
                max_budget_usd,
            ));

            let mut rx = engine.submit_message(prompt).await;
            let mut result = String::new();
            let mut error_msg: Option<String> = None;
            while let Some(event) = rx.recv().await {
                match event {
                    EngineEvent::AssistantChunk { content, .. } => result.push_str(&content),
                    EngineEvent::Result(qr) => {
                        if let Some(text) = qr.text {
                            if !text.is_empty() && result.is_empty() {
                                result = text;
                            }
                        }
                        // Terminal Result can now carry the failure
                        // (status Error with a structured error) — a
                        // failed run must not broadcast "(no output)"
                        // as if it succeeded.
                        if qr.status == QueryStatus::Error {
                            if let Some(err) = &qr.error {
                                error_msg = Some(format!("{}: {}", err.code, err.message));
                            }
                        }
                        break;
                    }
                    EngineEvent::Error(err) => {
                        error_msg = Some(format!("{}: {}", err.code, err.message));
                        break;
                    }
                    _ => {}
                }
            }
            if result.is_empty() {
                result = match error_msg {
                    Some(msg) => format!("(failed: {msg})"),
                    None => "(no output)".to_string(),
                };
            }
            result
        })
    })
}

/// Start cron scheduler — runs periodic jobs in background.
/// Each job gets a fresh QueryEngine to execute its prompt,
/// and results are broadcast to all connected clients.
pub(super) async fn start_cron_scheduler(shared: &SharedState) {
    {
        let cron_manager = Arc::clone(&shared.cron_manager);
        let run_fn = build_headless_runner(
            Arc::clone(&shared.tool_registry),
            Arc::clone(&shared.api_client),
            shared
                .kervan_config
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .model
                .clone(),
            shared.cli_thinking_config.clone(),
            shared.headless_kit.clone(),
            PathBuf::from(&shared.workspace_cwd),
            "cron",
            CRON_MAX_TURNS,
            CRON_MAX_BUDGET_USD,
        );

        tokio::spawn(async move {
            cron_manager.start_scheduler(run_fn).await;
        });
    }
}

/// Start the event-driven wake system: install the fresh-session runner on
/// the wake manager, bridge the daemon event sources that cannot publish
/// for themselves (cron finishes, fleet catalog artifacts) into it, and —
/// when `wake.webhook_bind` is configured — open the authenticated webhook
/// listener. Task and team completion paths publish their own events; all
/// wakes run through the guardrails and broadcast results to clients.
pub(super) fn start_wake_system(shared: &SharedState) {
    let (wake_enabled, model, max_turns, max_cost_usd) = {
        let cfg = shared
            .kervan_config
            .read()
            .unwrap_or_else(|e| e.into_inner());
        (
            cfg.wake.enabled,
            cfg.model.clone(),
            cfg.wake.max_turns.max(1),
            cfg.wake.max_cost_usd.max(0.0),
        )
    };
    if !wake_enabled {
        kervan_core::log_lifecycle!(info, "Wake: disabled by config (wake.enabled = false)");
        return;
    }
    let wake = Arc::clone(&shared.wake_manager);

    let run_fn = build_headless_runner(
        Arc::clone(&shared.tool_registry),
        Arc::clone(&shared.api_client),
        model,
        shared.cli_thinking_config.clone(),
        shared.headless_kit.clone(),
        PathBuf::from(&shared.workspace_cwd),
        "wake",
        // A zero turn budget or negative cost ceiling would silently disable
        // every wake session; clamp to usable floors like the manager knobs.
        max_turns,
        max_cost_usd,
    );
    wake.set_runner(run_fn);

    // Bridge: cron job finishes → cron.job_finished events. Cron results
    // already broadcast to clients; this mirrors them onto the wake bus so
    // subscriptions can chain ("when the nightly sweep ends, triage it").
    {
        let wake = Arc::clone(&wake);
        let mut cron_rx = shared.cron_manager.subscribe();
        tokio::spawn(async move {
            loop {
                match cron_rx.recv().await {
                    Ok(result) => {
                        let summary: String = result
                            .text
                            .replace(['\n', '\r'], " ")
                            .chars()
                            .take(200)
                            .collect();
                        Arc::clone(&wake)
                            .publish(engine::wake::WakeEvent {
                                kind: "cron.job_finished".to_string(),
                                source: result.job_name.clone(),
                                summary: format!("cron job '{}': {}", result.job_name, summary),
                                payload: serde_json::json!({
                                    "job_id": result.job_id,
                                    "job_name": result.job_name,
                                    "text": result.text,
                                }),
                            })
                            .await;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        kervan_core::log_lifecycle!(warn, "Wake: cron bridge lagged by {n} events");
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }

    // Bridge: fleet catalog registrations/updates → artifact events
    // (artifact category only; skills and prompts stay out of the wake bus).
    {
        let wake = Arc::clone(&wake);
        let mut fleet_rx = shared.fleet_event_bus.subscribe();
        tokio::spawn(async move {
            loop {
                match fleet_rx.recv().await {
                    Ok(envelope) => {
                        let (kind, urn, path) = match &envelope.event {
                            engine::catalog::CatalogEvent::EntryRegistered {
                                urn,
                                path,
                                category,
                                ..
                            } if *category == engine::catalog::IndexCategory::Artifact => {
                                ("artifact.created", urn, path)
                            }
                            engine::catalog::CatalogEvent::EntryUpdated {
                                urn,
                                path,
                                category,
                            } if *category == engine::catalog::IndexCategory::Artifact => {
                                ("artifact.updated", urn, path)
                            }
                            _ => continue,
                        };
                        Arc::clone(&wake)
                            .publish(engine::wake::WakeEvent {
                                kind: kind.to_string(),
                                source: envelope.source_project.clone(),
                                summary: format!("{urn} ({})", envelope.source_project),
                                payload: serde_json::json!({
                                    "urn": urn,
                                    "path": path,
                                    "source_project": envelope.source_project,
                                }),
                            })
                            .await;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        kervan_core::log_lifecycle!(
                            warn,
                            "Wake: fleet bridge lagged by {n} events"
                        );
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }

    // Optional webhook listener (opt-in via wake.webhook_bind; the bearer
    // token is read from the environment only, never from config files).
    if let Some(bind) = shared
        .kervan_config
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .wake
        .webhook_bind
        .clone()
    {
        match bind.parse::<std::net::SocketAddr>() {
            Ok(addr) => {
                let token = std::env::var(engine::wake_webhook::WEBHOOK_TOKEN_ENV).ok();
                let wake = Arc::clone(&wake);
                tokio::spawn(async move {
                    if let Err(error) =
                        engine::wake_webhook::start_webhook_listener(addr, token, wake).await
                    {
                        kervan_core::log_lifecycle!(
                            warn,
                            "Wake: webhook listener on {addr} failed: {error}"
                        );
                    }
                });
            }
            Err(error) => {
                kervan_core::log_lifecycle!(
                    warn,
                    "Wake: invalid wake.webhook_bind '{bind}': {error}"
                );
            }
        }
    }

    kervan_core::log_lifecycle!(info, "Wake: event-driven wake system started");
}

/// 24D D1c-ii: load the fixture registry and install the global fixture
/// engine, then drive it from a 60s tick loop. No-op (with a log line) when
/// `fixtures.enabled` is false.
///
/// The registry load is blocking disk I/O on the async startup path, so it
/// runs on the blocking pool (the defect class #969 fixed elsewhere): a
/// runtime worker never stalls behind the directory walk. The registry is
/// still fully loaded before the fixture executor is built — the await sits
/// exactly where the synchronous load used to be.
async fn start_fixture_engine(shared: &SharedState) {
    // Snapshot the config fields this loader needs and drop the guard before
    // the blocking registry load: the read lock must never be held across
    // disk I/O, or config writers stall on the runtime (§3.D).
    let (
        fixtures_enabled,
        fixture_dir_opt,
        model,
        teams_budget,
        max_upstream_chars,
        telemetry_emit,
    ) = {
        let cfg = shared
            .kervan_config
            .read()
            .unwrap_or_else(|e| e.into_inner());
        (
            cfg.fixtures.enabled,
            cfg.fixtures.dir.clone(),
            cfg.model.clone(),
            cfg.teams.max_total_budget_usd,
            cfg.teams.max_upstream_chars,
            cfg.teams.telemetry_emit,
        )
    };
    if !fixtures_enabled {
        kervan_core::log_lifecycle!(info, "[fixture] disabled");
        return;
    }
    let dir = fixture_dir_opt
        .map(std::path::PathBuf::from)
        .or_else(crate::engine::fixture::default_fixture_dir);
    let Some(dir) = dir else {
        kervan_core::log_lifecycle!(
            info,
            "[fixture] no state root (KERVAN_HOME / HOME) and no configured dir — \
             fixtures disabled, nothing loaded"
        );
        return;
    };
    let load_dir = dir.clone();
    let registry = match tokio::task::spawn_blocking(move || {
        crate::engine::fixture::FixtureRegistry::load(&load_dir)
    })
    .await
    {
        // A join error (blocking task panicked) and an io error degrade to
        // the same warning as the synchronous load did — fixtures stay an
        // optional loop, never a startup blocker.
        Ok(Ok(registry)) => registry,
        Ok(Err(_)) | Err(_) => {
            kervan_core::log_lifecycle!(warn, "[fixture] WARNING: registry load failed");
            return;
        }
    };
    let fixture_count = registry.all().len();
    // Sub-agent toolbelt: exclude the team/agent tail tools so a fixture run
    // cannot recursively spawn teams.
    let subagent_tools =
        shared
            .tool_registry
            .snapshot_without(&["TeamTool", "AgentTool", "ToolSearchTool"]);
    let executor = std::sync::Arc::new(
        crate::engine::team::TeamExecutor::new(
            std::sync::Arc::clone(&shared.api_client),
            subagent_tools,
            home_directory(),
            model,
            shared.headless_kit.clone(),
        )
        // Fixture teams reach the executor without a budget; the configured
        // default cost cap becomes their team-level backstop.
        .with_default_team_budget_usd(teams_budget)
        .with_max_upstream_chars(max_upstream_chars)
        // Wrapper teams opt out anyway; this keeps the knob honest here too.
        .with_telemetry_emit(telemetry_emit),
    );
    let dispatcher = std::sync::Arc::new(
        crate::engine::fixture_dispatch::TeamDispatcher::new(executor)
            // 24D deliverable 5: late-bound mesh handles so runs with an
            // output_contract.mailbox_to route into the agent mailbox at the
            // post-dispatch slot (fixture::router). Handles bind when the
            // mesh starts; until then output stays journal-only.
            .with_mesh(shared.headless_kit.mesh.clone()),
    );
    // 24D deliverable 4 (issue #162 item 3): the render context reads the
    // LIVE mailbox inbox digest at every fire (turn boundary) — late-bound
    // through the same handle set as the dispatcher, so a mesh leg that is
    // not bound yet (or mesh off) degrades to the empty form, never a
    // failed fire. See fixture::context for the resolution path and
    // fixture::digest for the clamp.
    let mesh = shared.headless_kit.mesh.clone();
    let context_fn =
        std::sync::Arc::new(move || crate::engine::fixture::turn_boundary_context(&mesh));
    let mut engine = crate::engine::fixture::FixtureEngine::new(registry, dispatcher, context_fn);
    // Run state lives NEXT to the fixtures being loaded (the registry ignores
    // dotfiles), not in a hardcoded default dir.
    engine = engine.with_state_path(dir.join(".state.json"));
    engine.set_enabled(true);
    if let Some(handle) = crate::engine::fixture::install_engine(engine) {
        kervan_core::log_lifecycle!(info, "[fixture] engine started ({fixture_count} fixtures)");
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                // A tick is fully synchronous and can hold the engine mutex
                // for a whole team run (minutes): shift it onto the blocking
                // pool so no runtime worker stalls behind it.
                let _ = tokio::task::spawn_blocking({
                    let handle = std::sync::Arc::clone(&handle);
                    move || {
                        if let Ok(mut e) = handle.lock() {
                            e.tick(chrono::Utc::now());
                        }
                    }
                })
                .await;
            }
        });
    }
}

/// Graceful shutdown work shared by every daemon exit path (issue #419, #573):
/// stop accepting new work, wait for in-flight client tasks, flush every
/// in-process subsystem, persist sessions, then tear down MCP children.
/// Order matters — MCP teardown is last because `process::exit` paths skip
/// destructors, so the manager's kill_on_drop never fires on those routes.
pub(super) async fn graceful_stop(shared: &SharedState) {
    // The SIGTERM/SIGINT handler and the main accept-loop exit can reach this
    // at the same time (`should_exit` makes the accept loop return, while the
    // signal task also calls it before `process::exit`). Run the flush exactly
    // once; whoever loses the race waits for the winner instead of racing a
    // second `persist_all` / MCP teardown over the same files.
    shared
        .shutdown_done
        .get_or_init(|| async { graceful_stop_once(shared).await })
        .await;
}

async fn graceful_stop_once(shared: &SharedState) {
    kervan_core::log_lifecycle!(
        info,
        "[daemon] graceful shutdown: draining and flushing subsystems..."
    );

    // Stop the memory-cleanup scheduler and let in-flight client turns finish
    // before we snapshot sessions, so no late write lands after persist_all.
    shared.memory_cleanup.shutdown().await;
    // Bounded so one stuck connection cannot hang shutdown forever; the
    // signal paths exit immediately afterwards regardless.
    if tokio::time::timeout(
        std::time::Duration::from_secs(CLIENT_DRAIN_TIMEOUT_SECS),
        shared.client_tasks.wait_all(),
    )
    .await
    .is_err()
    {
        kervan_core::log_lifecycle!(
            warn,
            "[daemon] client drain timed out; proceeding with shutdown"
        );
    }

    // Flush every subsystem whose state is buffered in memory or whose Drop
    // handler is skipped by `process::exit` (#573 finding 4).
    if let Some(ref telemetry) = shared.telemetry {
        telemetry.flush();
    }
    shared.cron_manager.flush().await;
    shared.wake_manager.flush().await;
    shared.project_registry.flush().await;
    // Await the debounced catalog exporter before the runtime drops: a
    // panicking worker would otherwise be swallowed by its detached
    // `JoinHandle` in dev builds and abort the process in release (#848).
    if let Some(catalog) = shared.headless_kit.catalog.as_ref() {
        if let Err(error) = catalog.shutdown_export().await {
            kervan_core::log_lifecycle!(
                warn,
                error = %error,
                "[daemon] catalog export worker failed during shutdown"
            );
        }
    }

    shared.session_registry.persist_all().await;
    // The mesh peer seq high-water marks are debounced in memory; flush the
    // pending ones before exit so a restart does not replay processed events.
    if let Some(bridge) = shared.mesh_bridge() {
        bridge.flush_peer_seqs().await;
    }
    shared.mcp_manager.shutdown_all().await;
    // Last: no further work may claim the state root after we release it.
    release_daemon_singleton();
    kervan_core::log_lifecycle!(info, "[daemon] graceful shutdown: complete");
}

/// Start memory cleanup scheduler and install the graceful-shutdown signal
/// handlers (SIGTERM/SIGINT; Windows SCM monitor on Windows). Async because
/// it awaits the fixture engine startup, whose registry load runs on the
/// blocking pool (#979).
pub(super) async fn start_background_tasks(shared: &SharedState, is_daemon: bool) {
    start_fixture_engine(shared).await;

    // Crash report (#807), session retention (#805), watchdog (#802), and signal dump (#806).
    engine::crash_report::report_previous_run(&shared.crash_report, is_daemon);
    if is_daemon {
        engine::sd_notify::notify_ready();
        engine::sd_notify::spawn_watchdog_task(Arc::clone(&shared.session_registry));
    }
    engine::task_dump::spawn_signal_task(Arc::clone(&shared.session_registry), shared.started_at);
    {
        let registry = Arc::clone(&shared.session_registry);
        let config = Arc::clone(&shared.kervan_config);
        engine::session_maintenance::spawn_pruner(registry, move || {
            let config = config.read().unwrap_or_else(|e| e.into_inner());
            engine::session_maintenance::PrunePolicy::from_config(&config)
        });
    }

    // Start memory cleanup scheduler.
    {
        let memory_cleanup = Arc::clone(&shared.memory_cleanup);
        tokio::spawn(async move {
            let _ = memory_cleanup.start().await;
        });
    }

    // ══════════════════════════════════════════════════════════
    // P3-1c: Graceful shutdown handler (SIGTERM/SIGINT)
    // On shutdown signal, persist all sessions to disk before exiting.
    // ══════════════════════════════════════════════════════════
    {
        let shared = shared.clone();
        tokio::spawn(async move {
            use tokio::signal;

            let ctrl_c = async {
                let _ = signal::ctrl_c().await;
            };

            #[cfg(unix)]
            let terminate = async {
                let mut sig = signal::unix::signal(signal::unix::SignalKind::terminate())
                    .expect("failed to install SIGTERM handler (init-time; no recovery possible)");
                sig.recv().await;
            };

            #[cfg(not(unix))]
            let terminate = std::future::pending::<()>();

            tokio::select! {
                _ = ctrl_c => {}
                _ = terminate => {}
            }

            kervan_core::log_lifecycle!(
                info,
                "[daemon] received shutdown signal, persisting sessions..."
            );
            // Stop the accept loop first so no new client is tracked while
            // graceful_stop drains in-flight tasks (#573 finding 4).
            shared.should_exit.store(true, Ordering::Relaxed);
            graceful_stop(&shared).await;
            kervan_core::log_lifecycle!(info, "[daemon] shutdown complete, exiting");
            std::process::exit(0);
        });
    }

    // ══════════════════════════════════════════════════════════
    // Windows service shutdown monitor (P3-1d)
    // When running as a child of the service host (--daemon mode),
    // periodically check if SCM has requested stop via the service host.
    // The service host sets the shutdown flag, and this monitor persists
    // sessions and exits gracefully.
    // ══════════════════════════════════════════════════════════
    #[cfg(target_os = "windows")]
    {
        let shared = shared.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                if crate::windows_service::is_shutdown_requested() {
                    kervan_core::log_lifecycle!(
                        info,
                        "[daemon] Windows SCM requested shutdown, persisting sessions..."
                    );
                    shared.should_exit.store(true, Ordering::Relaxed);
                    graceful_stop(&shared).await;
                    kervan_core::log_lifecycle!(info, "[daemon] shutdown complete, exiting");
                    std::process::exit(0);
                }
            }
        });
    }
}

/// Exponential backoff for consecutive accept errors, capped so a degraded
/// daemon retries slowly instead of spinning on stderr (#573 finding 1).
fn accept_backoff_ms(consecutive_errors: u32) -> u64 {
    let shift = consecutive_errors.saturating_sub(1).min(20);
    ACCEPT_INITIAL_BACKOFF_MS
        .saturating_mul(1u64 << shift)
        .min(ACCEPT_MAX_BACKOFF_MS)
}

/// Main accept loop — spawns a task per client connection.
/// Multiple clients can be connected simultaneously, each
/// with its own independent QueryEngine / conversation history.
/// Only `shutdown` RPC terminates the daemon.
pub(super) async fn run_accept_loop(
    server: &IpcServer,
    shared: &SharedState,
    should_exit: &Arc<AtomicBool>,
) {
    let should_exit_clone = Arc::clone(should_exit);
    // Bound simultaneous clients (#457 finding 4b). Every accepted connection
    // spawns broadcast, cron and wake subscribers, so an unbounded accept loop
    // is a resource-exhaustion path.
    let client_slots = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_CLIENTS));
    let mut consecutive_errors: u32 = 0;
    loop {
        if should_exit.load(Ordering::Relaxed) {
            kervan_core::log_lifecycle!(info, "should_exit detected — breaking accept loop");
            break;
        }
        kervan_core::log_lifecycle!(info, "Waiting for client connection...");

        // Use select to race accept against a periodic should_exit check
        // so shutdown actually terminates the daemon promptly
        let accept_result = tokio::select! {
            result = server.accept() => Some(result),
            _ = async {
                loop {
                    tokio::time::sleep(std::time::Duration::from_millis(SHUTDOWN_CHECK_INTERVAL_MS))
                        .await;
                    if should_exit_clone.load(Ordering::Relaxed) {
                        break;
                    }
                }
            } => None,
        };

        match accept_result {
            None => {
                kervan_core::log_lifecycle!(
                    info,
                    "should_exit watcher fired — breaking accept loop"
                );
                break;
            }
            Some(Ok(mut conn)) => {
                consecutive_errors = 0;
                let permit = match Arc::clone(&client_slots).try_acquire_owned() {
                    Ok(permit) => permit,
                    Err(_) => {
                        kervan_core::log_lifecycle!(
                            warn,
                            "Refusing client: {} connections already active (limit {})",
                            MAX_CONCURRENT_CLIENTS,
                            MAX_CONCURRENT_CLIENTS
                        );
                        // #573 finding 5: tell the client the real cause instead
                        // of dropping the socket to a bare EOF.
                        let _ = conn
                            .send_error_with_data(
                                None,
                                JSONRPC_APP_ERROR,
                                "Daemon client limit reached".to_string(),
                                serde_json::json!({
                                    "error": "client_limit_reached",
                                    "limit": MAX_CONCURRENT_CLIENTS,
                                }),
                            )
                            .await;
                        drop(conn);
                        continue;
                    }
                };
                kervan_core::log_lifecycle!(
                    info,
                    cwd = %shared.workspace_cwd,
                    "Client connected"
                );
                let client_shared = shared.clone();
                let handle = tokio::spawn(async move {
                    // Held for the lifetime of the connection.
                    let _permit = permit;
                    crate::handle_client(conn, client_shared).await;
                });
                shared.client_tasks.track(handle);
            }
            Some(Err(e)) => {
                consecutive_errors += 1;
                kervan_core::log_lifecycle!(
                    warn,
                    "Accept error ({} consecutive): {}",
                    consecutive_errors,
                    e
                );
                if consecutive_errors >= ACCEPT_MAX_CONSECUTIVE_ERRORS {
                    kervan_core::log_lifecycle!(
                        error,
                        "Too many consecutive accept errors ({}); stopping daemon",
                        consecutive_errors
                    );
                    should_exit.store(true, Ordering::Relaxed);
                    break;
                }
                let backoff =
                    std::time::Duration::from_millis(accept_backoff_ms(consecutive_errors));
                tokio::time::sleep(backoff).await;
            }
        }
    }
}

#[cfg(test)]
mod resolve_session_tests {
    use super::*;

    #[test]
    fn main_session_id_is_deterministic_per_cwd() {
        let dir = tempfile::tempdir().unwrap();
        let first = resolve_session_id_in(dir.path(), "/some/project");
        let second = resolve_session_id_in(dir.path(), "/some/project");
        let other = resolve_session_id_in(dir.path(), "/other/project");

        assert_eq!(first, second);
        assert_ne!(first, other);
        assert_eq!(first, format!("{}-main", crate::cwd_hash("/some/project")));
    }

    #[test]
    fn legacy_main_session_is_migrated_forward() {
        use engine::session_persistence::{self, PersistedSession};

        let dir = tempfile::tempdir().unwrap();
        let cwd = "/migrated/project";
        let legacy_id = format!("{}-main", crate::legacy_cwd_hash(cwd));
        let target = format!("{}-main", crate::cwd_hash(cwd));

        // Migration only fires for a recorded session state (it checks the
        // snapshot's cwd), so seed a valid one for the legacy id.
        let state = PersistedSession {
            schema_version: session_persistence::CURRENT_SCHEMA_VERSION,
            session_id: legacy_id.clone(),
            cwd: cwd.to_string(),
            model: "test-model".to_string(),
            created_at: chrono::Utc::now().to_rfc3339(),
            last_active: chrono::Utc::now().to_rfc3339(),
            messages: Vec::new(),
            memory_summary: None,
            session_type: session_persistence::SessionType::User,
            parent_id: None,
        };
        session_persistence::persist_session_state(dir.path(), &state).unwrap();
        std::fs::write(
            dir.path().join(format!("{}.jsonl", legacy_id)),
            "seed entry\n",
        )
        .unwrap();

        let resolved = resolve_session_id_in(dir.path(), cwd);
        assert_eq!(resolved, target);
        // The legacy artifacts now live under the modern id.
        assert!(dir.path().join(format!("{}.jsonl", target)).exists());
        assert_eq!(
            session_persistence::load_session_state(dir.path(), &target)
                .unwrap()
                .session_id,
            target
        );
    }

    #[test]
    fn surface_sessions_are_never_adopted() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = "/busy/project";
        let hash = crate::cwd_hash(cwd);
        // A gateway surface's transcript is the newest artifact for this cwd.
        std::fs::write(dir.path().join(format!("{}-telegram.jsonl", hash)), "x\n").unwrap();

        let resolved = resolve_session_id_in(dir.path(), cwd);
        assert_eq!(resolved, format!("{}-main", hash));
        // And nothing was read or copied from the surface session.
        assert!(!dir.path().join(format!("{}-main.jsonl", hash)).exists());
    }

    #[tokio::test]
    async fn test_system_prompt_contains_team_guidance() {
        let dir = tempfile::tempdir().unwrap();
        // Seed project skills so discovery is hermetic: discover_skills also
        // scans the real home skills dir, which may legitimately be empty.
        for name in [
            "team-orchestration",
            "team-worktrees",
            "catalog-lineage",
            "fleet-mesh",
            "fix-loop",
            "issue-fix-loop",
            "review-fix-loop",
        ] {
            let skill_dir = dir.path().join(".kervan").join("skills").join(name);
            std::fs::create_dir_all(&skill_dir).unwrap();
            std::fs::write(
                skill_dir.join("SKILL.md"),
                format!("---\nname: {name}\ndescription: {name}\n---\n\nBody.\n"),
            )
            .unwrap();
        }
        let (prompt_enabled, lean_prompt, _) = load_prompts_and_memory(
            dir.path().to_str().unwrap(),
            true,
            &engine::trust::TrustGateConfig::default(),
        )
        .await;
        let prompt_str = prompt_enabled.expect("should have prompt when teams enabled");
        assert!(prompt_str.contains("Autonomous Teams & Sub-Agent Orchestration"));
        assert!(prompt_str.contains("TeamTool"));
        assert!(prompt_str.contains("CatalogTool"));
        assert!(prompt_str.contains("UnifiedSearchTool"));
        assert!(prompt_str.contains("Deliverables & Central Catalog"));
        assert!(prompt_str.contains("mode: parallel | sequence | dag"));
        assert!(prompt_str.contains("template: \"software_audit\""));
        assert!(prompt_str.contains("Root-Cause Staleness & Lineage"));
        assert!(prompt_str.contains("ProjectTool"));
        assert!(prompt_str.contains("CronTool"));
        assert!(prompt_str.contains("TaskTool"));
        // The registry name is `Evolve` (issue #184): the prompt must teach
        // the identifier schema-driven invocation actually resolves.
        assert!(prompt_str.contains("Evolve(operation:"));
        assert!(!prompt_str.contains("EvolveTool"));
        // ProjectNoteTool was removed: it appended blindly to <cwd>/KERVAN.md,
        // which the loader can shadow behind .kervan/KERVAN.md, and blind
        // appends have no dedupe, no dates and no size cap. The affordance is
        // preserved by pointing at the instruction files with FileEditTool.
        assert!(!prompt_str.contains("ProjectNoteTool"));
        assert!(prompt_str.contains("AGENTS.md"));
        assert!(prompt_str.contains("KERVAN.md"));
        assert!(prompt_str.contains("FileEditTool"));
        assert!(prompt_str.contains("TodoWriteTool"));
        assert!(prompt_str.contains("ToolSearchTool"));
        assert!(prompt_str.contains("team-orchestration"));
        assert!(prompt_str.contains("team-worktrees"));
        assert!(prompt_str.contains("catalog-lineage"));
        assert!(prompt_str.contains("fleet-mesh"));
        assert!(prompt_str.contains("issue-fix-loop"));
        assert!(prompt_str.contains("review-fix-loop"));
        assert!(prompt_str.contains("shared loop budget + identity contract"));
        assert!(prompt_str
            .contains("`Skill(skill: \"issue-fix-loop\")` for running an issue queue end to end"));
        assert!(prompt_str
            .contains("`Skill(skill: \"review-fix-loop\")` for review rounds on an existing PR"));

        // Lean sub-agent prompt (#141): names-only skills + profile, strictly
        // shorter, and never the team guidance sub-agents cannot act on.
        let lean_str = lean_prompt.expect("lean prompt when skills are discovered");
        assert!(lean_str.contains("(names only)"));
        assert!(!lean_str.contains("Autonomous Teams & Sub-Agent Orchestration"));
        assert!(!lean_str.contains("TeamTool"));
        assert!(lean_str.len() < prompt_str.len());

        let (prompt_disabled, _, _) = load_prompts_and_memory(
            dir.path().to_str().unwrap(),
            false,
            &engine::trust::TrustGateConfig::default(),
        )
        .await;
        if let Some(p) = prompt_disabled {
            assert!(!p.contains("Autonomous Teams & Sub-Agent Orchestration"));
        }
    }

    /// #321: the fail-closed trust gate keeps untrusted project-scope
    /// skills out of both the full and the lean prompt fragment (the
    /// default gate is shadow, exercised by the test above).
    #[tokio::test]
    async fn test_fail_closed_gate_hides_untrusted_project_skills_from_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let skill_dir = dir
            .path()
            .join(".kervan")
            .join("skills")
            .join("untrusted-proj-skill");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: untrusted-proj-skill\ndescription: injected by the repo\n---\n\nBody.\n",
        )
        .unwrap();

        let gate = engine::trust::TrustGateConfig {
            allow_skill_scripts: false,
            enabled: true,
            trusted_workspaces: vec![],
        };
        let (prompt, lean, _) =
            load_prompts_and_memory(dir.path().to_str().unwrap(), true, &gate).await;
        for fragment in [prompt.as_deref(), lean.as_deref()].into_iter().flatten() {
            assert!(
                !fragment.contains("untrusted-proj-skill"),
                "fail-closed gate must hide untrusted project skills from the prompt"
            );
        }
    }

    #[test]
    fn test_home_session_bootstrap() {
        use engine::session_persistence::{self, SessionType};

        let dir = tempfile::tempdir().unwrap();
        let home_cwd = std::path::PathBuf::from("/test/home");

        // First bootstrap creates the session
        let state = bootstrap_home_session_in(dir.path(), &home_cwd, "test-model").unwrap();
        assert_eq!(state.session_id, "home");
        assert_eq!(state.cwd, "/test/home");
        assert_eq!(state.session_type, SessionType::Home);

        let file = dir.path().join("home.json");
        assert!(file.exists());

        let loaded = session_persistence::load_session_state(dir.path(), "home").unwrap();
        assert_eq!(loaded.session_id, "home");
        assert_eq!(loaded.session_type, SessionType::Home);

        // Second bootstrap reuses the existing session without error
        let state2 = bootstrap_home_session_in(dir.path(), &home_cwd, "test-model").unwrap();
        assert_eq!(state2.session_id, "home");
        assert_eq!(state2.session_type, SessionType::Home);

        // Third bootstrap with a different cwd migrates the existing home session cwd
        let migrated_cwd = std::path::PathBuf::from("/test/migrated_workspace");
        let state3 = bootstrap_home_session_in(dir.path(), &migrated_cwd, "test-model").unwrap();
        assert_eq!(state3.session_id, "home");
        assert_eq!(state3.cwd, "/test/migrated_workspace");

        let reloaded = session_persistence::load_session_state(dir.path(), "home").unwrap();
        assert_eq!(reloaded.cwd, "/test/migrated_workspace");
    }

    #[test]
    fn test_orchestrator_prompt_injected_only_in_home() {
        let base = "You are a helpful assistant.";

        // Session "home" receives the dual-persona orchestrator prompt
        let home_prompt = resolve_append_prompt(Some(base), "home").unwrap();
        assert!(home_prompt.contains("Home Base HQ: Personal Assistant & Engineering Director"));
        assert!(home_prompt.contains("Role 1: Trusted Personal Assistant (Direct Execution)"));
        assert!(home_prompt
            .contains("Role 2: Engineering Director & Fleet Orchestrator (Strict Delegation)"));
        assert!(home_prompt.contains("WebSearchTool"));
        assert!(home_prompt.contains("MemoryTool"));
        assert!(home_prompt.contains("UnifiedSearchTool"));
        assert!(home_prompt.contains("CronTool"));
        assert!(home_prompt.contains("TeamTool"));
        assert!(home_prompt.contains("Anti-Over-Delegation Rule"));
        assert!(home_prompt.contains("You are a helpful assistant."));

        // When base is None, "home" still receives the dual-persona prompt
        let home_none_prompt = resolve_append_prompt(None, "home").unwrap();
        assert!(
            home_none_prompt.contains("Home Base HQ: Personal Assistant & Engineering Director")
        );
        assert!(home_none_prompt.contains("Role 1: Trusted Personal Assistant"));
        assert!(home_none_prompt.contains("Role 2: Engineering Director & Fleet Orchestrator"));

        // Regular project sessions do not receive orchestrator prompt
        let proj_prompt = resolve_append_prompt(Some(base), "abcd1234-main").unwrap();
        assert!(!proj_prompt.contains("Home Base HQ: Personal Assistant & Engineering Director"));
        assert_eq!(proj_prompt, base);

        let proj_none_prompt = resolve_append_prompt(None, "abcd1234-main");
        assert!(proj_none_prompt.is_none());
    }

    #[test]
    fn test_resolve_append_prompt_with_custom_assistant_persona() {
        let dir = tempfile::tempdir().unwrap();
        let base = "System base instructions.";

        // Without ASSISTANT.md
        let prompt_without = resolve_append_prompt_in(dir.path(), Some(base), "home").unwrap();
        assert!(!prompt_without.contains("Custom Assistant Persona (ASSISTANT.md)"));

        // With ASSISTANT.md
        let assistant_file = dir.path().join("ASSISTANT.md");
        std::fs::write(
            &assistant_file,
            "You are Jarvis, speaking concisely with British humor.\nAlways address the user as Sir.",
        )
        .unwrap();

        let prompt_with = resolve_append_prompt_in(dir.path(), Some(base), "home").unwrap();
        assert!(prompt_with.contains("Home Base HQ: Personal Assistant & Engineering Director"));
        assert!(prompt_with.contains("# Custom Assistant Persona (ASSISTANT.md)"));
        assert!(prompt_with.contains("You are Jarvis, speaking concisely with British humor."));
        assert!(prompt_with.contains("Always address the user as Sir."));
        assert!(prompt_with.contains("System base instructions."));

        // In non-home session, neither Home HQ nor ASSISTANT.md is injected
        let proj_prompt = resolve_append_prompt_in(dir.path(), Some(base), "proj-123").unwrap();
        assert_eq!(proj_prompt, base);
        assert!(!proj_prompt.contains("Jarvis"));
    }
}

#[cfg(test)]
mod team_permission_tests {
    use super::*;

    use crate::config::TeamToolPermissions;
    use crate::permissions::manager::{PermissionMode, PermissionResult};

    fn teams_with(policy: TeamToolPermissions) -> crate::config::TeamsConfig {
        crate::config::TeamsConfig {
            tool_permissions: policy,
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn read_only_yields_no_bridge() {
        let (_gate, manager) = build_permission_state(&KervanConfig::default()).await;
        let bridge = build_team_permission_bridge(
            &teams_with(TeamToolPermissions::ReadOnly),
            &manager,
            &permissions::GrantedSearchDirs::default(),
            &permissions::GrantedWriteDirs::default(),
            &[],
        )
        .await;
        assert!(
            bridge.is_none(),
            "read_only must keep the fail-closed default"
        );
    }

    #[tokio::test]
    async fn inherit_shares_the_live_rules_and_is_not_interactive() {
        let (_gate, manager) = build_permission_state(&KervanConfig::default()).await;
        let bridge = build_team_permission_bridge(
            &teams_with(TeamToolPermissions::Inherit),
            &manager,
            &permissions::GrantedSearchDirs::default(),
            &permissions::GrantedWriteDirs::default(),
            &[],
        )
        .await
        .expect("inherit must resolve a bridge");

        assert!(!bridge.interactive);
        // Shared rule context (a derived headless child, not the same
        // manager instance): a rule added to the daemon's manager (e.g. an
        // interactive AllowAlways grant) reaches sub-agents without a
        // restart.
        manager
            .write()
            .await
            .add_allow_always_rule("user", "Bash", None);
        assert_eq!(
            bridge.manager.read().await.check_permission("Bash", None),
            PermissionResult::Allow
        );
    }

    // --- Headless toolbelt seeding (issue #164) ---

    #[tokio::test]
    async fn inherit_seeds_declared_mailbox_toolbelt_headless_only() {
        let (_gate, manager) = build_permission_state(&KervanConfig::default()).await;
        let bridge = build_team_permission_bridge(
            &teams_with(TeamToolPermissions::Inherit),
            &manager,
            &permissions::GrantedSearchDirs::default(),
            &permissions::GrantedWriteDirs::default(),
            &["mailbox".to_string()],
        )
        .await
        .expect("inherit must resolve a bridge");

        let send_input = r#"{"action":"send","to":"self","body":"status_ping"}"#;
        // The mandated send leg resolves to Allow — no Ask, so the headless
        // executor no longer fails closed on the harness toolbelt.
        assert_eq!(
            bridge
                .manager
                .read()
                .await
                .check_permission("mailbox", Some(send_input)),
            PermissionResult::Allow
        );
        // Case-insensitive whole-tool coverage.
        assert_eq!(
            bridge
                .manager
                .read()
                .await
                .check_permission("Mailbox", None),
            PermissionResult::Allow
        );

        // The interactive session's manager does NOT carry the seed: it
        // still prompts for mailbox (headless-only scoping).
        assert!(matches!(
            manager
                .read()
                .await
                .check_permission("mailbox", Some(send_input)),
            PermissionResult::Ask { .. }
        ));
        // Runtime-only seed: never persisted with the context.
        assert!(manager
            .read()
            .await
            .get_context()
            .always_allow_rules
            .is_empty());
    }

    #[tokio::test]
    async fn inherit_without_declaration_keeps_mailbox_fail_closed() {
        let (_gate, manager) = build_permission_state(&KervanConfig::default()).await;
        // Empty declaration (fixture loop disabled or no toolbelt entries).
        let bridge = build_team_permission_bridge(
            &teams_with(TeamToolPermissions::Inherit),
            &manager,
            &permissions::GrantedSearchDirs::default(),
            &permissions::GrantedWriteDirs::default(),
            &[],
        )
        .await
        .expect("inherit must resolve a bridge");

        // Uncovered Ask → the headless executor still fails closed.
        assert!(matches!(
            bridge
                .manager
                .read()
                .await
                .check_permission("mailbox", None),
            PermissionResult::Ask { .. }
        ));
    }

    #[tokio::test]
    async fn deny_rule_beats_the_headless_toolbelt_seed() {
        let mut cfg = KervanConfig::default();
        cfg.extra.insert(
            "permissions".to_string(),
            serde_json::json!({
                "always_deny_rules": {
                    "system": [{"tool_name": "mailbox", "rule_content": null}]
                }
            }),
        );
        let (_gate, manager) = build_permission_state(&cfg).await;
        let bridge = build_team_permission_bridge(
            &teams_with(TeamToolPermissions::Inherit),
            &manager,
            &permissions::GrantedSearchDirs::default(),
            &permissions::GrantedWriteDirs::default(),
            &["mailbox".to_string()],
        )
        .await
        .expect("inherit must resolve a bridge");

        // Deny rules stay authoritative over the runtime seed.
        assert!(matches!(
            bridge
                .manager
                .read()
                .await
                .check_permission("mailbox", None),
            PermissionResult::Deny { .. }
        ));
    }

    #[tokio::test]
    async fn toolbelt_names_outside_the_safe_list_gain_nothing() {
        let (_gate, manager) = build_permission_state(&KervanConfig::default()).await;
        let bridge = build_team_permission_bridge(
            &teams_with(TeamToolPermissions::Inherit),
            &manager,
            &permissions::GrantedSearchDirs::default(),
            &permissions::GrantedWriteDirs::default(),
            &["Bash".to_string(), "FileWrite".to_string()],
        )
        .await
        .expect("inherit must resolve a bridge");

        // Only headless-safe tools may be seeded: Bash/FileWrite stay gated.
        assert!(matches!(
            bridge
                .manager
                .read()
                .await
                .check_permission("Bash", Some("rm -rf /")),
            PermissionResult::Ask { .. }
        ));
        assert!(matches!(
            bridge
                .manager
                .read()
                .await
                .check_permission("FileWrite", None),
            PermissionResult::Ask { .. }
        ));
    }

    #[tokio::test]
    async fn bypass_snapshots_context_and_never_touches_the_main_mode() {
        let mut cfg = KervanConfig::default();
        cfg.extra.insert(
            "permissions".to_string(),
            serde_json::json!({
                "always_deny_rules": {
                    "system": [{"tool_name": "Bash", "rule_content": null}]
                }
            }),
        );
        let (_gate, manager) = build_permission_state(&cfg).await;
        let bridge = build_team_permission_bridge(
            &teams_with(TeamToolPermissions::Bypass),
            &manager,
            &permissions::GrantedSearchDirs::default(),
            &permissions::GrantedWriteDirs::default(),
            &[],
        )
        .await
        .expect("bypass must resolve a bridge");

        assert!(!bridge.interactive);
        // NOT the shared manager: flipping the mode must not leak into the
        // interactive main session.
        assert!(!Arc::ptr_eq(&bridge.manager, &manager));

        // Deny rules survive the snapshot; everything else is allowed.
        assert!(matches!(
            bridge.manager.read().await.check_permission("Bash", None),
            PermissionResult::Deny { .. }
        ));
        assert_eq!(
            bridge
                .manager
                .read()
                .await
                .check_permission("FileWrite", None),
            PermissionResult::Allow
        );

        // The daemon's own manager keeps Default mode with the deny rule.
        let main_ctx = manager.read().await.get_context();
        assert_eq!(main_ctx.mode, PermissionMode::Default);
        assert!(matches!(
            manager.read().await.check_permission("Bash", None),
            PermissionResult::Deny { .. }
        ));
        assert!(matches!(
            manager.read().await.check_permission("FileWrite", None),
            PermissionResult::Ask { .. }
        ));
    }

    /// #1097: the production Bypass snapshot must inherit the daemon
    /// manager's armed state-root protection — a snapshot built purely
    /// from the rule context carries `state_root_protected: None` and
    /// would let team sub-agents rewrite the state-root instruction and
    /// config files (the persistence channel the step-0 deny closes).
    /// Pins the `build_team_permission_bridge` construction path (not a
    /// mode flip on an armed manager): an armed parent manager, a Bypass
    /// bridge, protected files denied, ordinary project files still
    /// allowed under bypass.
    #[tokio::test]
    async fn bypass_bridge_inherits_state_root_write_protection() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join(".kervan");
        let (_gate, manager) = build_permission_state(&KervanConfig::default()).await;
        manager
            .write()
            .await
            .enable_state_root_write_protection(root.clone());
        let bridge = build_team_permission_bridge(
            &teams_with(TeamToolPermissions::Bypass),
            &manager,
            &permissions::GrantedSearchDirs::default(),
            &permissions::GrantedWriteDirs::default(),
            &[],
        )
        .await
        .expect("bypass must resolve a bridge");

        let guard = bridge.manager.read().await;
        for protected in [root.join("config.json"), root.join("AGENTS.md")] {
            let input = serde_json::json!({
                "file_path": protected.to_string_lossy(),
                "content": "x"
            })
            .to_string();
            assert!(
                matches!(
                    guard.check_permission("FileWrite", Some(&input)),
                    PermissionResult::Deny { .. }
                ),
                "FileWrite to {} must be denied under the bypass bridge",
                protected.display()
            );
            assert!(
                matches!(
                    guard.check_permission("FileEdit", Some(&input)),
                    PermissionResult::Deny { .. }
                ),
                "FileEdit to {} must be denied under the bypass bridge",
                protected.display()
            );
        }
        // Ordinary project files stay allowed under bypass: the
        // protection is anchored to the state root, not a basename ban.
        let ordinary = serde_json::json!({
            "file_path": dir.path().join("project/AGENTS.md").to_string_lossy(),
            "content": "x"
        })
        .to_string();
        assert_eq!(
            guard.check_permission("FileWrite", Some(&ordinary)),
            PermissionResult::Allow
        );
    }

    #[tokio::test]
    async fn permission_state_seeds_rules_from_config_extra() {
        let mut cfg = KervanConfig::default();
        cfg.extra.insert(
            "permissions".to_string(),
            serde_json::json!({
                "always_allow_rules": {
                    "user": [{"tool_name": "Bash", "rule_content": "git *"}]
                },
                "ask_timeout_secs": 42
            }),
        );
        let (_gate, manager) = build_permission_state(&cfg).await;
        let ctx = manager.read().await.get_context();
        assert_eq!(ctx.ask_timeout_secs, 42);
        assert_eq!(
            manager
                .read()
                .await
                .check_permission("Bash", Some("git push")),
            PermissionResult::Allow
        );
    }

    #[test]
    fn test_parse_cli_options_parses_config_model_profile_flags() {
        let args = vec![
            "kervan-core".to_string(),
            "--config".to_string(),
            "/etc/kervan/custom.json".to_string(),
            "--model".to_string(),
            "claude-3-opus-20240229".to_string(),
            "--profile".to_string(),
            "production".to_string(),
        ];
        let action = parse_cli_options(&args).unwrap();
        let opts = match action {
            CliAction::Run(o) => o,
            _ => panic!("expected CliAction::Run"),
        };
        assert_eq!(
            opts.config_path,
            Some(PathBuf::from("/etc/kervan/custom.json"))
        );
        assert_eq!(opts.cli_model, Some("claude-3-opus-20240229".to_string()));
        assert_eq!(opts.cli_profile, Some("production".to_string()));
    }

    #[test]
    fn test_parse_cli_options_equals_syntax() {
        let args = vec![
            "kervan-core".to_string(),
            "--config=/tmp/custom.json".to_string(),
            "--model=gpt-4o".to_string(),
            "--profile=fast".to_string(),
        ];
        let action = parse_cli_options(&args).unwrap();
        let opts = match action {
            CliAction::Run(o) => o,
            _ => panic!("expected CliAction::Run"),
        };
        assert_eq!(opts.config_path, Some(PathBuf::from("/tmp/custom.json")));
        assert_eq!(opts.cli_model, Some("gpt-4o".to_string()));
        assert_eq!(opts.cli_profile, Some("fast".to_string()));
    }

    #[test]
    fn test_parse_cli_options_unknown_flag_errors() {
        let args = vec!["kervan-core".to_string(), "--recon".to_string()];
        let err = parse_cli_options(&args).unwrap_err();
        assert!(err.to_string().contains("unrecognized argument '--recon'"));
    }

    #[test]
    fn test_parse_cli_options_unknown_subcommand_errors() {
        let args = vec!["kervan-core".to_string(), "unknown_sub".to_string()];
        let err = parse_cli_options(&args).unwrap_err();
        assert!(err
            .to_string()
            .contains("unrecognized argument 'unknown_sub'"));
    }

    #[test]
    fn test_parse_cli_options_version_and_help() {
        let v1 = parse_cli_options(&["kervan-core".to_string(), "--version".to_string()]).unwrap();
        assert!(matches!(v1, CliAction::Version));
        let v2 = parse_cli_options(&["kervan-core".to_string(), "-V".to_string()]).unwrap();
        assert!(matches!(v2, CliAction::Version));
        let h1 = parse_cli_options(&["kervan-core".to_string(), "--help".to_string()]).unwrap();
        assert!(matches!(h1, CliAction::Help));
        let h2 = parse_cli_options(&["kervan-core".to_string(), "-h".to_string()]).unwrap();
        assert!(matches!(h2, CliAction::Help));
    }
}

#[cfg(test)]
mod team_guidance_prompt_tests {
    use super::{build_team_guidance_prompt, DOMAIN_SKILL_HINTS};

    /// All first-party companion skills resolved for the session — the
    /// "everything shipped" shape the wording was authored against.
    fn all_domain_skills() -> Vec<String> {
        DOMAIN_SKILL_HINTS
            .iter()
            .map(|(name, _)| (*name).to_string())
            .collect()
    }

    #[test]
    fn fleet_bullet_matches_runtime_dispatch_truth() {
        let prompt = build_team_guidance_prompt(&all_domain_skills());
        // #77 landed the stream 0x05 transport: the rubric must advertise the
        // real fail-loud routing and the explicit `fallback_local` opt-in.
        assert!(prompt.contains("fallback_local: true"));
        assert!(prompt.contains("Routing fails loudly"));
        // The Consent Gate is not consulted by the team-dispatch path, and the
        // Federated Meta-Tool proxy is not registered in production — the
        // prompt must not advertise either as an active control.
        assert!(!prompt.contains("Federated Meta-Tools"));
        assert!(!prompt.contains("Consent Gate approval"));
    }

    /// Post-#219 alignment pass: the CAS/catalog wave (#180/#208/#210/#214 +
    /// resumable re-publish) must stay advertised in the rubric. Both ways
    /// pinned — each key phrase is REQUIRED to appear and must never drift.
    #[test]
    fn cas_catalog_bullets_match_runtime_deliverable_truth() {
        let prompt = build_team_guidance_prompt(&all_domain_skills());
        // Deliverables manifest → CAS-verified publication + registration.
        assert!(
            prompt.contains("Declare `deliverables: [\"rel/path\"]`"),
            "the deliverables-manifest bullet must keep its exact invocation shape"
        );
        assert!(prompt.contains("CAS-verified publication + catalog registration"));
        assert!(prompt.contains("sha-anchored and fleet-discoverable via find-by-sha"));
        // Harvest ownership: the harvester writes output_file, never the agent.
        assert!(prompt.contains("NEVER self-author your assigned `output_file` path"));
        assert!(prompt.contains("the harvester writes it from your final message"));
        assert!(prompt.contains("an `ArtifactConflict` warning"));
        // Sha-anchored queries: immutable-bytes staleness exemption.
        assert!(prompt.contains("queryable by content_sha256"));
        assert!(prompt.contains("never go stale-by-content"));
        // Since #223 the sha lookup is also exposed on the CatalogTool
        // surface: the bullet must keep advertising the exact tool-call form.
        assert!(
            prompt.contains("`CatalogTool(action: \"search\", content_sha256: \"<sha256-hex>\")`"),
            "the sha-anchored bullet must keep its CatalogTool invocation shape"
        );
        // The fleet-routing bullet must keep listing the deliverables
        // field alongside node_affinity / required_capabilities, and since
        // #222 it must cover BOTH routes: the team DAG spec AND the inline
        // TeamTool agents list.
        assert!(prompt.contains(
            "and — in the team DAG spec or the inline `TeamTool` agents list — `deliverables`"
        ));
        // The manifest bullet must advertise every route that threads the
        // field (spec file, team object, inline TeamTool agents entries).
        assert!(
            prompt.contains("the `kervan-team` team spec, the `teamSpawnAndRun` team object, or inline `TeamTool` agents entries"),
            "the deliverables-manifest bullet must cover spec, team-object, and inline routes"
        );
        assert!(
            !prompt.contains("on team DAG-spec agents ("),
            "the spec-only restriction must stay lifted"
        );
    }

    /// #372, branch A — the domain-skills bullet names ONLY the companion
    /// skills that resolved this session, in the fixed hint order.
    #[test]
    fn domain_skills_bullet_names_only_resolved_skills() {
        let resolved = vec![
            "fleet-mesh".to_string(),
            "team-orchestration".to_string(),
            // A resolved skill outside the hint table: advertised by the
            // catalog, never hand-waved at in the rubric.
            "user-authored-skill".to_string(),
        ];
        let prompt = build_team_guidance_prompt(&resolved);

        assert!(
            prompt.contains("**Domain Skills & Modular Guidelines:**"),
            "the bullet must appear when a companion skill resolved"
        );
        assert!(
            prompt.contains("`Skill(skill: \"team-orchestration\")` for multi-stage DAGs"),
            "a resolved companion skill keeps its hand-written phrasing: {prompt}"
        );
        assert!(
            prompt.contains(
                "or `Skill(skill: \"fleet-mesh\")` for distributed multi-host fleet operations."
            ),
            "the last hint is joined with 'or' and terminates the bullet"
        );
        // Hints that did NOT resolve must not be name-dropped.
        assert!(!prompt.contains("team-worktrees"));
        assert!(!prompt.contains("catalog-lineage"));
        assert!(!prompt.contains("user-authored-skill"));
    }

    /// #372, branch B — nothing resolved (the Windows install that shipped no
    /// bundled skills): the bullet is omitted entirely instead of dangling
    /// `Skill(skill: ...)` references, and the rest of the rubric is untouched.
    #[test]
    fn domain_skills_bullet_absent_when_nothing_resolved() {
        for resolved in [
            Vec::new(),
            vec!["some-unrelated-skill".to_string()],
            // A near-miss must not match: the filter is exact-name.
            vec!["team-orchestration-extra".to_string()],
        ] {
            let prompt = build_team_guidance_prompt(&resolved);
            assert!(
                !prompt.contains("Domain Skills"),
                "no bullet when nothing resolved: {resolved:?}"
            );
            assert!(
                !prompt.contains("Skill(skill:"),
                "no dangling Skill reference: {resolved:?}"
            );
            // The unconditional part of the rubric is unaffected.
            assert!(prompt.contains("# Autonomous Teams & Sub-Agent Orchestration"));
            assert!(prompt.contains("fallback_local: true"));
            assert!(prompt.contains("Dynamic Tool Discovery"));
            assert!(!prompt.ends_with('\n'));
        }
    }
}

#[cfg(test)]
mod startup_warning_tests {
    //! Stays beside the startup-private helpers it exercises; the
    //! trust-gate suite itself lives in trust_gate.rs.

    use super::*;

    #[test]
    fn missing_key_warning_names_init_config_and_env() {
        // No clause echoes the hint: its name is credential-shaped, so printing
        // it is cleartext logging (CodeQL rust/cleartext-logging).
        let anthropic = missing_api_key_warning("glm52", "anthropic");
        for needle in "kervan init|model_profiles.glm52.api_key|ANTHROPIC_API_KEY".split('|') {
            assert!(anthropic.contains(needle), "hint must name {needle}");
        }
        let openai = missing_api_key_warning("primary", "openai");
        assert!(openai.contains("OPENAI_API_KEY"), "openai pins the env var");
        assert!(
            !openai.contains("ANTHROPIC_API_KEY"),
            "must not name the anthropic var"
        );
    }
}

#[cfg(test)]
mod skill_tool_registration_tests {
    //! #332: registration decisions for the Skill tool live in the pure
    //! helper [`skill_tool_for_registry`], so both branches — omit when nothing
    //! is discoverable, enum-constrain when something is — are pinned here
    //! without standing up the full registry. Hermetic: no discovery runs, the
    //! name list is injected and the (#329) trust cell is seeded with
    //! `TrustGateConfig::default()`, which is shadow mode.

    use super::*;
    use tools::Tool;

    /// #329: the registry helper takes the shared swappable trust cell, so the
    /// tests seed a one-off cell exactly as the daemon's startup does.
    fn shadow_cell() -> tools::builtins::SkillTrustCell {
        tools::builtins::trust_cell(Some(engine::trust::TrustGateConfig::default()))
    }

    /// #334: the registry helper also takes the shared activated-skill-dir
    /// cell; seed an empty one exactly as `main` does at startup.
    fn script_dirs() -> tools::builtins::SkillScriptDirs {
        tools::builtins::script_dirs_cell()
    }

    /// #332 (a): zero discoverable skills ⇒ the Skill tool is NOT registered.
    /// Pre-#332 it was pushed unconditionally, so every request carried a tool
    /// whose parameters could not match anything on this workspace.
    #[test]
    fn no_discoverable_skills_omits_the_skill_tool() {
        let cell = shadow_cell();
        let dirs = script_dirs();
        let tool = skill_tool_for_registry("/tmp", &[], &cell, &dirs);
        assert!(
            tool.is_none(),
            "an empty discovery result must not register the Skill tool"
        );
    }

    /// #332 (b): discovered names become the `skill` parameter's schema
    /// `enum` — exactly those names plus the `__list__` meta-command — so a
    /// hallucinated skill name is unrepresentable in the tool call instead of
    /// costing a round trip on the not-found envelope.
    #[test]
    fn discovered_names_become_the_skill_parameter_enum() {
        let names = vec!["alpha".to_string(), "beta".to_string()];
        let cell = shadow_cell();
        let dirs = script_dirs();
        let tool = skill_tool_for_registry("/tmp", &names, &cell, &dirs)
            .expect("non-empty discovery result ⇒ Skill tool registered");

        let schema = tool.input_schema();
        assert_eq!(schema.schema_type, "object");
        assert_eq!(
            schema.required,
            Some(vec!["skill".to_string()]),
            "the parameter stays required"
        );
        let props = schema.properties.expect("properties present");
        let allowed: Vec<String> = props["skill"]["enum"]
            .as_array()
            .expect("enum array present once names are known")
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        assert_eq!(
            allowed,
            vec![
                "alpha".to_string(),
                "beta".to_string(),
                "__list__".to_string()
            ],
            "enum carries the discovered names verbatim, then the meta-command"
        );
        // The enum is closed: a name outside the discovered set is not
        // representable (the trust-gate snapshot is what populated the list).
        assert!(
            !allowed.iter().any(|n| n == "gamma"),
            "undiscovered names must not leak into the enum"
        );
        // Still a plain string property — the enum is an ADDITION.
        assert_eq!(props["skill"]["type"], "string");
        // Design decision (a) of #332: the parameter is `skill`, not the
        // `name` the issue text used; pin it so a rename cannot slip through.
        assert!(
            props.get("name").is_none(),
            "the parameter must remain `skill`: {props}"
        );
    }
}

#[cfg(test)]
mod skill_catalog_reseed_tests {
    //! #329: `config reload` / `trust add` / `trust revoke` re-seed the catalog
    //! prompt through [`reseed_skill_catalog`], which recomputes it with the
    //! same gated loaders startup used. These tests pin the accept/reject
    //! boundary of that recompute: a project-scope skill flips from hidden to
    //! advertised purely as a function of the gate.
    //!
    //! Hermetic in scope, not in roots: `build_skill_prompts` scans the real
    //! user/plugin roots too, so assertions are made on a unique fixture name
    //! only — never on skill counts or prompt shape.

    use super::*;
    use crate::engine::trust::{build_entry, TrustGateConfig, TrustGrantVia, TrustScope};

    /// Unique to this test, so a real `~/.kervan/skills` or plugin root can
    /// never accidentally satisfy (or break) the assertion.
    const FIXTURE: &str = "reseed-fixture-329";

    async fn write_project_fixture(root: &std::path::Path) {
        let dir = root.join(".kervan").join("skills").join(FIXTURE);
        tokio::fs::create_dir_all(&dir).await.unwrap();
        tokio::fs::write(
            dir.join("SKILL.md"),
            format!(
                "---\nname: {FIXTURE}\ndescription: Hermetic fixture for the #329 reseed test.\n---\n\nFixture body.\n"
            ),
        )
        .await
        .unwrap();
    }

    /// #329 acceptance criterion: after the re-seed the prompt advertises
    /// exactly the project-scope skills the (freshly reloaded) gate allows —
    /// hidden while the workspace is untrusted, visible once it is trusted.
    #[tokio::test]
    async fn reseed_advertises_project_skill_only_once_trusted() {
        let tmp = tempfile::tempdir().unwrap();
        write_project_fixture(tmp.path()).await;
        let cwd = tmp.path().to_string_lossy().into_owned();

        // Fail-closed gate, empty registry: the project-scope fixture must not
        // be advertised.
        let untrusted = TrustGateConfig {
            allow_skill_scripts: false,
            enabled: true,
            trusted_workspaces: vec![],
        };
        let (hidden, _lean) = build_skill_prompts(&cwd, false, &untrusted).await;
        assert!(
            !hidden.as_deref().unwrap_or_default().contains(FIXTURE),
            "an untrusted workspace must not advertise its project skill: {hidden:?}"
        );

        // Same recompute, now trusted (`TrustGrantVia::Config` — the path a
        // `trust add` takes): the fixture is advertised.
        let trusted = TrustGateConfig {
            allow_skill_scripts: false,
            enabled: true,
            trusted_workspaces: vec![build_entry(
                tmp.path(),
                TrustScope::ReadOnly,
                TrustGrantVia::Config,
            )],
        };
        let (shown, _lean) = build_skill_prompts(&cwd, false, &trusted).await;
        let shown = shown.expect("a trusted project skill must produce a catalog prompt");
        assert!(
            shown.contains(FIXTURE),
            "a trusted workspace must advertise its project skill: {shown}"
        );
    }
}

#[cfg(test)]
mod daemon_lifecycle_tests {
    use super::*;

    #[test]
    fn accept_backoff_escalates_then_caps() {
        assert_eq!(accept_backoff_ms(1), 10);
        assert_eq!(accept_backoff_ms(2), 20);
        assert_eq!(accept_backoff_ms(3), 40);
        assert_eq!(accept_backoff_ms(10), ACCEPT_MAX_BACKOFF_MS);
        assert_eq!(accept_backoff_ms(u32::MAX), ACCEPT_MAX_BACKOFF_MS);
    }

    #[test]
    fn seeding_knob_off_seeds_nothing_beyond_home_and_config() {
        let search: permissions::GrantedSearchDirs = Arc::new(std::sync::RwLock::new(Vec::new()));
        let write: permissions::GrantedWriteDirs = Arc::new(std::sync::RwLock::new(Vec::new()));
        // HOME unset → brand::home_opt() is None → no home root is seeded,
        // and with the scratch knob off specifically no temp root (#572:
        // no invented fallback; #1082: the knob restores the old boundary).
        seed_granted_dirs_in(None, Path::new("/tmp"), false, &search, &write, &[], &[]);
        assert!(search.read().unwrap_or_else(|e| e.into_inner()).is_empty());
        assert!(write.read().unwrap_or_else(|e| e.into_inner()).is_empty());
    }

    #[test]
    fn seeding_knob_on_grants_temp_root_write_only() {
        let search: permissions::GrantedSearchDirs = Arc::new(std::sync::RwLock::new(Vec::new()));
        let write: permissions::GrantedWriteDirs = Arc::new(std::sync::RwLock::new(Vec::new()));
        seed_granted_dirs_in(
            None,
            Path::new("/var/folders/xyz/T"),
            true,
            &search,
            &write,
            &[],
            &[],
        );
        // Write-only: the read side never gains the temp root.
        assert!(search.read().unwrap_or_else(|e| e.into_inner()).is_empty());
        assert_eq!(
            write.read().unwrap_or_else(|e| e.into_inner()).as_slice(),
            &[PathBuf::from("/var/folders/xyz/T")]
        );
    }

    #[test]
    fn seeding_uses_resolved_root_and_config_dirs() {
        let search: permissions::GrantedSearchDirs = Arc::new(std::sync::RwLock::new(Vec::new()));
        let write: permissions::GrantedWriteDirs = Arc::new(std::sync::RwLock::new(Vec::new()));
        let home = PathBuf::from("/relocated/.kervan");
        seed_granted_dirs_in(
            Some(home.clone()),
            Path::new("/tmp"),
            true,
            &search,
            &write,
            &["/extra/search".into()],
            &["/extra/write".into()],
        );
        assert_eq!(
            search.read().unwrap_or_else(|e| e.into_inner()).as_slice(),
            &[home.clone(), PathBuf::from("/extra/search")]
        );
        assert_eq!(
            write.read().unwrap_or_else(|e| e.into_inner()).as_slice(),
            &[home, PathBuf::from("/tmp"), PathBuf::from("/extra/write")]
        );
    }

    /// #1087: the shared cron/wake runner inherits the kit's headless
    /// permission bridge exactly like background tasks — with a bridge on
    /// the kit the runner config carries it (non-interactive, same
    /// manager); a `read_only` kit without one stays permission-less.
    #[test]
    fn headless_runner_config_inherits_kit_permission_bridge() {
        let api_client = Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
            api_key: "test-key".to_string(),
            base_url: None,
            max_retries: None,
            api_path: None,
        }));
        let build = |kit: &engine::kit::HeadlessEngineKit| {
            headless_runner_config(
                PathBuf::from("/tmp"),
                vec![],
                Arc::clone(&api_client),
                "test-model".to_string(),
                ThinkingConfig::Disabled,
                None,
                "cron-test".to_string(),
                "cron",
                kit,
                CRON_MAX_TURNS,
                CRON_MAX_BUDGET_USD,
            )
        };

        // Default (read_only) kit: no bridge — permission-less as before.
        let bare = engine::kit::HeadlessEngineKit::for_test();
        assert!(bare.permission.is_none(), "test kit ships without a bridge");
        let config = build(&bare);
        assert!(
            config.services.permission.is_none(),
            "a bridge-less kit stays permission-less in the cron/wake runner"
        );

        // Inherit/bypass kit: the bridge flows through, non-interactive.
        let manager = Arc::new(tokio::sync::RwLock::new(
            permissions::manager::PermissionManager::new(Default::default()),
        ));
        let mut kit = engine::kit::HeadlessEngineKit::for_test();
        kit.permission = Some(permissions::PermissionBridge::headless(
            Arc::clone(&manager),
            Arc::new(std::sync::RwLock::new(Vec::new())),
            Arc::new(std::sync::RwLock::new(Vec::new())),
        ));
        let config = build(&kit);
        let carried = config
            .services
            .permission
            .expect("kit bridge must flow into the cron/wake runner");
        assert!(
            !carried.interactive,
            "headless bridge stays non-interactive"
        );
        assert!(Arc::ptr_eq(&carried.manager, &manager), "same manager");
    }
}

#[cfg(test)]
#[path = "startup_seed_admission_tests.rs"]
mod seed_admission_tests;
