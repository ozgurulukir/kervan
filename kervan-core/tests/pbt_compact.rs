//! PBT: Property 14 — Compact preserves recent messages
//!
//! **Validates: Requirement 7.2**
//!
//! For any message list, after compact, the most recent messages shall still
//! be present in the resulting list. The property now calls the REAL
//! `session_memory_compact` from `engine/compact/strategies.rs` rather than a
//! hand-written replica (issue #605).

use kervan_core::engine::compact::session_memory_compact;
use kervan_core::models::message::{
    ApiAssistantMessage, ApiUserMessage, ContentBlock, Message, MessageContent, SystemSubtype,
};
use proptest::prelude::*;
use serde_json::Value;

/// Strategy for generating a simple user message. Payloads are at least 30
/// chars so dropping even one old message outweighs the compact boundary
/// under the token-drop success check.
fn user_msg_strategy() -> impl Strategy<Value = Message> {
    "[a-zA-Z0-9 ]{30,60}".prop_map(|text| Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        content: MessageContent::User {
            message: ApiUserMessage {
                role: "user".to_string(),
                content: Value::String(text),
            },
            is_meta: false,
            tool_use_result: None,
        },
    })
}

/// Strategy for generating a simple assistant message.
fn assistant_msg_strategy() -> impl Strategy<Value = Message> {
    "[a-zA-Z0-9 ]{30,60}".prop_map(|text| Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        content: MessageContent::Assistant {
            message: ApiAssistantMessage {
                role: "assistant".to_string(),
                content: vec![ContentBlock::Text { text }],
                stop_reason: Some("end_turn".to_string()),
                usage: None,
            },
            cost_usd: 0.0,
            duration_ms: 0,
        },
    })
}

/// Strategy for generating a mixed message (user or assistant).
fn message_strategy() -> impl Strategy<Value = Message> {
    prop_oneof![user_msg_strategy(), assistant_msg_strategy(),]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(100))]

    /// Property 14: session-memory compact preserves the most recent messages
    /// behind a single CompactBoundary, and is a no-op for short histories.
    #[test]
    fn compact_preserves_recent_messages(
        messages in prop::collection::vec(message_strategy(), 0..30),
    ) {
        // `session_memory_compact` keeps the last 10 messages (KEEP_RECENT).
        const KEEP_RECENT: usize = 10;
        let original_uuids: Vec<String> = messages.iter().map(|m| m.uuid.clone()).collect();
        let mut compacted = messages.clone();

        let tokens_before = kervan_core::engine::query_engine::estimate_tokens(&compacted);
        let changed = session_memory_compact(&mut compacted, "S");
        let tokens_after = kervan_core::engine::query_engine::estimate_tokens(&compacted);

        if original_uuids.len() <= KEEP_RECENT {
            prop_assert!(!changed, "short history must not be compacted");
            prop_assert_eq!(
                compacted.iter().map(|m| m.uuid.clone()).collect::<Vec<_>>(),
                original_uuids,
                "short history unchanged"
            );
        } else {
            prop_assert!(changed, "long history must be compacted");
            prop_assert!(
                tokens_after < tokens_before,
                "successful compact must reduce estimated tokens"
            );
            prop_assert_eq!(compacted.len(), KEEP_RECENT + 1, "boundary + kept recent");

            match &compacted[0].content {
                MessageContent::System { subtype, .. } => prop_assert!(
                    matches!(subtype, SystemSubtype::CompactBoundary),
                    "first message must be CompactBoundary"
                ),
                _ => prop_assert!(false, "first message must be a System message"),
            }

            let expected_recent = &original_uuids[original_uuids.len() - KEEP_RECENT..];
            let actual_recent: Vec<String> = compacted.iter().skip(1).map(|m| m.uuid.clone()).collect();
            prop_assert_eq!(actual_recent, expected_recent, "recent UUIDs preserved");
        }
    }
}
