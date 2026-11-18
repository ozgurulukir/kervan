// In-Mesh Content-Addressed Storage (CAS) Deliverable Transfer (Plan 23E)
//
// Chunked, SHA-256-verified, resumable artifact fetch over the existing mesh
// session multiplex (Stream 0x06, see [`crate::mesh::framing::CAS_STREAM_ID`]).
// A receiver requests an artifact by URN + expected digest; the sender streams
// 44 KiB chunks; the receiver assembles them into a staged file, verifies the
// rolling SHA-256 against the expected digest, and atomically promotes the
// staging file into the content-addressed cache on success. Any mismatch,
// oversize, or unauthorized request fails closed: the staging file is purged
// and the transfer is rejected.
//
// Authorization rides the mesh trust model on BOTH identifiers (issue #447):
// the serving node checks the caller's tenant boundary
// (`MeshPeer::allows_project`) against the request URN, AND consults a
// persistent sha -> project attribution index so a blob is only ever served
// to a request whose URN names a project the blob was published under. A
// peer pinned to project A cannot obtain a project-B blob by sending a
// project-A URN with a B digest: the digest alone never authorizes a serve.
// Blobs present on disk without an attribution entry (legacy flat blobs,
// interrupted writes) fail closed — they serve only to peers whose allowlist
// covers every project ("*"). A hard per-transfer size cap plus a store-level
// byte budget with LRU eviction bound resource abuse.

use super::cas_memo::CasHashMemo;
use crate::mesh::peers::MeshPeer;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;
use tokio::io::AsyncReadExt;

/// Chunk size for CAS streaming.
///
/// Bounded by the Noise XX transport message ceiling: snow rejects a payload
/// whose plaintext exceeds `MAXMSGLEN - TAGLEN` (65535 - 16 bytes). The frame is
/// JSON-serialized with a base64-encoded chunk, so the raw chunk must stay well
/// under that ceiling after base64 expansion. 44 KiB keeps the on-wire frame
/// comfortably below 64 KiB even with urn/transfer-id overhead.
pub const CAS_CHUNK_SIZE: usize = 44 * 1024;

/// Hard ceiling on a single CAS transfer, bounding resource abuse (256 MiB).
/// The serving node refuses larger artifacts and the receiving node aborts
/// accumulation past this limit.
pub const CAS_MAX_TRANSFER_BYTES: usize = 256 * 1024 * 1024;

/// Default store-level byte budget for the CAS blob cache (512 MiB). When
/// the total size of verified blobs exceeds the budget, the least-recently
/// used blobs (by filesystem mtime) are evicted on commit and at startup.
/// A configured budget of 0 disables enforcement (unbounded store).
pub const DEFAULT_CAS_BUDGET_BYTES: u64 = 512 * 1024 * 1024;

/// Attribution-index filename inside the CAS store's own directory. Digest
/// blobs are 64-char hex and staging files start with `.tmp-`, so this name
/// never collides with either.
pub const CAS_ATTRIBUTION_FILE: &str = "attribution.json";

/// Persistent sha -> project attribution index (issue #447). Every blob the
/// store provisions (worker publish, inbound transfer commit) records the
/// project slug of the URN it was published under; the serve path consults
/// the index so the request URN's project must corroborate the digest.
/// Entries are written ONLY from the locally minted publish URN / locally
/// resolved fetch URN — never from a peer-supplied free-form value (#210
/// discipline). On-disk shape is versioned like `cas_memo`.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct CasAttributionFile {
    version: u32,
    /// sha256 -> project slugs the blob was published under.
    projects: HashMap<String, Vec<String>>,
}

/// In-memory attribution map, loaded once at store construction.
#[derive(Default)]
struct CasAttribution {
    projects: HashMap<String, Vec<String>>,
}

impl CasAttribution {
    fn load(root: &Path) -> Self {
        let bytes = match std::fs::read(root.join(CAS_ATTRIBUTION_FILE)) {
            Ok(b) => b,
            Err(_) => return Self::default(),
        };
        let parsed = match serde_json::from_slice::<CasAttributionFile>(&bytes) {
            Ok(f) if f.version == 1 => f,
            Ok(_) => {
                eprintln!("[cas-attribution] unknown attribution version — starting empty");
                return Self::default();
            }
            Err(e) => {
                eprintln!("[cas-attribution] unreadable attribution file — starting empty: {e}");
                return Self::default();
            }
        };
        Self {
            projects: parsed.projects,
        }
    }

    fn snapshot(&self) -> CasAttributionFile {
        CasAttributionFile {
            version: 1,
            projects: self.projects.clone(),
        }
    }

    fn record(&mut self, sha256: &str, project: &str) {
        let key = sanitize_sha(sha256);
        let entry = self.projects.entry(key).or_default();
        if !entry.iter().any(|p| p.eq_ignore_ascii_case(project)) {
            entry.push(project.to_string());
        }
    }

    fn has(&self, sha256: &str, project: &str) -> bool {
        self.projects
            .get(&sanitize_sha(sha256))
            .is_some_and(|projects| projects.iter().any(|p| p.eq_ignore_ascii_case(project)))
    }

    /// Drops the entries for `shas` (eviction bookkeeping). Returns `true`
    /// when anything was removed.
    fn remove_all(&mut self, shas: &[String]) -> bool {
        let mut changed = false;
        for sha in shas {
            changed |= self.projects.remove(sha).is_some();
        }
        changed
    }
}

/// Persists the attribution snapshot atomically (tmp + rename). Failure is
/// non-fatal: the entry stays live in memory and a lost file only costs
/// fail-closed serving of those blobs after a restart.
fn persist_attribution(root: &Path, snapshot: &CasAttributionFile) -> std::io::Result<()> {
    let tmp = root.join(format!(".tmp-attr-{}", uuid::Uuid::new_v4()));
    {
        let mut f = std::fs::File::create(&tmp)?;
        serde_json::to_writer(&mut f, snapshot)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, root.join(CAS_ATTRIBUTION_FILE))
}

