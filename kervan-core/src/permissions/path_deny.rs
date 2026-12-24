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
//! Evaluation is lexical first (components split, `.`/`..` resolved
//! textually), then canonical: the existing prefix is resolved through
//! symlinks (`canonicalize_existing_prefix`, ancestors for a
//! not-yet-created tail) and the canonical target is re-checked, so a
//! symlink inside a granted prefix cannot smuggle a write into a
//! protected location. The write tools' `resolve_and_validate_path`
//! remains the second guard; this predicate is an additional floor.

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

/// Backup suffixes on a credential file still name the credential
/// (`prod.env.bak`, `.env~`): stripping them before matching keeps a
/// backup from slipping the deny while templates stay writable.
const BACKUP_SUFFIXES: &[&str] = &[".bak", ".backup", ".old", ".orig", ".save", "~"];

/// The `input` field that carries `tool_name`'s write target, if any.
fn target_field(tool_name: &str) -> Option<&'static str> {
    WRITE_TARGETS
        .iter()
        .find(|(names, _)| names.iter().any(|n| n.eq_ignore_ascii_case(tool_name)))
        .map(|(_, field)| *field)
}

/// Whether `tool_name` is one of the built-in path-taking WRITE tools
/// (`FileWrite`, `FileEdit`, `NotebookEditTool`, aliases included).
///
/// Used by the executor's worktree-scope check (#1332): a worktree-scoped
/// headless bridge auto-proceeds a fall-through Ask only for these tools,
/// whose own validators confine every write to the boundary roots — never
/// for shell tools (`Bash`) whose targets are not a declared path argument.
pub(crate) fn is_write_path_tool(tool_name: &str) -> bool {
    target_field(tool_name).is_some()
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

/// Whether a lower-cased final component names a credential file:
/// `.envrc`, `*.env`, `.env.<variant>` (templates excluded), each also
/// under a backup suffix and under Windows-style trailing `.`/` `.
fn is_credential_file(lower: &str) -> bool {
    let mut file = lower.trim_end_matches(['.', ' ']);
    while let Some(suffix) = BACKUP_SUFFIXES.iter().find(|s| file.ends_with(**s)) {
        file = file[..file.len() - suffix.len()].trim_end_matches(['.', ' ']);
    }
    if file.is_empty() {
        return false;
    }
    if file.ends_with(".envrc") || file.ends_with(".env") {
        return true;
    }
    match file.find(".env.") {
        Some(pos) => {
            let first = file[pos + 5..].split('.').next().unwrap_or("");
            !ENV_TEMPLATE_SUFFIXES.contains(&first)
        }
        None => false,
    }
}

/// Why `components` names a protected location, or `None` when it does not.
/// Trailing `.`/` ` is stripped per component (Windows ignores it), so
/// `.env.`, `.git ` and `.ssh.` cannot smuggle past the lexical check.
fn protected_reason(components: &[&str]) -> Option<&'static str> {
    if components
        .iter()
        .any(|c| c.trim_end_matches(['.', ' ']).eq_ignore_ascii_case(".git"))
    {
        return Some("it is inside .git, which holds repository metadata and hooks");
    }
    if components
        .iter()
        .any(|c| c.trim_end_matches(['.', ' ']).eq_ignore_ascii_case(".ssh"))
    {
        return Some("it is inside .ssh, which holds SSH private keys and authorized_keys");
    }
    let file = components.last()?.to_ascii_lowercase();
    if is_credential_file(&file) {
        return Some("it is an .env file, which holds service credentials");
    }
    None
}

/// Protected reason for the canonical (symlink-resolved) form of `raw`:
/// existing ancestors resolve, a non-existent tail is rejoined verbatim,
/// so a symlinked prefix landing in a denied location is denied even
/// when the lexical spelling looks ordinary (#1181). The canonical
/// spelling still passes through `lexical_components` so a `..` the
/// resolver could not apply textually (missing intermediate) cancels
/// exactly as in the lexical arm.
fn canonical_protected_reason(raw: &str) -> Option<&'static str> {
    let canon = crate::mesh::extraction::canonicalize_existing_prefix(std::path::Path::new(raw));
    let canon_str = canon.to_string_lossy();
    let components = lexical_components(&canon_str);
    protected_reason(&components)
}

/// Whether `path` (already resolved by a write tool) names a protected
/// location, for the canonical-grant recheck in `path_utils` (#1181).
pub(crate) fn is_protected_write_path(path: &std::path::Path) -> bool {
    let path_str = path.to_string_lossy();
    let components = lexical_components(&path_str);
    protected_reason(&components).is_some()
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
    let reason = protected_reason(&components).or_else(|| canonical_protected_reason(raw))?;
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
    if state_root_file_lexical(target, state_root) {
        return true;
    }
    // Canonical arm (#1181): a symlink inside a granted prefix pointing
    // at `<root>/AGENTS.md|config.json` resolves there through its
    // existing prefix (non-existent tails rejoin verbatim), so the
    // lexical spelling need not sit under the root at all.
    let canon_target =
        crate::mesh::extraction::canonicalize_existing_prefix(std::path::Path::new(target));
    let canon_root = crate::mesh::extraction::canonicalize_existing_prefix(state_root);
    state_root_file_lexical(&canon_target.to_string_lossy(), &canon_root)
}

fn state_root_file_lexical(target: &str, state_root: &std::path::Path) -> bool {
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
    let base = rest.first().map(|b| b.trim_end_matches(['.', ' ']));
    rest.len() == 1
        && matches!(base, Some(b) if b.eq_ignore_ascii_case("AGENTS.md") || b.eq_ignore_ascii_case("config.json"))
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
#[path = "path_deny_tests.rs"]
mod tests;
