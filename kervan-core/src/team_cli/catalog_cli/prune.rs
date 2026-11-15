//! Catalog artifact retention and pruning subcommand.

use crate::engine::catalog::layers::ArtifactLayer;
use crate::engine::catalog::naming::ArtifactRetention;
use crate::engine::catalog::{CatalogStore, IndexCategory};
use crate::team_cli::args::{flag_value, parse_duration_to_days, unknown_flag_err};

pub fn prune_summary_line(total_deleted: usize, error_count: usize) -> String {
    let glyph = if error_count > 0 { "⚠️ " } else { "✨" };
    if error_count > 0 {
        format!(
            "\n{} Pruning finished with {} error(s). Total files deleted: {}\n",
            glyph, error_count, total_deleted
        )
    } else {
        format!(
            "\n{} Pruning complete. Total files deleted: {}\n",
            glyph, total_deleted
        )
    }
}

pub async fn cmd_catalog_prune(args: &[String]) -> Result<(), String> {
    let mut keep: usize = 10;
    let mut max_age_days: Option<u32> = None;
    let mut dry_run = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--keep" | "-k" => {
                let raw = flag_value(args, "--keep", i)?;
                keep = raw.parse().map_err(|_| {
                    format!("--keep requires a number, got '{}'. Example: --keep 5", raw)
                })?;
                i += 2;
            }
            "--older-than" => {
                let raw = flag_value(args, "--older-than", i)?;
                let days = parse_duration_to_days(&raw)?;
                max_age_days = Some(days);
                i += 2;
            }
            "--dry-run" | "-n" => {
                dry_run = true;
                i += 1;
            }
            other => {
                return Err(unknown_flag_err(
                    other,
                    &["--keep", "-k", "--older-than", "--dry-run", "-n"],
                ));
            }
        }
    }

    let age_msg = match max_age_days {
        Some(d) => format!("{}d", d),
        None => "none".to_string(),
    };
    println!(
        "\n🧹 Pruning Catalog Deliverables (keep: {}, older_than: {}, dry_run: {})\n",
        keep, age_msg, dry_run
    );

    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let artifact_layer = ArtifactLayer::with_retention(ArtifactRetention {
        keep_last: keep,
        max_age_days,
    });

    let candidate_dirs = [
        cwd.join("docs").join("history"),
        cwd.join(".kervan").join("history"),
        cwd.join("artifacts"),
    ];

    let mut total_deleted = 0;
    let mut error_count = 0usize;
    for dir in candidate_dirs {
        if dir.exists() {
            if dry_run {
                println!("  [Dry-run] Would inspect and prune: {}", dir.display());
            } else {
                match artifact_layer.prune_directory(&dir).await {
                    Ok(n) => {
                        if n > 0 {
                            println!("  Pruned {} old run(s) in {}", n, dir.display());
                            total_deleted += n;
                        }
                    }
                    Err(e) => {
                        eprintln!("  Error pruning {}: {}", dir.display(), e);
                        error_count += 1;
                    }
                }
            }
        }
    }

    let cat_file = cwd.join(".kervan").join("catalog.jsonl");
    let cat_db = cwd.join(".kervan").join("catalog-events.db");
    if (cat_file.exists() || cat_db.exists()) && !dry_run {
        match CatalogStore::open(&cat_file).await {
            Ok(store) => {
                let all = store.list_all().await;
                let mut removed_entries = 0;
                for entry in all {
                    if entry.category != IndexCategory::Artifact {
                        continue;
                    }
                    let full = cwd.join(&entry.relative_path);
                    if !full.exists() && !full.is_symlink() {
                        match store.remove(&entry.urn).await {
                            Ok(Some(_)) => removed_entries += 1,
                            Err(e) => {
                                eprintln!("  Error removing catalog record {}: {}", entry.urn, e);
                                error_count += 1;
                            }
                            Ok(None) => {}
                        }
                    }
                }
                if let Err(e) = store.compact().await {
                    eprintln!("  Error compacting catalog index: {}", e);
                    error_count += 1;
                }
                if removed_entries > 0 {
                    println!(
                        "  Compacted catalog index: removed {} missing deliverable record(s).",
                        removed_entries
                    );
                }
            }
            Err(e) => {
                eprintln!("  Error opening catalog store for compaction: {}", e);
                error_count += 1;
            }
        }
    }

    println!("{}", prune_summary_line(total_deleted, error_count));
    if error_count > 0 {
        return Err(format!(
            "prune hit {} error(s) — see the logged errors above; deleted so far: {}",
            error_count, total_deleted
        ));
    }
    Ok(())
}
