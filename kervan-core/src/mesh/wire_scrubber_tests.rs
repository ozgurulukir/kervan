//! #1197 regression: structured DLP must reach nested JSON values.

use super::{WireScrubber, REDACTION_MARKER};

#[test]
fn scrub_value_redacts_nested_objects_and_arrays() {
    let scrubber = WireScrubber::default();
    let input = serde_json::json!({
        "top": "sk-ant-api03-abcdef1234567890abcdef1234567890",
        "nested": {
            "list": [
                "Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.abcdef",
                { "deep": "key sk-ant-api03-1234567890abcdef1234567890abcdef" }
            ],
            "count": 7,
            "ok": true
        }
    });
    let scrubbed = scrubber.scrub_value(&input);
    let encoded = serde_json::to_string(&scrubbed).unwrap();
    assert!(!encoded.contains("sk-ant-api03"), "{encoded}");
    assert!(!encoded.contains("eyJhbGciOiJIUzI1Ni"), "{encoded}");
    assert!(encoded.contains(REDACTION_MARKER), "{encoded}");
    assert_eq!(scrubbed["nested"]["list"][0], REDACTION_MARKER);
    assert_eq!(scrubbed["nested"]["list"][1]["deep"], REDACTION_MARKER);
    assert_eq!(scrubbed["nested"]["count"], 7);
    assert_eq!(scrubbed["nested"]["ok"], true);
    assert_eq!(scrubbed["nested"]["list"].as_array().unwrap().len(), 2);
}
