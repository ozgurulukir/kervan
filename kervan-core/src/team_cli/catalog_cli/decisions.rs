//! Architectural decisions querying catalog CLI subcommands.

use std::path::{Path, PathBuf};

use crate::engine::memory::{parse_category, MemoryEntry, MemoryStore};
use crate::team_cli::args::{flag_value, unknown_flag_err};

pub fn resolve_memory_path(project_arg: Option<&str>) -> PathBuf {
    if let Some(slug) = project_arg {
        let p = PathBuf::from(slug);
        if p.extension().is_some_and(|ext| ext == "jsonl") {
            return p;
        }
        if p.exists() {
            return p.join(".kervan").join("memory.jsonl");
        }
        // Read-only CLI: the state-root file path (never `/tmp`), and the empty
        // sentinel when no root resolves so the read simply finds nothing rather
        // than seeding or going cwd-relative (#669).
        let projects_file = crate::brand::state_path("projects.json");
        if let Ok(content) = std::fs::read_to_string(&projects_file) {
            if let Ok(entries) =
                serde_json::from_str::<Vec<crate::engine::projects::ProjectEntry>>(&content)
            {
                if let Some(entry) = entries
                    .iter()
                    .find(|e| e.id.starts_with(slug) || e.cwd.ends_with(slug))
                {
                    return PathBuf::from(&entry.cwd)
                        .join(".kervan")
                        .join("memory.jsonl");
                }
            }
        }
    }
    let local = Path::new(".kervan/memory.jsonl");
    if local.exists() {
        return local.to_path_buf();
    }
    crate::brand::state_path("memory.jsonl")
}

pub async fn cmd_decisions(args: &[String]) -> Result<(), String> {
    let mut project = None;
    let mut category_filter = Some("decision".to_string());
    let mut as_json = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "list" => {
                i += 1;
            }
            "--project" | "-p" => {
                let raw = flag_value(args, "--project", i)?;
                project = Some(raw);
                i += 2;
            }
            "--category" | "-c" => {
                let raw = flag_value(args, "--category", i)?;
                if raw.to_lowercase() == "all" {
                    category_filter = None;
                } else {
                    category_filter = Some(raw);
                }
                i += 2;
            }
            "--json" => {
                as_json = true;
                i += 1;
            }
            other => {
                return Err(unknown_flag_err(
                    other,
                    &["list", "--project", "-p", "--category", "-c", "--json"],
                ));
            }
        }
    }

    let mem_path = resolve_memory_path(project.as_deref());
    if !mem_path.exists() {
        if as_json {
            println!("[]");
        } else {
            println!("No memory file found at '{}'.", mem_path.display());
        }
        return Ok(());
    }

    let store = MemoryStore::load_with_path(mem_path.clone());
    let all_entries = store.list().await;
    let filtered: Vec<&MemoryEntry> = all_entries
        .iter()
        .filter(|e| !e.archived)
        .filter(|e| {
            if let Some(ref cat_str) = category_filter {
                let target_cat = parse_category(cat_str);
                e.category == target_cat
            } else {
                true
            }
        })
        .collect();

    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&filtered).unwrap_or_default()
        );
        return Ok(());
    }

    if filtered.is_empty() {
        println!("No matching decisions in memory ({})", mem_path.display());
        return Ok(());
    }

    println!(
        "\nDecisions & Architectural Memory ({})",
        mem_path.display()
    );
    println!("{:-<100}", "");
    println!(
        "{:<10} {:<6} {:<6} {:<40} {:<34}",
        "ID", "IMP", "RECALL", "SOURCE", "CONTENT"
    );
    println!("{:-<100}", "");

    for e in &filtered {
        let content_snippet = if e.content.chars().count() > 32 {
            let truncated: String = e.content.chars().take(32).collect();
            format!("{}...", truncated)
        } else {
            e.content.clone()
        };
        let source_snippet = if e.source.chars().count() > 38 {
            let truncated: String = e.source.chars().take(38).collect();
            format!("{}...", truncated)
        } else {
            e.source.clone()
        };
        println!(
            "{:<10} {:<6.2} {:<6} {:<40} {:<34}",
            e.id, e.importance, e.recall_count, source_snippet, content_snippet
        );
    }
    println!("{:-<100}", "");
    println!("Total: {} entry/entries\n", filtered.len());

    Ok(())
}
