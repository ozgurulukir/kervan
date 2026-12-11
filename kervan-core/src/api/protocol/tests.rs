use super::*;

// --- ApiStreamEvent deserialization tests ---

#[test]
fn test_deserialize_message_start() {
    let json = r#"{"type":"message_start","message":{"id":"msg_123","role":"assistant"}}"#;
    let event: ApiStreamEvent = serde_json::from_str(json).unwrap();
    match event {
        ApiStreamEvent::MessageStart { message } => {
            assert_eq!(message["id"], "msg_123");
            assert_eq!(message["role"], "assistant");
        }
        _ => panic!("Expected MessageStart"),
    }
}

#[test]
fn test_deserialize_content_block_start() {
    let json =
        r#"{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#;
    let event: ApiStreamEvent = serde_json::from_str(json).unwrap();
    match event {
        ApiStreamEvent::ContentBlockStart {
            index,
            content_block,
        } => {
            assert_eq!(index, 0);
            assert_eq!(content_block["type"], "text");
        }
        _ => panic!("Expected ContentBlockStart"),
    }
}

#[test]
fn test_deserialize_content_block_delta() {
    let json =
        r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hello"}}"#;
    let event: ApiStreamEvent = serde_json::from_str(json).unwrap();
    match event {
        ApiStreamEvent::ContentBlockDelta { index, delta } => {
            assert_eq!(index, 0);
            assert_eq!(delta["text"], "Hello");
        }
        _ => panic!("Expected ContentBlockDelta"),
    }
}

#[test]
fn test_deserialize_content_block_stop() {
    let json = r#"{"type":"content_block_stop","index":0}"#;
    let event: ApiStreamEvent = serde_json::from_str(json).unwrap();
    match event {
        ApiStreamEvent::ContentBlockStop { index } => {
            assert_eq!(index, 0);
        }
        _ => panic!("Expected ContentBlockStop"),
    }
}

#[test]
fn test_deserialize_message_delta() {
    let json = r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":15}}"#;
    let event: ApiStreamEvent = serde_json::from_str(json).unwrap();
    match event {
        ApiStreamEvent::MessageDelta { delta, usage } => {
            assert_eq!(delta["stop_reason"], "end_turn");
            assert_eq!(usage["output_tokens"], 15);
        }
        _ => panic!("Expected MessageDelta"),
    }
}

#[test]
fn test_deserialize_message_stop() {
    let json = r#"{"type":"message_stop"}"#;
    let event: ApiStreamEvent = serde_json::from_str(json).unwrap();
    assert!(matches!(event, ApiStreamEvent::MessageStop));
}

#[test]
fn test_deserialize_ping() {
    let json = r#"{"type":"ping"}"#;
    let event: ApiStreamEvent = serde_json::from_str(json).unwrap();
    assert!(matches!(event, ApiStreamEvent::Ping));
}

#[test]
fn test_deserialize_error_event() {
    let json = r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#;
    let event: ApiStreamEvent = serde_json::from_str(json).unwrap();
    match event {
        ApiStreamEvent::Error { error } => {
            assert_eq!(error.error_type, "overloaded_error");
            assert_eq!(error.message, "Overloaded");
        }
        _ => panic!("Expected Error"),
    }
}

// --- Retry classification tests ---

#[test]
fn test_is_retryable_rate_limited() {
    let err = ApiError::RateLimited;
    assert!(err.is_retryable());
    assert!(is_retryable(&err));
}

#[test]
fn test_is_retryable_server_error() {
    let err = ApiError::ServerError { status: 500 };
    assert!(err.is_retryable());
    assert!(is_retryable(&err));

    let err = ApiError::ServerError { status: 503 };
    assert!(err.is_retryable());
}

#[test]
fn test_not_retryable_auth_error() {
    let err = ApiError::AuthError;
    assert!(!err.is_retryable());
    assert!(!is_retryable(&err));
}

#[test]
fn test_not_retryable_bad_request() {
    let err = ApiError::BadRequest {
        message: "invalid model".to_string(),
    };
    assert!(!err.is_retryable());
    assert!(!is_retryable(&err));
}

#[test]
fn test_not_retryable_parse_error() {
    let err = ApiError::ParseError("bad json".to_string());
    assert!(!err.is_retryable());
    assert!(!is_retryable(&err));
}

