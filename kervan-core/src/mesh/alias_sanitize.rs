// Display sanitization for peer-controlled strings (#1004).
//
// A peer alias is unsigned on the wire (Noise hello) or freely chosen by
// the peer even when signature-bound (beacon), so it must never reach a
// log line or the operator terminal raw: ESC sequences inject ANSI into
// the terminal, and bidi/format controls visually spoof identity in
// bidi-aware viewers. Storage keeps the raw value (#999 invariant) —
// sanitization happens at record/display sites only.

pub(crate) const MAX_ALIAS_CHARS: usize = 64;
pub(crate) const FINGERPRINT_HEX_LEN: usize = 12;

/// Display-unsafe characters: Cc controls (covered by `char::is_control`)
/// plus the Cf/Zl/Zp ranges that survive it — bidi embeddings/overrides
/// and isolates, line/paragraph separators, the byte-order mark, and the
/// zero-width/mark/tag ranges that conceal text (#1004). The range list
/// mirrors `engine::crash_report::artifact::is_format_control` (the
/// tree's other format-control scrubber) so the two denylists cannot
/// silently diverge in coverage.
fn is_unsafe_display_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00AD}'
                | '\u{0600}'..='\u{0605}'
                | '\u{061C}'
                | '\u{06DD}'
                | '\u{070F}'
                | '\u{0890}'..='\u{0891}'
                | '\u{08E2}'
                | '\u{180E}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}'
                | '\u{FEFF}'
                | '\u{FFF9}'..='\u{FFFB}'
                | '\u{110BD}'
                | '\u{110CD}'
                | '\u{13430}'..='\u{1343F}'
                | '\u{1BCA0}'..='\u{1BCA3}'
                | '\u{1D173}'..='\u{1D17A}'
                | '\u{E0001}'
                | '\u{E0020}'..='\u{E007F}'
        )
}

pub fn sanitize_alias(alias: &str) -> String {
    let cleaned: String = alias
        .trim()
        .chars()
        .filter(|c| !is_unsafe_display_char(*c))
        .collect();
    if cleaned.is_empty() {
        return "unknown-node".to_string();
    }
    cleaned.chars().take(MAX_ALIAS_CHARS).collect()
}

pub fn sanitize_detail(detail: String) -> String {
    detail
        .chars()
        .filter(|c| !is_unsafe_display_char(*c))
        .collect()
}

pub fn public_fingerprint(node_id: &str) -> String {
    let clean: String = node_id
        .trim()
        .chars()
        .filter(|c| !is_unsafe_display_char(*c))
        .collect();
    if clean.is_empty() {
        return "unknown".to_string();
    }
    clean.chars().take(FINGERPRINT_HEX_LEN).collect()
}
