//! Daemon startup phases.
//!
//! Each free function here is the verbatim body of one coherent startup phase
//! formerly inlined in [`main`], in original order: CLI parsing, socket setup,
//! config/API-client construction, engine tool building, prompt/memory loading,
//! session-id resolution, shared-state assembly, background schedulers, and
//! the accept loop.

#![allow(clippy::too_many_arguments)]

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// How often the accept loop re-checks the shutdown flag while no client is
/// connecting.
const SHUTDOWN_CHECK_INTERVAL_MS: u64 = 500;

use kervan_core::{api, config, engine, ipc, permissions, state, tools};

use api::client::ApiClientConfig;
use api::unified::UnifiedClient;
use config::KervanConfig;
use engine::query_engine::{
    EngineEvent, QueryEngine, QueryEngineConfig, QueryStatus, ThinkingConfig, EMPTY_USAGE,
};
use engine::task_manager::TaskManager;
use ipc::server::IpcServer;
use permissions::gate::PermissionGate;
use state::manager::{CoreState, StateManager};
use tools::builtins::{
    BashTool, CronTool, FileEditTool, FileReadTool, FileWriteTool, ImageEditTool, ImageGenTool,
    MemorySearchTool, MemoryTool, NotebookEditTool, ProjectNoteTool, ProjectTool, TaskTool,
    TeamTool, TodoWriteTool, ToolSearchTool, WakeTool, WebFetchTool, WebSearchTool,
};

