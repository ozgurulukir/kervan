// Regression #892: a Windows client must attempt the named-pipe connect
// instead of short-circuiting on `Path::exists()`, which is always false for
// a named pipe. Hermetic: unique pipe file-name, temp dir, no real daemon.
use kervan_core::ipc::protocol::JsonRpcMessage;
use kervan_core::ipc::server::IpcConnection;
use kervan_core::platform::ipc::{accept, bind};
use kervan_core::platform::paths::socket_fs_probe_supported;
use kervan_core::team_cli::{connect_to_daemon_at, open_daemon_transport};

fn unique_socket() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos() as u32;
    let tag = nanos ^ (std::process::id() << 16);
    let path = dir.path().join(format!("kervan-{tag:08x}.sock")); // short: macOS sun_path
    (dir, path)
}

// Test A — probe rule (transport only). Pins that the connect is attempted
// even when the path is not stat-able. Honest scope: it drives the new
// `open_daemon_transport`, so it is red only if the probe rule regresses to an
// unconditional `exists()` guard.
//
// The listener is owned by this task on purpose: `interprocess` reclaims the
// unix socket file when the listener drops, and an earlier shape moved it into
// an accept task whose completion erased the file before the trailing
// `exists()` assert ran — red on linux, invisible on Windows where both
// asserts are skipped. No acceptor is spawned at all: a listening socket
// completes the connect into its backlog, and the served connect + initialize
// handshake is Test B's job.
#[tokio::test]
async fn open_transport_ignores_the_stat_guard_when_the_probe_is_unsupported() {
    let (_dir, socket_path) = unique_socket();
    let listener = bind(&socket_path).expect("bind"); // unix: creates file; win: creates unique pipe
    if socket_fs_probe_supported() {
        assert!(
            socket_path.exists(),
            "unix bind must create the socket file the exists() guard checks"
        );
    }
    let stream = open_daemon_transport(&socket_path)
        .await
        .expect("connect must be attempted even without a stat-able path");
    drop(stream);
    drop(listener);
    if socket_fs_probe_supported() {
        // Pinned lifetime: dropping the listener reclaims the socket file, so
        // a clean shutdown leaves no stale file for clients to dial (crash
        // leftovers are still the startup liveness probe's job).
        assert!(
            !socket_path.exists(),
            "listener drop must reclaim the unix socket file"
        );
    }
}

// Test B — genuinely red at the `connect_to_daemon_at` level. Pre-fix, on
// Windows this returns `Err("Daemon socket not found at …")` without
// connecting; post-fix it connects and completes the `initialize` handshake.
// Uses the real JSON-RPC shape and the unique pipe name, so it is hermetic.
#[tokio::test]
async fn connect_to_daemon_at_reaches_a_listening_pipe_without_a_stat_able_path() {
    let (_dir, socket_path) = unique_socket();
    let listener = bind(&socket_path).expect("bind");
    let server = tokio::spawn(async move {
        let stream = accept(&listener).await.expect("accept");
        let mut conn = IpcConnection::from_stream(stream);
        match conn.recv_message().await.expect("initialize request") {
            JsonRpcMessage::Request(req) => {
                conn.send_response(req.id, serde_json::json!({"capabilities": {}}))
                    .await
                    .expect("send initialize response");
            }
            other => panic!("expected initialize request, got {other:?}"),
        }
    });
    let conn = connect_to_daemon_at(&socket_path)
        .await
        .expect("connect + initialize must succeed with no stat-able path");
    drop(conn);
    server.await.unwrap();
}

// Test C — unix keeps the `exists()` guard byte-for-byte: a missing socket
// file short-circuits to the "not found" error without any connect attempt
// (the Windows half of the probe rule — skip the guard, let absence surface
// from the transport — is Test A's job). Unix-only, because that is the only
// side where the guard runs.
#[cfg(unix)]
#[tokio::test]
async fn open_transport_reports_absence_for_a_missing_unix_socket_file() {
    let (_dir, socket_path) = unique_socket(); // never bound: the path does not exist
    let err = open_daemon_transport(&socket_path)
        .await
        .expect_err("missing unix socket file must fail the exists() guard");
    assert!(
        err.contains("Daemon socket not found"),
        "unexpected error: {err}"
    );
}
