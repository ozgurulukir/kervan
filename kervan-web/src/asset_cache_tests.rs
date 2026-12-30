//! Asset cache versioning, gzip dedup and eviction tests (#1230),
//! ported from `assetCache.test.ts`.

use super::*;
use std::io::Read;

fn write_file(dir: &std::path::Path, name: &str, bytes: &[u8]) -> std::path::PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, bytes).expect("write test asset");
    path
}

#[tokio::test]
async fn caches_by_version_and_compresses_once() {
    let dir = tempfile::tempdir().expect("tempdir");
    let payload = vec![b'a'; 2_048];
    let path = write_file(dir.path(), "app.js", &payload);
    let cache = AssetCache::default();

    let first = cache
        .resolve(&path)
        .await
        .expect("resolve")
        .expect("cached asset");
    let second = cache
        .resolve(&path)
        .await
        .expect("resolve")
        .expect("cached asset");
    assert!(Arc::ptr_eq(&first, &second));

    let gz = cache.compress(&path, &first).await.expect("gzip");
    let again = cache.compress(&path, &first).await.expect("gzip");
    assert_eq!(gz, again);
    let mut decoder = flate2::read::GzDecoder::new(&gz[..]);
    let mut decoded = Vec::new();
    decoder.read_to_end(&mut decoded).expect("decode gzip");
    assert_eq!(decoded, payload);

    // A rewrite changes the version key and invalidates the old entry.
    std::fs::write(&path, vec![b'b'; 2_048]).expect("rewrite asset");
    let third = cache
        .resolve(&path)
        .await
        .expect("resolve")
        .expect("cached asset");
    assert!(!Arc::ptr_eq(&first, &third));
}

#[tokio::test]
async fn eviction_is_byte_capped_and_keeps_the_newest() {
    let dir = tempfile::tempdir().expect("tempdir");
    let a = write_file(dir.path(), "a.js", &vec![b'a'; 600]);
    let b = write_file(dir.path(), "b.js", &vec![b'b'; 600]);
    let cache = AssetCache::with_max_bytes(1_000);
    cache.resolve(&a).await.expect("resolve");
    cache.resolve(&b).await.expect("resolve");
    assert!(cache.size() <= 1_000);
    // Re-resolving the evicted oldest asset succeeds (newest was retained).
    assert!(cache.resolve(&a).await.expect("resolve").is_some());
}

#[tokio::test]
async fn missing_file_is_not_cached() {
    let dir = tempfile::tempdir().expect("tempdir");
    let cache = AssetCache::default();
    let result = cache
        .resolve(&dir.path().join("gone.js"))
        .await
        .expect("resolve");
    assert!(result.is_none());
    assert_eq!(cache.size(), 0);
}

fn assert_accounting_invariants(cache: &AssetCache) {
    let state = cache.state.lock().unwrap_or_else(|e| e.into_inner());
    let expected: usize = state
        .entries
        .values()
        .map(|entry| entry.asset.raw.len() + entry.gzip_bytes)
        .sum();
    assert_eq!(state.total_bytes, expected);
}

#[tokio::test]
async fn evicts_oldest_assets_first_and_keeps_oversized_newest() {
    let dir = tempfile::tempdir().expect("tempdir");
    let cache = AssetCache::with_max_bytes(350);
    let mut paths = Vec::new();
    for i in 0..10 {
        let p = write_file(dir.path(), &format!("f{i}.js"), &[b'x'; 100]);
        cache.resolve(&p).await.expect("resolve");
        paths.push(p);
    }
    assert_eq!(cache.size(), 300);
    assert_accounting_invariants(&cache);
    {
        let state = cache.state.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(state.entries.len(), 3);
        for p in &paths[..7] {
            assert!(!state.entries.contains_key(p));
        }
        for p in &paths[7..] {
            assert!(state.entries.contains_key(p));
        }
    }

    let big = write_file(dir.path(), "big.js", &vec![b'y'; 500]);
    cache.resolve(&big).await.expect("resolve");
    assert_eq!(cache.size(), 500);
    assert_accounting_invariants(&cache);
    let state = cache.state.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(state.entries.len(), 1);
    assert!(state.entries.contains_key(&big));
}

#[tokio::test]
async fn drop_clear_and_replace_keep_byte_accounting_exact() {
    let dir = tempfile::tempdir().expect("tempdir");
    let a = write_file(dir.path(), "a.js", &vec![b'a'; 400]);
    let b = write_file(dir.path(), "b.js", &vec![b'b'; 300]);
    let cache = AssetCache::with_max_bytes(2_000);

    cache.resolve(&a).await.expect("resolve");
    cache.resolve(&b).await.expect("resolve");
    assert_eq!(cache.size(), 700);

    // Replace with a larger version.
    std::fs::write(&a, vec![b'a'; 500]).expect("rewrite");
    cache.resolve(&a).await.expect("resolve");
    assert_eq!(cache.size(), 800);
    assert_accounting_invariants(&cache);

    cache.drop(&a);
    assert_eq!(cache.size(), 300);
    cache.drop(&a);
    assert_eq!(cache.size(), 300);

    // Churn resolve/drop cycles to verify tombstone compaction bounds `order`.
    for _ in 0..80 {
        cache.resolve(&a).await.expect("resolve");
        cache.drop(&a);
    }
    assert_eq!(cache.size(), 300);
    {
        let state = cache.state.lock().unwrap_or_else(|e| e.into_inner());
        assert!(state.order.len() <= state.entries.len() * 2 + 64);
    }

    cache.clear();
    assert_eq!(cache.size(), 0);
    let state = cache.state.lock().unwrap_or_else(|e| e.into_inner());
    assert!(state.order.is_empty());
}

