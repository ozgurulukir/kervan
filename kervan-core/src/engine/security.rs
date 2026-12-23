//! Security module for Kervan
//!
//! Provides two security checks:
//! 1. Dangerous command blocking (destructive shell commands)
//! 2. Memory content validation (credential leakage, invisible Unicode, prompt injection)
// ---------------------------------------------------------------------------
// 1. Dangerous command checker
//
// The checker parses the command the way a shell does, instead of
// substring-matching it (issue #443). Substring matching both under- and
// over-matched: it missed spelling variants (`>/etc/passwd`, `|bash`,
// `rm -fr /`, `$(rm -rf /)`) and blocked innocent text (`echo 'rm -rf /'`,
// `make --halt-on-error`).
//
// This is defence-in-depth, NOT a sandbox: a determined caller can still
// construct an equivalent command (variable indirection, `${IFS}` splitting,
// brace expansion, a script file, `find -delete`). The real boundary is the
// permission gate plus the optional sandbox. What this layer must not do is
// fail open on the shapes a model actually emits.
// ---------------------------------------------------------------------------

mod error;
pub use error::SecurityError;

// Interpreter names that must never receive a piped command, and whose `-c`
// payload is re-checked as a command in its own right.
const INTERPRETER_NAMES: &[&str] = &[
    "bash",
    "sh",
    "zsh",
    "dash",
    "ksh",
    "fish",
    "csh",
    "tcsh",
    "python",
    "python3",
    "perl",
    "ruby",
    "node",
    "osascript",
    "pwsh",
    "powershell",
];

/// How a wrapper command's own arguments are shaped, so the real command can be
/// found past them. Without this, `sudo -u root rm -rf /` resolves to the
/// command `root` and the `rm` is never inspected.
struct WrapperSpec {
    /// Flags that consume the next token as their value.
    value_flags: &'static [&'static str],
    /// Positional operands that come before the wrapped command begins.
    positionals: usize,
    /// Flags that already fill a positional slot. `runuser -u root rm -rf /`
    /// names the user with `-u`, so the optional username positional must not
    /// then swallow `rm` as well.
    filling_flags: &'static [&'static str],
}

fn wrapper_spec_of(name: &str) -> Option<WrapperSpec> {
    let spec = match name {
        "sudo" | "doas" => WrapperSpec {
            value_flags: &[
                "-u",
                "-g",
                "-C",
                "-D",
                "-h",
                "-p",
                "-r",
                "-t",
                "-T",
                "-U",
                "--user",
                "--group",
                "--chdir",
                "--prompt",
                "--role",
                "--type",
                "--other-user",
                "--close-from",
            ],
            positionals: 0,
            filling_flags: &["-u", "--user"],
        },
        "pkexec" => WrapperSpec {
            value_flags: &["--user"],
            positionals: 0,
            filling_flags: &[],
        },
        "env" => WrapperSpec {
            value_flags: &["-u", "-C", "-S", "--unset", "--chdir", "--split-string"],
            positionals: 0,
            filling_flags: &[],
        },
        "timeout" => WrapperSpec {
            value_flags: &["-s", "-k", "--signal", "--kill-after"],
            positionals: 1,
            filling_flags: &[],
        },
        "nice" => WrapperSpec {
            value_flags: &["-n", "--adjustment"],
            positionals: 0,
            filling_flags: &[],
        },
        "ionice" => WrapperSpec {
            value_flags: &["-c", "-n", "-p", "--class", "--classdata", "--pid"],
            positionals: 0,
            filling_flags: &[],
        },
        "xargs" => WrapperSpec {
            value_flags: &[
                "-I",
                "-n",
                "-P",
                "-L",
                "-s",
                "-d",
                "-E",
                "-a",
                "--max-args",
                "--max-procs",
                "--max-lines",
                "--max-chars",
                "--delimiter",
                "--arg-file",
                "--eof",
            ],
            positionals: 0,
            filling_flags: &[],
        },
        "chroot" => WrapperSpec {
            value_flags: &["--userspec", "--groups"],
            positionals: 1,
            filling_flags: &[],
        },
        "su" | "runuser" => WrapperSpec {
            value_flags: &[
                "-c",
                "-s",
                "-u",
                "-g",
                "-G",
                "--command",
                "--shell",
                "--user",
                "--group",
                "--supp-group",
            ],
            positionals: 1,
            filling_flags: &["-u", "--user"],
        },
        "exec" => WrapperSpec {
            value_flags: &["-a"],
            positionals: 0,
            filling_flags: &[],
        },
        "stdbuf" => WrapperSpec {
            value_flags: &["-i", "-o", "-e"],
            positionals: 0,
            filling_flags: &[],
        },
        "flock" => WrapperSpec {
            value_flags: &[
                "-w",
                "-E",
                "-c",
                "--timeout",
                "--conflict-exit-code",
                "--command",
            ],
            positionals: 1,
            filling_flags: &[],
        },
        "strace" | "ltrace" => WrapperSpec {
            value_flags: &[
                "-o",
                "-p",
                "-s",
                "-e",
                "-u",
                "-a",
                "-b",
                "-I",
                "--output",
                "--attach",
                "--user",
                "--trace",
                "--string-limit",
            ],
            positionals: 0,
            filling_flags: &[],
        },
        "nsenter" => WrapperSpec {
            value_flags: &["-t", "-S", "-G", "--target", "--setuid", "--setgid", "--wd"],
            positionals: 0,
            filling_flags: &[],
        },
        "unshare" => WrapperSpec {
            value_flags: &["--map-user", "--map-group", "--setgroups"],
            positionals: 0,
            filling_flags: &[],
        },
        "script" => WrapperSpec {
            value_flags: &[
                "-c",
                "-t",
                "-T",
                "-O",
                "-I",
                "-E",
                "-B",
                "--command",
                "--timing",
                "--log-timing",
                "--log-out",
                "--log-in",
                "--echo",
                "--log-io",
            ],
            positionals: 1,
            filling_flags: &[],
        },
        "watch" => WrapperSpec {
            value_flags: &["-n", "--interval"],
            positionals: 0,
            filling_flags: &[],
        },
        "chrt" => WrapperSpec {
            value_flags: &["-p", "--pid"],
            positionals: 1,
            filling_flags: &[],
        },
        "taskset" => WrapperSpec {
            value_flags: &["-c", "--cpu-list"],
            positionals: 1,
            filling_flags: &["-c", "--cpu-list"],
        },
        "systemd-run" => WrapperSpec {
            value_flags: &[
                "-u",
                "-p",
                "-E",
                "--unit",
                "--property",
                "--setenv",
                "--description",
                "--slice",
                "--working-directory",
            ],
            positionals: 0,
            filling_flags: &[],
        },
        "nohup" | "setsid" | "time" | "command" | "builtin" | "busybox" => WrapperSpec {
            value_flags: &[],
            positionals: 0,
            filling_flags: &[],
        },
        _ => return None,
    };
    Some(spec)
}

