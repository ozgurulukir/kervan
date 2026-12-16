//! Usage accounting for stream ingest (#640): `message_start` seeds and
//! cumulative `message_delta` samples, applied without double-counting.

use serde_json::Value;

use crate::engine::cost_tracker::CostTracker;
use crate::engine::tool_loop::accumulate_usage;
use crate::models::message::Usage;

/// Apply one `message_delta` usage sample (#640): its output_tokens is
/// cumulative for the current message, so only the portion past
/// `*message_output_counted` is recorded; input-side fields are added as
/// reported. Cost accumulates from the same effective numbers.
pub(super) fn record_delta_usage(
    total_usage: &mut Usage,
    usage: &Value,
    message_output_counted: &mut u64,
    cost_tracker: &mut CostTracker,
    model: &str,
) {
    let cumulative_output = usage
        .get("output_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let incremental_output = cumulative_output.saturating_sub(*message_output_counted);
    *message_output_counted = (*message_output_counted).max(cumulative_output);
    let mut effective = usage.clone();
    if let Some(obj) = effective.as_object_mut() {
        obj.insert(
            "output_tokens".to_string(),
            serde_json::json!(incremental_output),
        );
    }
    accumulate_usage(total_usage, &effective);
    cost_tracker.accumulate(
        &Usage {
            input_tokens: effective
                .get("input_tokens")
                .and_then(|v| v.as_u64())
                .unwrap_or(0),
            output_tokens: incremental_output,
            cache_creation_input_tokens: effective
                .get("cache_creation_input_tokens")
                .and_then(|v| v.as_u64()),
            cache_read_input_tokens: effective
                .get("cache_read_input_tokens")
                .and_then(|v| v.as_u64()),
        },
        model,
    );
}

/// Apply the `message_start` usage seed (#640): input-side counts are
/// authoritative for the message; the tiny output seed is superseded by the
/// final cumulative delta, so it is recorded as zero instead of stacking on
/// top of the real total. Returns the reported input tokens for
/// token-counter calibration, or `None` when the message carries no usage.
pub(super) fn record_start_usage(
    total_usage: &mut Usage,
    message: &Value,
    cost_tracker: &mut CostTracker,
    model: &str,
) -> Option<u64> {
    let usage_val = message.get("usage")?;
    let mut seed = usage_val.clone();
    if let Some(obj) = seed.as_object_mut() {
        obj.insert("output_tokens".to_string(), serde_json::json!(0));
    }
    accumulate_usage(total_usage, &seed);
    let input = seed
        .get("input_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    cost_tracker.accumulate(
        &Usage {
            input_tokens: input,
            output_tokens: 0,
            cache_creation_input_tokens: seed
                .get("cache_creation_input_tokens")
                .and_then(|v| v.as_u64()),
            cache_read_input_tokens: seed.get("cache_read_input_tokens").and_then(|v| v.as_u64()),
        },
        model,
    );
    Some(input)
}
