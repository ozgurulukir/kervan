//! Daemon startup phases.
//!
//! Each free function here is the verbatim body of one coherent startup phase
//! formerly inlined in [`main`], in original order: CLI parsing, socket setup,
//! config/API-client construction, engine tool building, prompt/memory loading,
//! session-id resolution, shared-state assembly, background schedulers, and
//! the accept loop.

#![allow(clippy::too_many_arguments)]

pub(crate) use shared::*;

/// How often the accept loop re-checks the shutdown flag while no client is
/// connecting.
pub(crate) const SHUTDOWN_CHECK_INTERVAL_MS: u64 = 500;

/// Ceiling on simultaneous IPC clients. Each client owns a QueryEngine plus
/// broadcast, cron and wake subscribers, so this is a resource bound, not a
/// style preference (#457 finding 4b).
pub(crate) const MAX_CONCURRENT_CLIENTS: usize = 64;

/// Max time graceful shutdown waits for in-flight client tasks before exiting.
pub(crate) const CLIENT_DRAIN_TIMEOUT_SECS: u64 = 10;

/// Accept-error backoff bounds (#573 finding 1): a persistent accept failure
/// must degrade to a slow retry, then terminate, never spin at 100% CPU.
pub(crate) const ACCEPT_INITIAL_BACKOFF_MS: u64 = 10;
pub(crate) const ACCEPT_MAX_BACKOFF_MS: u64 = 5_000;
pub(crate) const ACCEPT_MAX_CONSECUTIVE_ERRORS: u32 = 100;

/// The daemon's state-root singleton, held from the first daemon entry point
/// (`bind_and_announce`) until graceful shutdown (#812). `Mutex<Option<_>>`
/// lets shutdown take and drop the guard explicitly — statics are not dropped
/// at process exit, and `process::exit` paths skip destructors.
pub(crate) static DAEMON_SINGLETON: Mutex<Option<engine::session_dirs::SingletonGuard>> =
    Mutex::new(None);

/// Acquire `<state root>/daemon.lock` for this process. Thin bin-side wrapper
/// over the library implementation so startup and the retention pass share one
/// lock format and liveness rule.
pub fn acquire_daemon_singleton(root: &Path) -> io::Result<engine::session_dirs::SingletonGuard> {
    engine::session_dirs::acquire_daemon_singleton(root)
}

pub(crate) fn acquire_singleton_for_state_root() -> io::Result<()> {
    let mut held = DAEMON_SINGLETON
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if held.is_some() {
        return Ok(());
    }
    let root = crate::brand::home_opt().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "no state root (KERVAN_HOME / HOME): daemon singleton cannot be acquired",
        )
    })?;
    *held = Some(acquire_daemon_singleton(&root)?);
    Ok(())
}

/// Explicitly release the lock on a clean shutdown. A crash leaves the file
/// behind; the next start reclaims it only after its pid is confirmed dead.
pub(crate) fn release_daemon_singleton() {
    let guard = DAEMON_SINGLETON
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .take();
    drop(guard);
}

use api::{protocol::ApiClientConfig, unified::UnifiedClient};
use config::KervanConfig;
use engine::query_engine::{
    EngineEvent, EngineServices, QueryEngine, QueryEngineConfig, QueryStatus, ThinkingConfig,
    EMPTY_USAGE,
};
use engine::task_manager::TaskManager;
use ipc::server::IpcServer;
use kervan_core::ipc::protocol::JSONRPC_APP_ERROR;
use kervan_core::{api, config, engine, ipc, permissions, state, tools};
use permissions::gate::PermissionGate;
use state::manager::{CoreState, StateManager};
use tools::builtins::{
    BashTool, CronTool, FileEditTool, FileReadTool, FileWriteTool, ImageEditTool, ImageGenTool,
    MemorySearchTool, MemoryTool, NotebookEditTool, ProjectTool, TaskTool, TeamTool, TodoWriteTool,
    ToolSearchTool, WakeTool, WebFetchTool, WebSearchTool,
};

use crate::{resolve_daemon_socket, SharedState};

/// Give the sandbox only the state subpath it needs, read-only (#1181):
/// the resolved state root (`$KERVAN_HOME`, else `<user home>/.kervan`,
/// never a hardcoded or temp seed, #669) contributes its `skills` dir RO;
/// cwd RW is pushed by the caller and each backend provides its own tmp.
pub(crate) fn mount_state_root(cfg: &mut engine::sandbox::SandboxConfig, cwd: &str) {
    let root = crate::brand::home_opt();
    kervan_core::infra::sandbox_config::mount_minimal_state(cfg, root.as_deref(), cwd);
}

mod accept;
mod append_prompt;
mod background;
mod bootstrap;
mod cli;
mod cli_types;
mod config_build;
mod cron;
mod fixture;
mod headless;
mod memory;
mod perm_build;
mod persona;
mod prompts;
mod registry;
mod session_id;
mod shared;
mod shared_state;
mod shutdown;
mod skills;
mod socket;
mod wake;

pub(crate) use accept::*;
pub(crate) use append_prompt::*;
pub(crate) use background::*;
pub(crate) use bootstrap::*;
pub(crate) use cli::*;
pub(crate) use cli_types::*;
pub(crate) use config_build::*;
pub(crate) use cron::*;
pub(crate) use fixture::*;
pub(crate) use headless::*;
pub(crate) use memory::*;
pub(crate) use perm_build::*;
pub(crate) use persona::*;
pub(crate) use prompts::*;
pub(crate) use registry::*;
pub(crate) use session_id::*;
pub(crate) use shared_state::*;
pub(crate) use shutdown::*;
pub(crate) use skills::*;
pub(crate) use socket::*;
pub(crate) use wake::*;

#[cfg(test)]
mod shared_state_fixture;
#[cfg(test)]
pub(crate) use shared_state_fixture::*;
#[cfg(test)]
mod daemon_lifecycle_tests;
#[cfg(test)]
mod resolve_session_tests;
#[cfg(test)]
mod skill_catalog_reseed_tests;
#[cfg(test)]
mod skill_tool_registration_tests;
#[cfg(test)]
mod startup_warning_tests;
#[cfg(test)]
mod team_guidance_prompt_tests;
#[cfg(test)]
mod team_permission_tests;

#[cfg(test)]
#[path = "startup_seed_admission_tests.rs"]
mod seed_admission_tests;
