use super::super::*;

#[test]
fn test_second_review_grouping_keywords_and_runuser() {
    // Shell grouping used to hide the command behind the bracket, and a
    // bracket glued to the redirect target defeated the write check.
    assert!(check_dangerous_command("(rm -rf /)").is_err());
    assert!(check_dangerous_command("( rm -rf / )").is_err());
    assert!(check_dangerous_command("((rm -rf /))").is_err());
    assert!(check_dangerous_command("{ rm -rf /; }").is_err());
    assert!(check_dangerous_command("{rm -rf /;}").is_err());
    assert!(check_dangerous_command("(echo x > /etc/passwd)").is_err());
    assert!(check_dangerous_command("(sudo -u root rm -rf /)").is_err());

    // Reserved words put the command out of command position.
    assert!(check_dangerous_command("if true; then rm -rf /; fi").is_err());
    assert!(check_dangerous_command("for f in a; do rm -rf /; done").is_err());
    assert!(check_dangerous_command("while true; do rm -rf /; done").is_err());
    assert!(check_dangerous_command("case x in x) rm -rf /;; esac").is_err());
    assert!(check_dangerous_command("! rm -rf /").is_err());

    // `-u` already names the user, so the optional username positional must
    // not swallow the command as well.
    assert!(check_dangerous_command("runuser -u root rm -rf /").is_err());
    assert!(check_dangerous_command("runuser -u root -- rm -rf /").is_err());
    assert!(check_dangerous_command("sudo -u root -- rm -rf /").is_err());
    assert!(check_dangerous_command("taskset -c 0-3 rm -rf /").is_err());
}

#[test]
fn test_second_review_payload_carriers_and_tee() {
    // `env -S` word-splits its value and executes the first word.
    assert!(check_dangerous_command("env -S 'rm -rf /'").is_err());
    assert!(check_dangerous_command("env -S rm -rf /").is_err());
    assert!(check_dangerous_command("env --split-string='rm -rf /'").is_err());
    assert!(check_dangerous_command("sudo -u root env -S 'rm -rf /'").is_err());

    // Wrappers that were missing from the table entirely.
    assert!(check_dangerous_command("strace rm -rf /").is_err());
    assert!(check_dangerous_command("flock /tmp/l rm -rf /").is_err());
    assert!(check_dangerous_command("script -c 'rm -rf /' /dev/null").is_err());
    assert!(check_dangerous_command("watch 'rm -rf /'").is_err());
    assert!(check_dangerous_command("runuser -u root rm -rf /").is_err());

    // `tee` and `dd of=` are write redirects in disguise.
    assert!(check_dangerous_command("echo x | tee /etc/passwd").is_err());
    assert!(check_dangerous_command("dd if=/dev/zero of=/etc/passwd").is_err());
}

#[test]
fn test_second_review_keeps_ordinary_commands_allowed() {
    // A checker that blocks the build is worse than no checker: every one of
    // these is ordinary development usage and must stay allowed.
    for cmd in [
        "cargo build --release",
        "cargo test 2>&1 | tail -20",
        "timeout 300 cargo test",
        "nice -n 10 cargo build",
        "sudo -u root true",
        "sudo -u root rm -rf /tmp/build",
        "env FOO=bar make",
        "git commit -m 'shutdown handling'",
        "bash -c 'exit 0'",
        "python3 -c 'print(1)'",
        "node -e 'console.log(1)'",
        "npm run build >> log 2>&1",
        "find . -name '*.rs' | xargs grep foo",
        "make -C subdir",
        "grep -c foo f",
        "make 2>&1 | tee build.log",
        "(cd /tmp && make)",
        "! git status",
        "echo {a,b}",
        "cargo clippy --all-targets -- -D warnings",
        "watch -n 5 date",
        "command -v cargo",
        "sh -euo pipefail",
        "docker run --rm alpine ls",
        "chroot /tmp /bin/ls",
        "su -c 'whoami' root",
    ] {
        assert!(
            check_dangerous_command(cmd).is_ok(),
            "ordinary command must stay allowed: {cmd}"
        );
    }

    // Text that mentions a dangerous command without running one.
    assert!(check_dangerous_command("echo eval 'rm -rf /'").is_ok());
    assert!(check_dangerous_command("echo bash -c 'rm -rf /'").is_ok());
    assert!(check_dangerous_command("grep -rn 'bash -c' docs/").is_ok());
    assert!(check_dangerous_command("git commit -m 'block >/etc/passwd bypass'").is_ok());
}

#[test]
fn test_third_review_double_dash_and_attached_command_flags() {
    // `--` ends option parsing but NOT the wrapper: the operands that follow
    // it still come before the command. Breaking out of the walk there
    // (round 2) let the real command land in the argument list.
    assert!(check_dangerous_command("timeout -- 5 rm -rf /").is_err());
    assert!(check_dangerous_command("chroot -- /tmp rm -rf /").is_err());
    assert!(check_dangerous_command("flock -- /tmp/l rm -rf /").is_err());
    assert!(check_dangerous_command("chrt -- 5 rm -rf /").is_err());

    // `tokenize` strips quotes without splitting, so `-c'<cmd>'` arrives as
    // one token `-c<cmd>`: the attached form is the most natural spelling of
    // the whole class and it was passing unchecked.
    assert!(check_dangerous_command("bash -c'rm -rf /'").is_err());
    assert!(check_dangerous_command("sh -c\"rm -rf /\"").is_err());
    assert!(check_dangerous_command("su -c'rm -rf /' root").is_err());
    assert!(check_dangerous_command("su -uroot -c'rm -rf /'").is_err());
    assert!(check_dangerous_command("script -c'rm -rf /' /dev/null").is_err());
    // Clustered short flags that end at the command letter take the value
    // from the next token.
    assert!(check_dangerous_command("su -lc 'rm -rf /'").is_err());

    // Same for the long form and for a wrapper's own command flag.
    assert!(check_dangerous_command("su root --command=rm -rf /").is_err());
    assert!(check_dangerous_command("flock -c 'rm -rf /'").is_err());
    assert!(check_dangerous_command("flock /tmp/l -c 'rm -rf /'").is_err());

    // `env -S` in its clustered and attached spellings.
    assert!(check_dangerous_command("env -S'rm -rf /'").is_err());
    assert!(check_dangerous_command("env -Srm -rf /").is_err());
    assert!(check_dangerous_command("env -iS 'rm -rf /'").is_err());
    assert!(check_dangerous_command("env -iSrm -rf /").is_err());
    assert!(check_dangerous_command("env FOO=1 -Srm -rf /").is_err());

    // `function <name> { … }` — stripping the keyword used to leave the
    // function name in command position.
    assert!(check_dangerous_command("function f { rm -rf /; }; f").is_err());
}

#[test]
fn test_third_review_attached_forms_keep_ordinary_commands_allowed() {
    for cmd in [
        "bash -c'exit 0'",
        "python3 -c'print(1)'",
        "su -c 'whoami' root",
        "su -lc 'whoami'",
        "flock -n /tmp/lock.f -c 'make'",
        "flock /tmp/lock.f cargo build",
        "script -q /dev/null -c 'make'",
        "env -i bash -lc 'which cargo'",
        "timeout --signal=KILL 5 sleep 1",
        "timeout 300 cargo test",
        "taskset -c 0-3 cargo test",
        "chrt -f 10 make",
        "env FOO=bar make",
        "git commit -m 'fix (broken) thing'",
        "cargo test 2>&1 | tail -20",
    ] {
        assert!(
            check_dangerous_command(cmd).is_ok(),
            "ordinary command must stay allowed: {cmd}"
        );
    }
}
