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
        secrets
    }
}
