//! Invariant test: one NDJSON frame cap across the Rust daemon and TS client.
//!
//! `ts-ipc/client.ts` and `kervan-core/src/ipc/frame.rs` must state the same
//! UTF-8 byte ceiling: a disagreement makes one side emit frames the other
//! drops (#1190). The parser is intentionally narrow — a rename or a new
//! expression shape must fail loudly rather than silently skipping parity.

use std::fs;
use std::path::Path;

/// Read `NAME = N * 1024 * 1024;` and return its byte value.
fn parse_mib_cap(source: &str, declaration: &str, origin: &str) -> usize {
    let start = source
        .find(declaration)
        .unwrap_or_else(|| panic!("{origin}: missing `{declaration}`"));
    let rest = &source[start + declaration.len()..];
    let end = rest
        .find(';')
        .unwrap_or_else(|| panic!("{origin}: missing `;` after `{declaration}`"));
    let factors: Vec<usize> = rest[..end]
        .split('*')
        .map(str::trim)
        .map(|part| {
            part.parse::<usize>()
                .unwrap_or_else(|_| panic!("{origin}: unsupported cap expression: {part}"))
        })
        .collect();
    assert!(factors.len() >= 2, "{origin}: cap must be in MiB factors");
    assert!(
        factors[1..].iter().all(|factor| *factor == 1024),
        "{origin}: unexpected cap factors: {factors:?}"
    );
    let cap: usize = factors.iter().product();
    assert!(cap >= 1024 * 1024, "{origin}: implausibly small cap: {cap}");
    cap
}

#[test]
fn rust_and_typescript_share_one_ndjson_frame_cap() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let rust_source = fs::read_to_string(root.join("src/ipc/frame.rs")).unwrap();
    let ts_source = fs::read_to_string(root.join("../ts-ipc/client.ts")).unwrap();

    let rust_cap = parse_mib_cap(
        &rust_source,
        "pub const MAX_NDJSON_LINE_BYTES: usize =",
        "frame.rs",
    );
    let ts_cap = parse_mib_cap(&ts_source, "export const MAX_FRAME_BYTES =", "client.ts");

    assert_eq!(
        rust_cap, ts_cap,
        "Rust and TypeScript NDJSON frame caps diverged (#1190)"
    );
}
