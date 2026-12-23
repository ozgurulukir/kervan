//! Web gateway slash-command interception (`gateways/web/src/commands.ts` port).
//!
//! `dispatch` holds the pre-LLM interceptor and its injected seams, `registry`
//! is the Rust mirror of `CANONICAL_COMMAND_REGISTRY`, and `session` keeps the
//! per-connection `/projects`, `/home`, `/back` navigation state alive across
//! the fresh bridge instances built for each dispatch.

pub mod dispatch;
pub mod registry;
pub mod session;

pub use dispatch::{
    handle_slash_command, is_slash_command, DispatchInput, DispatchOutcome, SlashContext,
};
pub use registry::{
    extract_bot_mention, is_registered_command, parse_command, ParsedCommand, CANONICAL_COMMANDS,
};
pub use session::{GatewaySessionState, SessionView, StateUpdate};
