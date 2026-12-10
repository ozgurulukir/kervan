//! Shared Unicode format-control predicate (#1013).
//!
//! One denylist for the codepoints that visually reorder or conceal text
//! without breaking lines: `Cf` bidi embeddings/overrides and isolates,
//! soft hyphen, LRM/RLM/ALM, zero-width spaces/joiners, the byte-order
//! mark, and the tag ranges. Two scrubbers consume it —
//! `mesh::alias_sanitize` (peer-alias display) and
//! `engine::crash_report::artifact` (crash-artifact fields) — so their
//! coverage cannot silently drift apart.
//!
//! The predicate is the `Cf` list only. Callers keep their own extras:
//! the alias scrubber also rejects `Cc` controls and the `Zl`/`Zp` line
//! separators, while the crash scrubber truncates at line breakers
//! separately. Widening this list widens both scrubbers at once.

/// True for Unicode format controls (`Cf` and `U+180E`) that do not break
/// lines but visually reorder or conceal text.
pub(crate) fn is_format_control(c: char) -> bool {
    matches!(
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

#[cfg(test)]
mod tests {
    use super::is_format_control;

    /// First and last codepoint of every denylisted range: the shared
    /// list is pinned at its boundaries, not just at sample points.
    const BOUNDARIES: &[(u32, u32)] = &[
        (0x00AD, 0x00AD),
        (0x0600, 0x0605),
        (0x061C, 0x061C),
        (0x06DD, 0x06DD),
        (0x070F, 0x070F),
        (0x0890, 0x0891),
        (0x08E2, 0x08E2),
        (0x180E, 0x180E),
        (0x200B, 0x200F),
        (0x202A, 0x202E),
        (0x2060, 0x206F),
        (0xFEFF, 0xFEFF),
        (0xFFF9, 0xFFFB),
        (0x110BD, 0x110BD),
        (0x110CD, 0x110CD),
        (0x13430, 0x1343F),
        (0x1BCA0, 0x1BCA3),
        (0x1D173, 0x1D17A),
        (0xE0001, 0xE0001),
        (0xE0020, 0xE007F),
    ];

    #[test]
    fn every_range_boundary_is_a_format_control() {
        for &(first, last) in BOUNDARIES {
            for cp in [first, last] {
                let c = char::from_u32(cp).unwrap();
                assert!(is_format_control(c), "U+{cp:04X} must be denied");
            }
        }
    }

    #[test]
    fn just_outside_every_range_is_allowed() {
        // Inclusion alone would let a range silently widen or narrow by
        // one codepoint; pin the neighbors too (skipping invalid scalar
        // values and codepoints another range owns).
        let owned = |cp: u32| BOUNDARIES.iter().any(|&(f, l)| cp >= f && cp <= l);
        for &(first, last) in BOUNDARIES {
            for cp in [first.wrapping_sub(1), last + 1] {
                if owned(cp) {
                    continue;
                }
                if let Some(c) = char::from_u32(cp) {
                    assert!(
                        !is_format_control(c),
                        "U+{cp:04X} is just outside a denied range"
                    );
                }
            }
        }
    }

    #[test]
    fn ordinary_and_caller_owned_characters_are_not_format_controls() {
        // Plain text, plus the characters callers handle themselves: Cc
        // controls and the Zl/Zp separators must stay OUT of the shared
        // Cf list (the crash scrubber truncates at them instead of
        // stripping, and folding them in here would change its output).
        for c in [
            'a', 'é', ' ', '\u{0007}', '\u{0085}', '\u{2028}', '\u{2029}',
        ] {
            assert!(
                !is_format_control(c),
                "U+{:04X} must not be a shared format control",
                c as u32
            );
        }
    }
}
