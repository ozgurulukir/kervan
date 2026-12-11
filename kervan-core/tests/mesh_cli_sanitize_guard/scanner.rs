//! Lexical scanner for the mesh_cli sanitize guard (#1046 split):
//! unified comment/literal scanner, blanking, and cfg(test) blanking.

use super::ranges::find_subslice;

pub(super) fn is_ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

pub(super) fn blank_range(out: &mut [u8], start: usize, end: usize) {
    for slot in &mut out[start..end] {
        if *slot != b'\n' {
            *slot = b' ';
        }
    }
}

/// One non-code span (comment or literal) found by the unified scanner.
/// `content` is the interior byte range: for string/raw-string literals
/// the text between the quotes; for comments and char literals the
/// interior is recorded but unused by consumers.
pub(super) struct NonCodeSpan {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) content: (usize, usize),
    pub(super) is_string: bool,
}

/// Unified lexical scanner (#1022): walks the source once and reports
/// every comment, string/raw-string literal, and char literal. Both
/// `blank_non_code` (blanking) and `string_contents` (capture
/// inspection) consume this single parse, so the two views of the file
/// can never drift apart the way the duplicated hand scanners could.
pub(super) fn non_code_spans(src: &str) -> Vec<NonCodeSpan> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut spans = Vec::new();
    let mut i = 0usize;
    while i < len {
        let b = bytes[i];
        // Line comment.
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            let start = i;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            spans.push(NonCodeSpan {
                start,
                end: i,
                content: (start, i),
                is_string: false,
            });
            continue;
        }
        // Block comment (nested).
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let start = i;
            let mut depth = 0usize;
            while i < len {
                if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            spans.push(NonCodeSpan {
                start,
                end: i,
                content: (start, i),
                is_string: false,
            });
            continue;
        }
        // Raw string: r"..." / r#"..."# (also br#"..."# via the b).
        if b == b'r'
            && (i == 0
                || !is_ident(bytes[i - 1])
                || (bytes[i - 1] == b'b' && (i < 2 || !is_ident(bytes[i - 2]))))
        {
            let mut j = i + 1;
            let mut hashes = 0usize;
            while j < len && bytes[j] == b'#' {
                hashes += 1;
                j += 1;
            }
            if j < len && bytes[j] == b'"' {
                let start = i;
                let content_start = j + 1;
                i = content_start;
                let mut content_end = len;
                while i < len {
                    if bytes[i] == b'"' && bytes[i + 1..].iter().take(hashes).all(|&c| c == b'#') {
                        content_end = i;
                        i += 1 + hashes;
                        break;
                    }
                    i += 1;
                }
                spans.push(NonCodeSpan {
                    start,
                    end: i,
                    content: (content_start, content_end),
                    is_string: true,
                });
                continue;
            }
        }
        // String literal.
        if b == b'"' {
            let start = i;
            let content_start = i + 1;
            i += 1;
            let mut content_end = len;
            while i < len {
                if bytes[i] == b'\\' {
                    i += 2;
                } else if bytes[i] == b'"' {
                    content_end = i;
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            spans.push(NonCodeSpan {
                start,
                end: i,
                content: (content_start, content_end),
                is_string: true,
            });
            continue;
        }
        // Char literal (vs lifetime): '\x' escape form, or exactly one
        // character between quotes.
        if b == b'\''
            && i + 1 < len
            && (bytes[i + 1] == b'\\'
                || (bytes[i + 1] != b'\'' && i + 2 < len && bytes[i + 2] == b'\''))
        {
            let start = i;
            let content_start = i + 1;
            i += 1;
            let mut content_end = len;
            while i < len {
                if bytes[i] == b'\\' {
                    i += 2;
                } else if bytes[i] == b'\'' {
                    content_end = i;
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            spans.push(NonCodeSpan {
                start,
                end: i,
                content: (content_start, content_end),
                is_string: false,
            });
            continue;
        }
        i += 1;
    }
    spans
}

/// Replace comments, string/raw-string/char literal contents, and
/// `#[cfg(test)]` items with spaces (newlines preserved), so the token
/// scans below see production code only.
pub(super) fn blank_non_code(src: &str) -> Vec<u8> {
    let mut out = src.as_bytes().to_vec();
    for span in non_code_spans(src) {
        blank_range(&mut out, span.start, span.end);
    }
    blank_cfg_test_items(&mut out);
    out
}

/// String-literal contents in a source slice (comments and char
/// literals skipped). Used to inspect inline format captures, which
/// blanking erases.
pub(super) fn string_contents(src: &str) -> Vec<String> {
    non_code_spans(src)
        .iter()
        .filter(|s| s.is_string)
        .map(|s| src[s.content.0..s.content.1].to_string())
        .collect()
}

/// Blank each `#[cfg(test)]` item: through its balanced `{}` block, or
/// through the terminating `;` for path-style module declarations.
pub(super) fn blank_cfg_test_items(out: &mut [u8]) {
    let needle = b"#[cfg(test)]";
    let mut search_from = 0usize;
    while let Some(rel) = find_subslice(&out[search_from..], needle) {
        let start = search_from + rel;
        let mut i = start + needle.len();
        let mut depth = 0i32;
        let mut end = out.len();
        let mut saw_brace = false;
        while i < out.len() {
            match out[i] {
                b'{' => {
                    saw_brace = true;
                    depth += 1;
                }
                b'}' => {
                    depth -= 1;
                    if saw_brace && depth == 0 {
                        end = i + 1;
                        break;
                    }
                }
                b';' if !saw_brace && depth == 0 => {
                    end = i + 1;
                    break;
                }
                _ => {}
            }
            i += 1;
        }
        blank_range(out, start, end);
        search_from = end;
    }
}
