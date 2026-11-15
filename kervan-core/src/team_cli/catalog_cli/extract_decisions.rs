//! Catalog deliverable decision extraction subcommand.

use std::path::{Path, PathBuf};

use crate::engine::catalog::events::CatalogEventLog;
use crate::engine::catalog::history::state_at_seq;
use crate::engine::catalog::{IndexCategory, IndexEntry};
use crate::engine::memory::{
    decision_provenance_urn_from_entry, process_and_upsert_deliverable_decisions,
    DecisionExtractor, MemoryStore,
};
use crate::team_cli::args::{flag_value, unknown_flag_err};
use crate::team_cli::catalog_cli::decisions::resolve_memory_path;

pub async fn cmd_catalog_extract_decisions(args: &[String]) -> Result<(), String> {
    let mut target = None;
    let mut project = None;
    let mut dry_run = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--project" | "-p" => {
                let raw = flag_value(args, "--project", i)?;
                project = Some(raw);
                i += 2;
            }
            "--dry-run" | "-n" => {
                dry_run = true;
                i += 1;
            }
            arg if !arg.starts_with('-') && target.is_none() => {
                target = Some(arg.to_string());
                i += 1;
            }
            other => {
                return Err(unknown_flag_err(
                    other,
                    &["<urn_or_file_path>", "--project", "-p", "--dry-run", "-n"],
                ));
            }
        }
    }

    let target_spec = target.ok_or_else(|| {
        "Usage: kervan-team catalog extract-decisions <urn_or_file_path> [--project <slug>] [--dry-run]".to_string()
    })?;
    if target_spec.trim().is_empty() {
        return Err(
            "extract-decisions: target must be a catalog artifact URN or a file \
             path — got an empty value."
                .to_string(),
        );
    }

    let (file_path, urn) = if target_spec.starts_with("urn:kervan:") {
        let db_path = Path::new(".kervan/catalog-events.db");
        if !db_path.exists() {
            return Err(format!(
                "Catalog event database not found at '{}'",
                db_path.display()
            ));
        }
        let log = CatalogEventLog::open_read_only(db_path)
            .map_err(|e| format!("Failed to open catalog events: {e}"))?;
        let head_seq = log.last_seq().map_err(|e| e.to_string())?;
        let state_res = state_at_seq(&log, head_seq).map_err(|e| e.to_string())?;
        let entry = state_res
            .state
            .entries
            .get(&target_spec)
            .ok_or_else(|| format!("URN '{}' not found in catalog.", target_spec))?;
        let decision_urn = decision_provenance_urn_from_entry(entry).unwrap_or_else(|| {
            eprintln!(
                "Warning: entry '{}' has no pointer_path/agent_id provenance; \
                 decisions are keyed on the raw catalog URN '{}'. Future \
                 revisions of this artifact (new catalog URNs) will be \
                 stored as separate decision entries, not updates.",
                entry.name, target_spec
            );
            target_spec.clone()
        });
        (entry.relative_path.clone(), decision_urn)
    } else {
        let p = PathBuf::from(&target_spec);
        let synthetic_urn = IndexEntry::build_urn(IndexCategory::Artifact, "local", &target_spec);
        (p, synthetic_urn)
    };

    if !file_path.exists() {
        return Err(format!(
            "Deliverable file not found at '{}'",
            file_path.display()
        ));
    }

    let content = tokio::fs::read_to_string(&file_path)
        .await
        .map_err(|e| format!("Failed to read file '{}': {e}", file_path.display()))?;

    let decisions = DecisionExtractor::extract(&content, Some(&file_path));
    if decisions.is_empty() {
        println!(
            "No architectural decisions detected in '{}'.\nTip: Ensure document contains standard ADR/RFC headers (## Context, ## Decision, ## Consequences) or frontmatter (type: adr|rfc).",
            file_path.display()
        );
        return Ok(());
    }

    println!(
        "\nExtracted {} decision(s) from '{}':",
        decisions.len(),
        file_path.display()
    );
    for (idx, d) in decisions.iter().enumerate() {
        println!("  {}. [{}] {}", idx + 1, d.title, d.decision);
    }

    if dry_run {
        println!("\n[DRY RUN] Decisions were not persisted to MemoryStore.");
        return Ok(());
    }

    let mem_path = resolve_memory_path(project.as_deref());
    let store = MemoryStore::load_with_path(mem_path.clone());
    let summary =
        process_and_upsert_deliverable_decisions(&content, &urn, Some(&file_path), &store).await;

    let persisted = summary.created + summary.updated;
    let glyph = if persisted == 0 && summary.extracted > 0 {
        "⚠️"
    } else {
        "✓"
    };
    println!(
        "\n{} Persisted {} decision(s) into memory store ({}) — {} created, {} updated, {} skipped\n",
        glyph,
        persisted,
        mem_path.display(),
        summary.created,
        summary.updated,
        summary.skipped
    );
    if !decisions.is_empty() && summary.extracted == 0 {
        println!(
            "Decision extraction is disabled in memory config (memory.decision_extraction.enabled = false) — nothing was persisted."
        );
    }
    if summary.rejected + summary.failed > 0 {
        eprintln!(
            "⚠️  {} decision(s) were NOT persisted ({} rejected: content failed memory validation — review and reword them; {} failed: memory store write error — see the log above).",
            summary.rejected + summary.failed,
            summary.rejected,
            summary.failed
        );
    }
    if summary.extracted > 0 && summary.created + summary.updated == 0 && summary.failed > 0 {
        return Err(format!(
            "All {} extracted decision(s) failed to persist to the memory store at '{}'.",
            summary.failed,
            mem_path.display()
        ));
    }

    Ok(())
}
