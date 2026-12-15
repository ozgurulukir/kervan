use serde::{Deserialize, Serialize};
use serde_json::Value;

// --- Error types ---

#[derive(Debug, Clone, thiserror::Error)]
#[error("validation error on '{field}': {message}")]
pub struct ValidationError {
    pub field: String,
    pub message: String,
}

// --- Core message types ---

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Message {
    pub uuid: String,
    pub timestamp: String,
    #[serde(flatten)]
    pub content: MessageContent,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum MessageContent {
    #[serde(rename = "user")]
    User {
        message: ApiUserMessage,
        #[serde(default)]
        is_meta: bool,
        tool_use_result: Option<ToolUseResult>,
    },
    #[serde(rename = "assistant")]
    Assistant {
        message: ApiAssistantMessage,
        #[serde(default)]
        cost_usd: f64,
        #[serde(default)]
        duration_ms: u64,
    },
    #[serde(rename = "system")]
    System {
        subtype: SystemSubtype,
        content: String,
    },
    #[serde(rename = "progress")]
    Progress { tool_use_id: String, data: Value },
}

// --- API message types ---

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApiUserMessage {
    pub role: String,
    pub content: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApiAssistantMessage {
    pub role: String,
    pub content: Vec<ContentBlock>,
    pub stop_reason: Option<String>,
    pub usage: Option<Usage>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ContentBlock {
    #[serde(rename = "text")]
    Text { text: String },
    #[serde(rename = "tool_use")]
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    #[serde(rename = "thinking")]
    Thinking {
        thinking: String,
        /// Provider-native reasoning detail entries (OpenRouter
        /// `reasoning_details`: text/summary/encrypted + signature)
        /// preserved verbatim for replay on the same provider (#1055).
        /// `None` on every other path; the Anthropic adapter strips
        /// it before sending (unknown field on its wire shape).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reasoning_details: Option<Value>,
        /// Anthropic-native thinking signature, captured from the
        /// stream's `signature_delta` at ingest (#1055) and replayed
        /// verbatim on the Anthropic wire. The OpenAI adapter never
        /// reads this field (its wire shape has no signature slot
        /// outside OpenRouter `reasoning_details` entries), so it is
        /// stripped there. `None` on every other path.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
    },
    #[serde(rename = "image")]
    Image { source: ImageSource },
    #[serde(rename = "document")]
    Document { source: DocumentSource },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ImageSource {
    #[serde(rename = "type")]
    pub source_type: String, // "base64"
    pub media_type: String, // "image/png", "image/jpeg", etc.
    pub data: String,       // base64 encoded
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DocumentSource {
    #[serde(rename = "type")]
    pub source_type: String, // "base64"
    pub media_type: String, // "application/pdf", "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
    pub data: String,       // base64 encoded
}

// --- Supporting types ---

/// Ceiling applied to a single provider-reported token count before it is
/// accumulated. A malformed or hostile `usage` value cannot then overflow a
/// long-lived tracker (issue #439).
pub const MAX_SINGLE_CALL_TOKENS: u64 = 1_000_000_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolUseResult {
    pub tool_use_id: String,
    pub output: Value,
    #[serde(default)]
    pub is_error: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum SystemSubtype {
    CompactBoundary,
    LocalCommand,
    Attachment,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_creation_input_tokens: Option<u64>,
    pub cache_read_input_tokens: Option<u64>,
}

// --- Validation functions ---

/// Validates that a string is a valid UUID v4 format.
pub fn is_valid_uuid_v4(s: &str) -> bool {
    // UUID v4 format: 8-4-4-4-12 hex digits, version nibble = 4, variant bits = 8/9/a/b
    let parts: Vec<&str> = s.split('-').collect();
    if parts.len() != 5 {
        return false;
    }
    let expected_lens = [8, 4, 4, 4, 12];
    for (part, &expected_len) in parts.iter().zip(&expected_lens) {
        if part.len() != expected_len {
            return false;
        }
        if !part.chars().all(|c| c.is_ascii_hexdigit()) {
            return false;
        }
    }
    // Version nibble (first char of 3rd group) must be '4'
    if !parts[2].starts_with('4') {
        return false;
    }
    // Variant bits (first char of 4th group) must be 8, 9, a, or b
    let Some(variant_char) = parts[3].chars().next() else {
        return false;
    };
    matches!(variant_char, '8' | '9' | 'a' | 'b' | 'A' | 'B')
}

/// Validates that a string is a valid ISO 8601 timestamp.
pub fn is_valid_iso8601(s: &str) -> bool {
    chrono::DateTime::parse_from_rfc3339(s).is_ok()
}

impl Message {
    /// Validates the message fields.
    pub fn validate(&self) -> Result<(), ValidationError> {
        if !is_valid_uuid_v4(&self.uuid) {
            return Err(ValidationError {
                field: "uuid".to_string(),
                message: "invalid UUID v4 format".to_string(),
            });
        }
        if !is_valid_iso8601(&self.timestamp) {
            return Err(ValidationError {
                field: "timestamp".to_string(),
                message: "invalid ISO 8601 timestamp".to_string(),
            });
        }
        if let MessageContent::Assistant { cost_usd, .. } = &self.content {
            if *cost_usd < 0.0 {
                return Err(ValidationError {
                    field: "cost_usd".to_string(),
                    message: "cost_usd must be >= 0".to_string(),
                });
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_valid_uuid_v4() {
        // Valid UUID v4 cases
        assert!(is_valid_uuid_v4("550e8400-e29b-41d4-a716-446655440000"));
        assert!(is_valid_uuid_v4("6ba7b810-9dad-41d4-80b4-00c04fd430c8"));

        // Valid variant characters: 8, 9, a, b, A, B
        assert!(is_valid_uuid_v4("f47ac10b-58cc-4372-8567-0e02b2c3d479"));
        assert!(is_valid_uuid_v4("f47ac10b-58cc-4372-9567-0e02b2c3d479"));
        assert!(is_valid_uuid_v4("f47ac10b-58cc-4372-a567-0e02b2c3d479"));
        assert!(is_valid_uuid_v4("f47ac10b-58cc-4372-b567-0e02b2c3d479"));
        assert!(is_valid_uuid_v4("f47ac10b-58cc-4372-A567-0e02b2c3d479"));
        assert!(is_valid_uuid_v4("f47ac10b-58cc-4372-B567-0e02b2c3d479"));

        // Uppercase hex digits
        assert!(is_valid_uuid_v4("550E8400-E29B-41D4-A716-446655440000"));

        // Invalid: wrong version (v1, v2, v3, v5)
        assert!(!is_valid_uuid_v4("550e8400-e29b-11d4-a716-446655440000"));
        assert!(!is_valid_uuid_v4("550e8400-e29b-21d4-a716-446655440000"));
        assert!(!is_valid_uuid_v4("550e8400-e29b-31d4-a716-446655440000"));
        assert!(!is_valid_uuid_v4("550e8400-e29b-51d4-a716-446655440000"));

        // Invalid: wrong variant (0..7, c..f, C..F)
        assert!(!is_valid_uuid_v4("550e8400-e29b-41d4-0716-446655440000"));
        assert!(!is_valid_uuid_v4("550e8400-e29b-41d4-7716-446655440000"));
        assert!(!is_valid_uuid_v4("550e8400-e29b-41d4-c716-446655440000"));
        assert!(!is_valid_uuid_v4("550e8400-e29b-41d4-f716-446655440000"));
        assert!(!is_valid_uuid_v4("550e8400-e29b-41d4-C716-446655440000"));
        assert!(!is_valid_uuid_v4("550e8400-e29b-41d4-F716-446655440000"));

        // Invalid: segment counts / missing hyphens
        assert!(!is_valid_uuid_v4("550e8400e29b41d4a716446655440000"));
        assert!(!is_valid_uuid_v4(
            "550e8400-e29b-41d4-a716-446655440000-1234"
        ));
        assert!(!is_valid_uuid_v4("550e8400-e29b-41d4-a716"));

        // Invalid: segment length mismatch
        assert!(!is_valid_uuid_v4("550e84000-e29b-41d4-a716-446655440000"));
        assert!(!is_valid_uuid_v4("550e8400-e29b0-41d4-a716-446655440000"));
        assert!(!is_valid_uuid_v4("550e8400-e29b-41d40-a716-446655440000"));
        assert!(!is_valid_uuid_v4("550e8400-e29b-41d4-a7160-446655440000"));
        assert!(!is_valid_uuid_v4("550e8400-e29b-41d4-a716-4466554400000"));
        assert!(!is_valid_uuid_v4("550e8400-e29b-41d4-a716-44665544000"));

        // Invalid: non-hex characters
        assert!(!is_valid_uuid_v4("550e8400-e29b-41d4-a716-44665544000g"));
        assert!(!is_valid_uuid_v4("550e840z-e29b-41d4-a716-446655440000"));
        assert!(!is_valid_uuid_v4("550e8400-e29x-41d4-a716-446655440000"));

        // Invalid: whitespace / empty
        assert!(!is_valid_uuid_v4(""));
        assert!(!is_valid_uuid_v4(" 550e8400-e29b-41d4-a716-446655440000"));
        assert!(!is_valid_uuid_v4("550e8400-e29b-41d4-a716-446655440000 "));
        assert!(!is_valid_uuid_v4("550e8400-e29b-41d4-a716-446655440000\n"));
    }

    #[test]
    fn test_is_valid_iso8601() {
        // Valid RFC 3339 / ISO 8601 timestamps
        assert!(is_valid_iso8601("2024-01-15T10:30:00Z"));
        assert!(is_valid_iso8601("2024-01-15T10:30:00z"));
        assert!(is_valid_iso8601("2024-01-15t10:30:00Z"));
        assert!(is_valid_iso8601("2024-01-15T10:30:00+08:00"));
        assert!(is_valid_iso8601("2024-01-15T10:30:00+05:30"));
        assert!(is_valid_iso8601("2024-01-15T10:30:00-05:00"));
        assert!(is_valid_iso8601("2024-01-15T10:30:00.1Z"));
        assert!(is_valid_iso8601("2024-01-15T10:30:00.123Z"));
        assert!(is_valid_iso8601("2024-01-15T10:30:00.123456Z"));
        assert!(is_valid_iso8601("2024-01-15T10:30:00.123456789+00:00"));
        assert!(is_valid_iso8601("2024-02-29T12:00:00Z")); // Leap year valid
        assert!(is_valid_iso8601("2023-12-31T23:59:59Z"));
        assert!(is_valid_iso8601("2024-01-01T00:00:00Z"));

        // Invalid formats & missing parts
        assert!(!is_valid_iso8601("2024-01-15")); // Missing time and offset
        assert!(!is_valid_iso8601("2024-01-15T10:30:00")); // Missing offset
        assert!(!is_valid_iso8601("2024-01-15 10:30:00")); // Space separator and missing offset
        assert!(!is_valid_iso8601("10:30:00Z")); // Missing date
        assert!(!is_valid_iso8601("2024/01/15T10:30:00Z")); // Slash date format

        // Invalid date ranges
        assert!(!is_valid_iso8601("2024-00-15T10:30:00Z")); // Month 00
        assert!(!is_valid_iso8601("2024-13-15T10:30:00Z")); // Month 13
        assert!(!is_valid_iso8601("2024-01-00T10:30:00Z")); // Day 00
        assert!(!is_valid_iso8601("2024-01-32T10:30:00Z")); // Day 32
        assert!(!is_valid_iso8601("2023-02-29T10:30:00Z")); // Non-leap year Feb 29
        assert!(!is_valid_iso8601("2024-02-30T10:30:00Z")); // Feb 30

        // Invalid time ranges
        assert!(!is_valid_iso8601("2024-01-15T25:00:00Z")); // Hour 25
        assert!(!is_valid_iso8601("2024-01-15T10:60:00Z")); // Minute 60
        assert!(!is_valid_iso8601("2024-01-15T10:30:61Z")); // Second 61

        // Invalid timezone offsets
        assert!(!is_valid_iso8601("2024-01-15T10:30:00+08")); // Missing minutes in offset
        assert!(!is_valid_iso8601("2024-01-15T10:30:00+0800")); // Missing colon in offset
        assert!(!is_valid_iso8601("2024-01-15T10:30:00+25:00")); // Offset hour out of range

        // Malformed strings & extra characters
        assert!(!is_valid_iso8601("2024-0A-15T10:30:00Z"));
        assert!(!is_valid_iso8601("2024-01-15T10:30:00Z extra"));
        assert!(!is_valid_iso8601("prefix 2024-01-15T10:30:00Z"));
        assert!(!is_valid_iso8601("not a date"));
        assert!(!is_valid_iso8601(""));
    }

    #[test]
    fn test_message_validate_valid_user() {
        let msg = Message {
            uuid: "550e8400-e29b-41d4-a716-446655440000".to_string(),
            timestamp: "2024-01-15T10:30:00Z".to_string(),
            content: MessageContent::User {
                message: ApiUserMessage {
                    role: "user".to_string(),
                    content: Value::String("hello".to_string()),
                },
                is_meta: false,
                tool_use_result: None,
            },
        };
        assert!(msg.validate().is_ok());
    }

    #[test]
    fn test_message_validate_valid_assistant() {
        let msg = Message {
            uuid: "550e8400-e29b-41d4-a716-446655440000".to_string(),
            timestamp: "2024-01-15T10:30:00Z".to_string(),
            content: MessageContent::Assistant {
                message: ApiAssistantMessage {
                    role: "assistant".to_string(),
                    content: vec![ContentBlock::Text {
                        text: "hi".to_string(),
                    }],
                    stop_reason: Some("end_turn".to_string()),
                    usage: Some(Usage {
                        input_tokens: 10,
                        output_tokens: 5,
                        cache_creation_input_tokens: None,
                        cache_read_input_tokens: None,
                    }),
                },
                cost_usd: 0.001,
                duration_ms: 500,
            },
        };
        assert!(msg.validate().is_ok());
    }

    #[test]
    fn test_message_validate_invalid_uuid() {
        let msg = Message {
            uuid: "not-a-uuid".to_string(),
            timestamp: "2024-01-15T10:30:00Z".to_string(),
            content: MessageContent::System {
                subtype: SystemSubtype::LocalCommand,
                content: "test".to_string(),
            },
        };
        let err = msg.validate().unwrap_err();
        assert_eq!(err.field, "uuid");
    }

    #[test]
    fn test_message_validate_invalid_timestamp() {
        let msg = Message {
            uuid: "550e8400-e29b-41d4-a716-446655440000".to_string(),
            timestamp: "bad-timestamp".to_string(),
            content: MessageContent::System {
                subtype: SystemSubtype::Attachment,
                content: "test".to_string(),
            },
        };
        let err = msg.validate().unwrap_err();
        assert_eq!(err.field, "timestamp");
    }

    #[test]
    fn test_message_validate_negative_cost() {
        let msg = Message {
            uuid: "550e8400-e29b-41d4-a716-446655440000".to_string(),
            timestamp: "2024-01-15T10:30:00Z".to_string(),
            content: MessageContent::Assistant {
                message: ApiAssistantMessage {
                    role: "assistant".to_string(),
                    content: vec![],
                    stop_reason: None,
                    usage: None,
                },
                cost_usd: -1.0,
                duration_ms: 0,
            },
        };
        let err = msg.validate().unwrap_err();
        assert_eq!(err.field, "cost_usd");
    }

    #[test]
    fn test_message_serialization_roundtrip() {
        let msg = Message {
            uuid: "550e8400-e29b-41d4-a716-446655440000".to_string(),
            timestamp: "2024-01-15T10:30:00Z".to_string(),
            content: MessageContent::User {
                message: ApiUserMessage {
                    role: "user".to_string(),
                    content: Value::String("hello".to_string()),
                },
                is_meta: false,
                tool_use_result: None,
            },
        };
        let json = serde_json::to_string(&msg).unwrap();
        let deserialized: Message = serde_json::from_str(&json).unwrap();
        assert_eq!(msg.uuid, deserialized.uuid);
        assert_eq!(msg.timestamp, deserialized.timestamp);
    }

    #[test]
    fn test_content_block_serialization() {
        let text = ContentBlock::Text {
            text: "hello".to_string(),
        };
        let json = serde_json::to_string(&text).unwrap();
        assert!(json.contains("\"type\":\"text\""));

        let tool_use = ContentBlock::ToolUse {
            id: "tu_1".to_string(),
            name: "bash".to_string(),
            input: serde_json::json!({"command": "ls"}),
        };
        let json = serde_json::to_string(&tool_use).unwrap();
        assert!(json.contains("\"type\":\"tool_use\""));

        let thinking = ContentBlock::Thinking {
            thinking: "let me think".to_string(),
            reasoning_details: None,
            signature: None,
        };
        let json = serde_json::to_string(&thinking).unwrap();
        assert!(json.contains("\"type\":\"thinking\""));
        // Absent details stay absent on the wire (no null field).
        assert!(!json.contains("reasoning_details"));
        // Absent signature stays absent too (#1055).
        assert!(!json.contains("signature"));

        // Present details round-trip verbatim (#1055 passthrough).
        let with_details = ContentBlock::Thinking {
            thinking: "let me think".to_string(),
            reasoning_details: Some(serde_json::json!([
                {"type": "reasoning.encrypted", "data": "gAAAA", "id": "r1"},
            ])),
            signature: None,
        };
        let json = serde_json::to_string(&with_details).unwrap();
        let parsed: ContentBlock = serde_json::from_str(&json).unwrap();
        match parsed {
            ContentBlock::Thinking {
                reasoning_details, ..
            } => {
                let details = reasoning_details.expect("details preserved");
                assert_eq!(details[0]["type"], "reasoning.encrypted");
                assert_eq!(details[0]["data"], "gAAAA");
            }
            _ => panic!("thinking block must round-trip as thinking"),
        }

        // Present signature round-trips (#1055 Anthropic replay slot).
        let with_signature = ContentBlock::Thinking {
            thinking: "let me think".to_string(),
            reasoning_details: None,
            signature: Some("sig-xyz".to_string()),
        };
        let json = serde_json::to_string(&with_signature).unwrap();
        assert!(json.contains("\"signature\":\"sig-xyz\""));
        let parsed: ContentBlock = serde_json::from_str(&json).unwrap();
        match parsed {
            ContentBlock::Thinking { signature, .. } => {
                assert_eq!(signature.as_deref(), Some("sig-xyz"));
            }
            _ => panic!("thinking block must round-trip as thinking"),
        }
    }

    #[test]
    fn test_image_source_serialization() {
        let source = ImageSource {
            source_type: "base64".to_string(),
            media_type: "image/png".to_string(),
            data: "iVBORw0KGgo=".to_string(),
        };
        let json = serde_json::to_string(&source).unwrap();
        assert!(json.contains("\"type\":\"base64\""));
        assert!(json.contains("\"media_type\":\"image/png\""));
        assert!(json.contains("\"data\":\"iVBORw0KGgo=\""));

        // Roundtrip
        let deserialized: ImageSource = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.source_type, "base64");
        assert_eq!(deserialized.media_type, "image/png");
        assert_eq!(deserialized.data, "iVBORw0KGgo=");
    }

    #[test]
    fn test_image_content_block_serialization() {
        let block = ContentBlock::Image {
            source: ImageSource {
                source_type: "base64".to_string(),
                media_type: "image/jpeg".to_string(),
                data: "dGVzdA==".to_string(),
            },
        };
        let json = serde_json::to_string(&block).unwrap();
        assert!(json.contains("\"type\":\"image\""));
        assert!(json.contains("\"media_type\":\"image/jpeg\""));

        // Roundtrip
        let deserialized: ContentBlock = serde_json::from_str(&json).unwrap();
        match deserialized {
            ContentBlock::Image { source } => {
                assert_eq!(source.source_type, "base64");
                assert_eq!(source.media_type, "image/jpeg");
                assert_eq!(source.data, "dGVzdA==");
            }
            _ => panic!("Expected Image variant"),
        }
    }

    #[test]
    fn test_image_source_media_types() {
        for media_type in &["image/png", "image/jpeg", "image/gif", "image/webp"] {
            let source = ImageSource {
                source_type: "base64".to_string(),
                media_type: media_type.to_string(),
                data: "abc123".to_string(),
            };
            let json = serde_json::to_string(&source).unwrap();
            let rt: ImageSource = serde_json::from_str(&json).unwrap();
            assert_eq!(rt.media_type, *media_type);
        }
    }
}