/// True when `peer`'s tenant allowlist covers EVERY project (`"*"` wildcard,
/// non-Untrusted tier) — the only case legacy unattributed blobs serve
/// (issue #447 migration: flat blobs with no attribution entry fail closed
/// for scoped peers).
pub fn peer_allows_all_projects(peer: &MeshPeer) -> bool {
    peer.trust_tier != crate::mesh::peers::TrustTier::Untrusted
        && peer.allowed_projects.iter().any(|p| p == "*")
}

/// Outcome of writing one chunk into a [`CasStagingReceiver`].
#[derive(Debug, PartialEq, Eq)]
pub enum ChunkOutcome {
    /// More chunks expected.
    More,
    /// Final chunk written; digest matches the expected SHA-256.
    Complete { digest: String },
    /// Final chunk written; digest does NOT match the expected SHA-256.
    ChecksumMismatch { digest: String },
}

/// Transfer-level errors surfaced to the caller of `fetch_artifact`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CasTransferError {
    /// Peer is not authorized for the artifact's project (tenant boundary).
    Unauthorized(String),
    /// Serving node has no such artifact.
    NotFound(String),
    /// Artifact exceeds the configured size cap.
    Oversize { size: u64, cap: usize },
    /// Reassembled bytes failed SHA-256 verification.
    ChecksumMismatch { expected: String, actual: String },
    /// Connection dropped or transfer cancelled before completion.
    Aborted(String),
    /// Local I/O or serialization failure.
    Internal(String),
}

impl std::fmt::Display for CasTransferError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CasTransferError::Unauthorized(p) => {
                write!(
                    f,
                    "peer is not authorized for project '{p}' (tenant boundary, fail-closed)"
                )
            }
            CasTransferError::NotFound(u) => write!(f, "artifact '{u}' not found on peer"),
            CasTransferError::Oversize { size, cap } => {
                write!(f, "artifact size {size} exceeds CAS cap {cap}")
            }
            CasTransferError::ChecksumMismatch { expected, actual } => {
                write!(
                    f,
                    "CAS checksum mismatch: expected {expected}, got {actual}"
                )
            }
            CasTransferError::Aborted(r) => write!(f, "CAS transfer aborted: {r}"),
            CasTransferError::Internal(r) => write!(f, "CAS internal error: {r}"),
        }
    }
}

impl std::error::Error for CasTransferError {}

/// Receiver → sender request to stream an artifact.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FetchArtifactRequest {
    /// Correlates chunks and the final ack for this transfer.
    pub transfer_id: String,
    /// Content URN, e.g. `urn:kervan:artifact:<project>:<id>`.
    pub urn: String,
    /// Expected SHA-256 hex digest of the full artifact.
    pub expected_sha256: String,
    /// Byte offset to resume from (0 for a fresh transfer).
    pub start_offset: u64,
}

/// Sender → receiver streaming chunk.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ArtifactChunkFrame {
    pub transfer_id: String,
    pub urn: String,
    /// Byte offset this chunk begins at in the reassembled file.
    pub offset: u64,
    /// True on the final chunk.
    pub is_last: bool,
    /// Chunk bytes, base64-encoded.
    pub data_base64: String,
}

/// Receiver → sender final hash acknowledgment.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CasAck {
    pub transfer_id: String,
    pub urn: String,
    /// Whether the transfer was accepted and verified.
    pub ok: bool,
    /// Final SHA-256 hex digest (empty on refusal).
    pub sha256: String,
    /// Human-readable refusal reason when `ok == false`.
    pub reason: Option<String>,
}

/// Content-addressed local cache. Verified artifacts live at `<root>/<sha256>`;
/// in-flight staging files live at `<root>/.tmp-<id>`; the publish-side hash
/// memo persists at `<root>/memo.json` (`mesh::cas_memo`) and the serve-side
/// sha -> project attribution index at `<root>/attribution.json` (issue #447).
#[derive(Clone)]
pub struct CasStore {
    root: PathBuf,
    // Shared across clones: production hands clones of ONE store to the
    // worker and the router, and they must observe the same memo (#180).
    memo: Arc<Mutex<CasHashMemo>>,
    memo_hits: Arc<AtomicU64>,
    memo_misses: Arc<AtomicU64>,
    // Serve-time tenant attribution (#447): shared across clones for the
    // same reason as the memo — the worker, the router and the serve
    // handler must observe one attribution map.
    attribution: Arc<Mutex<CasAttribution>>,
    /// Store-level byte budget (0 = unbounded). Blobs beyond it are evicted
    /// least-recently-used on commit and at startup.
    budget_bytes: u64,
}

impl CasStore {
    /// Opens (creating if needed) the cache directory at `root` with the
    /// default store budget ([`DEFAULT_CAS_BUDGET_BYTES`]).
    pub fn new(root: impl Into<PathBuf>) -> std::io::Result<Self> {
        Self::with_budget(root, DEFAULT_CAS_BUDGET_BYTES)
    }

    /// Opens the cache directory at `root` with an explicit store-level byte
    /// budget (`0` disables enforcement). Startup eviction runs immediately,
    /// so a store left over the budget is trimmed before it serves.
    pub fn with_budget(root: impl Into<PathBuf>, budget_bytes: u64) -> std::io::Result<Self> {
        let root = root.into();
        std::fs::create_dir_all(&root)?;
        let memo = CasHashMemo::load(&root);
        let attribution = CasAttribution::load(&root);
        let store = Self {
            root,
            memo: Arc::new(Mutex::new(memo)),
            memo_hits: Arc::new(AtomicU64::new(0)),
            memo_misses: Arc::new(AtomicU64::new(0)),
            attribution: Arc::new(Mutex::new(attribution)),
            budget_bytes,
        };
        store.enforce_budget();
        Ok(store)
    }

    /// Absolute path to the verified cache entry for `sha256`.
    pub fn cache_path(&self, sha256: &str) -> PathBuf {
        self.root.join(sanitize_sha(sha256))
    }

    /// Whether a verified artifact for `sha256` is already cached.
    pub fn contains(&self, sha256: &str) -> bool {
        self.cache_path(sha256).exists()
    }

    /// Reads a cached artifact's bytes.
    pub fn read(&self, sha256: &str) -> std::io::Result<Vec<u8>> {
        std::fs::read(self.cache_path(sha256))
    }

