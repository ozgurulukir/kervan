use super::tests::entry;
use super::*;

#[tokio::test]
async fn concurrent_rewrites_never_publish_a_partial_body() {
    // Two writers rewrite the same file concurrently (#561). Each body is
    // internally complete; the published file must equal one whole body,
    // never an interleaved or truncated mix.
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("memory.jsonl");

    for round in 0..8 {
        let writer_a: Vec<MemoryEntry> = (0..40)
            .map(|i| {
                entry(
                    &format!("a{i}"),
                    &format!("writer-a-{i}"),
                    MemoryCategory::Fact,
                    0.5,
                )
            })
            .collect();
        let writer_b: Vec<MemoryEntry> = (0..40)
            .map(|i| {
                entry(
                    &format!("b{i}"),
                    &format!("writer-b-{i}"),
                    MemoryCategory::Fact,
                    0.5,
                )
            })
            .collect();

        let (ra, rb) = tokio::join!(
            MemoryStore::write_all_async(&path, &writer_a),
            MemoryStore::write_all_async(&path, &writer_b),
        );
        ra.expect("writer A must succeed");
        rb.expect("writer B must succeed");

        let content = std::fs::read_to_string(&path).expect("read published file");
        let published: Vec<MemoryEntry> = content
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                serde_json::from_str::<MemoryEntry>(line)
                    .expect("every published line must be complete JSON")
            })
            .collect();
        assert_eq!(
            published.len(),
            40,
            "round {round}: published a partial body"
        );
        let all_a = published.iter().all(|e| e.content.starts_with("writer-a-"));
        let all_b = published.iter().all(|e| e.content.starts_with("writer-b-"));
        assert!(
            all_a || all_b,
            "round {round}: published an interleaved mix of two writers"
        );
    }
}

// Re-exec handshake for the two-process regression below. The child is the
// same test binary, selected by a unique name filter; these vars tell it
// which distinct entry set to publish and to which file (#561).
#[cfg(unix)]
const CHILD_ENV: &str = "KERVAN_MEMORY_CHILD";
#[cfg(unix)]
const CHILD_TAG_ENV: &str = "KERVAN_MEMORY_CHILD_TAG";
#[cfg(unix)]
const CHILD_PATH_ENV: &str = "KERVAN_MEMORY_CHILD_PATH";
#[cfg(unix)]
const CHILD_MODE_ENV: &str = "KERVAN_MEMORY_CHILD_MODE";
#[cfg(unix)]
const CHILD_FILTER: &str = "child_writer_process";

/// Child half of the two-process regressions below. Inert during a normal
/// `cargo test` run; only the parent's re-exec sets the sentinel. It never
/// spawns anything, so it cannot recurse.
#[cfg(unix)]
#[tokio::test]
async fn child_writer_process() {
    if std::env::var(CHILD_ENV).ok().as_deref() != Some("1") {
        return;
    }
    let tag = std::env::var(CHILD_TAG_ENV).expect("child tag");
    let path = std::path::PathBuf::from(std::env::var(CHILD_PATH_ENV).expect("child path"));
    let mode = std::env::var(CHILD_MODE_ENV).unwrap_or_default();
    if mode == "add" {
        // Exercise the real append path two store instances take in
        // production (daemon + CLI/team), not the whole-file rewriter.
        let store = MemoryStore::load_with_path(path);
        for i in 0..40 {
            store
                .add(
                    format!("writer-{tag}-{i}"),
                    MemoryCategory::Fact,
                    "test".to_string(),
                )
                .await
                .expect("child add must succeed");
        }
        return;
    }
    let entries: Vec<MemoryEntry> = (0..40)
        .map(|i| {
            entry(
                &format!("{tag}{i}"),
                &format!("writer-{tag}-{i}"),
                MemoryCategory::Fact,
                0.5,
            )
        })
        .collect();
    MemoryStore::write_all_async(&path, &entries)
        .await
        .expect("child write must succeed");
}

