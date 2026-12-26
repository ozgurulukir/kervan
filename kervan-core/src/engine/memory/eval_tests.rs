//! Hermetic behavioral eval suite for long-term memory (#1370).
//!
//! Scenario-style, tempdir-only tests over `MemoryStore` with no daemon,
//! network, or real `~/.kervan` access. Each group prints a stable-format
//! `eval <key>=<value>` scorecard so regressions report precision numbers
//! rather than bare panics, and these numbers are the reference a defaults
//! change (`temporal_enabled`, `write_policy`) must cite.

use std::fmt;
use std::path::Path;

use super::decay::DecayConfig;
use super::extractor::process_and_upsert_deliverable_decisions;
use super::merged_prompt::build_merged_prompt_memory;
use super::store::{MemoryCategory, MemoryEntry, MemoryStore};
use super::write::{MemoryWritePolicy, WriteOutcomeKind};
use crate::engine::memory::MemoryArchive;

/// Upper bound on non-entry characters in a long-term fragment: header,
/// usage meter, category headings, and the omitted-count note. The
/// `prompt_char_budget` caps the rendered entry lines themselves; this
/// constant caps the whole rendered block.
const FRAGMENT_OVERHEAD_CAP: usize = 400;

#[derive(Debug, Clone)]
struct Scorecard {
    scenario: &'static str,
    metrics: Vec<(&'static str, String)>,
}

impl Scorecard {
    fn new(scenario: &'static str) -> Self {
        Self {
            scenario,
            metrics: Vec::new(),
        }
    }

    fn add(&mut self, key: &'static str, value: impl fmt::Display) {
        self.metrics.push((key, value.to_string()));
    }

    fn report(&self) {
        eprintln!("{self}");
    }
}

impl fmt::Display for Scorecard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "eval scenario={}", self.scenario)?;
        for (key, value) in &self.metrics {
            writeln!(f, "eval {key}={value}")?;
        }
        Ok(())
    }
}

fn temp_store() -> (tempfile::TempDir, MemoryStore) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("memory.jsonl");
    (dir, MemoryStore::load_with_path(path))
}

fn entry(id: &str, content: &str, category: MemoryCategory, importance: f64) -> MemoryEntry {
    MemoryEntry {
        id: id.to_string(),
        content: content.to_string(),
        category,
        created_at: chrono::Utc::now().to_rfc3339(),
        source: "eval".to_string(),
        importance,
        recall_count: 0,
        last_recalled_at: None,
        archived: false,
        ..Default::default()
    }
}