    /// Atomically writes bytes into the cache under `sha256` (tmp + rename).
    /// The blob carries NO project attribution: only peers whose allowlist
    /// covers every project can ever have it served (fail-closed legacy path).
    pub fn write_bytes(&self, sha256: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
        let dest = self.cache_path(sha256);
        let tmp = self.staging_path(&format!("write-{}", uuid::Uuid::new_v4()));
        {
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(bytes)?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp, &dest)?;
        self.enforce_budget();
        Ok(dest)
    }

    // ---- #447: serve-time tenant attribution ----------------------------

    /// Records (in memory) that `sha256` was provisioned under `project`'s
    /// URN namespace. Callers follow up with [`Self::persist_attribution`]
    /// for durability; an unpersisted entry costs fail-closed serving after
    /// a restart, never a wrong serve.
    pub fn record_attribution(&self, sha256: &str, project: &str) {
        let mut attribution = self.attribution.lock().unwrap_or_else(|e| e.into_inner());
        attribution.record(sha256, project);
    }

    /// Records `sha256` under `project` and persists the attribution snapshot
    /// atomically (tmp + rename on the blocking pool). Failure is non-fatal.
    pub async fn attribute(&self, sha256: &str, project: &str) {
        let snapshot = {
            let mut attribution = self.attribution.lock().unwrap_or_else(|e| e.into_inner());
            attribution.record(sha256, project);
            attribution.snapshot()
        };
        let root = self.root.clone();
        let persisted =
            tokio::task::spawn_blocking(move || persist_attribution(&root, &snapshot)).await;
        if let Err(e) = persisted
            .map_err(|e| e.to_string())
            .and_then(|r| r.map_err(|e| e.to_string()))
        {
            eprintln!("[cas-attribution] persist failed (entry stays in memory): {e}");
        }
    }

    /// Whether `sha256` was provisioned under `project`'s URN namespace
    /// (case-insensitive, mirroring `MeshPeer::allows_project`).
    pub fn is_attributed(&self, sha256: &str, project: &str) -> bool {
        let attribution = self.attribution.lock().unwrap_or_else(|e| e.into_inner());
        attribution.has(sha256, project)
    }

    /// Serve-time resolution (#447): the cache path for `sha256` ONLY when the
    /// blob exists AND the request URN's project corroborates the blob's
    /// recorded attribution. Unattributed blobs (legacy flat files, lost
    /// index) serve only when `allow_unattributed` is set — the router passes
    /// `peer_allows_all_projects(&peer)`, so scoped peers fail closed.
    /// Malformed URNs (no project part) fail closed outright.
    pub fn serve_path(&self, urn: &str, sha256: &str, allow_unattributed: bool) -> Option<PathBuf> {
        let project = extract_project_from_urn(urn)?;
        let path = self.cache_path(sha256);
        if !path.is_file() {
            return None;
        }
        if self.is_attributed(sha256, &project) {
            return Some(path);
        }
        if allow_unattributed {
            return Some(path);
        }
        None
    }

    // ---- #447 finding 3: store-level byte budget ------------------------

    /// Total bytes currently occupied by verified blobs (staging files,
    /// memo and attribution metadata excluded).
    pub fn store_size_bytes(&self) -> u64 {
        self.blob_inventory().iter().map(|(_, size, _)| *size).sum()
    }

    /// The store-level byte budget (`0` = unbounded).
    pub fn budget_bytes(&self) -> u64 {
        self.budget_bytes
    }

