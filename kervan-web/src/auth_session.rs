//! Master-token loading and derived session credentials, ported from
//! `gateways/web/src/authSession.ts`. The master token is the permanent
//! operator secret: it stays in the query/Bearer flows and never enters a
//! cookie. A successful entry load mints an expiring, HMAC-signed credential.

use crate::auth_throttle::{AuthThrottle, ThrottleDecision};
use constant_time_eq::constant_time_eq;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use std::sync::Arc;

pub const MIN_MASTER_TOKEN_LENGTH: usize = 24;
pub const SESSION_TTL_MS: u64 = 12 * 60 * 60 * 1000;
const SESSION_VERSION: &str = "v1";
const CREDENTIAL_MAX_LENGTH: usize = 256;

/// Constant-time comparison; an unequal length is rejected before the bytes
/// are fed to the comparator, matching the Node gateway.
fn constant_time_equal(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len() && constant_time_eq(left, right)
}

pub fn is_valid_token(provided: Option<&str>, expected: &str) -> bool {
    provided.is_some_and(|token| constant_time_equal(token.as_bytes(), expected.as_bytes()))
}

/// A short or low-entropy token is a guessing surface even with throttling.
/// Configured weak values fail loudly with remediation instead of silently
/// weakening the boundary.
pub fn assert_master_token_strength(token: &str, source: &str) -> Result<String, String> {
    let distinct = token
        .bytes()
        .fold(std::collections::HashSet::new(), |mut set, byte| {
            set.insert(byte);
            set
        });
    if token.len() < MIN_MASTER_TOKEN_LENGTH
        || token.chars().any(char::is_whitespace)
        || distinct.len() < 4
    {
        return Err(format!(
            "Web gateway token from {source} is too weak: use at least {MIN_MASTER_TOKEN_LENGTH} non-whitespace characters with 4 distinct characters (e.g. openssl rand -hex 32)."
        ));
    }
    Ok(token.to_owned())
}

/// Pure token-loading seam. Precedence: environment, then config, then the
/// fresh 256-bit token supplied by the caller. Tests inject every value.
pub fn load_expected_token_with(
    env_token: Option<&str>,
    config_token: Option<&str>,
    fresh_token: &str,
) -> Result<String, String> {
    if let Some(token) = env_token.filter(|value| !value.is_empty()) {
        return assert_master_token_strength(token, "KERVAN_WEB_TOKEN");
    }
    if let Some(token) = config_token.filter(|value| !value.is_empty()) {
        return assert_master_token_strength(token, "web.token");
    }
    Ok(fresh_token.to_owned())
}

/// Production loader. A corrupt config is diagnosed by `load_config`; a
/// missing token still gets a fresh strong credential instead of bricking the
/// gateway. Config access stays in core so state-root resolution has one home.
pub fn load_expected_token() -> Result<String, String> {
    let env = std::env::var("KERVAN_WEB_TOKEN").ok();
    let config = kervan_core::config::load_global_config()
        .web
        .and_then(|web| web.token);
    load_expected_token_with(env.as_deref(), config.as_deref(), &random_hex(32))
}

/// 256 bits of entropy rendered as lowercase hex.
pub fn random_hex(bytes: usize) -> String {
    let mut buffer = vec![0u8; bytes];
    rand::fill(&mut buffer);
    buffer.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn sign(payload: &str, master: &str) -> String {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(master.as_bytes()).expect("HMAC accepts keys of any length");
    mac.update(payload.as_bytes());
    mac.finalize()
        .into_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Mint a fresh credential; the nonce rotates it on every valid entry load.
pub fn create_session_credential(
    master: &str,
    now_ms: u64,
    ttl_ms: u64,
    nonce_hex: &str,
) -> String {
    let payload = format!(
        "{SESSION_VERSION}.{}.{nonce_hex}",
        now_ms.saturating_add(ttl_ms)
    );
    format!("{payload}.{}", sign(&format!("{payload}|{master}"), master))
}

fn is_hex_digits(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

/// Verify structure, signature and expiry; never accept the master token.
pub fn verify_session_credential(credential: Option<&str>, master: &str, now_ms: u64) -> bool {
    let Some(credential) = credential.filter(|value| value.len() <= CREDENTIAL_MAX_LENGTH) else {
        return false;
    };
    let parts: Vec<&str> = credential.split('.').collect();
    if parts.len() != 4 || parts[0] != SESSION_VERSION {
        return false;
    }
    let (expiry, nonce, signature) = (parts[1], parts[2], parts[3]);
    if expiry.is_empty()
        || expiry.len() > 15
        || !expiry.bytes().all(|byte| byte.is_ascii_digit())
        || !is_hex_digits(nonce, 32)
        || !is_hex_digits(signature, 64)
    {
        return false;
    }
    let Ok(expires_at) = expiry.parse::<u64>() else {
        return false;
    };
    if expires_at <= now_ms {
        return false;
    }
    let payload = format!("{SESSION_VERSION}.{expiry}.{nonce}");
    constant_time_equal(
        signature.as_bytes(),
        sign(&format!("{payload}|{master}"), master).as_bytes(),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CredentialKind {
    Master,
    Session,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuthDecision {
    pub ok: bool,
    pub status: Option<u16>,
    pub retry_after_ms: Option<u64>,
}

impl AuthDecision {
    pub const ALLOWED: Self = Self {
        ok: true,
        status: None,
        retry_after_ms: None,
    };
}

/// One gate instance (and therefore one throttle) shared by all surfaces.
pub struct AuthGate {
    expected: String,
    throttle: Arc<AuthThrottle>,
    now: Arc<dyn Fn() -> u64 + Send + Sync>,
}

impl AuthGate {
    pub fn new(expected: String) -> Self {
        Self::with_throttle(expected, Arc::new(AuthThrottle::new()))
    }

    pub fn with_throttle(expected: String, throttle: Arc<AuthThrottle>) -> Self {
        Self::with_clock(expected, throttle, Arc::new(now_ms))
    }

    pub fn with_clock(
        expected: String,
        throttle: Arc<AuthThrottle>,
        now: Arc<dyn Fn() -> u64 + Send + Sync>,
    ) -> Self {
        Self {
            expected,
            throttle,
            now,
        }
    }

    pub fn authorize(
        &self,
        provided: Option<&str>,
        kind: CredentialKind,
        client_key: Option<&str>,
    ) -> AuthDecision {
        let at = (self.now)();
        let admitted: ThrottleDecision = self.throttle.admit(client_key, Some(at));
        if !admitted.allowed {
            return AuthDecision {
                ok: false,
                status: Some(429),
                retry_after_ms: Some(admitted.retry_after_ms),
            };
        }
        let valid = match kind {
            CredentialKind::Master => is_valid_token(provided, &self.expected),
            CredentialKind::Session => verify_session_credential(provided, &self.expected, at),
        };
        if !valid {
            self.throttle.record_failure(client_key, Some(at));
            return AuthDecision {
                ok: false,
                status: Some(401),
                retry_after_ms: None,
            };
        }
        self.throttle.record_success(client_key);
        AuthDecision::ALLOWED
    }
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

#[cfg(test)]
#[path = "auth_session_tests.rs"]
mod tests;
