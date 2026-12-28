//! Word-only command extraction on a `tree-sitter-powershell` tree.
//!
//! The PowerShell analogue of `parse::word_only_pipelines`: only a
//! command-sequence spine (`program`/`statement_list`/`pipeline`/
//! `pipeline_chain`/`command`) whose arguments resolve to literal text
//! yields argv vectors. Anything else — assignments, subexpressions,
//! member access, invocation operators — returns `None`, and the caller
//! falls back to the text checker, so this layer never approves a command
//! on its own.
//!
//! Here-strings are data: `@'…'@` / `@"…"@` parse as a single
//! `string_literal` leaf, never as `command` nodes, so a body containing
//! `Remove-Item -Recurse -Force C:\` surfaces as one opaque argument of
//! the enclosing command (or as no command at all), not as a deletion.

use tree_sitter::Node;

use super::super::parse::parse_powershell;

// Anonymous operators permitted between commands in a word-only sequence.
const ALLOWED_OPERATORS: &[&str] = &["|", ";", "&&", "||", "\n"];

/// Extract the argv of every command in a word-only PowerShell command
/// sequence, in source order. Returns `None` if the source does not parse
/// cleanly or any node is not statically resolvable.
pub(crate) fn commands(source: &str) -> Option<Vec<Vec<String>>> {
    let tree = parse_powershell(source)?;
    let mut out = Vec::new();
    collect(tree.root_node(), source, &mut out)?;
    Some(out)
}

fn collect(node: Node<'_>, source: &str, out: &mut Vec<Vec<String>>) -> Option<()> {
    match node.kind() {
        "program" | "statement_list" | "pipeline" | "pipeline_chain" => {
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if child.is_named() {
                    collect(child, source, out)?;
                } else if !ALLOWED_OPERATORS.contains(&child.kind()) {
                    return None;
                }
            }
            Some(())
        }
        // `;` between statements surfaces as an empty statement node.
        "empty_statement" => Some(()),
        "command" => {
            out.push(extract_argv(node, source)?);
            Some(())
        }
        _ => None,
    }
}

/// Collect one `command` node's argv: `command_name` followed by each
/// parameter/argument element as literal text.
fn extract_argv(command: Node<'_>, source: &str) -> Option<Vec<String>> {
    let mut argv = Vec::new();
    let mut have_name = false;
    let mut cursor = command.walk();
    for child in command.named_children(&mut cursor) {
        match child.kind() {
            "command_name" => {
                if have_name {
                    return None;
                }
                have_name = true;
                argv.push(command_name_text(child, source)?);
            }
            "command_elements" => {
                let mut inner = child.walk();
                for element in child.named_children(&mut inner) {
                    if element.kind() == "command_argument_sep" {
                        continue;
                    }
                    argv.push(element_text(element, source)?);
                }
            }
            _ => return None,
        }
    }
    if argv.is_empty() {
        return None;
    }
    Some(argv)
}

fn command_name_text(node: Node<'_>, source: &str) -> Option<String> {
    let text = node.utf8_text(source.as_bytes()).ok()?;
    let text = strip_surrounding_quotes(text);
    if text.is_empty() {
        return None;
    }
    Some(text.to_string())
}

fn element_text(node: Node<'_>, source: &str) -> Option<String> {
    match node.kind() {
        "command_parameter" | "generic_token" => {
            Some(node.utf8_text(source.as_bytes()).ok()?.to_string())
        }
        "array_literal_expression" => argument_text(node, source),
        _ => None,
    }
}

/// Render one argument expression to literal text. Script blocks are kept
/// as one opaque argument (their contents are not commands of this
/// sequence); anything dynamic — subexpressions, member access, nested
/// arrays — makes the whole extraction fall back to the text checker.
fn argument_text(node: Node<'_>, source: &str) -> Option<String> {
    let operand = single_named_child(node)?;
    if operand.kind() != "unary_expression" {
        return None;
    }
    let operand = single_named_child(operand)?;
    match operand.kind() {
        "string_literal" => string_text(operand, source),
        "variable" | "integer_literal" => {
            Some(operand.utf8_text(source.as_bytes()).ok()?.to_string())
        }
        "script_block_expression" => Some(operand.utf8_text(source.as_bytes()).ok()?.to_string()),
        _ => None,
    }
}

fn string_text(node: Node<'_>, source: &str) -> Option<String> {
    let child = single_named_child(node)?;
    let raw = child.utf8_text(source.as_bytes()).ok()?;
    match child.kind() {
        "verbatim_string_characters" => {
            let inner = raw.strip_prefix('\'')?.strip_suffix('\'')?;
            Some(inner.replace("''", "'"))
        }
        "expandable_string_literal" => {
            let inner = raw.strip_prefix('"')?.strip_suffix('"')?;
            if inner.contains("$(") || inner.contains('`') {
                return None;
            }
            Some(inner.to_string())
        }
        // Here-strings stay opaque: delimiters included, so the body can
        // never be mistaken for a target path or a command by the rules.
        "verbatim_here_string_characters" => Some(raw.to_string()),
        "expandable_here_string_literal" => {
            if raw.contains("$(") {
                return None;
            }
            Some(raw.to_string())
        }
        _ => None,
    }
}

fn strip_surrounding_quotes(text: &str) -> &str {
    let bytes = text.as_bytes();
    if bytes.len() >= 2
        && (bytes[0] == b'\'' || bytes[0] == b'"')
        && bytes[bytes.len() - 1] == bytes[0]
    {
        &text[1..text.len() - 1]
    } else {
        text
    }
}

fn single_named_child(node: Node<'_>) -> Option<Node<'_>> {
    let mut cursor = node.walk();
    let mut children = node.named_children(&mut cursor);
    let first = children.next()?;
    if children.next().is_some() {
        return None;
    }
    Some(first)
}
