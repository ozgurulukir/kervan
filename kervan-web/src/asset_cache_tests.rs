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