    /// `(path, size, mtime)` of every verified blob in the store, oldest
    /// first. A blob is any root-level file whose name is a plausible digest
    /// (alnum, 8..=128 chars) — memo/attribution JSON and `.tmp-*` staging
    /// files never match.
    fn blob_inventory(&self) -> Vec<(PathBuf, u64, SystemTime)> {
        let Ok(entries) = std::fs::read_dir(&self.root) else {
            return Vec::new();
        };
        let mut blobs = Vec::new();
        for entry in entries.filter_map(|e| e.ok()) {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_digest_name = name.len() >= 8
                && name.len() <= 128
                && name.chars().all(|c| c.is_ascii_alphanumeric());
            if !is_digest_name {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            blobs.push((path, meta.len(), mtime));
        }
        blobs.sort_by_key(|(_, _, mtime)| *mtime);
        blobs
    }

    /// Evicts least-recently-used blobs (by filesystem mtime) until the store
    /// is back under its byte budget, then prunes the attribution index of
    /// evicted digests. `budget == 0` disables enforcement. Runs on the
    /// caller's (blocking) context — the store's write paths all execute on
    /// the blocking pool or at startup.
    fn enforce_budget(&self) {
        if self.budget_bytes == 0 {
            return;
        }
        let blobs = self.blob_inventory();
        let mut total: u64 = blobs.iter().map(|(_, size, _)| *size).sum();
        if total <= self.budget_bytes {
            return;
        }
        let mut evicted: Vec<String> = Vec::new();
        for (path, size, _) in blobs {
            if total <= self.budget_bytes {
                break;
            }
            if std::fs::remove_file(&path).is_ok() {
                total = total.saturating_sub(size);
                if let Some(name) = path.file_name() {
                    evicted.push(name.to_string_lossy().into_owned());
                }
            }
        }
        if !evicted.is_empty() {
            eprintln!(
                "[cas-store] budget {} bytes exceeded — evicted {} blob(s), store now {total} bytes",
                self.budget_bytes,
                evicted.len()
            );
            let snapshot = {
                let mut attribution = self.attribution.lock().unwrap_or_else(|e| e.into_inner());
                attribution.remove_all(&evicted);
                attribution.snapshot()
            };
            if let Err(e) = persist_attribution(&self.root, &snapshot) {
                eprintln!("[cas-attribution] post-eviction persist failed: {e}");
            }
        }
    }

    /// Path for an in-flight staging file identified by `id`.
    pub fn staging_path(&self, id: &str) -> PathBuf {
        self.root.join(format!(".tmp-{id}"))
    }

    /// Streams `src` into the cache under `sha256` through a staging file,
    /// hashing on the fly with a bounded copy buffer (memory never grows with
    /// file size). `src` is re-verified as a regular non-symlink file at read
    /// time — the earlier async verdict and this blocking read can be seconds
    /// apart. The rename happens only when the streamed digest matches
    /// `sha256` AND the byte count stayed within `max_bytes`, so a file swapped
    /// or grown mid-copy never lands in the cache under a digest it does not
    /// match. Returns the stored byte count.
    pub fn write_file_verified(
        &self,
        sha256: &str,
        src: &Path,
        max_bytes: usize,
    ) -> std::io::Result<u64> {
        let meta = std::fs::symlink_metadata(src)?;
        if meta.is_symlink() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "path is a symlink at read time",
            ));
        }
        if !meta.is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "path is not a regular file at read time",
            ));
        }
        let dest = self.cache_path(sha256);
        let tmp = self.staging_path(&format!("pub-{}", uuid::Uuid::new_v4()));
        let copied = (|| -> std::io::Result<u64> {
            let mut reader = std::io::BufReader::new(std::fs::File::open(src)?);
            let mut writer = std::fs::File::create(&tmp)?;
            let mut hasher = Sha256::new();
            let mut buf = vec![0u8; CAS_CHUNK_SIZE];
            let mut total: u64 = 0;
            loop {
                let n = reader.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                total += n as u64;
                if total > max_bytes as u64 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!("file grew past the {max_bytes}-byte CAS cap during publication"),
                    ));
                }
                hasher.update(&buf[..n]);
                writer.write_all(&buf[..n])?;
            }
            writer.sync_all()?;
            drop(writer);
            let got = hasher
                .finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>();
            if !got.eq_ignore_ascii_case(sha256) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("file mutated during publication (digest now {got})"),
                ));
            }
            std::fs::rename(&tmp, &dest)?;
            Ok(total)
        })();
        if copied.is_ok() {
            self.enforce_budget();
        } else {
            let _ = std::fs::remove_file(&tmp);
        }
        copied
    }

    // ---- #180 item 3: publish-side hash memo (resumable re-publish) ----

    /// Memo lookup for the publish loop: returns the sha256 a file carried
    /// at its last publish when its identity metadata (project, canonical
    /// path, size, mtime) is unchanged AND the blob still exists in this
    /// store — the stat guard turns an evicted blob into a miss so the
    /// caller falls back to the full hash + verified write. A hit lets the
    /// publish loop skip re-reading/re-hashing unchanged deliverables
    /// entirely. Trust model and escape hatch: see `mesh::cas_memo`.
    pub fn memo_lookup_sha(
        &self,
        project: &str,
        canon_path: &Path,
        size: u64,
        mtime: SystemTime,
    ) -> Option<String> {
        let sha256 = {
            let memo = self.memo.lock().unwrap_or_else(|e| e.into_inner());
            memo.lookup_for(project, canon_path, size, mtime)
        };
        match sha256 {
            Some(sha256) if self.contains(&sha256) => {
                self.memo_hits.fetch_add(1, Ordering::Relaxed);
                Some(sha256)
            }
            Some(stale) => {
                // Entry present, blob gone (eviction): dead entry — prune it
                // and take the full path. The blob stat runs OUTSIDE the
                // mutex (§3.D: no blocking file I/O under a lock); the prune
                // re-locks and only removes the entry when it still carries
                // the stale sha, so a concurrent record that refreshed the
                // same key between the two locks survives.
                let mut memo = self.memo.lock().unwrap_or_else(|e| e.into_inner());
                if memo.lookup_for(project, canon_path, size, mtime).as_deref()
                    == Some(stale.as_str())
                {
                    memo.remove_for(project, canon_path, size, mtime);
                }
                self.memo_misses.fetch_add(1, Ordering::Relaxed);
                None
            }
            None => {
                self.memo_misses.fetch_add(1, Ordering::Relaxed);
                None
            }
        }
    }

    /// Records a freshly computed full hash and persists the memo snapshot
    /// atomically (tmp + rename on the blocking pool — the mutex is never
    /// held across the await). Persistence failure is non-fatal: the entry
    /// stays live in memory and a lost file only costs a future re-hash.
    pub async fn memo_record_sha(
        &self,
        project: &str,
        canon_path: &Path,
        size: u64,
        mtime: SystemTime,
        sha256: &str,
    ) {
        let snapshot = {
            let mut memo = self.memo.lock().unwrap_or_else(|e| e.into_inner());
            memo.record_for(project, canon_path, size, mtime, sha256);
            memo.snapshot()
        };
        let root = self.root.clone();
        let persisted =
            tokio::task::spawn_blocking(move || super::cas_memo::persist(&root, &snapshot)).await;
        if let Err(e) = persisted
            .map_err(|e| e.to_string())
            .and_then(|r| r.map_err(|e| e.to_string()))
        {
            eprintln!("[cas-memo] persist failed (memo stays in memory): {e}");
        }
    }

    /// Test-observable memo counters `(hits, misses)` for the publish path.
    /// A hit is only ever recorded after the blob stat-verified present, so
    /// `hits` counts publish loop iterations that skipped the full re-hash.
    pub fn memo_stats(&self) -> (u64, u64) {
        (
            self.memo_hits.load(Ordering::Relaxed),
            self.memo_misses.load(Ordering::Relaxed),
        )
    }
}

/// Reassembles an artifact on the receiving side, verifying integrity before
/// promotion into the content-addressed cache.
pub struct CasStagingReceiver {
    expected_sha256: String,
    staging_path: PathBuf,
    file: std::fs::File,
    hasher: Sha256,
    received: u64,
    finalized: bool,
}

