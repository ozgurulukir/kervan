//! Byte-budget clamping for callers that own the `String` they truncate.
//!
//! The boundary walk lives here once because getting it wrong is silent in
//! review and fatal at runtime. Sites that slice a borrowed `&str` instead of
//! truncating an owned `String` cannot use it and keep their own walk-back.

/// Longest UTF-8-safe prefix of `s` that fits in `max_bytes`.
///
/// Invariant: this never splits a UTF-8 sequence. The cut point is walked back
/// to a char boundary *before* [`String::truncate`] runs — `truncate` asserts
/// `is_char_boundary(new_len)` and therefore panics when handed an index that
/// lands inside a multi-byte codepoint. A no-op when the string already fits,
/// so callers may invoke it unconditionally.
///
/// Callers supply the truncation trailer themselves; the returned string is
/// at most `max_bytes` long (shorter when the cap fell mid-codepoint).
pub fn truncate_utf8_bytes(s: &mut String, max_bytes: usize) {
    if s.len() <= max_bytes {
        return;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
}

#[cfg(test)]
mod tests {
    use super::truncate_utf8_bytes;

    fn clamp(mut s: String, max_bytes: usize) -> String {
        truncate_utf8_bytes(&mut s, max_bytes);
        s
    }

    #[test]
    fn shorter_than_cap_is_untouched() {
        assert_eq!(clamp("hello".to_string(), 10), "hello");
    }

    #[test]
    fn exactly_at_cap_is_untouched() {
        assert_eq!(clamp("hello".to_string(), 5), "hello");
    }

    #[test]
    fn cap_mid_two_byte_char_steps_back() {
        // "é" is 2 bytes, so a cap of 3 lands inside the second one.
        assert_eq!(clamp("ééé".to_string(), 3), "é");
    }

    #[test]
    fn cap_mid_three_byte_char_steps_back() {
        // "€" is 3 bytes: a cap of 4 lands inside the second one.
        assert_eq!(clamp("€€".to_string(), 4), "€");
    }

    #[test]
    fn cap_mid_four_byte_char_steps_back() {
        // "🚀" is 4 bytes: byte 2 is mid-codepoint.
        assert_eq!(clamp("🚀🚀".to_string(), 2), "");
        assert_eq!(clamp("🚀🚀".to_string(), 6), "🚀");
    }

    #[test]
    fn zero_cap_yields_empty() {
        assert_eq!(clamp("abc".to_string(), 0), "");
        // Already-empty input stays empty and never loops.
        assert_eq!(clamp(String::new(), 0), "");
    }

    #[test]
    fn truncated_result_is_always_valid_utf8() {
        let mut s = format!("{}{}", "a".repeat(5), "ş".repeat(5));
        truncate_utf8_bytes(&mut s, 6);
        assert_eq!(s, "aaaaa");
        assert!(std::str::from_utf8(s.as_bytes()).is_ok());
        assert!(s.len() <= 6);
    }
}
