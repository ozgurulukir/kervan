//! Built-in write-path deny: `.env`, `.git/*`, `*/.ssh/*` (#636); plus
//! the state-root instruction/config files, anchored at the resolved
//! state root (#1097).
//!
//! Some paths are never a legitimate agent deliverable. They hold credentials
//! (`.env` files, `.ssh` keys and `authorized_keys`) or the repository's own
//! integrity (`.git`), and a write to one of them is far more likely to be a
//! prompt-injected or mistaken action than an intent the operator would
//! approve. This predicate is therefore **not** a configurable rule: it is
//! evaluated by `PermissionManager::check_permission_with_read_only` before
//! every configured rule, runtime overlay and mode, so no `always_allow_rules`
//! entry, headless toolbelt seed, "Always allow" grant, or
//! `PermissionMode::BypassPermissions` can widen it.
//!
//! Scope: the write-capable builtins that take a target path
//! (`FileWrite`, `FileEdit`, `NotebookEditTool`). `Bash` is out of scope here
//! — a shell redirect is not a path argument, and parsing one reliably is a
//! different (unsolved) problem; `engine::security::check_dangerous_command`
//! remains the shell-level gate. Unknown tools (MCP, remote proxies) carry no
//! declared path field, so they are not covered either.
//!
//! Evaluation is purely lexical: the raw input path is split into components
//! and `.`/`..` are resolved textually, with no filesystem access. That keeps
//! the check side-effect free and testable without a tempdir. The cost is that
//! a SYMLINK pointing into a protected location is invisible here; the write
//! tools' own `resolve_and_validate_path` resolution remains responsible for
//! symlink escapes, so this predicate is an additional floor, not the whole
//! boundary.

/// Write tools and the JSON input field holding their target path. Aliases are
/// included so a caller that resolves a tool by its alias name is still
/// covered; the executor passes `Tool::name()`, i.e. the canonical name.
const WRITE_TARGETS: &[(&[&str], &str)] = &[
    (&["FileWrite", "Write"], "file_path"),
    (&["FileEdit", "Edit"], "file_path"),
    (&["NotebookEditTool", "NotebookEdit"], "notebook_path"),
];

/// `.env` variants that carry no secrets (committed placeholders). Everything
/// else beginning with `.env.` is treated as a credential file.
const ENV_TEMPLATE_SUFFIXES: &[&str] = &["example", "sample", "template", "dist"];

/// The `input` field that carries `tool_name`'s write target, if any.
fn target_field(tool_name: &str) -> Option<&'static str> {
    WRITE_TARGETS
        .iter()
        .find(|(names, _)| names.iter().any(|n| n.eq_ignore_ascii_case(tool_name)))
        .map(|(_, field)| *field)
}

/// Lexical path components with `.` dropped and `..` applied. Both `/` and `\`
/// separate, so a Windows-style path cannot smuggle a component past the
/// check.
fn lexical_components(path: &str) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    for part in path.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// Why `components` names a protected location, or `None` when it does not.
fn protected_reason(components: &[&str]) -> Option<&'static str> {
    if components.iter().any(|c| c.eq_ignore_ascii_case(".git")) {
        return Some("it is inside .git, which holds repository metadata and hooks");
    }
    if components.iter().any(|c| c.eq_ignore_ascii_case(".ssh")) {
        return Some("it is inside .ssh, which holds SSH private keys and authorized_keys");
    }
    let file = components.last()?.to_ascii_lowercase();
    // `.env`, `prod.env`, and secret-bearing variants like `.env.local` or
    // `.env.production`; placeholder templates stay writable.
    let env_like = file.ends_with(".env")
        || matches!(file.strip_prefix(".env."), Some(rest) if !ENV_TEMPLATE_SUFFIXES.contains(&rest));
    if env_like {
        return Some("it is an .env file, which holds service credentials");
    }
    None
}

