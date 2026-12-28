//! Here-string stripping for the text checker.
//!
//! `@'…'@` bodies are string literals, not commands — the PowerShell
//! analogue of a bash heredoc body. Replacing each here-string with an
//! empty literal before segment splitting keeps a body such as
//! `Remove-Item -Recurse -Force C:\` from being judged as a command,
//! while a real command after the closing delimiter is still checked.
//!
//! Double-quoted here-strings (`@"…"@`) can carry `$(…)` subexpressions,
//! which PowerShell does execute; those are re-emitted after the
//! placeholder so the text rules still see them. An unterminated
//! here-string is left untouched (fail closed), as is one whose
//! subexpression never closes under quote-aware scanning.
//!
//! Comments are dropped (line comments to end-of-line, block comments
//! to a single space): a `#` comment is not code, and keeping it would
//! let a fake `@'…` opener — or an apostrophe like the one in `# don't`
//! — desync the quote tracking below and hide the real commands after
//! it. Dropping the comment keeps those commands visible to the rules.

/// Replace every here-string in `cmd` with an empty string literal.
pub(crate) fn strip(cmd: &str) -> String {
    let bytes = cmd.as_bytes();
    let mut out = String::with_capacity(cmd.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' => {
                let end = single_quoted_end(bytes, i);
                out.push_str(&cmd[i..end]);
                i = end;
            }
            b'"' => {
                let end = double_quoted_end(bytes, i);
                out.push_str(&cmd[i..end]);
                i = end;
            }
            b'#' if comment_start(bytes, i) => {
                // Drop the comment text; the newline itself is copied
                // by the next iteration so segment splitting still
                // sees the statement boundary.
                i = line_end(bytes, i);
            }
            b'<' if bytes.get(i + 1) == Some(&b'#') && comment_start(bytes, i) => {
                // A block comment is whitespace between tokens.
                out.push(' ');
                i = block_comment_end(bytes, i).unwrap_or(bytes.len());
            }
            b'@' if here_string_opener(bytes, i).is_some() => {
                let (quote, body_start) = here_string_opener(bytes, i).unwrap();
                match here_string_close(bytes, body_start, quote) {
                    Some((close_start, after_close)) => {
                        if quote == b'\'' {
                            out.push_str("''");
                        } else {
                            let body = &cmd[body_start..close_start];
                            match super::subexpression::extract_from_expandable_body(body) {
                                Some(inners) => {
                                    out.push_str("\"\"");
                                    for inner in inners {
                                        out.push(';');
                                        out.push_str(&inner);
                                    }
                                }
                                // Unbalanced subexpression: leave the
                                // here-string intact rather than guess
                                // where the executed code ends.
                                None => out.push_str(&cmd[i..after_close]),
                            }
                        }
                        i = after_close;
                    }
                    None => {
                        out.push_str(&cmd[i..]);
                        break;
                    }
                }
            }
            _ => {
                let ch_len = utf8_len(bytes[i]);
                out.push_str(&cmd[i..i + ch_len]);
                i += ch_len;
            }
        }
    }
    out
}

fn utf8_len(first: u8) -> usize {
    if first < 0x80 {
        1
    } else if first >= 0xF0 {
        4
    } else if first >= 0xE0 {
        3
    } else {
        2
    }
}

/// Whether a `#` at `at` starts a comment: only at a token boundary
/// (start of input, or after whitespace/a separator/a closing token),
/// never mid-word where PowerShell keeps it as part of the token.
pub(crate) fn comment_start(bytes: &[u8], at: usize) -> bool {
    if at == 0 {
        return true;
    }
    let prev = bytes[at - 1];
    prev.is_ascii_whitespace()
        || matches!(
            prev,
            b';' | b'|'
                | b'&'
                | b'('
                | b')'
                | b'{'
                | b'}'
                | b'['
                | b']'
                | b'='
                | b','
                | b'\''
                | b'"'
        )
}

/// Index of the newline ending the line comment at `from` (or the end
/// of input); the newline itself is not part of the comment.
pub(crate) fn line_end(bytes: &[u8], from: usize) -> usize {
    let mut i = from;
    while i < bytes.len() && bytes[i] != b'\n' {
        i += 1;
    }
    i
}

/// Index just past the `#>` closing the block comment at `from`, or
/// `None` when the comment never closes.
pub(crate) fn block_comment_end(bytes: &[u8], from: usize) -> Option<usize> {
    let mut i = from + 2;
    while i + 1 < bytes.len() {
        if bytes[i] == b'#' && bytes[i + 1] == b'>' {
            return Some(i + 2);
        }
        i += 1;
    }
    None
}

/// End index (exclusive) of a single-quoted span starting at `start`;
/// `''` inside is an escaped quote, not the terminator.
pub(crate) fn single_quoted_end(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    while i < bytes.len() {
        if bytes[i] == b'\'' {
            if bytes.get(i + 1) == Some(&b'\'') {
                i += 2;
                continue;
            }
            return i + 1;
        }
        i += 1;
    }
    bytes.len()
}

/// End index (exclusive) of a double-quoted span starting at `start`;
/// a backtick escapes the next character.
fn double_quoted_end(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'`' => i += 2,
            b'"' => return i + 1,
            _ => i += 1,
        }
        if i > bytes.len() {
            return bytes.len();
        }
    }
    bytes.len()
}

/// If a here-string opens at `at`, return its quote byte and the index
/// just past the opener line's newline. PowerShell requires the opener
/// (`@'` or `@"`) to end its line and start a fresh token.
pub(crate) fn here_string_opener(bytes: &[u8], at: usize) -> Option<(u8, usize)> {
    let quote = *bytes.get(at + 1)?;
    if quote != b'\'' && quote != b'"' {
        return None;
    }
    if at > 0 {
        let prev = bytes[at - 1];
        let token_start = prev.is_ascii_whitespace()
            || matches!(
                prev,
                b'=' | b'(' | b',' | b';' | b'|' | b'&' | b'{' | b'[' | b':'
            );
        if !token_start {
            return None;
        }
    }
    let mut i = at + 2;
    while matches!(bytes.get(i), Some(b' ') | Some(b'\t') | Some(b'\r')) {
        i += 1;
    }
    if bytes.get(i) != Some(&b'\n') {
        return None;
    }
    Some((quote, i + 1))
}

/// Find the closing delimiter line (`'@` / `"@` at the start of a line)
/// at or after `from`. Returns the body end (the newline before the
/// closer) and the index just past the closer.
pub(crate) fn here_string_close(bytes: &[u8], from: usize, quote: u8) -> Option<(usize, usize)> {
    // Empty body: the closer sits right where the body would start.
    if bytes.get(from) == Some(&quote) && bytes.get(from + 1) == Some(&b'@') {
        return Some((from, from + 2));
    }
    let mut i = from;
    while i + 1 < bytes.len() {
        if bytes[i] == b'\n' && bytes[i + 1] == quote && bytes.get(i + 2) == Some(&b'@') {
            return Some((i, i + 3));
        }
        i += 1;
    }
    None
}