use crate::{resolve_daemon_socket, SharedState};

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
                    eprintln!("[sandbox] Using Bubblewrap (bwrap) isolation");
                    SandboxBackend::Bubblewrap
                }
                "docker" => {
                    eprintln!("[sandbox] Using Docker container isolation");
                    SandboxBackend::Docker {
                        image: std::env::var("KERVAN_SANDBOX_IMAGE")
                            .unwrap_or_else(|_| "kervan-sandbox:latest".into()),
                    }
                }
                "none" | "off" => {
                    eprintln!("[sandbox] Sandbox disabled (direct execution)");
                    SandboxBackend::None
                }
                _ => unreachable!("sandbox mode validated before parsing"),
            };
            let mut cfg = SandboxConfig {
                backend,
                ..SandboxConfig::default()
            };
            cfg.rw_mounts.push(cwd_str.clone());
            let home = std::env::var("HOME").unwrap_or_else(|_| "/root".to_string());
            let kervan_dir = format!("{}/.kervan", home);
            if std::path::Path::new(&kervan_dir).exists() {
                cfg.rw_mounts.push(kervan_dir);
            }
            cfg.rw_mounts.push("/tmp".to_string());
            cfg.workdir = Some(cwd_str.clone());
            Some(Arc::new(cfg))
        }
        Some(None) => {
            eprintln!("[sandbox] No mode specified, auto-detecting...");
            let mut cfg = engine::sandbox::SandboxConfig::auto_detect();
            cfg.rw_mounts.push(cwd_str.clone());
            let home = std::env::var("HOME").unwrap_or_else(|_| "/root".to_string());
            let kervan_dir = format!("{}/.kervan", home);
            if std::path::Path::new(&kervan_dir).exists() {
                cfg.rw_mounts.push(kervan_dir);
            }
            cfg.rw_mounts.push("/tmp".to_string());
            cfg.workdir = Some(cwd_str.clone());
            eprintln!("[sandbox] Auto-detected: {}", cfg.description());
            Some(Arc::new(cfg))
        }
        None => None,
    };

    if let Some(ref cfg) = sandbox_config {
        if let Some(err) = cfg.validate() {
            return Err(format!("Sandbox configuration invalid: {}", err).into());
        } else {
            eprintln!("[sandbox] ✓ Sandbox ready: {}", cfg.description());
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
    // Create socket: prefer fixed machine-level path (P3-1c), fall back to cwd-hash
    let socket_path = resolve_daemon_socket(cwd_str);

    // IpcServer::bind probes and removes stale sockets, avoiding a
    // check-then-delete race during daemon startup.
    let server = IpcServer::bind(&socket_path).await?;

    // Output socket path for clients to find
    println!("SOCKET:{}", socket_path.display());
    use std::io::Write;
    std::io::stdout().flush()?;

    // In daemon mode, close stdout/stderr after emitting socket path
    // so broken pipes from the launching CLI can't affect us
    if is_daemon {
        let log_path = socket_path.with_extension("log");
        // Named `_log_file` because the binding is consumed only by the unix
        // fd redirect below; on other platforms the open is a no-op handle.
        let _log_file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .ok();

        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            if let Some(ref f) = _log_file {
                unsafe {
                    libc::dup2(f.as_raw_fd(), 2); // stderr → log
                }
            } else {
                // Init-time: /dev/null is guaranteed to exist on unix targets;
                // failure here means the fd table is exhausted — aborting startup
                // is the correct behavior, hence unwrap is intentional.
                let devnull = std::fs::File::open("/dev/null")
                    .expect("/dev/null must be openable at startup");
                unsafe {
                    libc::dup2(devnull.as_raw_fd(), 2);
                }
            }
            let devnull =
                std::fs::File::open("/dev/null").expect("/dev/null must be openable at startup");
            unsafe {
                libc::dup2(devnull.as_raw_fd(), 1); // stdout → /dev/null
            }
        }

        eprintln!(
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
    // The executor reads the tool-output cap through this process-wide
    // accessor (it has no config handle at the truncation sites).
    config::init_tool_output_threshold(kervan_config.tool_output_threshold_chars);
    // Same pattern for the Bash timeout ceiling and the parallel-tool cap:
    // both are enforced deep inside tools that carry no config handle.
    config::init_bash_max_timeout_ms(kervan_config.bash_max_timeout_ms);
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
            eprintln!(
                "{}",
                missing_api_key_warning(primary_profile_name, &primary_profile.api_type)
            );
        }
        match primary_profile.api_type.as_str() {
            "openai" => {
                eprintln!(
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
                eprintln!(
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

/// Build the daemon's live tool registry: builtin head, MCP buckets
/// published by the connection manager, and the pinned tail (AgentTool with
/// the registry view, ToolSearchTool last). Consumers snapshot per unit of
/// work, so later MCP catalog refreshes are observed without a restart.
#[allow(clippy::too_many_arguments)]
pub(super) async fn build_engine_registry(
    cwd_str: &str,
    sandbox_config: &Option<Arc<engine::sandbox::SandboxConfig>>,
    api_client: &Arc<UnifiedClient>,
    evolution_engine: &Arc<engine::evolution::EvolutionEngine>,
    kit: &engine::kit::HeadlessEngineKit,
    memory_store: &Arc<engine::memory::MemoryStore>,
    mcp_manager: &Arc<kervan_core::mcp::ConnectionManager>,
    kervan_config: &crate::config::KervanConfig,
    granted_search_dirs: &permissions::GrantedSearchDirs,
    granted_write_dirs: &permissions::GrantedWriteDirs,
) -> (tools::registry::ToolRegistryHandle, Arc<TaskManager>) {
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
        // search tool and the IPC control plane.
        Arc::new(MemoryTool::new(Arc::clone(memory_store))),
        Arc::new(MemorySearchTool::new(Arc::clone(memory_store))),
        Arc::new(ProjectNoteTool::new()),
        // 24B: agent-facing mesh mailbox (send/inbox/reply) — late-bound via
        // MeshHandleSet so handle binding order never matters.
        Arc::new(tools::builtins::MailboxTool::new(kit.mesh.clone())),
        Arc::new(tools::builtins::SkillTool::new(PathBuf::from(cwd_str))),
        Arc::new(tools::builtins::EvolveTool::new(Arc::clone(
            evolution_engine,
        ))),
    ];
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
    );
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
        eprintln!("MCP tools registered: {published}");
    }

    let task_manager = Arc::new(
        TaskManager::with_registry(Arc::clone(api_client), registry.clone(), kit.clone())
            .with_wake(kit.wake.clone()),
    );

    // 24C: the telemetry emit knob (teams.telemetry.emit) flows into each
    // TeamExecutor via TeamTool's with_teams_config + the IPC team path
    // reading shared.kervan_config — no process-global seed needed here.

    registry.install_tail(vec![
        Arc::new(
            TeamTool::new_with_registry(Arc::clone(api_client), registry.clone(), kit.clone())
                .with_teams_config(kervan_config.teams.clone()),
        ),
        Arc::new(TaskTool::new(Arc::clone(&task_manager))),
        Arc::new(ToolSearchTool::with_registry(registry.clone())),
    ]);
    eprintln!("Total tools registered: {}", registry.len());

    (registry, task_manager)
}

/// Team orchestration and sub-agent delegation decision rubric for the system prompt.
///
/// Remote-dispatch truth to keep this text pinned to: #77 landed the stream
/// 0x05 transport (production `MeshToolDispatcher` outbound, `MeshWorker`
/// sandbox inbound), so remote execution is live whenever the mesh is enabled;
/// affinity/capability misses fail loudly and `fallback_local: true` is the
/// only opt-in for local execution. See `engine/team/remote_dispatch.rs`.
pub(super) fn build_team_guidance_prompt() -> String {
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
     - **Self-Improvement & Rules:** Use `Evolve(operation: \"create_skill\"|\"improve_skill\")` to distill reusable workflows into skills, `ProjectNoteTool(note: \"...\")` to preserve project conventions in `KERVAN.md`, and `TodoWriteTool` for complex multi-phase task tracking.\n\
     - **Dynamic Tool Discovery:** Use `ToolSearchTool(query: \"...\")` to discover available built-in or MCP tools on demand.\n\
     - **Distributed Fleet & Remote Node Affinity:** In multi-host meshes, sub-agents can declare `node_affinity` (e.g. `node_affinity: \"gpu-server-01\"`), `required_capabilities` (e.g. `required_capabilities: [\"cuda\", \"docker\"]`), and — in the team DAG spec or the inline `TeamTool` agents list — `deliverables` (relative paths published into the executing node's CAS store and returned as a verified manifest) to route specialized tasks to connected mesh peers. A routed sub-agent executes in an ephemeral sandbox worktree on the peer host, and its results come back Ed25519-attestation verified and tagged `locality: \"remote\"`. Routing fails loudly when no connected peer matches (or the mesh transport is unavailable); set `fallback_local: true` to explicitly allow local execution when the peer cannot be resolved.\n\
     - **Domain Skills & Modular Guidelines:** For detailed execution workflows, load the focused companion skills: `Skill(skill: \"team-orchestration\")` for multi-stage DAGs, `Skill(skill: \"team-worktrees\")` for git worktree isolation, `Skill(skill: \"catalog-lineage\")` for deliverable freshness and W3C PROV staleness diagnosis, or `Skill(skill: \"fleet-mesh\")` for distributed multi-host fleet operations."
        .to_string()
}

/// Load skill prompt and the user profile; combine them into the
/// append_system_prompt fragment. Long-term memory is deliberately NOT part
/// of this frozen string — the engine rebuilds the memory fragment per query
/// (QueryEngineConfig.memory_store) so mid-session MemoryTool writes reach
/// the model without a restart. Returns (combined prompt, lean sub-agent
/// prompt, memory store, profile manager).
pub(super) async fn load_prompts_and_memory(
    cwd_str: &str,
    teams_enabled: bool,
) -> (
    Option<String>,
    Option<String>,
    Arc<engine::memory::MemoryStore>,
    Arc<engine::user_profile::UserProfileManager>,
) {
    // Load skill content for system prompt injection
    let skill_prompt =
        kervan_core::discovery::skills::load_skills_for_prompt(std::path::Path::new(cwd_str)).await;
    if let Some(ref sp) = skill_prompt {
        eprintln!("Loaded skills into system prompt ({} chars)", sp.len());
    }

    // Lean names-only variant for team sub-agents (#141) — see the lean
    // combine block below.
    let lean_skill_prompt =
        kervan_core::discovery::skills::load_skills_for_prompt_lean(std::path::Path::new(cwd_str))
            .await;

    // Load long-term memory (injected live per query — see QueryEngineConfig)
    let memory_store = Arc::new(engine::memory::MemoryStore::load());

    // Load the persistent user profile (~/.kervan/USER.md)
    let profile_manager = Arc::new(engine::user_profile::UserProfileManager::new());
    let profile_prompt = profile_manager.build_prompt_fragment();
    if let Some(ref pp) = profile_prompt {
        eprintln!(
            "Loaded user profile into system prompt ({} chars)",
            pp.len()
        );
    }

    // Lean variant for team sub-agents: names-only skill list + profile,
    // WITHOUT the team-orchestration guidance. Sub-agents are leaf
    // executors (they cannot delegate), so the guidance is inherited dead
    // weight for them; executor.rs selects this via kit.lean_subagent_context
    // / select_subagent_append_prompt.
    let lean_append_prompt = {
        let mut parts = Vec::new();
        if let Some(sp) = lean_skill_prompt {
            parts.push(sp);
        }
        if let Some(pp) = profile_prompt.clone() {
            parts.push(pp);
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join("\n\n"))
        }
    };

    // Combine skill + profile + team guidance into append_system_prompt (memory rides in
    // live per query)
    let combined_append_prompt = {
        let mut parts = Vec::new();
        if let Some(sp) = skill_prompt {
            parts.push(sp);
        }
        if let Some(pp) = profile_prompt {
            parts.push(pp);
        }
        if teams_enabled {
            parts.push(build_team_guidance_prompt());
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join("\n\n"))
        }
    };

    (
        combined_append_prompt,
        lean_append_prompt,
        memory_store,
        profile_manager,
    )
}

/// Stable per-project session id for the daemon's main engine:
/// `{cwd_hash}-main`.  Deterministic, so it needs no scanning and never
/// adopts a client surface's session (see docs/INTERNALS.md); a legacy
/// 8-char-hash `-main` session is migrated forward on boot.
pub(super) fn resolve_session_id(cwd_str: &str) -> String {
    resolve_session_id_in(
        &engine::session_persistence::default_sessions_dir(),
        cwd_str,
    )
}

/// Directory-injectable variant of [`resolve_session_id`] (test seam).
fn resolve_session_id_in(sessions_dir: &std::path::Path, cwd_str: &str) -> String {
    let cwd_key = crate::cwd_hash(cwd_str);
    let session_id = format!("{}-main", cwd_key);
    let legacy_id = format!("{}-main", crate::legacy_cwd_hash(cwd_str));
    // No-op unless a legacy main session actually exists.
    if let Err(error) = engine::session_persistence::migrate_legacy_session(
        sessions_dir,
        &legacy_id,
        &session_id,
        cwd_str,
    ) {
        eprintln!(
            "[session-registry] WARNING: legacy main-session migration skipped: {}",
            error
        );
    }
    eprintln!("Session ID: {} (cwd: {})", session_id, cwd_str);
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
    let kervan_home = engine::session_persistence::default_kervan_home_dir();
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
        eprintln!(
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
            let mut ctx = permission_manager.read().await.get_context();
            ctx.mode = PermissionMode::BypassPermissions;
            Some(permissions::PermissionBridge::headless(
                Arc::new(tokio::sync::RwLock::new(
                    permissions::manager::PermissionManager::new(ctx),
                )),
                Arc::clone(granted_search_dirs),
                Arc::clone(granted_write_dirs),
            ))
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
    user_profile: Arc<engine::user_profile::UserProfileManager>,
    combined_append_prompt: Option<String>,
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
    mesh_server: Option<Arc<kervan_core::mesh::MeshTransportServer>>,
    mesh_discovery: Option<Arc<kervan_core::mesh::MeshDiscoveryManager>>,
    mesh_bridge: Option<Arc<kervan_core::mesh::MeshEventBridge>>,
    mesh_router: Option<Arc<kervan_core::mesh::MeshStreamRouter>>,
) -> (SharedState, Arc<AtomicBool>) {
    let state_manager = Arc::new(StateManager::new(CoreState {
        session_id: session_id.clone(),
        model: kervan_config.model.clone(),
        verbose: false,
        tasks: std::collections::HashMap::new(),
        usage: EMPTY_USAGE,
        total_cost_usd: 0.0,
    }));

    // If daemon mode, fully detach from controlling terminal:
    //   1. setsid() — new session + new process group, no controlling terminal
    //   2. Ignore SIGHUP — extra safety against accidental kills
    // This prevents zombie accumulation: without setsid(), the daemon's ppid
    // stays as the launching terminal shell. When the terminal exits, orphaned
    // children get reparented to init slowly, and any subprocess zombies in the
    // daemon won't be reaped promptly.
    if is_daemon {
        #[cfg(unix)]
        unsafe {
            libc::setsid();
            libc::signal(libc::SIGHUP, libc::SIG_IGN);
        }
    }

    let should_exit = Arc::new(AtomicBool::new(false));

    // PermissionGate/Manager are created by the caller (build_permission_state)
    // BEFORE the tool registry: TeamTool clones the headless kit at
    // construction, so teams.tool_permissions resolution must happen first.

    // Seed the search-dir allow-list: config (`permissions.additional_search_dirs`)
    // plus the default ~/.kervan parity the file tools already get. Grown
    // live by interactive "Always allow" grants in the executor.
    let granted_dirs = Arc::clone(&granted_search_dirs);
    {
        let home_dir = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
        let mut dirs = granted_dirs.write().unwrap_or_else(|e| e.into_inner());
        dirs.push(std::path::PathBuf::from(home_dir).join(".kervan"));
        if let Ok(ctx) = permission_manager.try_read() {
            for d in &ctx.get_context().additional_search_dirs {
                dirs.push(std::path::PathBuf::from(d));
            }
        }
    }
    // Seed the write-dir allow-list the same way: ~/.kervan parity (the
    // static roots FileWrite/FileEdit used to get) plus config
    // (`permissions.additional_write_dirs`). Grown live by interactive
    // "Always allow" grants in the executor.
    {
        let home_dir = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
        let mut dirs = granted_write_dirs
            .write()
            .unwrap_or_else(|e| e.into_inner());
        dirs.push(std::path::PathBuf::from(home_dir).join(".kervan"));
        if let Ok(ctx) = permission_manager.try_read() {
            for d in &ctx.get_context().additional_write_dirs {
                dirs.push(std::path::PathBuf::from(d));
            }
        }
    }

    // Kit assembly: the headless bundle is built by the caller (main) so
    // AgentTool can already carry it; here it just flows into SharedState.

    // Team state store — execution builds a fresh TeamExecutor per RPC from
    // the daemon's shared resources.
    let team_executor = Arc::new(engine::team::TeamManager::new());

    // Create memory archive and cleanup scheduler for periodic memory maintenance
    let memory_archive = Arc::new(engine::memory::MemoryArchive::load());
    let memory_decay_config = kervan_config.memory.clone();
    let memory_cleanup = Arc::new(engine::memory::MemoryCleanupScheduler::new(
        Arc::clone(&memory_store),
        Arc::clone(&memory_archive),
        memory_decay_config,
    ));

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
        session_registry: Arc::new(engine::shared_session::SessionRegistry::new()),
        skill_prompt: combined_append_prompt,
        memory_store,
        user_profile,
        telemetry,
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
        file_cache,
        tool_result_store,
        headless_kit: {
            let kit = headless_kit;
            // Late-bind: only fill slots the kit doesn't already carry.
            if kit.mesh.server().is_none() {
                kit.mesh.set_server(mesh_server.clone());
            }
            if kit.mesh.discovery().is_none() {
                kit.mesh.set_discovery(mesh_discovery.clone());
            }
            kit
        },
        team_executor,
        mcp_manager,
        fleet_event_bus,
        mesh_server,
        mesh_discovery,
        mesh_bridge,
        mesh_router,
    };

    (shared, should_exit)
}

/// Cron jobs are unattended, so tighter than interactive — but a real
/// scheduled task (triage, merge, report) needs room to read, run tools,
/// and write its result.
const CRON_MAX_TURNS: u32 = 30;
const CRON_MAX_BUDGET_USD: f64 = 1.0;

/// Fresh-session runner shared by the cron scheduler and the wake system:
/// every invocation builds a brand-new headless QueryEngine (snapshotting
/// the live tool registry, failing closed on permissions) and returns a
/// handle to its final text. `label` prefixes the session id and tags the
/// engine (e.g. "cron", "wake") so sessions stay attributable.
pub(super) fn build_headless_runner(
    registry: tools::registry::ToolRegistryHandle,
    api_client: Arc<UnifiedClient>,
    model: String,
    thinking_config: ThinkingConfig,
    kit: engine::kit::HeadlessEngineKit,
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

        let job_session_id = format!("{label}-{}", &uuid::Uuid::new_v4().to_string()[..8]);

        tokio::spawn(async move {
            let cwd_path = cwd.map(PathBuf::from).unwrap_or_else(|| {
                std::env::var("HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|_| PathBuf::from("/tmp"))
            });

            let mut engine = QueryEngine::new(QueryEngineConfig {
                cwd: cwd_path,
                tool_registry: None,
                tools,
                excluded_tools: vec![],
                api_client,
                model,
                tool_health: Some(Arc::clone(&headless_kit.tool_health)),
                thinking_config,
                max_turns: Some(max_turns),
                max_budget_usd: Some(max_budget_usd),
                verbose: false,
                custom_system_prompt: None,
                append_system_prompt: append_prompt,
                session_id: Some(job_session_id),
                fallback_models: headless_kit.fallback_models.clone(),
                max_retries_per_model: headless_kit.max_retries_per_model,
                context_window: headless_kit.context_window,
                auto_compact_threshold_ratio: headless_kit.auto_compact_threshold_ratio,
                max_tokens: headless_kit.max_tokens,
                micro_compact: headless_kit.micro_compact,
                max_tokens_budget: None,
                parent_turn_id: None,
                agent_label: Some(label.to_string()),
                session_memory: None,
                file_cache: headless_kit.file_cache.clone(),
                tool_result_store: headless_kit.tool_result_store.clone(),
                // Headless cron jobs and wakes must never hang on an
                // interactive permission prompt — mutating tools fail
                // closed instead.
                permission: None,
                telemetry: headless_kit.telemetry.clone(),
                evolution: headless_kit.evolution.clone(),
                memory_store: headless_kit.memory_store.clone(),
                sessions_dir: headless_kit.sessions_dir.clone(),
                api_timeout_secs: headless_kit.api_timeout_secs.unwrap_or(0),
            });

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
            shared.kervan_config.read().unwrap().model.clone(),
            shared.cli_thinking_config.clone(),
            shared.headless_kit.clone(),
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
        let cfg = shared.kervan_config.read().unwrap();
        (
            cfg.wake.enabled,
            cfg.model.clone(),
            cfg.wake.max_turns.max(1),
            cfg.wake.max_cost_usd.max(0.0),
        )
    };
    if !wake_enabled {
        eprintln!("Wake: disabled by config (wake.enabled = false)");
        return;
    }
    let wake = Arc::clone(&shared.wake_manager);

    let run_fn = build_headless_runner(
        Arc::clone(&shared.tool_registry),
        Arc::clone(&shared.api_client),
        model,
        shared.cli_thinking_config.clone(),
        shared.headless_kit.clone(),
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
                        eprintln!("Wake: cron bridge lagged by {n} events");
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
                        eprintln!("Wake: fleet bridge lagged by {n} events");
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
        .unwrap()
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
                        eprintln!("Wake: webhook listener on {addr} failed: {error}");
                    }
                });
            }
            Err(error) => {
                eprintln!("Wake: invalid wake.webhook_bind '{bind}': {error}");
            }
        }
    }

    eprintln!("Wake: event-driven wake system started");
}

