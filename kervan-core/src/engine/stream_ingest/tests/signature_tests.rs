//! (#1055, #1139) Signature cap pins for ingest: the
//! `content_block_start` seed cap and the `signature_delta` cap
//! (`MAX_SIGNATURE_CHARS`, literal-pinned at 16_384 by #1139).
//! Sibling of `tests` (nested `#[cfg(test)]` mod, the health_tests
//! shape) so the moved tests leave `stream_ingest.rs` under its
//! file-length cap; helpers (`make_test_config`, `sse`,
//! `anthropic_stream`) stay with the parent test module and are used
//! via `super::` — descendant modules see ancestors' private items,
//! so no visibility bumps are needed.

use super::super::*;
use super::{anthropic_stream, make_test_config, sse};

/// (#1055) A `content_block_start` seed signature must be bounded
/// by the same cap as `signature_delta`: oversized seeds truncate
/// to `MAX_SIGNATURE_CHARS`, a normal seed survives verbatim, and
/// an empty seed stays `None` (the empty-filter is preserved).
#[tokio::test]
async fn signature_seed_is_capped_and_normal_seed_preserved() {
    let oversized = "a".repeat(MAX_SIGNATURE_CHARS + 100);
    let frames = [
        sse(
            r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
        ),
        sse(&format!(
            r#"{{"type":"content_block_start","index":0,"content_block":{{"type":"thinking","thinking":"","signature":"{oversized}"}}}}"#
        )),
        sse(
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"plan-a"}}"#,
        ),
        sse(r#"{"type":"content_block_stop","index":0}"#),
        sse(
            r#"{"type":"content_block_start","index":1,"content_block":{"type":"thinking","thinking":"","signature":"sig-seed"}}"#,
        ),
        sse(
            r#"{"type":"content_block_delta","index":1,"delta":{"type":"thinking_delta","thinking":"plan-b"}}"#,
        ),
        sse(r#"{"type":"content_block_stop","index":1}"#),
        sse(
            r#"{"type":"content_block_start","index":2,"content_block":{"type":"thinking","thinking":"","signature":""}}"#,
        ),
        sse(
            r#"{"type":"content_block_delta","index":2,"delta":{"type":"thinking_delta","thinking":"plan-c"}}"#,
        ),
        sse(r#"{"type":"content_block_stop","index":2}"#),
        sse(r#"{"type":"message_stop"}"#),
    ];
    let (tx, _rx) = mpsc::channel(16);
    let mut messages: Vec<Message> = Vec::new();
    let config = make_test_config();
    let mut usage = Usage {
        input_tokens: 0,
        output_tokens: 0,
        cache_creation_input_tokens: None,
        cache_read_input_tokens: None,
    };
    let mut cost = CostTracker::new();

    let mut timing = StreamTiming::start(std::time::Instant::now());
    let result = ingest_stream_events(
        anthropic_stream(&frames),
        &mut messages,
        &tx,
        &config,
        &mut usage,
        &mut cost,
        1,
        std::time::Instant::now(),
        &mut timing,
    )
    .await;

    match result {
        StreamIngest::Continue(turn) => {
            assert_eq!(turn.content_blocks.len(), 3);
            let signatures: Vec<Option<String>> = turn
                .content_blocks
                .iter()
                .map(|b| match b {
                    ContentBlock::Thinking { signature, .. } => signature.clone(),
                    other => panic!("expected thinking block, got {other:?}"),
                })
                .collect();
            let capped = signatures[0].as_deref().expect("oversized seed kept");
            assert_eq!(
                capped.chars().count(),
                16_384,
                "oversized seed must truncate at the ingest cap (#1139 literal pin)"
            );
            assert!(capped.chars().all(|c| c == 'a'));
            assert_eq!(
                signatures[1].as_deref(),
                Some("sig-seed"),
                "normal seed survives verbatim"
            );
            assert_eq!(signatures[2], None, "empty seed stays None");
        }
        StreamIngest::RetryableError(_) => panic!("expected Continue, got RetryableError"),
        StreamIngest::Aborted => panic!("expected Continue, got Aborted"),
        StreamIngest::Fatal(_) => panic!("expected Continue, got Fatal"),
        StreamIngest::Timeout { .. } => panic!("unexpected timeout"),
    }
}

/// (#1139) An oversized `signature_delta` must be bounded by the
/// same cap as the `content_block_start` seed (#1055): ingest
/// truncates to `MAX_SIGNATURE_CHARS`, so an unbounded provider
/// stream cannot grow the persisted block without limit.
#[tokio::test]
async fn oversized_signature_delta_is_capped() {
    // #1139: oversized input and expected length are literals, NOT
    // derived from MAX_SIGNATURE_CHARS — a test built from the
    // constant cannot catch the constant being raised/removed.
    let oversized = "a".repeat(16_384 + 100);
    let frames = [
        sse(
            r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
        ),
        sse(
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}"#,
        ),
        sse(
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"plan"}}"#,
        ),
        sse(&format!(
            r#"{{"type":"content_block_delta","index":0,"delta":{{"type":"signature_delta","signature":"{oversized}"}}}}"#
        )),
        sse(r#"{"type":"content_block_stop","index":0}"#),
        sse(r#"{"type":"message_stop"}"#),
    ];
    let (tx, _rx) = mpsc::channel(16);
    let mut messages: Vec<Message> = Vec::new();
    let config = make_test_config();
    let mut usage = Usage {
        input_tokens: 0,
        output_tokens: 0,
        cache_creation_input_tokens: None,
        cache_read_input_tokens: None,
    };
    let mut cost = CostTracker::new();

    let mut timing = StreamTiming::start(std::time::Instant::now());
    let result = ingest_stream_events(
        anthropic_stream(&frames),
        &mut messages,
        &tx,
        &config,
        &mut usage,
        &mut cost,
        1,
        std::time::Instant::now(),
        &mut timing,
    )
    .await;

    match result {
        StreamIngest::Continue(turn) => {
            assert_eq!(turn.content_blocks.len(), 1);
            match &turn.content_blocks[0] {
                ContentBlock::Thinking {
                    thinking,
                    signature,
                    ..
                } => {
                    assert_eq!(thinking, "plan");
                    let capped = signature.as_deref().expect("oversized delta kept");
                    assert_eq!(
                        capped.chars().count(),
                        16_384,
                        "oversized signature_delta must truncate at the ingest cap (#1139 literal pin)"
                    );
                    assert!(capped.chars().all(|c| c == 'a'));
                }
                other => panic!("expected thinking block, got {other:?}"),
            }
        }
        StreamIngest::RetryableError(_) => panic!("expected Continue, got RetryableError"),
        StreamIngest::Aborted => panic!("expected Continue, got Aborted"),
        StreamIngest::Fatal(_) => panic!("expected Continue, got Fatal"),
        StreamIngest::Timeout { .. } => panic!("unexpected timeout"),
    }
}