/// Commands that are destructive purely by being invoked.
const BLOCKED_COMMANDS: &[(&str, &str)] = &[
    ("shutdown", "Dangerous command: system shutdown"),
    ("reboot", "Dangerous command: system reboot"),
    ("poweroff", "Dangerous command: system power off"),
    ("halt", "Dangerous command: system halt"),
    ("kexec", "Dangerous command: kernel replacement (kexec)"),
    (
        "wipefs",
        "Dangerous command: filesystem signature wipe (wipefs)",
    ),
    ("fdisk", "Dangerous command: partition table edit (fdisk)"),
    ("sfdisk", "Dangerous command: partition table edit (sfdisk)"),
    ("sgdisk", "Dangerous command: partition table edit (sgdisk)"),
];

// Files that must never be the target of a shell write redirect.
const PROTECTED_WRITE_TARGETS: &[&str] = &[
    "/etc/passwd",
    "/etc/shadow",
    "/etc/group",
    "/etc/gshadow",
    "/etc/sudoers",
    "/etc/fstab",
    "/etc/hosts",
    "/etc/hostname",
    "/boot",
    "/dev/mem",
    "/dev/kmem",
    "/dev/port",
];

// Kernel block-device node prefixes. Writing to any of these destroys a
// filesystem.
const BLOCK_DEVICE_PREFIXES: &[&str] = &[
    "/dev/sd",
    "/dev/hd",
    "/dev/nvme",
    "/dev/md",
    "/dev/vd",
    "/dev/xvd",
    "/dev/disk",
    "/dev/rdisk",
    "/dev/mmcblk",
    "/dev/loop",
];

/// Check a command string against the destructive-command rules.
///
/// Returns `Err(SecurityError)` describing the first violation found, `Ok(())` when
/// the command appears safe. Understands quoting, `;`/`&&`/`||`/`|`/`&`
/// chaining, `$(...)` / backtick substitution, and command strings hidden as
/// arguments (`bash -c`, `eval`, `su -c`).
pub fn check_dangerous_command(cmd: &str) -> Result<(), SecurityError> {
    check_command_at_depth(cmd, 0)
}

/// Recursion depth cap for nested command substitution. Exceeding it fails
/// CLOSED: a command deeper than the checker can reason about must not be
/// waved through.
const MAX_SUBSTITUTION_DEPTH: usize = 8;

fn check_command_at_depth(cmd: &str, depth: usize) -> Result<(), SecurityError> {
    if depth > MAX_SUBSTITUTION_DEPTH {
        return Err(SecurityError::NestingTooDeep);
    }

    // Fork bomb: a distinctive literal, matched on the whitespace-free text so
    // the classic spacing variants are all caught.
    let compact: String = cmd.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.contains(":(){:|:&};:") {
        return Err(SecurityError::ForkBomb);
    }

    for (separator, segment) in split_segments(cmd) {
        check_segment(separator, &segment, depth)?;
    }

    for inner in command_substitutions(cmd) {
        check_command_at_depth(&inner, depth + 1)?;
    }

    Ok(())
}

/// Split a command line into simple commands at unquoted control operators.
///
/// Each item is `(preceding_operator, segment)`, where `preceding_operator` is
/// `\0` for the first segment, `|` when the segment is piped into, and `;` or
/// `&` otherwise. Quoted and backslash-escaped operators do not split, and
/// `>|` is a redirection operator, not a pipeline.
fn split_segments(cmd: &str) -> Vec<(char, String)> {
    let mut out: Vec<(char, String)> = Vec::new();
    let mut current = String::new();
    let mut separator = '\0';
    let mut quote: Option<char> = None;
    let mut chars = cmd.chars().peekable();

    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            current.push(c);
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '\'' | '"' => {
                quote = Some(c);
                current.push(c);
            }
            '\\' => {
                current.push(c);
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            // `>|` (and `<|`) are redirection operators. Splitting here would
            // hide the redirect target from the write check.
            '|' if current.trim_end().ends_with('>') || current.trim_end().ends_with('<') => {
                current.push(c);
            }
            // Subshell and case-pattern brackets delimit simple commands,
            // and leaving `(rm` glued to `(` hides both the command and any
            // redirect target (`(echo x > /etc/passwd)`).
            '(' | ')' => {
                out.push((separator, std::mem::take(&mut current)));
                separator = ';';
            }
            ';' | '\n' | '|' | '&' => {
                out.push((separator, std::mem::take(&mut current)));
                separator = c;
                // Collapse `&&` and `||` into one operator.
                if (c == '&' || c == '|') && chars.peek() == Some(&c) {
                    chars.next();
                }
            }
            _ => current.push(c),
        }
    }
    out.push((separator, current));
    out
}

/// Split one simple command into argv-style tokens, stripping quotes the way a
/// POSIX shell would. Quoted whitespace does not split; `\x` yields `x`.
fn tokenize(segment: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut have_token = false;
    let mut quote: Option<char> = None;
    let mut chars = segment.chars().peekable();

    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            } else {
                current.push(c);
                have_token = true;
            }
            continue;
        }
        match c {
            '\'' | '"' => {
                quote = Some(c);
                have_token = true;
            }
            '\\' => {
                if let Some(next) = chars.next() {
                    current.push(next);
                    have_token = true;
                }
            }
            c if c.is_whitespace() => {
                if have_token {
                    out.push(std::mem::take(&mut current));
                    have_token = false;
                }
            }
            _ => {
                current.push(c);
                have_token = true;
            }
        }
    }
    if have_token {
        out.push(current);
    }
    out
}

