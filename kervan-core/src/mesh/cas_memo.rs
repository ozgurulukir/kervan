// Publish-side CAS hash memo (#180 item 3 — resumable re-publish).
//
// Re-publishing a deliverable whose bytes did not change used to re-read,
// re-hash, and re-verify the full file on every dispatch. This memo maps a
// file's identity metadata (project, canonical path, size, mtime) to the
// sha256 computed at the last publish, so an unchanged deliverable reuses
// the digest without touching the bytes. It is path-scoped under the CAS
// store's own directory (`<store>/memo.json`) and never crosses the wire.
//
// TRUST NOTE (accepted tradeoff, ccache/make-style): the memo is LOCAL
// trusted state. A file whose content changes while keeping the exact same
// size AND mtime yields a stale sha — the same class of staleness ccache
// accepts for hit/miss decisions. This is accepted because a peer cannot
// influence memo entries (see below), and `KERVAN_CAS_FORCE_REHASH=1` is
// the escape hatch that bypasses the memo entirely.
//
// #210 discipline: memo entries are written ONLY from a locally computed
// full hash of a locally contained file. Peer-supplied or network-derived
// values never enter the memo — the manifest URN/sha a peer advertises is
// untrusted input and stays untrusted.

use std::collections::HashMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// Memo filename inside the CAS store's own directory. Digest-named blobs
/// are 64-char hex and staging files start with `.tmp-`, so this name can
/// never collide with either.
pub const CAS_MEMO_FILE: &str = "memo.json";

/// Upper bound on memo entries. At capacity the map is cleared and rebuilt
/// around the newest records: the memo is a pure local optimization, so
/// losing entries only costs a future re-hash, and a personal fleet's
/// publish volume stays far below this bound.
pub const CAS_MEMO_MAX_ENTRIES: usize = 1024;

/// On-disk memo shape (versioned for forward-compatible rewrites).
#[derive(serde::Serialize, serde::Deserialize)]
struct CasMemoFile {
    version: u32,
    entries: Vec<CasMemoRecord>,
}

/// One persisted memo record.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct CasMemoRecord {
    project: String,
    path: String,
    size: u64,
    mtime_secs: u64,
    mtime_nanos: u32,
    sha256: String,
}

/// In-memory identity key: (project, canonical path, size, mtime). The
/// project slug is part of the key namespace so two projects publishing the
/// same-path/same-metadata file never share an entry.
type MemoKey = (String, String, u64, u64, u32);

fn mtime_parts(mtime: SystemTime) -> (u64, u32) {
    match mtime.duration_since(UNIX_EPOCH) {
        Ok(d) => (d.as_secs(), d.subsec_nanos()),
        Err(_) => (0, 0),
    }
}

fn memo_key(project: &str, path: &Path, size: u64, mtime: SystemTime) -> MemoKey {
    let (secs, nanos) = mtime_parts(mtime);
    (
        project.to_string(),
        path.to_string_lossy().into_owned(),
        size,
        secs,
        nanos,
    )
}

/// The in-memory memo map. Loaded once at store construction; every
/// `record` produces a fresh snapshot the caller persists atomically.
#[derive(Default)]
pub struct CasHashMemo {
    entries: HashMap<MemoKey, String>,
}

impl CasHashMemo {
    /// Loads the memo from `<root>/memo.json`. A missing or malformed file
    /// yields an empty memo — a corrupt memo costs re-hashes, never
    /// correctness.
    pub fn load(root: &Path) -> Self {
        let bytes = match std::fs::read(root.join(CAS_MEMO_FILE)) {
            Ok(b) => b,
            Err(_) => return Self::default(),
        };
        let parsed = match serde_json::from_slice::<CasMemoFile>(&bytes) {
            Ok(f) if f.version == 1 => f,
            Ok(_) => {
                crate::log_lifecycle!(warn, "[cas-memo] unknown memo version — starting empty");
                return Self::default();
            }
            Err(e) => {
                crate::log_lifecycle!(
                    warn,
                    "[cas-memo] unreadable memo file — starting empty: {e}"
                );
                return Self::default();
            }
        };
        let mut entries = HashMap::with_capacity(parsed.entries.len());
        for rec in parsed.entries {
            entries.insert(
                (
                    rec.project,
                    rec.path,
                    rec.size,
                    rec.mtime_secs,
                    rec.mtime_nanos,
                ),
                rec.sha256,
            );
        }
        Self { entries }
    }

    /// Looks up the memoized sha for a file's current identity metadata.
    pub fn lookup(&self, key: &MemoKey) -> Option<&str> {
        self.entries.get(key).map(String::as_str)
    }

    /// Key-building convenience for [`Self::lookup`].
    pub fn lookup_for(
        &self,
        project: &str,
        path: &Path,
        size: u64,
        mtime: SystemTime,
    ) -> Option<String> {
        self.lookup(&memo_key(project, path, size, mtime))
            .map(str::to_string)
    }