/// 24D D1c-ii: load the fixture registry and install the global fixture
/// engine, then drive it from a 60s tick loop. No-op (with a log line) when
/// `fixtures.enabled` is false.
fn start_fixture_engine(shared: &SharedState) {
    let cfg = shared.kervan_config.read().unwrap();
    if !cfg.fixtures.enabled {
        eprintln!("[fixture] disabled");
        return;
    }
    let dir = cfg
        .fixtures
        .dir
        .clone()
        .map(std::path::PathBuf::from)
        .unwrap_or_else(crate::engine::fixture::default_fixture_dir);
    let Ok(registry) = crate::engine::fixture::FixtureRegistry::load(&dir) else {
        eprintln!("[fixture] WARNING: registry load failed");
        return;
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
            cfg.model.clone(),
            shared.headless_kit.clone(),
        )
        // Fixture teams reach the executor without a budget; the configured
        // default cost cap becomes their team-level backstop.
        .with_default_team_budget_usd(cfg.teams.max_total_budget_usd),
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
        eprintln!("[fixture] engine started ({fixture_count} fixtures)");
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

/// Start memory cleanup scheduler and install the graceful-shutdown signal
/// handlers (SIGTERM/SIGINT; Windows SCM monitor on Windows).
pub(super) fn start_background_tasks(shared: &SharedState) {
    start_fixture_engine(shared);

    // ══════════════════════════════════════════════════════════
    // Start memory cleanup scheduler — runs periodic memory maintenance.
    // Applies decay to memories, archives low-importance ones,
    // and cleans up the archive when it exceeds max_entries.
    // ══════════════════════════════════════════════════════════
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
        let registry = Arc::clone(&shared.session_registry);
        let mcp_manager = Arc::clone(&shared.mcp_manager);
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

            eprintln!("[daemon] received shutdown signal, persisting sessions...");
            registry.persist_all().await;
            // process::exit skips destructors, so MCP children must be killed
            // explicitly — kill_on_drop never fires on this path.
            mcp_manager.shutdown_all().await;
            eprintln!("[daemon] shutdown complete, exiting");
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
        let reg = Arc::clone(&shared.session_registry);
        let mcp_manager = Arc::clone(&shared.mcp_manager);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                if crate::windows_service::is_shutdown_requested() {
                    eprintln!("[daemon] Windows SCM requested shutdown, persisting sessions...");
                    let _ = reg.persist_all().await;
                    mcp_manager.shutdown_all().await;
                    eprintln!("[daemon] shutdown complete, exiting");
                    std::process::exit(0);
                }
            }
        });
    }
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
    loop {
        if should_exit.load(Ordering::Relaxed) {
            eprintln!("should_exit detected — breaking accept loop");
            break;
        }
        eprintln!("Waiting for client connection...");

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
                eprintln!("should_exit watcher fired — breaking accept loop");
                break;
            }
            Some(Ok(conn)) => {
                eprintln!("Client connected");
                let client_shared = shared.clone();
                tokio::spawn(async move {
                    crate::handle_client(conn, client_shared).await;
                });
            }
            Some(Err(e)) => {
                eprintln!("Accept error: {}", e);
                continue;
            }
        }
    }
}

