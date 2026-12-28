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
//! here-string is left untouched (fail closed).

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
            b'@' if here_string_opener(bytes, i).is_some() => {
                let (quote, body_start) = here_string_opener(bytes, i).unwrap();
                match here_string_close(bytes, body_start, quote) {
                    Some((close_start, after_close)) => {
                        let body = &cmd[body_start..close_start];
                        out.push_str(if quote == b'\'' { "''" } else { "\"\"" });
                        if quote == b'"' {
                            for inner in subexpressions(body) {
                                out.push(';');
                                out.push_str(&inner);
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

/// End index (exclusive) of a single-quoted span starting at `start`;
/// `''` inside is an escaped quote, not the terminator.
fn single_quoted_end(bytes: &[u8], start: usize) -> usize {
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
fn here_string_opener(bytes: &[u8], at: usize) -> Option<(u8, usize)> {
    let quote = *bytes.get(at + 1)?;
    if quote != b'\'' && quote != b'"' {
        return None;
    }
    if at > 0 {
        let prev = bytes[at - 1];
        let token_start = prev.is_ascii_whitespace()
            || matches!(prev, b'=' | b'(' | b',' | b';' | b'|' | b'&' | b'{' | b'[');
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
fn here_string_close(bytes: &[u8], from: usize, quote: u8) -> Option<(usize, usize)> {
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

/// Inner texts of every `$(…)` subexpression in `body`, with balanced
/// parentheses. Malformed fragments are skipped rather than guessed.
fn subexpressions(body: &str) -> Vec<String> {
    let bytes = body.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'$' && bytes[i + 1] == b'(' {
            let start = i + 2;
            let mut depth = 1usize;
            let mut j = start;
            while j < bytes.len() && depth > 0 {
                match bytes[j] {
                    b'(' => depth += 1,
                    b')' => depth -= 1,
                    _ => {}
                }
                j += 1;
            }
            if depth == 0 {
                out.push(body[start..j - 1].to_string());
            }
            i = j;
        } else {
            i += 1;
        }
    }
    out
}
