//! Redirection-clause stripping for the shell-usage parser (#886).
//!
//! The heredoc-body stripping lives in the sibling `heredoc` module, split out so
//! each stripping concern keeps its own sub-300-line module.

use super::skip_paren_span;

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
