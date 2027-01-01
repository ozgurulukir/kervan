//! Shell-usage parser tests (#886): program extraction + shape bitmask.

use super::super::*;

fn programs(cmd: &str) -> Vec<String> {
    shell_usage_of(cmd).0
}

fn mask(cmd: &str) -> u32 {
    shell_usage_of(cmd).1
}

// === Acceptance #1 =====================================================
#[test]
fn shell_usage_git_pipe_head() {
    let (programs, mask) = shell_usage_of("git status | head");
    assert_eq!(programs, ["git", "head"]);
    assert_ne!(mask & SHAPE_PIPE, 0, "pipe bit set");
    assert_eq!(mask & SHAPE_CHAIN, 0, "chain clear for a single pipe");
    assert_eq!(mask & SHAPE_CONTROL, 0);
}

#[test]
fn shell_usage_simple() {
    let (programs, mask) = shell_usage_of("cargo build");
    assert_eq!(programs, ["cargo"]);
    assert_eq!(mask, 0);
}

#[test]
fn shell_usage_chain_semicolon() {
    assert_eq!(programs("a; b"), ["a", "b"]);
    assert_ne!(mask("a; b") & SHAPE_CHAIN, 0);
    assert_eq!(mask("a; b") & SHAPE_BACKGROUND, 0);
}

#[test]
fn shell_usage_and_chain_not_background() {
    assert_eq!(programs("a && b"), ["a", "b"]);
    assert_ne!(mask("a && b") & SHAPE_CHAIN, 0);
    assert_eq!(mask("a && b") & SHAPE_BACKGROUND, 0);
}

#[test]
fn shell_usage_background() {
    assert_eq!(programs("a &"), ["a"]);
    assert_ne!(mask("a &") & SHAPE_BACKGROUND, 0);
    assert_eq!(mask("a &") & SHAPE_CHAIN, 0);
}

#[test]
fn shell_usage_or_chain() {
    assert_eq!(programs("a || b"), ["a", "b"]);
    assert_ne!(mask("a || b") & SHAPE_CHAIN, 0);
    assert_eq!(mask("a || b") & SHAPE_PIPE, 0);
}

#[test]
fn shell_usage_pipe_and() {
    assert_eq!(programs("a |& b"), ["a", "b"]);
    assert_ne!(mask("a |& b") & SHAPE_PIPE, 0);
    assert_eq!(mask("a |& b") & SHAPE_REDIRECT, 0);
    assert_eq!(mask("a |& b") & SHAPE_BACKGROUND, 0);
}

// === BLOCKING 1: arithmetic pre-pass ===================================
#[test]
fn shell_usage_arithmetic_subst_only() {
    let (programs, mask) = shell_usage_of("echo $((count + 1))");
    assert_eq!(programs, ["echo"], "arithmetic body must not surface count");
    assert_ne!(mask & SHAPE_SUBST, 0);
    assert_eq!(mask & SHAPE_SUBSHELL, 0);
}

#[test]
fn shell_usage_arithmetic_nested() {
    assert_eq!(programs("echo $(( $(n) + 1 ))"), ["echo"]);
    assert_ne!(mask("echo $(( $(n) + 1 ))") & SHAPE_SUBST, 0);
}

#[test]
fn shell_usage_arithmetic_inner_ops_ignored() {
    let (programs, mask) = shell_usage_of("echo $((1 > 2))");
    assert_eq!(programs, ["echo"]);
    assert_ne!(mask & SHAPE_SUBST, 0);
    assert_eq!(mask & SHAPE_REDIRECT, 0, "interior > is not a redirect");
}

#[test]
fn shell_usage_arithmetic_nested_parens() {
    let (programs, mask) = shell_usage_of("echo $(((1+2)*3))");
    assert_eq!(programs, ["echo"]);
    assert_ne!(mask & SHAPE_SUBST, 0);
    assert_eq!(mask & SHAPE_SUBSHELL, 0);
}

#[test]
fn shell_usage_subst_unquoted() {
    let (programs, mask) = shell_usage_of("echo $(git rev-parse HEAD)");
    assert_eq!(programs, ["echo", "git"]);
    assert_ne!(mask & SHAPE_SUBST, 0);
}

#[test]
fn shell_usage_subst_in_double_quotes() {
    // A quoted `$(...)` still substitutes: SUBST fires, but the body is not a
    // separate program (`git` must never surface).
    let (programs, mask) = shell_usage_of("echo \"$(git rev-parse HEAD)\"");
    assert_eq!(programs, ["echo"]);
    assert_ne!(mask & SHAPE_SUBST, 0);
}