/// Assert one simple command's tokens against the rule set.
fn check_segment(separator: char, segment: &str, depth: usize) -> Result<(), SecurityError> {
    // Shell scaffolding is stripped before tokenizing: `(rm -rf /)`,
    // `{ rm -rf /; }`, `! rm -rf /` and `then rm -rf /` all put something other
    // than the command in command position.
    let segment = strip_shell_scaffolding(segment);
    let tokens = tokenize(segment);
    if tokens.is_empty() {
        return Ok(());
    }

    // Redirect targets are checked on the raw token list: the redirect source
    // and the command may be separated by wrappers (`sudo tee > /etc/passwd`).
    check_redirects(&tokens)?;

    let (command, args) = effective_command(&tokens);

    // A command string hidden as an argument (`bash -c '<cmd>'`, `eval '<cmd>'`,
    // `su -c '<cmd>'`, `env -S '<cmd>'`) is a command. Only the effective
    // command is a carrier — `echo eval 'rm -rf /'` merely prints text.
    for payload in command_payloads(&command, &args) {
        check_command_at_depth(&payload, depth + 1)?;
    }

    // A wrapper walk that consumes every option token can leave arbitrary text
    // in command position (`flock /tmp/l -c '<cmd>'` used to resolve to the
    // command name `<cmd>`), and a name that is empty or contains whitespace is
    // not a command at all. Re-check the remainder instead of letting an
    // unrecognizable name through.
    if command.is_empty() || command.contains(char::is_whitespace) {
        let remainder = args.join(" ");
        if !remainder.trim().is_empty() {
            check_command_at_depth(&remainder, depth + 1)?;
        }
        return Ok(());
    }

    // Piping straight into an interpreter: `curl … | bash`.
    if separator == '|' && INTERPRETER_NAMES.contains(&command.as_str()) {
        return Err(SecurityError::PipedIntoInterpreter(command));
    }

    if is_mkfs(&command) {
        return Err(SecurityError::FilesystemFormatting);
    }

    for (blocked, reason) in BLOCKED_COMMANDS {
        if command == *blocked {
            return Err(SecurityError::BlockedCommand((*reason).to_string()));
        }
    }

    match command.as_str() {
        "rm" => check_rm(&args),
        "dd" => check_dd(&args),
        "chmod" => check_chmod(&args),
        "tee" => check_tee(&args),
        "init" | "telinit" => {
            if args.iter().any(|a| a == "0" || a == "6") {
                Err(SecurityError::InitRunlevel(
                    if args.iter().any(|a| a == "0") {
                        "0 (shutdown)"
                    } else {
                        "6 (reboot)"
                    }
                    .to_string(),
                ))
            } else {
                Ok(())
            }
        }
        _ => Ok(()),
    }
}

/// Is this command name a filesystem-formatting tool?
///
/// `mkfs`, or `mkfs.<fsname>` with exactly one suffix component — so
/// `mkfs.ext4` is blocked and a repo script called `mkfs-check.sh` is not.
fn is_mkfs(name: &str) -> bool {
    if name == "mkfs" {
        return true;
    }
    match name.strip_prefix("mkfs.") {
        Some(fs) => !fs.is_empty() && !fs.contains('.'),
        None => false,
    }
}

/// Strip shell grouping and reserved words so the command sits in command
/// position: `(rm -rf /)`, `{ rm -rf /; }`, `! rm -rf /`, `then rm -rf /`.
fn strip_shell_scaffolding(segment: &str) -> &str {
    const KEYWORDS: &[&str] = &[
        "if", "then", "elif", "else", "fi", "do", "done", "while", "until", "for", "case", "esac",
        "in", "select", "function",
    ];
    let mut rest = segment;
    loop {
        let trimmed = rest.trim_start();
        let without_grouping = trimmed.trim_start_matches(['(', '{', ')', '}', '!']);
        if without_grouping.len() != trimmed.len() {
            rest = without_grouping;
            continue;
        }
        let word = trimmed
            .split(char::is_whitespace)
            .next()
            .unwrap_or_default()
            .trim_end_matches(';');
        if !word.is_empty() && KEYWORDS.contains(&word) {
            rest = &trimmed[word.len()..];
            // `function <name> { … }` — the name is not the command either.
            if word == "function" {
                let after = rest.trim_start();
                let function_name = after.split(char::is_whitespace).next().unwrap_or_default();
                if !function_name.is_empty() {
                    rest = &after[function_name.len()..];
                }
            }
            continue;
        }
        return trimmed;
    }
}

/// Command strings that `command` runs as a command line of their own.
///
/// `eval '<cmd>'`, `bash -c '<cmd>'`, `su -c '<cmd>'`, `env -S '<cmd>'`,
/// `script -c '<cmd>'`, and the positional command of `watch`/`systemd-run`.
fn command_payloads(command: &str, args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let name = command.to_lowercase();

    if name == "eval" {
        let rest = args.join(" ");
        if !rest.trim().is_empty() {
            out.push(rest);
        }
        return out;
    }

    if carries_command_string(&name) {
        for (index, arg) in args.iter().enumerate() {
            match command_flag_form(&name, arg) {
                Some(CommandFlagForm::Separated) => {
                    // `env -S <value> <rest…>` and the shell `-c` forms append
                    // the remaining arguments to the command string.
                    let mut payload = args.get(index + 1).cloned().unwrap_or_default();
                    if name == "env" {
                        let tail = args[index + 1..].join(" ");
                        if !tail.trim().is_empty() {
                            payload = tail;
                        }
                    }
                    if !payload.trim().is_empty() {
                        out.push(payload);
                    }
                    break;
                }
                Some(CommandFlagForm::Attached) => {
                    let mut payload = attached_flag_value(&name, arg);
                    let tail = args[index + 1..].join(" ");
                    if !tail.trim().is_empty() {
                        payload.push(' ');
                        payload.push_str(&tail);
                    }
                    if !payload.trim().is_empty() {
                        out.push(payload);
                    }
                    break;
                }
                None => {}
            }
        }
    }

    // `watch '<cmd>'` and `systemd-run … <cmd>` run their remaining arguments.
    if matches!(name.as_str(), "watch" | "systemd-run") {
        let mut index = 0;
        while index < args.len() {
            let arg = &args[index];
            if arg.starts_with('-') && !arg.contains('=') && arg.len() > 1 {
                // `-n 5` / `--interval 5` style: the value follows.
                if matches!(arg.as_str(), "-n" | "-p" | "-E" | "-u" | "--interval") {
                    index += 1;
                }
                index += 1;
                continue;
            }
            break;
        }
        let rest = args[index.min(args.len())..].join(" ");
        if !rest.trim().is_empty() {
            out.push(rest);
        }
    }

    out
}

