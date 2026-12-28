//! Parse gate and word-only command-sequence extraction on `tree-sitter-bash`
//! and `tree-sitter-powershell` trees. Both grammars share one fail-closed
//! gate: any syntax error makes the parse return `None`.
//!
//! The parser is a *second pass* over the text checker during the staged
//! migration: a parse error, an unsupported node, or an unresolved shell word
//! makes this module return `None`, leaving the existing text verdict intact.
//! It never approves a command on its own.

use tree_sitter::{Node, Parser};

// Named node kinds permitted inside a word-only command sequence.
// Only the spine of a command line (`program`, `list`, `pipeline`, `command`)
// and literal word leaves are allowed. Redirections, substitutions, control
// flow, subshells, and expansions are deliberately absent: they cannot be
// resolved into a static argv without executing the shell.
const ALLOWED_NAMED_KINDS: &[&str] = &[
    "program",
    "list",
    "pipeline",
    "command",
    "command_name",
    "word",
    "string",
    "string_content",
    "raw_string",
    "number",
    "concatenation",
];

// Anonymous operator tokens permitted between commands. `&` (background) and
// `|&` (combined stdout/stderr pipe) are excluded: only `&& || ; |` and line
// breaks form a word-only command sequence.
const ALLOWED_OPERATORS: &[&str] = &["&&", "||", ";", "|", "\n"];

// Characters that make an unquoted word dynamic or structural and therefore
// unresolvable statically: globs, brace expansion, parameter/arithmetic/
// command expansion, tilde expansion, escapes, and shell operators.
const DYNAMIC_WORD_CHARS: &[char] = &[
    '$', '`', '\\', '*', '?', '[', ']', '{', '}', '~', '<', '>', '|', '&', ';', '(', ')', '\'', '"',
];

/// Parse `source` with the bash grammar. Returns `None` when the tree contains
/// any syntax error (the fail-closed parse gate).
pub(super) fn parse_bash(source: &str) -> Option<tree_sitter::Tree> {
    parse_with_language(source, &tree_sitter_bash::LANGUAGE.into())
}

/// Parse `source` with the PowerShell grammar, behind the same fail-closed
/// gate as [`parse_bash`]: a tree with any syntax error returns `None`, so
/// callers fall back to the text verdict instead of approving a partial tree.
pub(super) fn parse_powershell(source: &str) -> Option<tree_sitter::Tree> {
    parse_with_language(source, &tree_sitter_powershell::LANGUAGE.into())
}

fn parse_with_language(
    source: &str,
    language: &tree_sitter::Language,
) -> Option<tree_sitter::Tree> {
    let mut parser = Parser::new();
    parser.set_language(language).ok()?;
    let tree = parser.parse(source, None)?;
    if tree.root_node().has_error() {
        return None;
    }
    Some(tree)
}

/// Extract pipeline groups for commands joined only by `&&`, `||`, `;`, and
/// `|`. Each group is the ordered argv vectors of commands joined by `|`.
/// Returns `None` if any named node or word is not statically resolvable.
pub(super) fn word_only_pipelines(source: &str) -> Option<Vec<Vec<Vec<String>>>> {
    let tree = parse_bash(source)?;
    let root = tree.root_node();
    if !validate_named_nodes(root) {
        return None;
    }
    let mut groups = Vec::new();
    collect_groups(root, source, &mut groups)?;
    Some(groups)
}

/// Check every named node in the tree against the allowlist.
fn validate_named_nodes(node: Node<'_>) -> bool {
    if !node.is_named() {
        return true;
    }
    if !ALLOWED_NAMED_KINDS.contains(&node.kind()) {
        return false;
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if !validate_named_nodes(child) {
            return false;
        }
    }
    true
}

fn collect_groups(node: Node<'_>, source: &str, out: &mut Vec<Vec<Vec<String>>>) -> Option<()> {
    match node.kind() {
        "program" | "list" => {
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if child.is_named() {
                    collect_groups(child, source, out)?;
                } else if !ALLOWED_OPERATORS.contains(&child.kind()) {
                    return None;
                }
            }
            Some(())
        }
        "pipeline" => {
            let mut commands = Vec::new();
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if child.is_named() {
                    if child.kind() != "command" {
                        return None;
                    }
                    commands.push(extract_argv(child, source)?);
                } else if !ALLOWED_OPERATORS.contains(&child.kind()) {
                    return None;
                }
            }
            if commands.is_empty() {
                return None;
            }
            out.push(commands);
            Some(())
        }
        "command" => {
            out.push(vec![extract_argv(node, source)?]);
            Some(())
        }
        _ => None,
    }
}

/// Collect the argv of one `command` node: its `command_name` plus each
/// argument word.
fn extract_argv(command: Node<'_>, source: &str) -> Option<Vec<String>> {
    let mut argv = Vec::new();
    let mut have_name = false;
    let mut cursor = command.walk();
    for child in command.named_children(&mut cursor) {
        let text = word_text(child, source)?;
        if child.kind() == "command_name" {
            if have_name {
                return None;
            }
            have_name = true;
        }
        argv.push(text);
    }
    if !have_name || argv.is_empty() {
        return None;
    }
    Some(argv)
}

/// Render one literal word node to its shell argument text, or `None` if it
/// carries an unresolved dynamic construct.
fn word_text(node: Node<'_>, source: &str) -> Option<String> {
    match node.kind() {
        "word" | "number" => {
            let text = node.utf8_text(source.as_bytes()).ok()?;
            if text.chars().any(|c| DYNAMIC_WORD_CHARS.contains(&c)) {
                return None;
            }
            Some(text.to_string())
        }
        "raw_string" => {
            let text = node.utf8_text(source.as_bytes()).ok()?;
            let inner = text.strip_prefix('\'')?.strip_suffix('\'')?;
            if inner.chars().any(|c| matches!(c, '\\' | '$' | '`')) {
                return None;
            }
            Some(inner.to_string())
        }
        "string_content" => {
            let text = node.utf8_text(source.as_bytes()).ok()?;
            if text.chars().any(|c| matches!(c, '\\' | '$' | '`')) {
                return None;
            }
            Some(text.to_string())
        }
        "string" | "concatenation" | "command_name" => {
            let mut out = String::new();
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                out.push_str(&word_text(child, source)?);
            }
            Some(out)
        }
        _ => None,
    }
}
