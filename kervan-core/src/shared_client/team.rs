// Team management RPC handlers.
//
// Split into per-family sibling modules; this module keeps the shared imports
// and re-exports so `use self::team::*` in the parent dispatcher is unchanged.

use super::JSONRPC_APP_ERROR;
use kervan_core::ipc::protocol::JSONRPC_INVALID_PARAMS;
use std::path::PathBuf;
use std::sync::Arc;

use kervan_core::engine;
use kervan_core::ipc::protocol::RequestId;

use super::{ScmFlow, WriterRef};
use crate::SharedState;

// Children call `super::log_send` as they did before the split.
pub(super) use super::log_send;

pub(super) mod team_control;
pub(super) mod team_gate;
pub(super) mod team_lifecycle;
pub(super) mod team_list;
pub(super) mod team_spawn;
pub(super) mod team_spawn_and_run;
pub(super) mod team_spawn_resolve;

pub(super) use team_control::{scm_team_abort, scm_team_execute};
pub(super) use team_gate::gate_team_spawn_workspace;
#[cfg(test)]
pub(super) use team_gate::gate_team_target;
pub(super) use team_lifecycle::{
    scm_team_inject_state, scm_team_pause, scm_team_resume, scm_team_subscribe,
};
pub(super) use team_list::{scm_team_list, scm_team_results, scm_team_status};
pub(super) use team_spawn::scm_team_spawn;
pub(super) use team_spawn_and_run::scm_team_spawn_and_run;
pub(super) use team_spawn_resolve::{resolve_spawn_project, resolve_team_for_run};

#[cfg(test)]
mod team_spawn_resolver_tests;
#[cfg(test)]
mod team_trust_gate_tests;
