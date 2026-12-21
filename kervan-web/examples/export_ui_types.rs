//! Regenerate `ui/src/protocol/generated.ts` from the `kervan-web` wire structs.
//!
//! Usage: cargo run -p kervan-web --example export_ui_types [output-path]

use kervan_web::ts_bindings::{generate, GENERATED_REL_PATH};
use std::path::PathBuf;

fn default_output() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(GENERATED_REL_PATH)
}

fn main() -> std::io::Result<()> {
    let path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(default_output);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, generate())?;
    println!("wrote {}", path.display());
    Ok(())
}
