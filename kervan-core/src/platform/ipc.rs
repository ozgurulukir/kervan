//! Dual-transport IPC plumbing: unix domain sockets on unix, named pipes on
//! Windows — one API, one wire format (newline-delimited JSON-RPC).
//!
//! Built on `interprocess` local sockets. On unix the local-socket name is
//! the filesystem path of the socket file (identical to the historical
//! `tokio::net::UnixListener` behavior, including the `0600` socket file
//! applied by the server after binding). On Windows the name becomes the
//! named pipe `\\.\pipe\kervan-<file_name>`.
//!
//! Streams are split with [`tokio::io::split`] (generic read/write halves),
//! preserving the previous owned-half semantics: exclusive reader, shared
//! mutex-guarded writer.

use std::io;
use std::path::Path;

use interprocess::local_socket::{
    tokio::{Listener, Stream},
    ListenerOptions, Name,
};
#[cfg(unix)]
use interprocess::local_socket::{GenericFilePath, ToFsName};
#[cfg(windows)]
use interprocess::local_socket::{GenericNamespaced, ToNsName};
use tokio::io::{ReadHalf, WriteHalf};

/// Byte stream of an IPC connection (unix: UDS stream; Windows: named-pipe
/// stream).
pub type TransportStream = Stream;

/// Accepting end of the IPC transport.
pub type TransportListener = Listener;

/// Exclusively-owned read half of a [`TransportStream`].
pub type TransportReadHalf = ReadHalf<TransportStream>;

/// Exclusively-owned write half of a [`TransportStream`].
pub type TransportWriteHalf = WriteHalf<TransportStream>;

use interprocess::local_socket::traits::tokio::{Listener as _, Stream as _};

/// Map a daemon socket path onto the platform's local-socket name.
///
/// Unix: the path itself (filesystem UDS name, no transformation). Windows:
/// `kervan-<file_name>` in the namespace, i.e. the pipe
/// `\\.\pipe\kervan-<file_name>`.
pub fn local_socket_name(socket_path: &Path) -> io::Result<Name<'_>> {
    #[cfg(unix)]
    {
        socket_path.as_os_str().to_fs_name::<GenericFilePath>()
    }
    #[cfg(windows)]
    {
        let file_name = socket_path.file_name().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("socket path has no file name: {}", socket_path.display()),
            )
        })?;
        let suffix =
            crate::platform::paths::pipe_suffix(&file_name.to_string_lossy()).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "pipe_suffix is Some on windows (unreachable)",
                )
            })?;
        suffix.to_ns_name::<GenericNamespaced>()
    }
}

/// Connect to a daemon socket at the given path (unix file path / Windows
/// pipe derived from the file name).
pub async fn connect(socket_path: &Path) -> io::Result<TransportStream> {
    let name = local_socket_name(socket_path)?;
    Stream::connect(name).await
}

/// Human-readable endpoint for a socket path: the filesystem path on unix,
/// the `\\.\pipe\<suffix>` named-pipe path on Windows.
pub fn endpoint_display(socket_path: &Path) -> String {
    #[cfg(windows)]
    {
        if let Some(suffix) = socket_path
            .file_name()
            .and_then(|n| crate::platform::paths::pipe_suffix(&n.to_string_lossy()))
        {
            return format!("\\\\.\\pipe\\{suffix}");
        }
    }
    socket_path.display().to_string()
}

/// Bind a listener at the given path. On unix `interprocess` reclaims the
/// socket file when the listener drops — a clean shutdown leaves no stale
/// file for clients to dial. Crash leftovers (no unwind, no drop) are still
/// handled by the caller's startup liveness probe + `remove_file`.
pub fn bind(socket_path: &Path) -> io::Result<TransportListener> {
    let name = local_socket_name(socket_path)?;
    let options = ListenerOptions::new().name(name);
    #[cfg(windows)]
    let options = super::ipc_windows::apply_client_ace(options)?;
    options.create_tokio()
}

/// Accept one incoming connection.
pub async fn accept(listener: &TransportListener) -> io::Result<TransportStream> {
    listener.accept().await
}

/// Outcome of identifying the process on the other end of a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerIdentity {
    /// The peer runs as the same effective user as the daemon (the only
    /// supported case). Carries the uid when the platform reports it.
    SameUser(Option<u32>),
    /// The peer runs as a different effective user; the connection must be
    /// refused (#457 finding 1).
    DifferentUser { daemon_euid: u32, peer_euid: u32 },
    /// The platform cannot report peer credentials, so the OS-level ACL on the
    /// transport is the only boundary.
    ///
    /// On Windows the named pipe is created with the daemon token's *default*
    /// DACL (owner, `SYSTEM` and `Administrators`) — not owner-only — and
    /// `PIPE_REJECT_REMOTE_CLIENTS` plus `FILE_FLAG_FIRST_PIPE_INSTANCE` are
    /// set, so a different standard user is denied by the kernel. When
    /// `KERVAN_PIPE_CLIENT_SID` is set (the installer pins the installing
    /// user's SID in the service Environment hive, #906), the DACL gains one
    /// full-control ACE for that SID so the operator's standard session
    /// reaches the daemon; every other account stays kernel-denied.
    Unknown,
    /// Unix: peer credentials are supposed to be available but the query
    /// failed. Refused rather than served — folding this into [`Self::Unknown`]
    /// would silently disable the check on the one platform where it can be
    /// authoritative.
    Unverifiable,
}

