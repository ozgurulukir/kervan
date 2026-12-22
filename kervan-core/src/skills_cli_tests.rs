// Regression tests for `skills_cli` flag parsing (#1289).

use super::parse_install_args;

fn args(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| (*w).to_string()).collect()
}

#[test]
fn install_rejects_empty_inline_source() {
    let err = parse_install_args(&args(&["--bundled", "--source="])).unwrap_err();
    assert!(err.contains("--source requires a directory"), "{err}");
}

#[test]
fn install_rejects_empty_space_form_source() {
    let err = parse_install_args(&args(&["--bundled", "--source", ""])).unwrap_err();
    assert!(err.contains("--source requires a directory"), "{err}");
}

#[test]
fn install_does_not_swallow_short_or_long_flags_as_source() {
    for next in ["--json", "-h"] {
        let err = parse_install_args(&args(&["--bundled", "--source", next])).unwrap_err();
        assert!(err.contains("--source requires a directory"), "{err}");
    }
}

#[test]
fn install_last_source_occurrence_wins() {
    let parsed = parse_install_args(&args(&[
        "--bundled",
        "--source=/first",
        "--source",
        "/second",
    ]))
    .unwrap();
    assert_eq!(parsed.source, std::path::PathBuf::from("/second"));
}
