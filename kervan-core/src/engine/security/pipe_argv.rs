//! Whether an interpreter in a pipeline reads its program from stdin.
//!
//! The pipe rule in `check_segment` refuses only when argv does not supply a
//! program. Anything this module cannot positively classify fails closed, so an
//! unknown or ambiguous flag shape is never waved through.

use super::INTERPRETER_NAMES;

/// Known argv shapes for one interpreter family.
struct InterpreterSpec {
    /// Flags whose value is program text (`-c`, `-e`, `--eval`).
    eval_flags: &'static [&'static str],
    /// Flags that explicitly read the program from stdin.
    stdin_flags: &'static [&'static str],
    /// Known flags that take no value and never select stdin.
    benign_flags: &'static [&'static str],
    /// Known flags that consume the next token as a value.
    value_flags: &'static [&'static str],
}

const SHELL: InterpreterSpec = InterpreterSpec {
    eval_flags: &["-c", "--command"],
    stdin_flags: &["-s"],
    benign_flags: &[
        "-x", "-v", "-e", "-u", "-f", "-i", "-l", "-a", "-b", "-n", "-p", "-t", "-m", "-B", "-C",
        "-P",
    ],
    value_flags: &["-o", "--rcfile"],
};

const PYTHON: InterpreterSpec = InterpreterSpec {
    eval_flags: &["-c"],
    stdin_flags: &[],
    benign_flags: &[
        "-u", "-B", "-E", "-I", "-s", "-v", "-O", "-OO", "-q", "-i", "-d",
    ],
    value_flags: &["-W", "-X"],
};

const PERL: InterpreterSpec = InterpreterSpec {
    eval_flags: &["-e"],
    stdin_flags: &[],
    benign_flags: &[
        "-w", "-T", "-U", "-p", "-n", "-a", "-l", "-s", "-v", "-V", "-h",
    ],
    value_flags: &["-I", "-M", "-m", "-0"],
};

const RUBY: InterpreterSpec = InterpreterSpec {
    eval_flags: &["-e"],
    stdin_flags: &[],
    benign_flags: &[
        "-w",
        "-v",
        "-d",
        "-p",
        "-n",
        "-a",
        "-l",
        "-T",
        "-U",
        "-W",
        "--verbose",
        "--debug",
    ],
    value_flags: &["-I", "-r", "-E", "-K", "--encoding"],
};

const NODE: InterpreterSpec = InterpreterSpec {
    eval_flags: &["-e", "--eval"],
    stdin_flags: &[],
    benign_flags: &["-i", "--interactive", "--no-warnings"],
    value_flags: &["-r", "--require"],
};

const OSASCRIPT: InterpreterSpec = InterpreterSpec {
    eval_flags: &["-e"],
    stdin_flags: &[],
    benign_flags: &["--help", "--version"],
    value_flags: &["-l"],
};

const PWSH: InterpreterSpec = InterpreterSpec {
    eval_flags: &["-c", "-Command"],
    stdin_flags: &[],
    benign_flags: &["--help", "--version"],
    value_flags: &[],
};

/// True when `command` is an interpreter whose argv does not supply a program,
/// so a pipe would feed its program text on stdin.
pub(super) fn reads_program_from_stdin(command: &str, args: &[String]) -> bool {
    if !INTERPRETER_NAMES.contains(&command) {
        return false;
    }
    let Some(spec) = spec_of(command) else {
        return true;
    };
    !program_in_argv(spec, args)
}

fn spec_of(command: &str) -> Option<&'static InterpreterSpec> {
    match command {
        "bash" | "sh" | "zsh" | "dash" | "ksh" | "fish" | "csh" | "tcsh" => Some(&SHELL),
        "python" | "python3" => Some(&PYTHON),
        "perl" => Some(&PERL),
        "ruby" => Some(&RUBY),
        "node" => Some(&NODE),
        "osascript" => Some(&OSASCRIPT),
        "pwsh" | "powershell" => Some(&PWSH),
        _ => None,
    }
}

/// Return `true` only for a positively recognized argv program source.
fn program_in_argv(spec: &InterpreterSpec, args: &[String]) -> bool {
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--" {
            return matches!(args.get(i + 1), Some(next) if is_script_path(next));
        }
        if arg == "-" || spec.stdin_flags.contains(&arg) {
            return false;
        }
        if let Some(payload) = eval_payload(spec, arg, args.get(i + 1)) {
            let payload = payload.trim();
            return !payload.is_empty() && payload != "-";
        }
        // Shell `+x` option toggles are not script paths.
        if arg.starts_with('+') && arg.len() > 1 {
            i += 1;
            continue;
        }
        if arg.starts_with('-') && arg.len() > 1 {
            if spec.benign_flags.contains(&arg) {
                i += 1;
                continue;
            }
            if spec.value_flags.contains(&arg) && i + 1 < args.len() {
                i += 2;
                continue;
            }
            // Unknown or ambiguous flag shape → fail closed.
            return false;
        }
        return is_script_path(&args[i]);
    }
    // Nothing or flags only: the program comes from stdin.
    false
}

fn is_script_path(arg: &str) -> bool {
    !arg.is_empty() && arg != "-" && !arg.starts_with('-')
}

/// If `arg` is an eval flag, return its program text (separated or attached).
fn eval_payload<'a>(
    spec: &InterpreterSpec,
    arg: &'a str,
    next: Option<&'a String>,
) -> Option<&'a str> {
    for flag in spec.eval_flags {
        if arg == *flag {
            return Some(next.map(String::as_str).unwrap_or(""));
        }
        if let Some(value) = arg.strip_prefix(flag) {
            // `--eval=…` and `-c'…'` (tokenize strips quotes without splitting).
            if (flag.starts_with("--") && value.starts_with('='))
                || (flag.len() == 2 && !value.is_empty())
            {
                return Some(value.strip_prefix('=').unwrap_or(value));
            }
        }
    }
    None
}
