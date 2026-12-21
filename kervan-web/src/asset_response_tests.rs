//! Static asset response builder tests (#1230), ported from `assetCache.test.ts`.

use super::*;
use crate::asset_cache::AssetCache;

async fn build(
    path: &std::path::Path,
    accept: Option<&str>,
    validator: Option<&str>,
) -> AssetResponse {
    let cache = AssetCache::default();
    respond_with_asset(&cache, path, "application/javascript", accept, validator)
        .await
        .expect("respond")
        .expect("asset")
}

#[tokio::test]
async fn serves_gzip_with_etag_and_cache_control() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("app.js");
    std::fs::write(&path, vec![b'x'; 2_048]).expect("write asset");

    let response = build(&path, Some("gzip"), None).await;
    assert_eq!(response.status, 200);
    assert!(response
        .headers
        .iter()
        .any(|(name, value)| { name == "Content-Encoding" && value == "gzip" }));
    assert!(response
        .headers
        .iter()
        .any(|(name, value)| name == "ETag" && value.starts_with("W/\"")));
    assert!(response
        .headers
        .iter()
        .any(|(name, value)| name == "Cache-Control" && value == "no-cache"));
    assert!(response
        .headers
        .iter()
        .any(|(name, value)| name == "Vary" && value == "Accept-Encoding"));
    assert!(response.body.is_some());
}

#[tokio::test]
async fn non_compressible_asset_has_no_content_encoding() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("logo.png");
    std::fs::write(&path, vec![b'x'; 2_048]).expect("write asset");

    let response = build(&path, Some("gzip"), None).await;
    assert_eq!(response.status, 200);
    assert!(response
        .headers
        .iter()
        .all(|(name, _)| name != "Content-Encoding"));
}

#[tokio::test]
async fn conditional_get_returns_empty_304() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("app.js");
    std::fs::write(&path, vec![b'x'; 2_048]).expect("write asset");

    let first = build(&path, Some("gzip"), None).await;
    let etag = first
        .headers
        .iter()
        .find(|(name, _)| name == "ETag")
        .map(|(_, value)| value.clone())
        .expect("etag");
    let second = build(&path, Some("gzip"), Some(&etag)).await;
    assert_eq!(second.status, 304);
    assert!(second.body.is_none());
    assert!(second
        .headers
        .iter()
        .any(|(name, value)| name == "Content-Encoding" && value == "gzip"));
}

#[tokio::test]
async fn missing_file_is_none() {
    let dir = tempfile::tempdir().expect("tempdir");
    let cache = AssetCache::default();
    let result = respond_with_asset(
        &cache,
        &dir.path().join("gone.js"),
        "application/javascript",
        None,
        None,
    )
    .await
    .expect("respond");
    assert!(result.is_none());
}
