//! Wire-level DTOs for the MCP client and the mapping between MCP tool-call
//! results and the engine's `ToolResult` shape.

use serde_json::{json, Value};

/// One tool advertised by a server via `tools/list`.
#[derive(Clone, Debug, PartialEq)]
pub struct McpToolDef {
    /// ORIGINAL remote name — sent verbatim in `tools/call`.
    pub name: String,
    pub description: Option<String>,
    /// Raw MCP inputSchema object (passed through to the API untouched).
    pub input_schema: Value,
}

/// Parse a `tools/list` result. Entries without a string `name` are skipped
/// (lenient: a single malformed entry must not drop the whole catalog).
pub fn parse_tool_defs(result: &Value) -> Vec<McpToolDef> {
    let empty = Vec::new();
    let tools = result
        .get("tools")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    tools
        .iter()
        .filter_map(|t| {
            let name = t.get("name").and_then(Value::as_str)?.to_string();
            Some(McpToolDef {
                name,
                description: t
                    .get("description")
                    .and_then(Value::as_str)
                    .map(String::from),
                input_schema: t.get("inputSchema").cloned().unwrap_or_else(|| json!({})),
            })
        })
        .collect()
}

/// Outcome of a `tools/call` mapped into the engine's `ToolResult` payload.
#[derive(Clone, Debug)]
pub struct CallToolOutcome {
    pub data: Value,
    pub is_error: bool,
}

/// Byte cap on the *text* this module hands back to the conversation: the
/// concatenation of every text block used to enter it unbounded (#459
/// finding 4). Scoped to that string — a result that also carries non-text
/// content keeps its raw `content` array, so the payload can exceed the cap
/// (structured content is opaque and must not be dropped).
const MAX_MAPPED_TEXT_BYTES: usize = 512 * 1024;

/// Map a `tools/call` result to a `ToolResult` payload.
///
/// - `result.isError == true` → `is_error = true` (the call executed but the
///   server reports failure; the model can recover, so this stays a RESULT).
/// - Text-only content arrays collapse to a single string.
/// - Mixed content (images etc., which gateways render in MCP shape
///   `{type:"image",data,mimeType}`) keeps the full array alongside the text.
/// - Missing/empty content falls back to `structuredContent`, else empty text.
pub fn map_call_result(result: &Value) -> CallToolOutcome {
    let is_error = result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let content = result
        .get("content")
        .and_then(Value::as_array)
        .filter(|c| !c.is_empty());

    let data = match content {
        Some(items) => {
            let mut texts: Vec<&str> = Vec::new();
            let mut has_non_text = false;
            for item in items {
                if item.get("type").and_then(Value::as_str) == Some("text") {
                    texts.push(item.get("text").and_then(Value::as_str).unwrap_or(""));
                } else {
                    has_non_text = true;
                }
            }
            let mut joined = texts.join("\n");
            // Clamp the mapped text (#459 finding 4). The cap is in BYTES
            // (`str::len`), and the cut must be boundary-safe BEFORE
            // `truncate` runs: a server whose byte 512Ki lands mid-codepoint
            // used to abort the whole daemon (audit #665–#676, defect C).
            if joined.len() > MAX_MAPPED_TEXT_BYTES {
                crate::text_util::truncate_utf8_bytes(&mut joined, MAX_MAPPED_TEXT_BYTES);
                joined.push_str("\n[mcp: output truncated at ");
                joined.push_str(&MAX_MAPPED_TEXT_BYTES.to_string());
                joined.push_str(" bytes]");
            }
            if has_non_text {
                json!({ "text": joined, "content": items })
            } else {
                Value::String(joined)
            }
        }
        None => result
            .get("structuredContent")
            .cloned()
            .unwrap_or_else(|| Value::String(String::new())),
    };

    CallToolOutcome { data, is_error }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_skips_entries_without_name() {
        let result = json!({ "tools": [
            {"name": "good", "description": "d", "inputSchema": {"type": "object"}},
            {"description": "no name"},
        ]});
        let defs = parse_tool_defs(&result);
        assert_eq!(defs.len(), 1);
        assert_eq!(defs[0].name, "good");
        assert_eq!(defs[0].input_schema, json!({"type": "object"}));
    }

    #[test]
    fn parse_tolerates_missing_schema_and_description() {
        let defs = parse_tool_defs(&json!({ "tools": [{"name": "bare"}]}));
        assert_eq!(defs.len(), 1);
        assert_eq!(defs[0].input_schema, json!({}));
        assert!(defs[0].description.is_none());
    }

    #[test]
    fn text_only_content_collapses_to_string() {
        let outcome = map_call_result(&json!({
            "content": [
                {"type": "text", "text": "line1"},
                {"type": "text", "text": "line2"}
            ],
            "isError": false
        }));
        assert_eq!(outcome.data, json!("line1\nline2"));
        assert!(!outcome.is_error);
    }

    #[test]
    fn mixed_content_keeps_full_array() {
        let content = json!([
            {"type": "image", "data": "base64==", "mimeType": "image/png"},
            {"type": "text", "text": "caption"}
        ]);
        let outcome = map_call_result(&json!({ "content": content }));
        assert_eq!(outcome.data["text"], json!("caption"));
        assert_eq!(outcome.data["content"], content);
    }

    #[test]
    fn is_error_flag_is_honored() {
        let outcome = map_call_result(&json!({
            "content": [{"type": "text", "text": "boom"}],
            "isError": true
        }));
        assert!(outcome.is_error);
        assert_eq!(outcome.data, json!("boom"));
    }

    #[test]
    fn structured_content_used_when_content_missing() {
        let outcome = map_call_result(&json!({"structuredContent": {"key": "value"}}));
        assert_eq!(outcome.data, json!({"key": "value"}));
    }

    #[test]
    fn empty_result_maps_to_empty_string() {
        let outcome = map_call_result(&json!({}));
        assert_eq!(outcome.data, json!(""));
        assert!(!outcome.is_error);
    }
}

