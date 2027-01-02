//! Shared-mode client RPC handling and request loop.
#![allow(clippy::too_many_arguments, clippy::ptr_arg)]
// Wire-contract application error codes (ipc/protocol.rs); children import
// these via `use super::{...}` so no send site hardcodes a raw number.
pub(crate) use crate::ipc::protocol::{
    JSONRPC_APP_ERROR, JSONRPC_PROJECT_ERROR, JSONRPC_SESSION_BUSY, JSONRPC_SESSION_MUTATION_BUSY,
};
pub(crate) mod broadcast;
pub(crate) use broadcast::spawn_shared_broadcast;
pub(crate) mod catalog;
pub(crate) mod cron;
pub(crate) mod dispatch;
pub(crate) mod dispatch_admin;
pub(crate) mod dispatch_catalog;
pub(crate) mod dispatch_core;
pub(crate) mod dispatch_integrations;
pub(crate) mod dispatch_mesh;
pub(crate) mod dispatch_projects;
pub(crate) mod dispatch_read;
pub(crate) mod dispatch_setup;
pub(crate) mod dispatch_spec;
pub(crate) mod dispatch_team;
pub(crate) mod dispatch_work;
pub(crate) mod evolution;
pub(crate) mod export_path;
pub(crate) mod git;
pub(crate) mod history;
pub(crate) mod mcp;
pub(crate) mod memory;
pub(crate) mod memory_proposals;
pub(crate) mod memory_reload;
pub(crate) mod mesh;
pub(crate) mod mesh_scoping;
pub(crate) mod permissions;
pub(crate) mod permissions_mode;
pub(crate) mod projects;
pub(crate) mod rpc_errors;
pub(crate) mod search_history;
pub(crate) mod session;
pub(crate) mod session_info;
pub(crate) mod sessions;
pub(crate) mod spec;
pub(crate) mod system;
pub(crate) mod tasks;
pub(crate) mod team;
pub(crate) mod telemetry;
pub(crate) mod telemetry_reply;
pub(crate) mod template;
pub(crate) mod tools;
pub(crate) mod trust;
pub(crate) mod wake;
pub(crate) mod web_roots;

use kervan_core::engine::query_engine::EngineEvent;
use kervan_core::engine::shared_session::{ClientId, SharedSession};
use kervan_core::ipc::protocol::RequestId;
use kervan_core::ipc::router::{parse_client_method, ClientMethod};
use kervan_core::ipc::server::{IpcConnection, IpcWriter};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::sync::Mutex as TokioMutex;

// Children import the handler families and shared helpers through `use super::*`.
use self::catalog::*;
use self::cron::*;
use self::evolution::*;
use self::git::*;
use self::history::*;
use self::mcp::*;
use self::memory::*;
use self::memory_reload::*;
use self::permissions::*;
use self::permissions_mode::scm_permissions_set_mode;
use self::projects::*;
use self::rpc_errors::*;
use self::session::*;
use self::spec::*;
use self::system::*;
use self::tasks::*;
use self::team::*;
use self::telemetry::*;
use self::template::*;
use self::tools::*;
use self::trust::*;
use self::wake::*;

use crate::SharedState;

/// Loop control returned by `scm_*` handlers that contain early exits.
pub(super) enum ScmFlow {
    Continue,
    Break,
}

pub(super) type WriterRef<'a> = &'a Arc<TokioMutex<IpcWriter>>;

pub(crate) use dispatch::handle_shared_client;
pub(super) use dispatch_admin::dispatch_admin;
pub(super) use dispatch_catalog::dispatch_catalog;
pub(super) use dispatch_core::dispatch_core;
pub(super) use dispatch_integrations::dispatch_integrations;
pub(super) use dispatch_mesh::dispatch_mesh;
pub(super) use dispatch_projects::dispatch_projects;
pub(super) use dispatch_read::{read_request, ReadOutcome};
pub(super) use dispatch_setup::spawn_result_broadcasters;
pub(super) use dispatch_spec::dispatch_spec;
pub(super) use dispatch_team::dispatch_team;
pub(super) use dispatch_work::dispatch_work;

#[cfg(test)]
mod config_path_wiring_tests {
    /// Compile-time guard: every config-mutating shared-client handler must
    /// derive its path from the daemon's `SharedState`, never from a fresh
    /// env/default lookup that would ignore `--config` (#942 follow-up).
    #[test]
    fn mutation_handlers_use_shared_config_path() {
        for (name, full_src) in [
            ("system.rs", include_str!("system.rs")),
            ("trust.rs", include_str!("trust.rs")),
            ("telemetry.rs", include_str!("telemetry.rs")),
        ] {
            // Tests may deliberately exercise config_path(); only production
            // code must never re-resolve it at mutation time.
            let src = full_src.split("#[cfg(test)]").next().unwrap_or(full_src);
            assert!(
                !src.contains("config::config_path()"),
                "{name} must not re-resolve the env/default config path at mutation time"
            );
            assert!(
                src.contains("shared.config_path"),
                "{name} must take the mutation path from SharedState"
            );
        }
    }
}

#[cfg(test)]
mod export_path_tests;
