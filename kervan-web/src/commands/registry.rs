//! Rust-side mirror of the canonical slash-command registry.
//!
//! The source of truth for *which* commands exist is
//! `ts-ipc/gateway/commands/registry.ts` (`CANONICAL_COMMAND_REGISTRY`); this
//! array is the Rust mirror consumed by the web interceptor and asserted
//! against the TypeScript object by `tests/command_parity.rs`. Keep one command
//! per line so that test can parse it without depending on a magic count.

/// Every command name registered across CLI, Telegram, WhatsApp, Feishu and
/// Web. Mirrors `CANONICAL_COMMAND_REGISTRY` exactly.
pub const CANONICAL_COMMANDS: &[&str] = &[
    "/tools",
    "/health",
    "/skills",
    "/mcp",
    "/plugins",
    "/compact",
    "/think",
    "/model",
    "/diff",
    "/commit",
    "/git",
    "/abort",
    "/help",
    "/status",
    "/start",
    "/clear",
    "/shutdown",
    "/quit",
    "/memory",
    "/cron",
    "/wake",
    "/projects",
    "/project",
    "/home",
    "/back",
    "/task",
    "/tasks",
    "/task_stop",
    "/history",
    "/export",
    "/search",
    "/find",
    "/mesh",
    "/spec",
    "/team",
    "/rate",
    "/evolution",
    "/catalog",
    "/session",
    "/sessions",
    "/config",
    "/trust",
];

/// A parsed slash command: lowercased name plus the trimmed argument string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedCommand {
    pub command: String,
    pub args: String,
}

/// Whitespace set matching the TypeScript SDK's `/\s/`: Rust's
/// `char::is_whitespace` plus U+FEFF (BOM), minus U+0085 (NEL), which
/// Rust counts as whitespace but JS `\s` does not.
fn is_command_whitespace(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{FEFF}'
}

/// Split a trailing `@[A-Za-z0-9_]+` bot suffix from a command token (#1307,
/// #1316). A bare trailing `@` (no suffix chars) is kept whole.
fn split_bot_suffix(name: &str) -> (&str, Option<&str>) {
    match name.rfind('@') {
        Some(at)
            if at > 0
                && at + 1 < name.len()
                && name[at + 1..]
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_') =>
        {
            (&name[..at], Some(&name[at + 1..]))
        }
        _ => (name, None),
    }
}

/// Extract the lowercased `@botname` mention from a slash command token, or
/// `None` if the text is not a slash command or has no valid bot suffix (#1316).
/// Mirrors the SDK's `extractBotMention`.
pub fn extract_bot_mention(text: &str) -> Option<String> {
    if !text.starts_with('/') {
        return None;
    }
    let command = text.trim_matches(is_command_whitespace).strip_prefix('/')?;
    let name = match command.find(is_command_whitespace) {
        None => command,
        Some(index) => &command[..index],
    };
    let (_, mention) = split_bot_suffix(name);
    mention.map(str::to_lowercase)
}

/// Parse a message that starts with `/` into a lowercased command and trimmed
/// arguments, or `None` when the text is not a slash command. Leading
/// whitespace disqualifies it, as does a lone `/` with no command name.
/// A trailing `@botname` suffix (Telegram group addressing,
/// `/model@kervan_bot`) is stripped. Mirrors the SDK's `parseCommand`.
pub fn parse_command(text: &str) -> Option<ParsedCommand> {
    if !text.starts_with('/') {
        return None;
    }
    let command = text.trim_matches(is_command_whitespace).strip_prefix('/')?;
    let (name, args) = match command.find(is_command_whitespace) {
        None => (command, ""),
        Some(index) => (
            &command[..index],
            command[index..].trim_matches(is_command_whitespace),
        ),
    };
    if name.is_empty() {
        return None;
    }
    // Strip a trailing `@[A-Za-z0-9_]+` bot suffix (#1307), mirroring the TS
    // lowercase-then-strip order: `name` is lowercased below, and the suffix
    // scan accepts ASCII alphanumerics/underscore either way. A bare
    // trailing `@` (no suffix chars) is kept, matching TS.
    let (stripped, _) = split_bot_suffix(name);
    if stripped.is_empty() {
        return None;
    }
    Some(ParsedCommand {
        command: format!("/{}", stripped.to_lowercase()),
        args: args.to_owned(),
    })
}

/// Whether a command name (or a whole message) names a registered command.
/// A plain set lookup — unlike the JS object it cannot be fooled by inherited
/// keys such as `toString` or `__proto__` (#752).
pub fn is_registered_command(name_or_text: &str) -> bool {
    let name = parse_command(name_or_text)
        .map_or_else(|| name_or_text.to_lowercase(), |parsed| parsed.command);
    CANONICAL_COMMANDS.contains(&name.as_str())
}

#[cfg(test)]
#[path = "registry_tests.rs"]
mod tests;
