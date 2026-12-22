//! Regression tests for `parse_rule_file` frontmatter handling (#1286).

use super::parse_rule_file;

#[test]
fn parses_frontmatter_with_quote_pair_and_crlf() {
    let rule = parse_rule_file("---\r\npaths: 'src/**/*.rs'\r\n---\r\nBody\r\n");
    assert_eq!(rule.paths_pattern.as_deref(), Some("src/**/*.rs"));
    assert_eq!(rule.content, "Body");
    let empty = parse_rule_file("---\n---\nBody");
    assert_eq!((empty.paths_pattern, empty.content), (None, "Body".into()));
}

#[test]
fn rejects_unterminated_and_malformed_delimiters() {
    for bad in [
        "----\np: a\n---\nB",
        "---foo\np: a\n---\nB",
        "---\np: a\n---abc\nB",
        "---\np: a\nB",
        "---\np: a\n---abc\nB\n---\n",
        "---\np: a\n----\nB\n...\n",
    ] {
        let rule = parse_rule_file(bad);
        assert_eq!(rule.paths_pattern, None, "{bad}");
        assert!(rule.content.contains("p:"), "{bad}");
    }
}