#[test]
fn test_not_retryable_network_error() {
    let err = ApiError::NetworkError("connection refused".to_string());
    assert!(!err.is_retryable());
    assert!(!is_retryable(&err));
}

#[test]
fn test_not_retryable_http_error() {
    let err = ApiError::HttpError {
        status: 403,
        message: "Forbidden".to_string(),
    };
    assert!(!err.is_retryable());
    assert!(!is_retryable(&err));
}

#[test]
fn test_is_auth_error() {
    let auth_err = ApiError::AuthError;
    assert!(auth_err.is_auth_error());
    assert!(is_auth_error(&auth_err));
}

#[test]
fn test_is_not_auth_error() {
    let errors = vec![
        ApiError::HttpError {
            status: 403,
            message: "Forbidden".to_string(),
        },
        ApiError::NetworkError("timeout".to_string()),
        ApiError::ParseError("invalid json".to_string()),
        ApiError::RateLimited,
        ApiError::ServerError { status: 500 },
        ApiError::BadRequest {
            message: "bad request".to_string(),
        },
    ];

    for err in errors {
        assert!(
            !err.is_auth_error(),
            "Expected is_auth_error to be false for {:?}",
            err
        );
        assert!(
            !is_auth_error(&err),
            "Expected is_auth_error standalone helper to be false for {:?}",
            err
        );
    }
}

// --- CreateMessageRequest serialization tests ---

#[test]
fn test_create_message_request_serialization() {
    let request = CreateMessageRequest {
        model: "claude-sonnet-4-20250514".to_string(),
        messages: vec![serde_json::json!({"role": "user", "content": "Hello"})],
        system: None,
        tools: None,
        max_tokens: 4096,
        stream: true,
        thinking: None,
        metadata: None,
        session_id: None,
    };
    let json = serde_json::to_value(&request).unwrap();
    assert_eq!(json["model"], "claude-sonnet-4-20250514");
    assert_eq!(json["max_tokens"], 4096);
    assert_eq!(json["stream"], true);
    // Optional None fields should be absent
    assert!(json.get("system").is_none());
    assert!(json.get("tools").is_none());
    assert!(json.get("thinking").is_none());
    assert!(json.get("metadata").is_none());
}

#[test]
fn test_create_message_request_with_all_fields() {
    let request = CreateMessageRequest {
        model: "claude-sonnet-4-20250514".to_string(),
        messages: vec![serde_json::json!({"role": "user", "content": "Hello"})],
        system: Some(vec![
            serde_json::json!({"type": "text", "text": "You are helpful."}),
        ]),
        tools: Some(vec![
            serde_json::json!({"name": "bash", "description": "Run bash"}),
        ]),
        max_tokens: 8192,
        stream: true,
        thinking: Some(serde_json::json!({"type": "enabled", "budget_tokens": 1024})),
        metadata: Some(serde_json::json!({"user_id": "test"})),
        session_id: Some("test-session".to_string()),
    };
    let json = serde_json::to_value(&request).unwrap();
    assert!(json.get("system").is_some());
    assert!(json.get("tools").is_some());
    assert!(json.get("thinking").is_some());
    assert!(json.get("metadata").is_some());
    // The routing session id is header-only and must never enter the body.
    assert!(json.get("session_id").is_none());
}

// --- ApiErrorDetail tests ---

#[test]
fn test_api_error_detail_deserialization() {
    let json = r#"{"type":"overloaded_error","message":"The API is overloaded"}"#;
    let detail: ApiErrorDetail = serde_json::from_str(json).unwrap();
    assert_eq!(detail.error_type, "overloaded_error");
    assert_eq!(detail.message, "The API is overloaded");
}

// --- ApiError Display tests ---

#[test]
fn test_api_error_display() {
    assert_eq!(format!("{}", ApiError::AuthError), "Auth error (401)");
    assert_eq!(format!("{}", ApiError::RateLimited), "Rate limited (429)");
    assert_eq!(
        format!("{}", ApiError::ServerError { status: 503 }),
        "Server error (503)"
    );
    assert_eq!(
        format!(
            "{}",
            ApiError::BadRequest {
                message: "invalid".to_string()
            }
        ),
        "Bad request (400): invalid"
    );
}
