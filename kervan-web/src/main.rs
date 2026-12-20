//! `kervan-web` entry point: parse flags, log identity, bind, serve, drain.

use kervan_web::{banner, cli, identity, server, shutdown};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    let identity = identity::BuildIdentity::boot();
    kervan_core::logging::init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let options = match cli::parse(&args) {
        Ok(cli::Action::Run(options)) => options,
        Ok(cli::Action::Help) => {
            println!("{}", cli::USAGE);
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            eprintln!("kervan-web: {error}\n{}", cli::USAGE);
            return ExitCode::from(2);
        }
    };

    let cwd = std::env::current_dir().unwrap_or_else(|error| {
        tracing::warn!("[web] could not resolve cwd: {error}; reporting '.'");
        PathBuf::from(".")
    });
    for line in banner::startup_log_lines(&options.host, options.port, "", &cwd) {
        tracing::info!("{line}");
    }
    tracing::info!("{}", identity.line());

    // The admission boundary is resolved at startup from the same precedence
    // the daemon mirrors; the WebSocket handshake (next wave) enforces it.
    let mut root_warnings = Vec::new();
    let roots = kervan_web::workspace_roots::resolve_gateway_roots(
        &args,
        &[], // global config loading belongs to a later wave
        &cwd,
        &mut |message| root_warnings.push(message.to_owned()),
    );
    for warning in root_warnings {
        tracing::warn!("[web] {warning}");
    }
    let root_list = roots
        .iter()
        .map(|root| root.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let root_list = if root_list.is_empty() {
        "(none set)".to_owned()
    } else {
        root_list
    };
    tracing::info!("[web] effective workspace roots: {root_list}");

    let daemons = kervan_web::discovery::discover_daemons();
    if let Some(daemon) = kervan_web::discovery::newest_daemon(&daemons) {
        tracing::info!(
            "[web] daemon socket: {} (pid {})",
            daemon.socket.display(),
            daemon.pid
        );
    }

    let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut watch = identity::StalenessWatch::new(src_dir, identity.started_at);
    if let Some(warning) = watch.check() {
        tracing::warn!("{warning}");
    }
    tokio::spawn(watch_forever(watch));

    let signal_listener = match shutdown::SignalListener::new() {
        Ok(listener) => listener,
        Err(error) => {
            tracing::error!("[web] could not install signal handlers: {error}");
            return ExitCode::FAILURE;
        }
    };
    let (guard, sender) = shutdown::channel();
    tokio::spawn(signal_listener.listen(sender));

    let listener = match tokio::net::TcpListener::bind((options.host.as_str(), options.port)).await
    {
        Ok(listener) => listener,
        Err(error) => {
            tracing::error!(
                "[web] could not bind {}:{}: {error}",
                options.host,
                options.port
            );
            return ExitCode::FAILURE;
        }
    };
    let bound = listener
        .local_addr()
        .map(|addr| addr.to_string())
        .unwrap_or_else(|_| format!("{}:{}", options.host, options.port));
    tracing::info!("[web] listening on {bound}");

    match server::serve(listener, guard).await {
        Ok(force_cap_fired) => {
            if force_cap_fired {
                tracing::warn!(
                    "[web] shutdown timed out after {}ms; forcing exit",
                    shutdown::FORCE_EXIT_AFTER.as_millis()
                );
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            tracing::error!("[web] server stopped: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn watch_forever(mut watch: identity::StalenessWatch) {
    let mut ticker = tokio::time::interval(identity::STALENESS_INTERVAL);
    ticker.tick().await;
    loop {
        ticker.tick().await;
        if let Some(warning) = watch.check() {
            tracing::warn!("{warning}");
        }
    }
}
