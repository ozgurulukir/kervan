use super::*;
use crate::engine::memory::store::{MemoryCategory, MemoryEntry};

fn entry(id: &str, content: &str, importance: f64) -> MemoryEntry {
    MemoryEntry {
        id: id.to_string(),
        content: content.to_string(),
        category: MemoryCategory::Fact,
        created_at: chrono::Utc::now().to_rfc3339(),
        source: "test".to_string(),
        importance,
        recall_count: 0,
        last_recalled_at: None,
        archived: false,
        ..Default::default()
    }
}

/// Hermetic store seeded on disk under `dir` (tempdir seam).
fn seeded_store(dir: &std::path::Path, file_name: &str, entries: Vec<MemoryEntry>) -> MemoryStore {
    let path = dir.join(file_name);
    let body = entries
        .iter()
        .map(|e| serde_json::to_string(e).unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&path, format!("{body}\n")).expect("seed memory file");
    MemoryStore::load_with_path(path)
}

#[tokio::test]
async fn merged_fragment_shows_global_and_project_entries() {
    // #1367 acceptance fixture: global-only + project-only entries both
    // appear in one prompt, project under its own section heading.
    let dir = tempfile::tempdir().expect("tempdir");
    let global = seeded_store(
        dir.path(),
        "global.jsonl",
        vec![entry("g1", "global only fact about tea", 0.9)],
    );
    let project = seeded_store(
        dir.path(),
        "project.jsonl",
        vec![entry("p1", "project only fact about this repo", 0.9)],
    );

    let merged = build_merged_prompt_memory(&global, &project, None)
        .await
        .expect("merged prompt memory");
    let text = merged.append_text.expect("append text");
    assert!(text.contains("# Long-term Memory"), "{text}");
    assert!(text.contains("global only fact about tea"), "{text}");
    let project_at = text.find("## Project memory").expect("project heading");
    let global_at = text
        .find("global only fact about tea")
        .expect("global entry");
    assert!(global_at < project_at, "global section first: {text}");
    assert!(
        text[project_at..].contains("project only fact about this repo"),
        "{text}"
    );
    assert!(text[project_at..].contains("### Facts"), "{text}");
    assert_eq!(merged.global_shown_ids, vec!["g1".to_string()]);
    assert_eq!(merged.project_shown_ids, vec!["p1".to_string()]);
}

#[tokio::test]
async fn same_store_delegates_to_single_store_fragment() {
    // Registry folding (#571): a cwd without `.kervan/` resolves to the
    // global store itself — the merged path must be byte-identical to
    // the single-store prompt, with no project section.
    let dir = tempfile::tempdir().expect("tempdir");
    let global = seeded_store(
        dir.path(),
        "global.jsonl",
        vec![entry("g1", "global only fact about tea", 0.9)],
    );
    let single = global.build_prompt_memory(None).await.expect("single");
    let merged = build_merged_prompt_memory(&global, &global, None)
        .await
        .expect("merged prompt memory");
    assert_eq!(merged.append_text, single.append_text());
    assert_eq!(merged.global_shown_ids, single.shown_ids);
    assert!(merged.project_shown_ids.is_empty());
    assert!(!merged
        .append_text
        .as_deref()
        .unwrap_or_default()
        .contains("## Project memory"));

    // A second instance over the same file is still the same logical
    // store: no double-render under a project heading.
    let twin = MemoryStore::load_with_path(dir.path().join("global.jsonl"));
    let merged_twin = build_merged_prompt_memory(&global, &twin, None)
        .await
        .expect("merged prompt memory");
    assert_eq!(merged_twin.append_text, single.append_text());
}

#[tokio::test]
async fn project_only_when_global_store_is_empty() {
    let dir = tempfile::tempdir().expect("tempdir");
    let global = seeded_store(dir.path(), "global.jsonl", vec![]);
    let project = seeded_store(
        dir.path(),
        "project.jsonl",
        vec![entry("p1", "project only fact about this repo", 0.9)],
    );
    let merged = build_merged_prompt_memory(&global, &project, None)
        .await
        .expect("merged prompt memory");
    let text = merged.append_text.expect("append text");
    assert!(text.contains("## Project memory"), "{text}");
    assert!(text.contains("project only fact about this repo"), "{text}");
    assert!(!text.contains("# Long-term Memory"), "{text}");
    assert!(merged.global_shown_ids.is_empty());
    assert_eq!(merged.project_shown_ids, vec!["p1".to_string()]);
}

#[test]
fn project_allowance_scales_with_global_budget() {
    assert_eq!(project_prompt_char_budget(6000), 2000);
    assert_eq!(project_prompt_char_budget(400), 400);
    assert_eq!(project_prompt_char_budget(100_000), 2000);
    assert_eq!(PROJECT_PROMPT_CHAR_BUDGET, 2000);
}

