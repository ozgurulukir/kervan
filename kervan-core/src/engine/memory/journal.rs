//! Write-ahead journal for two-file (active + archive) memory moves (#1245).
//!
//! Moving an entry touches two independent files (`memory.jsonl` and
//! `memory_archive.jsonl`); there is no cross-file transaction, so a failure
//! of the compensating write used to lose the entry (restore) or leave it in
//! both halves (archive), and a retention eviction persisted by the archive
//! write was never rolled back. The journal closes that: before either half
//! moves, the exact pre-operation entries of BOTH files are written to a
//! sibling journal (atomic temp + rename + sync). The operation then runs;
//! deleting the journal is its commit point. Any failure path rolls both
//! halves back to the journal's pre-images and only then clears it. If the
//! rollback itself fails (double failure), the journal stays on disk — a
//! durable "needs attention" marker carrying everything needed to rebuild —
//! and the next load of either store replays it deterministically before
//! reading (`recover_pending_journal`, called from both loaders).
//!
//! Invariants: a journal write failure aborts BEFORE any file moves (a
//! disk-full root loses nothing — the move never starts); replay rewrites
//! full pre-images so it is idempotent and a crash mid-replay retries
//! verbatim, and a journal left between the last write and the commit-delete
//! rolls a completed operation back to its pre-state (retryable, never
//! half-happened). The journal lives in the active file's directory under one
//! fixed name (production active/archive share a directory, so either loader
//! finds it; split-directory setups recover via the active store's loader).
//! `memory.jsonl` is single-writer (the daemon); the journal assumes the
//! same, like the in-process persist locks it complements.

use std::io::{Error as IoError, ErrorKind, Result as IoResult};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tracing::info;

use crate::engine::memory::store::{ensure_private_perms_async, temp_path_for};
use crate::engine::memory::MemoryEntry;

/// Fixed journal file name inside the active file's directory. One name for
/// the pair (not per-file) so the archive loader — same directory in
/// production — finds the same journal the store loader would.
pub(crate) const JOURNAL_FILE: &str = "memory_two_file.journal.json";

/// Pre-operation snapshot of both halves of a two-file move, plus the paths
/// recovery must rewrite. Full pre-images (not deltas) keep replay trivially
/// idempotent and restore retention evictions the archive write persisted.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct TwoFileJournal {
    /// Operation that wrote the journal (diagnostics only).
    pub(crate) op: String,
    pub(crate) active_path: PathBuf,
    pub(crate) archive_path: PathBuf,
    pub(crate) active_entries: Vec<MemoryEntry>,
    pub(crate) archive_entries: Vec<MemoryEntry>,
}

/// Journal path beside `file_path`. An empty/parent-less path (no-root
/// sentinel) yields an empty path: "no journal possible", never cwd-relative.
pub(crate) fn journal_path_for(file_path: &Path) -> PathBuf {
    match file_path.parent() {
        Some(parent) => parent.join(JOURNAL_FILE),
        None => PathBuf::new(),
    }
}

fn serialize(journal: &TwoFileJournal) -> IoResult<String> {
    serde_json::to_string(journal).map_err(|e| IoError::new(ErrorKind::InvalidData, e))
}

fn entries_body(entries: &[MemoryEntry]) -> IoResult<String> {
    let lines = entries
        .iter()
        .map(serde_json::to_string)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| IoError::new(ErrorKind::InvalidData, e))?;
    Ok(if lines.is_empty() {
        String::new()
    } else {
        lines.join("\n") + "\n"
    })
}

/// Durably write the journal through a unique sibling temp + rename, so a
/// crash mid-write never leaves a torn journal at the real path.
pub(crate) async fn write_journal_async(
    journal_path: &Path,
    journal: &TwoFileJournal,
) -> IoResult<()> {
    if journal_path.as_os_str().is_empty() {
        return Err(IoError::new(
            ErrorKind::InvalidInput,
            "no directory to write the memory two-file journal under",
        ));
    }
    let body = serialize(journal)?;
    let tmp = temp_path_for(journal_path);
    let result = async {
        use tokio::io::AsyncWriteExt;
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .await?;
        file.write_all(body.as_bytes()).await?;
        file.sync_all().await?;
        drop(file);
        ensure_private_perms_async(&tmp).await;
        tokio::fs::rename(&tmp, journal_path).await?;
        #[cfg(unix)]
        if let Some(parent) = journal_path.parent() {
            if let Ok(dir) = tokio::fs::File::open(parent).await {
                let _ = dir.sync_all().await;
            }
        }
        Ok::<(), IoError>(())
    }
    .await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(&tmp).await;
    }
    result?;
    ensure_private_perms_async(journal_path).await;
    Ok(())
}

/// Delete the journal (the commit point). Missing = success (idempotent).
pub(crate) async fn clear_journal_async(journal_path: &Path) -> IoResult<()> {
    match tokio::fs::remove_file(journal_path).await {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Replay a pending journal synchronously (loaders are synchronous
/// constructors): rewrite both files from the pre-images, then delete the
/// journal. Returns `Ok(true)` when a journal was replayed. Any failure
/// keeps the journal for the next load and surfaces the reason — callers
/// degrade their store with it instead of reading a half-moved pair.
pub(crate) fn recover_pending_journal(journal_path: &Path) -> Result<bool, String> {
    if journal_path.as_os_str().is_empty() || !journal_path.exists() {
        return Ok(false);
    }
    let shown = journal_path.display();
    let content = std::fs::read_to_string(journal_path)
        .map_err(|e| format!("cannot read recovery journal {shown}: {e}"))?;
    let journal: TwoFileJournal = serde_json::from_str(&content)
        .map_err(|e| format!("corrupt recovery journal {shown}: {e} — manual attention needed"))?;
    write_entries_sync(&journal.active_path, &journal.active_entries).map_err(|e| {
        format!(
            "journal recovery cannot rewrite {}: {e}",
            journal.active_path.display()
        )
    })?;
    write_entries_sync(&journal.archive_path, &journal.archive_entries).map_err(|e| {
        format!(
            "journal recovery cannot rewrite {}: {e}",
            journal.archive_path.display()
        )
    })?;
    std::fs::remove_file(journal_path)
        .map_err(|e| format!("journal recovery cannot clear {shown}: {e}"))?;
    info!(
        "Recovered memory two-file journal {} (op {}): both files restored to the pre-operation state",
        shown, journal.op
    );
    Ok(true)
}

/// Whole-file sync rewrite used only by recovery: unique temp, sync, rename,
/// parent sync — the same atomicity shape as the async writers.
fn write_entries_sync(path: &Path, entries: &[MemoryEntry]) -> IoResult<()> {
    let body = entries_body(entries)?;
    let tmp = temp_path_for(path);
    let result = (|| -> IoResult<()> {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        file.write_all(body.as_bytes())?;
        file.sync_all()?;
        drop(file);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&tmp, path)?;
        #[cfg(unix)]
        if let Some(parent) = path.parent() {
            if let Ok(dir) = std::fs::File::open(parent) {
                let _ = dir.sync_all();
            }
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}
