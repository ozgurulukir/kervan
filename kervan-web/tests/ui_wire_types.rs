//! Drift check for the generated UI wire types (#1236).
//!
//! The checked-in `ui/src/protocol/generated.ts` must match the `ts-rs`
//! output for the `kervan-web` wire structs byte for byte. This runs inside
//! `cargo test --workspace` (and therefore both CI and `npm run verify-all`).

use kervan_web::ts_bindings::{generate, GENERATED_REL_PATH};
use std::path::PathBuf;

#[test]
fn checked_in_ui_wire_types_match_kervan_web_structs() {
    let expected = generate();
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(GENERATED_REL_PATH);
    let actual = std::fs::read_to_string(&path).unwrap_or_default();
    assert_eq!(
        actual,
        expected,
        "{} is stale; regenerate it with `cargo run -p kervan-web --example export_ui_types`",
        path.display()
    );
}
