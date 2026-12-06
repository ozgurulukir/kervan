//! Quote-aware operator scanner and control-keyword detection (#886).

use super::super::split_segments;
use super::skip_paren_span;
use super::{
    SHAPE_BACKGROUND, SHAPE_CHAIN, SHAPE_CONTROL, SHAPE_PIPE, SHAPE_REDIRECT, SHAPE_SUBSHELL,
    SHAPE_SUBST,
};

const CONTROL_KEYWORDS: &[&str] = &["if", "while", "until", "for", "case", "select"];

fn first_word(s: &str) -> &str {
    s.trim_start()
        .split(char::is_whitespace)
        .next()
        .unwrap_or_default()
}

fn is_control_keyword(s: &str) -> bool {
    CONTROL_KEYWORDS.contains(&first_word(s))
}

pub(super) fn is_variable_header(s: &str) -> bool {
    matches!(first_word(s), "for" | "case" | "select")
}

/// Raw, quote-aware operator scanner producing the shape bitmask. Works on the
/// ORIGINAL string because `split_segments` collapses `&&`/`&` and `||`/`|`.
pub(super) fn scan_operators(cmd: &str) -> u32 {
    let chars: Vec<char> = cmd.chars().collect();
    let mut mask = 0u32;
    let mut quote: Option<char> = None;
    let mut subshell_depth: u32 = 0;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if let Some(q) = quote {
            if c == '\\' && q == '"' {
                i += 2;
                continue;
            }
            if q == '"' && c == '`' {
                mask |= SHAPE_SUBST;
                i += 1;
                continue;
            }
            // Inside double quotes a `$(...)`/`$((...))` still substitutes, but
            // its interior is literal text: set SUBST and skip the whole span
            // without scanning it (mirrors the unquoted arithmetic skip).
            if q == '"' && c == '$' && chars.get(i + 1) == Some(&'(') {
                mask |= SHAPE_SUBST;
                i = skip_paren_span(&chars, i);
                continue;
            }
            if c == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match c {
            '\'' | '"' => {
                quote = Some(c);
                i += 1;
            }
            '\\' => i += 2,
            '`' => {
                mask |= SHAPE_SUBST;
                i += 1;
            }
            '$' if chars.get(i + 1) == Some(&'(') => {
                mask |= SHAPE_SUBST;
                if chars.get(i + 2) == Some(&'(') {
                    i = skip_paren_span(&chars, i);
                } else {
                    i += 2;
                }
            }
            '|' => {
                if chars.get(i + 1) == Some(&'|') {
                    mask |= SHAPE_CHAIN;
                    i += 2;
                } else if chars.get(i + 1) == Some(&'&') {
                    mask |= SHAPE_PIPE;
                    i += 2;
                } else {
                    mask |= SHAPE_PIPE;
                    i += 1;
                }
            }
            '&' => {
                if chars.get(i + 1) == Some(&'&') {
                    mask |= SHAPE_CHAIN;
                    i += 2;
                } else if chars.get(i + 1) == Some(&'>') {
                    mask |= SHAPE_REDIRECT;
                    i += 2;
                } else {
                    mask |= SHAPE_BACKGROUND;
                    i += 1;
                }
            }
            ';' | '\n' => {
                mask |= SHAPE_CHAIN;
                i += 1;
            }
            '>' => {
                mask |= SHAPE_REDIRECT;
                i += 1;
                if chars.get(i) == Some(&'>') || chars.get(i) == Some(&'|') {
                    i += 1;
                } else if chars.get(i) == Some(&'&') {
                    i += 1;
                    while i < chars.len() && chars[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
            '<' => {
                mask |= SHAPE_REDIRECT;
                i += 1;
                if chars.get(i) == Some(&'<') {
                    i += 1;
                } else if chars.get(i) == Some(&'&') {
                    i += 1;
                    while i < chars.len() && chars[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
            '(' => {
                subshell_depth += 1;
                mask |= SHAPE_SUBSHELL;
                i += 1;
            }
            ')' => {
                subshell_depth = subshell_depth.saturating_sub(1);
                i += 1;
            }
            _ => i += 1,
        }
    }
    // CONTROL is a segment-level property: any segment that opens with a
    // control keyword (`for`, `while`, `if`, ...) marks the whole command.
    for (_sep, segment) in split_segments(cmd) {
        if is_control_keyword(&segment) {
            mask |= SHAPE_CONTROL;
            break;
        }
    }
    mask
}
