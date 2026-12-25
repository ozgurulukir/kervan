use super::*;
use crate::engine::memory::store::{MemoryCategory, MemoryEntry};
use crate::models::message::{ApiUserMessage, Message, MessageContent};
use serde_json::Value;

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

/// Store seeded on disk (tempdir seam) with three high-importance
/// fillers that exhaust a 400-char fragment budget, plus one
/// low-importance entry mentioning postgres/port below the cutoff.
fn seeded_store() -> (tempfile::TempDir, MemoryStore, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("memory.jsonl");
    let mut entries: Vec<MemoryEntry> = (0..3)
        .map(|i| {
            entry(
                &format!("filler{i}"),
                &format!(
                    "filler record {i} {}",
                    "alpha beta gamma delta epsilon zeta ".repeat(3)
                ),
                0.9,
            )
        })
        .collect();
    entries.push(entry(
        "pg-target",
        "Postgres port is 5433 on the staging cluster",
        0.3,
    ));
    let body = entries
        .iter()
        .map(|e| serde_json::to_string(e).unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&path, format!("{body}\n")).expect("seed memory file");
    let store = MemoryStore::load_with_path(path.clone());
    (dir, store, path)
}

fn small_budget_config() -> DecayConfig {
    DecayConfig {
        prompt_char_budget: 400,
        relevant_prefetch: true,
        ..DecayConfig::default()
    }
}

#[tokio::test]
async fn prefetch_surfaces_entry_below_fragment_cutoff() {
    let (_dir, store, _path) = seeded_store();
    store.set_decay_config(small_budget_config());
    let memory = store
        .build_prompt_memory(Some("postgres port"))
        .await
        .expect("prompt memory");
    let fragment = memory.fragment.as_ref().expect("fragment");
    assert!(
        !fragment.text.contains("Postgres port is 5433"),
        "target must be below the fragment cutoff: {}",
        fragment.text
    );
    let prefetch = memory.prefetch.as_ref().expect("prefetch block");
    assert!(
        prefetch.text.starts_with("## Relevant memory"),
        "{}",
        prefetch.text
    );
    assert!(
        prefetch.text.contains("Postgres port is 5433"),
        "{}",
        prefetch.text
    );
    assert_eq!(prefetch.shown_ids, vec!["pg-target".to_string()]);
    // Combined prompt text: prefetch directly before the fragment.
    let text = memory.append_text().expect("append text");
    let prefetch_at = text.find("## Relevant memory").expect("prefetch heading");
    let fragment_at = text.find("# Long-term Memory").expect("fragment heading");
    assert!(
        prefetch_at < fragment_at,
        "prefetch must precede fragment: {text}"
    );
}

#[tokio::test]
async fn prefetch_abstains_on_nonmatching_query() {
    let (_dir, store, _path) = seeded_store();
    store.set_decay_config(small_budget_config());
    let memory = store
        .build_prompt_memory(Some("kubernetes ingress tls certificate"))
        .await
        .expect("prompt memory");
    assert!(
        memory.prefetch.is_none(),
        "no hit above threshold, no block"
    );
    assert!(memory.fragment.is_some());
    let text = memory.append_text().expect("append text");
    assert!(!text.contains("## Relevant memory"), "{text}");
}

#[tokio::test]
async fn prefetch_excludes_fragment_shown_ids() {
    let (_dir, store, _path) = seeded_store();
    // Generous budget: the postgres entry is fragment-shown, so the
    // prefetch block must not render it a second time.
    store.set_decay_config(DecayConfig {
        prompt_char_budget: 6000,
        relevant_prefetch: true,
        ..DecayConfig::default()
    });
    let memory = store
        .build_prompt_memory(Some("postgres port"))
        .await
        .expect("prompt memory");
    assert!(
        memory.prefetch.is_none(),
        "fragment-shown id excluded from prefetch"
    );
    let text = memory.append_text().expect("append text");
    assert_eq!(text.matches("Postgres port is 5433").count(), 1, "{text}");
}

#[tokio::test]
async fn endpoint_repeat_repeats_top_shown_entry_once_at_fragment_end() {
    let (_dir, store, _path) = seeded_store();
    store.set_decay_config(DecayConfig {
        prompt_char_budget: 6000,
        endpoint_repeat: true,
        ..DecayConfig::default()
    });
    let memory = store
        .build_prompt_memory(None)
        .await
        .expect("prompt memory");
    let fragment = memory.fragment.expect("fragment");
    let top = "- filler record 0 alpha beta gamma delta epsilon zeta alpha beta gamma delta epsilon zeta alpha beta gamma delta epsilon zeta ";
    assert_eq!(fragment.text.matches(top).count(), 2, "{}", fragment.text);
    assert!(
        fragment.text.trim_end().ends_with(top.trim_end()),
        "repeat must close the fragment: {}",
        fragment.text
    );

    // Default off: the same entry renders exactly once.
    store.set_decay_config(DecayConfig {
        prompt_char_budget: 6000,
        ..DecayConfig::default()
    });
    let memory = store
        .build_prompt_memory(None)
        .await
        .expect("prompt memory");
    let fragment = memory.fragment.expect("fragment");
    assert_eq!(fragment.text.matches(top).count(), 1, "{}", fragment.text);
}

