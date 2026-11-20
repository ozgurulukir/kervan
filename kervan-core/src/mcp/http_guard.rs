use super::client::McpError;
use std::time::Duration;

/// Hard ceiling on one MCP HTTP response body (#459 finding 4).
pub(crate) const MAX_MCP_RESPONSE_BODY_BYTES: usize = 32 * 1024 * 1024;

/// Validate a configured MCP endpoint URL at transport construction (#459 finding 1, #526 finding 3).
pub(crate) async fn validate_mcp_endpoint(
    url: &str,
    allow_private: bool,
) -> Result<Option<crate::net_guard::GuardedTarget>, McpError> {
    if allow_private {
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err(McpError::Connect(
                "endpoint must be an http(s) URL".to_string(),
            ));
        }
        return Ok(None);
    }
    let target = crate::net_guard::resolve_target(url)
        .await
        .map_err(McpError::Connect)?;
    Ok(Some(target))
}

/// Resolve the legacy-SSE `endpoint` event data against `base`, enforcing
/// strict same-origin (scheme + host + port) and rejecting userinfo (#459 finding 2).
pub(super) fn resolve_endpoint(base: &str, data: &str) -> Result<String, String> {
    let base_url =
        reqwest::Url::parse(base).map_err(|e| format!("invalid base URL '{base}': {e}"))?;
    let resolved = base_url
        .join(data)
        .map_err(|e| format!("invalid endpoint event '{data}': {e}"))?;
    if !resolved.username().is_empty() || resolved.password().is_some() {
        return Err(format!(
            "refusing endpoint event with userinfo credentials: '{resolved}'"
        ));
    }
    if base_url.origin() != resolved.origin() {
        return Err(format!(
            "refusing cross-origin endpoint event: base '{base}' cannot hand credentials to '{resolved}'"
        ));
    }
    Ok(resolved.to_string())
}

/// Stream an HTTP response body with a hard running byte cap so a hostile
/// server cannot OOM the daemon before the length check runs (#459 finding 4).
pub(super) async fn read_bounded_body(
    mut resp: reqwest::Response,
    deadline: Duration,
    map_err: fn(reqwest::Error, Duration) -> McpError,
) -> Result<Vec<u8>, McpError> {
    if let Some(len) = resp.content_length() {
        if len > MAX_MCP_RESPONSE_BODY_BYTES as u64 {
            return Err(McpError::Protocol(format!(
                "MCP response body of {len} bytes exceeds the {MAX_MCP_RESPONSE_BODY_BYTES}-byte cap"
            )));
        }
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| map_err(e, deadline))? {
        if buf.len().saturating_add(chunk.len()) > MAX_MCP_RESPONSE_BODY_BYTES {
            return Err(McpError::Protocol(format!(
                "MCP response body exceeds the {MAX_MCP_RESPONSE_BODY_BYTES}-byte cap"
            )));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_endpoint_enforces_same_origin_and_rejects_userinfo() {
        assert_eq!(
            resolve_endpoint("https://api.example.com/sse", "/messages?id=1").unwrap(),
            "https://api.example.com/messages?id=1"
        );
        assert_eq!(
            resolve_endpoint(
                "https://api.example.com:443/sse",
                "https://api.example.com/msg"
            )
            .unwrap(),
            "https://api.example.com/msg"
        );
        assert!(resolve_endpoint("https://api.example.com/sse", "https://evil.com/msg").is_err());
        assert!(resolve_endpoint("https://api.example.com/sse", "//evil.com/msg").is_err());
        assert!(resolve_endpoint(
            "https://api.example.com/sse",
            "https://u:p@api.example.com/msg"
        )
        .is_err());
    }
}