#[cfg(test)]
mod clamp_tests {
    use super::*;
    use serde_json::json;

    /// #459 finding 4: the mapped text of a tool result is clamped with an
    /// explicit truncation marker — the conversation cannot absorb an
    /// unbounded concatenation.
    #[test]
    fn mapped_text_is_clamped() {
        let big = "x".repeat(600 * 1024);
        let result = json!({
            "content": [{ "type": "text", "text": big }]
        });
        let outcome = map_call_result(&result);
        let text = serde_json::to_string(&outcome.data).unwrap();
        assert!(
            text.len() < 600 * 1024,
            "payload must be clamped, got {} bytes",
            text.len()
        );
        assert!(text.contains("output truncated"), "marker present");
    }

    /// Audit #665–#676 defect C: the clamp used to truncate to the byte cap FIRST and only then
    /// walk back to a char boundary. `String::truncate` asserts
    /// `is_char_boundary`, so a 512 KiB server payload whose byte 524288 fell
    /// inside a codepoint aborted the process (`panic = "abort"`).
    #[test]
    fn clamp_does_not_panic_when_cap_lands_mid_codepoint() {
        // 524287 ASCII bytes + one 2-byte char: byte cap 524288 is the second
        // byte of "é", i.e. mid-codepoint.
        let big = format!("{}é", "x".repeat(MAX_MAPPED_TEXT_BYTES - 1));
        assert_eq!(big.len(), MAX_MAPPED_TEXT_BYTES + 1);
        let outcome = map_call_result(&json!({
            "content": [{ "type": "text", "text": big }]
        }));

        let text = outcome.data.as_str().expect("text-only maps to a string");
        assert!(
            std::str::from_utf8(text.as_bytes()).is_ok(),
            "clamped text must stay valid UTF-8"
        );
        let trailer = format!("\n[mcp: output truncated at {MAX_MAPPED_TEXT_BYTES} bytes]");
        assert!(
            text.ends_with(&trailer),
            "trailer must state the unit it truncated in, got tail {:?}",
            &text[text.len().saturating_sub(40)..]
        );
        assert_eq!(
            text.len(),
            MAX_MAPPED_TEXT_BYTES - 1 + trailer.len(),
            "cut must land on the last whole char before the cap"
        );
        assert!(
            !text.contains('é'),
            "the split char is dropped, never kept by over-running the cap"
        );
    }
}