// ═══════════════════════════════════════════════════════════════
// Workspace Trust Gate (Phase 1: shadow mode) — see engine::trust.
// ═══════════════════════════════════════════════════════════════

/// Daemon-startup trust gate for the daemon's own workspace (`opts.cwd_str`).
/// Runs after config load, before any session or engine exists.
///
/// - Shadow (`enabled=false`, the default): an untrusted workspace only
///   leaves a `workspace.untrusted` audit record on the fleet event feed;
///   behavior is unchanged, the return is always `Ok`, and nothing prints —
///   an empty default registry would otherwise warn on every startup.
/// - Enabled + trusted: pass; the per-connection gate seeds the scope.
/// - Enabled + untrusted + `KERVAN_TRUST_WORKSPACE=1`: one-shot full-trust
///   grant for this process, never persisted.
/// - Enabled + untrusted + interactive TTY: show the trust card; a grant is
///   persisted to the global config with `via="interactive"`.
/// - Enabled + untrusted + non-interactive: FAIL CLOSED with remediation.
///
/// `feed` is `None` in production (this gate runs before the bootstrap's own
/// feed install, so the function installs the global feed itself) and an
/// explicit feed in tests.
pub fn enforce_workspace_trust(
    opts: &CliOptions,
    kervan_config: &KervanConfig,
    feed: Option<&kervan_core::mesh::events_feed::EventsFeed>,
) -> Result<(), String> {
    use engine::trust::{self, GateOutcome};
    // This gate runs before the bootstrap's own feed install (it sits in
    // load_config_and_api_client, later in main) — install it here so the
    // first trust record is never silently dropped. First install wins.
    if feed.is_none() {
        kervan_core::mesh::events_feed::init_global_default();
    }
    let cwd = Path::new(&opts.cwd_str);
    let env_one_shot = std::env::var("KERVAN_TRUST_WORKSPACE").ok().as_deref() == Some("1");
    // Only a foreground daemon with a human on the terminal can answer the
    // card; `--daemon` is headless by definition.
    let interactive = !opts.is_daemon && std::io::stdin().is_terminal();
    let outcome = trust::gate(&kervan_config.trust_gate, cwd, env_one_shot, interactive);
    match outcome {
        GateOutcome::ShadowPass { detected_untrusted } => {
            if detected_untrusted {
                let canonical = trust::canonicalize(cwd);
                trust::emit_to(
                    feed,
                    trust::workspace_untrusted_event(
                        &canonical.to_string_lossy(),
                        &trust::path_sha256(&canonical),
                    ),
                );
            }
            Ok(())
        }
        GateOutcome::Allow {
            scope,
            one_shot: true,
        } => {
            let canonical = trust::canonicalize(cwd);
            let entry = trust::build_entry(cwd, scope, trust::TrustGrantVia::Env);
            trust::emit_to(feed, trust::granted_event(&entry, true));
            eprintln!(
                "[trust] one-shot env grant for '{}' (scope={scope:?}, not persisted)",
                trust::sanitize_display(&canonical.to_string_lossy())
            );
            Ok(())
        }
        GateOutcome::Allow { scope, .. } => {
            eprintln!("[trust] workspace trusted (scope={scope:?})");
            Ok(())
        }
        GateOutcome::NeedsPrompt { canonical_path, .. } => {
            let sha = trust::path_sha256(Path::new(&canonical_path));
            trust::emit_to(feed, trust::prompted_event(&canonical_path, &sha));
            println!("╭─ Workspace trust ────────────────────────────────");
            println!("│ {}", trust::TRUST_CARD_INTRO);
            println!("│ Folder: {}", trust::sanitize_display(&canonical_path));
            println!("│ {}", trust::TRUST_CARD_CHOICES);
            println!("╰──────────────────────────────────────────────────");
            let mut answer = String::new();
            if std::io::stdin().read_line(&mut answer).is_err() {
                answer.clear();
            }
            match trust::parse_trust_choice(&answer) {
                Some(scope) => {
                    let entry = trust::build_entry(
                        Path::new(&canonical_path),
                        scope,
                        trust::TrustGrantVia::Interactive,
                    );
                    let cfg_path = config::config_path();
                    trust::upsert_entry_to(&cfg_path, entry.clone()).map_err(|e| {
                        format!("workspace trust gate: failed to persist grant: {e}")
                    })?;
                    trust::emit_to(feed, trust::granted_event(&entry, false));
                    eprintln!(
                        "[trust] granted {scope:?} trust to '{}' (persisted)",
                        trust::sanitize_display(&canonical_path)
                    );
                    Ok(())
                }
                None => {
                    trust::emit_to(
                        feed,
                        trust::blocked_event(&canonical_path, &sha, "operator-exit"),
                    );
                    Err(format!(
                        "workspace trust gate: '{}' left untrusted — exiting.\n\
                         Remediation: kervan trust add '{}'",
                        trust::sanitize_display(&canonical_path),
                        trust::sanitize_display(&canonical_path)
                    ))
                }
            }
        }
        GateOutcome::Block { message } => {
            let canonical = trust::canonicalize(cwd);
            trust::emit_to(
                feed,
                trust::blocked_event(
                    &canonical.to_string_lossy(),
                    &trust::path_sha256(&canonical),
                    "headless",
                ),
            );
            Err(message)
        }
    }
}