/// Seed on disk so the eval exercises the real JSONL load path too.
fn seeded_store(dir: &Path, file_name: &str, entries: &[MemoryEntry]) -> MemoryStore {
    let path = dir.join(file_name);
    let body = entries
        .iter()
        .map(|e| serde_json::to_string(e).expect("serialize entry"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&path, format!("{body}\n")).expect("seed memory file");
    MemoryStore::load_with_path(path)
}

/// Exact directory contents (file names and bytes) for zero-write assertions.
fn dir_snapshot(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .expect("read dir")
        .map(|e| {
            let e = e.expect("dir entry");
            let name = e.file_name().to_string_lossy().into_owned();
            let bytes = std::fs::read(e.path()).expect("read file");
            (name, bytes)
        })
        .collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries
}

fn disk_rows(dir: &Path) -> Vec<MemoryEntry> {
    let body = std::fs::read_to_string(dir.join("memory.jsonl")).expect("read memory.jsonl");
    body.lines()
        .map(|l| serde_json::from_str(l).expect("disk row is JSON"))
        .collect()
}

/// Group 1 — Extraction/retrieval: known entries across all four categories,
/// queried by distinctive terms; the expected id must rank in top-5 of
/// `search_scored`. Reports precision@5 and top-1 accuracy.
#[tokio::test]
async fn eval_group1_extraction_retrieval_precision_at_5() {
    let dir = tempfile::tempdir().expect("tempdir");
    let known = vec![
        entry(
            "fact-postgres",
            "postgres primary listens on port 5433",
            MemoryCategory::Fact,
            0.9,
        ),
        entry(
            "fact-redis",
            "redis cache expires after 30 minutes",
            MemoryCategory::Fact,
            0.8,
        ),
        entry(
            "fact-backup",
            "nightly backups land in object storage at 02:00",
            MemoryCategory::Fact,
            0.7,
        ),
        entry(
            "pref-concise",
            "user prefers concise answers during code review",
            MemoryCategory::Preference,
            0.8,
        ),
        entry(
            "pref-rust",
            "user chooses rust over python for daemon work",
            MemoryCategory::Preference,
            0.7,
        ),
        entry(
            "pref-tabs",
            "user wants spaces instead of tabs in yaml files",
            MemoryCategory::Preference,
            0.6,
        ),
        entry(
            "dec-noise",
            "mesh transport adopted noise xx handshake",
            MemoryCategory::Decision,
            0.85,
        ),
        entry(
            "dec-tokio",
            "atomic memory rewrites use tokio fs temp files",
            MemoryCategory::Decision,
            0.85,
        ),
        entry(
            "dec-jsonl",
            "long term memory remains append only jsonl",
            MemoryCategory::Decision,
            0.8,
        ),
        entry(
            "exp-tempdir",
            "hermetic tests isolate writes under tempdir paths",
            MemoryCategory::Experience,
            0.6,
        ),
        entry(
            "exp-fsync",
            "fsync before rename prevents partial file publication",
            MemoryCategory::Experience,
            0.6,
        ),
        entry(
            "exp-mutex",
            "short mutex scopes prevent async deadlocks",
            MemoryCategory::Experience,
            0.6,
        ),
    ];
    // Higher-importance distractors that share only part of a query's terms:
    // full query coverage must outrank importance, so a broken ranking
    // (e.g. reversed or importance-only) fails precision@5 and top-1 loudly.
    let distractors = [
        (
            "dist-pg-redis",
            "postgres redis nightly backups use object storage",
            MemoryCategory::Fact,
        ),
        (
            "dist-redis-30",
            "redis cache keys expire after 30 minutes",
            MemoryCategory::Fact,
        ),
        (
            "dist-concise-rust",
            "concise answers and code style in rust",
            MemoryCategory::Preference,
        ),
        (
            "dist-spaces-yaml",
            "user prefers spaces in yaml files",
            MemoryCategory::Preference,
        ),
        (
            "dist-noise-jsonl",
            "noise xx transport protects jsonl logs",
            MemoryCategory::Decision,
        ),
        (
            "dist-tokio-rename",
            "tokio fs writes and atomic rename",
            MemoryCategory::Decision,
        ),
        (
            "dist-tempdir-fsync",
            "hermetic tempdir fsync rename deadlock tests",
            MemoryCategory::Experience,
        ),
        (
            "dist-mutex-async",
            "mutex scopes prevent async partial writes",
            MemoryCategory::Experience,
        ),
        (
            "dist-primary-5433",
            "nightly backups and primary 5433 notes",
            MemoryCategory::Fact,
        ),
        (
            "dist-append-fsync",
            "append only audit logs with fsync",
            MemoryCategory::Decision,
        ),
        (
            "dist-python-daemon",
            "python daemon launch flags",
            MemoryCategory::Preference,
        ),
        (
            "dist-vocab-a",
            "postgres nightly concise rust noise tokio hermetic mutex",
            MemoryCategory::Fact,
        ),
        (
            "dist-vocab-b",
            "primary redis object review python xx atomic tempdir scopes",
            MemoryCategory::Decision,
        ),
        (
            "dist-vocab-c",
            "5433 expires 02:00 code daemon handshake rewrites isolate async",
            MemoryCategory::Preference,
        ),
        (
            "dist-tabs-jsonl",
            "jsonl fsync tabs yaml",
            MemoryCategory::Experience,
        ),
    ];
    let entries: Vec<MemoryEntry> = known
        .into_iter()
        .chain(
            distractors
                .iter()
                .map(|(id, text, cat)| entry(id, text, cat.clone(), 0.9)),
        )
        .collect();
    let store = seeded_store(dir.path(), "memory.jsonl", &entries);

    let cases: Vec<(&str, &str, Option<MemoryCategory>)> = vec![
        ("postgres primary 5433", "fact-postgres", None),
        ("redis expires 30", "fact-redis", None),
        ("nightly object 02:00", "fact-backup", None),
        ("concise code review", "pref-concise", None),
        ("rust python daemon", "pref-rust", None),
        ("spaces tabs yaml", "pref-tabs", None),
        (
            "noise xx handshake",
            "dec-noise",
            Some(MemoryCategory::Decision),
        ),
        ("tokio atomic rewrites", "dec-tokio", None),
        ("append only jsonl", "dec-jsonl", None),
        ("hermetic tempdir isolate", "exp-tempdir", None),
        ("fsync rename partial", "exp-fsync", None),
        (
            "mutex scopes async deadlocks",
            "exp-mutex",
            Some(MemoryCategory::Experience),
        ),
    ];
    let mut top5_hits = 0usize;
    let mut top1_hits = 0usize;
    for (query, expected_id, category) in &cases {
        let hits = store.search_scored(query, category.clone(), false, 5).await;
        let ids: Vec<&str> = hits.iter().map(|(_, e)| e.id.as_str()).collect();
        if ids.contains(expected_id) {
            top5_hits += 1;
        }
        if ids.first() == Some(expected_id) {
            top1_hits += 1;
        }
    }
    let queries = cases.len();
    let mut categories: Vec<MemoryCategory> = Vec::new();
    for e in &entries {
        if !categories.contains(&e.category) {
            categories.push(e.category.clone());
        }
    }
    let mut card = Scorecard::new("group1_extraction_retrieval");
    card.add("seeded_entries", entries.len());
    card.add("categories", categories.len());
    card.add("queries", queries);
    card.add("top1_hits", top1_hits);
    card.add("top5_hits", top5_hits);
    card.add(
        "precision_at_5",
        format!("{:.4}", top5_hits as f64 / queries as f64),
    );
    card.report();
    assert_eq!(
        top5_hits, queries,
        "every expected entry must rank in top-5\n{card}"
    );
    assert_eq!(top1_hits, queries, "distinctive queries rank first\n{card}");
}

/// Group 2 — Multi-session: a cwd with a project store merges global and
/// project (#1367); a cwd without one stays byte-identical to the global
/// single-store fragment.
#[tokio::test]
async fn eval_group2_multi_session_merged_fragment() {
    let dir = tempfile::tempdir().expect("tempdir");
    let shared = "shared standard for jsonl storage";
    let global = seeded_store(
        dir.path(),
        "global.jsonl",
        &[
            entry(
                "g-only",
                "globalOnly tea preference",
                MemoryCategory::Preference,
                0.9,
            ),
            entry("g-shared", shared, MemoryCategory::Fact, 0.8),
        ],
    );
    let project = seeded_store(
        dir.path(),
        "project.jsonl",
        &[
            entry(
                "p-only",
                "projectOnly kervan repo convention",
                MemoryCategory::Fact,
                0.9,
            ),
            entry("p-shared", shared, MemoryCategory::Fact, 0.8),
        ],
    );

    let merged = build_merged_prompt_memory(&global, &project, None)
        .await
        .expect("merged prompt memory");
    let text = merged.append_text.expect("merged append text");
    let project_at = text.find("## Project memory").expect("project section");
    let global_at = text
        .find("globalOnly tea preference")
        .expect("global entry");
    assert!(
        global_at < project_at,
        "global section renders first\n{text}"
    );
    assert!(text.contains("### Facts"), "project groups nest\n{text}");
    assert!(
        text.contains("## Preferences"),
        "global groups stay\n{text}"
    );
    assert!(
        text[project_at..].contains("projectOnly kervan repo convention"),
        "project entry present\n{text}"
    );
    let shared_rendered = text.matches(shared).count();
    assert_eq!(
        shared_rendered, 2,
        "shared fact renders in both sections\n{text}"
    );

    let single = global.build_prompt_memory(None).await.expect("single");
    let folded = build_merged_prompt_memory(&global, &global, None)
        .await
        .expect("folded prompt memory");
    let twin = MemoryStore::load_with_path(dir.path().join("global.jsonl"));
    let folded_twin = build_merged_prompt_memory(&global, &twin, None)
        .await
        .expect("folded twin prompt memory");
    let global_only_identical = usize::from(
        folded.append_text == single.append_text()
            && folded_twin.append_text == single.append_text()
            && !folded
                .append_text
                .as_deref()
                .unwrap_or_default()
                .contains("## Project memory"),
    );

    let mut card = Scorecard::new("group2_multi_session");
    card.add("global_entries", global.list().await.len());
    card.add("project_entries", project.list().await.len());
    card.add("merged_global_shown", merged.global_shown_ids.len());
    card.add("merged_project_shown", merged.project_shown_ids.len());
    card.add("shared_rendered", shared_rendered);
    card.add("merged_char_len", text.chars().count());
    card.add("project_heading", text.matches("## Project memory").count());
    card.add("global_only_identical", global_only_identical);
    card.report();
    assert_eq!(merged.global_shown_ids.len(), 2, "\n{card}");
    assert_eq!(merged.project_shown_ids.len(), 2, "\n{card}");
    assert_eq!(folded.project_shown_ids.len(), 0, "\n{card}");
    assert_eq!(
        global_only_identical, 1,
        "global-only cwd unchanged\n{card}"
    );
}

/// Group 3 — Temporal: writing v1 then v2 on one topic supersedes v1;
/// fragment, search and listing show v2 only, while v1 stays reachable via
/// the raw JSONL list-all path and the explicit archive path.
#[tokio::test]
async fn eval_group3_temporal_supersede_visibility() {
    let (dir, store) = temp_store();
    let config = DecayConfig {
        temporal_enabled: true,
        write_policy: MemoryWritePolicy::Assist,
        ..DecayConfig::default()
    };
    store.set_decay_config(config.clone());

    let v1 = store
        .add_with_topic(
            "postgres primary port is 5433".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
            0.8,
            Some("user:db-port".to_string()),
        )
        .await
        .expect("v1 write");
    assert_eq!(v1.kind, WriteOutcomeKind::Created);
    let v2 = store
        .add_with_topic(
            "postgres primary port is 5434".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
            0.8,
            Some("user:db-port".to_string()),
        )
        .await
        .expect("v2 write");
    assert_eq!(v2.kind, WriteOutcomeKind::Superseded);
    assert_eq!(v2.entry.supersedes.as_deref(), Some(v1.entry.id.as_str()));

    let disk = disk_rows(dir.path());
    let closed_v1 = disk
        .iter()
        .find(|e| e.id == v1.entry.id)
        .expect("v1 kept in raw JSONL history");
    assert!(closed_v1.valid_until.is_some(), "v1 validity closed");
    assert_eq!(
        closed_v1.superseded_by.as_deref(),
        Some(v2.entry.id.as_str())
    );

    let fragment = store.build_prompt_fragment().await.expect("fragment");
    let prompt = store
        .build_prompt_memory(None)
        .await
        .expect("prompt memory");
    let hits = store
        .search_scored("postgres primary port", None, false, 10)
        .await;
    let listed = store.list().await;

    // Explicit archive path can still reach the closed predecessor.
    let archive = MemoryArchive::load_with_path(dir.path().join("memory_archive.jsonl"));
    let archived = store
        .archive_by_id(&v1.entry.id, &archive)
        .await
        .expect("archive succeeds")
        .expect("closed predecessor found by explicit archive path");
    assert_eq!(archived.valid_until, closed_v1.valid_until);
    let hits_after = store
        .search_scored("postgres primary port", None, false, 10)
        .await;
    let listed_after = store.list().await;

    let mut card = Scorecard::new("group3_temporal_supersede");
    card.add("disk_rows", disk.len());
    card.add("active_versions", listed.len());
    card.add("fragment_v2", usize::from(fragment.contains("5434")));
    card.add("fragment_v1", usize::from(fragment.contains("5433")));
    card.add(
        "prompt_v1",
        usize::from(prompt.append_text().unwrap_or_default().contains("5433")),
    );
    card.add("search_hits", hits.len());
    card.add("listed", listed.len());
    card.add(
        "archived_predecessor",
        usize::from(archived.id == v1.entry.id),
    );
    card.add("fragment_char_len", fragment.chars().count());
    card.report();

    assert!(fragment.contains("5434"), "v2 in fragment\n{card}");
    assert!(
        !fragment.contains("5433"),
        "v1 hidden from fragment\n{card}"
    );
    assert!(
        !prompt.append_text().unwrap_or_default().contains("5433"),
        "v1 hidden from prompt assembly\n{card}"
    );
    assert_eq!(hits.len(), 1, "search shows only v2\n{card}");
    assert_eq!(hits[0].1.id, v2.entry.id, "\n{card}");
    assert_eq!(
        listed.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
        vec![v2.entry.id.as_str()],
        "listing shows only v2\n{card}"
    );
    assert_eq!(hits_after.len(), 1, "archive leaves v2 searchable\n{card}");
    assert_eq!(listed_after.len(), 1, "archive leaves v2 active\n{card}");
}

/// Group 4 — Knowledge update: `assist` keeps exactly one active version,
/// `manual` (the current default) keeps both, and re-processing an identical
/// deliverable is all no-ops on the second pass.
#[tokio::test]
async fn eval_group4_knowledge_update_policy_and_idempotency() {
    let temporal = DecayConfig {
        temporal_enabled: true,
        ..DecayConfig::default()
    };
    assert_eq!(
        temporal.write_policy,
        MemoryWritePolicy::Manual,
        "current default policy documented"
    );

    let (assist_dir, assist) = temp_store();
    assist.set_decay_config(DecayConfig {
        write_policy: MemoryWritePolicy::Assist,
        ..temporal.clone()
    });
    let _a1 = assist
        .add_with_topic(
            "deploy target is staging cluster".to_string(),
            MemoryCategory::Decision,
            "auto".to_string(),
            0.8,
            Some("user:deploy-target".to_string()),
        )
        .await
        .expect("assist v1");
    let a2 = assist
        .add_with_topic(
            "deploy target is production canary".to_string(),
            MemoryCategory::Decision,
            "auto".to_string(),
            0.8,
            Some("user:deploy-target".to_string()),
        )
        .await
        .expect("assist v2");
    assert_eq!(a2.kind, WriteOutcomeKind::Superseded);
    let assist_active = assist.list().await.len();

    let (_manual_dir, manual) = temp_store();
    manual.set_decay_config(temporal.clone());
    let m1 = manual
        .add_with_topic(
            "deploy target is staging cluster".to_string(),
            MemoryCategory::Decision,
            "auto".to_string(),
            0.8,
            Some("user:deploy-target".to_string()),
        )
        .await
        .expect("manual v1");
    let m2 = manual
        .add_with_topic(
            "deploy target is production canary".to_string(),
            MemoryCategory::Decision,
            "auto".to_string(),
            0.8,
            Some("user:deploy-target".to_string()),
        )
        .await
        .expect("manual v2");
    assert_eq!(m2.kind, WriteOutcomeKind::Created);
    let manual_active = manual.list().await.len();

    let adr = r#"# ADR-001: SQLite Append-Only Log

## Context
JSONL catalog files suffered from concurrent write race conditions.

## Decision
We adopt SQLite in WAL mode for catalog-events.db.

## Consequences
Deterministic event replay and atomic compare-and-swap."#;
    let (_deliverable_dir, deliverable) = temp_store();
    let urn = "urn:kervan:catalog:eval:adr-001";
    let path_hint = Path::new("docs/adr/0001-eval.md");
    let first =
        process_and_upsert_deliverable_decisions(adr, urn, Some(path_hint), &deliverable).await;
    let listed_after_first = deliverable.list().await.len();
    let second =
        process_and_upsert_deliverable_decisions(adr, urn, Some(path_hint), &deliverable).await;
    let listed_after_second = deliverable.list().await.len();

    let mut card = Scorecard::new("group4_knowledge_update");
    card.add("default_write_policy", temporal.write_policy.as_str());
    card.add("assist_active", assist_active);
    card.add("assist_disk_rows", disk_rows(assist_dir.path()).len());
    card.add("manual_active", manual_active);
    card.add(
        "manual_ids_distinct",
        usize::from(m1.entry.id != m2.entry.id),
    );
    card.add("deliverable_extracted", first.extracted);
    card.add("first_pass_created", first.created);
    card.add("second_pass_created", second.created);
    card.add("second_pass_noops", second.updated);
    card.add("second_pass_rejected", second.rejected);
    card.add("second_pass_failed", second.failed);
    card.add("second_pass_skipped", second.skipped);
    card.report();

    assert_eq!(assist_active, 1, "assist keeps one active version\n{card}");
    assert_eq!(
        manual_active, 2,
        "manual keeps both versions active\n{card}"
    );
    assert_eq!(first.extracted, 1, "ADR parsed\n{card}");
    assert_eq!(first.created, 1, "first pass persists\n{card}");
    assert_eq!(
        (
            second.created,
            second.updated,
            second.rejected,
            second.failed,
            second.skipped
        ),
        (0, first.extracted, 0, 0, 0),
        "second pass is all no-ops\n{card}"
    );
    assert_eq!(
        listed_after_second, listed_after_first,
        "second pass adds no entries\n{card}"
    );
}

/// Group 5 — Abstention and fragment budget: non-matching queries return
/// empty search results and render no prefetch block; a matching query does
/// render the block; prompt assembly writes nothing while boost is off; an
/// over-budget store truncates within the documented cap with a note.
#[tokio::test]
async fn eval_group5_abstention_and_fragment_budget() {
    let dir = tempfile::tempdir().expect("tempdir");
    let budget = 600usize;
    let config = DecayConfig {
        temporal_enabled: true,
        relevant_prefetch: true,
        prompt_recall_boost: false,
        endpoint_repeat: false,
        prompt_char_budget: budget,
        ..DecayConfig::default()
    };

    let mut entries = Vec::new();
    for i in 0..24 {
        let category = match i % 4 {
            0 => MemoryCategory::Fact,
            1 => MemoryCategory::Preference,
            2 => MemoryCategory::Decision,
            _ => MemoryCategory::Experience,
        };
        entries.push(entry(
            &format!("bulk-{i:02}"),
            &format!(
                "token-{i:02}: remembered operational detail number {i:02} for the eval fixture \
                 covering storage and retrieval behavior"
            ),
            category,
            0.3 + (i % 5) as f64 * 0.1,
        ));
    }
    // Low importance so this entry is omitted from the main fragment but
    // still fetchable via the query-relevant prefetch block.
    entries.push(entry(
        "prefetch-target",
        "zephyr quantum kaleidoscope calibration note",
        MemoryCategory::Fact,
        0.1,
    ));
    let store = seeded_store(dir.path(), "memory.jsonl", &entries);
    store.set_decay_config(config.clone());

    let before = dir_snapshot(dir.path());
    let abstain_query = "xylophone nebula marmalade";
    let abstain_hits = store.search_scored(abstain_query, None, false, 5).await;
    let abstain_prompt = store
        .build_prompt_memory(Some(abstain_query))
        .await
        .expect("fragment still renders");
    let abstain_prefetch = store
        .build_relevant_prefetch_with(&config, abstain_query, &[])
        .await;
    let fragment = abstain_prompt.fragment.as_ref().expect("fragment");

    // Positive control: a matching query renders the prefetch block.
    let match_query = "zephyr quantum kaleidoscope";
    let match_hits = store.search_scored(match_query, None, false, 5).await;
    let match_prompt = store
        .build_prompt_memory(Some(match_query))
        .await
        .expect("prompt memory");
    let after = dir_snapshot(dir.path());

    let meter = fragment
        .text
        .lines()
        .next()
        .expect("meter line")
        .split_once('·')
        .expect("meter separator")
        .1;
    let used_chars: usize = meter
        .split('/')
        .next()
        .expect("used chars")
        .trim()
        .parse()
        .expect("used chars integer");
    let meter_budget: usize = meter
        .split('/')
        .nth(1)
        .expect("budget")
        .split_whitespace()
        .next()
        .expect("budget integer")
        .parse()
        .expect("budget integer");
    let truncated = fragment.text.contains("lower-priority memories not shown");

    let mut card = Scorecard::new("group5_abstention_and_budget");
    card.add("seeded_entries", entries.len());
    card.add("abstain_search_hits", abstain_hits.len());
    card.add(
        "abstain_prefetch",
        usize::from(abstain_prompt.prefetch.is_some()),
    );
    card.add(
        "abstain_prefetch_helper",
        usize::from(abstain_prefetch.is_some()),
    );
    card.add("match_search_hits", match_hits.len());
    card.add(
        "match_prefetch",
        usize::from(match_prompt.prefetch.is_some()),
    );
    card.add("writes_while_boost_off", usize::from(before != after));
    card.add("budget", meter_budget);
    card.add("used_chars", used_chars);
    card.add("fragment_char_len", fragment.text.chars().count());
    card.add("truncation_note", usize::from(truncated));
    card.report();

    assert_eq!(abstain_hits.len(), 0, "no-match search abstains\n{card}");
    assert!(
        abstain_prompt.prefetch.is_none() && abstain_prefetch.is_none(),
        "no-match renders no prefetch block\n{card}"
    );
    assert!(
        !abstain_prompt
            .append_text()
            .unwrap_or_default()
            .contains("## Relevant memory"),
        "no prefetch header on abstention\n{card}"
    );
    assert_eq!(
        match_hits
            .iter()
            .map(|(_, e)| e.id.as_str())
            .collect::<Vec<_>>(),
        vec!["prefetch-target"],
        "matching query still retrieves\n{card}"
    );
    assert!(
        match_prompt.prefetch.is_some(),
        "matching query renders prefetch block\n{card}"
    );
    assert_eq!(
        before, after,
        "prompt assembly performs zero writes\n{card}"
    );
    assert_eq!(
        meter_budget, budget,
        "header meter matches configured budget\n{card}"
    );
    assert!(
        used_chars <= budget,
        "selected entry chars within budget\n{card}"
    );
    assert!(
        fragment.text.chars().count() <= budget + FRAGMENT_OVERHEAD_CAP,
        "whole fragment within documented cap\n{card}"
    );
    assert!(
        truncated,
        "truncation note present when entries dropped\n{card}"
    );
}
