use super::*;
use crate::data_watch::ConnectionWatches;
use crate::test_support::{HomeEnv, RecordingSink};
use serde_json::json;
use std::fs;
use tempfile::TempDir;

fn setup() -> TempDir {
    let dir = TempDir::new().unwrap();
    fs::create_dir(dir.path().join("events")).unwrap();
    fs::write(
        dir.path().join("events/live.jsonl"),
        "{\"n\":1}\nbad\n{\"n\":2}\n",
    )
    .unwrap();
    fs::write(dir.path().join("events/live.1.jsonl"), "{\"n\":0}\n").unwrap();
    fs::write(dir.path().join("config.json"), "\"secret\"").unwrap();
    dir
}

fn sink_and_watches(root: &Path) -> (RecordingSink, Arc<dyn MessageSink>, ConnectionWatches) {
    let recorder = RecordingSink::new();
    let sink: Arc<dyn MessageSink> = Arc::new(recorder.clone());
    let watches = ConnectionWatches::new(root.to_path_buf(), DATA_ALLOWED_FILES).unwrap();
    (recorder, sink, watches)
}

#[test]
fn tail_is_clamped_to_one_through_one_thousand() {
    assert_eq!(parse_tail(None), None);
    assert_eq!(parse_tail(Some(&json!("2"))), None);
    assert_eq!(parse_tail(Some(&json!(f64::NAN))), None);
    assert_eq!(parse_tail(Some(&json!(0))), Some(1));
    assert_eq!(parse_tail(Some(&json!(-5))), Some(1));
    assert_eq!(parse_tail(Some(&json!(2.9))), Some(2));
    assert_eq!(parse_tail(Some(&json!(500))), Some(500));
    assert_eq!(parse_tail(Some(&json!(5000))), Some(1000));
}

#[tokio::test]
async fn parses_jsonl_with_tail_and_malformed_lines() {
    let dir = setup();
    let file = dir.path().join("events/live.jsonl");
    let all = parse_data_file(&file, None).await.unwrap();
    assert_eq!(all.as_array().unwrap().len(), 3);
    assert_eq!(all[1], json!({"line": "bad"}));
    let last = parse_data_file(&file, Some(2)).await.unwrap();
    assert_eq!(
        last.as_array().unwrap(),
        &[json!({"line": "bad"}), json!({"n": 2})]
    );
    assert_eq!(
        parse_data_file(&dir.path().join("config.json"), None)
            .await
            .unwrap(),
        json!("secret")
    );
}

#[tokio::test]
async fn refuses_oversized_files_and_posix_symlinks() {
    let dir = setup();
    let big = dir.path().join("events/live.jsonl");
    fs::write(&big, vec![b'x'; (MAX_DATA_FILE_BYTES + 1) as usize]).unwrap();
    assert!(matches!(
        parse_data_file(&big, None).await,
        Err(DataError::TooLarge)
    ));

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let outside = TempDir::new().unwrap();
        let target = outside.path().join("secret.jsonl");
        fs::write(&target, "[]").unwrap();
        let link = dir.path().join("events/linked.jsonl");
        symlink(&target, &link).unwrap();
        assert!(matches!(
            parse_data_file(&link, None).await,
            Err(DataError::Symlink)
        ));
    }
}

#[tokio::test]
async fn handle_rejects_missing_root_outside_and_non_allowlisted_paths() {
    let dir = setup();
    let root = dir.path();
    let (recorder, sink, mut watches) = sink_and_watches(root);
    let opts = DataOpts::default();

    let msg = |path: &str| DataMsg {
        id: "1".into(),
        op: "snapshot".into(),
        path: path.into(),
        tail: None,
    };

    handle_data_action(
        None,
        &mut watches,
        sink.clone(),
        msg("events/live.jsonl"),
        &opts,
    )
    .await;
    assert!(recorder.messages()[0].contains("No state root"));

    handle_data_action(
        Some(root),
        &mut watches,
        sink.clone(),
        msg(root.join("config.json").to_str().unwrap()),
        &opts,
    )
    .await;
    assert!(recorder.messages()[1].contains("not on the data allowlist"));

    handle_data_action(
        Some(root),
        &mut watches,
        sink.clone(),
        msg("/etc/passwd"),
        &opts,
    )
    .await;
    assert!(recorder.messages()[2].contains("Path outside the data root"));

    // No correlation id ⇒ no reply at all.
    let mut unnamed = msg("events/live.jsonl");
    unnamed.id.clear();
    handle_data_action(Some(root), &mut watches, sink.clone(), unnamed, &opts).await;
    assert_eq!(recorder.len(), 3);
}

#[tokio::test]
async fn handle_snapshots_binds_and_unwatches() {
    let dir = setup();
    let root = dir.path();
    let (recorder, sink, mut watches) = sink_and_watches(root);
    let opts = DataOpts::default();

    handle_data_action(
        Some(root),
        &mut watches,
        sink.clone(),
        DataMsg {
            id: "a".into(),
            op: "snapshot".into(),
            path: root.join("events/live.jsonl").to_string_lossy().into(),
            tail: Some(json!(1)),
        },
        &opts,
    )
    .await;
    let reply: Value = serde_json::from_str(&recorder.messages()[0]).unwrap();
    assert_eq!(reply["op"], "snapshot");
    assert_eq!(reply["body"].as_array().unwrap().len(), 1);
    assert!(watches.has(&root.join("events/live.jsonl")));

    handle_data_action(
        Some(root),
        &mut watches,
        sink.clone(),
        DataMsg {
            id: "a".into(),
            op: "unwatch".into(),
            path: root.join("events/live.jsonl").to_string_lossy().into(),
            tail: None,
        },
        &opts,
    )
    .await;
    assert!(!watches.has(&root.join("events/live.jsonl")));
    assert_eq!(recorder.len(), 1); // unwatch is silent
}

#[tokio::test]
async fn watch_cap_is_enforced_per_connection() {
    let dir = setup();
    let root = dir.path();
    let (recorder, sink, mut watches) = sink_and_watches(root);
    let opts = DataOpts {
        allowed: DATA_ALLOWED_FILES,
        max_watches: 1,
    };
    let msg = |path: &str| DataMsg {
        id: "1".into(),
        op: "snapshot".into(),
        path: root.join(path).to_string_lossy().into(),
        tail: None,
    };

    handle_data_action(
        Some(root),
        &mut watches,
        sink.clone(),
        msg("events/live.jsonl"),
        &opts,
    )
    .await;
    handle_data_action(
        Some(root),
        &mut watches,
        sink.clone(),
        msg("events/live.1.jsonl"),
        &opts,
    )
    .await;
    assert_eq!(watches.len(), 1);
    assert!(recorder.messages()[1].contains("Watch cap reached"));
}

#[test]
fn no_state_root_env_is_a_hermetic_sentinel() {
    let _env = HomeEnv::new(None, None);
    assert_eq!(resolve_data_root(), None);
}
