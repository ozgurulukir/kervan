//! PowerShell destructive-command rules.
//!
//! The POSIX rule table in `security.rs` does not recognize PowerShell cmdlets,
//! their aliases, or Windows drive roots. This module applies a PowerShell-aware
//! rule set when the native shell is PowerShell (`cfg!(windows)`) or when an
//! explicit `pwsh`/`powershell` invocation appears anywhere in the command
//! (including on Linux, where `-Command` payloads are re-checked).
//!
//! Matching resolves the cmdlet name through the alias table and is
//! case-insensitive, so raw spelling variants cannot slip through.
//!
//! The same rules also run on a `tree-sitter-powershell` parse tree
//! ([`ast`]): when the source is a word-only command sequence, cmdlet and
//! parameter nodes are judged directly, and a here-string body — a string
//! literal, never a command node — cannot be mistaken for a cmdlet. The
//! text rules below stay as the second pass for everything the parse
//! extraction cannot resolve statically, so no verdict changes except
//! here-string bodies ceasing to be judged as commands.

mod args;
pub(super) mod ast;
pub(super) mod here_string;
pub(super) mod subexpression;
use args::{
    cmd_payloads, is_bcdedit_destructive, is_dangerous_delete_target, is_recursive_flag,
    is_registry_hive, normalize_exe, powershell_payloads, ps_tokenize, remove_item_targets,
};

use super::SecurityError;

const MAX_DEPTH: usize = 8;

const POWERSHELL_EXES: &[&str] = &["pwsh", "powershell", "powershell_ise"];
const REMOVE_ITEM_ALIASES: &[&str] = &["remove-item", "rm", "ri", "rd", "rmdir", "del", "erase"];
const VOLUME_DESTROYERS: &[&str] = &[
    "format-volume",
    "clear-disk",
    "initialize-disk",
    "remove-partition",
];
const POWER_COMMANDS: &[&str] = &["stop-computer", "restart-computer", "shutdown", "diskpart"];

/// Whether PowerShell rules should run for this command line.
pub(super) fn applies(cmd: &str) -> bool {
    if cfg!(windows) {
        return true;
    }
    super::split_segments(cmd).iter().any(|(_, segment)| {
        let tokens = ps_tokenize(segment);
        let (command, _) = super::effective_command(&tokens);
        is_powershell_exe(&normalize_exe(&command))
    })
}

pub(super) fn check(cmd: &str) -> Result<(), SecurityError> {
    check_at_depth(cmd, 0)
}

fn check_at_depth(cmd: &str, depth: usize) -> Result<(), SecurityError> {
    if depth > MAX_DEPTH {
        return Err(SecurityError::NestingTooDeep);
    }
    // Here-string bodies are data, not commands: strip them before any
    // splitting, mirroring heredoc stripping for POSIX shells. An
    // unterminated here-string keeps its text (fail closed).
    let stripped = here_string::strip(cmd);
    // Staged AST pass on cmdlet/parameter nodes: silent when the source
    // is not a word-only sequence, so the text rules below stay the
    // authority for those shapes.
    check_ast(&stripped, depth)?;
    // Subexpressions execute wherever they appear in code or in
    // double-quoted strings, so judge each one recursively: a benign
    // wrapper (`Write-Output $(…)`) must not hide a destructive inner,
    // including one nested inside a re-emitted here-string inner.
    for inner in subexpression::extract_from_code(&stripped) {
        check_at_depth(&inner, depth + 1)?;
    }
    for (_, segment) in ps_split_segments(&stripped) {
        check_segment(&segment, depth)?;
    }
    Ok(())
}

/// Run only the AST-ported cmdlet rules. `Ok(())` means either no rule
/// fired or the source had no word-only parse (the text twin decides).
pub(super) fn check_ast(source: &str, depth: usize) -> Result<(), SecurityError> {
    if depth > MAX_DEPTH {
        return Err(SecurityError::NestingTooDeep);
    }
    let Some(commands) = ast::commands(source) else {
        return Ok(());
    };
    for argv in &commands {
        check_ast_argv(argv, depth)?;
    }
    Ok(())
}

fn check_ast_argv(argv: &[String], depth: usize) -> Result<(), SecurityError> {
    let Some((command, args)) = argv.split_first() else {
        return Ok(());
    };
    let name = normalize_exe(command);
    if is_powershell_exe(&name) {
        for payload in powershell_payloads(args) {
            check_at_depth(&payload, depth + 1)?;
        }
        return Ok(());
    }
    if name == "cmd" {
        for payload in cmd_payloads(args) {
            check_at_depth(&payload, depth + 1)?;
        }
        return Ok(());
    }
    check_destructive(&name, args)
}

