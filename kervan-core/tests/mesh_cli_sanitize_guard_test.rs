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
//!   accesses `.alias`/`.detail`/`.fingerprint` and the variables
//!   `target`/`endpoint`/`reachable_endpoint`/`alias`, plus names derived
//!   from them by `let` bindings or closure parameters (`let a = &p.alias`,
//!   `.map(|ep| ...)` over `reachable_endpoint`);
//! - in inline format captures (`{endpoint}`, `{p.alias}`), which live
//!   inside string literals: captures cannot call sanitizers, so any
//!   banned root or field in a capture is raw by construction.
//!
//! Sanitizer ranges are computed file-wide, so wrapping a whole
//! `format!` in `sanitize_detail(...)` exempts its contents. Scope is
//! deliberately the print/format macros only: matching, storage, and
//! RPC payloads must keep the raw values (the #999 invariant sanitizes
//! at record/display sites, never at rest), and `{:?}` Debug prints
//! escape control characters themselves.
//!
//! Known non-goals (the guard is a heuristic, not a dataflow proof):
//! values reaching a print span via struct destructuring, `match`/
//! `if let` arms, function returns, iterator adapters over banned
//! receivers, `push_str` mutation, macro-wrapped `println!`, or
//! `write_all(bytes)` are not tracked. Derived names are tracked
//! file-wide by name, so a reused short name can false-positive —
//! the safe direction for a security guard.

use std::collections::HashSet;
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

