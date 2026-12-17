// Tool system - trait definition and built-in tools

pub mod allow_always;
pub mod builtins;
pub mod execution_result;
pub mod executor;
pub mod executor_channels;
pub mod executor_telemetry;
pub mod registry;
pub mod skill_script_policy;
pub mod trait_def;

pub use trait_def::{
    ExecutionLocality, JsonSchema, ProgressSender, Tool, ToolContext, ToolError, ToolResult,
};

#[cfg(test)]
mod executor_alias_collision_tests;