#[tokio::test]
async fn compress_accounts_for_gzip_bytes_and_ignores_stale_generation() {
    let dir = tempfile::tempdir().expect("tempdir");
    let a = write_file(dir.path(), "a.js", &vec![b'a'; 2_048]);
    let cache = AssetCache::with_max_bytes(10_000);

    let v1 = cache.resolve(&a).await.expect("resolve").expect("asset");
    let v1_inserted = cache
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entries[&a]
        .inserted;
    assert_eq!(cache.size(), 2_048);

    let gz = cache.compress(&a, &v1).await.expect("gzip");
    assert_eq!(cache.size(), 2_048 + gz.len());
    let _ = cache.compress(&a, &v1).await.expect("gzip again");
    assert_eq!(cache.size(), 2_048 + gz.len());
    assert_accounting_invariants(&cache);

    // Replace `a` with v2; stale generation updates must not drift total_bytes.
    std::fs::write(&a, vec![b'b'; 1_024]).expect("rewrite");
    let _v2 = cache.resolve(&a).await.expect("resolve").expect("asset");
    assert_eq!(cache.size(), 1_024);
    cache.record_gzip_bytes(&a, v1_inserted, 999);
    assert_eq!(cache.size(), 1_024);
    let _ = cache.compress(&a, &v1).await.expect("stale gzip");
    assert_eq!(cache.size(), 1_024);

    // Drop mid-compression must also leave total_bytes at 0.
    let v2_inserted = cache
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entries[&a]
        .inserted;
    cache.drop(&a);
    assert_eq!(cache.size(), 0);
    cache.record_gzip_bytes(&a, v2_inserted, 999);
    assert_eq!(cache.size(), 0);
    assert_accounting_invariants(&cache);
}

#[tokio::test]
async fn gzip_completion_triggers_eviction_when_over_budget() {
    let dir = tempfile::tempdir().expect("tempdir");
    let a = write_file(dir.path(), "a.js", &vec![b'a'; 250]);
    let b = write_file(dir.path(), "b.js", &vec![b'b'; 250]);
    let cache = AssetCache::with_max_bytes(520);

    let asset_a = cache.resolve(&a).await.expect("resolve").expect("asset");
    cache.resolve(&b).await.expect("resolve");
    assert_eq!(cache.size(), 500);

    let gz = cache.compress(&a, &asset_a).await.expect("gzip");
    assert!(gz.len() > 20);
    assert_eq!(cache.size(), 250);
    assert_accounting_invariants(&cache);
    let state = cache.state.lock().unwrap_or_else(|e| e.into_inner());
    assert!(!state.entries.contains_key(&a));
    assert!(state.entries.contains_key(&b));
}

#[tokio::test]
async fn zero_max_bytes_keeps_only_the_newest_entry() {
    let dir = tempfile::tempdir().expect("tempdir");
    let a = write_file(dir.path(), "a.js", &vec![b'a'; 400]);
    let b = write_file(dir.path(), "b.js", &vec![b'b'; 300]);
    let cache = AssetCache::with_max_bytes(0);

    // A single oversized entry stays servable despite the zero budget.
    let asset_a = cache.resolve(&a).await.expect("resolve").expect("asset");
    assert_eq!(cache.size(), 400);
    assert_accounting_invariants(&cache);
    {
        let state = cache.state.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(state.entries.len(), 1);
        assert!(state.entries.contains_key(&a));
    }

    // Adding a second entry evicts the first; the newest is retained.
    let asset_b = cache.resolve(&b).await.expect("resolve").expect("asset");
    assert_eq!(cache.size(), 300);
    assert_accounting_invariants(&cache);
    {
        let state = cache.state.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(state.entries.len(), 1);
        assert!(state.entries.contains_key(&b));
        assert!(!state.entries.contains_key(&a));
    }

    // Gzip bytes on the sole remaining entry survive the `len() > 1` trim guard.
    let gz = cache.compress(&b, &asset_b).await.expect("gzip");
    assert_eq!(cache.size(), 300 + gz.len());
    assert_accounting_invariants(&cache);
    let _ = cache.compress(&a, &asset_a).await.expect("stale gzip");
    assert_eq!(cache.size(), 300 + gz.len());
    assert_accounting_invariants(&cache);

    cache.drop(&b);
    assert_eq!(cache.size(), 0);
    assert_accounting_invariants(&cache);
}

#[path = "asset_cache_concurrency_tests.rs"]
mod concurrency_tests;
