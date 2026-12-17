//! Shared JSONL disk primitives for the memory store and its archive (#1189).
//!
//! Every whole-file write goes through a unique sibling temp file and an
//! atomic rename. Reads are one-shot and fail loudly: a missing file is an
//! empty file, but an unreadable or non-UTF-8 file is an error the caller must
//! handle instead of an empty snapshot it might later republish.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Unique sibling temp path for a whole-file rewrite. Several processes own
/// memory files, so the name carries the pid, a counter and wall-clock nanos:
/// a fixed name lets one writer truncate and publish another's partial body,
/// and a bare pid can collide with an orphan from a recycled pid (#750, #1189).
pub(super) fn temp_path_for(path: &Path) -> PathBuf {
    let suffix = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    path.with_extension(format!(
        "jsonl.tmp.{}.{}.{}",
        std::process::id(),
        nanos,
        suffix
    ))
}

/// Non-blank lines of `path`, or an empty vec when it does not exist yet.
/// Any other read error propagates to the caller; callers parse each line and
/// must refuse to rewrite a file whose contents they could not interpret.
pub(super) fn read_lines(path: &Path) -> std::io::Result<Vec<String>> {
    let content = match std::fs::read_to_string(path) {
        Ok(content) => content,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    Ok(content
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(str::to_string)
        .collect())
}

/// Write `body` to a unique sibling temp, fsync it, then rename over `path`.
/// The temp is removed on any failure, so a failed write never leaves a
/// partial body at the active path (nor a colliding fixed `.tmp` behind).
pub(super) async fn write_all_atomic(path: &Path, body: &[u8]) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt;

    if path.as_os_str().is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "no state root to write a memory file under",
        ));
    }
    let tmp = temp_path_for(path);
    let result = async {
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .await?;
        file.write_all(body).await?;
        file.sync_all().await?;
        drop(file);
        tokio::fs::rename(&tmp, path).await?;
        // Fsync the parent so the rename survives a crash. Windows has no
        // portable directory fsync; the rename remains atomic there.
        #[cfg(unix)]
        if let Some(parent) = path.parent() {
            if let Ok(dir) = tokio::fs::File::open(parent).await {
                let _ = dir.sync_all().await;
            }
        }
        Ok::<(), std::io::Error>(())
    }
    .await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(&tmp).await;
    }
    result?;
    ensure_private_perms_async(path).await;
    Ok(())
}

/// Restrict a memory file to owner-only permissions (best-effort, unix only).
pub(super) async fn ensure_private_perms_async(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = tokio::fs::metadata(path).await {
            let mut perms = meta.permissions();
            if perms.mode() & 0o777 != 0o600 {
                perms.set_mode(0o600);
                let _ = tokio::fs::set_permissions(path, perms).await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}
