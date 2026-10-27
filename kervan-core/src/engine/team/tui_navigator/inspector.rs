//! Inspector pane displaying entity metadata, provenance, and hashes.

use crate::engine::catalog::IndexEntry;

/// Render formatted key-value inspector lines for an IndexEntry.
pub fn render_entry_inspector(entry: &IndexEntry, width: usize) -> Vec<String> {
    let mut lines = Vec::new();

    lines.push(format_kv("URN", &entry.urn, width));
    lines.push(format_kv(
        "Path",
        &entry.relative_path.to_string_lossy(),
        width,
    ));
    lines.push(format_kv("Category", &format!("{}", entry.category), width));
    lines.push(format_kv("Hash (SHA)", &entry.content_hash, width));
    lines.push(format_kv("Size", &format!("{} B", entry.size_bytes), width));

    lines.push("─".repeat(width.min(40)));
    lines.push("Provenance & Environment:".to_string());

    let prov = &entry.provenance;
    let git_commit = prov.git_commit.as_deref().unwrap_or("unknown");
    let branch = prov.git_branch.as_deref().unwrap_or("unknown");
    lines.push(format_kv("Commit", git_commit, width));
    lines.push(format_kv("Branch", branch, width));
    lines.push(format_kv(
        "Tree Status",
        if prov.git_dirty {
            "DIRTY (uncommitted changes)"
        } else {
            "CLEAN"
        },
        width,
    ));

    if prov.team_id.is_some() || prov.agent_id.is_some() || prov.generator_model.is_some() {
        lines.push("─".repeat(width.min(40)));
        lines.push("Execution Context:".to_string());
        if let Some(ref team_id) = prov.team_id {
            lines.push(format_kv("Team ID", team_id, width));
        }
        if let Some(ref agent_id) = prov.agent_id {
            lines.push(format_kv("Agent ID", agent_id, width));
        }
        if let Some(ref model) = prov.generator_model {
            lines.push(format_kv("Model", model, width));
        }
        if let Some(ref run_id) = prov.run_id {
            lines.push(format_kv("Run ID", run_id, width));
        }
    }

    lines
}

/// Helper to format a label and value within given width bounds.
fn format_kv(label: &str, value: &str, max_width: usize) -> String {
    let raw = format!("{:<12} {}", format!("{}:", label), value);
    super::layout::truncate_chars(&raw, max_width)
}
