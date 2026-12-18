// CLI usage text and flag parser (split from startup.rs).
use super::*;

pub(crate) fn print_usage() {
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
pub(crate) fn parse_cli_options(args: &[String]) -> Result<CliAction, Box<dyn std::error::Error>> {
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