impl CasStagingReceiver {
    /// Begins a fresh staging file for a full transfer.
    pub fn new(store: &CasStore, expected_sha256: &str) -> std::io::Result<Self> {
        let staging_path = store.staging_path(&format!("recv-{}", uuid::Uuid::new_v4()));
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&staging_path)?;
        Ok(Self {
            expected_sha256: expected_sha256.to_string(),
            staging_path,
            file,
            hasher: Sha256::new(),
            received: 0,
            finalized: false,
        })
    }

    /// Resumes from a partial staging file that already holds `received` bytes
    /// of the artifact (e.g. after an interrupted transfer). The hasher and
    /// byte counter are seeded from the existing content.
    pub fn resume(expected_sha256: &str, partial_path: &Path) -> std::io::Result<Self> {
        let mut buf = Vec::new();
        std::fs::File::open(partial_path)?.read_to_end(&mut buf)?;
        let mut hasher = Sha256::new();
        hasher.update(&buf);
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(partial_path)?;
        Ok(Self {
            expected_sha256: expected_sha256.to_string(),
            staging_path: partial_path.to_path_buf(),
            file,
            hasher,
            received: buf.len() as u64,
            finalized: false,
        })
    }

    /// Writes one chunk at `offset`. Chunks must arrive contiguously — the
    /// rolling hash covers exactly the bytes written so far, so a gap, overlap,
    /// or out-of-order chunk is rejected outright. On the final chunk, verifies
    /// the rolling SHA-256 against the expected digest and returns the outcome.
    pub fn write_chunk(
        &mut self,
        offset: u64,
        data: &[u8],
        is_last: bool,
    ) -> std::io::Result<ChunkOutcome> {
        if offset != self.received {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "non-contiguous chunk: offset {offset} does not follow {} bytes already received",
                    self.received
                ),
            ));
        }
        self.file.seek(SeekFrom::Start(offset))?;
        self.file.write_all(data)?;
        self.file.flush()?;
        self.hasher.update(data);
        self.received += data.len() as u64;

        if !is_last {
            return Ok(ChunkOutcome::More);
        }
        let digest = self
            .hasher
            .clone()
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        self.finalized = digest.eq_ignore_ascii_case(&self.expected_sha256);
        if self.finalized {
            Ok(ChunkOutcome::Complete { digest })
        } else {
            Ok(ChunkOutcome::ChecksumMismatch { digest })
        }
    }

    /// Bytes received so far (used for the size-cap check on the receiver).
    pub fn received(&self) -> u64 {
        self.received
    }

    /// Expected digest, used to compute the promotion target path.
    pub fn expected_sha256(&self) -> &str {
        &self.expected_sha256
    }

    /// Staging file path.
    pub fn staging_path(&self) -> &Path {
        &self.staging_path
    }

    /// Promotes the staging file into the verified cache, returning the cache
    /// path. The promoted blob carries no project attribution — the receiver
    /// records it (from the fetch URN) via `CasStore::attribute` right after
    /// a successful commit, so an unattributed blob fails closed at serve
    /// time (issue #447).
    pub fn commit(&self, store: &CasStore) -> std::io::Result<PathBuf> {
        let dest = store.cache_path(&self.expected_sha256);
        std::fs::rename(&self.staging_path, &dest)?;
        store.enforce_budget();
        Ok(dest)
    }

    /// Removes the staging file (on rejection or abort).
    pub fn purge(&self) {
        let _ = std::fs::remove_file(&self.staging_path);
    }
}

/// Async closure resolving an artifact URN (and expected digest) to the
/// serving node's on-disk blob path. The trailing flag is the allow-all
/// migration switch (`peer_allows_all_projects(&peer)`) that lets legacy
/// unattributed blobs serve to wildcard-tenanted peers. Returns `None` when
/// the artifact is unavailable, unattributed, or the caller is not permitted
/// to fetch it.
pub type CasArtifactSource =
    Arc<dyn Fn(&str, &str, bool) -> BoxFuture<'static, Option<PathBuf>> + Send + Sync>;

/// Answers inbound CAS fetch requests on the serving node.
#[derive(Clone)]
pub struct CasServeHandler {
    source: CasArtifactSource,
}

impl CasServeHandler {
    /// Wraps an arbitrary artifact source.
    pub fn new(source: CasArtifactSource) -> Arc<Self> {
        Arc::new(Self { source })
    }

    /// Serves artifacts from a content-addressed [`CasStore`] cache. The
    /// attribution corroboration (`serve_path`) runs before any byte is
    /// resolved: the request URN's project must match the blob's recorded
    /// attribution, and unattributed blobs pass only when the caller's peer
    /// allowlist covers every project (issue #447). The caller streams the
    /// returned path in bounded chunks — the blob is never materialized
    /// whole into memory.
    pub fn from_store(store: Arc<CasStore>) -> Arc<Self> {
        Self::new(Arc::new(move |urn, sha256, allow_unattributed| {
            let store = store.clone();
            let urn = urn.to_string();
            let sha256 = sha256.to_string();
            Box::pin(async move {
                tokio::task::spawn_blocking(move || {
                    store
                        .serve_path(&urn, &sha256, allow_unattributed)
                        .filter(|p| std::fs::metadata(p).map(|m| m.len() > 0).unwrap_or(false))
                })
                .await
                .ok()
                .flatten()
            })
        }))
    }

    /// Resolves the on-disk blob path for `urn` + `expected_sha256`, or `None`
    /// when the fetch must be refused.
    pub async fn resolve(
        &self,
        urn: &str,
        expected_sha256: &str,
        allow_unattributed: bool,
    ) -> Option<PathBuf> {
        (self.source)(urn, expected_sha256, allow_unattributed).await
    }
}

/// Extracts the project slug from a `urn:kervan:<category>:<project>:<id>`.
/// Returns `None` for malformed URNs (callers must fail closed).
pub fn extract_project_from_urn(urn: &str) -> Option<String> {
    let parts: Vec<&str> = urn.split(':').collect();
    if parts.len() >= 5 && parts[0] == "urn" && parts[1] == "kervan" {
        Some(parts[3].to_string())
    } else {
        None
    }
}

/// Tenant check: does `peer` have read access to the artifact's project?
pub fn peer_allows_urn(peer: &MeshPeer, urn: &str) -> bool {
    match extract_project_from_urn(urn) {
        Some(project) => peer.allows_project(&project),
        None => false,
    }
}

/// Streams `path` through SHA-256 in bounded chunks and returns the hex
/// digest. Bounded memory regardless of file size — the CAS transfer cap
/// allows artifacts up to [`CAS_MAX_TRANSFER_BYTES`] (256 MiB), which must
/// never be loaded whole just to fingerprint them. Shared by the receiver's
/// re-verification and the worker-side publish path.
pub async fn sha256_file_streaming(path: &Path) -> std::io::Result<String> {
    const SHA_CHUNK_BYTES: usize = 64 * 1024;
    let mut file = tokio::fs::File::open(path).await?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; SHA_CHUNK_BYTES];
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Base64-encodes a chunk payload.
pub fn encode_chunk(data: &[u8]) -> String {
    BASE64.encode(data)
}

