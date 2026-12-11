//! Format-spec mapping for the mesh_cli sanitize guard (#1046 split):
//! inline capture parsing, Debug-spec detection, capture banning, and
//! Debug-formatted argument ranges.

use std::collections::{HashMap, HashSet};

use super::ranges::*;
use super::scanner::*;

/// Inline captures in a format string: `(expr, spec)` pairs for each
/// `{...}`, split at the first `:` (the format-spec; empty when the
/// capture has none), with `{{`/`}}` escapes skipped. Positional
/// placeholders (`{}`, `{:?}`, `{0}`) are included with an empty or
/// numeric expr — callers mapping specs onto positional arguments
/// need them; capture-banning callers skip them via the root check.
pub(super) fn capture_parts(content: &str) -> Vec<(String, String)> {
    let bytes = content.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'{' && bytes.get(i + 1) == Some(&b'{') {
            i += 2;
            continue;
        }
        if bytes[i] == b'}' && bytes.get(i + 1) == Some(&b'}') {
            i += 2;
            continue;
        }
        if bytes[i] == b'{' {
            let start = i + 1;
            let mut depth = 1i32;
            i += 1;
            while i < bytes.len() {
                match bytes[i] {
                    b'{' => depth += 1,
                    b'}' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            let capture = &content[start..i.min(content.len())];
            let (expr, spec) = match capture.split_once(':') {
                Some((expr, spec)) => (expr.trim(), spec.trim()),
                None => (capture.trim(), ""),
            };
            out.push((expr.to_string(), spec.to_string()));
            i += 1;
            continue;
        }
        i += 1;
    }
    out
}

/// Whether a format-spec selects Debug formatting (`?`, `#?`, `10?`):
/// the type suffix is `?`. Debug escapes control characters, which is
/// what makes the capabilities exemption sound (#1039).
pub(super) fn is_debug_spec(spec: &str) -> bool {
    spec.trim().ends_with('?')
}

pub(super) fn capture_is_banned(
    expr: &str,
    spec: &str,
    banned_words: &HashSet<String>,
    caps_words: &HashSet<String>,
) -> bool {
    let root: String = expr
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    // Non-caps provenance bans at any spec, Debug included: the
    // capabilities exemption must never weaken the alias rule (#1039).
    for token in FIELD_TOKENS {
        if *token == CAPS_FIELD_TOKEN {
            continue;
        }
        let mut from = 0usize;
        while let Some(rel) = expr[from..].find(token) {
            let at = from + rel;
            let after = expr.as_bytes().get(at + token.len());
            if after.is_none_or(|&b| !is_ident(b)) {
                return true;
            }
            from = at + token.len();
        }
    }
    if !root.is_empty() && banned_words.contains(&root) && !caps_words.contains(&root) {
        return true;
    }
    // Capabilities provenance only: banned raw, allowed under Debug.
    if is_debug_spec(spec) {
        return false;
    }
    if expr.contains(CAPS_FIELD_TOKEN) {
        let at = expr.find(CAPS_FIELD_TOKEN).unwrap_or(0);
        let after = expr.as_bytes().get(at + CAPS_FIELD_TOKEN.len());
        if after.is_none_or(|&b| !is_ident(b)) {
            return true;
        }
    }
    !root.is_empty() && caps_words.contains(&root)
}

/// Blanked-code ranges of the positional/named arguments of the print
/// span `[start, end)` that the span's format string Debug-formats
/// (#1039). The format string is the span's first string literal;
/// placeholders map onto arguments by position (`{}`, `{:spec}`),
/// explicit index (`{0:?}`), or name (`{x:?}` with `x = arg`). A
/// non-literal format string yields no ranges (fail-safe: raw caps
/// prints stay banned).
pub(super) fn debug_arg_ranges(
    src: &str,
    code: &[u8],
    start: usize,
    end: usize,
) -> Vec<(usize, usize)> {
    let slice = &src[start..end];
    let spans = non_code_spans(slice);
    let format_span = spans.iter().find(|s| s.is_string);
    let Some(format_span) = format_span else {
        return Vec::new();
    };
    let format_content = slice[format_span.content.0..format_span.content.1].to_string();
    // Absolute offset of the format literal: segments at or before it
    // (the format string itself, plus a `writeln!`/`write!` writer
    // argument) are not positional arguments.
    let format_abs_start = start + format_span.start;
    let parts = capture_parts(&format_content);
    if !parts.iter().any(|(_, spec)| is_debug_spec(spec)) {
        return Vec::new();
    }
    // Placeholder -> is-Debug maps, AND-merged per key: an argument
    // used both raw and Debug (`{0} {0:?}`) is not Debug-only, so a
    // repeated explicit index must never let the last spec win.
    let mut positional_specs: HashMap<usize, bool> = HashMap::new();
    let mut named_specs: HashMap<String, bool> = HashMap::new();
    let mut next_positional = 0usize;
    for (expr, spec) in &parts {
        let debug = is_debug_spec(spec);
        if expr.is_empty() {
            let entry = positional_specs.entry(next_positional).or_insert(debug);
            *entry &= debug;
            next_positional += 1;
        } else if let Ok(idx) = expr.parse::<usize>() {
            let entry = positional_specs.entry(idx).or_insert(debug);
            *entry &= debug;
        } else {
            let entry = named_specs.entry(expr.clone()).or_insert(debug);
            *entry &= debug;
        }
    }
    // Argument segments of the blanked span, split at top-level commas.
    let Some(open_rel) = code[start..end].iter().position(|&b| b == b'(') else {
        return Vec::new();
    };
    let args_lo = start + open_rel + 1;
    let args_hi = end.saturating_sub(1).max(args_lo); // drop the closing ')'
    let mut segments: Vec<(usize, usize)> = Vec::new();
    let (mut paren, mut bracket, mut brace) = (0i32, 0i32, 0i32);
    let mut seg_lo = args_lo;
    let mut i = args_lo;
    while i < args_hi {
        match code[i] {
            b'(' => paren += 1,
            b')' => paren -= 1,
            b'[' => bracket += 1,
            b']' => bracket -= 1,
            b'{' => brace += 1,
            b'}' => brace -= 1,
            b',' if paren == 0 && bracket == 0 && brace == 0 => {
                segments.push((seg_lo, i));
                seg_lo = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    segments.push((seg_lo, args_hi));

    let mut ranges = Vec::new();
    let mut positional_index = 0usize;
    for &(lo, hi) in segments.iter() {
        if lo <= format_abs_start {
            continue; // format string (and any `writeln!` writer before it)
        }
        // Named argument? `name = expr` at the segment's top level.
        let text = String::from_utf8_lossy(&code[lo..hi]).into_owned();
        let named = text.split_once('=').and_then(|(lhs, rhs)| {
            let name = lhs.trim();
            let rhs = rhs.trim_start();
            if !name.is_empty()
                && name.chars().all(|c| c.is_alphanumeric() || c == '_')
                && !rhs.starts_with('=')
            {
                Some(name.to_string())
            } else {
                None
            }
        });
        let debug = match &named {
            Some(name) => named_specs.get(name).copied().unwrap_or(false),
            None => {
                let debug = positional_specs
                    .get(&positional_index)
                    .copied()
                    .unwrap_or(false);
                positional_index += 1;
                debug
            }
        };
        if debug {
            ranges.push((lo, hi));
        }
    }
    ranges
}
