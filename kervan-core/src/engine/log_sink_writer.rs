//! Tracing `MakeWriter` adapters backed by the active daemon log sink (#813).

use std::fs::File;
use std::io::{self, Write};
use std::sync::Mutex;

use tracing_subscriber::fmt::MakeWriter;

use super::{file_cell, sink_cell};

/// Shared tracing writer routing logs to the active rotated `File` sink when
/// configured, or `io::stderr()` in CLI/systemd journal mode (#813).
#[derive(Clone, Copy, Default)]
pub struct DaemonMakeWriter;

pub enum DaemonLogWriter<'a> {
    File(&'a Mutex<Option<File>>),
    Stderr(io::Stderr),
}

impl Write for DaemonLogWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::File(cell) => {
                let mut guard = cell.lock().unwrap_or_else(|e| e.into_inner());
                match guard.as_mut() {
                    Some(f) => f.write(buf),
                    None => io::stderr().write(buf),
                }
            }
            Self::Stderr(err) => err.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::File(cell) => {
                let mut guard = cell.lock().unwrap_or_else(|e| e.into_inner());
                match guard.as_mut() {
                    Some(f) => f.flush(),
                    None => io::stderr().flush(),
                }
            }
            Self::Stderr(err) => err.flush(),
        }
    }
}

impl<'a> MakeWriter<'a> for DaemonMakeWriter {
    type Writer = DaemonLogWriter<'a>;

    fn make_writer(&'a self) -> Self::Writer {
        let kind = sink_cell()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .kind
            .clone();
        if kind == "file" {
            DaemonLogWriter::File(file_cell())
        } else {
            DaemonLogWriter::Stderr(io::stderr())
        }
    }
}
