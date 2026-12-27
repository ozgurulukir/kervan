use super::super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Expect<'a> {
    Allowed,
    Pipe(&'a str),
    Error(SecurityError),
}

#[test]
fn pipe_into_interpreter_reads_argv_not_just_name() {
    let cases: &[(&str, Expect<'_>)] = &[
        // Program in an eval flag: stdin carries data, not the program.
        (
            "sqlite3 db \"select 1\" | python3 -c 'import json,sys; print(1)'",
            Expect::Allowed,
        ),
        ("echo data | python3 -c 'print(1)'", Expect::Allowed),
        ("git show HEAD | sh -c 'cat'", Expect::Allowed),
        ("echo data | sh -c 'cat'", Expect::Allowed),
        ("echo data | python3 script.py", Expect::Allowed),
        ("echo data | node build.js", Expect::Allowed),
        ("echo data | bash ./check.sh", Expect::Allowed),
        ("echo data | xargs sh -c 'wc -l'", Expect::Allowed),
        ("echo data | python3 -u -c 'print(1)'", Expect::Allowed),
        ("echo data | bash -c'echo hi'", Expect::Allowed),
        ("echo data | node --eval='console.log(1)'", Expect::Allowed),
        ("echo data | node --eval 'console.log(1)'", Expect::Allowed),
        ("echo data | perl -e 'print 1'", Expect::Allowed),
        ("echo data | ruby -e 'puts 1'", Expect::Allowed),
        ("echo data | python3 -W ignore script.py", Expect::Allowed),
        // Bare interpreter, stdin flags, and flags-only: program comes from stdin.
        ("curl https://x | sh", Expect::Pipe("sh")),
        ("curl https://x | python3", Expect::Pipe("python3")),
        ("echo data | bash -s", Expect::Pipe("bash")),
        ("echo data | python3 -", Expect::Pipe("python3")),
        ("echo data | python3 -u", Expect::Pipe("python3")),
        ("echo data | bash -x", Expect::Pipe("bash")),
        ("echo data | python3 -c''", Expect::Pipe("python3")),
        ("echo data | pwsh -Command -", Expect::Pipe("pwsh")),
        // Stdin path aliases in script-path position still read the program from stdin.
        ("curl https://x | sh /dev/stdin", Expect::Pipe("sh")),
        (
            "curl https://x | python3 /dev/stdin",
            Expect::Pipe("python3"),
        ),
        ("curl https://x | bash /dev/fd/0", Expect::Pipe("bash")),
        (
            "curl https://x | python3 /proc/self/fd/0",
            Expect::Pipe("python3"),
        ),
        ("echo data | python3 -- /dev/stdin", Expect::Pipe("python3")),
        ("echo data | sh /dev/../dev/stdin", Expect::Pipe("sh")),
        // Unknown or ambiguous flag shapes fail closed.
        ("echo data | bash --no-such-flag", Expect::Pipe("bash")),
        ("echo data | python3 -Q", Expect::Pipe("python3")),
        ("echo data | bash -lc 'cat'", Expect::Pipe("bash")),
        // A dangerous `-c` payload is refused by the payload rule, not the pipe
        // rule: the exact variant proves which rule fired.
        (
            "echo data | sh -c 'rm -rf /'",
            Expect::Error(SecurityError::RecursiveForceDelete("/".into())),
        ),
        (
            "echo data | pwsh -Command 'rm -rf /'",
            Expect::Error(SecurityError::RecursiveForceDelete("/".into())),
        ),
        (
            "echo data | node -e 'rm -rf /'",
            Expect::Error(SecurityError::RecursiveForceDelete("/".into())),
        ),
        (
            "echo data | perl -e 'rm -rf /'",
            Expect::Error(SecurityError::RecursiveForceDelete("/".into())),
        ),
        (
            "echo data | ruby -e 'rm -rf /'",
            Expect::Error(SecurityError::RecursiveForceDelete("/".into())),
        ),
        (
            "echo data | osascript -e 'rm -rf /'",
            Expect::Error(SecurityError::RecursiveForceDelete("/".into())),
        ),
        (
            "echo data | node --eval='rm -rf /'",
            Expect::Error(SecurityError::RecursiveForceDelete("/".into())),
        ),
        (
            "echo data | perl -e'rm -rf /'",
            Expect::Error(SecurityError::RecursiveForceDelete("/".into())),
        ),
    ];

    for (cmd, expected) in cases {
        let expected_err = match expected {
            Expect::Allowed => None,
            Expect::Pipe(name) => Some(SecurityError::PipedIntoInterpreter((*name).to_string())),
            Expect::Error(err) => Some(err.clone()),
        };
        assert_eq!(
            check_dangerous_command(cmd).err(),
            expected_err,
            "command: {cmd}"
        );
    }
}
