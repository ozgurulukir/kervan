//! `kervan-web`: the Rust web gateway. The binary and its integration tests
//! share these modules; each stays inside the repository length budget.

pub mod asset_cache;
pub mod asset_response;
pub mod auth_session;
pub mod auth_throttle;
pub mod banner;
pub mod cli;
pub mod data_channel;
pub mod data_path;
pub mod data_watch;
pub mod discovery;
pub mod form_channel;
pub mod http_handlers;
pub mod http_rejection;
pub mod identity;
pub mod ipc;
pub mod origin;
pub mod permission_gate;
pub mod rejection_log;
pub mod security_headers;
pub mod server;
pub mod session_cookie;
pub mod shutdown;
pub mod sink;
pub mod static_assets;
pub mod static_serve;
pub mod trust_card;
pub mod trust_grant;
pub mod workspace_roots;

#[cfg(test)]
pub(crate) mod test_support;
