//! Secret redaction: span-aware masking of credentials in strings.
//!
//! `redact_secrets` is re-exported from `crate::engine::security`, so
//! existing callers keep using that path. The keyword-span helpers live
//! in `keyword_spans` to keep each file under the length ratchet.

use std::sync::OnceLock;

mod keyword_spans;

use keyword_spans::{candidate_value_is_subset, extend_keyword_span, keyword_candidate_offsets};

/// Placeholder that replaces a masked span.
const REDACTION_MARKER: &str = "[REDACTED]";

/// Hard cap on masking passes. A pass only repeats while it changed something,
/// and span extension already handles nesting in one pass, so the normal case
/// is a single pass. The cap is the termination guarantee on adversarial input
/// (see `redaction_terminates_on_adversarial_input`).
pub(super) const MAX_REDACTION_PASSES: usize = 8;

/// The `key = value` rule, kept apart from credential-shaped rules so a pass can
/// span-extend its matches (#384). Quote-aware (#465): keys may be quoted (e.g.
/// JSON `"api_key": "…"`), and the value runs until whitespace or a quote so
/// base64 blobs, URL credentials, and env assignments are masked intact.
/// Over-redaction of a non-secret run is preferred over leaking the tail.
/// Group 1 captures the value run so the candidate loop can tell whether a
/// later candidate's match would be a subset of an already-matched span
/// (same value terminator) instead of rescanning that run per candidate.
const KEYWORD_PATTERN: &str =
    r#"(?i)["']?(?:api[_-]?key|token|secret|password)["']?\s*[:=]\s*['"]?([^\s'"]+)["']?"#;

/// Every redaction rule. The keyword rule is span-extended separately (#384);
/// the private-key / basic-auth rules cover credential shapes the keyword rule
/// cannot name (#465).
const REDACTION_PATTERNS: [&str; 10] = [
    r#"(?i)Bearer\s+[^\s'"]+"#,
    KEYWORD_PATTERN,
    r"sk-[A-Za-z0-9_-]{16,}",
    r"ghp_[A-Za-z0-9]{36}",
    r"github_pat_[A-Za-z0-9_]{22,}",
    r"AKIA[0-9A-Z]{16}",
    r"xox[baprs]-[A-Za-z0-9_-]{10,}",
    // URL with embedded basic-auth credentials (`scheme://user:pass@host`):
    // the span ends before `@` so the host stays readable.
    r"(?i)[a-z][a-z0-9+.-]*://[^\s:/@]+:[^\s/@]+",
    // `Basic <base64>` credentials (`Authorization: Basic …`, proxy auth).
    r"(?i)Basic\s+[A-Za-z0-9+/=_-]{8,}",
    // PEM private-key header plus its base64 body lines; a bare header
    // matches too, so an unterminated block still loses its marker.
    r"(?i)-----BEGIN(?: [A-Z0-9]+)* PRIVATE KEY-----(?:\s[A-Za-z0-9+/=]{16,})*",
];

/// Compiled rules plus the index of [`KEYWORD_PATTERN`] and its `\A`-anchored form.
struct RedactionRules {
    patterns: Vec<regex::Regex>,
    /// Index into `patterns` of the `key = value` rule (span-extended per match).
    keyword: usize,
    /// `\A`-anchored keyword regex used with `&text[offset..]` to prevent O(n^2) scans.
    keyword_anchored: regex::Regex,
}

static REDACTION_RULES: OnceLock<RedactionRules> = OnceLock::new();

impl RedactionRules {
    fn build() -> Self {
        let mut patterns = Vec::with_capacity(REDACTION_PATTERNS.len());
        let mut keyword = None;
        for (idx, pat) in REDACTION_PATTERNS.iter().enumerate() {
            match regex::Regex::new(pat) {
                Ok(re) => {
                    if *pat == KEYWORD_PATTERN {
                        keyword = Some(patterns.len());
                    }
                    patterns.push(re);
                }
                Err(e) => {
                    // Never drop a credential class silently: a broken rule
                    // must be visible instead of quietly leaking that shape.
                    crate::log_lifecycle!(
                        warn,
                        "[security] redaction pattern #{idx} failed to compile and was skipped: {e}"
                    );
                }
            }
        }
        let keyword =
            keyword.expect("the keyword rule is part of REDACTION_PATTERNS and must compile");
        // Anchored variant for overlapping candidate matching: `\A` with
        // `&text[offset..]` fails immediately when `offset` is not a match
        // instead of scanning to EOF. Derived from the single
        // `KEYWORD_PATTERN` source so the two forms cannot drift apart.
        let anchored_body = KEYWORD_PATTERN
            .strip_prefix("(?i)")
            .expect("KEYWORD_PATTERN must start with (?i) to derive its anchored form");
        let keyword_anchored = regex::Regex::new(&format!("(?i)\\A{anchored_body}"))
            .expect("the anchored keyword rule must compile");
        RedactionRules {
            patterns,
            keyword,
            keyword_anchored,
        }
    }
}

