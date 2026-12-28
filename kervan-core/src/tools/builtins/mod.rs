// Built-in tool implementations

pub mod backup;
pub mod bash_env;
pub mod bash_tool;
pub mod catalog_tool;
pub mod file_edit_tool;
pub mod file_edit_tool_tests;
pub mod file_read_tool;
pub mod file_write_tool;
pub mod file_write_tool_tests;
pub mod glob_tool;
pub mod grep_tool;
pub mod mailbox_tool;
pub mod memory_search_tool;
pub mod memory_tool;
pub mod notebook_edit_tool;
pub mod path_symlink;
pub mod path_utils;
pub mod skill_tool;
pub mod team_tool;
pub mod todo_write_tool;
pub mod tool_search_tool;
pub mod web_fetch_tool;
pub mod web_search_tool;

pub use bash_tool::BashTool;
pub use catalog_tool::CatalogTool;
pub use file_edit_tool::FileEditTool;
pub use file_read_tool::FileReadTool;
pub use file_write_tool::FileWriteTool;
pub use glob_tool::GlobTool;
pub use grep_tool::GrepTool;
pub use mailbox_tool::MailboxTool;
pub use memory_search_tool::MemorySearchTool;
pub use memory_tool::MemoryTool;
pub use notebook_edit_tool::NotebookEditTool;
pub use skill_tool::SkillTool;
// #329: the daemon owns one shared, swappable trust-gate snapshot cell and
// re-seeds it on `config reload` / `trust add` / `trust revoke`.
pub use skill_tool::{script_dirs_cell, trust_cell, SkillScriptDirs, SkillTrustCell};
pub use team_tool::TeamTool;
pub use todo_write_tool::TodoWriteTool;
pub use tool_search_tool::ToolSearchTool;
pub use web_fetch_tool::WebFetchTool;
pub use web_search_tool::WebSearchTool;
pub mod image_gen_tool;
pub mod image_support;
pub use image_gen_tool::ImageGenTool;
pub mod evolve_skill_io;
pub mod evolve_tool;
pub use evolve_tool::EvolveTool;
pub mod image_edit_tool;
pub use image_edit_tool::ImageEditTool;
pub mod project_tool;
pub mod project_tool_path;
pub use project_tool::ProjectTool;
pub mod cron_tool;
pub use cron_tool::CronTool;
pub mod task_tool;
pub mod task_tool_path;
pub mod task_tool_resolve;
pub use task_tool::TaskTool;
pub mod wake_tool;
pub use wake_tool::WakeTool;
pub mod unified_search_tool;
pub mod unified_search_types;
pub use unified_search_tool::UnifiedSearchTool;
pub mod subagent_task;
pub use subagent_task::SubagentTaskTool;
pub mod cron_tool_tests;
pub mod evolve_tool_tests;
pub mod image_gen_tool_tests;
pub mod memory_tool_tests;
#[cfg(test)]
pub mod project_tool_path_tests;
pub mod project_tool_remove_tests;
pub mod project_tool_tests;
#[cfg(test)]
pub mod prompt_teaching_tests;
// task_tool_tests has top-level imports, so it must stay cfg(test)-gated.
#[cfg(test)]
pub mod task_tool_tests;
pub mod wake_tool_tests;

pub mod remote_proxy;
pub use remote_proxy::{
    MetaToolRpcRequest, MetaToolRpcResponse, RemoteToolDispatcher, RemoteToolProxy,
};
