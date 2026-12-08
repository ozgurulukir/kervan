//! Daemon socket resolution and IPC connection helpers for kervan-team.

use std::path::{Path, PathBuf};

use crate::brand;
use crate::ipc::protocol::{JsonRpcMessage, RequestId};
use crate::ipc::server::IpcConnection;

/// Resolve the fixed daemon socket path — the same single platform
/// resolution the daemon uses: preferred fixed location when available,
/// otherwise the temp-dir fixed name (historical client behavior).
///
/// A non-blank `KERVAN_DAEMON_SOCKET` wins verbatim, client-side only
/// (#910): the hermetic seam that actually relocates the endpoint on
/// Windows, where a socket path maps onto a named pipe derived from the
/// file name alone (`paths::pipe_suffix`) — `XDG_RUNTIME_DIR` moves
/// nothing there, so tests asserting offline behavior pin the override to
/// a tempdir path whose unique file name lands on a pipe nobody listens
/// on and the connect fails cleanly into the offline fallback. The
/// daemon's bind side never reads this variable.
pub fn resolve_daemon_socket() -> Option<PathBuf> {
    use crate::platform::paths;
    if let Ok(path) = std::env::var("KERVAN_DAEMON_SOCKET") {
        if !path.trim().is_empty() {
            return Some(PathBuf::from(path));
        }
    }
    Some(
        paths::fixed_socket_path(brand::SOCKET_NAME)
            .unwrap_or_else(|| paths::socket_path(brand::SOCKET_NAME)),
    )
}

/// Open a transport to the daemon socket, honouring the platform
/// filesystem-probe rule. Unix keeps the `Path::exists` stale-socket guard
/// byte-for-byte; Windows named pipes skip it so the connect reports absence
/// and names the `\\.\pipe\...` endpoint on failure.
pub async fn open_daemon_transport(
    socket_path: &Path,
) -> Result<crate::platform::ipc::TransportStream, String> {
    use crate::platform::{ipc, paths};
    if paths::socket_fs_probe_supported() && !socket_path.exists() {
        return Err(format!(
            "Daemon socket not found at {}",
            socket_path.display()
        ));
    }
    ipc::connect(socket_path).await.map_err(|e| {
        format!(
            "Failed to connect to socket {}: {}",
            ipc::endpoint_display(socket_path),
            e
        )
    })
}

/// Prefix distinguishing a daemon-side `initialize` rejection from a
/// transport-level "daemon not reachable" failure. Callers must not present a
/// rejection as an offline daemon (the socket answered; it refused the hello).
pub const DAEMON_INIT_REJECTION_PREFIX: &str = "Daemon initialization rejected:";

/// Connect to the running Kervan daemon at a specific socket path.
pub async fn connect_to_daemon_at(socket_path: &Path) -> Result<IpcConnection, String> {
    let stream = open_daemon_transport(socket_path).await?;

    let mut conn = IpcConnection::from_stream(stream);

    let cwd = std::env::current_dir()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| ".".to_string());

    let init_params = serde_json::json!({
        "cwd": cwd,
        "settings": {},
        "protocol_version": "1",
        "shared_session_id": "kervan-team-cockpit"
    });

    conn.send_request("initialize", init_params, RequestId::Number(1))
        .await
        .map_err(|e| format!("Failed to send initialize request: {}", e))?;

    let init_resp = conn
        .recv_message()
        .await
        .map_err(|e| format!("Failed to receive initialize response: {}", e))?;

    match init_resp {
        JsonRpcMessage::Response(_) => Ok(conn),
        JsonRpcMessage::ErrorResponse(err) => Err(format!(
            "{DAEMON_INIT_REJECTION_PREFIX} {}",
            err.error.message
        )),
        _ => Err("Unexpected response from daemon during handshake".to_string()),
    }
}

/// Connect to the running Kervan daemon and complete initialization handshake.
pub async fn connect_to_daemon() -> Result<IpcConnection, String> {
    let socket_path = resolve_daemon_socket()
        .ok_or_else(|| "Could not resolve daemon socket path".to_string())?;
    connect_to_daemon_at(&socket_path).await
}
