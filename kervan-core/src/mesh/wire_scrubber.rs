// Wire-Level Secret Scrubber and Extraction Defense (Plan 23A)
//
// Invariant: Defense in depth against secret exfiltration. Before frames exit the
// host boundary, outbound buffers pass through high-speed Aho-Corasick and regex
// scrubbers to redact API keys, bearer tokens, and private keys with [REDACTED_SECRET].

use aho_corasick::AhoCorasick;
use regex::Regex;
use std::borrow::Cow;

/// Redaction marker substituted in place of detected secrets.
pub const REDACTION_MARKER: &str = "[REDACTED_SECRET]";

/// High-throughput wire scrubber scanning outbound mesh packets.
#[derive(Clone)]
pub struct WireScrubber {
    aho: Option<AhoCorasick>,
    regexes: Vec<Regex>,
}

impl WireScrubber {
    /// Creates a scrubber with standard credential patterns and known daemon secrets.
    pub fn new(exact_secrets: &[String]) -> Self {
        let valid_secrets: Vec<String> = exact_secrets
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| s.len() >= 6) // Same threshold as ExtractionGuard
            .collect();

        let aho = if !valid_secrets.is_empty() {
            AhoCorasick::builder()
                .ascii_case_insensitive(false)
                .match_kind(aho_corasick::MatchKind::LeftmostLongest)
                .build(&valid_secrets)
                .ok()
        } else {
            None
        };

        // Same canonical pattern set as the value-level ExtractionGuard
        // (see mesh::extraction::CREDENTIAL_PATTERNS): the wire pass and
        // the pre-sign passes must agree, or the wire pass can still
        // mutate a payload that was signed over pre-scrubbed values and
        // invalidate the attestation at the receiver (adversarial review
        // of #643).
        let regexes = crate::mesh::extraction::compile_credential_patterns();

        Self { aho, regexes }
    }

    /// Redacts known secrets and credential patterns from UTF-8 string data.
    pub fn scrub_text(&self, input: &str) -> String {
        let aho_hit = self.aho.as_ref().is_some_and(|a| a.is_match(input));
        let regex_hit = self.regexes.iter().any(|r| r.is_match(input));
        if !aho_hit && !regex_hit {
            return input.to_string();
        }

        let mut current = if let Some(ref aho) = self.aho {
            if aho_hit {
                let mut out = String::with_capacity(input.len());
                aho.replace_all_with(input, &mut out, |_, _, dst| {
                    dst.push_str(REDACTION_MARKER);
                    true
                });
                out
            } else {
                input.to_string()
            }
        } else {
            input.to_string()
        };

        // 2. Pattern-based pass via regexes
        for re in &self.regexes {
            if re.is_match(&current) {
                current = re.replace_all(&current, REDACTION_MARKER).to_string();
            }
        }

        current
    }

    /// Redacts a structured JSON value recursively (#1197): every string at
    /// any depth passes through [`Self::scrub_text`], while object keys stay
    /// structural so the consumer's field names cannot be rewritten by DLP.
    /// Non-string scalars pass through unchanged.
    pub fn scrub_value(&self, value: &serde_json::Value) -> serde_json::Value {
        match value {
            serde_json::Value::String(s) => serde_json::Value::String(self.scrub_text(s)),
            serde_json::Value::Array(items) => {
                serde_json::Value::Array(items.iter().map(|item| self.scrub_value(item)).collect())
            }
            serde_json::Value::Object(map) => serde_json::Value::Object(
                map.iter()
                    .map(|(key, item)| (key.clone(), self.scrub_value(item)))
                    .collect(),
            ),
            other => other.clone(),
        }
    }

    /// Redacts known secrets and credential patterns from arbitrary wire bytes.
    /// Non-UTF-8 payloads are returned borrowed and untouched.
    pub fn scrub_bytes<'a>(&self, plaintext: &'a [u8]) -> Cow<'a, [u8]> {
        match std::str::from_utf8(plaintext) {
            Ok(text) => Cow::Owned(self.scrub_text(text).into_bytes()),
            Err(_) => Cow::Borrowed(plaintext),
        }
    }
}