#[tokio::test]
async fn project_allowance_cannot_starve_global_floor() {
    // #1367 budget acceptance: global renders first with its full
    // configured budget; higher-importance project entries cannot push
    // global entries out, and project lines stay within the allowance
    // min(2000, global budget).
    let dir = tempfile::tempdir().expect("tempdir");
    let filler = |id: &str, tag: &str, importance: f64| {
        entry(
            id,
            &format!("{tag} {}", "alpha beta gamma delta ".repeat(3)),
            importance,
        )
    };
    let global = seeded_store(
        dir.path(),
        "global.jsonl",
        vec![
            filler("g1", "global top", 0.9),
            filler("g2", "global second", 0.8),
            filler("g3", "global overflow", 0.7),
        ],
    );
    let project = seeded_store(
        dir.path(),
        "project.jsonl",
        vec![
            filler("p1", "project top", 1.0),
            filler("p2", "project second", 0.99),
            filler("p3", "project third", 0.98),
            filler("p4", "project overflow", 0.97),
        ],
    );
    let budget = 200usize;
    // Isolate the budget-floor math from the default prompt-shaping blocks.
    let cfg = DecayConfig {
        prompt_char_budget: budget,
        endpoint_repeat: false,
        relevant_prefetch: false,
        prompt_recall_boost: false,
        ..DecayConfig::default()
    };
    global.set_decay_config(cfg.clone());
    project.set_decay_config(cfg);

    let merged = build_merged_prompt_memory(&global, &project, None)
        .await
        .expect("merged prompt memory");
    let text = merged.append_text.expect("append text");
    // Global floor: both fitting global entries shown despite every
    // project entry outranking them.
    assert!(text.contains("global top"), "{text}");
    assert!(text.contains("global second"), "{text}");
    assert!(
        merged.global_shown_ids.contains(&"g1".to_string())
            && merged.global_shown_ids.contains(&"g2".to_string()),
        "{:?}",
        merged.global_shown_ids
    );
    assert!(
        !merged.global_shown_ids.contains(&"g3".to_string()),
        "third global entry must overflow the 200-char global budget: {:?}",
        merged.global_shown_ids
    );
    // Project allowance: content chars of shown project lines bounded
    // by min(2000, 200) = 200.
    let project_entries = project.list().await;
    let shown_project_chars: usize = merged
        .project_shown_ids
        .iter()
        .map(|id| {
            project_entries
                .iter()
                .find(|e| &e.id == id)
                .map(|e| e.content.chars().count() + 2)
                .unwrap_or(0)
        })
        .sum();
    assert!(
        shown_project_chars <= project_prompt_char_budget(budget),
        "project allowance exceeded: {shown_project_chars}"
    );
    assert!(
        !merged.project_shown_ids.is_empty(),
        "project section must still render within its allowance"
    );
}

#[tokio::test]
async fn merged_prefetch_spans_both_stores_without_double_render() {
    // Prefetch (#1363) in merged mode: hits from both stores under one
    // shared budget, excluding fragment-shown ids per store.
    let dir = tempfile::tempdir().expect("tempdir");
    let fillers = |prefix: &str| -> Vec<MemoryEntry> {
        (0..3)
            .map(|i| {
                entry(
                    &format!("{prefix}-filler{i}"),
                    &format!(
                        "{prefix} filler record {i} {}",
                        "alpha beta gamma delta epsilon zeta ".repeat(3)
                    ),
                    0.9,
                )
            })
            .collect()
    };
    let mut global_entries = fillers("gg");
    global_entries.push(entry(
        "g-target",
        "Postgres port is 5433 on the staging cluster",
        0.3,
    ));
    let mut project_entries = fillers("pp");
    project_entries.push(entry(
        "p-target",
        "Postgres socket lives in the project sandbox dir",
        0.3,
    ));
    let global = seeded_store(dir.path(), "global.jsonl", global_entries);
    let project = seeded_store(dir.path(), "project.jsonl", project_entries);
    let config = DecayConfig {
        prompt_char_budget: 400,
        relevant_prefetch: true,
        ..DecayConfig::default()
    };
    global.set_decay_config(config.clone());
    project.set_decay_config(config);

    let merged = build_merged_prompt_memory(&global, &project, Some("postgres"))
        .await
        .expect("merged prompt memory");
    let text = merged.append_text.expect("append text");
    let prefetch_at = text.find("## Relevant memory").expect("prefetch block");
    let fragment_at = text.find("# Long-term Memory").expect("fragment");
    assert!(prefetch_at < fragment_at, "prefetch first: {text}");
    let prefetch = &text[prefetch_at..fragment_at];
    assert!(
        prefetch.contains("Postgres port is 5433"),
        "global prefetch hit: {prefetch}"
    );
    assert!(
        prefetch.contains("Postgres socket lives in the project sandbox"),
        "project prefetch hit: {prefetch}"
    );
    assert!(
        merged.global_shown_ids.contains(&"g-target".to_string()),
        "{:?}",
        merged.global_shown_ids
    );
    assert!(
        merged.project_shown_ids.contains(&"p-target".to_string()),
        "{:?}",
        merged.project_shown_ids
    );
    // No double-render: each target appears exactly once overall.
    assert_eq!(text.matches("Postgres port is 5433").count(), 1, "{text}");
    assert_eq!(
        text.matches("Postgres socket lives in the project sandbox")
            .count(),
        1,
        "{text}"
    );
}

