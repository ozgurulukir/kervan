use super::*;

#[test]
fn attachment_kind_parses_only_image_and_document() {
    assert_eq!(AttachmentKind::parse("image"), Ok(AttachmentKind::Image));
    assert_eq!(
        AttachmentKind::parse("document"),
        Ok(AttachmentKind::Document)
    );
    let error = AttachmentKind::parse("archive").expect_err("unknown kind must fail");
    assert!(error.contains("unsupported"), "error was: {error}");
}

#[test]
fn dialog_filters_match_the_web_accept_lists() {
    assert_eq!(
        AttachmentKind::Image.dialog_filter(),
        ("Images", &["png", "jpg", "jpeg", "gif", "webp"][..])
    );
    let (name, extensions) = AttachmentKind::Document.dialog_filter();
    assert_eq!(name, "Documents");
    assert!(extensions.contains(&"pdf"));
    assert!(extensions.contains(&"docx"));
    assert!(extensions.contains(&"md"));
    assert!(extensions.contains(&"txt"));
    assert!(extensions.contains(&"json"));
    assert!(!extensions.contains(&"zip"));
}

#[test]
fn media_type_derives_from_extension_case_insensitively() {
    assert_eq!(media_type_for(Path::new("a.PNG")), "image/png");
    assert_eq!(media_type_for(Path::new("a.JPEG")), "image/jpeg");
    assert_eq!(media_type_for(Path::new("a.gif")), "image/gif");
    assert_eq!(media_type_for(Path::new("a.webp")), "image/webp");
    assert_eq!(media_type_for(Path::new("a.pdf")), "application/pdf");
    assert_eq!(
        media_type_for(Path::new("a.docx")),
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
    );
    assert_eq!(media_type_for(Path::new("a.MD")), "text/markdown");
    assert_eq!(media_type_for(Path::new("notes.txt")), "text/plain");
    assert_eq!(media_type_for(Path::new("main.rs")), "text/plain");
    assert_eq!(media_type_for(Path::new("data.json")), "application/json");
    assert_eq!(media_type_for(Path::new("table.csv")), "text/csv");
    assert_eq!(media_type_for(Path::new("a.zip")), "");
    assert_eq!(media_type_for(Path::new("noext")), "");
}

/// Hermetic round-trip: a tempdir file comes back as a base64 payload with
/// the derived media type; never touches a real state root or user files.
#[tokio::test]
async fn read_attachment_file_returns_base64_payload() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("note.pdf");
    tokio::fs::write(&path, b"%PDF-fake").await.expect("write");

    let picked = read_attachment_file(&path).await.expect("read picked file");
    assert_eq!(picked.name, "note.pdf");
    assert_eq!(picked.media_type, "application/pdf");
    assert_eq!(picked.size, 9);
    assert_eq!(picked.base64, STANDARD.encode(b"%PDF-fake"));

    let all = read_picked_attachments(&[path]).await.expect("read batch");
    assert_eq!(all, vec![picked]);
}

#[tokio::test]
async fn read_attachment_file_maps_text_extensions() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("notes.md");
    tokio::fs::write(&path, b"# Notes").await.expect("write");

    let picked = read_attachment_file(&path).await.expect("read picked file");
    assert_eq!(picked.name, "notes.md");
    assert_eq!(picked.media_type, "text/markdown");
    assert_eq!(picked.size, 7);
    assert_eq!(picked.base64, STANDARD.encode(b"# Notes"));
}

#[tokio::test]
async fn read_attachment_file_refuses_missing_and_directory_paths() {
    let dir = tempfile::tempdir().expect("tempdir");
    let missing = dir.path().join("gone.png");
    let error = read_attachment_file(&missing)
        .await
        .expect_err("missing file must fail");
    assert!(error.contains("Cannot attach"), "error was: {error}");

    let error = read_attachment_file(dir.path())
        .await
        .expect_err("directory must fail");
    assert!(error.contains("not a regular file"), "error was: {error}");
}

#[tokio::test]
async fn read_attachment_file_refuses_files_over_the_hard_cap() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("huge.png");
    // Sparse-ish oversized file: metadata length alone must refuse it before
    // any read, so the test stays fast.
    let file = std::fs::File::create(&path).expect("create");
    file.set_len(MAX_PICKED_BYTES + 1).expect("extend");
    drop(file);

    let error = read_attachment_file(&path)
        .await
        .expect_err("oversized file must fail");
    assert!(error.contains("25 MB"), "error was: {error}");
}

#[tokio::test]
async fn read_capped_never_reads_more_than_cap_plus_one_byte() {
    let source = b"0123456789";
    let bytes = read_capped(&source[..], 8).await.expect("bounded read");
    assert_eq!(bytes, b"012345678", "stops at cap + 1 to detect overflow");
    assert_eq!(
        read_capped(&b"abc"[..], 8).await.expect("short read"),
        b"abc"
    );
}
