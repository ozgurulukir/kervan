//! Reload-safe session cookie, ported from `gateways/web/src/sessionCookie.ts`.
//!
//! The address-bar scrub removes `?token=` from the URL, so a reload authenticates
//! with a DERIVED, expiring session credential (`HttpOnly; SameSite=Strict`)
//! rather than the permanent master token. `Secure` is only set for a TLS
//! socket — trusting a proxy header would let an attacker control the flag.

use crate::auth_session::SESSION_TTL_MS;

pub const SESSION_COOKIE_NAME: &str = "kervan_web_token";
pub const SESSION_COOKIE_MAX_AGE_SECONDS: u64 = SESSION_TTL_MS / 1000;

/// Percent-encode like `encodeURIComponent` for the credential characters we
/// produce (hex + dots): every byte outside the unreserved set is escaped.
pub fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Percent-decode a cookie value. Malformed escapes or invalid UTF-8 degrade
/// to `None` instead of throwing inside a request handler.
pub fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;
    while idx < bytes.len() {
        match bytes[idx] {
            b'%' => {
                let hex = bytes.get(idx + 1..idx + 3)?;
                let hi = (hex[0] as char).to_digit(16)?;
                let lo = (hex[1] as char).to_digit(16)?;
                out.push((hi * 16 + lo) as u8);
                idx += 3;
            }
            byte => {
                out.push(byte);
                idx += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// Pull this gateway's session credential out of a `Cookie` header.
pub fn read_session_cookie(cookie_header: Option<&str>) -> Option<String> {
    let header = cookie_header?;
    for pair in header.split(';') {
        let (name, value) = match pair.split_once('=') {
            Some(parts) => parts,
            None => continue,
        };
        if name.trim() != SESSION_COOKIE_NAME {
            continue;
        }
        return percent_decode(value.trim());
    }
    None
}

/// `HttpOnly` keeps the credential out of JS-readable storage; `SameSite=Strict`
/// keeps it off cross-site requests; `Max-Age` bounds a leaked cookie to the
/// credential's TTL.
pub fn serialize_session_cookie(credential: &str, is_secure: bool, max_age_seconds: u64) -> String {
    let mut cookie = format!(
        "{SESSION_COOKIE_NAME}={}; HttpOnly; SameSite=Strict; Path=/; Max-Age={max_age_seconds}",
        percent_encode(credential)
    );
    if is_secure {
        cookie.push_str("; Secure");
    }
    cookie
}

#[cfg(test)]
#[path = "session_cookie_tests.rs"]
mod tests;