/// Deny message for a write that targets a protected path, or `None` when the
/// invocation is out of scope (not a path-taking write tool, no serialized
/// input, no target path).
///
/// The manager runs `validate_input` first, so a path-taking write tool that
/// reaches this check without a path is already invalid; a missing field here
/// therefore contributes nothing instead of denying everything.
pub fn denied_write_target(tool_name: &str, input_description: Option<&str>) -> Option<String> {
    let field = target_field(tool_name)?;
    let input: serde_json::Value = serde_json::from_str(input_description?).ok()?;
    let raw = input.get(field)?.as_str()?;
    let components = lexical_components(raw);
    let reason = protected_reason(&components)?;
    Some(format!(
        "path '{raw}' is protected: {reason}. This built-in rule is checked before \
         every permission rule and mode, so no allow rule, grant, or BypassPermissions \
         mode can override it. Write to a different path (for example `.env.example` \
         for a template), or have the operator change this file directly."
    ))
}

/// State-root instruction/config files protected from agent writes
/// (#1097): the user-level global instruction layer and the daemon
/// config, both loaded unconditionally into every session.
///
/// The comparison is anchored: only a target that resolves (lexically)
/// to exactly `<state_root>/<name>` is protected. A project `AGENTS.md`
/// or `config.json` anywhere else stays writable — the lexical deny
/// above cannot express "this directory only" without also banning
/// legitimate project files, which is why this predicate takes the
/// resolved root explicitly instead of joining the basename rules.
/// `..`/`.` resolve textually first, so `~/.kervan/sub/../AGENTS.md`
/// still names the protected file; a target that cancels out of the
/// root (`~/.kervan/../AGENTS.md`) does not.
pub fn is_protected_state_root_file(target: &str, state_root: &std::path::Path) -> bool {
    let Some(root) = state_root.to_str() else {
        return false;
    };
    let root_components = lexical_components(root);
    if root_components.is_empty() {
        return false;
    }
    let target_components = lexical_components(target);
    // Case-insensitive component equality: the protected basenames are
    // exact names, and the root components come from the operator's own
    // environment, so a differently-cased spelling of the same path on a
    // case-insensitive filesystem must not slip past.
    let inside_root = target_components.len() > root_components.len()
        && target_components[..root_components.len()]
            .iter()
            .zip(&root_components)
            .all(|(a, b)| a.eq_ignore_ascii_case(b));
    if !inside_root {
        return false;
    }
    let rest = &target_components[root_components.len()..];
    rest.len() == 1
        && (rest[0].eq_ignore_ascii_case("AGENTS.md")
            || rest[0].eq_ignore_ascii_case("config.json"))
}

