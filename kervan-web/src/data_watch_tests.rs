use super::*;
use crate::data_channel::DATA_ALLOWED_FILES;
use crate::sink::MessageSink;
use crate::test_support::RecordingSink;
use std::fs;
use std::time::Duration;
use tempfile::TempDir;

fn setup() -> (TempDir, PathBuf) {
    let dir = TempDir::new().unwrap();
    fs::create_dir(dir.path().join("events")).unwrap();
    let file = dir.path().join("events/live.jsonl");
    fs::write(&file, "{\"n\":1}\n").unwrap();
    (dir, file)
}

async fn wait_for_update(recorder: &RecordingSink) -> serde_json::Value {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(message) = recorder
                .messages()
                .iter()
                .find(|message| message.contains("\"op\":\"update\""))
            {
                return serde_json::from_str::<serde_json::Value>(message).unwrap();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("no debounced update was pushed")
}

#[tokio::test]
async fn mutation_pushes_debounced_update_and_unwatch_stops_it() {
    let (dir, file) = setup();
    let recorder = RecordingSink::new();
    let sink: Arc<dyn MessageSink> = Arc::new(recorder.clone());
    let mut watches = ConnectionWatches::new(dir.path().to_path_buf(), DATA_ALLOWED_FILES).unwrap();
    assert!(watches.bind(file.clone(), "id-1".into(), None, sink));
    assert!(watches.has(&file));
    assert_eq!(watches.len(), 1);
    tokio::time::sleep(Duration::from_millis(60)).await; // let the watcher settle

    fs::write(&file, "{\"n\":2}\n").unwrap();
    let update = wait_for_update(&recorder).await;
    assert_eq!(update["type"], "data");
    assert_eq!(update["id"], "id-1");
    assert_eq!(update["body"][0]["n"], 2);

    watches.unbind(&file);
    assert!(watches.is_empty());
    let count = recorder.len();
    fs::write(&file, "{\"n\":3}\n").unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(recorder.len(), count, "no updates after unwatch");
}

#[tokio::test]
async fn close_all_stops_every_watcher() {
    let (dir, file) = setup();
    let other = dir.path().join("events/live.1.jsonl");
    fs::write(&other, "{\"n\":0}\n").unwrap();

    let recorder = RecordingSink::new();
    let sink: Arc<dyn MessageSink> = Arc::new(recorder.clone());
    let mut watches = ConnectionWatches::new(dir.path().to_path_buf(), DATA_ALLOWED_FILES).unwrap();
    assert!(watches.bind(file.clone(), "a".into(), None, Arc::clone(&sink)));
    assert!(watches.bind(other.clone(), "b".into(), None, sink));
    assert_eq!(watches.len(), 2);
    tokio::time::sleep(Duration::from_millis(60)).await;

    watches.close_all();
    assert!(watches.is_empty());
    let count = recorder.len();
    fs::write(&file, "{\"n\":9}\n").unwrap();
    fs::write(&other, "{\"n\":9}\n").unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(recorder.len(), count, "no updates after close_all");
}

#[tokio::test]
async fn first_tail_wins_on_rebind() {
    let (dir, file) = setup();
    let recorder = RecordingSink::new();
    let sink: Arc<dyn MessageSink> = Arc::new(recorder.clone());
    let mut watches = ConnectionWatches::new(dir.path().to_path_buf(), DATA_ALLOWED_FILES).unwrap();
    assert!(watches.bind(file.clone(), "a".into(), Some(1), sink));
    // A second bind of the same path is a no-op, so the first tail stays.
    assert!(watches.bind(
        file.clone(),
        "b".into(),
        Some(1000),
        Arc::new(recorder.clone())
    ));
    assert_eq!(watches.len(), 1);
}
