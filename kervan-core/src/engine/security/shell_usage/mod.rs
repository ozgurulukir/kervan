//! Shell-usage analysis: program extraction and the shell-shape bitmask (#886).
//!
//! `shell_usage_of` derives the `(argv0 basenames, shell-shape bitmask)` pair
//! recorded alongside every Shell invocation. This module is the public facade:
//! the arithmetic, redirection and heredoc strippers live in `arith`/`redirect`/
//! `heredoc` and the operator scanner in `scan`, keeping each file small.
//!
//! The parent's splitter, tokenizer and command resolver stay the single source
//! of truth and are reused here through `super::`.

use super::{
    effective_command, is_env_assignment, split_segments, strip_shell_scaffolding, tokenize,
};

mod arith;
mod heredoc;
mod redirect;
mod scan;

use arith::strip_arithmetic;
pub(crate) use heredoc::{strip_heredocs, strip_heredocs_for_security};
use redirect::strip_redirections;
use scan::{is_variable_header, scan_operators};

/// Shell-shape bits recorded alongside every extracted program (#886).
/// Non-exclusive: a single command can set several.
pub const SHAPE_PIPE: u32 = 1 << 0;
pub const SHAPE_REDIRECT: u32 = 1 << 1;
pub const SHAPE_SUBST: u32 = 1 << 2;
pub const SHAPE_SUBSHELL: u32 = 1 << 3;
pub const SHAPE_CONTROL: u32 = 1 << 4;
pub const SHAPE_BACKGROUND: u32 = 1 << 5;
pub const SHAPE_CHAIN: u32 = 1 << 6;

/// Human labels for each shape bit, in bit order.
pub fn shape_labels() -> &'static [(u32, &'static str)] {
    &[
        (SHAPE_PIPE, "pipe"),
        (SHAPE_REDIRECT, "redirect"),
        (SHAPE_SUBST, "substitution"),
        (SHAPE_SUBSHELL, "subshell"),
        (SHAPE_CONTROL, "control_flow"),
        (SHAPE_BACKGROUND, "background"),
        (SHAPE_CHAIN, "chain"),
    ]
}

/// Given the index of a `$` followed by `(`, return the index just past the
/// balanced paren span (`$(...)` or `$((...))`), or `chars.len()` if unbalanced.
fn skip_paren_span(chars: &[char], start: usize) -> usize {
    let mut depth = 0i32;
    let mut i = start + 1;
    while i < chars.len() {
        match chars[i] {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    chars.len()
}

/// Derive `(argv0 basenames, shell-shape bitmask)` from a Shell command string.
/// **COUNTERS ONLY** — arguments never leave this function.
///
/// Heredoc bodies, redirection clauses and `$((...))` arithmetic are stripped
/// (quote-aware) before `split_segments`, because that splitter is
/// security-oriented and would surface their contents as phantom programs
/// (`cmd >& out` -> `out`; `echo $((1+2))` -> `1+2`; a line-initial token of a
/// heredoc body — routinely a secret — as a "program"). The shape mask is
/// computed on the ORIGINAL string. `$(...)` is NOT stripped: an unquoted body
/// remains its own segment and is counted (`echo $(git rev-parse HEAD)` ->
/// `["echo","git"]`); quoted `$(...)`/backticks set `SHAPE_SUBST` only.
/// Duplicates preserved (`git a; git b` -> `["git","git"]`).
pub fn shell_usage_of(cmd: &str) -> (Vec<String>, u32) {
    let mask = scan_operators(cmd);
    let cleaned = strip_redirections(&strip_arithmetic(&strip_heredocs(cmd)));
    let mut programs = Vec::new();
    for (_sep, segment) in split_segments(&cleaned) {
        let trimmed = segment.trim();
        if trimmed.is_empty() || is_variable_header(trimmed) {
            continue;
        }
        let stripped = strip_shell_scaffolding(trimmed);
        let tokens = tokenize(stripped);
        if tokens.is_empty() {
            continue;
        }
        if tokens.len() == 1 && is_env_assignment(&tokens[0]) {
            continue;
        }
        let (command, _args) = effective_command(&tokens);
        // Drop empty / non-command names: whitespace, no alphanumeric at all
        // (e.g. "$", ">", "["), or a bare file-descriptor number ("1", "2").
        if command.is_empty()
            || command.contains(char::is_whitespace)
            || !command.chars().any(|c| c.is_ascii_alphanumeric())
            || command.chars().all(|c| c.is_ascii_digit())
        {
            continue;
        }
        programs.push(command);
    }
    (programs, mask)
}
