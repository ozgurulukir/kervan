//! Realpath static containment and serving tests (#1230 / #1200), ported from
//! `staticServe.test.ts` and `staticRealpath1200.test.ts`.

use super::*;
use crate::rejection_log::RejectionLog;
use std::sync::Mutex;

fn public_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("index.html"), b"<html>secure</html>").expect("index");
    std::fs::write(dir.path().join("app.js"), b"let x=1;").expect("js");
    dir
}

fn captured_log() -> (Arc<Mutex<Vec<String>>>, Arc<RejectionLog>) {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let sink = lines.clone();
    let warn = Arc::new(move |message: &str| {
        sink.lock()
            .unwrap_or_else(|error| error.into_inner())
            .push(message.to_owned());
    });
    let log = RejectionLog::with_clock(warn, Arc::new(|| 0), 60_000, 64);
    (lines, Arc::new(log))
}

#[test]
fn containment_rejects_siblings_and_parents() {
    let root = Path::new("/srv/public");
    assert!(is_contained(root, root));
    assert!(is_contained(root, &root.join("a/b.txt")));
    assert!(!is_contained(root, Path::new("/srv/public-evil/x")));
    assert!(!is_contained(root, Path::new("/etc/passwd")));
    assert_eq!(
        join_url(root, "/../secret.txt"),
        Path::new("/srv/secret.txt")
    );
    assert_eq!(join_url(root, "/a/./b.txt"), root.join("a/b.txt"));
}

#[test]
fn validate_public_dir_refuses_symlinked_index() {
    let dir = public_dir();
    assert!(validate_public_dir(dir.path()).is_some());
    assert!(validate_public_dir(&dir.path().join("app.js")).is_none());

    let outside = tempfile::tempdir().expect("tempdir");
    std::fs::write(outside.path().join("index.html"), b"evil").expect("outside index");
    let linked = tempfile::tempdir().expect("tempdir");
    std::fs::write(linked.path().join("index.html"), b"placeholder").expect("index");
    std::fs::remove_file(linked.path().join("index.html")).expect("remove index");
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        outside.path().join("index.html"),
        linked.path().join("index.html"),
    )
    .expect("symlink index");
    #[cfg(unix)]
    assert!(validate_public_dir(linked.path()).is_none());
}

#[test]
fn entry_document_variants_are_recognized() {
    let dir = public_dir();
    let root = dir.path();
    assert!(resolves_to_entry_document(root, "/"));
    assert!(resolves_to_entry_document(root, "/index.html"));
    assert!(resolves_to_entry_document(root, "/./index.html"));
    assert!(!resolves_to_entry_document(root, "/app.js"));
}

#[tokio::test]
async fn serve_contains_traversal_and_symlink_escapes() {
    let dir = public_dir();
    let outside = tempfile::tempdir().expect("tempdir");
    std::fs::write(outside.path().join("secret.txt"), b"top secret").expect("secret");
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        outside.path().join("secret.txt"),
        dir.path().join("leak.txt"),
    )
    .expect("symlink out of public");

    let (_, log) = captured_log();
    let serve = StaticServe::with_rejection_log(dir.path().to_path_buf(), log);

    let index = serve.serve("/", None, None, &[]).await;
    assert_eq!(index.status, 200);
    assert!(index.headers.iter().any(|(name, value)| {
        name == "Content-Security-Policy" && value.contains("script-src 'self'")
    }));

    assert_eq!(
        serve.serve("/../secret.txt", None, None, &[]).await.status,
        403
    );
    #[cfg(unix)]
    assert_eq!(serve.serve("/leak.txt", None, None, &[]).await.status, 403);
}

#[tokio::test]
async fn serve_logs_throttled_404_and_supports_etag() {
    let dir = public_dir();
    let (lines, log) = captured_log();
    let serve = StaticServe::with_rejection_log(dir.path().to_path_buf(), log);

    for _ in 0..3 {
        assert_eq!(
            serve.serve("/missing.js", None, None, &[]).await.status,
            404
        );
    }
    {
        let lines = lines.lock().expect("lock");
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains("404 for /missing.js"));
    }

    let first = serve.serve("/app.js", None, None, &[]).await;
    let etag = first
        .headers
        .iter()
        .find(|(name, _)| name == "ETag")
        .map(|(_, value)| value.clone())
        .expect("etag");
    assert_eq!(
        serve.serve("/app.js", None, Some(&etag), &[]).await.status,
        304
    );
}
