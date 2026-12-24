//! `kervan-web` entry point: parse flags, log identity, bind, serve, drain.

use kervan_web::{
    auth_session, banner, cli, http_handlers::GatewayState, identity, server, shutdown,
    static_serve,
};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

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

    // A weak configured token fails loudly instead of silently weakening the
    // auth boundary; an unset token gets a fresh 256-bit credential.
    let expected_token = match auth_session::load_expected_token() {
        Ok(token) => token,
        Err(error) => {
            tracing::error!("[web] {error}");
            return ExitCode::FAILURE;
        }
    };
    let cwd = std::env::current_dir().unwrap_or_else(|error| {
        tracing::warn!("[web] could not resolve cwd: {error}; reporting '.'");
        PathBuf::from(".")
    });
    for line in banner::startup_log_lines(&options.host, options.port, &expected_token, &cwd) {
        tracing::info!("{line}");
    }
    tracing::info!("{}", identity.line());

    let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    // #1297: installs have no checkout, so also watch the deployed artifacts
    // (this executable, the resolved UI dir) — the only staleness signals an
    // installed gateway has. `current_exe` failure is quiet (source-only).
    let exe = std::env::current_exe().ok();
    let ui_dir = static_serve::resolve_ui_dir();
    let mut watch = identity::StalenessWatch::with_artifacts(
        src_dir,
        identity.started_at,
        exe,
        Some(ui_dir.clone()),
    );
    tracing::info!("{}", watch.watch_roots_line());
    if let Some(warning) = watch.check() {
        tracing::warn!("{warning}");
    }
    // #1329: the watch loop runs on a dedicated detached OS thread (not the
    // Tokio blocking pool) so a walk stuck on an unresponsive mount can never
    // stall runtime drop past the drain cap. `watch_stop` wakes the thread and
    // flags the bounded walks cooperatively.
    let watch_stop = Arc::new(kervan_web::staleness_loop::StopSignal::new());
    if let Err(error) = kervan_web::staleness_loop::spawn_staleness_watch(watch, watch_stop.clone())
    {
        tracing::warn!("[web] could not start staleness watch: {error}");
    }

    let signal_listener = match shutdown::SignalListener::new() {
        Ok(listener) => listener,
        Err(error) => {
            watch_stop.stop();
            tracing::error!("[web] could not install signal handlers: {error}");
            return ExitCode::FAILURE;
        }
    };
    let (guard, sender) = shutdown::channel();
    tokio::spawn(signal_listener.listen(sender));
    kervan_web::staleness_loop::arm_stop_on_shutdown(guard.clone(), watch_stop.clone());

    let listener = match tokio::net::TcpListener::bind((options.host.as_str(), options.port)).await
    {
        Ok(listener) => listener,
        Err(error) => {
            watch_stop.stop();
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

    let config_roots = kervan_core::config::load_global_config()
        .web
        .map(|web| web.allowed_roots)
        .unwrap_or_default();
    // #1319: a blank HOME makes the installed wrapper export a blank
    // KERVAN_WEB_DEFAULT_ROOTS; name HOME explicitly here (the resolver warns
    // under the derived var name). This checks blankness of the wrapper's $HOME,
    // not a state-root path resolution (brand_home owns those).
    if std::env::var("HOME").is_ok_and(|v| v.trim().is_empty()) {
        tracing::warn!(
            "[web] HOME is set but blank/whitespace-only; falling through to the guarded cwd/home rung"
        );
    }
    let declared_cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    // #1298: the resolver reports which ladder rung won (_source=..._) so a
    // fresh install falling through to cwd/home-substituted is visible.
    let (allowed_roots, roots_source) = kervan_web::workspace_roots::resolve_gateway_roots(
        &args,
        &config_roots,
        &declared_cwd,
        &|message| tracing::warn!("[web] {message}"),
    );
    tracing::info!(
        "[web] Allowed workspace roots: {} (source={})",
        allowed_roots
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join(", "),
        roots_source.as_str()
    );
    let state = GatewayState::new(Some(expected_token), Some(options.host.clone()), ui_dir)
        .with_allowed_roots(allowed_roots);
    let connections = server::Connections::default();
    let router = server::router_with_connections(state, guard.clone(), connections.clone());
    let code = match server::serve_with_state(listener, guard, router, connections).await {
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
    };
    // Deterministic stop on the main future's own path: the spawned arming
    // task above may never be polled when the drain coincides with runtime
    // drop, so the flag cannot rely on it alone (#1329 review P0-2).
    watch_stop.stop();
    code
}
