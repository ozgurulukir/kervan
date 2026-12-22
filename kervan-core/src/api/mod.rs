// API clients - shared provider protocol plus one adapter module per
// provider dialect (Anthropic passthrough, OpenAI-compatible translation).

pub mod anthropic_client;
pub(crate) mod error_scrub;
pub mod fallback;
pub mod openai_client;
pub mod protocol;
pub mod retry;
pub(crate) mod sse_framing;
pub mod unified;

/// True when the given environment value enables diagnostic debug logging.
pub(crate) fn is_debug_logging_enabled(val: Option<&std::ffi::OsStr>) -> bool {
    val.is_some_and(|v| !v.is_empty() && v != "0")
}

/// True when `KERVAN_DEBUG` is set in the environment to a non-zero value.
/// Gates diagnostic logging in the API clients so request internals never
/// reach stderr during normal operation (base URLs and request bodies are
/// sensitive and must not leak into logs).
pub(crate) fn debug_logging_enabled() -> bool {
    is_debug_logging_enabled(std::env::var_os("KERVAN_DEBUG").as_deref())
}

/// Lowercased host portion of `base_url` (userinfo and port stripped), or
/// the whole string's authority when no scheme is present.
pub(crate) fn url_host(base_url: &str) -> String {
    let rest = base_url
        .split_once("://")
        .map_or(base_url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    // Strip optional userinfo and port before comparing the host.
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let host = host.split(':').next().unwrap_or(host);
    host.to_ascii_lowercase()
}

/// True when `base_url` targets the OpenCode managed-inference gateway
/// (`opencode.ai` or a subdomain). That gateway requires every request to
/// carry a stable `x-opencode-session` header for routing and prompt-cache
/// affinity; requests without it fail with `400 MissingSessionID`.
pub(crate) fn is_opencode_endpoint(base_url: &str) -> bool {
    let host = url_host(base_url);
    host == "opencode.ai" || host.ends_with(".opencode.ai")
}

/// True when `base_url` targets OpenRouter (`openrouter.ai` or a subdomain).
/// OpenRouter speaks its own reasoning dialect (`reasoning` /
/// `reasoning_details` on assistant replay) distinct from both the OpenAI
/// and DeepSeek wire shapes, so the OpenAI-compatible client gates those
/// fields on this check.
pub(crate) fn is_openrouter_endpoint(base_url: &str) -> bool {
    let host = url_host(base_url);
    host == "openrouter.ai" || host.ends_with(".openrouter.ai")
}

/// Pick the value for `x-opencode-session`: the request's session id when it
/// is a header-safe visible-ASCII token, otherwise a client-stable fallback.
pub(crate) fn opencode_session_id(candidate: Option<&str>, fallback: &str) -> String {
    candidate
        .filter(|id| {
            !id.is_empty()
                && id.len() <= 128
                && id.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
        })
        .unwrap_or(fallback)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_opencode_hosts_only() {
        assert!(is_opencode_endpoint(
            "https://opencode.ai/inference/go/openai/v1"
        ));
        assert!(is_opencode_endpoint("https://api.opencode.ai/v1"));
        assert!(is_opencode_endpoint("http://opencode.ai:8080/v1"));
        assert!(is_opencode_endpoint("opencode.ai/v1"));
        assert!(!is_opencode_endpoint("https://notopencode.ai/v1"));
        assert!(!is_opencode_endpoint("https://api.openai.com/v1"));
        assert!(!is_opencode_endpoint("https://example.com/opencode.ai"));
    }

    #[test]
    fn recognizes_openrouter_hosts_only() {
        assert!(is_openrouter_endpoint("https://openrouter.ai/api/v1"));
        assert!(is_openrouter_endpoint("https://api.openrouter.ai/v1"));
        assert!(!is_openrouter_endpoint("https://notopenrouter.ai/v1"));
        assert!(!is_openrouter_endpoint("https://api.openai.com/v1"));
        assert!(!is_openrouter_endpoint("https://example.com/openrouter.ai"));
    }

    #[test]
    fn session_id_falls_back_for_unsafe_values() {
        assert_eq!(
            opencode_session_id(Some("abc-123_main"), "fallback"),
            "abc-123_main"
        );
        assert_eq!(opencode_session_id(None, "fallback"), "fallback");
        assert_eq!(opencode_session_id(Some(""), "fallback"), "fallback");
        assert_eq!(
            opencode_session_id(Some("bad\nvalue"), "fallback"),
            "fallback"
        );
        assert_eq!(
            opencode_session_id(Some("bad value"), "fallback"),
            "fallback"
        );
    }

    #[test]
    fn debug_logging_flag_evaluation() {
        use std::ffi::OsStr;
        assert!(!is_debug_logging_enabled(None));
        assert!(!is_debug_logging_enabled(Some(OsStr::new(""))));
        assert!(!is_debug_logging_enabled(Some(OsStr::new("0"))));
        assert!(is_debug_logging_enabled(Some(OsStr::new("1"))));
        assert!(is_debug_logging_enabled(Some(OsStr::new("true"))));
        assert!(is_debug_logging_enabled(Some(OsStr::new("verbose"))));
    }
}
