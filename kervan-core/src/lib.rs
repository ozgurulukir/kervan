// Library entry point for integration tests and external consumers

pub mod api;
pub mod brand;
pub mod brand_home;
pub mod config;
pub mod config_keys;
pub mod discovery;
pub mod doc_upload;
mod docx_extract;
pub mod engine;
pub mod fs_atomic;
pub mod infra;
pub mod ipc;
pub mod logging;
pub mod mcp;
pub mod mesh;
pub mod models;
pub mod net_guard;
pub mod permissions;
pub mod platform;
pub mod skills_install;
pub mod state;
pub mod team_cli;
#[cfg(test)]
pub(crate) mod test_support;
pub mod text_util;
pub mod tools;
pub mod utils;
pub mod web_roots;
