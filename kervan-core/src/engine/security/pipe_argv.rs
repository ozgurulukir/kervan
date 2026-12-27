//! Whether an interpreter in a pipeline reads its program from stdin.
//!
//! The pipe rule in `check_segment` refuses only when argv does not supply a
//! program. Anything this module cannot positively classify fails closed, so an
//! unknown or ambiguous flag shape is never waved through.

use super::INTERPRETER_NAMES;

/// Paths that make an interpreter read its program from stdin even when the
/// token sits in script-path position.
const STDIN_PATHS: &[&str] = &["/dev/stdin", "/dev/fd/0", "/proc/self/fd/0"];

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
        if let Some((payload, _)) = eval_payload_in_spec(spec, arg, args.get(i + 1)) {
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
    !arg.is_empty() && arg != "-" && !arg.starts_with('-') && !is_stdin_path(arg)
}

/// Lexically normalize a path the way the kernel would resolve it, so aliases
/// like `/dev/../dev/stdin` cannot slip past the stdin check.
fn is_stdin_path(arg: &str) -> bool {
    let mut parts: Vec<&str> = Vec::new();
    for part in arg.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    let normalized = format!("/{}", parts.join("/"));
    STDIN_PATHS.contains(&normalized.as_str())
}

/// Whether an eval flag's payload was the next token or glued onto the flag.
enum EvalPayloadForm {
    Separated,
    Attached,
}

/// Program texts carried in eval flags beyond `-c`/`--command` (which
/// `command_flag_form` already re-checks), so the pipe rule and the payload rule
/// agree on which flags carry a program text that must be inspected.
pub(super) fn extra_eval_payloads(command: &str, args: &[String]) -> Vec<String> {
    let Some(spec) = spec_of(command) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (index, arg) in args.iter().enumerate() {
        let Some((payload, form)) = spec
            .eval_flags
            .iter()
            .filter(|flag| **flag != "-c" && **flag != "--command")
            .find_map(|flag| match_flag_payload(flag, arg, args.get(index + 1)))
        else {
            continue;
        };
        let mut payload = payload.to_string();
        if matches!(form, EvalPayloadForm::Attached) {
            let tail = args[index + 1..].join(" ");
            if !tail.trim().is_empty() {
                payload.push(' ');
                payload.push_str(&tail);
            }
        }
        if !payload.trim().is_empty() {
            out.push(payload);
        }
        break;
    }
    out
}

fn eval_payload_in_spec<'a>(
    spec: &InterpreterSpec,
    arg: &'a str,
    next: Option<&'a String>,
) -> Option<(&'a str, EvalPayloadForm)> {
    spec.eval_flags
        .iter()
        .find_map(|flag| match_flag_payload(flag, arg, next))
}

/// Match one eval flag against `arg`, returning its payload (separated or attached).
fn match_flag_payload<'a>(
    flag: &str,
    arg: &'a str,
    next: Option<&'a String>,
) -> Option<(&'a str, EvalPayloadForm)> {
    if arg == flag {
        return Some((
            next.map(String::as_str).unwrap_or(""),
            EvalPayloadForm::Separated,
        ));
    }
    if let Some(value) = arg.strip_prefix(flag) {
        // `--eval=…` and `-c'…'` (tokenize strips quotes without splitting).
        if flag.starts_with("--") && value.starts_with('=') {
            return Some((&value[1..], EvalPayloadForm::Attached));
        }
        if flag.len() == 2 && !value.is_empty() {
            return Some((value, EvalPayloadForm::Attached));
        }
    }
    None
}
