use super::*;

#[test]
fn query_terms_dedup_and_filter_short_words() {
    assert_eq!(
        query_terms("The DB config of the db"),
        vec![
            "config".to_string(),
            "db".to_string(),
            "of".to_string(),
            "the".to_string()
        ]
    );
    // Nothing survives term filtering → the whole query is kept verbatim
    // so short/literal queries still work.
    assert_eq!(query_terms("a & b"), vec!["a & b".to_string()]);
}

#[test]
fn query_terms_falls_back_to_whole_query() {
    assert_eq!(query_terms("x"), vec!["x".to_string()]);
    assert_eq!(query_terms("  "), Vec::<String>::new());
}

#[test]
fn entry_score_requires_a_match() {
    let terms = query_terms("postgres port");
    assert!(entry_score("redis runs on 6379", &terms, 1.0).is_none());
    let s = entry_score("postgres runs on port 5433", &terms, 0.5).unwrap();
    // Full coverage (1.0) plus importance share (0.125).
    assert!((s - 1.125).abs() < 1e-9);
}

struct NoopProgress;
#[async_trait::async_trait]
impl ProgressSender for NoopProgress {
    async fn send_progress(&self, _id: &str, _data: serde_json::Value) {}
}

fn make_ctx(dir: &std::path::Path) -> ToolContext {
    let (_tx, rx) = tokio::sync::watch::channel(false);
    ToolContext {
        cwd: dir.to_path_buf(),
        model: "test".into(),
        abort_signal: std::sync::Arc::new(rx),
        file_cache: None,
        tool_result_store: None,
        context_window: 100000,
        auto_compact_threshold_ratio: 0.8,
        locality: Default::default(),
        caller_node_urn: None,
    }
}

fn make_tool(dir: &std::path::Path) -> (Arc<MemoryStore>, MemorySearchTool) {
    let store = Arc::new(MemoryStore::load_with_path(dir.join("memory.jsonl")));
    let tool = MemorySearchTool::new(Arc::clone(&store));
    (store, tool)
}

#[tokio::test]
async fn search_returns_ranked_matches_without_mutating_store() {
    let dir = tempfile::tempdir().unwrap();
    let (store, tool) = make_tool(dir.path());
    let ctx = make_ctx(dir.path());
    let progress = NoopProgress;

    store
        .add_with_importance(
            "Production postgres runs on port 5433".to_string(),
            crate::engine::memory::store::MemoryCategory::Fact,
            "auto".to_string(),
            0.9,
        )
        .await
        .unwrap();
    store
        .add(
            "User prefers concise answers".to_string(),
            crate::engine::memory::store::MemoryCategory::Preference,
            "auto".to_string(),
        )
        .await
        .unwrap();
    // An archived (decayed-out) entry must never come back via search.
    store
        .seed_for_tests(crate::engine::memory::MemoryEntry {
            id: "archived1".to_string(),
            content: "postgres legacy staging port 5433".to_string(),
            category: crate::engine::memory::store::MemoryCategory::Fact,
            created_at: chrono::Utc::now().to_rfc3339(),
            source: "auto".to_string(),
            importance: 0.05,
            recall_count: 0,
            last_recalled_at: None,
            archived: true,
            ..Default::default()
        })
        .await;

    let res = tool
        .call(json!({ "query": "postgres port" }), &ctx, &progress)
        .await
        .unwrap();
    assert!(!res.is_error);
    assert_eq!(res.data["count"], 1);
    assert_eq!(
        res.data["results"][0]["content"],
        "Production postgres runs on port 5433"
    );

    // #1194: a read never boosts importance or recall count; explicit
    // MemoryTool operations remain the only writer of that state.
    let list = store.list().await;
    let hit = list
        .iter()
        .find(|e| e.content.contains("postgres"))
        .unwrap();
    assert!((hit.importance - 0.9).abs() < f64::EPSILON);
    assert_eq!(hit.recall_count, 0);
}

#[test]
fn memory_search_is_read_only_and_concurrency_safe() {
    let dir = tempfile::tempdir().unwrap();
    let (_store, tool) = make_tool(dir.path());
    assert!(tool.is_read_only(&json!({ "query": "x" })));
    assert!(tool.is_concurrency_safe(&json!({ "query": "x" })));
}

