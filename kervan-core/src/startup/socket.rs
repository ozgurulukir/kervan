// Socket bind/announce and missing-key warning (split from startup.rs).
use super::*;

/// Bind the daemon socket (fixed path first, cwd-hash fallback), announce the
/// socket path on stdout, and in daemon mode redirect stdout/stderr to a log.
pub(crate) async fn bind_and_announce(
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
pub(crate) fn missing_api_key_warning(profile_name: &str, api_type: &str) -> String {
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