/// Per-connection trust verdict for a client-supplied workspace (CLI/TUI/
/// gateway session start). Shadow mode records and proceeds; enforced mode
/// refuses untrusted workspaces fail-closed — a daemon has no TTY to prompt
/// on. The daemon-internal `home` session is exempt (caller side).
///
/// Phase 2: when blocked, the verdict also carries the structured fields a
/// gateway surface needs to distinguish `workspace_untrusted` from any other
/// refusal and to render remediation (canonical path, registry key, reason)
/// without parsing the human message.
pub struct ClientTrustVerdict {
    /// Scope seed for the session's permission bridge; `Unchecked` in shadow
    /// mode (zero behavior delta) and for internal sessions.
    pub scope: engine::trust::TrustScopeStatus,
    /// Fail-closed refusal message when the gate is enabled and the
    /// workspace is untrusted. The caller sends it as the initialize error.
    pub blocked: Option<String>,
    /// Canonical (git-toplevel-resolved) workspace path, present when the
    /// gate evaluated the workspace and blocked it.
    pub canonical_path: Option<String>,
    /// SHA-256 registry key of the canonical workspace path (matches
    /// `trust.list` entries), present when blocked.
    pub path_sha256: Option<String>,
    /// Machine-readable untrust reason (`new`, `remote_changed`, `moved`,
    /// `model_version`), present when blocked.
    pub reason: Option<&'static str>,
}