#[tokio::test]
async fn search_zero_results_carries_retry_guidance() {
    let dir = tempfile::tempdir().unwrap();
    let (_store, tool) = make_tool(dir.path());
    let ctx = make_ctx(dir.path());
    let progress = NoopProgress;

    let res = tool
        .call(json!({ "query": "kubernetes ingress" }), &ctx, &progress)
        .await
        .unwrap();
    assert!(!res.is_error);
    assert_eq!(res.data["count"], 0);
    assert_eq!(res.data["linked"], json!([]));
    assert!(res.data["note"]
        .as_str()
        .unwrap()
        .contains("No memories matched"));
}

#[tokio::test]
async fn empty_query_returns_empty_linked() {
    let dir = tempfile::tempdir().unwrap();
    let (_store, tool) = make_tool(dir.path());
    let ctx = make_ctx(dir.path());
    let progress = NoopProgress;

    let res = tool
        .call(json!({ "query": "   " }), &ctx, &progress)
        .await
        .unwrap();
    assert!(!res.is_error);
    assert_eq!(res.data["count"], 0);
    assert_eq!(res.data["linked"], json!([]));
    assert_eq!(res.data["results"], json!([]));
}

#[tokio::test]
async fn test_search_with_category_filter_and_source() {
    let dir = tempfile::tempdir().unwrap();
    let (store, tool) = make_tool(dir.path());
    let ctx = make_ctx(dir.path());
    let progress = NoopProgress;

    // Seed 1 fact and 1 decision
    store
        .add(
            "Redis runs on port 6379".to_string(),
            crate::engine::memory::store::MemoryCategory::Fact,
            "auto".to_string(),
        )
        .await
        .unwrap();

    store
        .upsert_deliverable_decision(
            "deliverable:urn:kervan:artifact:proj:rfc-001.md",
            "[RFC-001] Redis is chosen as event cache.".to_string(),
            0.85,
        )
        .await
        .unwrap();

    // 1. Unfiltered query matches both
    let res_all = tool
        .call(json!({ "query": "redis" }), &ctx, &progress)
        .await
        .unwrap();
    assert_eq!(res_all.data["count"], 2);

    // 2. Filter category = "decision"
    let res_decisions = tool
        .call(
            json!({ "query": "redis", "category": "decision" }),
            &ctx,
            &progress,
        )
        .await
        .unwrap();
    assert_eq!(res_decisions.data["count"], 1);
    assert_eq!(res_decisions.data["results"][0]["category"], "decision");
    assert_eq!(
        res_decisions.data["results"][0]["source"],
        "deliverable:urn:kervan:artifact:proj:rfc-001.md"
    );

    // 3. Filter category = "fact"
    let res_facts = tool
        .call(
            json!({ "query": "redis", "category": "fact" }),
            &ctx,
            &progress,
        )
        .await
        .unwrap();
    assert_eq!(res_facts.data["count"], 1);
    assert_eq!(res_facts.data["results"][0]["category"], "fact");
}

#[tokio::test]
async fn search_reports_linked_siblings_additively() {
    let dir = tempfile::tempdir().unwrap();
    let (store, tool) = make_tool(dir.path());
    let ctx = make_ctx(dir.path());
    let progress = NoopProgress;
    let base = "deliverable:urn:kervan:artifact:proj:rfc-002.md";
    for (id, idx, content) in [
        ("d1", 1, "Decision one uses postgres"),
        ("d2", 2, "Decision two uses cobalt queue"),
        ("d3", 3, "Decision three uses redis"),
    ] {
        let mut e = crate::engine::memory::MemoryEntry::new(
            content.to_string(),
            crate::engine::memory::store::MemoryCategory::Decision,
            format!("{base}:#{idx}"),
            0.5,
        );
        e.id = id.to_string();
        store.seed_for_tests(e).await;
    }

    let res = tool
        .call(json!({ "query": "cobalt" }), &ctx, &progress)
        .await
        .unwrap();
    assert_eq!(res.data["count"], 3);
    assert_eq!(res.data["results"][0]["id"], "d2");
    assert_eq!(res.data["linked"], json!(["d1", "d3"]));
    assert_eq!(res.data["query"], "cobalt");
}
