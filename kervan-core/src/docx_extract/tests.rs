//! Unit tests for the DOCX text extractor.
//!
//! Fixtures are `pub(crate)` so the `doc_upload` integration tests reuse the
//! same minimal DOCX container builder.

use super::*;
use std::io::Write;
use zip::write::SimpleFileOptions;

const XML_HEADER: &str = concat!(
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
    r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>"#,
);
const XML_FOOTER: &str = "</w:body></w:document>";

/// Packs an arbitrary `document.xml` body into a minimal DOCX container
/// that also carries an auxiliary part (which must be ignored).
pub(crate) fn build_docx_from_xml(body: &str) -> Vec<u8> {
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    writer
        .start_file("[Content_Types].xml", SimpleFileOptions::default())
        .unwrap();
    writer
        .write_all(
            br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#,
        )
        .unwrap();
    writer
        .start_file(
            DOCUMENT_XML_ENTRY,
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated),
        )
        .unwrap();
    writer.write_all(body.as_bytes()).unwrap();
    writer.finish().unwrap().into_inner()
}

/// Builds a DOCX fixture whose body holds one preserved-space paragraph
/// per entry of `paragraphs`.
pub(crate) fn build_docx_fixture(paragraphs: &[&str]) -> Vec<u8> {
    let mut body = String::from(XML_HEADER);
    for text in paragraphs {
        body.push_str(&format!(
            r#"<w:p><w:r><w:t xml:space="preserve">{text}</w:t></w:r></w:p>"#,
        ));
    }
    body.push_str(XML_FOOTER);
    build_docx_from_xml(&body)
}

fn extract_default(bytes: &[u8]) -> Result<String, DocxExtractError> {
    extract_text(bytes, MAX_DOCUMENT_XML_BYTES)
}

#[test]
fn extracts_paragraphs_joined_by_newlines() {
    let fixture = build_docx_fixture(&["Hello World", "Second paragraph"]);
    assert_eq!(
        extract_default(&fixture).unwrap(),
        "Hello World\nSecond paragraph"
    );
}

#[test]
fn skips_empty_paragraphs() {
    let fixture = build_docx_fixture(&["", "only non-empty"]);
    assert_eq!(extract_default(&fixture).unwrap(), "only non-empty");
}

#[test]
fn preserves_verbatim_spacing() {
    let fixture = build_docx_fixture(&["  padded  "]);
    assert_eq!(extract_default(&fixture).unwrap(), "  padded  ");
}

#[test]
fn decodes_xml_entities() {
    let body = format!(
        "{XML_HEADER}\
         <w:p><w:r><w:t>plain &amp; simple &lt;tag&gt; &#x27;quoted&#39;</w:t></w:r></w:p>\
         {XML_FOOTER}"
    );
    assert_eq!(
        extract_default(&build_docx_from_xml(&body)).unwrap(),
        "plain & simple <tag> 'quoted'"
    );
}

#[test]
fn skips_table_interiors() {
    let body = format!(
        "{XML_HEADER}\
         <w:p><w:r><w:t>before</w:t></w:r></w:p>\
         <w:tbl><w:tr><w:tc><w:p><w:r><w:t>cell text</w:t></w:r></w:p></w:tc></w:tr></w:tbl>\
         <w:p><w:r><w:t>after</w:t></w:r></w:p>\
         {XML_FOOTER}"
    );
    assert_eq!(
        extract_default(&build_docx_from_xml(&body)).unwrap(),
        "before\nafter"
    );
}

#[test]
fn skips_nested_table_interiors() {
    let body = format!(
        "{XML_HEADER}\
         <w:p><w:r><w:t>before</w:t></w:r></w:p>\
         <w:tbl><w:tr><w:tc><w:p><w:r><w:t>outer</w:t></w:r></w:p>\
         <w:tbl><w:tr><w:tc><w:p><w:r><w:t>inner</w:t></w:r></w:p></w:tc></w:tr></w:tbl>\
         </w:tc></w:tr></w:tbl>\
         <w:p><w:r><w:t>after</w:t></w:r></w:p>\
         {XML_FOOTER}"
    );
    assert_eq!(
        extract_default(&build_docx_from_xml(&body)).unwrap(),
        "before\nafter"
    );
}

#[test]
fn drops_entity_refs_outside_text() {
    let body = format!(
        "{XML_HEADER}\
         <w:p><w:r><w:instrText>&#65;BC</w:instrText><w:t>visible</w:t></w:r></w:p>\
         {XML_FOOTER}"
    );
    assert_eq!(
        extract_default(&build_docx_from_xml(&body)).unwrap(),
        "visible"
    );
}

#[test]
fn ignores_comments_pis_and_doctype() {
    let body = format!(
        "{XML_HEADER}\
         <!DOCTYPE w:document>\
         <!-- comment -->\
         <?proc instr?>\
         <w:p><w:r><w:t>kept</w:t></w:r></w:p>\
         {XML_FOOTER}"
    );
    assert_eq!(
        extract_default(&build_docx_from_xml(&body)).unwrap(),
        "kept"
    );
}

#[test]
fn ignores_non_text_run_children() {
    let body = format!(
        "{XML_HEADER}\
         <w:p><w:r><w:instrText> PAGE </w:instrText><w:t>visible</w:t></w:r></w:p>\
         {XML_FOOTER}"
    );
    assert_eq!(
        extract_default(&build_docx_from_xml(&body)).unwrap(),
        "visible"
    );
}

#[test]
fn includes_cdata_text() {
    let body = format!(
        "{XML_HEADER}\
         <w:p><w:r><w:t><![CDATA[raw <text> here]]></w:t></w:r></w:p>\
         {XML_FOOTER}"
    );
    assert_eq!(
        extract_default(&build_docx_from_xml(&body)).unwrap(),
        "raw <text> here"
    );
}

#[test]
fn missing_document_part_fails_closed() {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    writer
        .start_file("[Content_Types].xml", SimpleFileOptions::default())
        .unwrap();
    writer.write_all(b"<Types/>").unwrap();
    let bytes = writer.finish().unwrap().into_inner();

    assert!(matches!(
        extract_default(&bytes),
        Err(DocxExtractError::Container(_))
    ));
}

#[test]
fn corrupt_archive_fails_closed() {
    assert!(matches!(
        extract_default(b"this is not a zip archive"),
        Err(DocxExtractError::Container(_))
    ));
}

#[test]
fn decompression_cap_fails_closed() {
    // 4 KiB of 'a' deflates to a few dozen bytes, so the compressed
    // fixture is tiny while its decompressed body trips the 1 KiB cap.
    let long = "a".repeat(4096);
    let fixture = build_docx_fixture(&[&long]);
    assert!(matches!(
        extract_text(&fixture, 1024),
        Err(DocxExtractError::DecompressedTooLarge(1024))
    ));
}

#[test]
fn cap_boundary_exact_passes_and_below_fails() {
    let xml = format!("{XML_HEADER}<w:p><w:r><w:t>cap</w:t></w:r></w:p>{XML_FOOTER}");
    let fixture = build_docx_from_xml(&xml);
    let len = xml.len() as u64;

    assert!(extract_text(&fixture, len).is_ok());
    match extract_text(&fixture, len - 1) {
        Err(DocxExtractError::DecompressedTooLarge(cap)) => assert_eq!(cap, len - 1),
        other => panic!("expected cap error at len-1, got {:?}", other.map(|_| ())),
    }
}
