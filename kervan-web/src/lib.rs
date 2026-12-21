//! `kervan-web`: the Rust web gateway. The binary and its integration tests
//! share these modules; each stays inside the repository length budget.

pub mod banner;
pub mod cli;
pub mod data_channel;
pub mod data_path;
pub mod data_watch;
pub mod form_channel;
pub mod identity;
pub mod server;
pub mod shutdown;
pub mod sink;

#[cfg(test)]
pub(crate) mod test_support;
