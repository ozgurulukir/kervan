//! Quote-aware `$(…)` subexpression scanning for PowerShell code.
//!
//! PowerShell executes subexpressions in code and inside double-quoted
//! strings (including `@"…"@` bodies); single-quoted literals, `@'…'@`
//! bodies, and comments never execute them. Finding the `)` that closes
//! a subexpression therefore has to skip quoted and comment spans:
//! counting parentheses byte-naively lets a `(` inside a string hide the
//! real close and a `)` inside a string truncate the inner text, which
//! drops the executed code between them from the checker entirely.

use super::here_string::{
    block_comment_end, comment_start, here_string_close, here_string_opener, line_end,
    single_quoted_end,
};

const MAX_NEST: usize = 64;

/// Inner texts of every `$(…)` in an expandable here-string body (a
/// double-quoted context: only backtick escapes and `$(` are special).
/// Returns `None` when a subexpression never closes under quote-aware
/// scanning; the caller then leaves the here-string intact instead of
/// guessing where the executed code ends.
pub(crate) fn extract_from_expandable_body(body: &str) -> Option<Vec<String>> {
    let bytes = body.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'`' => i += 2,
            b'$' if bytes.get(i + 1) == Some(&b'(') => {
                let end = code_end(bytes, i + 2, 0)?;
                out.push(body[i + 2..end - 1].to_string());
                i = end;
            }
            _ => i += 1,
        }
    }
    Some(out)
}

/// Inner texts of every `$(…)` that executes in `text` read as PowerShell
/// code: top-level subexpressions plus those nested in double-quoted
/// strings and expandable here-string bodies. Single-quoted spans,
/// `@'…'@` bodies, and comments are skipped. An unbalanced fragment
/// stops the scan (the text twin still judges the remaining segments).
pub(crate) fn extract_from_code(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'`' => i += 2,
            b'\'' => i = single_quoted_end(bytes, i),
            b'"' => i = collect_in_double_quoted(text, i, &mut out),
            b'@' => match here_string_opener(bytes, i) {
                Some((quote, body_start)) => match here_string_close(bytes, body_start, quote) {
                    Some((body_end, after_close)) => {
                        if quote == b'"' {
                            if let Some(inners) =
                                extract_from_expandable_body(&text[body_start..body_end])
                            {
                                out.extend(inners);
                            }
                        }
                        i = after_close;
                    }
                    None => {
                        if quote == b'"' {
                            if let Some(inners) = extract_from_expandable_body(&text[body_start..])
                            {
                                out.extend(inners);
                            }
                        }
                        break;
                    }
                },
                None => i += 1,
            },
            b'#' if comment_start(bytes, i) => i = line_end(bytes, i),
            b'<' if bytes.get(i + 1) == Some(&b'#') && comment_start(bytes, i) => {
                i = block_comment_end(bytes, i).unwrap_or(bytes.len());
            }
            b'$' if bytes.get(i + 1) == Some(&b'(') => match code_end(bytes, i + 2, 0) {
                Some(end) => {
                    out.push(text[i + 2..end - 1].to_string());
                    i = end;
                }
                None => break,
            },
            _ => i += 1,
        }
    }
    out
}

/// Collect subexpressions inside the double-quoted string starting at
/// `start`; returns the index just past its closing quote (or the end
/// of input for an unterminated string).
fn collect_in_double_quoted(text: &str, start: usize, out: &mut Vec<String>) -> usize {
    let bytes = text.as_bytes();
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'`' => i += 2,
            b'"' => return i + 1,
            b'$' if bytes.get(i + 1) == Some(&b'(') => match code_end(bytes, i + 2, 0) {
                Some(end) => {
                    out.push(text[i + 2..end - 1].to_string());
                    i = end;
                }
                None => return bytes.len(),
            },
            _ => i += 1,
        }
    }
    bytes.len()
}

/// Index just past the `)` matching the `$(` whose content starts at
/// `start`, skipping quoted, here-string, and comment spans. `None`
/// when the subexpression never closes.
fn code_end(bytes: &[u8], start: usize, nest: usize) -> Option<usize> {
    if nest > MAX_NEST {
        return None;
    }
    let mut depth = 1usize;
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'`' => i += 2,
            b'\'' => i = single_quoted_end(bytes, i),
            b'"' => i = double_quoted_code_end(bytes, i, nest)?,
            b'@' => match here_string_opener(bytes, i) {
                Some((quote, body_start)) => {
                    i = here_string_close(bytes, body_start, quote)?.1;
                }
                None => i += 1,
            },
            b'#' if comment_start(bytes, i) => i = line_end(bytes, i),
            b'<' if bytes.get(i + 1) == Some(&b'#') && comment_start(bytes, i) => {
                i = block_comment_end(bytes, i)?;
            }
            b'(' => {
                depth += 1;
                i += 1;
            }
            b')' => {
                depth -= 1;
                i += 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => i += 1,
        }
    }
    None
}

/// End of the double-quoted string at `start` read as code: a nested
/// `$(…)` inside it is balanced by [`code_end`], so its parentheses
/// never leak into the outer depth count.
fn double_quoted_code_end(bytes: &[u8], start: usize, nest: usize) -> Option<usize> {
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'`' => i += 2,
            b'"' => return Some(i + 1),
            b'$' if bytes.get(i + 1) == Some(&b'(') => i = code_end(bytes, i + 2, nest + 1)?,
            _ => i += 1,
        }
    }
    None
}