#[tokio::test]
async fn prefetch_and_fragment_respect_temporal_filter_when_enabled() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("memory.jsonl");
    let mut entries: Vec<MemoryEntry> = (0..3)
        .map(|i| {
            entry(
                &format!("filler{i}"),
                &format!(
                    "filler record {i} {}",
                    "alpha beta gamma delta epsilon zeta ".repeat(3)
                ),
                0.9,
            )
        })
        .collect();
    let mut superseded = entry(
        "pg-old",
        "Postgres port used to be 1111 on the old cluster",
        0.3,
    );
    superseded.valid_until = Some("2000-01-01T00:00:00+00:00".to_string());
    entries.push(superseded);
    let body = entries
        .iter()
        .map(|e| serde_json::to_string(e).unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&path, format!("{body}\n")).expect("seed memory file");
    let store = MemoryStore::load_with_path(path);

    store.set_decay_config(DecayConfig {
        prompt_char_budget: 400,
        relevant_prefetch: true,
        temporal_enabled: true,
        ..DecayConfig::default()
    });
    let memory = store
        .build_prompt_memory(Some("postgres port"))
        .await
        .expect("prompt memory");
    assert!(
        memory.prefetch.is_none(),
        "superseded entry must not prefetch while temporal filtering is on"
    );

    // Same store, gate off: the entry surfaces — proving the temporal
    // filter, not the score, abstained above.
    store.set_decay_config(DecayConfig {
        prompt_char_budget: 400,
        relevant_prefetch: true,
        temporal_enabled: false,
        ..DecayConfig::default()
    });
    let memory = store
        .build_prompt_memory(Some("postgres port"))
        .await
        .expect("prompt memory");
    assert!(
        memory.prefetch.is_some(),
        "with temporal filtering off the entry is visible again"
    );
}

#[tokio::test]
async fn build_prompt_memory_writes_nothing_and_reports_shown_ids() {
    let (_dir, store, path) = seeded_store();
    store.set_decay_config(small_budget_config());
    let before = std::fs::read(&path).expect("seeded file");
    let memory = store
        .build_prompt_memory(Some("postgres port"))
        .await
        .expect("prompt memory");
    // Shown ids cover fragment + prefetch, deduplicated, fragment first.
    assert_eq!(memory.shown_ids.len(), 4, "{:?}", memory.shown_ids);
    assert_eq!(
        memory.shown_ids.last().map(String::as_str),
        Some("pg-target")
    );
    let after = std::fs::read(&path).expect("memory file");
    assert_eq!(before, after, "building prompt memory must not write");
    for e in store.list().await {
        assert_eq!(e.recall_count, 0, "no boost without prompt_recall_boost");
    }
}

fn user_message(content: Value) -> Message {
    Message {
        uuid: "u1".to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        content: MessageContent::User {
            message: ApiUserMessage {
                role: "user".to_string(),
                content,
            },
            is_meta: false,
            tool_use_result: None,
        },
    }
}

#[test]
fn latest_user_query_extracts_text_and_skips_tool_result_turns() {
    let genuine = user_message(Value::String("what postgres port".to_string()));
    let tool_result = user_message(Value::Array(vec![serde_json::json!({
        "type": "tool_result",
        "content": "some tool output mentioning kubernetes"
    })]));
    assert_eq!(
        latest_user_query(&[genuine.clone(), tool_result]).as_deref(),
        Some("what postgres port"),
        "tool-result turn must not become the query"
    );

    let blocks = user_message(Value::Array(vec![
        serde_json::json!({"type": "text", "text": "first part"}),
        serde_json::json!({"type": "image", "source": {}}),
        serde_json::json!({"type": "text", "text": "second part"}),
    ]));
    assert_eq!(
        latest_user_query(&[blocks]).as_deref(),
        Some("first part\nsecond part")
    );

    // Latest genuine user message without text: abstain, never stale.
    let image_only = user_message(Value::Array(vec![serde_json::json!({
        "type": "image", "source": {}
    })]));
    assert_eq!(latest_user_query(&[genuine, image_only]), None);
    assert_eq!(latest_user_query(&[]), None);
}
