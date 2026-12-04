//! Skill-script allowance policy for Bash tool invocations.

use crate::engine::trust;
use serde_json::Value;

/// Characters/sequences that make a Bash command ineligible for the #334
/// bundled-script allowance: no chaining, no piping, no backgrounding, no
/// command/variable substitution, no escaping, no redirection, no brace
/// expansion, no subshell grouping, no newline (a second command line).
/// Conservative on purpose — a command that can compose a second command,
/// feed a payload into a second interpreter, or expand into different bytes
/// than the ones inspected can escape the skill directory, which is the only
/// thing the allowance is scoped to. A bare `(cmd)` subshell carries none of
/// the other needles, so the parens are listed explicitly.
///
/// `&&` / `||` are redundant now that `&` and `|` are listed; they stay as
/// belt-and-braces so a future relaxation of the single-char entries cannot
/// silently re-open chaining.
pub(crate) const SKILL_SCRIPT_FORBIDDEN: [&str; 17] = [
    ";", "|", "&", "&&", "||", "$", "$(", "`", ">", "<", "{", "}", "(", ")", "\\", "\n", "\r",
];

/// True when `command` contains a sequence that can compose, redirect, or
/// expand a second command (chaining, piping, substitution, redirection,
/// brace expansion, escaping, or a second line). Shared with the permission
/// rule matcher so an allow glob can never authorize a compound command.
pub(crate) fn contains_shell_control(command: &str) -> bool {
    SKILL_SCRIPT_FORBIDDEN
        .iter()
        .any(|needle| command.contains(needle))
}

/// Allowlisted script interpreters permitted as token 0 when invoking a bundled
/// skill script by absolute path as token 1.
const ALLOWED_INTERPRETERS: &[&str] = &[
    "sh", "bash", "dash", "zsh", "python", "python3", "node", "bun", "deno", "ruby", "perl",
];

/// Inline-eval flags (`-c`, `-e`, `-E`, `-m`, `--command`, `--eval`) are refused
/// outright: they hand an arbitrary program or module to an interpreter, which no
/// path-prefix check can constrain. Shells and interpreters accept CLUSTERED
/// short flags, so the check must be by shape, not by exact token: `bash -xc
/// '<program>'` and `sh -lc '<program>'` are the same escape as `-c`.
pub fn skill_script_forbidden_flag(token: &str) -> bool {
    if token.starts_with("--command") || token.starts_with("--eval") {
        return true;
    }
    token.strip_prefix('-').is_some_and(|rest| {
        !rest.is_empty()
            && rest.chars().all(|c| c.is_ascii_alphabetic())
            && rest.chars().any(|c| matches!(c, 'c' | 'e' | 'E' | 'm'))
    })
}

