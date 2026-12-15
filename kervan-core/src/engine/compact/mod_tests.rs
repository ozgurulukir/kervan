use super::*;
use crate::models::message::ApiUserMessage;

fn plain_user(text: &str) -> Message {
    Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        content: MessageContent::User {
            message: ApiUserMessage {
                role: "user".to_string(),
                content: Value::String(text.to_string()),
            },
            is_meta: false,
            tool_use_result: None,
        },
    }
}

#[test]
fn token_aware_split_always_retains_a_suffix() {
    let messages: Vec<Message> = (0..6).map(|i| plain_user(&format!("m{i}"))).collect();
    let split = token_aware_compact_split(&messages, DEFAULT_KEEP_RECENT, false);
    assert!(split < messages.len());
    assert!(split > 0);
}

#[test]
fn over_budget_split_leaves_no_old_messages_on_tiny_history() {
    let messages = vec![plain_user("only")];
    let split = token_aware_compact_split(&messages, DEFAULT_KEEP_RECENT, true);
    assert_eq!(split, 0);
}
