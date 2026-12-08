// Pure mesh CLI argument parsing helpers (#412, #918).

use super::peers::parse_projects_value;

/// A value-taking flag must not swallow the next flag as its value: doing so
/// would silently turn that flag's own value into a positional target.
fn is_flag_like(token: &str) -> bool {
    token.starts_with('-') && token != "-"
}

fn space_form_value<'a>(args: &'a [String], index: usize) -> Option<&'a str> {
    args.get(index + 1)
        .map(String::as_str)
        .filter(|value| !is_flag_like(value))
}

pub fn parse_tier_flag(args: &[String]) -> Option<String> {
    for (i, arg) in args.iter().enumerate() {
        if arg == "--tier" {
            return space_form_value(args, i).map(str::to_string);
        } else if let Some(stripped) = arg.strip_prefix("--tier=") {
            return Some(stripped.to_string());
        }
    }
    None
}

pub fn parse_projects_flag(args: &[String]) -> Option<Vec<String>> {
    for (i, arg) in args.iter().enumerate() {
        if arg == "--projects" {
            return space_form_value(args, i).map(parse_projects_value);
        } else if let Some(stripped) = arg.strip_prefix("--projects=") {
            return Some(parse_projects_value(stripped));
        }
    }
    None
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
            skip_next = space_form_value(args, i).is_some();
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
    fn duplicate_tier_flags_first_occurrence_wins() {
        assert_eq!(
            parse_tier_flag(&args(&[
                "approve",
                "pin-123",
                "--tier",
                "worker",
                "--tier=admin"
            ])),
            Some("worker".to_string())
        );
        assert_eq!(
            parse_tier_flag(&args(&[
                "approve",
                "pin-123",
                "--tier=observer",
                "--tier",
                "worker"
            ])),
            Some("observer".to_string())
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
