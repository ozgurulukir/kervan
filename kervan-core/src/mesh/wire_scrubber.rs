// Wire-Level Secret Scrubber and Extraction Defense (Plan 23A)
//
// Invariant: Defense in depth against secret exfiltration. Before frames exit the
// host boundary, outbound buffers pass through high-speed Aho-Corasick and regex
// scrubbers to redact API keys, bearer tokens, and private keys with [REDACTED_SECRET].

use aho_corasick::AhoCorasick;
use regex::Regex;

/// Redaction marker substituted in place of detected secrets.
pub const REDACTION_MARKER: &str = "[REDACTED_SECRET]";

/// High-throughput wire scrubber scanning outbound mesh packets.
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
            .filter(|s| s.len() >= 8) // Avoid redacting trivial short substrings
            .collect();

        let aho = if !valid_secrets.is_empty() {
            AhoCorasick::builder()
                .ascii_case_insensitive(false)
                .build(&valid_secrets)
                .ok()
        } else {
            None
        };

        let regex_patterns = [
            r"sk-[a-zA-Z0-9_-]{20,}",                   // OpenAI / Anthropic API keys
            r"ghp_[a-zA-Z0-9]{36,}",                    // GitHub personal access tokens
            r"xox[baprs]-[a-zA-Z0-9]{10,}",             // Slack tokens
            r"Bearer\s+[a-zA-Z0-9_\-\.]{25,}",          // Authorization bearer tokens
            r"-----BEGIN [A-Z ]*PRIVATE KEY-----[^-]*", // PEM private key blocks
            r#"(?i)(password|secret|api_key)\s*[:=]\s*['"][^'"]{6,}['"]"#, // Config assignment
        ];

        let mut regexes = Vec::new();
        for pattern in &regex_patterns {
            if let Ok(re) = Regex::new(pattern) {
                regexes.push(re);
            }
        }

        Self { aho, regexes }
    }

    /// Redacts known secrets and credential patterns from UTF-8 string data.
    pub fn scrub_text(&self, input: &str) -> String {
        let mut current = input.to_string();

        // 1. Exact match pass via Aho-Corasick
        if let Some(ref aho) = self.aho {
            current = aho.replace_all(&current, &[REDACTION_MARKER]);
        }

        // 2. Pattern-based pass via regexes
        for re in &self.regexes {
            if re.is_match(&current) {
                current = re.replace_all(&current, REDACTION_MARKER).to_string();
            }
        }

        current
    }

    /// Redacts secrets in byte buffers if valid UTF-8, otherwise returns original bytes.
    pub fn scrub_bytes(&self, bytes: &[u8]) -> Vec<u8> {
        if let Ok(text) = std::str::from_utf8(bytes) {
            self.scrub_text(text).into_bytes()
        } else {
            bytes.to_vec()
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
}