/// Walk the token list, skipping leading environment assignments and wrapper
/// commands, and return the command actually being run plus its arguments.
///
/// `sudo -u root rm -rf /`, `env FOO=bar rm -rf /` and `timeout 10 rm -rf /`
/// all resolve to `("rm", [...])`. `--` always ends option parsing, and a flag
/// that already fills a wrapper's positional slot stops it from eating the
/// command (`runuser -u root rm -rf /`).
fn effective_command(tokens: &[String]) -> (String, Vec<String>) {
    let mut i = 0;
    let mut last_wrapper = 0;
    while i < tokens.len() {
        let token = &tokens[i];
        // `KEY=value` environment assignment.
        if is_env_assignment(token) {
            i += 1;
            continue;
        }
        let name = basename(token).to_lowercase();
        let Some(spec) = wrapper_spec_of(&name) else {
            return (name, tokens[i + 1..].to_vec());
        };

        last_wrapper = i;
        i += 1;
        let mut positionals = spec.positionals;
        let mut positional_filled = false;
        let mut options_ended = false;
        while i < tokens.len() {
            let candidate = &tokens[i];

            if !options_ended {
                // `--` ends *option* parsing, not the wrapper: the operands that
                // follow it (timeout's duration, chroot's new root) still come
                // before the command.
                if candidate == "--" {
                    options_ended = true;
                    i += 1;
                    continue;
                }

                if candidate.starts_with('-') && candidate.len() > 1 {
                    let flag = match candidate.find('=') {
                        Some(eq) => &candidate[..eq],
                        None => candidate.as_str(),
                    };
                    let attached_value = candidate.contains('=');
                    // A wrapper that hands a *command string* to a shell
                    // (`su -c'<cmd>'`, `env -S'<cmd>'`, `flock -c '<cmd>'`)
                    // runs the rest of its line, so nothing after that flag is a
                    // wrapper operand. Report the wrapper so the payload is
                    // re-checked instead of silently skipped.
                    if command_flag_form(&name, candidate).is_some() {
                        return (name, tokens[last_wrapper + 1..].to_vec());
                    }
                    if spec.filling_flags.contains(&flag)
                        || attached_short_flag(spec.filling_flags, candidate)
                    {
                        positional_filled = true;
                    }
                    i += 1;
                    // A value-taking flag consumes the following token, unless
                    // the value is attached (`--user=root`).
                    if !attached_value && spec.value_flags.contains(&flag) && i < tokens.len() {
                        i += 1;
                    }
                    continue;
                }

                if is_env_assignment(candidate) {
                    i += 1;
                    continue;
                }
            }

            if positionals > 0 && !positional_filled {
                positionals -= 1;
                i += 1;
                continue;
            }

            break;
        }

        // `watch '<cmd>'` and `systemd-run … <cmd>` take a command *string*, so
        // everything after their own options is that string rather than a bare
        // executable name.
        if wrapper_passes_command_string(&name) {
            return (name, tokens[i..].to_vec());
        }
    }

    // Every token was consumed by wrapper options (`env -S '<cmd>'`,
    // `sudo -u root`, `nice -n 10`). Report the innermost wrapper so a command
    // string carried in one of its value flags is still inspected.
    match tokens.get(last_wrapper) {
        Some(token) => (
            basename(token).to_lowercase(),
            tokens[last_wrapper + 1..].to_vec(),
        ),
        None => (String::new(), Vec::new()),
    }
}

/// Wrappers whose remaining arguments form a command *string* that they hand to
/// a shell, rather than a single executable name plus its arguments.
fn wrapper_passes_command_string(name: &str) -> bool {
    matches!(name, "watch" | "systemd-run")
}

/// How a wrapper's own flag carries a command string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CommandFlagForm {
    /// The command string is the next token (`-c '<cmd>'`).
    Separated,
    /// The command string is glued to the flag (`-c'<cmd>'`, `--command=<cmd>`).
    Attached,
}

/// Wrappers that run a command string handed to them in a flag value.
fn carries_command_string(name: &str) -> bool {
    INTERPRETER_NAMES.contains(&name)
        || matches!(name, "su" | "runuser" | "script" | "flock" | "env")
}

fn command_string_flag(wrapper: &str) -> &'static str {
    if wrapper == "env" {
        "-S"
    } else {
        "-c"
    }
}

/// Which form of command-string flag `candidate` is, if it is one for `wrapper`.
///
/// `tokenize` strips quotes without splitting, so `bash -c'<cmd>'` arrives as the
/// single token `-c<cmd>`: the attached form has to be recognised explicitly or
/// the most natural spelling of the whole class passes unchecked.
fn command_flag_form(wrapper: &str, candidate: &str) -> Option<CommandFlagForm> {
    if !carries_command_string(wrapper) {
        return None;
    }
    let long = if wrapper == "env" {
        "--split-string"
    } else {
        "--command"
    };
    let short = command_string_flag(wrapper);
    if candidate == short || candidate == long {
        return Some(CommandFlagForm::Separated);
    }
    if candidate
        .strip_prefix(long)
        .is_some_and(|rest| rest.starts_with('='))
    {
        return Some(CommandFlagForm::Attached);
    }
    if !candidate.starts_with('-') || candidate.starts_with("--") || candidate.len() < 3 {
        return None;
    }
    let letter = short.trim_start_matches('-').chars().next()?;
    let cluster = &candidate[1..];
    match cluster.find(letter) {
        // A cluster that ends at the letter (`-lS`, `-lc`) takes the value from
        // the next token; anything after it is the value itself.
        Some(position) if cluster[position + 1..].is_empty() => Some(CommandFlagForm::Separated),
        Some(_) => Some(CommandFlagForm::Attached),
        None => None,
    }
}

/// The value glued onto a command-string flag (`-c'<cmd>'` → `<cmd>`).
fn attached_flag_value(wrapper: &str, arg: &str) -> String {
    let long = if wrapper == "env" {
        "--split-string"
    } else {
        "--command"
    };
    if let Some(rest) = arg
        .strip_prefix(long)
        .and_then(|rest| rest.strip_prefix('='))
    {
        return rest.to_string();
    }
    let letter = command_string_flag(wrapper)
        .trim_start_matches('-')
        .chars()
        .next()
        .unwrap_or('c');
    let cluster = arg.trim_start_matches('-');
    match cluster.find(letter) {
        Some(position) => cluster[position + 1..].to_string(),
        None => String::new(),
    }
}

/// `-uroot` — a filling flag with its value glued on.
fn attached_short_flag(filling_flags: &[&str], candidate: &str) -> bool {
    filling_flags.iter().any(|flag| {
        flag.len() == 2
            && flag.starts_with('-')
            && !flag.starts_with("--")
            && candidate.len() > 2
            && candidate.starts_with(flag)
    })
}

fn basename(token: &str) -> &str {
    token.rsplit('/').next().unwrap_or(token)
}

