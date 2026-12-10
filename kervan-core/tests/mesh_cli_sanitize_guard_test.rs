//! Source guard for `mesh_cli` display sanitization (#1012).
//!
//! The alias predicate itself is unit-tested (`beacon_diagnostics_tests`),
//! but nothing failed when a `println!` printed a raw peer alias — the
//! wiring was unpinned. This guard scans `src/mesh_cli.rs` production
//! code and fails if any `println!`/`print!`/`eprintln!`/`eprint!`/
//! `format!` span mentions a peer-controlled display token (`.alias`,
//! `.detail`, `.fingerprint`, `target`, `endpoint`, `reachable_endpoint`)
//! outside a `sanitize_alias(...)`/`sanitize_detail(...)` call.
//!
//! Scope is deliberately the print/format macros only: matching,
//! storage, and RPC payloads must keep the raw values (the #999
//! invariant sanitizes at record/display sites, never at rest), and
//! `{:?}` Debug prints escape control characters themselves. Inline
//! format captures (`{alias}`) live inside string literals, which the
//! scanner blanks before matching.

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
        if b == b'r' && (i == 0 || !is_ident(bytes[i - 1])) {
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

const PRINT_MACROS: &[&str] = &["println!", "eprintln!", "print!", "eprint!", "format!"];
const SANITIZERS: &[&str] = &["sanitize_alias(", "sanitize_detail("];
/// Field accesses that must only appear inside a sanitizer call.
const FIELD_TOKENS: &[&str] = &[".alias", ".detail", ".fingerprint"];
/// Bare variables holding peer/operator-controlled display text.
const WORD_TOKENS: &[&str] = &["reachable_endpoint", "endpoint", "target"];

fn word_at(code: &[u8], at: usize, token: &[u8]) -> bool {
    code[at..].starts_with(token)
        && (at == 0 || !is_ident(code[at - 1]))
        && code.get(at + token.len()).is_none_or(|&b| !is_ident(b))
}

fn line_of(src: &str, at: usize) -> usize {
    src[..at].bytes().filter(|&b| b == b'\n').count() + 1
}

#[test]
fn mesh_cli_print_sites_route_alias_display_through_sanitizers() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/mesh_cli.rs");
    let src = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let code = blank_non_code(&src);
    let code_str = String::from_utf8_lossy(&code);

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
            let span = &code[start..end];

            // Sanitizer sub-spans inside this macro call are exempt.
            let mut exempt: Vec<(usize, usize)> = Vec::new();
            for sanitizer in SANITIZERS {
                let sspan = String::from_utf8_lossy(span);
                let mut sfrom = 0usize;
                while let Some(srel) = sspan[sfrom..].find(sanitizer) {
                    let sstart = sfrom + srel;
                    let sopen = sstart + sanitizer.len() - 1;
                    if let Some(send) = balanced_end(span, sopen) {
                        exempt.push((sstart, send));
                    }
                    sfrom = sstart + sanitizer.len();
                }
            }
            let is_exempt = |at: usize| exempt.iter().any(|&(s, e)| at >= s && at < e);

            for token in FIELD_TOKENS {
                let mut tfrom = 0usize;
                while let Some(trel) = String::from_utf8_lossy(span)[tfrom..].find(token) {
                    let at = tfrom + trel;
                    let after = span.get(at + token.len());
                    if after.is_none_or(|&b| !is_ident(b)) && !is_exempt(at) {
                        violations.push(format!(
                            "{}:{}: raw `{token}` in {} span",
                            path.display(),
                            line_of(&src, start),
                            macro_name
                        ));
                    }
                    tfrom = at + token.len();
                }
            }
            for token in WORD_TOKENS {
                for at in 0..span.len() {
                    if word_at(span, at, token.as_bytes()) && !is_exempt(at) {
                        violations.push(format!(
                            "{}:{}: raw `{token}` in {} span",
                            path.display(),
                            line_of(&src, start),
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
