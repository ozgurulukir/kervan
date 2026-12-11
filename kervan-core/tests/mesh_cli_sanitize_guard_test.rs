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

#[path = "mesh_cli_sanitize_guard/derivation.rs"]
mod derivation;
#[path = "mesh_cli_sanitize_guard/format_spec.rs"]
mod format_spec;
#[path = "mesh_cli_sanitize_guard/ranges.rs"]
mod ranges;
#[path = "mesh_cli_sanitize_guard/scanner.rs"]
mod scanner;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;

use derivation::*;
use format_spec::*;
use ranges::*;
use scanner::*;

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