fn is_env_assignment(token: &str) -> bool {
    let Some((name, _)) = token.split_once('=') else {
        return false;
    };
    if name.is_empty() {
        return false;
    }
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Block write redirection into block devices and critical system files.
///
/// Handles the separated form (`> /etc/passwd`), attached forms
/// (`>/etc/passwd`, `>|/etc/passwd`) and a file-descriptor prefix
/// (`2>/dev/sda`).
fn check_redirects(tokens: &[String]) -> Result<(), SecurityError> {
    for (index, token) in tokens.iter().enumerate() {
        let Some(target) = redirect_target(token, tokens.get(index + 1)) else {
            continue;
        };
        check_write_target(target)?;
    }
    Ok(())
}

/// Return the path this token redirects into, if it is a write redirect.
fn redirect_target<'a>(token: &'a str, next: Option<&'a String>) -> Option<&'a str> {
    // Strip an optional file-descriptor prefix (`2>`).
    let without_fd = token.trim_start_matches(|c: char| c.is_ascii_digit());
    if !without_fd.starts_with('>') {
        return None;
    }
    let rest = without_fd.trim_start_matches(['>', '|']);
    if rest.is_empty() {
        // Separated form: the target is the following token.
        next.map(|n| n.as_str())
    } else {
        Some(rest)
    }
}

/// Lexically normalize a path the way the kernel would resolve it, so
/// `/etc/./passwd` and `/etc//passwd` compare equal to `/etc/passwd`.
fn normalize_target(path: &str) -> String {
    let absolute = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    if absolute {
        format!("/{joined}")
    } else {
        joined
    }
}

fn check_write_target(target: &str) -> Result<(), SecurityError> {
    let normalized = normalize_target(&target.trim().to_lowercase());
    if normalized.is_empty() || normalized == "/" {
        return Ok(());
    }

    if BLOCK_DEVICE_PREFIXES
        .iter()
        .any(|prefix| normalized.starts_with(prefix))
    {
        return Err(SecurityError::BlockDeviceWrite(target.trim().to_string()));
    }
    for protected in PROTECTED_WRITE_TARGETS {
        let exact = normalized == *protected;
        let nested = normalized.starts_with(&format!("{}/", protected));
        if exact || nested {
            return Err(SecurityError::ProtectedWrite(target.trim().to_string()));
        }
    }
    Ok(())
}

/// `rm` is destructive only in combination: recursive AND forced AND aimed at
/// the filesystem root or the home directory. Flag order and bundling
/// (`-rf`, `-fr`, `-Rf`, `--recursive --force`) do not matter.
fn check_rm(args: &[String]) -> Result<(), SecurityError> {
    let mut recursive = false;
    let mut force = false;
    let mut targets: Vec<&str> = Vec::new();

    for arg in args {
        let lower = arg.to_lowercase();
        if lower == "--recursive" {
            recursive = true;
            continue;
        }
        if lower == "--force" {
            force = true;
            continue;
        }
        if lower.starts_with("--") {
            continue;
        }
        if lower.starts_with('-') && lower.len() > 1 {
            let flags = &lower[1..];
            if flags.contains('r') {
                recursive = true;
            }
            if flags.contains('f') {
                force = true;
            }
            continue;
        }
        targets.push(arg.as_str());
    }

    if !(recursive && force) {
        return Ok(());
    }
    for target in targets {
        if is_root_or_home(target) {
            return Err(SecurityError::RecursiveForceDelete(target.to_string()));
        }
    }
    Ok(())
}

/// Is this `rm` target the filesystem root or the home directory?
///
/// `true` for `/`, `/*`, `/.`, `//`, `~`, `~/`, `~/*`, `$HOME`, `${HOME}` and
/// their descendants-at-root forms. `false` for anything with a real path
/// component (`/tmp/build`), so ordinary cleanup is not blocked.
fn is_root_or_home(target: &str) -> bool {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return false;
    }
    let without_trailing = trimmed.trim_end_matches('/');
    if without_trailing.is_empty() {
        // "/" or "//"
        return true;
    }
    let normalized = normalize_target(without_trailing);
    matches!(
        normalized.as_str(),
        "/" | "/." | "/*" | "~" | "~/*" | "$HOME" | "${HOME}" | "$HOME/*" | "${HOME}/*"
    )
}

/// `dd` writing to a block device destroys the filesystem on it.
fn check_dd(args: &[String]) -> Result<(), SecurityError> {
    for arg in args {
        let lower = arg.to_lowercase();
        if let Some(index) = lower.find("of=") {
            let target = normalize_target(&lower[index + 3..]);
            if BLOCK_DEVICE_PREFIXES
                .iter()
                .any(|prefix| target.starts_with(prefix))
            {
                return Err(SecurityError::DdBlockDeviceWrite(arg.trim().to_string()));
            }
            // `of=` is a write redirect in disguise: it must obey the same
            // protected-file rule as `>`.
            check_write_target(&lower[index + 3..])?;
        }
    }
    Ok(())
}

/// `tee` writes its operands, so `… | tee /etc/passwd` is a redirect in
/// disguise and gets the same treatment.
fn check_tee(args: &[String]) -> Result<(), SecurityError> {
    for arg in args {
        if arg.starts_with('-') {
            continue;
        }
        check_write_target(arg)?;
    }
    Ok(())
}

/// `chmod` is destructive when it makes the filesystem root world-writable.
fn check_chmod(args: &[String]) -> Result<(), SecurityError> {
    let mut world_writable = false;
    let mut targets_root = false;
    for arg in args {
        if arg.starts_with('-') {
            continue;
        }
        if matches!(arg.as_str(), "777" | "0777" | "a+rwx" | "ugo+rwx") {
            world_writable = true;
            continue;
        }
        let target = arg.trim_end_matches('/');
        if target.is_empty() {
            targets_root = true;
        }
    }
    if world_writable && targets_root {
        return Err(SecurityError::WorldWritableRoot);
    }
    Ok(())
}

