//! Dedicated control connection (`ts-ipc/controlChannel.ts` port).
//!
//! The daemon serves each IPC connection with a serial loop: while a turn is
//! in flight, that connection cannot answer more requests. Abort and
//! permissionResponse are valid from any client of the same shared session, so
//! a second connection delivers them mid-turn. Setup failure degrades to the
//! main client with timeouts disabled.

use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use super::ipc_client::{InitParams, IpcClient, IpcClientError};

pub struct ControlChannel {
    inner: Option<IpcClient>,
}

impl ControlChannel {
    pub async fn attach(socket: &Path, init: &InitParams, timeout: Duration) -> Self {
        let inner = match IpcClient::connect(socket).await {
            Ok(client) => match client.initialize(init, timeout).await {
                Ok(_) => Some(client),
                Err(_) => None,
            },
            Err(_) => None,
        };
        Self { inner }
    }

    pub async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
        fallback: &IpcClient,
    ) -> Result<Value, IpcClientError> {
        match &self.inner {
            Some(client) => client.request(method, params, timeout).await,
            None => fallback.request(method, params, Duration::ZERO).await,
        }
    }
}
