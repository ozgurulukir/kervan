//! Invariant test: IPC Schema Parity between Rust Core router and TypeScript IPC client (AGENTS.md §3.A).
//!
//! Asserts bidirectional parity:
//! 1. Every method in `kervan-core/src/ipc/router.rs` (`ClientMethod`) is registered in TypeScript `ts-ipc/protocol.ts` (`ALL_IPC_METHODS`).
//! 2. Every method in `ts-ipc/protocol.ts` is handled in `kervan-core/src/ipc/router.rs`.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

#[test]
fn test_ipc_schema_parity_with_typescript() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let router_path = manifest_dir.join("src/ipc/router.rs");
    let protocol_path = manifest_dir.join("../ts-ipc/protocol.ts");

    assert!(
        router_path.exists(),
        "router.rs must exist at {}",
        router_path.display()
    );
    assert!(
        protocol_path.exists(),
        "protocol.ts must exist at {}",
        protocol_path.display()
    );

    let router_source = fs::read_to_string(&router_path)
        .unwrap_or_else(|e| panic!("Failed to read router.rs: {}", e))
        .replace("\r\n", "\n");
    let protocol_source = fs::read_to_string(&protocol_path)
        .unwrap_or_else(|e| panic!("Failed to read protocol.ts: {}", e))
        .replace("\r\n", "\n");

    // Extract #[serde(rename = "...")] from router.rs ClientMethod definition
    let mut rust_methods = BTreeSet::new();
    let client_method_start = router_source
        .find("pub enum ClientMethod")
        .expect("ClientMethod enum not found in router.rs");
    let client_method_slice = &router_source[client_method_start..];
    let client_method_end = client_method_slice
        .find("\n}\n")
        .expect("End of ClientMethod enum not found");
    let client_method_body = &client_method_slice[..client_method_end];

    for line in client_method_body.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("#[serde(rename = \"") {
            if let Some(end) = rest.find('"') {
                rust_methods.insert(rest[..end].to_string());
            }
        }
    }

    // Extract methods from ALL_IPC_METHODS array in ts-ipc/protocol.ts
    let mut ts_methods = BTreeSet::new();
    let array_start = protocol_source
        .find("export const ALL_IPC_METHODS")
        .expect("ALL_IPC_METHODS array not found in protocol.ts");
    let array_slice = &protocol_source[array_start..];
    let bracket_start = array_slice
        .find('[')
        .expect("Opening bracket for ALL_IPC_METHODS not found");
    let inner_slice = &array_slice[bracket_start + 1..];
    let array_end = inner_slice
        .find("] as const;")
        .expect("End of ALL_IPC_METHODS array not found");
    let array_body = &inner_slice[..array_end];

    for line in array_body.lines() {
        let trimmed = line.trim().trim_matches(',');
        if trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2 {
            let method = &trimmed[1..trimmed.len() - 1];
            ts_methods.insert(method.to_string());
        }
    }

    // Sanity bounds only: exact counts belong to the diff assertions below, which fail on any
    // one-side addition. These guards catch catastrophic parser drift (empty or half-parsed
    // sets) after a router.rs/protocol.ts format change, without pinning a magic number that
    // goes stale on every benign RPC addition.
    assert!(
        rust_methods.len() >= 100,
        "Suspiciously few Rust ClientMethod methods parsed ({}), parser/format drift in router.rs?",
        rust_methods.len()
    );
    assert!(
        ts_methods.len() >= 100,
        "Suspiciously few TypeScript ALL_IPC_METHODS methods parsed ({}), parser/format drift in protocol.ts?",
        ts_methods.len()
    );

    let rust_missing_in_ts: Vec<_> = rust_methods.difference(&ts_methods).collect();
    let ts_missing_in_rust: Vec<_> = ts_methods.difference(&rust_methods).collect();

    assert!(
        rust_missing_in_ts.is_empty(),
        "Methods in Rust ClientMethod but missing in TypeScript ALL_IPC_METHODS: {:?}",
        rust_missing_in_ts
    );
    assert!(
        ts_missing_in_rust.is_empty(),
        "Methods in TypeScript ALL_IPC_METHODS but missing in Rust ClientMethod: {:?}",
        ts_missing_in_rust
    );
}
