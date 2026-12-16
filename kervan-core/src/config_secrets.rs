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
            "full network proxy URL must be scrubbed: {secrets:?}"
        );
        assert!(secrets.contains(&"s3cret-proxy-pass".to_string()));
        assert!(secrets.contains(&"socks5://tg-user:tg-pass-9999@127.0.0.1:1080".to_string()));
        assert!(secrets.contains(&"tg-pass-9999".to_string()));
        assert!(
            !secrets.iter().any(|s| s.contains("localhost:3128")),
            "a credential-free proxy URL is not a secret: {secrets:?}"
        );
    }
}