impl Default for WireScrubber {
    fn default() -> Self {
        Self::new(&[])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_scrubs_exact_secrets() {
        let scrubber = WireScrubber::new(&["my-super-secret-token-12345".to_string()]);
        let input = "Calling remote tool with token my-super-secret-token-12345 in args";
        let scrubbed = scrubber.scrub_text(input);
        assert!(!scrubbed.contains("my-super-secret-token-12345"));
        assert!(scrubbed.contains(REDACTION_MARKER));
    }

    #[test]
    fn test_scrubs_multiple_exact_secrets() {
        let scrubber = WireScrubber::new(&[
            "first-secret-token-111".to_string(),
            "second-secret-token-222".to_string(),
            "first-secret-token-111-longer".to_string(),
        ]);
        let input =
            "a=first-secret-token-111-longer b=second-secret-token-222 c=first-secret-token-111";
        let scrubbed = scrubber.scrub_text(input);
        assert_eq!(
            scrubbed,
            "a=[REDACTED_SECRET] b=[REDACTED_SECRET] c=[REDACTED_SECRET]"
        );
    }

    #[test]
    fn test_scrubs_api_key_regex() {
        let scrubber = WireScrubber::default();
        let input = "Export sk-ant-api03-abcdef1234567890abcdef1234567890 to environment";
        let scrubbed = scrubber.scrub_text(input);
        assert!(!scrubbed.contains("sk-ant-api03"));
        assert!(scrubbed.contains(REDACTION_MARKER));
    }

    #[test]
    fn test_scrubs_bearer_token() {
        let scrubber = WireScrubber::default();
        let input = "Authorization: Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.abcdef";
        let scrubbed = scrubber.scrub_text(input);
        assert!(!scrubbed.contains("eyJhbGciOiJIUzI1Ni"));
        assert!(scrubbed.contains(REDACTION_MARKER));
    }

    /// Regression (#643 adversarial review): a payload whose values were
    /// scrubbed by the exact-secret-aware ExtractionGuard (what the worker
    /// and mailbox do before signing) must pass through the wire scrubber
    /// byte-identically — the two stages share one pattern set, so the
    /// wire pass can never invalidate an attestation by mutating signed
    /// bytes.
    #[test]
    fn wire_pass_is_noop_for_guard_scrubbed_payloads() {
        let secret = "sk-live-abcdef1234567890";
        let guard = crate::mesh::extraction::ExtractionGuard::new()
            .with_exact_secrets(&[secret.to_string()]);
        let scrubbed_value = guard.scrub_value(&serde_json::json!({
            "note": format!("key {secret}"),
            "config": "password = 'hunter2-secret'",
        }));
        let serialized = serde_json::to_string(&scrubbed_value).unwrap();
        let wire = WireScrubber::new(&[secret.to_string()]);
        assert_eq!(
            wire.scrub_text(&serialized),
            serialized,
            "wire pass must not mutate pre-scrubbed signed payloads"
        );
    }

    /// #1181: URL userinfo credentials are masked by the shared pattern
    /// set, while plain URLs and host:port URLs stay untouched.
    #[test]
    fn test_scrubs_url_userinfo_credentials() {
        let wire = WireScrubber::new(&[]);
        let scrubbed = wire.scrub_text("proxy https://user:s3cret-pass@proxy.example:8080/x");
        assert!(!scrubbed.contains("s3cret-pass"), "{scrubbed}");
        assert!(!scrubbed.contains("user:"), "{scrubbed}");
        assert!(scrubbed.contains(REDACTION_MARKER), "{scrubbed}");
        for plain in [
            "https://example.com/path",
            "https://example.com:8080/path",
            "https://user@example.com/path",
        ] {
            assert_eq!(wire.scrub_text(plain), plain, "plain URL must pass through");
        }
    }

    /// The sk- pattern is word-bounded: URN/slug text like
    /// `task-2024-alpha-bravo-charlie` (≥20 chars after "sk-") must NOT be
    /// redacted — the pre-alignment wire pattern matched mid-word and
    /// corrupted protocol identifiers.
    #[test]
    fn bounded_sk_pattern_does_not_match_urn_slugs() {
        let wire = WireScrubber::new(&[]);
        let urn = "urn:kervan:artifact:task-2024-alpha-bravo-charlie:file";
        assert_eq!(wire.scrub_text(urn), urn);
    }
}

#[cfg(test)]
#[path = "wire_scrubber_tests.rs"]
mod structured_tests;