/// Regression for #561: two *distinct processes* append through `add` (the
/// production path for a daemon and a CLI/team run sharing one file). No
/// entry may be lost, so the published file must contain both writers'
/// entries — the union, 80 in total.
#[cfg(unix)]
#[tokio::test]
async fn concurrent_adds_from_separate_processes_lose_no_entry() {
    if std::env::var(CHILD_ENV).is_ok() {
        return;
    }

    let exe = std::env::current_exe().expect("test binary path");
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("memory.jsonl");

    let spawn_child = |tag: &str| {
        std::process::Command::new(&exe)
            .arg(CHILD_FILTER)
            .env(CHILD_ENV, "1")
            .env(CHILD_MODE_ENV, "add")
            .env(CHILD_TAG_ENV, tag)
            .env(CHILD_PATH_ENV, &path)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("spawn child writer")
    };

    let a = spawn_child("a");
    let b = spawn_child("b");
    let out_a = a.wait_with_output().expect("wait for child A");
    let out_b = b.wait_with_output().expect("wait for child B");
    assert!(
        out_a.status.success(),
        "child A failed: {}",
        String::from_utf8_lossy(&out_a.stderr)
    );
    assert!(
        out_b.status.success(),
        "child B failed: {}",
        String::from_utf8_lossy(&out_b.stderr)
    );

    let content = std::fs::read_to_string(&path).expect("read published file");
    let published: Vec<MemoryEntry> = content
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str::<MemoryEntry>(line)
                .expect("every published line must be complete JSON")
        })
        .collect();
    assert_eq!(published.len(), 80, "concurrent add lost an entry");
    let contents: std::collections::HashSet<&str> =
        published.iter().map(|e| e.content.as_str()).collect();
    for tag in ["a", "b"] {
        for i in 0..40 {
            let expected = format!("writer-{tag}-{i}");
            assert!(contents.contains(expected.as_str()), "lost {expected}");
        }
    }
}

/// A whole-file rewrite from two *distinct processes* must publish one
/// complete body (last rename wins) — never a truncated line or an
/// interleaved mix. `tokio::join!` in one process shares a PID, so it
/// cannot catch a temp path that collides across PIDs.
#[cfg(unix)]
#[tokio::test]
async fn concurrent_whole_file_rewrites_never_publish_a_torn_body() {
    // Never run the parent flow inside a re-exec'd child, even if a filter
    // mistake would otherwise select it.
    if std::env::var(CHILD_ENV).is_ok() {
        return;
    }

    let exe = std::env::current_exe().expect("test binary path");
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("memory.jsonl");

    let spawn_child = |tag: &str| {
        std::process::Command::new(&exe)
            .arg(CHILD_FILTER)
            .env(CHILD_ENV, "1")
            .env(CHILD_TAG_ENV, tag)
            .env(CHILD_PATH_ENV, &path)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("spawn child writer")
    };

    // Spawn both before waiting so the writes genuinely overlap.
    let a = spawn_child("a");
    let b = spawn_child("b");
    let out_a = a.wait_with_output().expect("wait for child A");
    let out_b = b.wait_with_output().expect("wait for child B");
    assert!(
        out_a.status.success(),
        "child A failed: {}",
        String::from_utf8_lossy(&out_a.stderr)
    );
    assert!(
        out_b.status.success(),
        "child B failed: {}",
        String::from_utf8_lossy(&out_b.stderr)
    );

    let content = std::fs::read_to_string(&path).expect("read published file");
    let published: Vec<MemoryEntry> = content
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str::<MemoryEntry>(line)
                .expect("every published line must be complete JSON")
        })
        .collect();
    assert_eq!(published.len(), 40, "published a partial body");
    let all_a = published.iter().all(|e| e.content.starts_with("writer-a-"));
    let all_b = published.iter().all(|e| e.content.starts_with("writer-b-"));
    assert!(
        all_a || all_b,
        "published an interleaved mix of two processes"
    );
}
