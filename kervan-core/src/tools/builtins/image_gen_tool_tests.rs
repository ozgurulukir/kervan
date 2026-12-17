#[cfg(test)]
mod tests {
    use super::super::image_gen_tool::{base64_encode_bytes, ImageGenTool};
    use super::super::image_support::IMAGE_RESULT_MAX_CHARS;
    use crate::tools::trait_def::{ProgressSender, Tool, ToolContext, ToolError};
    use serde_json::json;
    use std::sync::Arc;

    struct DummyProgress;
    #[async_trait::async_trait]
    impl ProgressSender for DummyProgress {
        async fn send_progress(&self, _tool_use_id: &str, _data: serde_json::Value) {}
    }

    fn make_context() -> ToolContext {
        let (_tx, rx) = tokio::sync::watch::channel(false);
        ToolContext {
            cwd: std::path::PathBuf::from("/tmp"),
            model: "test".to_string(),
            abort_signal: Arc::new(rx),
            file_cache: None,
            tool_result_store: None,
            context_window: 200_000,
            auto_compact_threshold_ratio: 0.7,
            locality: Default::default(),
            caller_node_urn: None,
        }
    }

    #[test]
    fn test_image_gen_tool_properties() {
        let tool = ImageGenTool::new();
        assert_eq!(tool.name(), "ImageGenerator");
        assert_eq!(tool.aliases(), vec!["GenerateImage", "CreateImage"]);
        assert!(!tool.is_read_only(&json!({})));
        // Stateless HTTP calls are safe to parallelize (#1194), and the cap
        // is the real executor-enforced one, not an inert 10M literal.
        assert!(tool.is_concurrency_safe(&json!({})));
        assert_eq!(tool.max_result_size_chars(), IMAGE_RESULT_MAX_CHARS);
        assert!(!tool.prompt().is_empty());

        let schema = tool.input_schema();
        assert_eq!(schema.schema_type, "object");
        assert_eq!(schema.required, Some(vec!["prompt".to_string()]));
        let props = schema.properties.expect("properties present");
        assert!(props.get("prompt").is_some());
        assert!(props.get("size").is_some());
    }

    #[test]
    fn test_base64_encode_rfc4648_vectors() {
        assert_eq!(base64_encode_bytes(b""), "");
        assert_eq!(base64_encode_bytes(b"f"), "Zg==");
        assert_eq!(base64_encode_bytes(b"fo"), "Zm8=");
        assert_eq!(base64_encode_bytes(b"foo"), "Zm9v");
        assert_eq!(base64_encode_bytes(b"foob"), "Zm9vYg==");
        assert_eq!(base64_encode_bytes(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64_encode_bytes(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn test_base64_encode_binary_png_magic() {
        let png_magic = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
        let encoded = base64_encode_bytes(&png_magic);
        assert_eq!(encoded, "iVBORw0KGgo=");
    }

    #[tokio::test]
    async fn test_image_gen_missing_prompt() {
        let ctx = make_context();
        let progress = DummyProgress;

        // Even if an API key is available via env or config, missing "prompt" fails early.
        let tool_with_key = ImageGenTool::with_config(Some(crate::config::ImageConfig {
            api_key: Some("dummy-key".to_string()),
            base_url: None,
            model: None,
            timeout_secs: None,
        }));
        let err = tool_with_key
            .call(json!({}), &ctx, &progress)
            .await
            .expect_err("should fail on missing prompt");

        match err {
            ToolError::ExecutionFailed(msg) => {
                assert!(
                    msg.contains("prompt"),
                    "Error message should mention prompt: {}",
                    msg
                );
            }
            other => panic!("Unexpected error type: {:?}", other),
        }
    }

    /// #1194: the image-edit HTTP call is stateless and its result cap must
    /// match the executor-enforced budget (an inert literal would not).
    #[test]
    fn image_edit_tool_declares_concurrency_and_result_cap() {
        use super::super::image_edit_tool::ImageEditTool;
        let tool = ImageEditTool::new();
        assert_eq!(tool.name(), "ImageEditor");
        assert!(!tool.is_read_only(&json!({})));
        assert!(tool.is_concurrency_safe(&json!({})));
        assert_eq!(tool.max_result_size_chars(), IMAGE_RESULT_MAX_CHARS);
        assert!(!tool.prompt().is_empty());
    }
}
