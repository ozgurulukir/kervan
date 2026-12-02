// IPC transport layer - JSON-RPC 2.0 over Unix Domain Socket

pub mod events;
pub mod frame;
pub mod handlers;
pub mod lifecycle;
pub mod lifecycle_close;
pub mod lifecycle_resume;
pub mod message_format;
pub mod protocol;
pub mod router;
pub mod server;
pub mod telemetry_params;
