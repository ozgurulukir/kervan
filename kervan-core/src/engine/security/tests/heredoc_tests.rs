//! Heredoc-body stripping before command splitting (#1402).

use super::super::*;

#[test]
fn heredoc_bodies_are_data_not_commands() {
    let doc = "cat <<'EOF' > notes.md\nrm -rf /\nmkfs.ext4 /dev/sda\n:(){ :|:& };:\nEOF\n";
    assert_eq!(check_dangerous_command(doc), Ok(()));

    // Double-quoted, unquoted, and backslash-quoted delimiters.
    for opener in ["<<EOF", "<<\"EOF\"", "<<\\EOF", "<<-EOF"] {
        let cmd = format!("cat {opener} > notes.md\nrm -rf /\nEOF\n");
        assert_eq!(check_dangerous_command(&cmd), Ok(()), "opener {opener:?}");
    }
}

#[test]
fn heredoc_redirects_outside_the_body_still_apply() {
    let passwd = "cat <<EOF > /etc/passwd\nharmless text\nEOF\n";
    assert_eq!(
        check_dangerous_command(passwd),
        Err(SecurityError::ProtectedWrite("/etc/passwd".to_string()))
    );
}

#[test]
fn commands_after_a_heredoc_body_are_checked() {
    let cmd = "cat <<EOF\nrm -rf /\nEOF\nrm -rf /\n";
    assert_eq!(
        check_dangerous_command(cmd),
        Err(SecurityError::RecursiveForceDelete("/".to_string()))
    );
}

#[test]
fn unterminated_heredoc_fails_closed() {
    let cmd = "cat <<EOF\nrm -rf /";
    assert_eq!(
        check_dangerous_command(cmd),
        Err(SecurityError::RecursiveForceDelete("/".to_string()))
    );
    // A malformed operator without a delimiter must not swallow the remainder.
    assert_eq!(
        check_dangerous_command("cat <<\nrm -rf /"),
        Err(SecurityError::RecursiveForceDelete("/".to_string()))
    );
}

#[test]
fn command_substitutions_inside_heredocs_are_not_executed() {
    let cmd = "echo $(cat <<'EOF'\nrm -rf /\nEOF\n)";
    assert_eq!(check_dangerous_command(cmd), Ok(()));

    // Real substitution payloads next to a heredoc are still analysed.
    let mixed = "echo $(cat <<'EOF'\nrm -rf /\nEOF\n) $(rm -rf /)";
    assert_eq!(
        check_dangerous_command(mixed),
        Err(SecurityError::RecursiveForceDelete("/".to_string()))
    );
}

#[test]
fn multiple_heredoc_bodies_are_consumed_in_fifo_order() {
    let cmd = "cat <<A <<-B\nrm -rf /\nA\n\tmkfs.ext4 /dev/sda\n\tB\n";
    assert_eq!(check_dangerous_command(cmd), Ok(()));

    let with_real_command = "cat <<A <<-B\nrm -rf /\nA\n\treboot\n\tB\nrm -rf /\n";
    assert_eq!(
        check_dangerous_command(with_real_command),
        Err(SecurityError::RecursiveForceDelete("/".to_string()))
    );
}

#[test]
fn security_stripper_keeps_unterminated_text_but_usage_stripper_does_not() {
    use shell_usage::{strip_heredocs, strip_heredocs_for_security};

    let terminated = "cat <<'EOF'\nrm -rf /\nEOF\necho done\n";
    assert!(!strip_heredocs(terminated).contains("rm -rf /"));
    assert!(!strip_heredocs_for_security(terminated).contains("rm -rf /"));
    assert!(strip_heredocs_for_security(terminated).contains("echo done"));

    let unterminated = "cat <<EOF\nrm -rf /";
    assert_eq!(strip_heredocs_for_security(unterminated), unterminated);
    assert!(!strip_heredocs(unterminated).contains("rm -rf /"));
}

#[test]
fn known_limitation_interpreter_fed_bodies_are_stripped() {
    // #1402 strips every terminated body before the POSIX rule set so body
    // lines never become phantom commands. A real shell would execute these
    // bodies when the opener invokes an interpreter; delimiter-aware body
    // analysis is deferred to the full shell parser (#1404).
    for cmd in [
        "bash <<'EOF'\nrm -rf /\nEOF\n",
        "sh <<EOF\nreboot\nEOF\n",
        "bash -s <<EOF\n:(){ :|:& };:\nEOF\n",
    ] {
        assert_eq!(check_dangerous_command(cmd), Ok(()), "cmd {cmd:?}");
    }
}

#[test]
fn known_limitation_unquoted_body_substitutions_are_stripped() {
    // Bash expands `$(...)` inside an unquoted (but not a quoted) heredoc body.
    // The shared stripper treats both as data rather than re-deriving quoting
    // rules here; #1404 covers that distinction.
    assert_eq!(
        check_dangerous_command("cat <<EOF\n$(rm -rf /)\nEOF\n"),
        Ok(())
    );

    // A substitution on the opener line itself is still analysed.
    assert_eq!(
        check_dangerous_command("cat <<EOF $(rm -rf /)\nharmless\nEOF\n"),
        Err(SecurityError::RecursiveForceDelete("/".to_string()))
    );
}
