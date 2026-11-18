use kervan_core::engine::security::redact_secrets;

const ISSUE_465_VECTORS: &[(&str, &[&str])] = &[
    (r#"{"api_key":"s3cr3t-Value-99"}"#, &["s3cr3t"]),
    (
        r#"api_key: "sk-live-Abc123Xyz789Def456Ghi""#,
        &["sk-live-Abc123"],
    ),
    ("token: token: s3cr3tValue", &["s3cr3tValue"]),
    ("secret = base64+/AbC123==", &["base64+", "AbC123"]),
    (
        "TELEGRAM_BOT_TOKEN=123456:AAHdqTcvCH1vGWJxfSeofSAs0K5PALDsaw",
        &["AAHdqTcv"],
    ),
    (
        "Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.sflKxwRJSMeKKF2QT4fwp",
        &["eyJzdWIi", "sflKxw"],
    ),
    (
        "Authorization: Basic dXNlcjpodW50ZXIyMTM0NTY3OA==",
        &["dXNlcjpodW50ZXIy"],
    ),
    (
        "url: https://user:hunter2@host.example.com/path/to/resource",
        &["hunter2", "user:"],
    ),
    (
        "-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEA0Z3VS5JJcds3xfn/yGWybXQG4Fw5uSxsZgT6uTimHiQr",
        &["MIIEpAIBAAKCAQEA0Z3VS5JJ"],
    ),
    (r#"password="p@ssw0rd-123""#, &["p@ssw0rd-123"]),
    (
        "token: ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghij",
        &["ghp_ABCDEFGH"],
    ),
    ("key: sk-abcdefghijklmnopqrstuv", &["sk-abcdefghij"]),
];

#[test]
fn redaction_covers_the_shared_issue_465_vector_set() {
    for (input, forbidden) in ISSUE_465_VECTORS {
        let out = redact_secrets(input);
        assert_eq!(redact_secrets(&out), out, "not idempotent for {input:?}");
        for fragment in *forbidden {
            assert!(
                !out.contains(fragment),
                "fragment {fragment:?} survived for {input:?}: {out}"
            );
        }
    }
}

#[test]
fn redaction_masks_a_bare_private_key_header() {
    let out = redact_secrets("cert dump: -----BEGIN OPENSSH PRIVATE KEY----- end");
    assert!(!out.contains("BEGIN OPENSSH"), "{out}");
    assert!(out.contains("cert dump:") && out.contains(" end"), "{out}");
}

#[test]
fn redaction_masks_private_key_body_but_keeps_end_marker() {
    let input = concat!(
        "-----BEGIN PRIVATE KEY-----\n",
        "MIIEpAIBAAKCAQEA0Z3VS5JJcds3xfn/yGWybXQG4Fw5uSxsZgT6uTimHiQr\n",
        "-----END PRIVATE KEY----- tail",
    );
    let out = redact_secrets(input);
    assert!(!out.contains("MIIEpAIB"), "{out}");
    assert!(out.contains("-----END PRIVATE KEY----- tail"), "{out}");
}

#[test]
fn redaction_trims_trailing_prose_punctuation_off_a_pair() {
    let out = redact_secrets("set api_key=abc123; then deploy.");
    assert_eq!(out, "set [REDACTED]; then deploy.");
}

#[test]
fn redaction_masks_quoted_json_keys() {
    let out = redact_secrets(r#"cfg={"token":"abc123XYZ","retries":3}"#);
    assert!(!out.contains("abc123XYZ"), "{out}");
    assert!(out.contains(r#""retries":3"#), "{out}");
}
