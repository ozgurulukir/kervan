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

/// Split a trimmed message into command and arguments, or `None` when the text
/// is not a slash command. Mirrors the SDK's `parseCommand`.
pub fn parse_command(text: &str) -> Option<ParsedCommand> {
    if !text.starts_with('/') {
        return None;
    }
    let command = text.trim().strip_prefix('/')?;
    match command.find(char::is_whitespace) {
        None => Some(ParsedCommand {
            command: format!("/{}", command.to_lowercase()),
            args: String::new(),
        }),
        Some(index) => Some(ParsedCommand {
            command: format!("/{}", command[..index].to_lowercase()),
            args: command[index..].trim().to_owned(),
        }),
    }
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
