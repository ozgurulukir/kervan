//! #1193 regression: the document read is off the runtime and outside the
//! writer lock; the send result is reported rather than discarded.

use super::read_attachment;
use tempfile::tempdir;

#[tokio::test]
async fn attachment_is_built_off_the_writer_lock() {
    let dir = tempdir().unwrap();
    let pdf = dir.path().join("note.pdf");
    std::fs::write(&pdf, b"%PDF-1.4 fake but structurally tiny").unwrap();
    let attachment = read_attachment(pdf.to_string_lossy().to_string())
        .await
        .expect("small pdf attachment");
    assert!(!attachment.to_string().is_empty());

    let missing = read_attachment(dir.path().join("gone.pdf").to_string_lossy().to_string())
        .await
        .expect_err("missing file");
    assert!(missing.contains("Document upload failed"));
}

#[test]
fn file_read_happens_before_the_writer_lock() {
    let src = include_str!("tools.rs");
    let start = src
        .find("pub(super) async fn scm_doc_upload")
        .expect("doc upload handler");
    let body = &src[start..];
    let compute = body
        .find("read_attachment(file_path.clone()).await")
        .unwrap();
    let first_lock = body.find("writer.lock().await").unwrap();
    assert!(
        compute < first_lock,
        "attachment read moved back under the writer guard"
    );
    assert!(
        !body[..compute].contains("writer.lock()"),
        "writer locked before the blocking read"
    );
}