/// Should a peer with `peer_euid` be allowed to talk to a daemon running as
/// `daemon_euid`?
///
/// Pure, so the policy is testable without a second operating-system user:
/// equal uids pass, any other uid is refused.
///
/// There is deliberately no `Option` here. "No uid to compare" is not a policy
/// question this function can answer: [`peer_identity`] maps it to
/// [`PeerIdentity::Unverifiable`] and refuses the connection *before* reaching
/// this point, and on platforms without peer credentials the transport ACL
/// decides. An `Option` parameter invited a `None => true` arm that would have
/// silently disabled the check on the one platform where it is authoritative.
pub fn peer_is_trusted(peer_euid: u32, daemon_euid: u32) -> bool {
    peer_euid == daemon_euid
}

/// Identify the effective user of an accepted connection.
#[cfg(unix)]
pub fn peer_identity(stream: &TransportStream) -> PeerIdentity {
    use interprocess::local_socket::traits::StreamCommon as _;

    let daemon_euid = unsafe { libc::geteuid() };
    // An `Err` here is not "no opinion": on Linux this is `getsockopt(
    // SO_PEERCRED)`, and the failure mode of folding it into `Unknown` would be
    // to serve a connection whose identity was never established.
    let peer_euid = match stream.peer_creds() {
        // `euid()` returning `None` on a unix socket is as unverifiable as an
        // error: neither leaves an identity to compare.
        Ok(credentials) => match credentials.euid() {
            Some(euid) => euid,
            None => return PeerIdentity::Unverifiable,
        },
        Err(_) => return PeerIdentity::Unverifiable,
    };

    if !peer_is_trusted(peer_euid, daemon_euid) {
        return PeerIdentity::DifferentUser {
            daemon_euid,
            peer_euid,
        };
    }
    PeerIdentity::SameUser(Some(peer_euid))
}

/// Windows named pipes do not expose a uid to compare, so the transport ACL
/// is the boundary (see [`PeerIdentity::Unknown`] for what that ACL actually
/// is).
#[cfg(not(unix))]
pub fn peer_identity(_stream: &TransportStream) -> PeerIdentity {
    PeerIdentity::Unknown
}

/// Split a transport stream into an exclusive buffered reader and writer
/// (concurrent full-duplex use is safe). This is the single splitting funnel
/// used by the server, clients and tests.
pub fn split_stream(stream: TransportStream) -> (BufReaderTransport, BufWriterTransport) {
    let (r, w) = tokio::io::split(stream);
    (tokio::io::BufReader::new(r), tokio::io::BufWriter::new(w))
}

/// Buffered reader over a transport read half.
pub type BufReaderTransport = tokio::io::BufReader<TransportReadHalf>;

/// Buffered writer over a transport write half.
pub type BufWriterTransport = tokio::io::BufWriter<TransportWriteHalf>;

#[cfg(test)]
mod peer_identity_tests {
    use super::*;

    #[test]
    fn same_euid_is_trusted() {
        assert!(peer_is_trusted(1000, 1000));
    }

    #[test]
    fn different_euid_is_refused() {
        // Root is the case that matters: the daemon runs unprivileged, so a
        // privileged peer is still not the same identity.
        assert!(!peer_is_trusted(0, 1000));
        assert!(!peer_is_trusted(1001, 1000));
    }

    #[test]
    fn an_unreportable_euid_is_not_a_trust_decision() {
        // `peer_identity` returns `Unverifiable` and the connection is refused
        // before this policy is consulted, so there is no `None` arm to test:
        // the strictest uid this function can be handed is an unrelated one.
        assert!(!peer_is_trusted(1001, 1000));
    }

    #[cfg(unix)]
    #[test]
    fn accepted_same_process_connection_reports_this_user() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("peer.sock");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();

        runtime.block_on(async {
            let listener = bind(&path).unwrap();
            let connect_path = path.clone();
            let client = tokio::spawn(async move { connect(&connect_path).await });
            let accepted = accept(&listener).await.unwrap();
            let _client_stream = client.await.unwrap().unwrap();

            match peer_identity(&accepted) {
                PeerIdentity::SameUser(Some(uid)) => {
                    assert_eq!(uid, unsafe { libc::geteuid() });
                }
                other => panic!("expected SameUser, got {other:?}"),
            }
        });
    }

    #[cfg(windows)]
    #[test]
    fn endpoint_display_names_the_pipe() {
        let p = std::path::Path::new("C:\\Temp\\kervan-sockets\\kervan.sock");
        assert_eq!(
            super::endpoint_display(p),
            "\\\\.\\pipe\\kervan-kervan.sock"
        );
    }
}
