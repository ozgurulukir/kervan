//! Regression tests for `DecisionExtractor::parse_frontmatter` (#1286).

use super::DecisionExtractor;

#[test]
fn parse_frontmatter_edge_cases() {
    let (t, s, b) = DecisionExtractor::parse_frontmatter(
        "---\r\ntitle: \"A: B\"\r\nstatus: 'Proposed'\r\n---\r\nBody\r\n",
    );
    assert_eq!(
        (t.as_deref(), s.as_deref(), b.as_str()),
        (Some("A: B"), Some("Proposed"), "Body\r\n")
    );
    assert_eq!(
        DecisionExtractor::parse_frontmatter("---\n---\n"),
        (None, None, String::new())
    );
    for bad in [
        "----\ntitle: X\n---\n",
        "---foo\ntitle: X\n---\n",
        "---\ntitle: X\n---abc\nBody",
        "---\ntitle: X\n",
        "---\ntitle: X\n---abc\nBody\n---\n",
        "---\ntitle: X\n----\nBody\n...\n",
    ] {
        assert_eq!(
            DecisionExtractor::parse_frontmatter(bad),
            (None, None, bad.to_string()),
            "{bad}"
        );
    }
    let (t, s, b) =
        DecisionExtractor::parse_frontmatter("\n---\ntitle: X\nstatus: Proposed\n---\nBody\n");
    assert_eq!(
        (t.as_deref(), s.as_deref(), b.as_str()),
        (Some("X"), Some("Proposed"), "Body\n")
    );
}
