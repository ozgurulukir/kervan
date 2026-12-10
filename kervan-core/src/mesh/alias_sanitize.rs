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

/// Display-unsafe characters: Cc controls (covered by `char::is_control`),
/// the Zl/Zp line/paragraph separators, and the shared Cf format-control
/// denylist (`utils::format_control`, #1013) — bidi embeddings/overrides
/// and isolates, the byte-order mark, and the zero-width/mark/tag ranges
/// that conceal text (#1004).
fn is_unsafe_display_char(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{2028}' | '\u{2029}')
        || crate::utils::format_control::is_format_control(c)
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