/// Deny message when a write targets one of the protected state-root
/// files (#1097), or `None` when out of scope (not a path-taking write
/// tool, no serialized input, or the target is not protected). Mirrors
/// [`denied_write_target`] so the manager evaluates both built-in
/// denies together at step 0.
pub fn denied_state_root_target(
    tool_name: &str,
    input_description: Option<&str>,
    state_root: &std::path::Path,
) -> Option<String> {
    let field = target_field(tool_name)?;
    let input: serde_json::Value = serde_json::from_str(input_description?).ok()?;
    let raw = input.get(field)?.as_str()?;
    if !is_protected_state_root_file(raw, state_root) {
        return None;
    }
    Some(format!(
        "path '{raw}' is protected: it is a state-root instruction or config file          (AGENTS.md / config.json under the daemon state root), which every future          session loads unconditionally. This built-in rule is checked before every          permission rule and mode, so no allow rule, grant, or BypassPermissions          mode can override it. Have the operator change this file directly, or          write instructions for this project to the project's own AGENTS.md."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn denied(tool: &str, input: serde_json::Value) -> Option<String> {
        denied_write_target(tool, Some(&input.to_string()))
    }

    #[test]
    fn denies_env_git_and_ssh_writes() {
        for path in [
            ".env",
            "config.env",
            ".env.local",
            "./.env",
            "app/../.env",
            ".git/config",
            ".git/hooks/pre-commit",
            "/repo/.git",
            "~/.ssh/authorized_keys",
            "/home/someone/.ssh/id_ed25519",
            ".ssh/config",
        ] {
            assert!(
                denied(
                    "FileWrite",
                    serde_json::json!({ "file_path": path, "content": "x" })
                )
                .is_some(),
                "FileWrite to {path} must be denied"
            );
        }
    }

    #[test]
    fn covers_edit_and_notebook_paths() {
        assert!(denied("FileEdit", serde_json::json!({ "file_path": ".env" })).is_some());
        assert!(denied(
            "NotebookEditTool",
            serde_json::json!({ "notebook_path": ".git/config" })
        )
        .is_some());
        assert!(denied("Write", serde_json::json!({ "file_path": ".env" })).is_some());
    }

    #[test]
    fn leaves_ordinary_and_read_only_targets_alone() {
        for path in [
            "src/main.rs",
            ".gitignore",
            "docs/.github/workflows/ci.yml",
            ".env.example",
            ".env.sample",
            "env.rs",
        ] {
            assert!(
                denied("FileWrite", serde_json::json!({ "file_path": path })).is_none(),
                "FileWrite to {path} must not be denied"
            );
        }
        // A read tool of the same name shape is never affected: FileRead has
        // no write target field at all.
        assert!(denied("FileRead", serde_json::json!({ "file_path": ".env" })).is_none());
        assert!(denied("Bash", serde_json::json!({ "command": "echo x > .env" })).is_none());
    }

    #[test]
    fn missing_input_or_path_is_inert() {
        assert!(denied_write_target("FileWrite", None).is_none());
        assert!(denied("FileWrite", serde_json::json!({ "content": "x" })).is_none());
        assert!(denied("FileWrite", serde_json::json!({ "file_path": 7 })).is_none());
        assert!(denied_write_target("FileWrite", Some("not json")).is_none());
    }

    #[test]
    fn state_root_files_are_protected_only_at_the_root() {
        let root = std::path::Path::new("/home/op/.kervan");
        for path in [
            "/home/op/.kervan/AGENTS.md",
            "/home/op/.kervan/config.json",
            "/home/op/.kervan/sub/../AGENTS.md",
            "./home/op/.kervan/AGENTS.md",
        ] {
            assert!(
                is_protected_state_root_file(path, root),
                "{path} must be protected"
            );
        }
        for path in [
            "/home/op/project/AGENTS.md",
            "/home/op/project/config.json",
            "/home/op/.kervan/sessions/note.md",
            "/home/op/.kervan/nested/AGENTS.md",
            "/home/op/.kervan/../AGENTS.md",
            "/home/op/.kervan/AGENTS.md.bak",
            "AGENTS.md",
        ] {
            assert!(
                !is_protected_state_root_file(path, root),
                "{path} must not be protected"
            );
        }
        // Relative root spelling denies the matching relative target.
        let rel_root = std::path::Path::new(".kervan");
        assert!(is_protected_state_root_file(
            ".kervan/config.json",
            rel_root
        ));
    }

    #[test]
    fn dot_segments_cannot_hide_or_invent_a_protected_path() {
        // `.env` cancelled by `..` is a different path, and must not deny.
        assert!(denied(
            "FileWrite",
            serde_json::json!({ "file_path": ".env/../notes.md" })
        )
        .is_none());
        // `.git` cancelled by `..` likewise.
        assert!(denied(
            "FileWrite",
            serde_json::json!({ "file_path": ".git/../README.md" })
        )
        .is_none());
        // ... but `..` in front of the protected component still denies.
        assert!(denied(
            "FileWrite",
            serde_json::json!({ "file_path": "a/b/../../.env" })
        )
        .is_some());
    }
}