/// Lexically normalize `.` / `..` WITHOUT touching the filesystem (the
/// existence/canonicalize check comes later, in [`skill_script_canonical`]).
/// Needed so `../..` escapes are caught even for paths that do not exist yet.
pub(crate) fn lexical_normalize(path: &std::path::Path) -> std::path::PathBuf {
    use std::path::Component;
    let mut out = std::path::PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Split a command into whitespace-separated tokens with simple leading /
/// trailing quotes stripped (`"/a/b.sh"` ⇒ `/a/b.sh`). Never returns empty
/// tokens.
pub(crate) fn skill_script_tokens(command: &str) -> Vec<String> {
    command
        .split_whitespace()
        .map(|t| t.trim_matches('"').trim_matches('\'').to_string())
        .filter(|t| !t.is_empty())
        .collect()
}

/// The path-shaped tokens of a command, or `None` when the command is
/// ineligible for the #334 allowance at all (forbidden metacharacter, a
/// `-c`-family flag, no path token, or nothing but whitespace). A "path token"
/// is any token containing `/` or starting with `.` — flags and bare program
/// names are ignored.
pub(crate) fn skill_script_path_tokens(command: &str) -> Option<Vec<String>> {
    if command.trim().is_empty() {
        return None;
    }
    if SKILL_SCRIPT_FORBIDDEN
        .iter()
        .any(|needle| command.contains(needle))
    {
        return None;
    }
    let tokens = skill_script_tokens(command);
    if tokens.iter().any(|t| skill_script_forbidden_flag(t)) {
        return None;
    }
    let paths: Vec<String> = tokens
        .into_iter()
        .filter(|t| t.contains('/') || t.starts_with('.'))
        .collect();
    if paths.is_empty() {
        return None;
    }
    Some(paths)
}

/// Canonical form of `path` for the prefix comparison: lexical `.`/`..`
/// normalization FIRST (so traversal is removed before any filesystem
/// question is asked), then `canonicalize` (so a symlink is resolved and the
/// comparison is against REAL bytes). Returns `None` when the path cannot be
/// canonicalized — i.e. it does not exist — because an unresolvable path can
/// never be proven to be inside the activated skill directory.
pub(crate) fn skill_script_canonical(path: &std::path::Path) -> Option<std::path::PathBuf> {
    lexical_normalize(path).canonicalize().ok()
}

/// #334 (policy B) the whole allowance decision, as a pure function.
///
/// Returns the ACTIVATED skill directory that the command resolves into when
/// the invocation is permitted, `None` when it is not. The caller (the
/// read-only trust-scope gate in [`execute_tool_with_permission`]) skips the
/// denial only on `Some`, and emits one audit event per PERMITTED call —
/// i.e. only once permission resolution has cleared the call for execution
/// (see [`emit_skill_script_allowed`]).
///
/// Rules, all of which must hold:
/// 1. `allow_skill_scripts` (global config, default false) is true;
/// 2. the activated-directory cell is wired and non-empty;
/// 3. the tool is the shell tool (`Shell`, or an accepted `Bash`/`sh`/`pwsh` alias);
/// 4. `input.command` carries none of [`SKILL_SCRIPT_FORBIDDEN`] — no `;`,
///    `|`, `&`, `&&`, `||`, `$`, `$(`, backtick, `>`, `<`, `{`, `}`, `(`,
///    `)`, `\` or newline — and no inline-eval flag (`-c`, `-e`, `-E`, `-m`,
///    `--command`, `--eval`);
/// 5. invocation shape is restricted to either:
///    - token 0 is an absolute path inside an activated skill directory, OR
///    - token 0 is an allowlisted interpreter (`sh`, `bash`, `python3`, etc.)
///      and token 1 is an absolute path inside an activated skill directory;
/// 6. every path-shaped token is ABSOLUTE and canonicalizes to a location under
///    one of the canonicalized activated skill directories (symlink escapes fail).
pub fn skill_script_dir_allowed(
    allow_skill_scripts: bool,
    dirs: Option<&crate::tools::builtins::SkillScriptDirs>,
    tool_name: &str,
    input: &Value,
) -> Option<std::path::PathBuf> {
    if !allow_skill_scripts {
        return None;
    }
    let dirs = dirs?;
    if !crate::tools::trait_def::tool_names_equivalent(tool_name, "Shell") {
        return None;
    }
    let command = input.get("command").and_then(|v| v.as_str())?;
    let path_tokens = skill_script_path_tokens(command)?;
    let tokens = skill_script_tokens(command);
    let first = tokens.first()?;

    // Enforce invocation shape: either direct absolute executable in the skill
    // directory, or an allowlisted interpreter with the script as token 1.
    let script_token = if std::path::Path::new(first).is_absolute() {
        first
    } else if ALLOWED_INTERPRETERS.contains(&first.as_str()) {
        let second = tokens.get(1)?;
        if !std::path::Path::new(second).is_absolute() {
            return None;
        }
        second
    } else {
        return None;
    };

    // Snapshot + canonicalize the activated directories (insertion already
    // canonicalizes; re-canonicalizing keeps the check correct even if a
    // test/caller seeded the cell by hand).
    let activated: Vec<std::path::PathBuf> = dirs
        .read()
        .map(|set| set.iter().cloned().collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|dir| dir.canonicalize().ok())
        .collect();
    if activated.is_empty() {
        return None;
    }

    // Verify the target script token itself resolves inside an activated dir.
    let script_canonical = skill_script_canonical(std::path::Path::new(script_token))?;
    let matched = activated
        .iter()
        .find(|dir| script_canonical.starts_with(dir))
        .cloned()?;

    for token in path_tokens {
        let raw = std::path::Path::new(&token);
        if !raw.is_absolute() {
            // Relative path token: the contract is absolute-only.
            return None;
        }
        let canonical = skill_script_canonical(raw)?;
        if !activated.iter().any(|dir| canonical.starts_with(dir)) {
            return None;
        }
    }
    Some(matched)
}

/// Emit the #334 `skill.script_allowed` audit record for a call that is
/// ACTUALLY about to execute.
///
/// Deliberately NOT called where the allowance is granted: the allowance only
/// skips the read-only trust-scope denial, so a call can still be denied by a
/// deny rule, a non-interactive bridge, or an operator "no" / ask timeout. The
/// event means "a skill script was permitted to run", so it is emitted from the
/// execution sites — after rule resolution (and, when prompted, after the gate
/// decision) has cleared the call. `audit` is `None` for every non-allowance
/// call and after the first emission, so calling this on any path is a no-op.
pub(crate) fn emit_skill_script_allowed(audit: Option<(std::path::PathBuf, String)>) {
    if let Some((dir, command)) = audit {
        trust::emit_to(
            None,
            trust::skill_script_allowed_event(&dir.to_string_lossy(), &command),
        );
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashSet;
    use std::sync::{Arc, RwLock};
    use tempfile::tempdir;

    fn bash_input(cmd: &str) -> Value {
        json!({ "command": cmd })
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
}
