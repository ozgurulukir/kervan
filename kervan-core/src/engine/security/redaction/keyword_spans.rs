//! Keyword-span helpers for the redaction rules in `super`.
//!
//! Candidate offsets, subset checks, and trailing-punctuation trimming
//! for the `key = value` keyword rule.

/// Byte offsets where the keyword rule can possibly start (#388, #465).
pub(super) fn keyword_candidate_offsets(text: &str) -> impl Iterator<Item = usize> + '_ {
    let bytes = text.as_bytes();
    (0..bytes.len()).filter(move |&i| {
        let t = &bytes[i..];
        (t.len() >= 6 && t[..3].eq_ignore_ascii_case(b"api"))
            || (t.len() >= 5 && t[..5].eq_ignore_ascii_case(b"token"))
            || (t.len() >= 6 && t[..6].eq_ignore_ascii_case(b"secret"))
            || (t.len() >= 8 && t[..8].eq_ignore_ascii_case(b"password"))
    })
}

/// End offset of the keyword alternative at `offset`, mirroring the
/// `(?:api[_-]?key|token|secret|password)` alternation in [`super::KEYWORD_PATTERN`].
/// `None` when no alternative matches there (the anchored regex then fails
/// at the keyword itself, before any value scan).
fn keyword_end_at(text: &str, offset: usize) -> Option<usize> {
    let bytes = &text.as_bytes()[offset..];
    let starts_with = |keyword: &[u8]| {
        bytes.len() >= keyword.len() && bytes[..keyword.len()].eq_ignore_ascii_case(keyword)
    };
    if starts_with(b"api") {
        let mut end = 3;
        if end < bytes.len() && matches!(bytes[end], b'_' | b'-') {
            end += 1;
        }
        if bytes.len() >= end + 3 && bytes[end..end + 3].eq_ignore_ascii_case(b"key") {
            return Some(offset + end + 3);
        }
        return None;
    }
    for keyword in [
        b"token".as_slice(),
        b"secret".as_slice(),
        b"password".as_slice(),
    ] {
        if starts_with(keyword) {
            return Some(offset + keyword.len());
        }
    }
    None
}

/// True when the keyword candidate at `offset` provably matches inside the
/// value run ending at `value_end` and ends at that same terminator: its
/// separator is inside the run with at least one value character after it.
/// Inside a value run there is no whitespace or quote, so the candidate's
/// `\s*["']?` gaps match empty and its value is the run's suffix. When the
/// separator is the run's last character the candidate could instead cross
/// the terminator (`api_key: api_key: SECRET`), so this returns `false`
/// and the caller runs the full anchored match.
pub(super) fn candidate_value_is_subset(text: &str, offset: usize, value_end: usize) -> bool {
    let Some(keyword_end) = keyword_end_at(text, offset) else {
        return false;
    };
    keyword_end + 1 < value_end && matches!(text.as_bytes()[keyword_end], b':' | b'=')
}

/// Trim trailing sentence punctuation off a `key=value` match span.
///
/// Since #465 the keyword rule's value is the rest of the non-whitespace run
/// after the separator, so a value followed by prose punctuation
/// (`api_key=abc, then more text`) swallows the punctuation too. A credential
/// never ends in sentence punctuation, so trimming it back keeps the
/// surrounding prose readable while the secret stays fully masked. The value
/// run itself (including `=` padding, `/`, `+`) is left untouched.
///
/// Only ASCII bytes are ever examined, so the returned index is a char boundary.
pub(super) fn extend_keyword_span(text: &str, end: usize) -> usize {
    const TRAILING_PUNCTUATION: [u8; 9] = *b",.;:!?)]}";
    let bytes = text.as_bytes();
    let mut cursor = end;
    while cursor > 0 && TRAILING_PUNCTUATION.contains(&bytes[cursor - 1]) {
        cursor -= 1;
    }
    cursor
}
