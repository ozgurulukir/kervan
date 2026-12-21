//! Session cookie serialization tests (#1230), ported from `sessionCookie.test.ts`.

use super::*;

#[test]
fn percent_roundtrip_and_malformed_input() {
    assert_eq!(percent_encode("v1.abc-123_XY~"), "v1.abc-123_XY~");
    assert_eq!(percent_encode("%/"), "%25%2F");
    assert_eq!(percent_decode("%25%2F").as_deref(), Some("%/"));
    assert_eq!(percent_decode("v1.abc").as_deref(), Some("v1.abc"));
    assert_eq!(percent_decode("%ZZ"), None);
    assert_eq!(percent_decode("%A"), None);
    assert_eq!(percent_decode("%FF"), None); // invalid UTF-8 degrades to None
}

#[test]
fn reads_only_this_gateways_session_cookie() {
    let header = "other=x; kervan_web_token=v1%2Eabc; theme=dark";
    assert_eq!(read_session_cookie(Some(header)).as_deref(), Some("v1.abc"));
    assert_eq!(read_session_cookie(Some("other=x")), None);
    assert_eq!(read_session_cookie(Some("kervan_web_token")), None);
    assert_eq!(read_session_cookie(None), None);
}

#[test]
fn cookie_is_httponly_strict_and_conditionally_secure() {
    let credential = "v1.1000.aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.bbbb";
    let plain = serialize_session_cookie(credential, false, SESSION_COOKIE_MAX_AGE_SECONDS);
    assert!(plain.starts_with("kervan_web_token="));
    assert!(plain.contains(credential));
    assert!(plain.contains("HttpOnly"));
    assert!(plain.contains("SameSite=Strict"));
    assert!(plain.contains("Path=/"));
    assert!(plain.contains("Max-Age=43200"));
    assert!(!plain.contains("Secure"));

    let secure = serialize_session_cookie(credential, true, SESSION_COOKIE_MAX_AGE_SECONDS);
    assert!(secure.contains("; Secure"));
    // The cookie carries only the derived credential, never the master token.
    assert!(!plain.contains("MASTER_TOKEN_VALUE"));
}
