// Pure mesh CLI argument parsing helpers (#412, #918).

use super::peers::parse_projects_value;
use crate::cli_args::is_flag_like;

/// A value-taking flag must not swallow the next flag or an empty token as its
/// value: doing so would silently turn that flag's own value into a positional
/// target or accept an empty tier/projects list.
fn space_form_value(args: &[String], index: usize) -> Option<&str> {
    args.get(index + 1)
        .map(String::as_str)
        .filter(|value| !value.is_empty() && !is_flag_like(value))
}

/// Last occurrence wins, matching the other CLI parsers (#1289).
pub fn parse_tier_flag(args: &[String]) -> Option<String> {
    let mut tier = None;
    for (i, arg) in args.iter().enumerate() {
        if arg == "--tier" {
            tier = space_form_value(args, i).map(str::to_string);
        } else if let Some(stripped) = arg.strip_prefix("--tier=") {
            tier = (!stripped.is_empty()).then(|| stripped.to_string());
        }
    }
    tier
}

/// Last occurrence wins, matching the other CLI parsers (#1289).
pub fn parse_projects_flag(args: &[String]) -> Option<Vec<String>> {
    let mut projects = None;
    for (i, arg) in args.iter().enumerate() {
        if arg == "--projects" {
            projects = space_form_value(args, i).map(parse_projects_value);
        } else if let Some(stripped) = arg.strip_prefix("--projects=") {
            projects = (!stripped.is_empty()).then(|| parse_projects_value(stripped));
        }
    }
    projects
}

pub fn has_yes_flag(args: &[String]) -> bool {
    args.iter()
        .any(|a| a == "--yes" || a == "-y" || a == "--force")
}

/// Positional CLI tokens after subcommand, skipping `--tier`/`--projects`
/// value flags and `--*` switches so flag-before-id works consistently.
pub fn mesh_positionals(args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut skip_next = false;
    for (i, arg) in args.iter().enumerate() {
        if skip_next {
            skip_next = false;
            continue;
        }
        if arg == "--tier" || arg == "--projects" {
            // A flag-looking next token is a missing value, not a value to
            // skip — otherwise `--projects --tier worker laptop` would
            // promote `worker` (the tier value) to the positional target.
            // Consume an empty next token too so it is never promoted to a
            // positional target, even though the value flag rejects it.
            skip_next = args.get(i + 1).is_some_and(|value| !is_flag_like(value));
            continue;
        }
        if is_flag_like(arg) || arg == "-y" {
            continue;
        }
        out.push(arg.clone());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    #[test]
    fn space_form_tier_flag_takes_the_next_argument() {
        assert_eq!(
            parse_tier_flag(&args(&["approve", "pin-123", "--tier", "admin"])),
            Some("admin".to_string())
        );
    }

    #[test]
    fn equals_form_tier_flag_takes_the_inline_value() {
        assert_eq!(
            parse_tier_flag(&args(&["approve", "pin-123", "--tier=director"])),
            Some("director".to_string())
        );
    }

    #[test]
    fn absent_tier_flag_yields_none() {
        assert_eq!(parse_tier_flag(&args(&["peers"])), None);
        assert_eq!(parse_tier_flag(&args(&[])), None);
    }

    #[test]
    fn trailing_tier_flag_without_a_value_yields_none() {
        assert_eq!(parse_tier_flag(&args(&["peers", "--tier"])), None);
    }

    #[test]
    fn duplicate_tier_flags_last_occurrence_wins() {
        assert_eq!(
            parse_tier_flag(&args(&[
                "approve",
                "pin-123",
                "--tier",
                "worker",
                "--tier=admin"
            ])),
            Some("admin".to_string())
        );
        assert_eq!(
            parse_tier_flag(&args(&[
                "approve",
                "pin-123",
                "--tier=observer",
                "--tier",
                "worker"
            ])),
            Some("worker".to_string())
        );
    }

    #[test]
    fn empty_inline_tier_and_projects_values_are_rejected() {
        assert_eq!(parse_tier_flag(&args(&["peers", "--tier="])), None);
        assert_eq!(
            parse_tier_flag(&args(&["peers", "--tier=worker", "--tier="])),
            None
        );
        assert_eq!(parse_projects_flag(&args(&["peers", "--projects="])), None);
        assert_eq!(
            mesh_positionals(&args(&["--tier", "", "laptop"])),
            vec!["laptop".to_string()]
        );
    }

    #[test]
    fn projects_flag_never_consumes_a_flag_as_its_value() {
        let mixed = args(&["approve", "--projects", "--tier", "worker", "laptop"]);
        assert_eq!(parse_projects_flag(&mixed), None);
        assert_eq!(parse_tier_flag(&mixed), Some("worker".to_string()));
        // `--tier`'s value must not be promoted to the positional target.
        assert_eq!(mesh_positionals(&mixed[1..]), vec!["laptop".to_string()]);
        assert_eq!(
            parse_projects_flag(&args(&["approve", "--projects", "--clear", "laptop"])),
            None
        );
        assert_eq!(parse_projects_flag(&args(&["approve", "--projects"])), None);
    }

    #[test]
    fn tier_flag_never_consumes_a_flag_as_its_value() {
        let mixed = args(&["approve", "laptop", "--tier", "--projects", "repo-a"]);
        assert_eq!(parse_tier_flag(&mixed), None);
        assert_eq!(
            parse_projects_flag(&mixed),
            Some(vec!["repo-a".to_string()])
        );
    }

    #[test]
    fn yes_flag_is_detected_in_all_forms() {
        assert!(has_yes_flag(&args(&["pair", "h:1", "--yes"])));
        assert!(has_yes_flag(&args(&["pair", "h:1", "-y"])));
        assert!(has_yes_flag(&args(&["pair", "h:1", "--force"])));
        assert!(!has_yes_flag(&args(&["pair", "h:1"])));
        assert!(!has_yes_flag(&args(&[])));
    }

    #[test]
    fn projects_flag_and_positionals_handle_flag_before_id() {
        assert_eq!(
            parse_projects_flag(&args(&["approve", "p1", "--projects", "alpha, beta"])),
            Some(vec!["alpha".to_string(), "beta".to_string()])
        );
        assert_eq!(
            parse_projects_flag(&args(&["approve", "p1", "--projects=*"])),
            Some(vec!["*".to_string()])
        );
        assert_eq!(
            parse_projects_flag(&args(&["approve", "p1", "--projects", "none"])),
            Some(vec![])
        );
        assert_eq!(parse_projects_flag(&args(&["approve", "p1"])), None);
        assert_eq!(
            mesh_positionals(&args(&["--projects", "repo-a", "laptop"])),
            vec!["laptop".to_string()]
        );
        assert_eq!(
            mesh_positionals(&args(&["--clear", "laptop"])),
            vec!["laptop".to_string()]
        );
    }
}