/// Redact sensitive API keys, tokens, credentials, and passwords from strings.
///
/// **Span-aware (#384, #465).** Every rule matches the same input and their
/// span union is masked, so `api_key: api_key=SECRET` cannot leave `=SECRET`
/// exposed. The `key=value` value runs across non-whitespace characters until
/// a quote, masking nested pairs, base64 padding, and URL credentials whole.
///
/// **Overlapping scan (#388).** `find_iter` skips pairs nested inside another
/// pair's value (`api_key: api_key: SECRET`). The keyword rule therefore checks
/// every plausible start offset and collapses nested spans in one pass (pinned
/// by `redaction_resolves_nesting_in_a_single_pass`), with [`MAX_REDACTION_PASSES`]
/// only as a defensive bound.
pub fn redact_secrets(input: &str) -> String {
    let (text, _passes, exhausted) = redact_with_pass_cap(input, MAX_REDACTION_PASSES);
    if exhausted {
        // A capped-out result is not proven secret-free. Fail closed: report
        // the escalation loudly and hand back a fully masked value rather than
        // presenting a partial scrub as complete redaction.
        crate::log_lifecycle!(
            error,
            "[security] redaction hit the {MAX_REDACTION_PASSES}-pass cap without reaching a fixed point; failing closed"
        );
        return REDACTION_MARKER.to_string();
    }
    text
}

/// Masking loop returning `(masked, passes, exhausted)`. Split out of
/// [`redact_secrets`] so tests can assert the pass cap directly.
pub(super) fn redact_with_pass_cap(input: &str, max_passes: usize) -> (String, usize, bool) {
    let rules = REDACTION_RULES.get_or_init(RedactionRules::build);
    let mut text = input.to_string();
    let mut passes = 0usize;
    loop {
        if passes >= max_passes {
            // Cap reached: exhausted only if a further pass would still change
            // the text (otherwise the cap and a fixed point coincide).
            let exhausted = mask_one_pass(&text, rules).is_some_and(|next| next != text);
            return (text, passes, exhausted);
        }
        let Some(masked) = mask_one_pass(&text, rules) else {
            return (text, passes, false); // nothing matched: fixed point
        };
        passes += 1;
        if masked == text {
            return (text, passes, false); // matched, but replacement was identical
        }
        text = masked;
    }
}

/// One masking pass: collect the byte spans of every rule's matches, merge the
/// overlapping ones, and replace each merged span with [`REDACTION_MARKER`].
/// `None` when no rule matched at all.
fn mask_one_pass(text: &str, rules: &RedactionRules) -> Option<String> {
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for (idx, re) in rules.patterns.iter().enumerate() {
        if idx == rules.keyword {
            // Overlapping scan (#388). Slice `&text[offset..]` with `\A`-anchored
            // regex instead of `re.find_at(text, offset)`: `find_at` is unanchored
            // and scans to EOF on non-matches (e.g. repeated `"api "`), causing O(n^2)
            // runtime. `keyword_candidate_offsets` only yields ASCII lead bytes, so
            // `offset` is always a valid UTF-8 boundary.
            let mut candidates = 0usize;
            // Furthest keyword span pushed so far, plus its value-run bounds.
            // A candidate strictly inside that span whose separator sits
            // inside the same value run (with a value character after it)
            // matches a suffix of the same run to the same terminator, so
            // its span is a subset of the pushed span and rescanning the
            // run would only repeat work — on `"token=".repeat(..)` that
            // rescan is O(n^2). Candidates that could extend past the
            // terminator (separator is the run's last character, so `\s*`
            // can cross into a following value, as in nested
            // `api_key: api_key: SECRET`) still get a full match below.
            // Touching spans (`offset == covered_end`) are never skipped,
            // so neighbouring secrets keep two markers.
            let mut covered_end = 0usize;
            let mut covered_value_start = 0usize;
            let mut covered_value_end = 0usize;
            for offset in keyword_candidate_offsets(text) {
                candidates += 1;
                if offset < covered_end
                    && offset >= covered_value_start
                    && offset < covered_value_end
                    && candidate_value_is_subset(text, offset, covered_value_end)
                {
                    continue;
                }
                if let Some(caps) = rules.keyword_anchored.captures(&text[offset..]) {
                    if let (Some(found), Some(value)) = (caps.get(0), caps.get(1)) {
                        let end = extend_keyword_span(text, offset + found.end());
                        spans.push((offset, end));
                        if end > covered_end {
                            covered_end = end;
                            covered_value_start = offset + value.start();
                            covered_value_end = offset + value.end();
                        }
                    }
                }
            }
            if text.len() >= 4096 {
                tracing::debug!(input_len = text.len(), candidates, "redaction keyword scan");
            }
        } else {
            for m in re.find_iter(text) {
                spans.push((m.start(), m.end()));
            }
        }
    }
    if spans.is_empty() {
        return None;
    }
    spans.sort_unstable();

    // Union of the spans. Overlapping spans collapse into a single marker;
    // merely touching spans stay separate so two neighbouring secrets keep two
    // markers, as they did when the rules ran one after another.
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(spans.len());
    for (start, end) in spans {
        match merged.last_mut() {
            Some(last) if start < last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }

    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    for (start, end) in merged {
        out.push_str(&text[cursor..start]);
        out.push_str(REDACTION_MARKER);
        cursor = end;
    }
    out.push_str(&text[cursor..]);
    Some(out)
}