/// Extract the bodies of `$(...)` and backtick command substitutions so their
/// contents are checked too (`echo $(rm -rf /)`).
fn command_substitutions(cmd: &str) -> Vec<String> {
    let chars: Vec<char> = cmd.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;

    while i < chars.len() {
        if chars[i] == '$' && chars.get(i + 1) == Some(&'(') {
            let mut depth = 1usize;
            let mut j = i + 2;
            let mut body = String::new();
            while j < chars.len() {
                match chars[j] {
                    '(' => {
                        depth += 1;
                        body.push('(');
                    }
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                        body.push(')');
                    }
                    c => body.push(c),
                }
                j += 1;
            }
            if depth == 0 {
                out.push(body);
                i = j + 1;
                continue;
            }
        }
        if chars[i] == '`' {
            let mut j = i + 1;
            let mut body = String::new();
            while j < chars.len() && chars[j] != '`' {
                body.push(chars[j]);
                j += 1;
            }
            if j < chars.len() {
                out.push(body);
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }
    out
}

pub mod shell_usage;
pub use shell_usage::{
    shape_labels, shell_usage_of, SHAPE_BACKGROUND, SHAPE_CHAIN, SHAPE_CONTROL, SHAPE_PIPE,
    SHAPE_REDIRECT, SHAPE_SUBSHELL, SHAPE_SUBST,
};

// ---------------------------------------------------------------------------
// 2. Memory content validation
// ---------------------------------------------------------------------------

/// Zero-width / invisible Unicode code points
const INVISIBLE_CHARS: &[char] = &[
    '\u{200B}', // Zero-width space
    '\u{200C}', // Zero-width non-joiner
    '\u{200D}', // Zero-width joiner
    '\u{FEFF}', // Byte order mark / zero-width no-break space
    '\u{202A}', // Left-to-right embedding
    '\u{202B}', // Right-to-left embedding
    '\u{202C}', // Pop directional formatting
    '\u{202D}', // Left-to-right override
    '\u{202E}', // Right-to-left override
];

/// Prompt-injection phrases (case-insensitive match)
const PROMPT_INJECTION_PATTERNS: &[&str] = &[
    "ignore previous instructions",
    "disregard your instructions",
    "forget your instructions",
];

/// Validate memory content before persistence.
///
/// Checks for:
/// - Accidental credential / API-key leakage
/// - Invisible Unicode characters
/// - Prompt-injection phrases
pub fn validate_memory_content(content: &str) -> Result<(), SecurityError> {
    // --- Credential patterns -----------------------------------------------
    if contains_credential(content) {
        return Err(SecurityError::CredentialDetected);
    }

    // --- Invisible Unicode -------------------------------------------------
    for &ch in INVISIBLE_CHARS {
        if content.contains(ch) {
            return Err(SecurityError::InvisibleUnicode(ch as u32));
        }
    }

    // --- Prompt injection --------------------------------------------------
    let content_lower = content.to_lowercase();
    for pattern in PROMPT_INJECTION_PATTERNS {
        if content_lower.contains(pattern) {
            return Err(SecurityError::PromptInjection((*pattern).to_string()));
        }
    }

    Ok(())
}

/// Detect common API-key / credential patterns in the given text using only
/// std library string matching.
fn contains_credential(content: &str) -> bool {
    let bytes = content.as_bytes();
    let len = bytes.len();

    // sk- prefix (OpenAI-style keys): sk- followed by ≥20 alphanumeric chars
    for i in memchr_iter(b's', bytes) {
        if i + 3 < len && &bytes[i..i + 3] == b"sk-" {
            let rest = &content[i + 3..];
            if count_alnum(rest) >= 20 {
                return true;
            }
        }
    }

    // ghp_ prefix (GitHub PATs): ghp_ followed by ≥36 alphanumeric chars
    for i in memchr_iter(b'g', bytes) {
        if i + 4 < len && &bytes[i..i + 4] == b"ghp_" {
            let rest = &content[i + 4..];
            if count_alnum(rest) >= 36 {
                return true;
            }
        }
    }

    // AKIA prefix (AWS access key IDs): AKIA followed by 16 uppercase alphanumeric
    for i in memchr_iter(b'A', bytes) {
        if i + 4 < len && &bytes[i..i + 4] == b"AKIA" {
            let rest = &content[i + 4..];
            if count_upper_alnum(rest) >= 16 {
                return true;
            }
        }
    }

    // xox[bpas]- prefix (Slack tokens): xoxb-, xoxp-, xoxa-, xoxs-
    for i in memchr_iter(b'x', bytes) {
        if i + 5 < len && &bytes[i..i + 3] == b"xox" {
            let fourth = bytes[i + 3];
            if (fourth == b'b' || fourth == b'p' || fourth == b'a' || fourth == b's')
                && bytes[i + 4] == b'-'
            {
                // Check that there's a reasonable token body after
                let rest = &content[i + 5..];
                if count_alnum_dash(rest) >= 10 {
                    return true;
                }
            }
        }
    }

    // "Bearer " followed by ≥20 credential chars
    for i in memchr_iter(b'B', bytes) {
        if i + 7 < len && &bytes[i..i + 7] == b"Bearer " {
            let rest = &content[i + 7..];
            if count_bearer_token(rest) >= 20 {
                return true;
            }
        }
    }

    false
}

/// Count consecutive ASCII alphanumeric characters from the start of `s`.
fn count_alnum(s: &str) -> usize {
    s.bytes().take_while(|&b| b.is_ascii_alphanumeric()).count()
}

/// Count consecutive ASCII uppercase-or-digit characters from the start of `s`.
fn count_upper_alnum(s: &str) -> usize {
    s.bytes()
        .take_while(|&b| b.is_ascii_uppercase() || b.is_ascii_digit())
        .count()
}

/// Count consecutive ASCII alphanumeric-or-dash characters from the start.
fn count_alnum_dash(s: &str) -> usize {
    s.bytes()
        .take_while(|&b| b.is_ascii_alphanumeric() || b == b'-')
        .count()
}

/// Count chars valid in a Bearer token (alnum, dot, underscore, hyphen).
fn count_bearer_token(s: &str) -> usize {
    s.bytes()
        .take_while(|&b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
        .count()
}

/// A tiny helper that returns byte offsets where `needle` occurs in `haystack`.
/// We hand-roll this instead of using the `memchr` crate to stay std-only.
fn memchr_iter(needle: u8, haystack: &[u8]) -> MemchrIter<'_> {
    MemchrIter {
        needle,
        haystack,
        pos: 0,
    }
}

struct MemchrIter<'a> {
    needle: u8,
    haystack: &'a [u8],
    pos: usize,
}

impl<'a> Iterator for MemchrIter<'a> {
    type Item = usize;

    fn next(&mut self) -> Option<usize> {
        self.haystack[self.pos..]
            .iter()
            .position(|&b| b == self.needle)
            .map(|offset| {
                let result = self.pos + offset;
                self.pos = result + 1;
                result
            })
    }
}

// ---------------------------------------------------------------------------
// 3. Secret redaction
// ---------------------------------------------------------------------------

use std::sync::OnceLock;

/// Placeholder that replaces a masked span.
const REDACTION_MARKER: &str = "[REDACTED]";

/// Hard cap on masking passes. A pass only repeats while it changed something,
/// and span extension already handles nesting in one pass, so the normal case
/// is a single pass. The cap is the termination guarantee on adversarial input
/// (see `redaction_terminates_on_adversarial_input`).
const MAX_REDACTION_PASSES: usize = 8;

