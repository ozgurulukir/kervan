//! Heredoc-body stripping for the shell-usage parser (#886).
//!
//! Split out of `redirect.rs` to keep each stripping concern in its own
//! sub-300-line module: the redirection clauses and the heredoc bodies fail
//! in different directions and are tested separately.

use std::borrow::Cow;
use std::collections::VecDeque;

/// Remove heredoc bodies so body lines never reach `split_segments`.
///
/// A line-initial token of a heredoc body would otherwise be counted as a
/// "program", and bodies routinely carry secrets (`cat > f <<EOF` +
/// credentials), so the operator and its delimiter stay in the output but the
/// body is consumed up to and including the terminating delimiter line — or to
/// the end of the input when unterminated, which is the safe direction: a lost
/// count, never leaked text. Several `<<` on one line queue their bodies in
/// order; a `<<<` herestring is left for `strip_redirections` in `redirect.rs`.
pub(crate) fn strip_heredocs(cmd: &str) -> String {
    strip_heredocs_inner(cmd).0
}

/// Security-check variant of [`strip_heredocs`]: strip terminated bodies, but
/// leave an unterminated heredoc's text intact so the command checks fail closed
/// on what follows it instead of silently dropping the remainder.
pub(crate) fn strip_heredocs_for_security(cmd: &str) -> Cow<'_, str> {
    let (stripped, all_terminated) = strip_heredocs_inner(cmd);
    if all_terminated {
        Cow::Owned(stripped)
    } else {
        Cow::Borrowed(cmd)
    }
}

fn strip_heredocs_inner(cmd: &str) -> (String, bool) {
    let chars: Vec<char> = cmd.chars().collect();
    let mut out = String::with_capacity(cmd.len());
    let mut quote: Option<char> = None;
    // Delimiters of heredocs opened on the current line, in order: whether to
    // ignore leading tabs (`<<-`) and the tag itself.
    let mut pending: VecDeque<(bool, String)> = VecDeque::new();
    let mut i = 0;
    let mut all_terminated = true;
    while i < chars.len() {
        if !pending.is_empty() && chars[i] == '\n' {
            // Keep the line break so commands after the heredoc stay their own
            // segments and are still counted.
            out.push('\n');
            let (next, terminated) = consume_heredoc_bodies(&chars, i + 1, &mut pending);
            all_terminated &= terminated;
            i = next;
            continue;
        }
        let c = chars[i];
        if let Some(q) = quote {
            out.push(c);
            if c == '\\' && q == '"' {
                if let Some(&next) = chars.get(i + 1) {
                    out.push(next);
                    i += 2;
                    continue;
                }
            } else if c == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match c {
            '\'' | '"' => {
                quote = Some(c);
                out.push(c);
                i += 1;
            }
            '\\' => {
                out.push(c);
                if let Some(&next) = chars.get(i + 1) {
                    out.push(next);
                    i += 2;
                } else {
                    i += 1;
                }
            }
            // `<<` or `<<-` opens a heredoc; `<<<` is a herestring and stays.
            '<' if chars.get(i + 1) == Some(&'<') && chars.get(i + 2) != Some(&'<') => {
                out.push(' ');
                let (tag, next) = heredoc_delimiter(&chars, i + 2);
                // No usable delimiter means the operator is malformed; a body
                // may still follow, so consume to end-of-input rather than
                // risk counting (or storing) its lines.
                pending.push_back(tag.unwrap_or((false, String::new())));
                i = next;
            }
            _ => {
                out.push(c);
                i += 1;
            }
        }
    }
    (out, all_terminated)
}

/// Extract the heredoc delimiter after `<<` (an optional `-`, then a bare or
/// quoted word). Returns `Some((strip_tabs, tag))` plus the index just past
/// the delimiter, or `None` when no usable delimiter follows (empty word,
/// unterminated quote) — the text is then left in place rather than guessed.
fn heredoc_delimiter(chars: &[char], pos: usize) -> (Option<(bool, String)>, usize) {
    let mut i = pos;
    let strip_tabs = if chars.get(i) == Some(&'-') {
        i += 1;
        true
    } else {
        false
    };
    if matches!(chars.get(i), Some('\'') | Some('"')) {
        let q = chars[i];
        let start = i + 1;
        let mut k = start;
        while k < chars.len() && chars[k] != q {
            k += 1;
        }
        if k >= chars.len() {
            return (None, pos);
        }
        let tag: String = chars[start..k].iter().collect();
        return (tracked_tag(strip_tabs, tag), k + 1);
    }
    let mut k = i;
    let mut tag = String::new();
    while k < chars.len()
        && !chars[k].is_whitespace()
        && !matches!(chars[k], '|' | '&' | ';' | '<' | '>')
    {
        // A backslash quotes the next character of an unquoted delimiter
        // (`<<\EOF` terminates on a line reading `EOF`).
        if chars[k] == '\\' && k + 1 < chars.len() {
            k += 1;
        }
        tag.push(chars[k]);
        k += 1;
    }
    (tracked_tag(strip_tabs, tag), k)
}

fn tracked_tag(strip_tabs: bool, tag: String) -> Option<(bool, String)> {
    if tag.is_empty() {
        None
    } else {
        Some((strip_tabs, tag))
    }
}

/// Consume the pending heredoc bodies, starting on the line after the opening
/// newline. `pending` holds the delimiters in opening order; each body runs
/// until a line equal to its delimiter (`<<-` ignores leading tabs), and an
/// unterminated body runs to the end of the input. Returns the index of the
/// first char after all pending bodies and whether every delimiter was found.
fn consume_heredoc_bodies(
    chars: &[char],
    mut i: usize,
    pending: &mut VecDeque<(bool, String)>,
) -> (usize, bool) {
    while let Some((strip_tabs, tag)) = pending.pop_front() {
        if tag.is_empty() {
            // Malformed operator: nothing after it can be a sane command.
            return (chars.len(), false);
        }
        let mut line = String::new();
        let mut terminated = false;
        while i < chars.len() {
            let c = chars[i];
            i += 1;
            if c == '\n' {
                let candidate = if strip_tabs {
                    line.trim_start_matches('\t')
                } else {
                    line.as_str()
                };
                if candidate.trim_end_matches('\r') == tag {
                    terminated = true;
                    break;
                }
                line.clear();
                continue;
            }
            line.push(c);
        }
        // A delimiter that never arrives leaves i at end-of-input, which is
        // exactly how much a real shell would have swallowed anyway.
        if !terminated {
            return (i, false);
        }
    }
    (i, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_heredocs_consumes_multiple_bodies_in_fifo_order() {
        let cmd = "cat <<FIRST <<-SECOND\nsecret_first\nFIRST\n\tsecret_second\n\tSECOND\necho ok";
        let stripped = strip_heredocs(cmd);
        assert!(!stripped.contains("secret_first"));
        assert!(!stripped.contains("secret_second"));
        assert!(stripped.contains("echo ok"));
    }
}
