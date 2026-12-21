//! Response builder for one static asset, ported from
//! `gateways/web/src/assetCache.ts` (`respondWithAsset`). Kept separate from
//! the cache so the version-keyed storage stays inside its line budget.

use crate::asset_cache::AssetCache;
use crate::static_assets::{accepts_gzip, cache_control, etag_matches};
use bytes::Bytes;
use std::io;
use std::path::Path;

pub struct AssetResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Option<Bytes>,
}

/// Build the response for one asset. `None` means the file is gone and the
/// caller should answer 404; security headers stay in the caller so they can
/// never be relaxed by an extra-header caller.
pub async fn respond_with_asset(
    cache: &AssetCache,
    path: &Path,
    content_type: &str,
    accept_encoding: Option<&str>,
    if_none_match: Option<&str>,
) -> io::Result<Option<AssetResponse>> {
    let Some(asset) = cache.resolve(path).await? else {
        return Ok(None);
    };
    let mut headers = vec![
        ("Content-Type".to_owned(), content_type.to_owned()),
        ("ETag".to_owned(), asset.etag.clone()),
        ("Cache-Control".to_owned(), cache_control().to_owned()),
        ("Vary".to_owned(), "Accept-Encoding".to_owned()),
    ];
    let use_gzip = asset.compressible && accepts_gzip(accept_encoding);
    if etag_matches(if_none_match, &asset.etag) {
        // A 304 repeats the headers a 200 would have carried, so an encoding-
        // aware cache keeps its gzip copy keyed correctly.
        if use_gzip {
            headers.push(("Content-Encoding".to_owned(), "gzip".to_owned()));
        }
        return Ok(Some(AssetResponse {
            status: 304,
            headers,
            body: None,
        }));
    }
    let body: Bytes = if use_gzip {
        let compressed = cache.compress(path, &asset).await?;
        headers.push(("Content-Encoding".to_owned(), "gzip".to_owned()));
        compressed
    } else {
        asset.raw.clone()
    };
    headers.push(("Content-Length".to_owned(), body.len().to_string()));
    Ok(Some(AssetResponse {
        status: 200,
        headers,
        body: Some(body),
    }))
}

#[cfg(test)]
#[path = "asset_response_tests.rs"]
mod tests;
