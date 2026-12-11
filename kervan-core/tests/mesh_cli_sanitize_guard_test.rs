//! Source guard for `mesh_cli` display sanitization (#1012).
//!
//! The alias predicate itself is unit-tested (`beacon_diagnostics_tests`),
//! but nothing failed when a `println!` printed a raw peer alias — the
//! wiring was unpinned. This guard scans `src/mesh_cli.rs` production
//! code and fails if any `println!`/`print!`/`eprintln!`/`eprint!`/
//! `writeln!`/`write!`/`format!` span mentions a peer-controlled display
//! token outside a `sanitize_alias(...)`/`sanitize_detail(...)` call:
//!
//! - in blanked code (comments and literal contents removed): the field
//!   accesses `.alias`/`.detail`/`.fingerprint`, the variables
//!   `target`/`endpoint`/`reachable_endpoint`/`alias`, and the
//!   error-text carriers `msg`/`note` (plus `e` at print spans only,
//!   see `PRINT_ERROR_WORDS`), plus names derived from them by `let`
//!   bindings or closure parameters (`let ab = &p.alias`,
//!   `.map(|ep| ...)` over `reachable_endpoint`);
//! - in inline format captures (`{endpoint}`, `{p.alias}`, `{msg}`),
//!   which live inside string literals: captures cannot call
//!   sanitizers, so any banned root or field in a capture is raw by
//!   construction.
//!
//! Sanitizer ranges are computed file-wide, so wrapping a whole
//! `format!` in `sanitize_detail(...)` exempts its contents. Scope is
//! deliberately the print/format macros only: matching, storage, and
//! RPC payloads must keep the raw values (the #999 invariant sanitizes
//! at record/display sites, never at rest), and `{:?}` Debug prints
//! escape control characters themselves.
//!
//! `capabilities` is the one format-aware token (#1039): peer-advertised
//! capability strings reach the scan display, where the current site
//! prints them with `{:?}` — Debug escapes controls, so that spelling
//! is safe and stays allowed. A raw `{}` printing (positional,
//! capture, or through a derived name) is banned. The exemption is
//! token-specific: an alias under `{:?}` still flags, so this guard
//! never weakens the alias rule. Provenance is tracked per scope —
//! names derived from `.capabilities`/`capabilities` form the
//! caps-word set whose Debug-formatted occurrences are exempt.
//!
//! `node_urn` prints at identity/status/pending sites are deliberately
//! not banned (#1020): verified discovery beacons now bind `node_urn`
//! to `node_id` in `verify_beacon_detailed`, the Noise handshake
//! derives the URN from the presented key, and daemon status values
//! come from those verified/pinned records — so a raw URN there is a
//! verified identifier, not unsigned peer text. The scan display site
//! keeps `sanitize_detail(...)` as defense in depth regardless.
//!
//! Known non-goals (the guard is a heuristic, not a dataflow proof):
//! values reaching a print span via struct destructuring, `match`/
//! `if let` arms, function returns, iterator adapters over banned
//! receivers, `push_str` mutation, macro-wrapped `println!`, or
//! `write_all(bytes)` are not tracked. Derived names are scoped per
//! function (#1022): a name derived in one function does not taint a
//! same-named variable in another. Single-character derived names are
//! banned at print spans only (like `e`, #1029): collected per function
//! when derived from a banned source, but never seeds for further
//! derivation, so a chain through a 1-char name
//! (`let a = &p.alias; let ab = a;`) remains a documented non-goal and
//! a 1-char name later reused unrelatedly in the same function flags
//! at prints (fail-safe: sanitize or rename).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;

fn is_ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn blank_range(out: &mut [u8], start: usize, end: usize) {
    for slot in &mut out[start..end] {
        if *slot != b'\n' {
            *slot = b' ';
        }
    }
}

/// One non-code span (comment or literal) found by the unified scanner.
/// `content` is the interior byte range: for string/raw-string literals
/// the text between the quotes; for comments and char literals the
/// interior is recorded but unused by consumers.
struct NonCodeSpan {
    start: usize,
    end: usize,
    content: (usize, usize),
    is_string: bool,
}

