//! Derivation engine for the mesh_cli sanitize guard (#1046 split):
//! let/closure provenance fixpoints for the main, caps, and non-caps
//! banned-name families, scoped per function.

use std::collections::HashSet;

use super::ranges::*;
use super::scanner::*;

/// End of the `let` statement whose `=` is at `eq`: the first `;` at
/// bracket depth zero (closure bodies keep their `;`s inside braces),
/// capped at `limit` and at `MAX_LET_RHS_SCAN_BYTES` past `eq`.
pub(super) fn let_rhs_end(code: &[u8], eq: usize, limit: usize) -> usize {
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
pub(super) fn is_derivable_name(name: &str) -> bool {
    name.len() >= 2
}

/// Whether a derived name is banned at print spans only (#1029):
/// single-character names (except `_`) derived from a banned source
/// flag when printed, exactly like the `e` in `PRINT_ERROR_WORDS`,
/// but they do not propagate derivation to other names.
pub(super) fn is_print_only_name(name: &str) -> bool {
    name.len() == 1 && name != "_"
}

/// Single-ident closure parameters of `.map(`/`.and_then(`/
/// `.filter_map(` calls whose receiver mentions a banned token,
/// restricted to `scope`. Returns true if the banned set grew;
/// receiver windows of newly derived parameters are appended to
/// `masks` (absolute offsets).
pub(super) fn derive_closure_params(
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
pub(super) fn derive_let_bindings(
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
pub(super) fn function_ranges(code: &[u8]) -> Vec<(usize, usize)> {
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
pub(super) type ScopeBannedSets = (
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
pub(super) fn derived_banned_names_in_scope(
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
pub(super) fn derived_names_in_scope(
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
