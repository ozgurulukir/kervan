//! Shared provider error-body hygiene (#1195).
//!
//! Both provider adapters need the same two steps on a non-success HTTP
//! response: scrub the body before it becomes an `ApiError` (and reaches IPC
//! and gateway rendering), and log `Retry-After` without letting a hostile
//! endpoint inject arbitrary text into lifecycle logs. Keeping them here
//! avoids duplicating the block in each client.
//!
//! The caller passes its configured scrubber. A bare `WireScrubber::default()`
//! knows credential *shapes* but none of the operator's exact secret values,
//! so a configured non-pattern secret echoed by a provider would otherwise
//! survive into `ApiError` and reach IPC events (#1220).

use crate::mesh::wire_scrubber::WireScrubber;

/// Scrub a provider error body before it enters `ApiError`.
pub(crate) fn scrub_error_body(scrubber: &WireScrubber, raw: &str) -> String {
    let scrubbed = scrubber.scrub_text(raw);
    if scrubbed != raw {
        crate::log_lifecycle!(warn, "provider error body was scrubbed before IPC");
    }
    scrubbed
}

/// Log a provider-supplied `Retry-After` value safely: scrub it and cap the
/// length so an endpoint cannot inject a long forged log line (#1195 review).
pub(crate) fn log_retry_after(scrubber: &WireScrubber, value: Option<&str>) {
    if let Some(value) = value {
        let scrubbed = scrubber.scrub_text(value);
        let capped: String = scrubbed.chars().take(64).collect();
        crate::log_lifecycle!(info, "provider rate limit Retry-After: {}", capped);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::anthropic_client::AnthropicClient;
    use crate::api::openai_client::OpenAiClient;
    use crate::api::protocol::{ApiClientConfig, ApiError, CreateMessageRequest};
    use crate::api::unified::UnifiedClient;
    use crate::config::KervanConfig;
    use crate::mesh::wire_scrubber::REDACTION_MARKER;
    use std::ffi::OsString;
    use std::io::{Read, Write};
    use std::sync::Mutex;

    /// Matches no credential regex, so only the exact-secret pass fed by
    /// `KervanConfig::wire_secret_values()` can redact it (#1220).
    const CONFIGURED_SECRET: &str = "corp-internal-token-9f3a2b";

    /// Ephemeral local endpoint that reflects a secret in a response body.
    /// No state files and no real `~/.kervan` are touched.
    fn spawn_echo_server(status_line: &str, content_type: &str, body: String) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind test listener");
        let addr = listener.local_addr().expect("local addr");
        let status_line = status_line.to_string();
        let content_type = content_type.to_string();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 8192];
                let _ = stream.read(&mut buf);
                let resp = format!(
                    "HTTP/1.1 {status_line}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
                let _ = stream.shutdown(std::net::Shutdown::Both);
            }
        });
        format!("http://{addr}")
    }

    fn spawn_400_echo_server(body: String) -> String {
        spawn_echo_server("400 Bad Request", "text/plain", body)
    }

    /// Build the scrubber exactly as the daemon does: from the loaded config's
    /// secret-value list, never from a hand-maintained duplicate.
    fn configured_scrubber() -> WireScrubber {
        let mut config = KervanConfig::default();
        config.search.brave_api_key = Some(CONFIGURED_SECRET.to_string());
        WireScrubber::new(&config.wire_secret_values())
    }

    fn test_request() -> CreateMessageRequest {
        CreateMessageRequest {
            model: "test-model".to_string(),
            messages: vec![serde_json::json!({"role": "user", "content": "hi"})],
            system: None,
            tools: None,
            max_tokens: 64,
            stream: true,
            thinking: None,
            metadata: None,
            session_id: None,
        }
    }

    fn assert_scrubbed(err: &ApiError) {
        assert_secret_redacted(err, CONFIGURED_SECRET);
    }

    fn assert_secret_redacted(err: &ApiError, secret: &str) {
        let message = err.to_string();
        assert!(
            message.contains(REDACTION_MARKER),
            "configured secret must be redacted: {message}"
        );
        assert!(
            !message.contains(secret),
            "raw configured secret leaked into ApiError: {message}"
        );
    }

    #[tokio::test]
    async fn openai_400_body_redacts_configured_secret() {
        let base_url =
            spawn_400_echo_server(format!("bad request: value {CONFIGURED_SECRET} rejected"));
        let client = OpenAiClient::new(ApiClientConfig {
            api_key: "test-key".to_string(),
            base_url: Some(base_url),
            api_path: None,
        })
        .with_scrubber(configured_scrubber());
        let err = match client.create_message_stream(test_request()).await {
            Ok(_) => panic!("400 response must be an error"),
            Err(err) => err,
        };
        assert!(matches!(err, ApiError::BadRequest { .. }));
        assert_scrubbed(&err);
    }

    #[tokio::test]
    async fn anthropic_400_body_redacts_configured_secret() {
        let base_url =
            spawn_400_echo_server(format!("bad request: value {CONFIGURED_SECRET} rejected"));
        let client = AnthropicClient::new(ApiClientConfig {
            api_key: "test-key".to_string(),
            base_url: Some(base_url),
            api_path: None,
        })
        .with_scrubber(configured_scrubber());
        let err = match client.create_message_stream(test_request()).await {
            Ok(_) => panic!("400 response must be an error"),
            Err(err) => err,
        };
        assert!(matches!(err, ApiError::BadRequest { .. }));
        assert_scrubbed(&err);
    }

    /// #1250: a mid-stream `error` frame on an HTTP-200 SSE stream must not
    /// carry a configured exact secret into `ApiError` (and thus IPC).
    #[tokio::test]
    async fn anthropic_sse_error_frame_redacts_configured_secret() {
        use futures::StreamExt;
        let frame = format!(
            "data: {{\"error\":{{\"code\":\"bad_request\",\"message\":\"rejected {CONFIGURED_SECRET}\"}}}}\n\n"
        );
        let base_url = spawn_echo_server("200 OK", "text/event-stream", frame);
        let client = AnthropicClient::new(ApiClientConfig {
            api_key: "test-key".to_string(),
            base_url: Some(base_url),
            api_path: None,
        })
        .with_scrubber(configured_scrubber());
        let mut stream = client
            .create_message_stream(test_request())
            .await
            .expect("200 SSE stream");
        let err = stream.next().await.expect("error frame").unwrap_err();
        assert!(matches!(err, ApiError::BadRequest { .. }));
        assert_scrubbed(&err);
    }

    /// #1250: same mid-stream leak through the OpenAI-shaped top-level
    /// `error` chunk (HTTP 200).
    #[tokio::test]
    async fn openai_sse_error_frame_redacts_configured_secret() {
        use futures::StreamExt;
        let frame = format!(
            "data: {{\"error\":{{\"code\":\"bad_request\",\"message\":\"rejected {CONFIGURED_SECRET}\"}}}}\n\n"
        );
        let base_url = spawn_echo_server("200 OK", "text/event-stream", frame);
        let client = OpenAiClient::new(ApiClientConfig {
            api_key: "test-key".to_string(),
            base_url: Some(base_url),
            api_path: None,
        })
        .with_scrubber(configured_scrubber());
        let mut stream = client
            .create_message_stream(test_request())
            .await
            .expect("200 SSE stream");
        let err = stream.next().await.expect("error frame").unwrap_err();
        assert!(matches!(err, ApiError::HttpError { status: 502, .. }));
        assert_scrubbed(&err);
    }

    /// #1220 review: the daemon dispatches through `UnifiedClient`, so the
    /// scrubber must survive that seam on BOTH enum arms.
    #[tokio::test]
    async fn unified_client_with_scrubber_reaches_both_adapters() {
        let openai_url =
            spawn_400_echo_server(format!("bad request: value {CONFIGURED_SECRET} rejected"));
        let anthropic_url =
            spawn_400_echo_server(format!("bad request: value {CONFIGURED_SECRET} rejected"));
        let clients = [
            (
                "openai",
                UnifiedClient::new_openai(ApiClientConfig {
                    api_key: "test-key".to_string(),
                    base_url: Some(openai_url),
                    api_path: None,
                })
                .with_scrubber(configured_scrubber()),
            ),
            (
                "anthropic",
                UnifiedClient::new_anthropic(ApiClientConfig {
                    api_key: "test-key".to_string(),
                    base_url: Some(anthropic_url),
                    api_path: None,
                })
                .with_scrubber(configured_scrubber()),
            ),
        ];
        for (name, client) in clients {
            let err = match client.create_message_stream(test_request()).await {
                Ok(_) => panic!("{name}: 400 response must be an error"),
                Err(err) => err,
            };
            assert!(matches!(err, ApiError::BadRequest { .. }), "{name}");
            assert_secret_redacted(&err, CONFIGURED_SECRET);
        }
    }

    /// Serializes only the env-mutating tests in this module. Env vars are
    /// process-global, so other test threads in the same binary can still
    /// briefly observe a temporary API-key value. Env-mutating assertions must
    /// therefore rely on `EnvKeyGuard`'s drop restore, not assume this lock
    /// isolates the value process-wide.
    static API_KEY_ENV_LOCK: Mutex<()> = Mutex::new(());

    /// Restores the saved env value on drop, including when an assertion panics.
    struct EnvKeyGuard {
        name: &'static str,
        saved: Option<OsString>,
    }

    impl EnvKeyGuard {
        fn set(name: &'static str, value: &str) -> Self {
            let saved = std::env::var_os(name);
            std::env::set_var(name, value);
            Self { name, saved }
        }
    }

    impl Drop for EnvKeyGuard {
        fn drop(&mut self) {
            match self.saved.take() {
                Some(value) => std::env::set_var(self.name, value),
                None => std::env::remove_var(self.name),
            }
        }
    }

    /// #1220: startup falls back to an env var when the profile has no key.
    /// That key is not a config field, so it must be appended to the same
    /// list the provider scrubber is built from.
    #[tokio::test]
    async fn env_sourced_api_key_is_redacted_in_provider_error() {
        const ENV_NAME: &str = "ANTHROPIC_API_KEY";
        const ENV_KEY: &str = "corp-env-token-7c4d9e";

        // The lock and env guard stay in this scope: no guard is held across
        // the await below, and the operator's real env is restored on drop.
        let secrets = {
            let _lock = API_KEY_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let _env = EnvKeyGuard::set(ENV_NAME, ENV_KEY);
            let config = KervanConfig::default();
            assert!(
                config.wire_secret_values().is_empty(),
                "test requires a config with no configured secrets"
            );
            let resolved = std::env::var(ENV_NAME).expect("env key readable");
            assert_eq!(resolved, ENV_KEY);
            config.wire_secret_values_with_api_key(&resolved)
        };
        assert!(
            secrets.iter().any(|s| s == ENV_KEY),
            "resolved env key must be in the scrub set"
        );

        let base_url = spawn_400_echo_server(format!("bad request: value {ENV_KEY} rejected"));
        let client = AnthropicClient::new(ApiClientConfig {
            api_key: ENV_KEY.to_string(),
            base_url: Some(base_url),
            api_path: None,
        })
        .with_scrubber(WireScrubber::new(&secrets));
        let err = match client.create_message_stream(test_request()).await {
            Ok(_) => panic!("400 response must be an error"),
            Err(err) => err,
        };
        assert!(matches!(err, ApiError::BadRequest { .. }));
        assert_secret_redacted(&err, ENV_KEY);
    }
}