#[test]
fn shell_usage_arithmetic_in_double_quotes() {
    let (programs, mask) = shell_usage_of("echo \"$((1+2))\"");
    assert_eq!(programs, ["echo"]);
    assert_ne!(mask & SHAPE_SUBST, 0);
    assert_eq!(mask & SHAPE_SUBSHELL, 0);
}

// === BLOCKING 2: redirection stripping =================================
#[test]
fn shell_usage_redirect() {
    for cmd in [
        "cmd > out",
        "cmd >>log",
        "cmd 2>&1",
        "cmd <&3",
        "cmd &> out",
        "cmd &>out",
        "cmd >& out",
        "cmd >&out",
    ] {
        let (programs, mask) = shell_usage_of(cmd);
        assert_eq!(programs, ["cmd"], "programs for {cmd:?}");
        assert_ne!(mask & SHAPE_REDIRECT, 0, "redirect bit for {cmd:?}");
        assert_eq!(mask & SHAPE_BACKGROUND, 0, "not background for {cmd:?}");
    }
}

#[test]
fn shell_usage_subshell() {
    let (programs, mask) = shell_usage_of("(cd /tmp && ls)");
    assert_eq!(programs, ["cd", "ls"]);
    assert_ne!(mask & SHAPE_SUBSHELL, 0);
    assert_ne!(mask & SHAPE_CHAIN, 0);
}

#[test]
fn shell_usage_for_header_skipped() {
    let (programs, mask) = shell_usage_of("for f in a b; do wc -l \"$f\"; done");
    assert_eq!(programs, ["wc"], "loop variable f must not be a program");
    assert_ne!(mask & SHAPE_CONTROL, 0);
}

#[test]
fn shell_usage_while_header_executes() {
    let programs = programs("while read l; do echo $l; done");
    assert!(programs.iter().any(|p| p == "read"));
    assert!(programs.iter().any(|p| p == "echo"));
    assert_ne!(mask("while read l; do echo $l; done") & SHAPE_CONTROL, 0);
}

#[test]
fn shell_usage_case_header_skipped() {
    let (programs, mask) = shell_usage_of("case $1 in a) echo a;; esac");
    assert_eq!(programs, ["echo"]);
    assert_ne!(mask & SHAPE_CONTROL, 0);
}

#[test]
fn shell_usage_xargs_peels_to_inner() {
    assert_eq!(programs("xargs -n1 bash -c 'echo hi'"), ["bash"]);
}

#[test]
fn shell_usage_env_assignment_skipped() {
    assert_eq!(programs("FOO=bar make"), ["make"]);
}

#[test]
fn shell_usage_assignment_before_subst() {
    assert_eq!(programs("x=$(git s)"), ["git"]);
}

#[test]
fn shell_usage_pipe_in_quotes_literal() {
    assert_eq!(programs("echo 'a | b'"), ["echo"]);
    assert_eq!(mask("echo 'a | b'") & SHAPE_PIPE, 0);
}

#[test]
fn shell_usage_non_alnum_program_dropped() {
    assert_eq!(programs("[ -f x ] && echo ok"), ["echo"]);
    assert_ne!(mask("[ -f x ] && echo ok") & SHAPE_CHAIN, 0);
}

#[test]
fn shell_usage_quoted_sql_parentheses_not_subshell() {
    // #1549: parentheses inside a quoted SQL argument are literal text.
    for cmd in [
        "sqlite3 db \"SELECT COUNT(*) FROM t\"",
        "sqlite3 db 'SELECT COUNT(*) FROM t'",
        "sqlite3 db \"SELECT * FROM t WHERE a IN (SELECT x FROM y)\"",
    ] {
        let (programs, mask) = shell_usage_of(cmd);
        assert_eq!(programs, ["sqlite3"], "programs for {cmd:?}");
        assert_eq!(mask & SHAPE_SUBSHELL, 0, "no subshell for {cmd:?}");
        assert_eq!(mask & SHAPE_SUBST, 0, "no substitution for {cmd:?}");
    }
}

#[test]
fn shell_usage_unquoted_subshell_and_subst_still_flagged() {
    let (_, mask) = shell_usage_of("(cd /tmp && ls)");
    assert_ne!(mask & SHAPE_SUBSHELL, 0);
    let (_, mask) = shell_usage_of("echo $(git rev-parse HEAD)");
    assert_ne!(mask & SHAPE_SUBST, 0);
    let (_, mask) = shell_usage_of("sqlite3 db SELECT COUNT(*) FROM t");
    assert_ne!(mask & SHAPE_SUBSHELL, 0, "unquoted parens still flag");
}

#[test]
fn shell_usage_control_keyword_after_leading_space() {
    // `first_word` must trim leading whitespace so a control keyword that opens
    // a later segment (`a; if …`) is still detected.
    assert_ne!(mask("a; if x; then b; fi") & SHAPE_CONTROL, 0);
}