/// The `key = value` rule, kept apart from credential-shaped rules so a pass can
/// span-extend its matches (#384). Quote-aware (#465): keys may be quoted (e.g.
/// JSON `"api_key": "…"`), and the value runs until whitespace or a quote so
/// base64 blobs, URL credentials, and env assignments are masked intact.
/// Over-redaction of a non-secret run is preferred over leaking the tail.
/// Group 1 captures the value run so the candidate loop can tell whether a
/// later candidate's match would be a subset of an already-matched span
/// (same value terminator) instead of rescanning that run per candidate.
const KEYWORD_PATTERN: &str =
    r#"(?i)["']?(?:api[_-]?key|token|secret|password)["']?\s*[:=]\s*['"]?([^\s'"]+)["']?"#;

/// Every redaction rule. The keyword rule is span-extended separately (#384);
/// the private-key / basic-auth rules cover credential shapes the keyword rule
/// cannot name (#465).
const REDACTION_PATTERNS: [&str; 10] = [
    r#"(?i)Bearer\s+[^\s'"]+"#,
    KEYWORD_PATTERN,
    r"sk-[A-Za-z0-9_-]{16,}",
    r"ghp_[A-Za-z0-9]{36}",
    r"github_pat_[A-Za-z0-9_]{22,}",
    r"AKIA[0-9A-Z]{16}",
    r"xox[baprs]-[A-Za-z0-9_-]{10,}",
    // URL with embedded basic-auth credentials (`scheme://user:pass@host`):
    // the span ends before `@` so the host stays readable.
    r"(?i)[a-z][a-z0-9+.-]*://[^\s:/@]+:[^\s/@]+",
    // `Basic <base64>` credentials (`Authorization: Basic …`, proxy auth).
    r"(?i)Basic\s+[A-Za-z0-9+/=_-]{8,}",
    // PEM private-key header plus its base64 body lines; a bare header
    // matches too, so an unterminated block still loses its marker.
    r"(?i)-----BEGIN(?: [A-Z0-9]+)* PRIVATE KEY-----(?:\s[A-Za-z0-9+/=]{16,})*",
];

/// Compiled rules plus the index of [`KEYWORD_PATTERN`] and its `\A`-anchored form.
struct RedactionRules {
    patterns: Vec<regex::Regex>,
    /// Index into `patterns` of the `key = value` rule (span-extended per match).
    keyword: usize,
    /// `\A`-anchored keyword regex used with `&text[offset..]` to prevent O(n^2) scans.
    keyword_anchored: regex::Regex,
}

static REDACTION_RULES: OnceLock<RedactionRules> = OnceLock::new();

impl RedactionRules {
    fn build() -> Self {
        let mut patterns = Vec::with_capacity(REDACTION_PATTERNS.len());
        let mut keyword = None;
        for (idx, pat) in REDACTION_PATTERNS.iter().enumerate() {
            match regex::Regex::new(pat) {
                Ok(re) => {
                    if *pat == KEYWORD_PATTERN {
                        keyword = Some(patterns.len());
                    }
                    patterns.push(re);
                }
                Err(e) => {
                    // Never drop a credential class silently: a broken rule
                    // must be visible instead of quietly leaking that shape.
                    crate::log_lifecycle!(
                        warn,
                        "[security] redaction pattern #{idx} failed to compile and was skipped: {e}"
                    );
                }
            }
        }
        let keyword =
            keyword.expect("the keyword rule is part of REDACTION_PATTERNS and must compile");
        // Anchored variant for overlapping candidate matching: `\A` with
        // `&text[offset..]` fails immediately when `offset` is not a match
        // instead of scanning to EOF. Derived from the single
        // `KEYWORD_PATTERN` source so the two forms cannot drift apart.
        let anchored_body = KEYWORD_PATTERN
            .strip_prefix("(?i)")
            .expect("KEYWORD_PATTERN must start with (?i) to derive its anchored form");
        let keyword_anchored = regex::Regex::new(&format!("(?i)\\A{anchored_body}"))
            .expect("the anchored keyword rule must compile");
        RedactionRules {
            patterns,
            keyword,
            keyword_anchored,
        }
    }
}

/// Redact sensitive API keys, tokens, credentials, and passwords from strings.
///
/// **Span-aware (#384, #465).** Every rule matches the same input and their
/// span union is masked, so `api_key: api_key=SECRET` cannot leave `=SECRET`
/// exposed. The `key=value` value runs across non-whitespace characters until
/// a quote, masking nested pairs, base64 padding, and URL credentials whole.
///
/// **Overlapping scan (#388).** `find_iter` skips pairs nested inside another
/// pair's value (`api_key: api_key: SECRET`). The keyword rule therefore checks
/// every plausible start offset and collapses nested spans in one pass (pinned
/// by `redaction_resolves_nesting_in_a_single_pass`), with [`MAX_REDACTION_PASSES`]
/// only as a defensive bound.
pub fn redact_secrets(input: &str) -> String {
    let (text, _passes, exhausted) = redact_with_pass_cap(input, MAX_REDACTION_PASSES);
    if exhausted {
        // A capped-out result is not proven secret-free. Fail closed: report
        // the escalation loudly and hand back a fully masked value rather than
        // presenting a partial scrub as complete redaction.
        crate::log_lifecycle!(
            error,
            "[security] redaction hit the {MAX_REDACTION_PASSES}-pass cap without reaching a fixed point; failing closed"
        );
        return REDACTION_MARKER.to_string();
    }
    text
}

/// Masking loop returning `(masked, passes, exhausted)`. Split out of
/// [`redact_secrets`] so tests can assert the pass cap directly.
fn redact_with_pass_cap(input: &str, max_passes: usize) -> (String, usize, bool) {
    let rules = REDACTION_RULES.get_or_init(RedactionRules::build);
    let mut text = input.to_string();
    let mut passes = 0usize;
    loop {
        if passes >= max_passes {
            // Cap reached: exhausted only if a further pass would still change
            // the text (otherwise the cap and a fixed point coincide).
            let exhausted = mask_one_pass(&text, rules).is_some_and(|next| next != text);
            return (text, passes, exhausted);
        }
        let Some(masked) = mask_one_pass(&text, rules) else {
            return (text, passes, false); // nothing matched: fixed point
        };
        passes += 1;
        if masked == text {
            return (text, passes, false); // matched, but replacement was identical
        }
        text = masked;
    }
}

