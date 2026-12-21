//! Pure static-asset rule tests (#1230), ported from `staticAssets.test.ts`.

use super::*;
use std::path::Path;

#[test]
fn mime_table_maps_extensions() {
    assert_eq!(mime_for(Path::new("a.html")), "text/html");
    assert_eq!(mime_for(Path::new("a.CSS")), "text/css");
    assert_eq!(mime_for(Path::new("a.JS")), "application/javascript");
    assert_eq!(mime_for(Path::new("a.json")), "application/json");
    assert_eq!(mime_for(Path::new("a.wasm")), "application/octet-stream");
}

#[test]
fn gzip_only_for_large_compressible_text() {
    assert!(!is_compressible(Path::new("app.js"), 100));
    assert!(is_compressible(Path::new("app.js"), GZIP_MIN_BYTES));
    assert!(is_compressible(Path::new("style.css"), GZIP_MIN_BYTES));
    assert!(!is_compressible(Path::new("logo.png"), 10_000));
}

#[test]
fn gzip_negotiation_honors_q_values() {
    assert!(!accepts_gzip(None));
    assert!(accepts_gzip(Some("gzip")));
    assert!(accepts_gzip(Some("br, gzip;q=0.5")));
    assert!(accepts_gzip(Some("*")));
    assert!(!accepts_gzip(Some("br")));
    // An explicit gzip;q=0 refusal wins over the wildcard (RFC 9110 §12.5.3).
    assert!(!accepts_gzip(Some("gzip;q=0, *")));
    assert!(!accepts_gzip(Some("gzip;q=0")));
}

#[test]
fn weak_etag_validators_match_across_encodings() {
    let etag = etag_for(16, "abcdef0123456789abcdef");
    assert_eq!(etag, "W/\"10-abcdef0123456789\"");
    assert!(etag_matches(Some(&etag), &etag));
    assert!(etag_matches(Some("\"10-abcdef0123456789\""), &etag));
    assert!(etag_matches(Some("*"), &etag));
    assert!(etag_matches(
        Some("\"other\", W/\"10-abcdef0123456789\""),
        &etag
    ));
    assert!(!etag_matches(Some("\"stale\""), &etag));
    assert!(!etag_matches(None, &etag));
    assert_eq!(cache_control(), "no-cache");
}
