//! Minimal OOXML (DOCX) text extractor for untrusted uploads.
//!
//! Mechanism: open the zip container, read the single fixed part
//! `word/document.xml`, and collect text from top-level body paragraphs
//! (`w:p` → `w:r` → `w:t`). Table interiors — including nested tables —
//! are skipped so the extraction contract stays identical to the
//! paragraph-only consumer in `doc_upload`.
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
/// elements carry no text, and everything while inside `w:tbl` is skipped —
/// table depth is tracked so nested tables cannot re-open collection.
fn collect_paragraph_text(xml: &[u8]) -> Result<String, DocxExtractError> {
    use quick_xml::events::Event;

    let mut reader = quick_xml::Reader::from_reader(xml);
    let mut paragraphs: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut table_depth: usize = 0;
    let mut in_text = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.local_name().as_ref() {
                b"tbl" => table_depth += 1,
                b"p" if table_depth == 0 => current.clear(),
                b"t" if table_depth == 0 => in_text = true,
                _ => {}
            },
            Ok(Event::End(ref e)) => match e.local_name().as_ref() {
                b"tbl" => table_depth = table_depth.saturating_sub(1),
                b"p" if table_depth == 0 => {
                    if !current.is_empty() {
                        paragraphs.push(std::mem::take(&mut current));
                    }
                }
                b"t" if table_depth == 0 => in_text = false,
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
                // Fail closed on invalid UTF-8, matching the Text path.
                let decoded = std::str::from_utf8(&t[..])
                    .map_err(|e| DocxExtractError::Xml(e.to_string()))?;
                current.push_str(decoded);
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(e) => return Err(DocxExtractError::Xml(e.to_string())),
        }
    }

    Ok(paragraphs.join("\n"))
}

#[cfg(test)]
pub(crate) mod tests;