/// Split a PowerShell command line at unquoted statement separators.
///
/// Unlike POSIX `split_segments`, `\` is a path separator rather than an escape
/// (PowerShell escapes with `` ` ``), so `C:\; Get-Date` splits at `;` instead
/// of gluing `\;` onto the drive root and hiding the deletion target.
fn ps_split_segments(cmd: &str) -> Vec<(char, String)> {
    let mut out: Vec<(char, String)> = Vec::new();
    let mut current = String::new();
    let mut separator = '\0';
    let mut quote: Option<char> = None;
    let mut chars = cmd.chars().peekable();

    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            if c == '`' && q == '"' {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            } else {
                current.push(c);
                if c == q {
                    quote = None;
                }
            }
            continue;
        }
        match c {
            '\'' | '"' => {
                quote = Some(c);
                current.push(c);
            }
            '`' => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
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

fn check_segment(segment: &str, depth: usize) -> Result<(), SecurityError> {
    // Strip leading scriptblock/subexpression grouping so `& { Remove-Item … }`
    // is judged on the cmdlet rather than on the `{` wrapper.
    let segment = segment
        .trim_start()
        .trim_start_matches(['{', '}', '(', ')']);
    let tokens = ps_tokenize(segment);
    if tokens.is_empty() {
        return Ok(());
    }
    let (command, args) = super::effective_command(&tokens);
    let name = normalize_exe(&command);

    if is_powershell_exe(&name) {
        for payload in powershell_payloads(&args) {
            check_at_depth(&payload, depth + 1)?;
        }
        return Ok(());
    }
    if name == "cmd" {
        for payload in cmd_payloads(&args) {
            check_at_depth(&payload, depth + 1)?;
        }
        return Ok(());
    }

    check_destructive(&name, &args)
}

/// Destructive-cmdlet rules shared by the text checker and the AST pass,
/// so both twins produce byte-identical refusals.
fn check_destructive(name: &str, args: &[String]) -> Result<(), SecurityError> {
    if VOLUME_DESTROYERS.contains(&name) {
        return Err(SecurityError::BlockedCommand(format!(
            "Dangerous command: PowerShell {}",
            canonical_name(name)
        )));
    }
    if POWER_COMMANDS.contains(&name) {
        let display = canonical_name(name);
        return Err(SecurityError::BlockedCommand(format!(
            "Dangerous command: PowerShell {display}"
        )));
    }
    if name == "bcdedit" {
        if let Some(flag) = args
            .iter()
            .find(|a| is_bcdedit_destructive(&a.to_lowercase()))
        {
            return Err(SecurityError::BlockedCommand(format!(
                "Dangerous command: bcdedit {flag}"
            )));
        }
        return Ok(());
    }
    if REMOVE_ITEM_ALIASES.contains(&name) {
        let recursive = args.iter().any(|a| is_recursive_flag(&a.to_lowercase()));
        if recursive {
            for target in remove_item_targets(args) {
                if is_registry_hive(&target) {
                    return Err(SecurityError::BlockedCommand(format!(
                        "Dangerous command: PowerShell Remove-Item -Recurse on registry hive {target}"
                    )));
                }
                if is_dangerous_delete_target(&target) {
                    let via = if name == "remove-item" {
                        String::new()
                    } else {
                        format!(" (via {name})")
                    };
                    return Err(SecurityError::BlockedCommand(format!(
                        "Dangerous command: PowerShell Remove-Item -Recurse on {target}{via}"
                    )));
                }
            }
        }
    }
    Ok(())
}

fn is_powershell_exe(name: &str) -> bool {
    POWERSHELL_EXES.contains(&name)
}

fn canonical_name(name: &str) -> &'static str {
    match name {
        "format-volume" => "Format-Volume",
        "clear-disk" => "Clear-Disk",
        "initialize-disk" => "Initialize-Disk",
        "remove-partition" => "Remove-Partition",
        "stop-computer" => "Stop-Computer",
        "restart-computer" => "Restart-Computer",
        "shutdown" => "shutdown",
        "diskpart" => "diskpart",
        _ => "Remove-Item",
    }
}
