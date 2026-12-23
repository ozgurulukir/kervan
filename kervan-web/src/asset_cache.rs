//! Stateful half of static delivery, ported from `gateways/web/src/assetCache.ts`.
//!
//! A version-keyed cache of file bytes plus their lazily produced gzip form.
//! Compression is computed once per file version in `spawn_blocking`, and
//! deduplicated with a `OnceCell` while in flight. No mutex guard is held
//! across an await or blocking I/O: the guard is dropped before compressing.

use crate::static_assets::{etag_for, is_compressible};
use bytes::Bytes;
use flate2::write::GzEncoder;
use flate2::Compression;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;
use tokio::sync::OnceCell;

pub const CACHE_MAX_BYTES: usize = 32 * 1024 * 1024;
/// Level 6, not 9: level 9 on a 3 MB vendor bundle costs seconds of first-
/// request CPU for a few percent, and the result is cached either way.
pub const GZIP_LEVEL: u32 = 6;

pub struct CachedAsset {
    pub etag: String,
    pub raw: Bytes,
    pub compressible: bool,
}

struct Entry {
    mtime_ms: u128,
    size: u64,
    asset: Arc<CachedAsset>,
    gzip: Arc<OnceCell<Bytes>>,
    gzip_bytes: usize,
    inserted: u64,
}

struct State {
    entries: HashMap<PathBuf, Entry>,
    order: VecDeque<(u64, PathBuf)>,
    total_bytes: usize,
    next_insert: u64,
}

pub struct AssetCache {
    state: Mutex<State>,
    max_bytes: usize,
}

impl Default for AssetCache {
    fn default() -> Self {
        Self {
            state: Mutex::new(State {
                entries: HashMap::new(),
                order: VecDeque::new(),
                total_bytes: 0,
                next_insert: 0,
            }),
            max_bytes: CACHE_MAX_BYTES,
        }
    }
}

impl AssetCache {
    /// Hermetic seam: a smaller byte cap lets tests prove eviction.
    pub fn with_max_bytes(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            ..Self::default()
        }
    }

    pub fn size(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .total_bytes
    }

    /// Return the cached asset when the stat pair is unchanged; otherwise read
    /// and hash the file and replace any stale entry.
    pub async fn resolve(&self, path: &Path) -> io::Result<Option<Arc<CachedAsset>>> {
        let metadata = match tokio::fs::metadata(path).await {
            Ok(metadata) => metadata,
            Err(_) => {
                self.drop(path);
                return Ok(None);
            }
        };
        let mtime_ms = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |elapsed| elapsed.as_millis());
        let size = metadata.len();
        {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = state.entries.get(path) {
                if entry.mtime_ms == mtime_ms && entry.size == size {
                    return Ok(Some(entry.asset.clone()));
                }
            }
        }
        let raw = match tokio::fs::read(path).await {
            Ok(raw) => Bytes::from(raw),
            Err(_) => {
                self.drop(path);
                return Ok(None);
            }
        };
        let mut hasher = Sha256::new();
        hasher.update(&raw);
        let digest: String = hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let asset = Arc::new(CachedAsset {
            etag: etag_for(raw.len(), &digest),
            compressible: is_compressible(path, size),
            raw,
        });
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let new_bytes = asset.raw.len();
        let path_buf = path.to_path_buf();
        let inserted = state.next_insert;
        state.next_insert += 1;
        if let Some(old) = state.entries.insert(
            path_buf.clone(),
            Entry {
                mtime_ms,
                size,
                asset: asset.clone(),
                gzip: Arc::new(OnceCell::new()),
                gzip_bytes: 0,
                inserted,
            },
        ) {
            state.total_bytes = state.total_bytes.saturating_sub(entry_bytes(&old));
            compact_order(&mut state);
        }
        state.total_bytes = state.total_bytes.saturating_add(new_bytes);
        state.order.push_back((inserted, path_buf));
        self.trim(&mut state);
        Ok(Some(asset))
    }

    /// Produce the gzip form once per file version. Concurrent callers share
    /// the same `OnceCell`, so a 3 MB bundle is deflated once, not per client.
    pub async fn compress(&self, path: &Path, asset: &Arc<CachedAsset>) -> io::Result<Bytes> {
        let entry_ref = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state
                .entries
                .get(path)
                .filter(|entry| Arc::ptr_eq(&entry.asset, asset))
                .map(|entry| (entry.gzip.clone(), entry.inserted))
        };
        let Some((cell, inserted)) = entry_ref else {
            return gzip_blocking(&asset.raw).await;
        };
        let raw = asset.raw.clone();
        let compressed = cell
            .get_or_try_init(|| async move {
                let result = tokio::task::spawn_blocking(move || gzip_blocking_sync(&raw)).await;
                result.unwrap_or_else(|error| Err(io::Error::other(error)))
            })
            .await?;
        let out = compressed.clone();
        self.record_gzip_bytes(path, inserted, out.len());
        Ok(out)
    }

    fn record_gzip_bytes(&self, path: &Path, inserted: u64, gzip_bytes: usize) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = state.entries.get_mut(path) {
            if entry.inserted == inserted && entry.gzip_bytes == 0 {
                entry.gzip_bytes = gzip_bytes;
                state.total_bytes = state.total_bytes.saturating_add(gzip_bytes);
                self.trim(&mut state);
            }
        }
    }

    pub fn drop(&self, path: &Path) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(removed) = state.entries.remove(path) {
            state.total_bytes = state.total_bytes.saturating_sub(entry_bytes(&removed));
            compact_order(&mut state);
        }
    }

    pub fn clear(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.entries.clear();
        state.order.clear();
        state.total_bytes = 0;
    }

    /// Insertion-ordered, byte-capped eviction. The newest entry is always
    /// kept so a single oversized asset remains servable.
    fn trim(&self, state: &mut State) {
        while state.total_bytes > self.max_bytes && state.entries.len() > 1 {
            let Some((inserted, path)) = state.order.pop_front() else {
                break;
            };
            let is_current = state
                .entries
                .get(&path)
                .is_some_and(|entry| entry.inserted == inserted);
            if is_current {
                if let Some(removed) = state.entries.remove(&path) {
                    state.total_bytes = state.total_bytes.saturating_sub(entry_bytes(&removed));
                }
            }
        }
    }
}

fn compact_order(state: &mut State) {
    let limit = state.entries.len().saturating_mul(2).max(64);
    if state.order.len() > limit {
        state.order.retain(|(seq, path)| {
            state
                .entries
                .get(path)
                .is_some_and(|entry| entry.inserted == *seq)
        });
    }
}

fn entry_bytes(entry: &Entry) -> usize {
    entry.asset.raw.len() + entry.gzip_bytes
}

async fn gzip_blocking(raw: &Bytes) -> io::Result<Bytes> {
    let owned = raw.clone();
    tokio::task::spawn_blocking(move || gzip_blocking_sync(&owned))
        .await
        .unwrap_or_else(|error| Err(io::Error::other(error)))
}

fn gzip_blocking_sync(raw: &Bytes) -> io::Result<Bytes> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::new(GZIP_LEVEL));
    encoder.write_all(raw)?;
    Ok(Bytes::from(encoder.finish()?))
}

#[cfg(test)]
#[path = "asset_cache_tests.rs"]
mod tests;