impl ClientTrustVerdict {
    /// Pass verdict (shadow pass or trusted allow).
    fn pass(scope: engine::trust::TrustScopeStatus) -> Self {
        Self {
            scope,
            blocked: None,
            canonical_path: None,
            path_sha256: None,
            reason: None,
        }
    }

    /// Structured JSON-RPC error `data` for the fail-closed refusal: a
    /// stable machine-readable envelope (code + verdict fields + a short
    /// remediation hint), consistent with the daemon-startup gate's
    /// `block_message`. `None` when the connection was not blocked.
    pub fn error_data(&self) -> Option<serde_json::Value> {
        self.blocked.as_ref()?;
        Some(serde_json::json!({
            "code": "workspace_untrusted",
            "canonical_path": self.canonical_path,
            "path_sha256": self.path_sha256,
            "reason": self.reason,
            "remediation": "grant trust on the host with `kervan trust add '<path>' [--scope full]`, then `config reload` (or restart) so a running daemon sees the entry",
        }))
    }
}

pub fn gate_client_workspace(
    trust_gate: &engine::trust::TrustGateConfig,
    cwd: &Path,
) -> ClientTrustVerdict {
    use engine::trust::{self, GateOutcome};
    // A daemon-side session has no interactive operator; the env one-shot
    // does not apply to client-supplied cwds (it would be daemon-wide, not
    // per-invocation).
    match trust::gate(trust_gate, cwd, false, false) {
        GateOutcome::ShadowPass { detected_untrusted } => {
            if detected_untrusted {
                let canonical = trust::canonicalize(cwd);
                engine::trust::emit_to(
                    None,
                    trust::workspace_untrusted_event(
                        &canonical.to_string_lossy(),
                        &trust::path_sha256(&canonical),
                    ),
                );
            }
            ClientTrustVerdict::pass(engine::trust::TrustScopeStatus::Unchecked)
        }
        GateOutcome::Allow { scope, .. } => {
            ClientTrustVerdict::pass(engine::trust::TrustScopeStatus::Trusted(scope))
        }
        GateOutcome::NeedsPrompt {
            reason,
            canonical_path,
        } => {
            // Not reachable (interactive=false), but fail closed regardless,
            // carrying the real reason rather than a fabricated one.
            blocked_verdict(&reason, &canonical_path)
        }
        GateOutcome::Block { message } => {
            let canonical = trust::canonicalize(cwd);
            engine::trust::emit_to(
                None,
                trust::blocked_event(
                    &canonical.to_string_lossy(),
                    &trust::path_sha256(&canonical),
                    "headless",
                ),
            );
            // Re-derive the reason from the decision so the structured
            // fields match the message instead of guessing from it.
            let reason = match trust::lookup(&trust_gate.trusted_workspaces, cwd) {
                engine::trust::TrustDecision::Untrusted { reason } => untrust_reason_tag(&reason),
                engine::trust::TrustDecision::Trusted { .. } => "new",
            };
            ClientTrustVerdict {
                scope: engine::trust::TrustScopeStatus::Unchecked,
                blocked: Some(message),
                canonical_path: Some(canonical.to_string_lossy().into_owned()),
                path_sha256: Some(trust::path_sha256(&canonical)),
                reason: Some(reason),
            }
        }
    }
}

