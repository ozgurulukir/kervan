//! Shared CLI flag-parsing primitives (#1289).

/// True for tokens that look like flags (`-h`, `--json`), except bare `-`
/// (the stdin convention) and negative numbers (`-5`), which are values.
pub fn is_flag_like(token: &str) -> bool {
    token.starts_with('-') && token != "-" && !token[1..].starts_with(|c: char| c.is_ascii_digit())
}

/// Split `--flag=value` into `(flag, Some(value))`; other tokens yield
/// `(token, None)`. An empty inline value stays `Some("")` so callers can
/// reject it with a flag-specific error.
pub fn split_flag_eq(token: &str) -> (&str, Option<&str>) {
    match token.split_once('=') {
        Some((flag, value)) => (flag, Some(value)),
        None => (token, None),
    }
}

/// Outcome of reading a value-taking flag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValueOutcome<'a> {
    /// A non-empty value that is not flag-like.
    Found(&'a str),
    /// An explicitly empty value (`--flag=` or `--flag ""`).
    Empty,
    /// No next argument, or the next argument looks like a flag.
    Missing,
}

/// Read a value-taking flag at `args[index]` in `--flag value` or
/// `--flag=value` form. Returns `(outcome, tokens_consumed)` when
/// `args[index]` names `flag`; `None` otherwise.
pub fn take_value_flag<'a>(
    args: &'a [String],
    index: usize,
    flag: &str,
) -> Option<(ValueOutcome<'a>, usize)> {
    let token = args.get(index)?.as_str();
    let (name, inline) = split_flag_eq(token);
    if name != flag {
        return None;
    }
    if let Some(value) = inline {
        return Some((
            if value.is_empty() {
                ValueOutcome::Empty
            } else {
                ValueOutcome::Found(value)
            },
            1,
        ));
    }
    match args.get(index + 1).map(String::as_str) {
        Some(value) if is_flag_like(value) => Some((ValueOutcome::Missing, 1)),
        Some("") => Some((ValueOutcome::Empty, 2)),
        Some(value) => Some((ValueOutcome::Found(value), 2)),
        None => Some((ValueOutcome::Missing, 1)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_string()).collect()
    }

    #[test]
    fn is_flag_like_excludes_bare_dash() {
        assert!(is_flag_like("-h"));
        assert!(is_flag_like("--json"));
        assert!(is_flag_like("--tier="));
        assert!(!is_flag_like("-"));
        assert!(!is_flag_like("value"));
        assert!(!is_flag_like(""));
        assert!(!is_flag_like("-5"));
        assert!(!is_flag_like("-1.5"));
    }

    #[test]
    fn split_flag_eq_preserves_empty_inline_values() {
        assert_eq!(split_flag_eq("--host=0.0.0.0"), ("--host", Some("0.0.0.0")));
        assert_eq!(split_flag_eq("--host="), ("--host", Some("")));
        assert_eq!(split_flag_eq("--host"), ("--host", None));
        assert_eq!(split_flag_eq("-h"), ("-h", None));
    }

    #[test]
    fn take_value_flag_accepts_both_forms_and_refuses_flags_as_values() {
        let space = args(&["--cwd", "/ws", "--json"]);
        assert_eq!(
            take_value_flag(&space, 0, "--cwd"),
            Some((ValueOutcome::Found("/ws"), 2))
        );
        let inline = args(&["--cwd=/ws"]);
        assert_eq!(
            take_value_flag(&inline, 0, "--cwd"),
            Some((ValueOutcome::Found("/ws"), 1))
        );
        assert_eq!(take_value_flag(&inline, 0, "--model"), None);
        assert_eq!(
            take_value_flag(&args(&["--cwd", "-h"]), 0, "--cwd"),
            Some((ValueOutcome::Missing, 1))
        );
        assert_eq!(
            take_value_flag(&args(&["--cwd"]), 0, "--cwd"),
            Some((ValueOutcome::Missing, 1))
        );
    }

    #[test]
    fn take_value_flag_distinguishes_explicit_empty_values() {
        assert_eq!(
            take_value_flag(&args(&["--host="]), 0, "--host"),
            Some((ValueOutcome::Empty, 1))
        );
        assert_eq!(
            take_value_flag(&args(&["--host", ""]), 0, "--host"),
            Some((ValueOutcome::Empty, 2))
        );
    }
}
