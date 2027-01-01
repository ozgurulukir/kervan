use super::*;
use std::collections::HashSet;
use std::sync::{Arc, RwLock};
use tempfile::tempdir;

fn bash_input(cmd: &str) -> serde_json::Value {
    serde_json::json!({ "command": cmd })
}
#[test]
fn rejects_arbitrary_commands_and_inline_eval_flags() {
    let tmp = tempdir().unwrap();
    let skill_dir = tmp.path().join("my-skill");
    std::fs::create_dir_all(&skill_dir).unwrap();
    let script = skill_dir.join("script.sh");
    std::fs::write(&script, "#!/bin/sh\necho ok\n").unwrap();
    let script_str = script.display().to_string();

    let cell = Arc::new(RwLock::new(HashSet::from([skill_dir.clone()])));
    let dirs = Some(&cell);

    // Must reject inline-eval flags and arbitrary commands
    for cmd in [
        format!("ruby -e 'system \"id\"' {script_str}"),
        format!("perl -E 'say 1' {script_str}"),
        format!("node --eval 'process.exit()' {script_str}"),
        format!("python3 -m http.server {script_str}"),
        format!("rm -rf {script_str}"),
        format!("cat {script_str}"),
        format!("env sh {script_str}"),
    ] {
        assert_eq!(
            skill_script_dir_allowed(true, dirs, "Bash", &bash_input(&cmd)),
            None,
            "must reject command: {cmd}"
        );
    }

    // Must allow direct absolute executable or allowlisted interpreter with script as token 1
    assert!(
        skill_script_dir_allowed(true, dirs, "Bash", &bash_input(&script_str)).is_some(),
        "direct absolute script must be allowed"
    );
    assert!(
        skill_script_dir_allowed(
            true,
            dirs,
            "Bash",
            &bash_input(&format!("python3 {script_str} --flag"))
        )
        .is_some(),
        "allowlisted interpreter with script as token 1 must be allowed"
    );
}

#[test]
fn quoted_sql_parentheses_are_not_shell_control() {
    // #1549: `COUNT(*)` / a subquery inside a quoted argument is literal
    // text, not a subshell, so an allow glob may authorize the command.
    for cmd in [
        "sqlite3 db \"SELECT COUNT(*) FROM t\"",
        "sqlite3 db 'SELECT COUNT(*) FROM t'",
        "sqlite3 db \"SELECT * FROM t WHERE a IN (SELECT x FROM y WHERE z > 1)\"",
        "echo 'a;b'",
        "echo \"a;b\"",
        "echo 'a|b' 'c&d'",
        "echo \"price \\$5\"",
        "echo 'unterminated $(id) is literal'",
        "echo \"a\\\"b\"",
        "cargo build",
    ] {
        assert!(
            !contains_shell_control(cmd),
            "quoted literals must not trip shell control: {cmd}"
        );
    }
}

#[test]
fn unquoted_and_expanding_operators_still_trip_shell_control() {
    for cmd in [
        "(cd /tmp && ls)",
        "echo $(git rev-parse HEAD)",
        "echo \"$(git rev-parse HEAD)\"",
        "echo `id`",
        "echo \"`id`\"",
        "echo $((1 + 2))",
        "echo \"$HOME\"",
        "sqlite3 db SELECT COUNT(*) FROM t",
        "echo 'x' $(id)",
        "git status; rm -rf /",
        "git status && rm -rf /",
        "ls | head",
        "echo a > out",
        "echo \\(x\\)",
        "echo \"a\\\" $(id)\"",
        "echo \"a\\\\$(id)\"",
        "echo \"unterminated $(id)",
    ] {
        assert!(contains_shell_control(cmd), "control must trip: {cmd}");
    }
}
