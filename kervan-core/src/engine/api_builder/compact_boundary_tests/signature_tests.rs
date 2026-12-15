//! (#1055, #1139) Signature-emission and signature-only replay pins for
//! `build_api_request`. Sibling of `compact_boundary_tests` (nested
//! `#[cfg(test)]` mod, the health_tests shape) so the moved tests leave
//! `api_builder.rs` under its file-length cap; helpers (`make_config`,
//! `user_message`) stay with the parent test module and are used via
//! `super::` — descendant modules see ancestors' private items, so no
//! visibility bumps are needed.

use super::super::*;
use super::{make_config, user_message};

/// (#1055) Request emission is generic serde over `ContentBlock`:
/// a captured Anthropic signature must ride the request JSON when
/// present and leave no field behind when absent.
#[test]
fn thinking_signature_rides_request_json_when_present_and_omitted_when_absent() {
    let config = make_config();
    let make = |signature: Option<String>| {
        vec![
            user_message("work on it"),
            Message {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now().to_rfc3339(),
                content: MessageContent::Assistant {
                    message: crate::models::message::ApiAssistantMessage {
                        role: "assistant".to_string(),
                        content: vec![ContentBlock::Thinking {
                            thinking: "plan".to_string(),
                            reasoning_details: None,
                            signature,
                        }],
                        stop_reason: Some("end_turn".to_string()),
                        usage: None,
                    },
                    cost_usd: 0.0,
                    duration_ms: 0,
                },
            },
            user_message("continue"),
        ]
    };

    let signed = build_api_request(&make(Some("sig-abc".to_string())), &config);
    assert!(
        signed.messages.iter().any(|m| {
            m.get("content")
                .and_then(|c| c.as_array())
                .is_some_and(|blocks| {
                    blocks
                        .iter()
                        .any(|b| b.get("signature").and_then(|s| s.as_str()) == Some("sig-abc"))
                })
        }),
        "signature must reach the wire request: {:?}",
        signed.messages
    );

    let unsigned = build_api_request(&make(None), &config);
    assert!(
        !serde_json::to_string(&unsigned.messages)
            .unwrap()
            .contains("signature"),
        "absent signature must leave no field: {:?}",
        unsigned.messages
    );
}

/// (#1139) A signed thinking block with omitted display text
/// (empty `thinking`, no `reasoning_details`, signature present)
/// is still content (#1055): Anthropic expects the empty block
/// echoed back with its signature, so the turn must survive
/// request building instead of being skipped as no-content.
#[test]
fn signature_only_thinking_turn_survives_request_building() {
    let config = make_config();
    let messages = vec![
        user_message("work on it"),
        Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            content: MessageContent::Assistant {
                message: crate::models::message::ApiAssistantMessage {
                    role: "assistant".to_string(),
                    content: vec![ContentBlock::Thinking {
                        thinking: String::new(),
                        reasoning_details: None,
                        signature: Some("sig-omitted-display".to_string()),
                    }],
                    stop_reason: Some("end_turn".to_string()),
                    usage: None,
                },
                cost_usd: 0.0,
                duration_ms: 0,
            },
        },
        user_message("continue"),
    ];

    let request = build_api_request(&messages, &config);

    assert_eq!(
        request.messages.len(),
        3,
        "signed empty thinking turn must not be skipped as no-content: {:?}",
        request.messages
    );
    assert!(
        request.messages.iter().any(|m| {
            m.get("role").and_then(|r| r.as_str()) == Some("assistant")
                && m.get("content")
                    .and_then(|c| c.as_array())
                    .is_some_and(|blocks| {
                        blocks.iter().any(|b| {
                            b.get("type").and_then(|t| t.as_str()) == Some("thinking")
                                && b.get("signature").and_then(|s| s.as_str())
                                    == Some("sig-omitted-display")
                        })
                    })
        }),
        "signature-only thinking block must reach the wire request: {:?}",
        request.messages
    );
}
