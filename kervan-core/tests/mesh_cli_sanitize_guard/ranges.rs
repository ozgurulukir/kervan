//! Token tables and range helpers for the mesh_cli sanitize guard
//! (#1046 split): banned-token tables, balanced-delimiter scans,
//! sanitizer ranges, and the banned-mention predicate.

use std::collections::HashSet;

use super::scanner::is_ident;

pub(super) fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Index just past the `)` balancing the `(` at `open`, if balanced.
pub(super) fn balanced_end(code: &[u8], open: usize) -> Option<usize> {
    balanced_delim_end(code, open, b'(', b')')
}

/// Index just past the `}` balancing the `{` at `open`, if balanced.
pub(super) fn balanced_brace_end(code: &[u8], open: usize) -> Option<usize> {
    balanced_delim_end(code, open, b'{', b'}')
}

pub(super) fn balanced_delim_end(
    code: &[u8],
    open: usize,
    open_b: u8,
    close_b: u8,
) -> Option<usize> {
    let mut depth = 0i32;
    let mut i = open;
    while i < code.len() {
        match code[i] {
            b if b == open_b => depth += 1,
            b if b == close_b => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

pub(super) fn word_at(code: &[u8], at: usize, token: &[u8]) -> bool {
    code[at..].starts_with(token)
        && (at == 0 || !is_ident(code[at - 1]))
        && code.get(at + token.len()).is_none_or(|&b| !is_ident(b))
}

pub(super) fn line_of(src: &str, at: usize) -> usize {
    src[..at].bytes().filter(|&b| b == b'\n').count() + 1
}

pub(super) const PRINT_MACROS: &[&str] = &[
    "println!",
    "eprintln!",
    "print!",
    "eprint!",
    "writeln!",
    "write!",
    "format!",
];
pub(super) const SANITIZERS: &[&str] = &["sanitize_alias(", "sanitize_detail("];
/// Field accesses that must only appear inside a sanitizer call.
pub(super) const FIELD_TOKENS: &[&str] = &[".alias", ".detail", ".fingerprint", ".capabilities"];
/// Bare variables holding peer/operator-controlled display text, and
/// the daemon/transport error-text carriers `msg`/`note` (#1021:
/// daemon rejection frames and offline notes embed peer-influenced
/// strings, so they are display-banned exactly like aliases).
/// `capabilities` is display-banned too, but format-aware (#1039):
/// Debug-formatted occurrences are exempt (see module docs).
pub(super) const WORD_TOKENS: &[&str] = &[
    "reachable_endpoint",
    "endpoint",
    "target",
    "alias",
    "msg",
    "note",
    "capabilities",
];
/// The format-aware capabilities tokens (#1039): occurrences of these
/// (and of names derived from them) are exempt inside Debug-formatted
/// positional arguments and Debug captures, banned everywhere else.
pub(super) const CAPS_FIELD_TOKEN: &str = ".capabilities";
pub(super) const CAPS_WORD_TOKEN: &str = "capabilities";
pub(super) const CAPS_FIELD_TOKENS: &[&str] = &[CAPS_FIELD_TOKEN];
/// Field tokens minus the caps token: seeds the non-caps provenance
/// derivation that strips dual-derived names from the caps exemption
/// (a name tracing to both `.alias` and `.capabilities` must stay
/// banned under `{:?}`, exactly like a direct alias).
pub(super) const NON_CAPS_FIELD_TOKENS: &[&str] = &[".alias", ".detail", ".fingerprint"];
/// Error variables banned at print spans only, not as derivation
/// seeds: `e` is the conventional name for every error in the file,
/// so seeding derivation with it would taint any `let` whose
/// right-hand side merely mentions an error. At a print/format span
/// itself, a bare `e` (positional or captured) must be sanitized —
/// that is the #1021 print-site class.
pub(super) const PRINT_ERROR_WORDS: &[&str] = &["e"];

/// Fragility bound: how far past a `let`'s `=` the right-hand-side
/// scan may reach. Real `let` statements in `mesh_cli` terminate well
/// within this; the cap only stops a malformed/unterminated binding
/// from scanning to end-of-file and tainting unrelated names.
pub(super) const MAX_LET_RHS_SCAN_BYTES: usize = 4000;
/// Fragility bound: how far back from a `.map(`/`.and_then(`/
/// `.filter_map(` call the receiver scan may reach looking for the
/// last statement boundary. Receivers in `mesh_cli` are single
/// expressions on one logical statement; 300 bytes covers every
/// current receiver with headroom while bounding false taint from a
/// banned token in a preceding statement.
pub(super) const RECEIVER_WINDOW_BYTES: usize = 300;
/// Fragility bound: derivation fixpoint passes. Each pass propagates
/// banned-ness one `let`/closure hop; the longest real chain in
/// `mesh_cli` is two hops, so five passes converge with margin while
/// keeping a pathological file from looping the scan.
pub(super) const MAX_DERIVATION_PASSES: usize = 5;

/// File-wide `[start, end)` ranges of `sanitize_alias(...)` /
/// `sanitize_detail(...)` calls in blanked code. A banned token inside
/// any of these is sanitized by construction, wherever it sits.
pub(super) fn sanitizer_ranges(code: &[u8]) -> Vec<(usize, usize)> {
    let text = String::from_utf8_lossy(code);
    let mut ranges = Vec::new();
    for sanitizer in SANITIZERS {
        let mut from = 0usize;
        while let Some(rel) = text[from..].find(sanitizer) {
            let start = from + rel;
            from = start + sanitizer.len();
            if start > 0 && is_ident(code[start - 1]) {
                continue;
            }
            let open = start + sanitizer.len() - 1;
            if let Some(end) = balanced_end(code, open) {
                ranges.push((start, end));
            }
        }
    }
    ranges
}

pub(super) fn is_exempt(ranges: &[(usize, usize)], at: usize) -> bool {
    ranges.iter().any(|&(s, e)| at >= s && at < e)
}

/// Does `code[range]` mention a banned token outside `exempt` ranges?
/// `banned_words` starts as WORD_TOKENS and grows with derived names.
/// `exempt` carries sanitizer call ranges and, during let-derivation,
/// receiver windows of derived-param closures (a banned receiver feeding
/// `.map(|ep| sanitize_detail(ep))` does not taint the assigned value).
/// `field_tokens` scopes the field check (all tokens for the main
/// derivation, capabilities-only for caps provenance). Occurrences of
/// the capabilities field token / caps words inside `caps_debug_exempt`
/// (Debug-formatted arguments of the enclosing print span, #1039) do
/// not count; every other token counts even there.
#[allow(clippy::too_many_arguments)]
pub(super) fn contains_banned(
    code: &[u8],
    range: (usize, usize),
    banned_words: &HashSet<String>,
    field_tokens: &[&str],
    exempt: &[(usize, usize)],
    caps_words: &HashSet<String>,
    caps_debug_exempt: &[(usize, usize)],
) -> bool {
    let (lo, hi) = range;
    let slice = &code[lo..hi];
    for token in field_tokens {
        let mut from = 0usize;
        while let Some(rel) = find_subslice(&slice[from..], token.as_bytes()) {
            let at = lo + from + rel;
            let after = code.get(at + token.len());
            let caps_exempt = *token == CAPS_FIELD_TOKEN && is_exempt(caps_debug_exempt, at);
            if after.is_none_or(|&b| !is_ident(b)) && !is_exempt(exempt, at) && !caps_exempt {
                return true;
            }
            from += rel + token.len();
        }
    }
    for word in banned_words {
        let caps_exempt_word = caps_words.contains(word);
        for at in lo..hi {
            if word_at(code, at, word.as_bytes())
                && !is_exempt(exempt, at)
                && !(caps_exempt_word && is_exempt(caps_debug_exempt, at))
            {
                return true;
            }
        }
    }
    false
}
