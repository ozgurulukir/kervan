//! Redirection-clause stripping for the shell-usage parser (#886).

use super::skip_paren_span;

/// Remove heredoc bodies so body lines never reach `split_segments`.
///
/// A line-initial token of a heredoc body would otherwise be counted as a
/// "program", and bodies routinely carry secrets (`cat > f <<EOF` +
/// credentials), so the operator and its delimiter stay in the output but the
/// body is consumed up to and including the terminating delimiter line — or to
/// the end of the input when unterminated, which is the safe direction: a lost
/// count, never leaked text. Several `<<` on one line queue their bodies in
/// order; a `<<<` herestring is left for [`strip_redirections`].
pub(super) fn strip_heredocs(cmd: &str) -> String {
    let chars: Vec<char> = cmd.chars().collect();
    let mut out = String::with_capacity(cmd.len());
    let mut quote: Option<char> = None;
    // Delimiters of heredocs opened on the current line, in order: whether to
    // ignore leading tabs (`<<-`) and the tag itself.
    let mut pending: Vec<(bool, String)> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if !pending.is_empty() && chars[i] == '\n' {
            // Keep the line break so commands after the heredoc stay their own
            // segments and are still counted.
            out.push('\n');
            i = consume_heredoc_bodies(&chars, i + 1, &mut pending);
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
                pending.push(tag.unwrap_or((false, String::new())));
                i = next;
            }
            _ => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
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
    let start = i;
    let mut k = start;
    while k < chars.len()
        && !chars[k].is_whitespace()
        && !matches!(chars[k], '|' | '&' | ';' | '<' | '>')
    {
        k += 1;
    }
    let tag: String = chars[start..k].iter().collect();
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
/// first char after all pending bodies.
fn consume_heredoc_bodies(
    chars: &[char],
    mut i: usize,
    pending: &mut Vec<(bool, String)>,
) -> usize {
    while !pending.is_empty() {
        let (strip_tabs, tag) = pending.remove(0);
        if tag.is_empty() {
            // Malformed operator: nothing after it can be a sane command.
            return chars.len();
        }
        let mut line = String::new();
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
                    break;
                }
                line.clear();
                continue;
            }
            line.push(c);
        }
        // A delimiter that never arrives leaves i at end-of-input, which is
        // exactly how much a real shell would have swallowed anyway.
    }
    i
}

/// Remove redirection clauses (quote-aware) so their targets and file-descriptor
/// numbers never reach `split_segments`. `$(...)` spans are preserved verbatim
/// so a `>`/`<` inside a command substitution is never eaten as a redirect.
pub(super) fn strip_redirections(cmd: &str) -> String {
    let chars: Vec<char> = cmd.chars().collect();
    let mut out = String::with_capacity(cmd.len());
    let mut quote: Option<char> = None;
    let mut i = 0;
    while i < chars.len() {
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
            '$' if chars.get(i + 1) == Some(&'(') => {
                let end = skip_paren_span(&chars, i);
                out.extend(chars[i..end].iter());
                i = end;
            }
            '&' if chars.get(i + 1) == Some(&'>') => {
                out.push(' ');
                i = skip_redirect_after(&chars, i + 1);
            }
            '>' | '<' => {
                out.push(' ');
                i = skip_redirect_after(&chars, i);
            }
            c if c.is_ascii_digit() => {
                let mut j = i;
                while j < chars.len() && chars[j].is_ascii_digit() {
                    j += 1;
                }
                // Only a standalone digit run (word boundary before it) is an fd
                // prefix; `python3>out` keeps `3` in the command name.
                let prev_ok = i == 0 || {
                    let p = chars[i - 1];
                    p.is_whitespace() || matches!(p, ';' | '|' | '&' | '(' | ')')
                };
                if prev_ok && matches!(chars.get(j), Some(&'>') | Some(&'<')) {
                    out.push(' ');
                    i = skip_redirect_after(&chars, j);
                } else {
                    out.extend(chars[i..j].iter());
                    i = j;
                }
            }
            _ => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

/// Consume one redirection clause starting at the `>`/`<` operator. Handles
/// `>>`, `>|`, `>&N`/`>&-`/`>&word`, `<&N`, and an optional attached or
/// separated target. Returns the index just past the clause.
fn skip_redirect_after(chars: &[char], pos: usize) -> usize {
    let op = chars[pos];
    let mut i = pos + 1;
    if op == '>' {
        while i < chars.len() && matches!(chars[i], '>' | '|') {
            i += 1;
        }
    } else if chars.get(i) == Some(&'<') {
        i += 1;
    }
    if chars.get(i) == Some(&'&') {
        i += 1;
        if chars.get(i) == Some(&'-') {
            return i + 1;
        }
        if chars.get(i).is_some_and(|c| c.is_ascii_digit()) {
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            return i;
        }
        return skip_target_word(chars, i);
    }
    skip_target_word(chars, i)
}

/// Skip an optional redirection target: an attached word, or one
/// whitespace-delimited word. `$(...)`/quoted targets are skipped as balanced
/// spans. Returns the index just past the target (or `pos` if none).
fn skip_target_word(chars: &[char], pos: usize) -> usize {
    let mut i = pos;
    let attached = i < chars.len() && !chars[i].is_whitespace();
    if !attached {
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= chars.len() {
            return i;
        }
    }
    if chars[i] == '$' && chars.get(i + 1) == Some(&'(') {
        return skip_paren_span(chars, i);
    }
    if chars[i] == '\'' || chars[i] == '"' {
        let q = chars[i];
        let mut k = i + 1;
        while k < chars.len() {
            if chars[k] == '\\' && q == '"' {
                k += 2;
                continue;
            }
            if chars[k] == q {
                return k + 1;
            }
            k += 1;
        }
        return k;
    }
    let mut k = i;
    while k < chars.len()
        && !chars[k].is_whitespace()
        && !matches!(chars[k], '|' | '&' | ';' | '(' | ')')
    {
        k += 1;
    }
    k
}
