//! `kervan-web`: the Rust web gateway. The binary and its integration tests
//! share these modules; each stays inside the repository length budget.

pub mod asset_cache;
pub mod asset_response;
pub mod attachments;
pub mod auth_session;
pub mod auth_throttle;
pub mod banner;
pub mod cli;
pub mod commands;
pub mod data_channel;
pub mod data_path;
pub mod data_watch;
pub mod detached_observer;
pub mod discovery;
pub mod form_channel;
pub mod http_handlers;
pub mod http_rejection;
pub mod identity;
pub mod ipc;
pub mod mailbox_api;
pub mod mailbox_response;
pub mod mailbox_results;
pub mod mailbox_types;
pub mod origin;
pub mod orphan_turn;
pub mod permission_gate;
pub mod rejection_log;
pub mod rpc_allowlist;
pub mod rpc_params;
pub mod security_headers;
pub mod server;
pub mod session_cookie;
pub mod session_turns;
pub mod shutdown;
pub mod sink;
pub mod static_assets;
pub mod static_serve;
pub mod stream_ownership;
pub mod trust_card;
pub mod trust_grant;
pub mod turn_init;
pub mod workspace_roots;
pub mod ws_dispatch;
pub mod ws_frames;
pub mod ws_gateway;
pub mod ws_reject;
pub mod ws_transport;
pub mod ws_upgrade;

#[cfg(test)]
pub(crate) mod test_support;
