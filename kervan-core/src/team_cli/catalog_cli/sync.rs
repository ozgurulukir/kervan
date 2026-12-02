//! `kervan-team catalog sync` — scan the registered ecosystem layers and
//! rewrite `.kervan/catalog.jsonl`.

use crate::team_cli::args::{flag_value, unknown_flag_err};

pub async fn cmd_catalog_sync(args: &[String]) -> Result<(), String> {
    let mut category: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--category" | "-c" => {
                let raw = flag_value(args, "--category", i)?;
                category = Some(raw);
                i += 2;
            }
            other => {
                return Err(unknown_flag_err(other, &["--category", "-c"]));
            }
        }
    }

    println!("\n🔄 Synchronizing Kervan Catalog Across Ecosystem Layers...\n");
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let cat_file = cwd.join(".kervan").join("catalog.jsonl");
    let store = crate::engine::catalog::CatalogStore::open(&cat_file)
        .await
        .map_err(|e| format!("Failed to open catalog store: {}", e))?;
    store
        .set_trust_gate(crate::config::load_global_config().trust_gate)
        .await;

    let report = if let Some(ref cat_str) = category {
        let cat: crate::engine::catalog::IndexCategory = cat_str
            .parse()
            .map_err(|e| format!("Invalid category '{}': {}", cat_str, e))?;
        store.sync_category(cat, &cwd).await
    } else {
        store.sync_all(&cwd).await
    }
    .map_err(|e| format!("Sync error: {}", e))?;
    // The debounced exporter flushes on a 100 ms timer, and this process exits
    // (dropping the runtime) right after printing: without an explicit flush the
    // last window of entries never reaches catalog.jsonl.
    store
        .flush_export()
        .await
        .map_err(|e| format!("Sync export flush error: {}", e))?;

    println!("  Scanned:    {} item(s)", report.scanned);
    println!("  Registered: {} new item(s)", report.registered);
    println!("  Updated:    {} modified item(s)", report.updated);
    println!("  Unchanged:  {} item(s)", report.unchanged);
    if !report.errors.is_empty() {
        println!("  Errors ({}):", report.errors.len());
        for err in &report.errors {
            println!("    - {}", err);
        }
    }
    println!("\n✨ Sync finished.\n");
    Ok(())
}
