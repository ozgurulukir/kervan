//! #1197 regressions: discovery metadata reads are bounded and non-blocking.
//!
//! The fixtures live in a temp dir; a FIFO is used for the blocking-read
//! regression so the test never touches a real user discovery root.

use super::{read_bounded_text, MAX_DISCOVERY_METADATA_BYTES};
use std::io::ErrorKind;
use tempfile::tempdir;

#[tokio::test]
async fn bounded_read_accepts_regular_file_and_rejects_oversized() {
    let dir = tempdir().unwrap();
    let ok = dir.path().join("SKILL.md");
    tokio::fs::write(&ok, "---\nname: ok\n---\n").await.unwrap();
    assert_eq!(
        read_bounded_text(&ok).await.unwrap(),
        "---\nname: ok\n---\n"
    );

    let huge = dir.path().join("huge.md");
    tokio::fs::write(&huge, vec![b'x'; MAX_DISCOVERY_METADATA_BYTES as usize + 1])
        .await
        .unwrap();
    let err = read_bounded_text(&huge).await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidData);
}

#[cfg(unix)]
#[tokio::test]
async fn bounded_read_refuses_fifo_without_blocking() {
    use std::ffi::CString;
    use std::os::unix::fs::symlink;
    use std::time::Duration;

    let dir = tempdir().unwrap();
    let fifo = dir.path().join("fifo.md");
    let c_path = CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);

    // No writer is attached: a plain `read_to_string` here would hang forever.
    let err = tokio::time::timeout(Duration::from_secs(5), read_bounded_text(&fifo))
        .await
        .expect("read_bounded_text must not block on a FIFO")
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidData);

    // A symlink to a FIFO must be refused by the same metadata check.
    let linked = dir.path().join("linked.md");
    symlink(&fifo, &linked).unwrap();
    let err = tokio::time::timeout(Duration::from_secs(5), read_bounded_text(&linked))
        .await
        .expect("symlinked FIFO must not block")
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidData);

    // A symlink to a regular file remains supported.
    let regular = dir.path().join("regular.md");
    tokio::fs::write(&regular, "regular").await.unwrap();
    let linked_regular = dir.path().join("linked-regular.md");
    symlink(&regular, &linked_regular).unwrap();
    assert_eq!(read_bounded_text(&linked_regular).await.unwrap(), "regular");
}
