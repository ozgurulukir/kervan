//! Deterministic concurrency races for `AssetCache` (#1349).
//!
//! Coordination uses `Barrier` and task joins only — no sleeps or wall-clock
//! timing. Every race asserts exact byte accounting once all tasks settle.

use super::super::*;
use super::{assert_accounting_invariants, write_file};
use std::io::Read;
use std::sync::Arc;
use tokio::sync::Barrier;

const ROUNDS: usize = 24;
const PAYLOAD_LEN: usize = 32_768;
const BUDGET: usize = 1024 * 1024;

fn assert_gzip_payload(gz: &Bytes, expected_len: usize) {
    assert!(!gz.is_empty());
    let mut decoded = Vec::new();
    flate2::read::GzDecoder::new(&gz[..])
        .read_to_end(&mut decoded)
        .expect("decode gzip");
    assert_eq!(decoded.len(), expected_len);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn compress_racing_drop_keeps_byte_accounting_exact() {
    let dir = tempfile::tempdir().expect("tempdir");
    let a = write_file(dir.path(), "a.js", &vec![b'a'; PAYLOAD_LEN]);
    let cache = Arc::new(AssetCache::with_max_bytes(BUDGET));

    for _ in 0..ROUNDS {
        let asset = cache.resolve(&a).await.expect("resolve").expect("asset");
        let barrier = Arc::new(Barrier::new(2));
        let compressor = {
            let (cache, barrier, asset, a) =
                (cache.clone(), barrier.clone(), asset.clone(), a.clone());
            tokio::spawn(async move {
                barrier.wait().await;
                cache.compress(&a, &asset).await.expect("compress")
            })
        };
        let dropper = {
            let (cache, barrier, a) = (cache.clone(), barrier, a.clone());
            tokio::spawn(async move {
                barrier.wait().await;
                AssetCache::drop(&cache, &a);
            })
        };
        let gz = compressor.await.expect("compressor join");
        assert_gzip_payload(&gz, PAYLOAD_LEN);
        dropper.await.expect("dropper join");

        assert_eq!(cache.size(), 0);
        assert_accounting_invariants(&cache);
        let state = cache.state.lock().unwrap_or_else(|e| e.into_inner());
        assert!(state.entries.is_empty());
        // Drop leaves bounded tombstones until compaction: one push per
        // resolve, all for this path, none carrying bytes.
        assert!(state.order.len() <= ROUNDS + 1);
        assert!(state.order.iter().all(|(_, path)| path == &a));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn compress_racing_clear_keeps_byte_accounting_exact() {
    let dir = tempfile::tempdir().expect("tempdir");
    let a = write_file(dir.path(), "a.js", &vec![b'a'; PAYLOAD_LEN]);
    let b = write_file(dir.path(), "b.js", &vec![b'b'; 512]);
    let cache = Arc::new(AssetCache::with_max_bytes(BUDGET));

    for _ in 0..ROUNDS {
        let asset_a = cache.resolve(&a).await.expect("resolve").expect("asset");
        cache.resolve(&b).await.expect("resolve");
        assert_eq!(cache.size(), PAYLOAD_LEN + 512);

        let barrier = Arc::new(Barrier::new(2));
        let compressor = {
            let (cache, barrier, asset_a, a) =
                (cache.clone(), barrier.clone(), asset_a.clone(), a.clone());
            tokio::spawn(async move {
                barrier.wait().await;
                cache.compress(&a, &asset_a).await.expect("compress")
            })
        };
        let clearer = {
            let (cache, barrier) = (cache.clone(), barrier);
            tokio::spawn(async move {
                barrier.wait().await;
                cache.clear();
            })
        };
        let gz = compressor.await.expect("compressor join");
        assert_gzip_payload(&gz, PAYLOAD_LEN);
        clearer.await.expect("clearer join");

        assert_eq!(cache.size(), 0);
        assert_accounting_invariants(&cache);
        let state = cache.state.lock().unwrap_or_else(|e| e.into_inner());
        assert!(state.entries.is_empty());
        assert!(state.order.is_empty());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_compress_records_gzip_bytes_once() {
    const WORKERS: usize = 8;
    let dir = tempfile::tempdir().expect("tempdir");
    let a = write_file(dir.path(), "a.js", &vec![b'a'; PAYLOAD_LEN]);
    let cache = Arc::new(AssetCache::with_max_bytes(BUDGET));

    for _ in 0..ROUNDS {
        let asset = cache.resolve(&a).await.expect("resolve").expect("asset");
        let barrier = Arc::new(Barrier::new(WORKERS));
        let mut handles = Vec::with_capacity(WORKERS);
        for _ in 0..WORKERS {
            let (cache, barrier, asset, a) =
                (cache.clone(), barrier.clone(), asset.clone(), a.clone());
            handles.push(tokio::spawn(async move {
                barrier.wait().await;
                cache.compress(&a, &asset).await.expect("compress")
            }));
        }
        let mut results = Vec::with_capacity(WORKERS);
        for handle in handles {
            results.push(handle.await.expect("compressor join"));
        }
        let gz = &results[0];
        assert_gzip_payload(gz, PAYLOAD_LEN);
        assert!(results.iter().all(|item| item == gz));
        assert_eq!(cache.size(), PAYLOAD_LEN + gz.len());
        assert_accounting_invariants(&cache);
        {
            let state = cache.state.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(state.entries[&a].gzip_bytes, gz.len());
        }

        // Fresh OnceCell on the next round so dedup is exercised while in flight.
        AssetCache::drop(&cache, &a);
        assert_eq!(cache.size(), 0);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn compress_racing_resolve_ignores_stale_generation() {
    let dir = tempfile::tempdir().expect("tempdir");
    let a = write_file(dir.path(), "a.js", &vec![b'a'; PAYLOAD_LEN]);
    let cache = Arc::new(AssetCache::with_max_bytes(BUDGET));
    let v1 = cache.resolve(&a).await.expect("resolve").expect("asset");

    for round in 0..ROUNDS {
        // Distinct sizes guarantee the stat pair changes even at equal mtimes.
        let size = 1_024 + round * 8;
        std::fs::write(&a, vec![b'b'; size]).expect("rewrite asset");
        let barrier = Arc::new(Barrier::new(2));
        let compressor = {
            let (cache, barrier, v1, a) = (cache.clone(), barrier.clone(), v1.clone(), a.clone());
            tokio::spawn(async move {
                barrier.wait().await;
                cache.compress(&a, &v1).await.expect("compress")
            })
        };
        let resolver = {
            let (cache, barrier, a) = (cache.clone(), barrier, a.clone());
            tokio::spawn(async move {
                barrier.wait().await;
                cache.resolve(&a).await.expect("resolve").expect("asset")
            })
        };
        let gz = compressor.await.expect("compressor join");
        assert_gzip_payload(&gz, PAYLOAD_LEN);
        let _v2 = resolver.await.expect("resolver join");

        assert_eq!(cache.size(), size);
        assert_accounting_invariants(&cache);
        let state = cache.state.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(state.entries.len(), 1);
        let entry = &state.entries[&a];
        assert_eq!(entry.asset.raw.len(), size);
        assert_eq!(entry.gzip_bytes, 0);
    }
}