    /// Records a full-hash result, clearing the map first when at capacity.
    pub fn record(&mut self, key: MemoKey, sha256: &str) {
        if self.entries.len() >= CAS_MEMO_MAX_ENTRIES {
            self.entries.clear();
        }
        self.entries.insert(key, sha256.to_string());
    }

    /// Key-building convenience for [`Self::record`].
    pub fn record_for(
        &mut self,
        project: &str,
        path: &Path,
        size: u64,
        mtime: SystemTime,
        sha256: &str,
    ) {
        self.record(memo_key(project, path, size, mtime), sha256);
    }

    /// Drops one entry (used when the store-side stat guard finds the blob
    /// evicted — a memo entry without its blob is dead weight).
    pub fn remove(&mut self, key: &MemoKey) {
        self.entries.remove(key);
    }

    /// Key-building convenience for [`Self::remove`].
    pub fn remove_for(&mut self, project: &str, path: &Path, size: u64, mtime: SystemTime) {
        self.remove(&memo_key(project, path, size, mtime));
    }

    /// Serializes the current map for persistence.
    pub fn snapshot(&self) -> Vec<u8> {
        let entries = self
            .entries
            .iter()
            .map(
                |((project, path, size, mtime_secs, mtime_nanos), sha256)| CasMemoRecord {
                    project: project.clone(),
                    path: path.clone(),
                    size: *size,
                    mtime_secs: *mtime_secs,
                    mtime_nanos: *mtime_nanos,
                    sha256: sha256.clone(),
                },
            )
            .collect();
        let file = CasMemoFile {
            version: 1,
            entries,
        };
        serde_json::to_vec(&file).unwrap_or_else(|_| b"{\"version\":1,\"entries\":[]}".to_vec())
    }

    /// Entry count (test/boundary observability).
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when the memo holds no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Atomically persists a memo snapshot (tmp + rename, mirroring the store's
/// own write convention). Runs on the blocking pool.
pub fn persist(root: &Path, snapshot: &[u8]) -> std::io::Result<()> {
    let dest = root.join(CAS_MEMO_FILE);
    let tmp = root.join(format!(".tmp-memo-{}", uuid::Uuid::new_v4()));
    {
        use std::io::Write;
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(snapshot)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, &dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(path: &str) -> MemoKey {
        memo_key("proj-x", Path::new(path), 42, UNIX_EPOCH)
    }

    /// Round-trip: a recorded entry survives persistence and a fresh load.
    /// The persistence seam (tmp+rename) is exercised with a real tempdir.
    #[test]
    fn t_memo_record_persists_and_reloads() {
        let tmp = tempfile::tempdir().unwrap();
        let mut memo = CasHashMemo::default();
        memo.record(key("/wt/exec/out/a.md"), "cafe01");
        persist(tmp.path(), &memo.snapshot()).unwrap();

        let reloaded = CasHashMemo::load(tmp.path());
        assert_eq!(reloaded.lookup(&key("/wt/exec/out/a.md")), Some("cafe01"));
        assert_eq!(reloaded.len(), 1);
    }

    /// A missing or malformed memo file loads as empty — never a panic, and
    /// lookups simply miss.
    #[test]
    fn t_memo_missing_or_malformed_file_loads_empty() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(CasHashMemo::load(tmp.path()).is_empty());

        std::fs::write(tmp.path().join(CAS_MEMO_FILE), b"{ not json").unwrap();
        let memo = CasHashMemo::load(tmp.path());
        assert!(memo.is_empty());
        assert_eq!(memo.lookup(&key("/x")), None);

        std::fs::write(
            tmp.path().join(CAS_MEMO_FILE),
            br#"{"version":99,"entries":[]}"#,
        )
        .unwrap();
        assert!(CasHashMemo::load(tmp.path()).is_empty(), "unknown version");
    }

    /// Project scoping: identical path/size/mtime under two project slugs
    /// are distinct keys — no cross-project entry sharing.
    #[test]
    fn t_memo_keys_are_project_scoped() {
        let mut memo = CasHashMemo::default();
        memo.record(key("/wt/a.md"), "aa");
        assert_eq!(
            memo.lookup(&memo_key("proj-y", Path::new("/wt/a.md"), 42, UNIX_EPOCH)),
            None,
            "another project must not see proj-x's entry"
        );
        assert_eq!(memo.lookup(&key("/wt/a.md")), Some("aa"));
    }

    /// Capacity bound: crossing `CAS_MEMO_MAX_ENTRIES` clears the stale
    /// mass while keeping the record that triggered the overflow.
    #[test]
    fn t_memo_capacity_clears_stale_entries() {
        let mut memo = CasHashMemo::default();
        for i in 0..CAS_MEMO_MAX_ENTRIES {
            memo.record(
                memo_key("p", Path::new(&format!("/f{i}")), i as u64, UNIX_EPOCH),
                "s",
            );
        }
        assert_eq!(memo.len(), CAS_MEMO_MAX_ENTRIES);
        memo.record(key("/newest"), "fresh");
        assert_eq!(
            memo.len(),
            1,
            "overflow must reset, keeping only the new record"
        );
        assert_eq!(memo.lookup(&key("/newest")), Some("fresh"));
    }
}
