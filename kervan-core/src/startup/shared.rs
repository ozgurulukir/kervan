// Shared imports for startup phase modules (split from startup.rs).
// This barrel is consumed via `use super::*` from the phase modules.
#![allow(unused_imports)]
pub(crate) use api::{protocol::ApiClientConfig, unified::UnifiedClient};
pub(crate) use config::KervanConfig;
pub(crate) use engine::query_engine::{
    EngineEvent, EngineServices, QueryEngine, QueryEngineConfig, QueryStatus, ThinkingConfig,
    EMPTY_USAGE,
};
pub(crate) use engine::task_manager::TaskManager;
pub(crate) use ipc::server::IpcServer;
pub(crate) use kervan_core::ipc::protocol::JSONRPC_APP_ERROR;
pub(crate) use kervan_core::{api, config, engine, ipc, permissions, state, tools};
pub(crate) use permissions::gate::PermissionGate;
pub(crate) use state::manager::{CoreState, StateManager};
pub(crate) use std::io;
pub(crate) use std::path::{Path, PathBuf};
pub(crate) use std::sync::atomic::{AtomicBool, Ordering};
pub(crate) use std::sync::{Arc, Mutex};
pub(crate) use tools::builtins::{
    BashTool, CronTool, FileEditTool, FileReadTool, FileWriteTool, ImageEditTool, ImageGenTool,
    MemorySearchTool, MemoryTool, NotebookEditTool, ProjectTool, TaskTool, TeamTool, TodoWriteTool,
    ToolSearchTool, WakeTool, WebFetchTool, WebSearchTool,
};

pub(crate) use crate::{resolve_daemon_socket, SharedState};
