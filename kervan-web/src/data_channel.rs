//! SmartUI live data channel — read/watch an explicit allowlist of local state
//! files so bound panels re-render on change. Gateway-only: the daemon is not
//! involved. Port of `gateways/web/src/dataChannel.ts`.
//!
//! Deny by default (#467): only the exact artifacts in `DATA_ALLOWED_FILES` are
//! served. The policy and containment live in `data_path`, watched files in
//! `data_watch`; this module owns the wire protocol and file parsing.

use crate::data_watch::ConnectionWatches;
use crate::sink::MessageSink;
use serde_json::{json, Value};
use std::fmt;
use std::io;
use std::path::Path;
use std::sync::Arc;
use tokio::io::AsyncReadExt;

pub use crate::data_path::{
    is_data_path_allowed, resolve_data_root, safe_data_path, DATA_ALLOWED_FILES,
};

/// Updates are pushed in one message — refuse to buffer more than 2 MiB.
pub const MAX_DATA_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// Explicit backstop for the day the allowlist grows (#467).
pub const MAX_DATA_WATCHES_PER_CONNECTION: usize = 64;

#[derive(Debug)]
pub enum DataError {
    Io(io::Error),
    NotFound,
    TooLarge,
    Json(serde_json::Error),
    Symlink,
}

impl fmt::Display for DataError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => write!(f, "file larger than the {MAX_DATA_FILE_BYTES} byte cap"),
            Self::Symlink => write!(f, "refusing to follow a symlink"),
            Self::NotFound => write!(f, "file not found"),
            Self::Io(error) => write!(f, "{error}"),
            Self::Json(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for DataError {}

impl From<io::Error> for DataError {
    fn from(error: io::Error) -> Self {
        if error.kind() == io::ErrorKind::NotFound {
            Self::NotFound
        } else {
            Self::Io(error)
        }
    }
}

impl From<serde_json::Error> for DataError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

/// One incoming `data` message. Unknown-typed fields fail closed to defaults.
pub struct DataMsg {
    pub id: String,
    pub op: String,
    pub path: String,
    pub tail: Option<Value>,
}

impl DataMsg {
    pub fn from_value(value: &Value) -> Self {
        Self {
            id: value
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            op: value
                .get("op")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            path: value
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            tail: value.get("tail").cloned(),
        }
    }
}

/// Test seams for `handle_data_action` — production uses the constants.
pub struct DataOpts {
    pub allowed: &'static [&'static str],
    pub max_watches: usize,
}

impl Default for DataOpts {
    fn default() -> Self {
        Self {
            allowed: DATA_ALLOWED_FILES,
            max_watches: MAX_DATA_WATCHES_PER_CONNECTION,
        }
    }
}

/// Clamp the optional tail param to 1..=1000; `None` when absent or invalid.
pub fn parse_tail(value: Option<&Value>) -> Option<usize> {
    let number = value?.as_f64()?;
    if !number.is_finite() {
        return None;
    }
    Some((number.floor() as usize).clamp(1, 1000))
}

/// Open a file, refusing to follow a symlink in its final component (#535).
/// `O_NOFOLLOW` closes the race atomically on POSIX; the `lstat` check is the
/// portable half and holds where the flag is unavailable.
#[cfg(unix)]
fn open_no_follow(path: &Path) -> Result<std::fs::File, DataError> {
    use std::os::unix::fs::OpenOptionsExt;
    if std::fs::symlink_metadata(path)?.file_type().is_symlink() {
        return Err(DataError::Symlink);
    }
    Ok(std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?)
}

#[cfg(not(unix))]
fn open_no_follow(path: &Path) -> Result<std::fs::File, DataError> {
    if std::fs::symlink_metadata(path)?.file_type().is_symlink() {
        return Err(DataError::Symlink);
    }
    Ok(std::fs::File::open(path)?)
}

