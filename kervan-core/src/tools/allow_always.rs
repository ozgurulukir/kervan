//! What an interactive "Always allow" decision is allowed to grant.
//!
//! Three surfaces ask the operator the same question - the CLI (`[a] Always`),
//! the TUI and the gateways ("always allow this tool") - and all three answer
//! it by echoing the tool name from the prompt back over the wire. The daemon
//! treats that echo as a CLAIM to verify, never as an instruction (#442): it is
//! honored only when it names the tool the prompt was actually about, so the
//! most a compromised surface can grant is the tool the operator was looking
//! at. Any other wire rule is ignored and the grant is derived from the
//! approved input instead.
//!
//! Without a verified echo the grant is scoped to the approved input's exact
//! JSON. When even that is unsafe - the input carries `*` or `?`, or is null -
//! the outcome is [`AllowAlwaysGrant::OneShot`]: nothing is persisted.
//!
//! That last case is why this enum exists instead of `Option<String>`. `None`
//! is what the rule matcher reads as "every invocation of this tool", so an
//! input the deriver could not scope - a `Bash` command containing `*`, which
//! the operator approved for one command - was recorded as a blanket grant for
//! the entire tool (#872).

use serde_json::Value;

/// What an "Always allow" decision grants.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AllowAlwaysGrant {
    /// Every future invocation of this one tool, with no prompt.
    WholeTool,
    /// Only the exact serialized input the prompt showed.
    Exact(String),
    /// Nothing: this approval covers the single call it answered.
    OneShot,
}

/// Whether `rule` is a surface echoing the tool name from the prompt.
pub fn is_tool_name_echo(rule: Option<&str>, tool_name: &str) -> bool {
    rule.map(str::trim).is_some_and(|echo| {
        !echo.is_empty() && crate::tools::trait_def::tool_names_equivalent(echo, tool_name)
    })
}

/// Derive the grant to persist for an approved request.
pub fn derive(wire_rule: Option<&str>, tool_name: &str, input: &Value) -> AllowAlwaysGrant {
    if is_tool_name_echo(wire_rule, tool_name) {
        return AllowAlwaysGrant::WholeTool;
    }
    match serde_json::to_string(input) {
        Ok(json) if is_matchable_input(&json) => AllowAlwaysGrant::Exact(json),
        _ => AllowAlwaysGrant::OneShot,
    }
}

/// A persisted exact-input rule is matched as a glob, so the input may not
/// carry wildcard metacharacters, and the null literal is not an input.
fn is_matchable_input(json: &str) -> bool {
    !json.is_empty() && json != "null" && !json.contains('*') && !json.contains('?')
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_prompt_echo_grants_the_whole_tool() {
        for echo in ["MemoryTool", "memorytool", " MemoryTool "] {
            assert_eq!(
                derive(Some(echo), "MemoryTool", &json!({"content": "a fact"})),
                AllowAlwaysGrant::WholeTool,
                "the echo {echo:?} names the prompted tool, so it must be honored"
            );
        }
    }

    #[test]
    fn a_bash_echo_is_still_the_shell_tools_echo() {
        // The surface previously answered an "always allow" with the old
        // name; that echo must keep granting the renamed tool (#870).
        assert_eq!(
            derive(Some("Bash"), "Shell", &json!({"command": "ls *"})),
            AllowAlwaysGrant::WholeTool
        );
    }

    #[test]
    fn a_rule_naming_anything_else_grants_only_the_approved_input() {
        for wire in ["*", "", "   ", "FileWrite", "MemoryTool2"] {
            assert_eq!(
                derive(Some(wire), "MemoryTool", &json!({"content": "a fact"})),
                AllowAlwaysGrant::Exact(r#"{"content":"a fact"}"#.to_string()),
                "the wire rule {wire:?} must not widen the grant"
            );
        }
    }

    #[test]
    fn an_unscopable_input_grants_nothing_instead_of_everything() {
        // `None` means whole-tool to the matcher, so these must not be None.
        for input in [json!({"cmd": "ls *"}), json!({"cmd": "ls ?"}), Value::Null] {
            assert_eq!(derive(None, "Bash", &input), AllowAlwaysGrant::OneShot);
        }
    }

    #[test]
    fn an_unscopable_input_still_honors_an_explicit_whole_tool_request() {
        assert_eq!(
            derive(Some("Bash"), "Bash", &json!({"cmd": "ls *"})),
            AllowAlwaysGrant::WholeTool
        );
    }
}
