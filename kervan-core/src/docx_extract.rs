//! Minimal OOXML (DOCX) text extractor for untrusted uploads.
//!
//! Mechanism: open the zip container, read the single fixed part
//! `word/document.xml`, and collect text from top-level body paragraphs
//! (`w:p` → `w:r` → `w:t`). Table interiors are skipped so the extraction
//! contract stays identical to the paragraph-only consumer in `doc_upload`.
//!
//! Hardening for untrusted input:
//! - Only one constant entry path is ever opened, so archive entry names
//!   cannot steer filesystem or allocation behavior.
//! - The decompressed part is capped at [`MAX_DOCUMENT_XML_BYTES`]; reads
//!   past the cap fail closed instead of allocating attacker-controlled
//!   memory (zip-bomb guard).
//! - Only `stored` and `deflate` container methods are enabled (the two
//!   formats Word writes); encrypted entries fail as container errors.

use std::io::Read;
use thiserror::Error;

/// Decompressed-size cap for `word/document.xml` (zip-bomb guard).
///
/// Compressed uploads are already limited to 10 MB by `doc_upload`; 32 MiB
/// leaves ample headroom for legitimate documents while failing closed on
/// decompression bombs.
pub const MAX_DOCUMENT_XML_BYTES: u64 = 32 * 1024 * 1024;

/// The only archive entry this extractor ever reads.
const DOCUMENT_XML_ENTRY: &str = "word/document.xml";

/// Errors raised while extracting text from a DOCX container.
#[derive(Debug, Error)]
pub enum DocxExtractError {
    #[error("DOCX container unreadable: {0}")]
    Container(String),

    #[error("decompressed document.xml exceeds the safety cap ({0} bytes)")]
    DecompressedTooLarge(u64),

    #[error("document.xml parse failed: {0}")]
    Xml(String),
}

/// Extracts the visible text of top-level body paragraphs, joined by newlines.
///
/// `max_document_xml_bytes` caps the decompressed `word/document.xml` size;
/// production callers pass [`MAX_DOCUMENT_XML_BYTES`].
pub fn extract_text(bytes: &[u8], max_document_xml_bytes: u64) -> Result<String, DocxExtractError> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|e| DocxExtractError::Container(e.to_string()))?;

    let part = archive
        .by_name(DOCUMENT_XML_ENTRY)
        .map_err(|e| DocxExtractError::Container(e.to_string()))?;

    // Read one byte past the cap so a part sitting exactly at the cap
    // succeeds while anything larger fails closed (never silent truncation).
    let mut capped = part.take(max_document_xml_bytes.saturating_add(1));
    let mut xml = Vec::new();
    capped
        .read_to_end(&mut xml)
        .map_err(|e| DocxExtractError::Container(e.to_string()))?;
    if xml.len() as u64 > max_document_xml_bytes {
        return Err(DocxExtractError::DecompressedTooLarge(
            max_document_xml_bytes,
        ));
    }

    collect_paragraph_text(&xml)
}

/// Streams `document.xml` events and collects `w:t` text per top-level `w:p`.
///
/// Namespace prefixes are ignored (local-name matching), self-closing
/// elements carry no text, and everything while inside `w:tbl` is skipped.
fn collect_paragraph_text(xml: &[u8]) -> Result<String, DocxExtractError> {
    use quick_xml::events::Event;

    let mut reader = quick_xml::Reader::from_reader(xml);
    let mut paragraphs: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_table = false;
    let mut in_text = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.local_name().as_ref() {
                b"tbl" => in_table = true,
                b"p" if !in_table => current.clear(),
                b"t" if !in_table => in_text = true,
                _ => {}
            },
            Ok(Event::End(ref e)) => match e.local_name().as_ref() {
                b"tbl" => in_table = false,
                b"p" if !in_table => {
                    if !current.is_empty() {
                        paragraphs.push(std::mem::take(&mut current));
                    }
                }
                b"t" if !in_table => in_text = false,
                _ => {}
            },
            Ok(Event::Text(ref t)) if in_text => {
                // 0.41+ splits entity references out of Text events, so this
                // is plain character data; `decode` validates the encoding.
                let decoded = t
                    .decode()
                    .map_err(|e| DocxExtractError::Xml(e.to_string()))?;
                current.push_str(&decoded);
            }
            Ok(Event::GeneralRef(ref r)) if in_text => {
                // `&name;` / `&#NN;` — reassemble the full reference form so
                // the escape module resolves predefined and numeric entities;
                // unknown (DTD-declared) entities fail closed.
                let name = r
                    .decode()
                    .map_err(|e| DocxExtractError::Xml(e.to_string()))?;
                let reference = format!("&{name};");
                let resolved = quick_xml::escape::unescape(&reference)
                    .map_err(|e| DocxExtractError::Xml(e.to_string()))?;
                current.push_str(&resolved);
            }
            Ok(Event::CData(ref t)) if in_text => {
                current.push_str(&String::from_utf8_lossy(&t[..]));
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(e) => return Err(DocxExtractError::Xml(e.to_string())),
        }
    }

    Ok(paragraphs.join("\n"))
}

// ---- Test support ---------------------------------------------------------
// `pub(crate)` so the doc_upload integration tests reuse the same fixtures.

#[cfg(test)]
const XML_HEADER: &str = concat!(
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
    r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>"#,
);

#[cfg(test)]
const XML_FOOTER: &str = "</w:body></w:document>";

/// Packs an arbitrary `document.xml` body into a minimal DOCX container
/// that also carries an auxiliary part (which must be ignored).
#[cfg(test)]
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
#[cfg(test)]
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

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
}
