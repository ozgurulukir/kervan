// Mesh IPC request handlers (Plan 23A).
//
// Split into per-family sibling modules along the existing handler families;
// this module keeps the shared imports and re-exports so the existing
// `mesh::scm_*` call paths are unchanged.

use super::JSONRPC_APP_ERROR;
use kervan_core::ipc::protocol::RequestId;
use kervan_core::mesh::{
    refresh_registry, HandshakeOutcome, MeshClient, MeshPeer, MeshStatus, NodeIdentity,
    PeerRegistry, TrustTier,
};
use serde_json::json;
use std::sync::Arc;

use super::WriterRef;
use crate::SharedState;

// Children call `super::log_send` as they did before the split.
pub(super) use super::log_send;

pub(super) mod mailbox_format;
pub(super) mod mailbox_health;
pub(super) mod mailbox_read;
pub(super) mod mesh_block;
pub(super) mod mesh_pair;
pub(super) mod mesh_remove;
pub(super) mod mesh_state;
pub(super) mod mesh_status;

pub(super) use mailbox_format::{
    scm_mailbox_message_json, scm_mailbox_now_secs, scm_mailbox_peers, scm_mailbox_resolve,
};
pub(super) use mailbox_health::scm_mailbox_health;
pub(super) use mailbox_read::{scm_mailbox_detail, scm_mailbox_list, scm_mailbox_thread};
pub(super) use mesh_block::{scm_mesh_block, scm_mesh_unblock};
pub(super) use mesh_pair::{scm_mesh_pair, scm_mesh_reject_consent};
pub(super) use mesh_remove::{scm_mesh_remove_peer, scm_mesh_set_tier};
pub(super) use mesh_state::get_state_paths;
pub(super) use mesh_status::{scm_mesh_peers, scm_mesh_pending, scm_mesh_scan, scm_mesh_status};

#[cfg(test)]
mod mailbox_message_json_tests;
#[cfg(test)]
mod mesh_handler_tests;
#[cfg(test)]
mod mesh_loopback_tests;
#[cfg(test)]
mod mesh_status_tests;
