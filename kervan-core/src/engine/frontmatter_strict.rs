//! Strict frontmatter splitting for ADRs and rule files.
//!
//! `discovery::frontmatter::split_frontmatter` intentionally recovers
//! unterminated blocks by treating the remainder as YAML. ADRs and rule files
//! must instead keep the whole document as body unless a well-formed closing
//! delimiter exists, and a malformed first delimiter must never be skipped in
//! favour of a later `---`/`...` line in the body (#1286).

use crate::discovery::frontmatter::split_frontmatter;

/// Split a closed `---` frontmatter block, returning `(yaml, body)`.
///
/// Returns `None` when the opening delimiter is absent, malformed, or
/// unterminated, or when the first delimiter-looking line after the opening
/// is not exactly `---` or `...`.
pub(super) fn split_closed_frontmatter(content: &str) -> Option<(String, &str)> {
    let trimmed = content.trim_start();
    let nl = trimmed.find('\n')?;
    if trimmed[..nl].trim_end() != "---" {
        return None;
    }
    let rest = &trimmed[nl + 1..];
    let first_candidate = rest.split('\n').find(|line| {
        let line = line.trim_end();
        line.starts_with("---") || line == "..."
    })?;
    if !matches!(first_candidate.trim_end(), "---" | "...") {
        return None;
    }
    match split_frontmatter(trimmed) {
        (Some(yaml), body) => Some((yaml, body)),
        (None, _) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_malformed_delimiter_even_with_later_closing_line() {
        for input in [
            "---\ntitle: X\n---abc\nBody\n---\n",
            "---\ntitle: X\n----\nBody\n...\n",
            "---\ntitle: X\n---foo\nBody\n---\n",
        ] {
            assert_eq!(split_closed_frontmatter(input), None, "{input}");
        }
    }

    #[test]
    fn accepts_leading_whitespace_and_closed_block() {
        let (yaml, body) = split_closed_frontmatter("\n---\ntitle: X\n---\nBody\n").unwrap();
        assert_eq!(yaml, "title: X");
        assert_eq!(body, "Body\n");
    }
}
