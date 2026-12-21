//! Static asset delivery helpers, ported from `gateways/web/src/staticAssets.ts`.
//!
//! Conditional GETs (weak ETag), gzip negotiation and the MIME table. The
//! stateful half (version-keyed cache and the response builder) lives in
//! `asset_cache` so these pure rules stay unit-testable on their own.

use std::path::Path;

/// Below this size the gzip header overhead is not worth a cache entry.
pub const GZIP_MIN_BYTES: u64 = 1024;

const COMPRESSIBLE_EXT: [&str; 10] = [
    ".js", ".mjs", ".css", ".html", ".htm", ".json", ".svg", ".map", ".txt", ".xml",
];

/// MIME types served by the gateway; unknown extensions fall back to a binary
/// content type so a non-text asset is never interpreted as script.
pub fn mime_for(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("html") => "text/html",
        Some("css") => "text/css",
        Some("js") | Some("mjs") => "application/javascript",
        Some("json") => "application/json",
        Some("png") => "image/png",
        Some("svg") => "image/svg+xml",
        Some("ico") => "image/x-icon",
        Some("txt") => "text/plain",
        Some("map") => "application/json",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    }
}

pub fn is_compressible(path: &Path, size: u64) -> bool {
    if size < GZIP_MIN_BYTES {
        return false;
    }
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    // `Path::extension` drops the dot; the table keeps it like `path.extname`.
    let ext = format!(".{ext}");
    COMPRESSIBLE_EXT.iter().any(|candidate| *candidate == ext)
}

/// Only gzip is offered. An explicit `gzip;q=0` refusal wins over a `*`
/// wildcard (RFC 9110 §12.5.3), and the lowest q-value for a token wins.
pub fn accepts_gzip(header: Option<&str>) -> bool {
    let Some(header) = header else {
        return false;
    };
    let (mut gzip_q, mut wildcard_q) = (None, None);
    for part in header.split(',') {
        let mut segments = part.split(';');
        let Some(token) = segments.next().map(str::trim) else {
            continue;
        };
        let token = token.to_ascii_lowercase();
        let q = segments
            .find_map(|param| param.trim().strip_prefix("q="))
            .and_then(|value| value.trim().parse::<f64>().ok())
            .unwrap_or(1.0);
        if token == "gzip" {
            gzip_q = Some(gzip_q.map_or(q, |previous: f64| previous.min(q)));
        } else if token == "*" {
            wildcard_q = Some(wildcard_q.map_or(q, |previous: f64| previous.min(q)));
        }
    }
    gzip_q.or(wildcard_q).is_some_and(|q| q > 0.0)
}

/// Weak validator over size and content identity: the size catches a rebuild,
/// the hash catches a rewrite inside the same millisecond.
pub fn etag_for(size: usize, sha_hex: &str) -> String {
    format!("W/\"{size:x}-{}\"", &sha_hex[..16.min(sha_hex.len())])
}

/// A `*` matches any current representation; weak/strong prefixes on either
/// side are ignored so a cache may echo either form.
pub fn etag_matches(if_none_match: Option<&str>, etag: &str) -> bool {
    let Some(header) = if_none_match else {
        return false;
    };
    if header.trim() == "*" {
        return true;
    }
    fn bare(value: &str) -> &str {
        let trimmed = value.trim();
        trimmed.strip_prefix("W/").unwrap_or(trimmed)
    }
    header.split(',').any(|part| bare(part) == bare(etag))
}

/// `no-cache` allows storing but forces revalidation, so a stable `app.js`
/// filename cannot pin a stale copy after an upgrade (the ETag turns the
/// revalidation into an empty 304).
pub fn cache_control() -> &'static str {
    "no-cache"
}

#[cfg(test)]
#[path = "static_assets_tests.rs"]
mod tests;