/// Parse an allowlisted file into the JSON/JSONL/raw value pushed to clients.
pub async fn parse_data_file(path: &Path, tail: Option<usize>) -> Result<Value, DataError> {
    let owned = path.to_path_buf();
    let std_file = tokio::task::spawn_blocking(move || open_no_follow(&owned))
        .await
        .map_err(|error| DataError::Io(io::Error::other(error)))??;
    let file = tokio::fs::File::from_std(std_file);
    // Bound the read itself, not just metadata: a writer can grow the file
    // between stat and read, and Node's `readFile("utf8")` is lossy on bad
    // bytes, so mirror that with from_utf8_lossy.
    let mut bounded = file.take(MAX_DATA_FILE_BYTES + 1);
    let mut bytes = Vec::new();
    bounded.read_to_end(&mut bytes).await?;
    if bytes.len() as u64 > MAX_DATA_FILE_BYTES {
        return Err(DataError::TooLarge);
    }
    let raw = String::from_utf8_lossy(&bytes);

    let name = path.to_string_lossy();
    if name.ends_with(".jsonl") {
        let mut rows: Vec<Value> = raw
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).unwrap_or_else(|_| json!({ "line": line })))
            .collect();
        if let Some(n) = tail {
            let skip = rows.len().saturating_sub(n);
            rows.drain(..skip);
        }
        return Ok(Value::Array(rows));
    }
    if name.ends_with(".json") {
        return Ok(serde_json::from_str(&raw)?);
    }
    Ok(Value::String(raw.into_owned()))
}

/// Handle one `data` message. Errors and snapshots are replies on `sink` — the
/// function never propagates a client-facing failure as a task error.
pub async fn handle_data_action(
    root: Option<&Path>,
    watches: &mut ConnectionWatches,
    sink: Arc<dyn MessageSink>,
    msg: DataMsg,
    opts: &DataOpts,
) {
    if msg.id.is_empty() {
        return;
    }
    let reply = |extra: Value| {
        let mut map = serde_json::Map::new();
        map.insert("type".into(), json!("data"));
        map.insert("id".into(), json!(msg.id));
        if let Some(fields) = extra.as_object() {
            for (key, value) in fields {
                map.insert(key.clone(), value.clone());
            }
        }
        sink.send(&Value::Object(map).to_string());
    };

    // A null root would resolve every candidate against the gateway cwd, so the
    // channel refuses instead of serving files it cannot contain (#669).
    let Some(root) = root else {
        reply(
            json!({"op": "error", "message": "No state root: neither KERVAN_HOME nor HOME/USERPROFILE is set, so the live data channel is disabled"}),
        );
        return;
    };
    let user_home = kervan_core::brand_home::user_home_opt();
    let Some(resolved) = safe_data_path(root, &msg.path, user_home.as_deref()) else {
        reply(json!({"op": "error", "message": "Path outside the data root"}));
        return;
    };
    if !crate::data_path::is_data_path_allowed_in(root, &resolved, opts.allowed) {
        reply(json!({"op": "error", "message": "File is not on the data allowlist"}));
        return;
    }
    if msg.op == "unwatch" {
        watches.unbind(&resolved);
        return;
    }
    if !watches.has(&resolved) && watches.len() >= opts.max_watches {
        reply(
            json!({"op": "error", "message": format!("Watch cap reached ({} files per connection)", opts.max_watches)}),
        );
        return;
    }
    let tail = parse_tail(msg.tail.as_ref());
    let body = match parse_data_file(&resolved, tail).await {
        Ok(body) => body,
        Err(error) => {
            reply(json!({"op": "error", "message": error.to_string()}));
            return;
        }
    };
    reply(json!({"op": "snapshot", "path": resolved.to_string_lossy(), "body": body}));
    if watches.has(&resolved) {
        return; // already watched — first tail wins
    }
    watches.bind(resolved, msg.id, tail, sink);
}

/// Tear down every watch for a disconnected socket.
pub fn close_data_watchers(mut watches: ConnectionWatches) {
    watches.close_all();
}

#[cfg(test)]
#[path = "data_channel_tests.rs"]
mod tests;
