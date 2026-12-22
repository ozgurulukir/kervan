// CLI usage text and flag parser (split from startup.rs).
use super::*;
use kervan_core::cli_args::{take_value_flag, ValueOutcome};

/// Ignore SIGPIPE once at process startup so a disconnected CLI does not kill
/// the daemon (#1289). Kept out of argument parsing so parsers stay pure.
/// Called at the very top of `kervan-core`'s `main()`, before the
/// mesh/trust/skills early exits. The `kervan-web` and `kervan-team` binaries
/// do not call this helper (it lives in the `kervan-core` bin crate, not the
/// library); they rely on the Rust runtime's default SIGPIPE handling.
pub(crate) fn ignore_sigpipe() {
    #[cfg(unix)]
    // SAFETY: SIG_IGN is a valid handler and this runs once at the top of
    // main(). Under `#[tokio::main]` the runtime may already exist, so this
    // does not claim to run before any thread spawns.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }
}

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

/// Consume a required value flag (`--flag value` or `--flag=value`).
/// Returns `Ok(None)` when `args[*i]` does not name `flag`.
fn required_value<'a>(
    args: &'a [String],
    i: &mut usize,
    flag: &str,
) -> Result<Option<&'a str>, Box<dyn std::error::Error>> {
    let Some((outcome, consumed)) = take_value_flag(args, *i, flag) else {
        return Ok(None);
    };
    *i += consumed;
    match outcome {
        ValueOutcome::Found(value) => Ok(Some(value)),
        ValueOutcome::Empty | ValueOutcome::Missing => {
            Err(format!("Missing argument for {flag}").into())
        }
    }
}

/// Validate a sandbox mode once for both `--sandbox <mode>` and `--sandbox=<mode>`.
fn parse_sandbox_mode(mode: &str) -> Result<Option<Option<String>>, String> {
    match mode {
        "auto" => Ok(Some(None)),
        "bwrap" | "bubblewrap" | "docker" | "none" | "off" => Ok(Some(Some(mode.to_string()))),
        _ => Err(format!(
            "Unknown sandbox mode '{mode}'. Use bwrap, docker, none, or auto."
        )),
    }
}

/// Parse CLI flags: --daemon, --cwd, --resume, --think, --sandbox, etc.
/// Unknown flags, unknown subcommands, or invalid flag values abort startup with an error.
pub(crate) fn parse_cli_options(args: &[String]) -> Result<CliAction, Box<dyn std::error::Error>> {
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
        } else if let Some(value) = required_value(args, &mut i, "--cwd")? {
            cwd_opt = Some(value.to_string());
        } else if let Some(value) = required_value(args, &mut i, "--resume")? {
            cli_resume_session_id = Some(value.to_string());
        } else if let Some((outcome, consumed)) = take_value_flag(args, i, "--think") {
            i += consumed;
            cli_thinking_config = match outcome {
                ValueOutcome::Found(value) => ThinkingConfig::Enabled {
                    budget_tokens: value
                        .parse::<u32>()
                        .map_err(|_| format!("Invalid token budget for --think: '{value}'"))?,
                },
                ValueOutcome::Empty => return Err("Missing argument for --think".into()),
                ValueOutcome::Missing => ThinkingConfig::Enabled {
                    budget_tokens: 10240,
                },
            };
        } else if let Some((outcome, consumed)) = take_value_flag(args, i, "--sandbox") {
            i += consumed;
            sandbox_mode = match outcome {
                ValueOutcome::Found(value) => parse_sandbox_mode(value)?,
                ValueOutcome::Empty => return Err("Missing argument for --sandbox".into()),
                ValueOutcome::Missing => Some(None),
            };
        } else if let Some(value) = required_value(args, &mut i, "--config")? {
            config_path = Some(PathBuf::from(value));
        } else if let Some(value) = required_value(args, &mut i, "--model")? {
            cli_model = Some(value.to_string());
        } else if let Some(value) = required_value(args, &mut i, "--profile")? {
            cli_profile = Some(value.to_string());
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