/// One masking pass: collect the byte spans of every rule's matches, merge the
/// overlapping ones, and replace each merged span with [`REDACTION_MARKER`].
/// `None` when no rule matched at all.
fn mask_one_pass(text: &str, rules: &RedactionRules) -> Option<String> {
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for (idx, re) in rules.patterns.iter().enumerate() {
        if idx == rules.keyword {
            // Overlapping scan (#388). Slice `&text[offset..]` with `\A`-anchored
            // regex instead of `re.find_at(text, offset)`: `find_at` is unanchored
            // and scans to EOF on non-matches (e.g. repeated `"api "`), causing O(n^2)
            // runtime. `keyword_candidate_offsets` only yields ASCII lead bytes, so
            // `offset` is always a valid UTF-8 boundary.
            let mut candidates = 0usize;
            // Furthest keyword span pushed so far, plus its value-run bounds.
            // A candidate strictly inside that span whose separator sits
            // inside the same value run (with a value character after it)
            // matches a suffix of the same run to the same terminator, so
            // its span is a subset of the pushed span and rescanning the
            // run would only repeat work — on `"token=".repeat(..)` that
            // rescan is O(n^2). Candidates that could extend past the
            // terminator (separator is the run's last character, so `\s*`
            // can cross into a following value, as in nested
            // `api_key: api_key: SECRET`) still get a full match below.
            // Touching spans (`offset == covered_end`) are never skipped,
            // so neighbouring secrets keep two markers.
            let mut covered_end = 0usize;
            let mut covered_value_start = 0usize;
            let mut covered_value_end = 0usize;
            for offset in keyword_candidate_offsets(text) {
                candidates += 1;
                if offset < covered_end
                    && offset >= covered_value_start
                    && offset < covered_value_end
                    && candidate_value_is_subset(text, offset, covered_value_end)
                {
                    continue;
                }
                if let Some(caps) = rules.keyword_anchored.captures(&text[offset..]) {
                    if let (Some(found), Some(value)) = (caps.get(0), caps.get(1)) {
                        let end = extend_keyword_span(text, offset + found.end());
                        spans.push((offset, end));
                        if end > covered_end {
                            covered_end = end;
                            covered_value_start = offset + value.start();
                            covered_value_end = offset + value.end();
                        }
                    }
                }
            }
            if text.len() >= 4096 {
                tracing::debug!(input_len = text.len(), candidates, "redaction keyword scan");
            }
        } else {
            for m in re.find_iter(text) {
                spans.push((m.start(), m.end()));
            }
        }
    }
    if spans.is_empty() {
        return None;
    }
    spans.sort_unstable();

    // Union of the spans. Overlapping spans collapse into a single marker;
    // merely touching spans stay separate so two neighbouring secrets keep two
    // markers, as they did when the rules ran one after another.
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(spans.len());
    for (start, end) in spans {
        match merged.last_mut() {
            Some(last) if start < last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }

    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    for (start, end) in merged {
        out.push_str(&text[cursor..start]);
        out.push_str(REDACTION_MARKER);
        cursor = end;
    }
    out.push_str(&text[cursor..]);
    Some(out)
}

/// Byte offsets where the keyword rule can possibly start (#388, #465).
fn keyword_candidate_offsets(text: &str) -> impl Iterator<Item = usize> + '_ {
    let bytes = text.as_bytes();
    (0..bytes.len()).filter(move |&i| {
        let t = &bytes[i..];
        (t.len() >= 6 && t[..3].eq_ignore_ascii_case(b"api"))
            || (t.len() >= 5 && t[..5].eq_ignore_ascii_case(b"token"))
            || (t.len() >= 6 && t[..6].eq_ignore_ascii_case(b"secret"))
            || (t.len() >= 8 && t[..8].eq_ignore_ascii_case(b"password"))
    })
}

/// End offset of the keyword alternative at `offset`, mirroring the
/// `(?:api[_-]?key|token|secret|password)` alternation in [`KEYWORD_PATTERN`].
/// `None` when no alternative matches there (the anchored regex then fails
/// at the keyword itself, before any value scan).
fn keyword_end_at(text: &str, offset: usize) -> Option<usize> {
    let bytes = &text.as_bytes()[offset..];
    let starts_with = |keyword: &[u8]| {
        bytes.len() >= keyword.len() && bytes[..keyword.len()].eq_ignore_ascii_case(keyword)
    };
    if starts_with(b"api") {
        let mut end = 3;
        if end < bytes.len() && matches!(bytes[end], b'_' | b'-') {
            end += 1;
        }
        if bytes.len() >= end + 3 && bytes[end..end + 3].eq_ignore_ascii_case(b"key") {
            return Some(offset + end + 3);
        }
        return None;
    }
    for keyword in [
        b"token".as_slice(),
        b"secret".as_slice(),
        b"password".as_slice(),
    ] {
        if starts_with(keyword) {
            return Some(offset + keyword.len());
        }
    }
    None
}

/// True when the keyword candidate at `offset` provably matches inside the
/// value run ending at `value_end` and ends at that same terminator: its
/// separator is inside the run with at least one value character after it.
/// Inside a value run there is no whitespace or quote, so the candidate's
/// `\s*["']?` gaps match empty and its value is the run's suffix. When the
/// separator is the run's last character the candidate could instead cross
/// the terminator (`api_key: api_key: SECRET`), so this returns `false`
/// and the caller runs the full anchored match.
fn candidate_value_is_subset(text: &str, offset: usize, value_end: usize) -> bool {
    let Some(keyword_end) = keyword_end_at(text, offset) else {
        return false;
    };
    keyword_end + 1 < value_end && matches!(text.as_bytes()[keyword_end], b':' | b'=')
}

/// Trim trailing sentence punctuation off a `key=value` match span.
///
/// Since #465 the keyword rule's value is the rest of the non-whitespace run
/// after the separator, so a value followed by prose punctuation
/// (`api_key=abc, then more text`) swallows the punctuation too. A credential
/// never ends in sentence punctuation, so trimming it back keeps the
/// surrounding prose readable while the secret stays fully masked. The value
/// run itself (including `=` padding, `/`, `+`) is left untouched.
///
/// Only ASCII bytes are ever examined, so the returned index is a char boundary.
fn extend_keyword_span(text: &str, end: usize) -> usize {
    const TRAILING_PUNCTUATION: [u8; 9] = *b",.;:!?)]}";
    let bytes = text.as_bytes();
    let mut cursor = end;
    while cursor > 0 && TRAILING_PUNCTUATION.contains(&bytes[cursor - 1]) {
        cursor -= 1;
    }
    cursor
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    mod command_tests;
    mod redaction_tests;
    mod review_tests;
    mod shell_usage_tests;
}
