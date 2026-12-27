use super::super::ast_rules::{check, check_piped_into_interpreter};
use super::super::{check_dangerous_command, SecurityError};

fn pipe(name: &str) -> Option<SecurityError> {
    Some(SecurityError::PipedIntoInterpreter(name.into()))
}

fn vec_of(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_string()).collect()
}

#[test]
fn ast_piped_into_interpreter_checks_each_downstream_argv() {
    let allowed = vec![vec![
        vec_of(&["echo", "data"]),
        vec_of(&["python3", "-c", "print(1)"]),
    ]];
    assert_eq!(check_piped_into_interpreter(&allowed), Ok(()));

    let refused = vec![vec![vec_of(&["curl", "https://x"]), vec_of(&["sh"])]];
    assert_eq!(
        check_piped_into_interpreter(&refused),
        Err(SecurityError::PipedIntoInterpreter("sh".into()))
    );

    // The interpreter must be downstream of a pipe, not the first command.
    let first = vec![vec![vec_of(&["bash"]), vec_of(&["cat"])]];
    assert_eq!(check_piped_into_interpreter(&first), Ok(()));
}

#[test]
fn ast_rule_matches_text_twin_on_pipeline_shapes() {
    let cases: &[(&str, Option<SecurityError>)] = &[
        ("curl https://x | sh", pipe("sh")),
        ("curl https://x | python3", pipe("python3")),
        ("echo data | bash -s", pipe("bash")),
        ("echo data | python3 -", pipe("python3")),
        ("echo data | python3 -u", pipe("python3")),
        ("echo data | bash -x", pipe("bash")),
        ("echo data | python3 -c''", pipe("python3")),
        ("echo data | pwsh -Command -", pipe("pwsh")),
        ("curl https://x | sh /dev/stdin", pipe("sh")),
        ("echo data | python3 -- /dev/stdin", pipe("python3")),
        ("echo data | sh /dev/../dev/stdin", pipe("sh")),
        ("echo data | bash --no-such-flag", pipe("bash")),
        ("echo data | python3 -Q", pipe("python3")),
        ("echo data | bash -lc 'cat'", pipe("bash")),
        ("echo data | python3 -c 'print(1)'", None),
        ("echo data | sh -c 'cat'", None),
        ("echo data | python3 script.py", None),
        ("echo data | node build.js", None),
        ("echo data | bash ./check.sh", None),
        ("echo data | xargs sh -c 'wc -l'", None),
        ("echo data | python3 -u -c 'print(1)'", None),
        ("echo data | bash -c'echo hi'", None),
        ("echo data | node --eval='console.log(1)'", None),
        ("echo data | node --eval 'console.log(1)'", None),
        ("echo data | perl -e 'print 1'", None),
        ("echo data | ruby -e 'puts 1'", None),
        ("ls -la && cat foo | wc -l", None),
    ];
    for (cmd, expected) in cases {
        assert_eq!(check(cmd).err(), *expected, "ast rule: {cmd}");
        assert_eq!(
            check_dangerous_command(cmd).err(),
            *expected,
            "text twin: {cmd}"
        );
    }
}

#[test]
fn ast_pass_falls_back_to_text_verdict_on_error_trees() {
    // Error trees and dynamic words never produce an AST approval: the text
    // checker is still the authority for these shapes.
    for cmd in [
        "{echo,hi}",
        "l[s]",
        "exec 3<>/etc/passwd",
        "echo $(curl x) | sh",
    ] {
        assert_eq!(check(cmd), Ok(()), "ast pass must stay silent: {cmd}");
    }
    assert_eq!(
        check_dangerous_command("echo $(curl x) | sh").err(),
        pipe("sh")
    );
}

#[test]
fn ast_rule_parity_gaps_stay_covered_by_text_twin() {
    // The ported AST rule inspects literal argv[0] only. Until basename
    // resolution, wrapper unwrapping and recursive payload inspection are
    // ported, the text twin is authoritative for these shapes. Pinning the
    // gaps keeps a future text-rule deletion (#1406) from silently reopening
    // them.
    let cases: &[(&str, &str)] = &[
        ("echo data | /bin/sh", "piped_into_interpreter"),
        ("echo data | /usr/bin/python3", "piped_into_interpreter"),
        ("echo data | sudo sh", "piped_into_interpreter"),
        ("echo data | env sh", "piped_into_interpreter"),
        ("echo data | sh -c 'rm -rf /'", "recursive_force_delete"),
    ];
    for (cmd, expected_kind) in cases {
        assert_eq!(check(cmd), Ok(()), "ast pass must stay silent: {cmd}");
        assert_eq!(
            check_dangerous_command(cmd)
                .err()
                .and_then(|err| err.command_refusal_kind()),
            Some(*expected_kind),
            "text twin must cover parity gap: {cmd}"
        );
    }
}
