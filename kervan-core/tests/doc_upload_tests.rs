use base64::Engine;
use kervan_core::doc_upload::{
    build_attachment_from_file, validate_file_size, validate_format, DocError,
};
use std::io::Write;
use std::path::Path;
use tempfile::NamedTempFile;

const MAX_FILE_SIZE: u64 = 10 * 1024 * 1024;

#[test]
fn test_validate_file_size_within_limit() {
    assert!(validate_file_size(0).is_ok());
    assert!(validate_file_size(1).is_ok());
    assert!(validate_file_size(MAX_FILE_SIZE - 1).is_ok());
    assert!(validate_file_size(MAX_FILE_SIZE).is_ok());
}

#[test]
fn test_validate_file_size_exceeds_limit() {
    let res = validate_file_size(MAX_FILE_SIZE + 1);
    assert!(matches!(res, Err(DocError::FileTooLarge)));

    let res_max = validate_file_size(u64::MAX);
    assert!(matches!(res_max, Err(DocError::FileTooLarge)));
}

#[test]
fn test_validate_format_pdf() {
    let path = Path::new("test.pdf");
    assert!(validate_format(path).is_ok());
}

#[test]
fn test_validate_format_docx() {
    let path = Path::new("test.docx");
    assert!(validate_format(path).is_ok());
}

#[test]
fn test_validate_format_case_insensitivity() {
    assert!(validate_format(Path::new("test.PDF")).is_ok());
    assert!(validate_format(Path::new("test.DOCX")).is_ok());
    assert!(validate_format(Path::new("test.Pdf")).is_ok());
    assert!(validate_format(Path::new("test.DocX")).is_ok());
}

#[test]
fn test_validate_format_multiple_dots() {
    assert!(validate_format(Path::new("my.doc.file.pdf")).is_ok());
    assert!(validate_format(Path::new("archive.v1.2.docx")).is_ok());

    let res = validate_format(Path::new("document.pdf.txt"));
    assert!(matches!(res, Err(DocError::UnsupportedFormat(ref ext)) if ext == "txt"));
}

#[test]
fn test_validate_format_unsupported() {
    let path = Path::new("test.txt");
    assert!(
        matches!(validate_format(path), Err(DocError::UnsupportedFormat(ref ext)) if ext == "txt")
    );

    let path = Path::new("test.JPG");
    assert!(
        matches!(validate_format(path), Err(DocError::UnsupportedFormat(ref ext)) if ext == "jpg")
    );
}

#[test]
fn test_validate_format_no_extension() {
    let path = Path::new("noext");
    assert!(
        matches!(validate_format(path), Err(DocError::UnsupportedFormat(ref ext)) if ext.is_empty())
    );

    let path = Path::new("folder/noext");
    assert!(
        matches!(validate_format(path), Err(DocError::UnsupportedFormat(ref ext)) if ext.is_empty())
    );
}

#[test]
fn test_validate_format_full_path() {
    assert!(validate_format(Path::new("/tmp/uploads/document.pdf")).is_ok());
    assert!(validate_format(Path::new("../relative/path/document.DOCX")).is_ok());
}

#[test]
fn test_build_pdf_attachment() {
    let mut tmp = NamedTempFile::with_suffix(".pdf").unwrap();
    let content = b"fake pdf content";
    tmp.write_all(content).unwrap();

    let result = build_attachment_from_file(tmp.path()).unwrap();
    assert_eq!(result["type"], "document");
    assert_eq!(result["source"]["type"], "base64");
    assert_eq!(result["source"]["media_type"], "application/pdf");

    // Verify base64 roundtrip
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(result["source"]["data"].as_str().unwrap())
        .unwrap();
    assert_eq!(decoded, content);
}

#[test]
fn test_file_not_found() {
    let path = Path::new("/nonexistent/file.pdf");
    let result = build_attachment_from_file(path);
    assert!(matches!(result, Err(DocError::FileNotFound(_))));
}

#[test]
fn test_file_too_large() {
    let mut tmp = NamedTempFile::with_suffix(".pdf").unwrap();
    // Write just over 10MB
    let data = vec![0u8; (MAX_FILE_SIZE + 1) as usize];
    tmp.write_all(&data).unwrap();

    let result = build_attachment_from_file(tmp.path());
    assert!(matches!(result, Err(DocError::FileTooLarge)));
}

#[test]
fn test_unsupported_format_via_build() {
    let tmp = NamedTempFile::with_suffix(".txt").unwrap();
    let result = build_attachment_from_file(tmp.path());
    assert!(matches!(result, Err(DocError::UnsupportedFormat(_))));
}

#[test]
fn test_build_docx_attachment_malformed_fails_closed() {
    let tmp = NamedTempFile::with_suffix(".docx").unwrap();
    std::fs::write(tmp.path(), b"not a zip container").unwrap();

    let result = build_attachment_from_file(tmp.path());
    assert!(matches!(result, Err(DocError::ParseError(_))));
}
