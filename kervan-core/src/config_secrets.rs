//! Config secret-value collection feeding wire and telemetry scrubbers.

use crate::config::KervanConfig;

impl KervanConfig {
    /// The daemon's secret values, in a stable order. The single source of
    /// truth for what counts as a secret: the wire scrubber (#643) and the
    /// telemetry store (#886) must both scrub the exact same list, so neither
    /// surface keeps its own copy that can drift.
    pub fn wire_secret_values(&self) -> Vec<String> {
        let mut secrets: Vec<String> = Vec::new();
        for profile in self.model_profiles.values() {
            if let Some(key) = profile
                .api_key
                .as_deref()
                .map(str::trim)
                .filter(|k| !k.is_empty())
            {
                secrets.push(key.to_string());
            }
        }
        for secret in [
            self.search.brave_api_key.as_deref(),
            self.image.api_key.as_deref(),
            self.telegram.as_ref().and_then(|t| t.token.as_deref()),
            self.feishu.as_ref().and_then(|f| f.app_secret.as_deref()),
            self.web.as_ref().and_then(|w| w.token.as_deref()),
        ]
        .into_iter()
        .flatten()
        {
            let secret = secret.trim();
            if !secret.is_empty() {
                secrets.push(secret.to_string());
            }
        }
        // Credential-bearing proxy URLs (#1181): the full URL (so the
        // `user:password@` unit is masked) and the parsed password (so
        // it is masked wherever it surfaces alone). Plain proxies carry
        // no secret and stay out of the list.
        for proxy in [
            self.network.proxy.as_deref(),
            self.telegram.as_ref().and_then(|t| t.proxy.as_deref()),
            self.gateways.telegram.proxy.as_deref(),
            self.whatsapp.as_ref().and_then(|w| w.proxy.as_deref()),
            self.gateways.whatsapp.proxy.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            push_proxy_secret(&mut secrets, proxy);
        }
        secrets
    }

    /// Config secrets plus an API key resolved outside the config file.
    ///
    /// Startup falls back to `OPENAI_API_KEY` / `ANTHROPIC_API_KEY` when the
    /// active profile has no `api_key`; that value is not a config field, so
    /// `wire_secret_values()` cannot see it. Without this addition a provider
    /// echoing the env key in a 4xx body would put it in `ApiError` (#1220).
    pub fn wire_secret_values_with_api_key(&self, resolved_api_key: &str) -> Vec<String> {
        let mut secrets = self.wire_secret_values();
        push_resolved_api_key(&mut secrets, resolved_api_key);
        secrets
    }
}

/// Add the startup-resolved API key once, using the same trim/empty rule as
/// [`KervanConfig::wire_secret_values`] so it cannot drift from config fields.
fn push_resolved_api_key(secrets: &mut Vec<String>, key: &str) {
    let key = key.trim();
    if !key.is_empty() && !secrets.iter().any(|s| s == key) {
        secrets.push(key.to_string());
    }
}

/// Push a credential-bearing proxy URL and its userinfo password.
fn push_proxy_secret(secrets: &mut Vec<String>, url: &str) {
    let url = url.trim();
    let Some(password) = url_userinfo_password(url) else {
        return;
    };
    for value in [url, password] {
        if !value.is_empty() && !secrets.iter().any(|s| s == value) {
            secrets.push(value.to_string());
        }
    }
}

/// The password in `scheme://user:password@host` userinfo, if present.
fn url_userinfo_password(url: &str) -> Option<&str> {
    let authority = url.split("://").nth(1)?;
    let authority = authority.split(['/', '?', '#']).next()?;
    let (userinfo, _) = authority.rsplit_once('@')?;
    userinfo.split_once(':').map(|(_, password)| password)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #1181: a credential-bearing proxy URL contributes both the full
    /// URL and its password to the scrub set; a plain proxy does not.
    #[test]
    fn credential_bearing_proxy_urls_feed_the_scrub_set() {
        let mut cfg = KervanConfig::default();
        cfg.network.proxy = Some("https://user:s3cret-proxy-pass@proxy.example:8080".to_string());
        cfg.gateways.telegram.proxy =
            Some("socks5://tg-user:tg-pass-9999@127.0.0.1:1080".to_string());
        cfg.whatsapp = Some(crate::config::WhatsAppConfig {
            proxy: Some("http://localhost:3128".to_string()),
            ..Default::default()
        });
        let secrets = cfg.wire_secret_values();
        assert!(
            secrets.contains(&"https://user:s3cret-proxy-pass@proxy.example:8080".to_string()),
            "full network proxy URL must be scrubbed"
        );
        assert!(secrets.contains(&"s3cret-proxy-pass".to_string()));
        assert!(secrets.contains(&"socks5://tg-user:tg-pass-9999@127.0.0.1:1080".to_string()));
        assert!(secrets.contains(&"tg-pass-9999".to_string()));
        assert!(
            !secrets.iter().any(|s| s.contains("localhost:3128")),
            "a credential-free proxy URL is not a secret"
        );
    }

    /// #1220: a startup-resolved env key enters the scrub set once, trimmed;
    /// empty values and duplicates do not.
    #[test]
    fn resolved_api_key_is_added_once_and_trimmed() {
        let mut cfg = KervanConfig::default();
        cfg.search.brave_api_key = Some("config-secret-9876".to_string());
        let secrets = cfg.wire_secret_values_with_api_key("  env-sourced-key-1234  ");
        assert!(
            secrets.iter().any(|s| s == "config-secret-9876"),
            "config secrets must still be present"
        );
        assert_eq!(
            secrets
                .iter()
                .filter(|s| s.as_str() == "env-sourced-key-1234")
                .count(),
            1,
            "the resolved key must not be duplicated"
        );
        let secrets = cfg.wire_secret_values_with_api_key("   ");
        assert!(
            !secrets.iter().any(|s| s.is_empty()),
            "empty keys are ignored"
        );
    }
}
