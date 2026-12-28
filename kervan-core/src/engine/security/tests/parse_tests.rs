use super::super::parse::{parse_bash, parse_powershell, word_only_pipelines};

fn word_only_command_sequence(source: &str) -> Option<Vec<Vec<String>>> {
    word_only_pipelines(source).map(|groups| groups.into_iter().flatten().collect())
}

fn argv(commands: &[Vec<String>]) -> Vec<Vec<&str>> {
    commands
        .iter()
        .map(|cmd| cmd.iter().map(String::as_str).collect())
        .collect()
}

#[test]
fn word_only_sequence_extracts_chained_and_piped_commands() {
    let sequence = word_only_command_sequence("ls -la && cat foo | wc -l").expect("word-only");
    assert_eq!(
        argv(&sequence),
        vec![vec!["ls", "-la"], vec!["cat", "foo"], vec!["wc", "-l"],]
    );
    assert_eq!(
        word_only_pipelines("echo a | cat | wc -l").expect("pipelines"),
        vec![vec![vec!["echo", "a"], vec!["cat"], vec!["wc", "-l"],]]
    );
}

#[test]
fn word_only_sequence_rejects_non_word_nodes() {
    // Command substitution, write redirection, and a subshell chained with &&.
    assert_eq!(word_only_command_sequence("echo $(curl x)"), None);
    assert_eq!(word_only_command_sequence("echo hi > /etc/passwd"), None);
    assert_eq!(word_only_command_sequence("echo a && (echo b)"), None);
    assert_eq!(word_only_command_sequence("echo a 2>&1"), None);
    assert_eq!(
        word_only_command_sequence("for f in a; do echo $f; done"),
        None
    );
    assert_eq!(word_only_command_sequence("echo hi # comment"), None);
    // Only `&& || ; |` join a word-only sequence; background `&` and `|&`
    // introduce operators outside the allowlist.
    assert_eq!(word_only_command_sequence("echo hi &"), None);
    assert_eq!(word_only_command_sequence("echo a & echo b"), None);
    assert_eq!(word_only_command_sequence("echo a |& cat"), None);
}

#[test]
fn word_only_sequence_rejects_dynamic_shell_words() {
    for cmd in [
        "ls *.rs",
        "echo {a,b}",
        "echo $FOO",
        "echo ${FOO}",
        "echo a\\ b",
        "rm -rf ~",
        "echo a$b",
        "echo $((1+2))",
        "echo \"$HOME\"",
        "echo \"$(curl x)\"",
    ] {
        assert_eq!(word_only_command_sequence(cmd), None, "command: {cmd}");
    }
}

#[test]
fn word_only_sequence_keeps_static_quotes_and_concatenation() {
    assert_eq!(
        word_only_command_sequence("git commit -m 'fix'").expect("quoted"),
        vec![vec!["git", "commit", "-m", "fix"]]
    );
    assert_eq!(
        word_only_command_sequence("echo \"hello world\"").expect("double-quoted"),
        vec![vec!["echo", "hello world"]]
    );
    assert_eq!(
        word_only_command_sequence("echo '' \"\"").expect("empty quotes"),
        vec![vec!["echo", "", ""]]
    );
    assert_eq!(
        word_only_command_sequence("echo 'a|b' && printf '%s' 'c'").expect("quoted operators"),
        vec![vec!["echo", "a|b"], vec!["printf", "%s", "c"]]
    );
    assert_eq!(
        word_only_command_sequence("echo data | bash -c'echo hi'").expect("concatenation"),
        vec![vec!["echo", "data"], vec!["bash", "-cecho hi"]]
    );
}

#[test]
fn parse_gate_fails_closed_on_grammar_error_trees() {
    // Valid shell that tree-sitter-bash reports as an error tree: the gate
    // must reject these rather than approve them on a partial tree.
    for cmd in ["{echo,hi}", "l[s]", "exec 3<>/etc/passwd"] {
        assert!(parse_bash(cmd).is_none(), "expected error tree: {cmd}");
        assert_eq!(word_only_command_sequence(cmd), None);
    }
    assert!(parse_bash("ls -la").is_some());
}

#[test]
fn powershell_parse_gate_fails_closed_on_error_trees() {
    // The PowerShell grammar shares the bash fail-closed gate: any syntax
    // error returns None instead of a partial tree callers could approve.
    for cmd in [
        "Get-ChildItem |",
        "$x = @{",
        "Remove-Item 'C:\\",
        "Remove-Item -Recurse -Force \"C:\\",
        "$x = @'\nunterminated",
        "Remove-Item -Recurse -Force C:\\ }",
    ] {
        assert!(
            parse_powershell(cmd).is_none(),
            "expected error tree: {cmd}"
        );
    }
    assert!(parse_powershell("Remove-Item -Recurse -Force C:\\").is_some());
    assert!(parse_powershell("$x = @'\nhello\n'@").is_some());
}

#[test]
fn parse_time_for_4kb_powershell_command() {
    let command = format!("Write-Output {}", "word ".repeat(820));
    assert!(command.len() >= 4096, "test command must be at least 4 KB");
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&tree_sitter_powershell::LANGUAGE.into())
        .expect("powershell grammar");

    let iterations = 20;
    let start = std::time::Instant::now();
    for _ in 0..iterations {
        let tree = parser.parse(&command, None).expect("parse");
        assert!(!tree.root_node().has_error());
    }
    let per_parse = start.elapsed() / iterations;
    eprintln!(
        "tree-sitter-powershell parse time for {} bytes: {:?} ({} iterations)",
        command.len(),
        per_parse,
        iterations
    );
    // Generous debug-build bound; the PR body reports the measured value.
    assert!(per_parse < std::time::Duration::from_millis(100));
}

#[test]
fn parse_time_for_4kb_command() {
    let command = format!("echo {}", "word ".repeat(820));
    assert!(command.len() >= 4096, "test command must be at least 4 KB");
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&tree_sitter_bash::LANGUAGE.into())
        .expect("bash grammar");

    let iterations = 20;
    let start = std::time::Instant::now();
    for _ in 0..iterations {
        let tree = parser.parse(&command, None).expect("parse");
        assert!(!tree.root_node().has_error());
    }
    let per_parse = start.elapsed() / iterations;
    eprintln!(
        "tree-sitter-bash parse time for {} bytes: {:?} ({} iterations)",
        command.len(),
        per_parse,
        iterations
    );
    // Generous debug-build bound; the PR body reports the measured value.
    assert!(per_parse < std::time::Duration::from_millis(100));
}