/// Unified lexical scanner (#1022): walks the source once and reports
/// every comment, string/raw-string literal, and char literal. Both
/// `blank_non_code` (blanking) and `string_contents` (capture
/// inspection) consume this single parse, so the two views of the file
/// can never drift apart the way the duplicated hand scanners could.
fn non_code_spans(src: &str) -> Vec<NonCodeSpan> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut spans = Vec::new();
    let mut i = 0usize;
    while i < len {
        let b = bytes[i];
        // Line comment.
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            let start = i;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            spans.push(NonCodeSpan {
                start,
                end: i,
                content: (start, i),
                is_string: false,
            });
            continue;
        }
        // Block comment (nested).
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let start = i;
            let mut depth = 0usize;
            while i < len {
                if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            spans.push(NonCodeSpan {
                start,
                end: i,
                content: (start, i),
                is_string: false,
            });
            continue;
        }
        // Raw string: r"..." / r#"..."# (also br#"..."# via the b).
        if b == b'r'
            && (i == 0
                || !is_ident(bytes[i - 1])
                || (bytes[i - 1] == b'b' && (i < 2 || !is_ident(bytes[i - 2]))))
        {
            let mut j = i + 1;
            let mut hashes = 0usize;
            while j < len && bytes[j] == b'#' {
                hashes += 1;
                j += 1;
            }
            if j < len && bytes[j] == b'"' {
                let start = i;
                let content_start = j + 1;
                i = content_start;
                let mut content_end = len;
                while i < len {
                    if bytes[i] == b'"' && bytes[i + 1..].iter().take(hashes).all(|&c| c == b'#') {
                        content_end = i;
                        i += 1 + hashes;
                        break;
                    }
                    i += 1;
                }
                spans.push(NonCodeSpan {
                    start,
                    end: i,
                    content: (content_start, content_end),
                    is_string: true,
                });
                continue;
            }
        }
        // String literal.
        if b == b'"' {
            let start = i;
            let content_start = i + 1;
            i += 1;
            let mut content_end = len;
            while i < len {
                if bytes[i] == b'\\' {
                    i += 2;
                } else if bytes[i] == b'"' {
                    content_end = i;
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            spans.push(NonCodeSpan {
                start,
                end: i,
                content: (content_start, content_end),
                is_string: true,
            });
            continue;
        }
        // Char literal (vs lifetime): '\x' escape form, or exactly one
        // character between quotes.
        if b == b'\''
            && i + 1 < len
            && (bytes[i + 1] == b'\\'
                || (bytes[i + 1] != b'\'' && i + 2 < len && bytes[i + 2] == b'\''))
        {
            let start = i;
            let content_start = i + 1;
            i += 1;
            let mut content_end = len;
            while i < len {
                if bytes[i] == b'\\' {
                    i += 2;
                } else if bytes[i] == b'\'' {
                    content_end = i;
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            spans.push(NonCodeSpan {
                start,
                end: i,
                content: (content_start, content_end),
                is_string: false,
            });
            continue;
        }
        i += 1;
    }
    spans
}

/// Replace comments, string/raw-string/char literal contents, and
/// `#[cfg(test)]` items with spaces (newlines preserved), so the token
/// scans below see production code only.
fn blank_non_code(src: &str) -> Vec<u8> {
    let mut out = src.as_bytes().to_vec();
    for span in non_code_spans(src) {
        blank_range(&mut out, span.start, span.end);
    }
    blank_cfg_test_items(&mut out);
    out
}

/// String-literal contents in a source slice (comments and char
/// literals skipped). Used to inspect inline format captures, which
/// blanking erases.
fn string_contents(src: &str) -> Vec<String> {
    non_code_spans(src)
        .iter()
        .filter(|s| s.is_string)
        .map(|s| src[s.content.0..s.content.1].to_string())
        .collect()
}

/// Blank each `#[cfg(test)]` item: through its balanced `{}` block, or
/// through the terminating `;` for path-style module declarations.
fn blank_cfg_test_items(out: &mut [u8]) {
    let needle = b"#[cfg(test)]";
    let mut search_from = 0usize;
    while let Some(rel) = find_subslice(&out[search_from..], needle) {
        let start = search_from + rel;
        let mut i = start + needle.len();
        let mut depth = 0i32;
        let mut end = out.len();
        let mut saw_brace = false;
        while i < out.len() {
            match out[i] {
                b'{' => {
                    saw_brace = true;
                    depth += 1;
                }
                b'}' => {
                    depth -= 1;
                    if saw_brace && depth == 0 {
                        end = i + 1;
                        break;
                    }
                }
                b';' if !saw_brace && depth == 0 => {
                    end = i + 1;
                    break;
                }
                _ => {}
            }
            i += 1;
        }
        blank_range(out, start, end);
        search_from = end;
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Index just past the `)` balancing the `(` at `open`, if balanced.
fn balanced_end(code: &[u8], open: usize) -> Option<usize> {
    balanced_delim_end(code, open, b'(', b')')
}

/// Index just past the `}` balancing the `{` at `open`, if balanced.
fn balanced_brace_end(code: &[u8], open: usize) -> Option<usize> {
    balanced_delim_end(code, open, b'{', b'}')
}

fn balanced_delim_end(code: &[u8], open: usize, open_b: u8, close_b: u8) -> Option<usize> {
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

fn word_at(code: &[u8], at: usize, token: &[u8]) -> bool {
    code[at..].starts_with(token)
        && (at == 0 || !is_ident(code[at - 1]))
        && code.get(at + token.len()).is_none_or(|&b| !is_ident(b))
}

fn line_of(src: &str, at: usize) -> usize {
    src[..at].bytes().filter(|&b| b == b'\n').count() + 1
}

const PRINT_MACROS: &[&str] = &[
    "println!",
    "eprintln!",
    "print!",
    "eprint!",
    "writeln!",
    "write!",
    "format!",
];
const SANITIZERS: &[&str] = &["sanitize_alias(", "sanitize_detail("];
/// Field accesses that must only appear inside a sanitizer call.
const FIELD_TOKENS: &[&str] = &[".alias", ".detail", ".fingerprint", ".capabilities"];
/// Bare variables holding peer/operator-controlled display text, and
/// the daemon/transport error-text carriers `msg`/`note` (#1021:
/// daemon rejection frames and offline notes embed peer-influenced
/// strings, so they are display-banned exactly like aliases).
/// `capabilities` is display-banned too, but format-aware (#1039):
/// Debug-formatted occurrences are exempt (see module docs).
const WORD_TOKENS: &[&str] = &[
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
const CAPS_FIELD_TOKEN: &str = ".capabilities";
const CAPS_WORD_TOKEN: &str = "capabilities";
const CAPS_FIELD_TOKENS: &[&str] = &[CAPS_FIELD_TOKEN];
/// Field tokens minus the caps token: seeds the non-caps provenance
/// derivation that strips dual-derived names from the caps exemption
/// (a name tracing to both `.alias` and `.capabilities` must stay
/// banned under `{:?}`, exactly like a direct alias).
const NON_CAPS_FIELD_TOKENS: &[&str] = &[".alias", ".detail", ".fingerprint"];
/// Error variables banned at print spans only, not as derivation
/// seeds: `e` is the conventional name for every error in the file,
/// so seeding derivation with it would taint any `let` whose
/// right-hand side merely mentions an error. At a print/format span
/// itself, a bare `e` (positional or captured) must be sanitized —
/// that is the #1021 print-site class.
const PRINT_ERROR_WORDS: &[&str] = &["e"];

/// Fragility bound: how far past a `let`'s `=` the right-hand-side
/// scan may reach. Real `let` statements in `mesh_cli` terminate well
/// within this; the cap only stops a malformed/unterminated binding
/// from scanning to end-of-file and tainting unrelated names.
const MAX_LET_RHS_SCAN_BYTES: usize = 4000;
/// Fragility bound: how far back from a `.map(`/`.and_then(`/
/// `.filter_map(` call the receiver scan may reach looking for the
/// last statement boundary. Receivers in `mesh_cli` are single
/// expressions on one logical statement; 300 bytes covers every
/// current receiver with headroom while bounding false taint from a
/// banned token in a preceding statement.
const RECEIVER_WINDOW_BYTES: usize = 300;
/// Fragility bound: derivation fixpoint passes. Each pass propagates
/// banned-ness one `let`/closure hop; the longest real chain in
/// `mesh_cli` is two hops, so five passes converge with margin while
/// keeping a pathological file from looping the scan.
const MAX_DERIVATION_PASSES: usize = 5;

/// File-wide `[start, end)` ranges of `sanitize_alias(...)` /
/// `sanitize_detail(...)` calls in blanked code. A banned token inside
/// any of these is sanitized by construction, wherever it sits.
fn sanitizer_ranges(code: &[u8]) -> Vec<(usize, usize)> {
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

fn is_exempt(ranges: &[(usize, usize)], at: usize) -> bool {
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
fn contains_banned(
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

/// End of the `let` statement whose `=` is at `eq`: the first `;` at
/// bracket depth zero (closure bodies keep their `;`s inside braces),
/// capped at `limit` and at `MAX_LET_RHS_SCAN_BYTES` past `eq`.
fn let_rhs_end(code: &[u8], eq: usize, limit: usize) -> usize {
    let (mut paren, mut bracket, mut brace) = (0i32, 0i32, 0i32);
    let mut i = eq + 1;
    let cap = (eq + MAX_LET_RHS_SCAN_BYTES).min(limit);
    while i < code.len() && i < cap {
        match code[i] {
            b'(' => paren += 1,
            b')' => paren -= 1,
            b'[' => bracket += 1,
            b']' => bracket -= 1,
            b'{' => brace += 1,
            b'}' => {
                if brace == 0 {
                    return i;
                }
                brace -= 1;
            }
            b';' if paren == 0 && bracket == 0 && brace == 0 => return i,
            _ => {}
        }
        i += 1;
    }
    i.min(code.len())
}

/// Whether a derived name may seed further derivation (#1022):
/// single-character names never seed (they collide across unrelated
/// bindings — `let a = &p.alias` must not taint every later `|a|` or
/// `let b = a` chain in the function), and every real tainted flow in
/// `mesh_cli` uses a longer name (`ep`, `note`, ...).
fn is_derivable_name(name: &str) -> bool {
    name.len() >= 2
}

/// Whether a derived name is banned at print spans only (#1029):
/// single-character names (except `_`) derived from a banned source
/// flag when printed, exactly like the `e` in `PRINT_ERROR_WORDS`,
/// but they do not propagate derivation to other names.
fn is_print_only_name(name: &str) -> bool {
    name.len() == 1 && name != "_"
}

/// Single-ident closure parameters of `.map(`/`.and_then(`/
/// `.filter_map(` calls whose receiver mentions a banned token,
/// restricted to `scope`. Returns true if the banned set grew;
/// receiver windows of newly derived parameters are appended to
/// `masks` (absolute offsets).
fn derive_closure_params(
    code: &[u8],
    scope: (usize, usize),
    exempt: &[(usize, usize)],
    banned_words: &mut HashSet<String>,
    print_only_words: &mut HashSet<String>,
    masks: &mut Vec<(usize, usize)>,
    field_tokens: &[&str],
) -> bool {
    let text = String::from_utf8_lossy(&code[scope.0..scope.1]).into_owned();
    let mut grew = false;
    for combinator in [".map(", ".and_then(", ".filter_map("] {
        let mut from = 0usize;
        while let Some(rel) = text[from..].find(combinator) {
            let at = scope.0 + from + rel;
            from += rel + combinator.len();
            let mut j = at + combinator.len();
            while j < scope.1 && code[j].is_ascii_whitespace() {
                j += 1;
            }
            if code.get(j) != Some(&b'|') {
                continue;
            }
            let name_start = j + 1;
            let mut k = name_start;
            while k < code.len() && is_ident(code[k]) {
                k += 1;
            }
            if k == name_start || code.get(k) != Some(&b'|') {
                continue;
            }
            let name = String::from_utf8_lossy(&code[name_start..k]).into_owned();
            if (!is_derivable_name(&name) && !is_print_only_name(&name))
                || banned_words.contains(&name)
                || print_only_words.contains(&name)
            {
                continue;
            }
            // Receiver window: back to the last statement boundary,
            // never before the enclosing function (#1022 scoping).
            let lo = at.saturating_sub(RECEIVER_WINDOW_BYTES).max(scope.0);
            let win_start = (lo..at)
                .rev()
                .find(|&p| matches!(code[p], b';' | b'{' | b'}'))
                .map_or(lo, |p| p + 1);
            if contains_banned(
                code,
                (win_start, at),
                banned_words,
                field_tokens,
                exempt,
                &HashSet::new(),
                &[],
            ) {
                if is_derivable_name(&name) {
                    banned_words.insert(name);
                    // Mask through the closing `|` too: the parameter
                    // declaration itself must not taint an enclosing
                    // `let` (its uses in the body still count).
                    masks.push((win_start, k + 1));
                } else {
                    // Print-only (1-char) names do not mask: the mask
                    // would also hide the receiver's banned token from
                    // an enclosing `let` (`let ep =
                    // p.endpoint.map(|a| …)`), suppressing derivation
                    // the guard previously caught. The 1-char name
                    // itself never seeds derivation, so leaving the
                    // receiver visible cannot taint via the parameter
                    // declaration — only via the receiver, as intended.
                    print_only_words.insert(name);
                }
                grew = true;
            }
        }
    }
    grew
}

/// `let <name> = <rhs>;` bindings within `scope` whose right-hand side
/// mentions a banned token (outside sanitizer ranges and masked
/// receiver windows). Returns true if the banned set grew.
fn derive_let_bindings(
    code: &[u8],
    scope: (usize, usize),
    masked_exempt: &[(usize, usize)],
    banned_words: &mut HashSet<String>,
    print_only_words: &mut HashSet<String>,
    field_tokens: &[&str],
) -> bool {
    let text = String::from_utf8_lossy(&code[scope.0..scope.1]).into_owned();
    let mut grew = false;
    let mut from = 0usize;
    while let Some(rel) = text[from..].find("let ") {
        let at = scope.0 + from + rel;
        from += rel + 4;
        if at > 0 && is_ident(code[at - 1]) {
            continue;
        }
        let mut j = at + 4;
        while j < scope.1 && code[j].is_ascii_whitespace() {
            j += 1;
        }
        if text[j - scope.0..].starts_with("mut ") {
            j += 4;
        }
        let name_start = j;
        while j < code.len() && is_ident(code[j]) {
            j += 1;
        }
        if j == name_start {
            continue;
        }
        let name = String::from_utf8_lossy(&code[name_start..j]).into_owned();
        let mut k = j;
        while k < scope.1 && code[k].is_ascii_whitespace() {
            k += 1;
        }
        if code.get(k) != Some(&b'=')
            || (!is_derivable_name(&name) && !is_print_only_name(&name))
            || banned_words.contains(&name)
            || print_only_words.contains(&name)
        {
            continue;
        }
        let end = let_rhs_end(code, k, scope.1);
        if contains_banned(
            code,
            (k + 1, end),
            banned_words,
            field_tokens,
            masked_exempt,
            &HashSet::new(),
            &[],
        ) {
            if is_derivable_name(&name) {
                banned_words.insert(name);
            } else {
                print_only_words.insert(name);
            }
            grew = true;
        }
    }
    grew
}

/// Top-level function body ranges `[start, end)` in blanked code:
/// from each `fn` keyword to just past its body's closing brace.
/// Nested items are skipped (the outer range already covers them);
/// `mesh_cli` has no nested `fn` items in production code.
fn function_ranges(code: &[u8]) -> Vec<(usize, usize)> {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut i = 0usize;
    while i < code.len() {
        if word_at(code, i, b"fn") && !ranges.iter().any(|&(s, e)| i >= s && i < e) {
            if let Some(open) = (i..code.len()).find(|&p| code[p] == b'{') {
                if let Some(end) = balanced_brace_end(code, open) {
                    ranges.push((i, end));
                    i = end;
                    continue;
                }
            }
        }
        i += 1;
    }
    ranges
}

/// Per-scope banned sets: `(banned, print_only, caps, caps_print_only)`.
type ScopeBannedSets = (
    HashSet<String>,
    HashSet<String>,
    HashSet<String>,
    HashSet<String>,
);

/// Banned names for one scope: WORD_TOKENS plus names derived within
/// that scope only (#1022). Closures derive first in each pass so
/// their receiver windows mask let-derivation (a banned receiver
/// feeding `.map(|ep| sanitize_detail(ep))` must not taint the
/// assigned value). Iterated to a fixpoint so chains
/// (`let ab = &p.alias; let cd = ab;`) resolve within the function.
/// Also returns the caps-provenance sets (#1039): names derived from
/// `.capabilities`/`capabilities` only, whose Debug-formatted print
/// occurrences are exempt. The caps derivation reuses the same helpers
/// scoped to the capabilities field token, so a name derived from both
/// an alias and capabilities lands in both sets — at a print span the
/// non-caps (alias) provenance still bans it under `{:?}`.
fn derived_banned_names_in_scope(
    code: &[u8],
    exempt: &[(usize, usize)],
    scope: (usize, usize),
) -> ScopeBannedSets {
    let mut banned_words: HashSet<String> = WORD_TOKENS.iter().map(|s| s.to_string()).collect();
    // 1-char derived names (#1029): enforced at print spans only, never
    // consulted by derivation, so chains through them stay untracked.
    let mut print_only_words: HashSet<String> = HashSet::new();
    let mut masks: Vec<(usize, usize)> = Vec::new();
    for _ in 0..MAX_DERIVATION_PASSES {
        let grew_closure = derive_closure_params(
            code,
            scope,
            exempt,
            &mut banned_words,
            &mut print_only_words,
            &mut masks,
            FIELD_TOKENS,
        );
        let mut masked: Vec<(usize, usize)> = exempt.to_vec();
        masked.extend_from_slice(&masks);
        let grew_let = derive_let_bindings(
            code,
            scope,
            &masked,
            &mut banned_words,
            &mut print_only_words,
            FIELD_TOKENS,
        );
        if !grew_closure && !grew_let {
            break;
        }
    }
    let (mut caps_words, mut caps_print_only) = derived_names_in_scope(
        code,
        exempt,
        scope,
        HashSet::from([CAPS_WORD_TOKEN.to_string()]),
        CAPS_FIELD_TOKENS,
    );
    // Dual provenance (#1039 review): a name derived from both a
    // non-caps token and `.capabilities` lands in both sets, and the
    // caps exemption keys on caps membership alone — so strip every
    // non-caps-derived name from the exemption sets. Pure caps names
    // never enter the non-caps derivation (its seeds and field tokens
    // exclude the caps token), so their Debug exemption is untouched.
    let (non_caps_words, non_caps_print_only) = derived_names_in_scope(
        code,
        exempt,
        scope,
        WORD_TOKENS
            .iter()
            .filter(|t| **t != CAPS_WORD_TOKEN)
            .map(|s| s.to_string())
            .collect(),
        NON_CAPS_FIELD_TOKENS,
    );
    caps_words.retain(|w| !non_caps_words.contains(w));
    caps_print_only.retain(|w| !non_caps_words.contains(w) && !non_caps_print_only.contains(w));
    (banned_words, print_only_words, caps_words, caps_print_only)
}

/// Provenance names for one scope under one token family (#1039):
/// seeded with `seed_words`, grown by the same let/closure derivation
/// used for the main banned set but scoped to `field_tokens`, so only
/// names whose value traces to that family land here. Called for the
/// caps family (seed `capabilities`, token `.capabilities`) and for
/// the non-caps family (all other seeds/tokens), whose result strips
/// dual-derived names from the caps Debug exemption.
fn derived_names_in_scope(
    code: &[u8],
    exempt: &[(usize, usize)],
    scope: (usize, usize),
    seed_words: HashSet<String>,
    field_tokens: &[&str],
) -> (HashSet<String>, HashSet<String>) {
    let mut words: HashSet<String> = seed_words;
    let mut print_only: HashSet<String> = HashSet::new();
    let mut masks: Vec<(usize, usize)> = Vec::new();
    for _ in 0..MAX_DERIVATION_PASSES {
        let grew_closure = derive_closure_params(
            code,
            scope,
            exempt,
            &mut words,
            &mut print_only,
            &mut masks,
            field_tokens,
        );
        let mut masked: Vec<(usize, usize)> = exempt.to_vec();
        masked.extend_from_slice(&masks);
        let grew_let = derive_let_bindings(
            code,
            scope,
            &masked,
            &mut words,
            &mut print_only,
            field_tokens,
        );
        if !grew_closure && !grew_let {
            break;
        }
    }
    (words, print_only)
}

/// Inline captures in a format string: `(expr, spec)` pairs for each
/// `{...}`, split at the first `:` (the format-spec; empty when the
/// capture has none), with `{{`/`}}` escapes skipped. Positional
/// placeholders (`{}`, `{:?}`, `{0}`) are included with an empty or
/// numeric expr — callers mapping specs onto positional arguments
/// need them; capture-banning callers skip them via the root check.
fn capture_parts(content: &str) -> Vec<(String, String)> {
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
fn is_debug_spec(spec: &str) -> bool {
    spec.trim().ends_with('?')
}

fn capture_is_banned(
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
fn debug_arg_ranges(src: &str, code: &[u8], start: usize, end: usize) -> Vec<(usize, usize)> {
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

/// Outcome of one guard pass over a source text.
struct GuardOutcome {
    violations: Vec<String>,
    spans_checked: usize,
    alias_sites: usize,
    detail_sites: usize,
}

/// The guard core over an in-memory source (#1022: extracted from the
/// file-reading test so synthetic sources can pin scanner and scoping
/// behavior directly). `display` prefixes violation locations.
fn guard_violations(src: &str, display: &str) -> GuardOutcome {
    let code = blank_non_code(src);
    let code_str = String::from_utf8_lossy(&code).into_owned();
    let alias_sites = code_str.matches("sanitize_alias(").count();
    let detail_sites = code_str.matches("sanitize_detail(").count();

    let exempt = sanitizer_ranges(&code);
    let scopes = function_ranges(&code);
    // Per-scope banned sets, computed lazily and cached by scope index
    // (`None` = outside any function: base tokens only, no derivation).
    // The second pair is the caps-provenance sets (#1039).
    let mut scope_cache: HashMap<Option<usize>, ScopeBannedSets> = HashMap::new();

    let mut violations: Vec<String> = Vec::new();
    let mut spans_checked = 0usize;
    for macro_name in PRINT_MACROS {
        let mut from = 0usize;
        while let Some(rel) = code_str[from..].find(macro_name) {
            let start = from + rel;
            from = start + macro_name.len();
            if start > 0 && is_ident(code[start - 1]) {
                continue;
            }
            let mut open = start + macro_name.len();
            while open < code.len() && code[open].is_ascii_whitespace() {
                open += 1;
            }
            if code.get(open) != Some(&b'(') {
                continue;
            }
            let Some(end) = balanced_end(&code, open) else {
                continue;
            };
            spans_checked += 1;
            let line = line_of(src, start);

            // Print-span banned set: scope-derived names plus the
            // print-only error words (#1021).
            let scope_idx = scopes.iter().position(|&(s, e)| start >= s && start < e);
            let (seed_words, print_only_words, seed_caps, caps_print_only) = scope_cache
                .entry(scope_idx)
                .or_insert_with(|| match scope_idx {
                    Some(idx) => derived_banned_names_in_scope(&code, &exempt, scopes[idx]),
                    None => (
                        WORD_TOKENS.iter().map(|s| s.to_string()).collect(),
                        HashSet::new(),
                        HashSet::from([CAPS_WORD_TOKEN.to_string()]),
                        HashSet::new(),
                    ),
                })
                .clone();
            let mut banned_words = seed_words;
            banned_words.extend(print_only_words);
            banned_words.extend(PRINT_ERROR_WORDS.iter().map(|s| s.to_string()));
            let mut caps_words = seed_caps;
            caps_words.extend(caps_print_only);
            // Debug-formatted arguments of this span (#1039): caps
            // occurrences there are exempt; all other tokens still ban.
            let caps_debug = debug_arg_ranges(src, &code, start, end);

            // Positional arguments, in blanked code.
            if contains_banned(
                &code,
                (start, end),
                &banned_words,
                FIELD_TOKENS,
                &exempt,
                &caps_words,
                &caps_debug,
            ) {
                // Find the offending token for the report.
                let slice = &code[start..end];
                let mut what = String::new();
                'outer: for token in FIELD_TOKENS {
                    if let Some(rel) = find_subslice(slice, token.as_bytes()) {
                        let at = start + rel;
                        let caps_exempt = *token == CAPS_FIELD_TOKEN && is_exempt(&caps_debug, at);
                        if !is_exempt(&exempt, at) && !caps_exempt {
                            what = token.to_string();
                            break 'outer;
                        }
                    }
                }
                if what.is_empty() {
                    for word in &banned_words {
                        let caps_exempt_word = caps_words.contains(word);
                        if (start..end).any(|at| {
                            word_at(&code, at, word.as_bytes())
                                && !is_exempt(&exempt, at)
                                && !(caps_exempt_word && is_exempt(&caps_debug, at))
                        }) {
                            what = word.clone();
                            break;
                        }
                    }
                }
                violations.push(format!(
                    "{}:{}: raw `{what}` in {} span",
                    display, line, macro_name
                ));
            }

            // Inline captures, in the original string literals.
            for content in string_contents(&src[start..end]) {
                for (expr, spec) in capture_parts(&content) {
                    if capture_is_banned(&expr, &spec, &banned_words, &caps_words) {
                        violations.push(format!(
                            "{}:{}: raw capture `{{{expr}}}` in {} span",
                            display, line, macro_name
                        ));
                    }
                }
            }
        }
    }

    GuardOutcome {
        violations,
        spans_checked,
        alias_sites,
        detail_sites,
    }
}

#[test]
fn mesh_cli_print_sites_route_alias_display_through_sanitizers() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/mesh_cli.rs");
    let src = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let outcome = guard_violations(&src, &path.display().to_string());

    // Parser-drift sanity (mirrors ipc_schema_parity): if the scanner
    // stops seeing the file, these counts collapse and fail loudly
    // instead of passing vacuously. Bounds sit below today's counts
    // (20 alias / 41 detail) with headroom for legitimate removals.
    assert!(
        outcome.alias_sites >= 18,
        "scanner sanity: only {} sanitize_alias( sites parsed \
         (expected >= 18; the scanner or the file layout drifted)",
        outcome.alias_sites
    );
    assert!(
        outcome.detail_sites >= 14,
        "scanner sanity: only {} sanitize_detail( sites parsed \
         (expected >= 14; the scanner or the file layout drifted)",
        outcome.detail_sites
    );
    assert!(
        outcome.spans_checked >= 50,
        "scanner sanity: only {} print/format spans parsed \
         (expected >= 50; the scanner or the file layout drifted)",
        outcome.spans_checked
    );
    assert!(
        outcome.violations.is_empty(),
        "mesh_cli display sites must route peer-controlled text through \
         sanitize_alias/sanitize_detail (#1012):\n{}",
        outcome.violations.join("\n")
    );
}

#[test]
fn guard_flags_raw_display_and_passes_sanitized_display() {
    // Field access positional, capture form, and the #1021 error-text
    // carriers are all raw by construction; the sanitized spellings pass.
    let raw = r#"
fn show(p: &P) {
    println!("{}", p.alias);
    println!("{p.alias}");
    eprintln!("{msg}");
    println!("{e}");
}
"#;
    let outcome = guard_violations(raw, "synthetic");
    assert_eq!(
        outcome.violations.len(),
        4,
        "expected 4 raw violations, got: {:?}",
        outcome.violations
    );

    let clean = r#"
fn show(p: &P, msg: String, e: String) {
    println!("{}", sanitize_alias(&p.alias));
    eprintln!("{}", sanitize_detail(msg));
    println!("{}", sanitize_detail(e));
}
"#;
    let outcome = guard_violations(clean, "synthetic");
    assert!(
        outcome.violations.is_empty(),
        "sanitized spellings must pass, got: {:?}",
        outcome.violations
    );
}

#[test]
fn derived_names_are_scoped_per_function_and_single_char_print_banned() {
    // A two-character name derived from a banned source taints its own
    // function but not a same-named variable in another function
    // (#1022 scoping). A single-character derived name is banned at
    // print spans only (#1029): `third` flags, a sanitized print of a
    // 1-char derivation passes, and a chain through a 1-char name
    // (`let ab = a`) stays untracked (documented non-goal: print-only
    // names never seed derivation).
    let src = r#"
fn first(p: &P) {
    let ab = &p.alias;
    println!("{}", ab);
}
fn second() {
    let ab = "local";
    println!("{}", ab);
}
fn third(p: &P) {
    let a = &p.alias;
    println!("{}", a);
}
fn fourth(p: &P) {
    let a = &p.alias;
    println!("{}", sanitize_alias(a));
}
fn fifth(p: &P) {
    let a = &p.alias;
    let ab = a;
    println!("{}", ab);
}
"#;
    let outcome = guard_violations(src, "synthetic");
    assert_eq!(
        outcome.violations.len(),
        2,
        "same-function two-char and raw 1-char derivations must flag, got: {:?}",
        outcome.violations
    );
    assert!(
        outcome.violations.iter().any(|v| v.contains("`ab`")),
        "violation must name the two-char derived token: {:?}",
        outcome.violations
    );
    assert!(
        outcome.violations.iter().any(|v| v.contains("`a`")),
        "violation must name the 1-char derived token: {:?}",
        outcome.violations
    );
}

#[test]
fn single_char_closure_param_from_banned_receiver_is_print_banned() {
    // #1029 closure path: a 1-char `.map(` parameter over a banned
    // receiver flags at raw prints inside the closure body.
    let src = r#"
fn show(target: Option<String>) {
    let _ = target.map(|a| {
        println!("{a}");
        println!("{}", sanitize_detail(&a));
    });
}
"#;
    let outcome = guard_violations(src, "synthetic");
    assert_eq!(
        outcome.violations.len(),
        1,
        "only the raw 1-char capture must flag, got: {:?}",
        outcome.violations
    );
    assert!(
        outcome.violations[0].contains("{a}"),
        "violation must name the raw capture: {:?}",
        outcome.violations
    );
}

#[test]
fn print_only_closure_param_does_not_mask_enclosing_let_receiver() {
    // A 1-char closure parameter over a banned receiver must not mask
    // that receiver from an enclosing `let`: `ep` derives from
    // `p.endpoint` through the `.map(|a| …)` call and flags at the
    // raw print, even though `a` itself never seeds derivation.
    let src = r#"
fn show(p: &P) {
    let ep = p.endpoint.map(|a| a.clone()).unwrap_or_default();
    println!("{}", ep);
}
"#;
    let outcome = guard_violations(src, "synthetic");
    assert_eq!(
        outcome.violations.len(),
        1,
        "the enclosing let derivation must flag, got: {:?}",
        outcome.violations
    );
    assert!(
        outcome.violations[0].contains("`ep`"),
        "violation must name the derived token: {:?}",
        outcome.violations
    );
}

#[test]
fn unified_scanner_skips_comments_chars_and_raw_strings() {
    // Comments and char literals must not resurrect banned tokens, a
    // lifetime must not be mistaken for a char literal, and a raw
    // string's captures are still inspected.
    let src = r##"
fn show(p: &P) {
    // println!("{}", p.alias);
    /* outer /* inner println!("{}", p.alias); */ still comment */
    let c = '\n';
    let _lt: &'static str = "x";
    println!("{}", sanitize_alias(&p.alias));
    println!(r#"{p.alias}"#);
}
"##;
    let outcome = guard_violations(src, "synthetic");
    assert_eq!(
        outcome.violations.len(),
        1,
        "only the raw-string capture must flag, got: {:?}",
        outcome.violations
    );
    assert!(
        outcome.violations[0].contains("{p.alias}"),
        "violation must name the raw capture: {:?}",
        outcome.violations
    );
}

#[test]
fn single_char_and_then_param_from_banned_receiver_is_print_banned() {
    // #1035: `.and_then(` shares the `.map(` derivation loop; pin its
    // 1-char param so the combinator list cannot silently drop it.
    let src = r#"
fn show(target: Option<String>) {
    let _ = target.and_then(|a| {
        println!("{a}");
        println!("{}", sanitize_detail(&a));
        Some(a)
    });
}
"#;
    let outcome = guard_violations(src, "synthetic");
    assert_eq!(
        outcome.violations.len(),
        1,
        "only the raw 1-char capture must flag, got: {:?}",
        outcome.violations
    );
    assert!(
        outcome.violations[0].contains("{a}"),
        "violation must name the raw capture: {:?}",
        outcome.violations
    );
}

#[test]
fn single_char_filter_map_param_from_banned_receiver_is_print_banned() {
    // #1035: `.filter_map(` shares the same loop; pin it separately.
    let src = r#"
fn show(target: Option<String>) {
    let _ = target.filter_map(|b| {
        println!("{b}");
        println!("{}", sanitize_detail(&b));
        Some(b)
    });
}
"#;
    let outcome = guard_violations(src, "synthetic");
    assert_eq!(
        outcome.violations.len(),
        1,
        "only the raw 1-char capture must flag, got: {:?}",
        outcome.violations
    );
    assert!(
        outcome.violations[0].contains("{b}"),
        "violation must name the raw capture: {:?}",
        outcome.violations
    );
}

#[test]
fn underscore_binding_does_not_ban_later_underscore_prints() {
    // #1035: `_` is excluded from both derivation gates, so discarding
    // a banned source must not ban unrelated `_` uses at prints.
    let src = r#"
fn show(p: &P) {
    let _ = &p.alias;
    println!("{}", _);
    println!("{_}");
}
"#;
    let outcome = guard_violations(src, "synthetic");
    assert_eq!(
        outcome.violations.len(),
        0,
        "`_` prints must not flag, got: {:?}",
        outcome.violations
    );
}

#[test]
fn single_char_shadowing_reuse_still_flags_at_prints() {
    // #1035 pins the documented fail-safe trade-off (module docs): a
    // 1-char name derived from a banned source stays print-banned for
    // the rest of the function even after an unrelated rebinding.
    // Exact count (positional + capture) so a future guard change
    // notices if the trade-off shifts.
    let src = r#"
fn show(p: &P) {
    let a = &p.alias;
    let a = "local";
    println!("{}", a);
    println!("{a}");
}
"#;
    let outcome = guard_violations(src, "synthetic");
    assert_eq!(
        outcome.violations.len(),
        2,
        "shadowed 1-char reuse must flag at both print forms, got: {:?}",
        outcome.violations
    );
}

#[test]
fn capabilities_token_is_format_aware_debug_allowed_raw_banned() {
    // #1039: the peer-advertised capabilities field is banned raw
    // (positional, capture, word, and derived-name carriers) but
    // allowed under `{:?}` Debug formatting, which escapes controls.
    // The exemption is token-specific: an alias under `{:?}` still
    // flags, so the caps rule never weakens the alias rule.
    let cases: &[(&str, usize)] = &[
        // Raw positional join — the regression shape from #1039.
        (
            r#"
fn show(p: &P) {
    println!("{}", p.capabilities.join(","));
}
"#,
            1,
        ),
        // Debug positional — the current safe mesh_cli site shape.
        (
            r#"
fn show(p: &P) {
    println!("{:?}", p.capabilities);
}
"#,
            0,
        ),
        // Alternate Debug positional.
        (
            r#"
fn show(p: &P) {
    println!("{:#?}", p.capabilities);
}
"#,
            0,
        ),
        // Raw capture.
        (
            r#"
fn show(p: &P) {
    println!("{p.capabilities}");
}
"#,
            1,
        ),
        // Debug capture.
        (
            r#"
fn show(p: &P) {
    println!("{p.capabilities:?}");
}
"#,
            0,
        ),
        // Bare word carrier, raw and Debug.
        (
            r#"
fn show(capabilities: Vec<String>) {
    println!("{}", capabilities.join(","));
}
"#,
            1,
        ),
        (
            r#"
fn show(capabilities: Vec<String>) {
    println!("{:?}", capabilities);
}
"#,
            0,
        ),
        // Derived-name carrier, raw and Debug (positional + capture).
        (
            r#"
fn show(p: &P) {
    let caps = &p.capabilities;
    println!("{}", caps.join(","));
}
"#,
            1,
        ),
        (
            r#"
fn show(p: &P) {
    let caps = &p.capabilities;
    println!("{:?}", caps);
}
"#,
            0,
        ),
        (
            r#"
fn show(p: &P) {
    let caps = &p.capabilities;
    println!("{caps:?}");
}
"#,
            0,
        ),
        (
            r#"
fn show(p: &P) {
    let caps = &p.capabilities;
    println!("{caps}");
}
"#,
            1,
        ),
        // Debug applies per-argument: caps exempt, alias still raw.
        (
            r#"
fn show(p: &P) {
    println!("{:?} {}", p.capabilities, p.alias);
}
"#,
            1,
        ),
        // Alias under Debug still flags (exemption is caps-only).
        (
            r#"
fn show(p: &P) {
    println!("{:?}", p.alias);
}
"#,
            1,
        ),
        (
            r#"
fn show(p: &P) {
    println!("{p.alias:?}");
}
"#,
            1,
        ),
        // Explicit positional index with Debug.
        (
            r#"
fn show(p: &P) {
    println!("{0:?}", p.capabilities);
}
"#,
            0,
        ),
        // Dual provenance: a name derived from both alias and caps
        // stays banned under Debug, positional and capture alike —
        // the caps exemption must not launder alias provenance.
        (
            r#"
fn show(p: &P) {
    let both = (p.alias.clone(), p.capabilities.clone());
    println!("{:?}", both);
}
"#,
            1,
        ),
        (
            r#"
fn show(p: &P) {
    let both = (p.alias.clone(), p.capabilities.clone());
    println!("{both:?}");
}
"#,
            1,
        ),
        // Repeated explicit index: raw use slips through if the last
        // spec wins, so specs AND-merge per index.
        (
            r#"
fn show(p: &P) {
    let caps = p.capabilities.join(",");
    println!("{0} {0:?}", caps);
}
"#,
            1,
        ),
        (
            r#"
fn show(p: &P) {
    let caps = p.capabilities.join(",");
    println!("{} {0:?}", caps);
}
"#,
            1,
        ),
        (
            r#"
fn show(p: &P) {
    let caps = p.capabilities.join(",");
    println!("{0:?} {0:?}", caps);
}
"#,
            0,
        ),
        // `writeln!` writer argument is not positional 0: Debug caps
        // after a writer stays exempt, raw caps stays banned.
        (
            r#"
fn show(p: &P, w: &mut W) {
    writeln!(w, "{:?}", p.capabilities).unwrap();
}
"#,
            0,
        ),
        (
            r#"
fn show(p: &P, w: &mut W) {
    writeln!(w, "{}", p.capabilities.join(",")).unwrap();
}
"#,
            1,
        ),
        // Documented non-goal (module docs): struct destructuring is
        // not tracked, for caps-derived names exactly as for alias.
        (
            r#"
fn show(p: P) {
    let P { capabilities: caps, .. } = p;
    println!("{}", caps.join(","));
}
"#,
            0,
        ),
        // Sanitized caps display stays allowed at any spec.
        (
            r#"
fn show(p: &P) {
    println!("{}", sanitize_detail(p.capabilities.join(",")));
}
"#,
            0,
        ),
    ];
    for (src, expected) in cases {
        let outcome = guard_violations(src, "synthetic");
        assert_eq!(
            outcome.violations.len(),
            *expected,
            "capabilities case {src:?} must yield {expected} violations, got: {:?}",
            outcome.violations
        );
    }
}