/// Base64-decodes a chunk payload.
pub fn decode_chunk(data_base64: &str) -> Result<Vec<u8>, CasTransferError> {
    BASE64
        .decode(data_base64)
        .map_err(|e| CasTransferError::Internal(format!("chunk decode failed: {e}")))
}

fn sanitize_sha(sha: &str) -> String {
    sha.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_store_cache_and_contains() {
        let dir = tempfile::tempdir().unwrap();
        let store = CasStore::new(dir.path().join("cas")).unwrap();
        let bytes = b"hello deliverable".to_vec();
        let sha = Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        assert!(!store.contains(&sha));
        store.write_bytes(&sha, &bytes).unwrap();
        assert!(store.contains(&sha));
        assert_eq!(store.read(&sha).unwrap(), bytes);
    }

    #[test]
    fn test_staging_verifies_and_commits() {
        let dir = tempfile::tempdir().unwrap();
        let store = CasStore::new(dir.path().join("cas")).unwrap();
        let payload = vec![0xABu8; CAS_CHUNK_SIZE * 2 + 17];
        let sha = Sha256::digest(&payload)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();

        let mut staging = CasStagingReceiver::new(&store, &sha).unwrap();
        let mut offset = 0u64;
        let total = payload.len() as u64;
        let mut first = true;
        for chunk in payload.chunks(CAS_CHUNK_SIZE) {
            let is_last = offset + chunk.len() as u64 >= total;
            let outcome = staging.write_chunk(offset, chunk, is_last).unwrap();
            if is_last {
                assert_eq!(
                    outcome,
                    ChunkOutcome::Complete {
                        digest: sha.clone()
                    }
                );
            } else {
                assert_eq!(outcome, ChunkOutcome::More);
            }
            offset += chunk.len() as u64;
            first = false;
        }
        assert!(!first);
        let cache = staging.commit(&store).unwrap();
        assert_eq!(std::fs::read(&cache).unwrap(), payload);
    }

    #[test]
    fn test_staging_rejects_corrupt_final_chunk() {
        let dir = tempfile::tempdir().unwrap();
        let store = CasStore::new(dir.path().join("cas")).unwrap();
        let payload = vec![0x01u8; 1024];
        let wrong_sha = Sha256::digest([0x02u8; 1024])
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let mut staging = CasStagingReceiver::new(&store, &wrong_sha).unwrap();
        let outcome = staging.write_chunk(0, &payload, true).unwrap();
        assert_eq!(
            outcome,
            ChunkOutcome::ChecksumMismatch {
                digest: Sha256::digest(&payload)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>()
            }
        );
        // Staging file still exists until explicitly purged.
        assert!(staging.staging_path().exists());
        staging.purge();
        assert!(!staging.staging_path().exists());
    }

    #[test]
    fn test_resume_from_partial() {
        let dir = tempfile::tempdir().unwrap();
        let store = CasStore::new(dir.path().join("cas")).unwrap();
        let payload = vec![0x5Au8; CAS_CHUNK_SIZE * 3];
        let sha = Sha256::digest(&payload)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();

        // Simulate a partial staging file holding the first chunk.
        let partial = store.staging_path("partial-1");
        std::fs::write(&partial, &payload[..CAS_CHUNK_SIZE]).unwrap();

        let mut staging = CasStagingReceiver::resume(&sha, &partial).unwrap();
        assert_eq!(staging.received(), CAS_CHUNK_SIZE as u64);

        let mut offset = CAS_CHUNK_SIZE as u64;
        let total = payload.len() as u64;
        for chunk in payload[CAS_CHUNK_SIZE..].chunks(CAS_CHUNK_SIZE) {
            let is_last = offset + chunk.len() as u64 >= total;
            let outcome = staging.write_chunk(offset, chunk, is_last).unwrap();
            if is_last {
                assert_eq!(
                    outcome,
                    ChunkOutcome::Complete {
                        digest: sha.clone()
                    }
                );
            }
            offset += chunk.len() as u64;
        }
        let cache = staging.commit(&store).unwrap();
        assert_eq!(std::fs::read(&cache).unwrap(), payload);
    }

    #[test]
    fn test_urn_helpers() {
        assert_eq!(
            extract_project_from_urn("urn:kervan:artifact:proj-x:file.bin"),
            Some("proj-x".to_string())
        );
        assert_eq!(extract_project_from_urn("urn:short:proj-x:file.bin"), None);
        let peer = MeshPeer {
            node_id: "n".into(),
            node_urn: "urn:kervan:node:n".into(),
            alias: "a".into(),
            public_key_base64: "k".into(),
            trust_tier: crate::mesh::peers::TrustTier::Worker,
            endpoints: vec![],
            first_seen_at: 0,
            last_seen_at: 0,
            pinned_at: 0,
            allowed_projects: vec!["proj-x".into()],
            last_seen_seq: 0,
        };
        assert!(peer_allows_urn(&peer, "urn:kervan:artifact:proj-x:file"));
        assert!(!peer_allows_urn(&peer, "urn:kervan:artifact:proj-y:file"));
    }

    #[test]
    fn test_staging_rejects_non_contiguous_chunks() {
        let dir = tempfile::tempdir().unwrap();
        let store = CasStore::new(dir.path().join("cas")).unwrap();
        let payload = vec![0x7Au8; 128];
        let sha = Sha256::digest(&payload)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let mut staging = CasStagingReceiver::new(&store, &sha).unwrap();

        assert!(staging.write_chunk(0, &payload, false).is_ok());
        // A gap (or overlap) breaks the rolling-hash contract: rejected before
        // any byte is written, so no sparse or reordered content can land.
        let err = staging
            .write_chunk(64, &payload, true)
            .expect_err("overlap must be rejected");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        let err = staging
            .write_chunk(1024, &payload, true)
            .expect_err("gap must be rejected");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        assert_eq!(staging.received(), 128);
    }

    #[tokio::test]
    async fn test_sha256_file_streaming_matches_digest_and_is_missing_aware() {
        let dir = tempfile::tempdir().unwrap();
        let payload = vec![0x3Cu8; CAS_CHUNK_SIZE * 3 + 7];
        let path = dir.path().join("blob.bin");
        std::fs::write(&path, &payload).unwrap();
        let sha = sha256_file_streaming(&path).await.unwrap();
        assert_eq!(
            sha,
            Sha256::digest(&payload)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
        assert!(sha256_file_streaming(&dir.path().join("gone.bin"))
            .await
            .is_err());
    }

    /// Happy path: the source streams into the cache under its digest, the
    /// stored bytes match, and the byte count is returned.
    #[test]
    fn test_write_file_verified_stores_matching_content() {
        let dir = tempfile::tempdir().unwrap();
        let store = CasStore::new(dir.path().join("cas")).unwrap();
        let payload = vec![0x7Eu8; CAS_CHUNK_SIZE * 2 + 3];
        let src = dir.path().join("artifact.bin");
        std::fs::write(&src, &payload).unwrap();
        let sha = Sha256::digest(&payload)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();

        let stored = store
            .write_file_verified(&sha, &src, CAS_MAX_TRANSFER_BYTES)
            .unwrap();

        assert_eq!(stored, payload.len() as u64);
        assert!(store.contains(&sha));
        assert_eq!(store.read(&sha).unwrap(), payload);
    }

    /// A symlinked source is refused at read time — publication must not read
    /// through a link swapped in after the async verdict — and nothing lands
    /// in the cache or is left in staging.
    #[cfg(unix)]
    #[test]
    fn test_write_file_verified_refuses_symlink_source() {
        let dir = tempfile::tempdir().unwrap();
        let store = CasStore::new(dir.path().join("cas")).unwrap();
        let outside = dir.path().join("outside.txt");
        std::fs::write(&outside, b"secret bytes").unwrap();
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        let sha = Sha256::digest(b"secret bytes")
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();

        let err = store
            .write_file_verified(&sha, &link, CAS_MAX_TRANSFER_BYTES)
            .unwrap_err();
        assert!(err.to_string().contains("symlink"), "{err}");

        assert!(!store.contains(&sha));
        assert!(
            std::fs::read_dir(store.root)
                .unwrap()
                .filter_map(|e| e.ok())
                .all(|e| !e.file_name().to_string_lossy().starts_with(".tmp-")),
            "no staging leftovers expected"
        );
    }

    /// A file that grows past the cap mid-stream (the metadata check happened
    /// earlier) is aborted by the in-stream cap check, and no cache entry or
    /// staging leftover remains.
    #[test]
    fn test_write_file_verified_refuses_oversize_midstream() {
        let dir = tempfile::tempdir().unwrap();
        let store = CasStore::new(dir.path().join("cas")).unwrap();
        let payload = vec![0x11u8; CAS_CHUNK_SIZE * 3];
        let src = dir.path().join("grown.bin");
        std::fs::write(&src, &payload).unwrap();
        let sha = Sha256::digest(&payload)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();

        let err = store
            .write_file_verified(&sha, &src, CAS_CHUNK_SIZE)
            .unwrap_err();
        assert!(err.to_string().contains("cap"), "{err}");

        assert!(!store.contains(&sha));
        assert!(
            std::fs::read_dir(store.root)
                .unwrap()
                .filter_map(|e| e.ok())
                .all(|e| !e.file_name().to_string_lossy().starts_with(".tmp-")),
            "no staging leftovers expected"
        );
    }

    /// A digest mismatch (the earlier hash pass and the streaming copy saw
    /// different content) is refused: the verified digest gates the rename,
    /// so nothing is stored under a digest the bytes do not match.
    #[test]
    fn test_write_file_verified_refuses_digest_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        let store = CasStore::new(dir.path().join("cas")).unwrap();
        let payload = b"current bytes";
        let src = dir.path().join("mutated.bin");
        std::fs::write(&src, payload).unwrap();
        let expected = Sha256::digest(b"earlier bytes")
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();

        let err = store
            .write_file_verified(&expected, &src, CAS_MAX_TRANSFER_BYTES)
            .unwrap_err();
        assert!(err.to_string().contains("mutated"), "{err}");

        assert!(!store.contains(&expected));
        assert!(!store.contains(
            &Sha256::digest(payload)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        ));
    }

    // ---- #447: serve-time tenant attribution ----------------------------

    /// A blob attributed to project-beta is served only to a URN naming
    /// project-beta; the same digest under a project-alpha URN resolves to
    /// nothing (the digest alone never authorizes a serve).
    #[test]
    fn test_serve_path_requires_matching_project_attribution() {
        let dir = tempfile::tempdir().unwrap();
        let store = CasStore::new(dir.path().join("cas")).unwrap();
        let payload = b"cross-project secret";
        let sha = Sha256::digest(payload)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        store.write_bytes(&sha, payload).unwrap();
        store.record_attribution(&sha, "project-beta");

        assert!(store
            .serve_path("urn:kervan:artifact:project-beta:file", &sha, false)
            .is_some());
        assert!(
            store
                .serve_path("urn:kervan:artifact:project-alpha:file", &sha, false)
                .is_none(),
            "a project-alpha URN must never resolve a project-beta blob"
        );
        // Malformed URN: fail closed outright.
        assert!(store.serve_path("not-a-urn", &sha, false).is_none());
        // Missing blob: refuse even with matching attribution.
        let missing = Sha256::digest(b"absent")
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        store.record_attribution(&missing, "project-beta");
        assert!(store
            .serve_path("urn:kervan:artifact:project-beta:file", &missing, false)
            .is_none());
    }

    /// Legacy flat blobs (no attribution entry) fail closed for scoped peers
    /// and serve only to peers whose allowlist covers every project.
    #[test]
    fn test_unattributed_blob_fails_closed_unless_allow_all() {
        let dir = tempfile::tempdir().unwrap();
        let store = CasStore::new(dir.path().join("cas")).unwrap();
        let payload = b"legacy flat blob";
        let sha = Sha256::digest(payload)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        store.write_bytes(&sha, payload).unwrap();

        assert!(store
            .serve_path("urn:kervan:artifact:project-alpha:file", &sha, false)
            .is_none());
        assert!(store
            .serve_path("urn:kervan:artifact:project-alpha:file", &sha, true)
            .is_some());
    }

    /// Attribution persists across a store reopen: the persisted index is
    /// loaded at construction and keeps the blob servable after a restart.
    #[tokio::test]
    async fn test_attribution_persists_across_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("cas");
        let store = CasStore::new(&root).unwrap();
        let payload = b"durable attribution";
        let sha = Sha256::digest(payload)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        store.write_bytes(&sha, payload).unwrap();
        store.attribute(&sha, "project-durable").await;

        let reopened = CasStore::new(&root).unwrap();
        assert!(reopened.is_attributed(&sha, "project-durable"));
        assert!(reopened
            .serve_path("urn:kervan:artifact:project-durable:file", &sha, false)
            .is_some());
        assert!(reopened
            .serve_path("urn:kervan:artifact:other:file", &sha, false)
            .is_none());
    }

    /// peer_allows_all_projects mirrors `MeshPeer::allows_project`: only the
    /// `"*"` wildcard at a non-Untrusted tier qualifies.
    #[test]
    fn test_peer_allows_all_projects_wildcard_only() {
        let mut peer = MeshPeer {
            node_id: "n".into(),
            node_urn: "urn:kervan:node:n".into(),
            alias: "a".into(),
            public_key_base64: "k".into(),
            trust_tier: crate::mesh::peers::TrustTier::Worker,
            endpoints: vec![],
            first_seen_at: 0,
            last_seen_at: 0,
            pinned_at: 0,
            allowed_projects: vec!["project-a".into()],
            last_seen_seq: 0,
        };
        assert!(!peer_allows_all_projects(&peer));
        peer.allowed_projects = vec!["*".into()];
        assert!(peer_allows_all_projects(&peer));
        peer.trust_tier = crate::mesh::peers::TrustTier::Untrusted;
        assert!(
            !peer_allows_all_projects(&peer),
            "the Untrusted tier must never qualify for the legacy allow-all path"
        );
    }

    // ---- #447 finding 3: store-level byte budget ------------------------

    /// Filling the store past its budget evicts least-recently-used blobs:
    /// the total stays under the cap and the OLDEST blob (by mtime) is
    /// evicted first while the newest survives.
    #[test]
    fn test_store_budget_evicts_least_recently_used() {
        let dir = tempfile::tempdir().unwrap();
        // Budget fits exactly two 1000-byte blobs.
        let budget = 2000u64;
        let store = CasStore::with_budget(dir.path().join("cas"), budget).unwrap();
        assert_eq!(store.budget_bytes(), budget);

        let make_blob = |i: u8| -> String {
            let payload = vec![i; 1000];
            let sha = Sha256::digest(&payload)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>();
            let path = store.cache_path(&sha);
            std::fs::write(&path, &payload).unwrap();
            sha
        };
        let sha_a = make_blob(1);
        let sha_b = make_blob(2);
        // Distinct LRU recency: blob A oldest, B middle, C newest.
        let base = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        let stamp = |sha: &str, offset_secs: u64| {
            std::fs::File::options()
                .write(true)
                .open(store.cache_path(sha))
                .unwrap()
                .set_modified(base + std::time::Duration::from_secs(offset_secs))
                .unwrap();
        };
        stamp(&sha_a, 0);
        stamp(&sha_b, 10);

        // Third blob overflows the two-blob budget -> A (oldest) is evicted.
        let sha_c = make_blob(3);
        stamp(&sha_c, 20);
        store.enforce_budget();

        assert!(!store.contains(&sha_a), "oldest blob must be evicted first");
        assert!(store.contains(&sha_b), "newer blob must survive");
        assert!(store.contains(&sha_c), "newest blob must survive");
        assert!(
            store.store_size_bytes() <= budget,
            "store size {} must stay under the {budget}-byte budget",
            store.store_size_bytes()
        );
    }

    /// A budget of 0 disables enforcement: the store grows unbounded.
    #[test]
    fn test_zero_budget_disables_enforcement() {
        let dir = tempfile::tempdir().unwrap();
        let store = CasStore::with_budget(dir.path().join("cas"), 0).unwrap();
        // Distinct payloads so the writes cannot dedupe into one blob.
        for i in 0u8..5 {
            let payload = vec![7u8 + i; 10_000];
            let sha = Sha256::digest(&payload)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>();
            store.write_bytes(&sha, &payload).unwrap();
        }
        assert!(store.store_size_bytes() > 10_000);
    }

    /// store_size_bytes counts only verified blobs — staging files and the
    /// memo/attribution metadata are excluded.
    #[test]
    fn test_store_size_counts_blobs_only() {
        let dir = tempfile::tempdir().unwrap();
        let store = CasStore::new(dir.path().join("cas")).unwrap();
        let payload = vec![9u8; 4096];
        let sha = Sha256::digest(&payload)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        store.write_bytes(&sha, &payload).unwrap();
        std::fs::write(store.staging_path("inflight"), vec![0u8; 99_999]).unwrap();
        std::fs::write(store.root.join("memo.json"), b"{}").unwrap();
        assert_eq!(store.store_size_bytes(), 4096);
    }

    /// Eviction prunes the attribution index entries of evicted digests so a
    /// re-published blob is re-attributed cleanly.
    #[test]
    fn test_eviction_prunes_attribution_entries() {
        let dir = tempfile::tempdir().unwrap();
        let store = CasStore::with_budget(dir.path().join("cas"), 500).unwrap();
        let payload = vec![3u8; 400];
        let sha = Sha256::digest(&payload)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        store.write_bytes(&sha, &payload).unwrap();
        store.record_attribution(&sha, "project-x");
        assert!(store.is_attributed(&sha, "project-x"));

        // Push the store over its budget with a newer blob: the old one is
        // evicted and its attribution entry must go with it.
        let new_payload = vec![4u8; 400];
        let new_sha = Sha256::digest(&new_payload)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        store.write_bytes(&new_sha, &new_payload).unwrap();
        store.record_attribution(&new_sha, "project-x");
        store.enforce_budget();

        assert!(!store.contains(&sha), "old blob must be evicted at the cap");
        assert!(
            !store.is_attributed(&sha, "project-x"),
            "evicted digest must not keep a live attribution entry"
        );
        assert!(store.contains(&new_sha), "newer blob must survive");
        assert!(store.is_attributed(&new_sha, "project-x"));
    }
}