/// Degraded store via the EISDIR seam: a directory at the memory path
/// makes the load fail and the store degraded (empty blind snapshot).
fn degraded_store(dir: &std::path::Path, file_name: &str) -> MemoryStore {
    let path = dir.join(file_name);
    std::fs::create_dir_all(&path).expect("dir at memory path");
    MemoryStore::load_with_path(path)
}

#[tokio::test]
async fn merged_fragment_degraded_store_renders_nothing_and_never_blocks_peer() {
    // A degraded store contributes no section and must not suppress
    // the healthy peer store in merged mode; both degraded → None.
    let dir = tempfile::tempdir().expect("tempdir");
    let healthy_global = seeded_store(
        dir.path(),
        "global.jsonl",
        vec![entry("g1", "global only fact about tea", 0.9)],
    );
    let healthy_project = seeded_store(
        dir.path(),
        "project.jsonl",
        vec![entry("p1", "project only fact about this repo", 0.9)],
    );
    let degraded_global = degraded_store(dir.path(), "degraded-global.jsonl");
    let degraded_project = degraded_store(dir.path(), "degraded-project.jsonl");
    assert!(
        degraded_global.degraded_reason().await.is_some(),
        "EISDIR seam must degrade the global store"
    );
    assert!(
        degraded_project.degraded_reason().await.is_some(),
        "EISDIR seam must degrade the project store"
    );

    let merged = build_merged_prompt_memory(&degraded_global, &healthy_project, None)
        .await
        .expect("project section still renders");
    let text = merged.append_text.clone().expect("append text");
    assert!(text.contains("project only fact about this repo"), "{text}");
    assert!(!text.contains("# Long-term Memory"), "{text}");
    assert!(merged.global_shown_ids.is_empty(), "{merged:?}");
    assert_eq!(merged.project_shown_ids, vec!["p1".to_string()]);

    let merged = build_merged_prompt_memory(&healthy_global, &degraded_project, None)
        .await
        .expect("global section still renders");
    let text = merged.append_text.clone().expect("append text");
    assert!(text.contains("global only fact about tea"), "{text}");
    assert!(!text.contains("## Project memory"), "{text}");
    assert_eq!(merged.global_shown_ids, vec!["g1".to_string()]);
    assert!(merged.project_shown_ids.is_empty(), "{merged:?}");

    assert!(
        build_merged_prompt_memory(&degraded_global, &degraded_project, None)
            .await
            .is_none(),
        "both stores degraded (empty snapshots) must render nothing"
    );
}

#[tokio::test]
async fn merged_prefetch_hides_archived_and_superseded_project_entries() {
    // With `temporal_enabled` on, archived and superseded project
    // entries surface in neither the fragment nor the prefetch; the
    // active entry still does. A tiny fragment budget forces the
    // active entry through the prefetch path.
    let dir = tempfile::tempdir().expect("tempdir");
    let mut superseded = entry("p-old", "quokka superseded stale fact", 0.3);
    superseded.valid_until = Some("2000-01-01T00:00:00+00:00".to_string());
    superseded.superseded_by = Some("p-active".to_string());
    let mut archived = entry("p-arch", "quokka archived stale fact", 0.3);
    archived.archived = true;
    let global = seeded_store(dir.path(), "global.jsonl", vec![]);
    let project = seeded_store(
        dir.path(),
        "project.jsonl",
        vec![
            entry("p-active", "quokka active current fact", 0.3),
            superseded,
            archived,
        ],
    );
    // Only the global store is stamped: the project config must be
    // derived from it (HIGH-1), so temporal filtering applies to the
    // project section and its prefetch candidates too.
    global.set_decay_config(DecayConfig {
        prompt_char_budget: 10,
        relevant_prefetch: true,
        temporal_enabled: true,
        ..DecayConfig::default()
    });

    let merged = build_merged_prompt_memory(&global, &project, Some("quokka"))
        .await
        .expect("merged prompt memory");
    let text = merged.append_text.expect("append text");
    assert!(
        text.contains("quokka active current fact"),
        "active entry must surface: {text}"
    );
    assert!(
        !text.contains("quokka superseded stale fact"),
        "superseded entry must stay hidden: {text}"
    );
    assert!(
        !text.contains("quokka archived stale fact"),
        "archived entry must stay hidden: {text}"
    );
    assert!(
        !merged.project_shown_ids.contains(&"p-old".to_string())
            && !merged.project_shown_ids.contains(&"p-arch".to_string()),
        "{:?}",
        merged.project_shown_ids
    );
}