/// Replace comments, string/raw-string/char literal contents, and
/// `#[cfg(test)]` items with spaces (newlines preserved), so the token
/// scans below see production code only.
fn blank_non_code(src: &str) -> Vec<u8> {
    let bytes = src.as_bytes();
    let mut out = bytes.to_vec();
    let len = bytes.len();
    let mut i = 0usize;
    while i < len {
        let b = bytes[i];
        // Line comment.
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            let start = i;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            blank_range(&mut out, start, i);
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
            blank_range(&mut out, start, i);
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
                i = j + 1;
                while i < len {
                    if bytes[i] == b'"' && bytes[i + 1..].iter().take(hashes).all(|&c| c == b'#') {
                        i += 1 + hashes;
                        break;
                    }
                    i += 1;
                }
                blank_range(&mut out, start, i);
                continue;
            }
        }
        // String literal.
        if b == b'"' {
            let start = i;
            i += 1;
            while i < len {
                if bytes[i] == b'\\' {
                    i += 2;
                } else if bytes[i] == b'"' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            blank_range(&mut out, start, i);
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
            i += 1;
            while i < len {
                if bytes[i] == b'\\' {
                    i += 2;
                } else if bytes[i] == b'\'' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            blank_range(&mut out, start, i);
            continue;
        }
        i += 1;
    }
    blank_cfg_test_items(&mut out);
    out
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
    let mut depth = 0i32;
    let mut i = open;
    while i < code.len() {
        match code[i] {
            b'(' => depth += 1,
            b')' => {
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
const FIELD_TOKENS: &[&str] = &[".alias", ".detail", ".fingerprint"];
/// Bare variables holding peer/operator-controlled display text.
const WORD_TOKENS: &[&str] = &["reachable_endpoint", "endpoint", "target", "alias"];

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
fn contains_banned(
    code: &[u8],
    range: (usize, usize),
    banned_words: &HashSet<String>,
    exempt: &[(usize, usize)],
) -> bool {
    let (lo, hi) = range;
    let slice = &code[lo..hi];
    for token in FIELD_TOKENS {
        let mut from = 0usize;
        while let Some(rel) = find_subslice(&slice[from..], token.as_bytes()) {
            let at = lo + from + rel;
            let after = code.get(at + token.len());
            if after.is_none_or(|&b| !is_ident(b)) && !is_exempt(exempt, at) {
                return true;
            }
            from += rel + token.len();
        }
    }
    for word in banned_words {
        for at in lo..hi {
            if word_at(code, at, word.as_bytes()) && !is_exempt(exempt, at) {
                return true;
            }
        }
    }
    false
}

/// End of the `let` statement whose `=` is at `eq`: the first `;` at
/// bracket depth zero (closure bodies keep their `;`s inside braces).
fn let_rhs_end(code: &[u8], eq: usize) -> usize {
    let (mut paren, mut bracket, mut brace) = (0i32, 0i32, 0i32);
    let mut i = eq + 1;
    while i < code.len() && i < eq + 4000 {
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

/// Single-ident closure parameters of `.map(`/`.and_then(`/
/// `.filter_map(` calls whose receiver mentions a banned token.
/// Returns true if the banned set grew; receiver windows of newly
/// derived parameters are appended to `masks`.
fn derive_closure_params(
    code: &[u8],
    text: &str,
    exempt: &[(usize, usize)],
    banned_words: &mut HashSet<String>,
    masks: &mut Vec<(usize, usize)>,
) -> bool {
    let mut grew = false;
    for combinator in [".map(", ".and_then(", ".filter_map("] {
        let mut from = 0usize;
        while let Some(rel) = text[from..].find(combinator) {
            let at = from + rel;
            from = at + combinator.len();
            let mut j = at + combinator.len();
            while j < code.len() && code[j].is_ascii_whitespace() {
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
            if banned_words.contains(&name) {
                continue;
            }
            // Receiver window: back to the last statement boundary.
            let lo = at.saturating_sub(300);
            let win_start = (lo..at)
                .rev()
                .find(|&p| matches!(code[p], b';' | b'{' | b'}'))
                .map_or(lo, |p| p + 1);
            if contains_banned(code, (win_start, at), banned_words, exempt) {
                banned_words.insert(name);
                // Mask through the closing `|` too: the parameter
                // declaration itself must not taint an enclosing `let`
                // (its uses in the body still count).
                masks.push((win_start, k + 1));
                grew = true;
            }
        }
    }
    grew
}

/// `let <name> = <rhs>;` bindings whose right-hand side mentions a
/// banned token (outside sanitizer ranges and masked receiver
/// windows). Returns true if the banned set grew.
fn derive_let_bindings(
    code: &[u8],
    text: &str,
    masked_exempt: &[(usize, usize)],
    banned_words: &mut HashSet<String>,
) -> bool {
    let mut grew = false;
    let mut from = 0usize;
    while let Some(rel) = text[from..].find("let ") {
        let at = from + rel;
        from = at + 4;
        if at > 0 && is_ident(code[at - 1]) {
            continue;
        }
        let mut j = at + 4;
        while j < code.len() && code[j].is_ascii_whitespace() {
            j += 1;
        }
        if text[j..].starts_with("mut ") {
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
        while k < code.len() && code[k].is_ascii_whitespace() {
            k += 1;
        }
        if code.get(k) != Some(&b'=') || banned_words.contains(&name) {
            continue;
        }
        let end = let_rhs_end(code, k);
        if contains_banned(code, (k + 1, end), banned_words, masked_exempt) {
            banned_words.insert(name);
            grew = true;
        }
    }
    grew
}

/// Names that carry banned values without naming them: closure
/// parameters over banned receivers, and `let` bindings whose
/// right-hand side mentions a banned token. Closures derive first in
/// each pass so their receiver windows mask let-derivation (a banned
/// receiver feeding `.map(|ep| sanitize_detail(ep))` must not taint
/// the assigned value). Iterated to a fixpoint so chains
/// (`let a = &p.alias; let b = a;`) resolve. Name-based and file-wide
/// by design (conservative); `mesh_cli` is one cohesive surface.
fn derived_banned_names(
    code: &[u8],
    exempt: &[(usize, usize)],
    banned_words: &mut HashSet<String>,
) {
    let text = String::from_utf8_lossy(code);
    let mut masks: Vec<(usize, usize)> = Vec::new();
    for _ in 0..5 {
        let grew_closure = derive_closure_params(code, &text, exempt, banned_words, &mut masks);
        let mut masked: Vec<(usize, usize)> = exempt.to_vec();
        masked.extend_from_slice(&masks);
        let grew_let = derive_let_bindings(code, &text, &masked, banned_words);
        if !grew_closure && !grew_let {
            break;
        }
    }
}

/// String-literal contents in an original-source slice (comments and
/// char literals skipped). Used to inspect inline format captures,
/// which blanking erases.
fn string_contents(src: &str) -> Vec<String> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < len {
        let b = bytes[i];
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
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
            continue;
        }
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
                let content_start = j + 1;
                i = content_start;
                while i < len {
                    if bytes[i] == b'"' && bytes[i + 1..].iter().take(hashes).all(|&c| c == b'#') {
                        out.push(src[content_start..i].to_string());
                        i += 1 + hashes;
                        break;
                    }
                    i += 1;
                }
                continue;
            }
        }
        if b == b'"' {
            let content_start = i + 1;
            i += 1;
            while i < len {
                if bytes[i] == b'\\' {
                    i += 2;
                } else if bytes[i] == b'"' {
                    out.push(src[content_start..i].to_string());
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        if b == b'\''
            && i + 1 < len
            && (bytes[i + 1] == b'\\'
                || (bytes[i + 1] != b'\'' && i + 2 < len && bytes[i + 2] == b'\''))
        {
            i += 1;
            while i < len {
                if bytes[i] == b'\\' {
                    i += 2;
                } else if bytes[i] == b'\'' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        i += 1;
    }
    out
}

/// Inline capture expressions in a format string: the text inside each
/// `{...}` (before any `:format-spec`), with `{{`/`}}` escapes skipped.
fn capture_exprs(content: &str) -> Vec<String> {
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
            let expr = capture.split(':').next().unwrap_or("").trim();
            if !expr.is_empty() {
                out.push(expr.to_string());
            }
            i += 1;
            continue;
        }
        i += 1;
    }
    out
}

fn capture_is_banned(expr: &str, banned_words: &HashSet<String>) -> bool {
    for token in FIELD_TOKENS {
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
    let root: String = expr
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    !root.is_empty() && banned_words.contains(&root)
}

#[test]
fn mesh_cli_print_sites_route_alias_display_through_sanitizers() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/mesh_cli.rs");
    let src = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let code = blank_non_code(&src);
    let code_str = String::from_utf8_lossy(&code).into_owned();

    // Parser-drift sanity (mirrors ipc_schema_parity): if the scanner
    // stops seeing the file, these counts collapse and fail loudly
    // instead of passing vacuously. Bounds sit below today's counts
    // (20 alias / 18 detail) with headroom for legitimate removals.
    let alias_sites = code_str.matches("sanitize_alias(").count();
    let detail_sites = code_str.matches("sanitize_detail(").count();
    assert!(
        alias_sites >= 18,
        "scanner sanity: only {alias_sites} sanitize_alias( sites parsed \
         (expected >= 18; the scanner or the file layout drifted)"
    );
    assert!(
        detail_sites >= 14,
        "scanner sanity: only {detail_sites} sanitize_detail( sites parsed \
         (expected >= 14; the scanner or the file layout drifted)"
    );

    let exempt = sanitizer_ranges(&code);
    let mut banned_words: HashSet<String> = WORD_TOKENS.iter().map(|s| s.to_string()).collect();
    derived_banned_names(&code, &exempt, &mut banned_words);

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
            let line = line_of(&src, start);

            // Positional arguments, in blanked code.
            if contains_banned(&code, (start, end), &banned_words, &exempt) {
                // Find the offending token for the report.
                let slice = &code[start..end];
                let mut what = String::new();
                'outer: for token in FIELD_TOKENS {
                    if let Some(rel) = find_subslice(slice, token.as_bytes()) {
                        let at = start + rel;
                        if !is_exempt(&exempt, at) {
                            what = token.to_string();
                            break 'outer;
                        }
                    }
                }
                if what.is_empty() {
                    for word in &banned_words {
                        if (start..end).any(|at| {
                            word_at(&code, at, word.as_bytes()) && !is_exempt(&exempt, at)
                        }) {
                            what = word.clone();
                            break;
                        }
                    }
                }
                violations.push(format!(
                    "{}:{}: raw `{what}` in {} span",
                    path.display(),
                    line,
                    macro_name
                ));
            }

            // Inline captures, in the original string literals.
            for content in string_contents(&src[start..end]) {
                for expr in capture_exprs(&content) {
                    if capture_is_banned(&expr, &banned_words) {
                        violations.push(format!(
                            "{}:{}: raw capture `{{{expr}}}` in {} span",
                            path.display(),
                            line,
                            macro_name
                        ));
                    }
                }
            }
        }
    }

    assert!(
        spans_checked >= 50,
        "scanner sanity: only {spans_checked} print/format spans parsed \
         (expected >= 50; the scanner or the file layout drifted)"
    );
    assert!(
        violations.is_empty(),
        "mesh_cli display sites must route peer-controlled text through \
         sanitize_alias/sanitize_detail (#1012):\n{}",
        violations.join("\n")
    );
}
