//! `kervan-web`: the Rust web gateway. The binary and its integration tests
//! share these modules; each stays inside the repository length budget.

pub mod banner;
pub mod cli;
mod control_channel;
pub mod discovery;
pub mod identity;
pub mod ipc_client;
mod ipc_tasks;
pub mod permission_gate;
pub mod server;
pub mod shutdown;
pub mod trust_card;
pub mod trust_grant;
pub mod workspace_roots;
