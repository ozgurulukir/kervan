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

/// Bind a listener at the given path. Name reclamation for stale unix
/// socket files is handled by the caller (liveness probe + `remove_file`)
/// to keep the historical startup semantics.
pub fn bind(socket_path: &Path) -> io::Result<TransportListener> {
    let name = local_socket_name(socket_path)?;
    ListenerOptions::new().name(name).create_tokio()
}

/// Accept one incoming connection.
pub async fn accept(listener: &TransportListener) -> io::Result<TransportStream> {
    listener.accept().await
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