/// Tag an [`engine::trust::UntrustReason`] with the stable machine-readable
/// string used in structured deny payloads.
fn untrust_reason_tag(reason: &engine::trust::UntrustReason) -> &'static str {
    match reason {
        engine::trust::UntrustReason::New => "new",
        engine::trust::UntrustReason::RemoteChanged { .. } => "remote_changed",
        engine::trust::UntrustReason::Moved { .. } => "moved",
        engine::trust::UntrustReason::ModelVersion { .. } => "model_version",
    }
}

/// Build the blocked verdict for an untrusted workspace, carrying the
/// structured fields alongside the fail-closed message.
fn blocked_verdict(
    reason: &engine::trust::UntrustReason,
    canonical_path: &str,
) -> ClientTrustVerdict {
    let canonical = Path::new(canonical_path);
    let message = engine::trust::block_message(reason, canonical_path);
    ClientTrustVerdict {
        scope: engine::trust::TrustScopeStatus::Unchecked,
        blocked: Some(message),
        canonical_path: Some(canonical_path.to_string()),
        path_sha256: Some(engine::trust::path_sha256(canonical)),
        reason: Some(untrust_reason_tag(reason)),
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
        ] {
            let skill_dir = dir.path().join(".kervan").join("skills").join(name);
            std::fs::create_dir_all(&skill_dir).unwrap();
            std::fs::write(
                skill_dir.join("SKILL.md"),
                format!("---\nname: {name}\ndescription: {name}\n---\n\nBody.\n"),
            )
            .unwrap();
        }
        let (prompt_enabled, lean_prompt, _, _) =
            load_prompts_and_memory(dir.path().to_str().unwrap(), true).await;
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
        assert!(prompt_str.contains("ProjectNoteTool"));
        assert!(prompt_str.contains("TodoWriteTool"));
        assert!(prompt_str.contains("ToolSearchTool"));
        assert!(prompt_str.contains("team-orchestration"));
        assert!(prompt_str.contains("team-worktrees"));
        assert!(prompt_str.contains("catalog-lineage"));
        assert!(prompt_str.contains("fleet-mesh"));

        // Lean sub-agent prompt (#141): names-only skills + profile, strictly
        // shorter, and never the team guidance sub-agents cannot act on.
        let lean_str = lean_prompt.expect("lean prompt when skills are discovered");
        assert!(lean_str.contains("(names only)"));
        assert!(!lean_str.contains("Autonomous Teams & Sub-Agent Orchestration"));
        assert!(!lean_str.contains("TeamTool"));
        assert!(lean_str.len() < prompt_str.len());

        let (prompt_disabled, _, _, _) =
            load_prompts_and_memory(dir.path().to_str().unwrap(), false).await;
        if let Some(p) = prompt_disabled {
            assert!(!p.contains("Autonomous Teams & Sub-Agent Orchestration"));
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
    use super::build_team_guidance_prompt;

    #[test]
    fn fleet_bullet_matches_runtime_dispatch_truth() {
        let prompt = build_team_guidance_prompt();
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
        let prompt = build_team_guidance_prompt();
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
}

#[cfg(test)]
mod trust_gate_tests {
    use super::*;
    use engine::trust::{TrustGateConfig, TrustGrantVia, TrustScope};
    use kervan_core::mesh::events_feed::EventsFeed;
    use std::path::Path;

    /// `is_daemon: true` keeps every path deterministic: the interactive
    /// stdin branch (TTY card) can never trigger under `cargo test`.
    fn opts(cwd: &Path) -> CliOptions {
        CliOptions {
            is_daemon: true,
            cwd_str: cwd.to_string_lossy().to_string(),
            cli_resume_session_id: None,
            cli_thinking_config: engine::query_engine::ThinkingConfig::Disabled,
            sandbox_config: None,
            config_path: None,
            cli_model: None,
            cli_profile: None,
        }
    }

    fn feed_lines(dir: &Path) -> Vec<String> {
        match std::fs::read_to_string(dir.join("live.jsonl")) {
            Ok(content) => content.lines().map(String::from).collect(),
            Err(_) => Vec::new(),
        }
    }

    fn opened_feed(tmp: &tempfile::TempDir) -> EventsFeed {
        EventsFeed::open_in(tmp.path().join("events").to_path_buf()).unwrap()
    }

    #[test]
    fn shadow_startup_records_audit_and_proceeds() {
        let tmp = tempfile::TempDir::new().unwrap();
        let feed = opened_feed(&tmp);
        let cfg = KervanConfig::default();
        assert!(!cfg.trust_gate.enabled);

        let result = enforce_workspace_trust(&opts(tmp.path()), &cfg, Some(&feed));
        assert!(result.is_ok(), "shadow mode must never block: {result:?}");

        let lines = feed_lines(&tmp.path().join("events"));
        assert_eq!(lines.len(), 1, "exactly one audit record: {lines:?}");
        assert!(
            lines[0].contains("\"kind\":\"workspace.untrusted\""),
            "{lines:?}"
        );
        assert!(
            lines[0].contains(tmp.path().to_str().unwrap()),
            "record names the workspace: {lines:?}"
        );
    }

    #[test]
    fn shadow_startup_trusted_workspace_writes_no_record() {
        let tmp = tempfile::TempDir::new().unwrap();
        let feed = opened_feed(&tmp);
        let mut cfg = KervanConfig::default();
        let entry = engine::trust::build_entry(tmp.path(), TrustScope::Full, TrustGrantVia::Config);
        cfg.trust_gate.trusted_workspaces.push(entry);

        let result = enforce_workspace_trust(&opts(tmp.path()), &cfg, Some(&feed));
        assert!(result.is_ok());
        assert!(
            feed_lines(&tmp.path().join("events")).is_empty(),
            "a trusted workspace in shadow mode is silent"
        );
    }

    #[test]
    fn enabled_headless_startup_fails_closed() {
        let tmp = tempfile::TempDir::new().unwrap();
        let feed = opened_feed(&tmp);
        let cfg = KervanConfig {
            trust_gate: TrustGateConfig {
                enabled: true,
                trusted_workspaces: Vec::new(),
            },
            ..KervanConfig::default()
        };

        let result = enforce_workspace_trust(&opts(tmp.path()), &cfg, Some(&feed));
        let message = result.expect_err("headless untrusted must fail closed");
        assert!(message.contains("kervan trust add"), "{message}");
        assert!(message.contains("KERVAN_TRUST_WORKSPACE=1"), "{message}");

        let lines = feed_lines(&tmp.path().join("events"));
        assert!(
            lines
                .iter()
                .any(|l| l.contains("\"kind\":\"trust.blocked\"")),
            "{lines:?}"
        );
    }

    #[test]
    fn client_gate_shadow_never_blocks() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cfg = KervanConfig::default();
        let verdict = gate_client_workspace(&cfg.trust_gate, tmp.path());
        assert!(verdict.blocked.is_none(), "shadow mode never refuses");
        assert_eq!(
            verdict.scope,
            engine::trust::TrustScopeStatus::Unchecked,
            "shadow mode seeds nothing (zero behavior delta)"
        );
        // Shadow pass carries no structured deny payload.
        assert!(verdict.canonical_path.is_none());
        assert!(verdict.error_data().is_none());
    }

    #[test]
    fn client_gate_structured_deny_carries_verdict_fields() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cfg = KervanConfig {
            trust_gate: TrustGateConfig {
                enabled: true,
                trusted_workspaces: Vec::new(),
            },
            ..KervanConfig::default()
        };

        let verdict = gate_client_workspace(&cfg.trust_gate, tmp.path());
        assert!(verdict.blocked.is_some(), "enforced+untrusted refuses");
        let canonical = verdict
            .canonical_path
            .as_deref()
            .expect("deny names the canonical workspace");
        assert_eq!(
            Path::new(canonical),
            engine::trust::canonicalize(tmp.path())
        );
        let sha = verdict
            .path_sha256
            .as_deref()
            .expect("deny carries the registry key");
        assert_eq!(sha.len(), 64, "sha256 is the 64-hex registry key: {sha}");
        assert_eq!(verdict.reason, Some("new"));

        let data = verdict.error_data().expect("structured payload present");
        assert_eq!(data["code"], "workspace_untrusted");
        assert_eq!(data["canonical_path"], canonical);
        assert_eq!(data["path_sha256"], sha);
        assert_eq!(data["reason"], "new");
        let remediation = data["remediation"].as_str().unwrap();
        assert!(
            remediation.contains("kervan trust add") && remediation.contains("config reload"),
            "remediation names both paths: {remediation}"
        );
    }

    #[test]
    fn client_gate_enabled_refuses_untrusted_and_seeds_trusted() {
        let tmp = tempfile::TempDir::new().unwrap();
        let mut cfg = KervanConfig {
            trust_gate: TrustGateConfig {
                enabled: true,
                trusted_workspaces: Vec::new(),
            },
            ..KervanConfig::default()
        };

        let verdict = gate_client_workspace(&cfg.trust_gate, tmp.path());
        let blocked = verdict.blocked.expect("untrusted refused in enforced mode");
        assert!(blocked.contains("kervan trust add"), "{blocked}");

        // A trusted workspace passes and seeds its scope onto the bridge.
        let entry =
            engine::trust::build_entry(tmp.path(), TrustScope::ReadOnly, TrustGrantVia::Cli);
        cfg.trust_gate.trusted_workspaces.push(entry);
        let verdict = gate_client_workspace(&cfg.trust_gate, tmp.path());
        assert!(verdict.blocked.is_none());
        assert_eq!(
            verdict.scope,
            engine::trust::TrustScopeStatus::Trusted(TrustScope::ReadOnly)
        );
    }

    #[test]
    fn missing_key_warning_names_init_config_and_env() {
        let anthropic = missing_api_key_warning("glm52", "anthropic");
        assert!(
            anthropic.contains("kervan init")
                && anthropic.contains("model_profiles.glm52.api_key")
                && anthropic.contains("ANTHROPIC_API_KEY"),
            "anthropic hint covers all three fixes: {anthropic}"
        );
        let openai = missing_api_key_warning("primary", "openai");
        assert!(
            openai.contains("OPENAI_API_KEY") && !openai.contains("ANTHROPIC_API_KEY"),
            "openai api_type pins the openai env var: {openai}"
        );
    }
}
