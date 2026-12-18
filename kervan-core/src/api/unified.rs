use futures::stream::Stream;
/// Unified API client that wraps either Anthropic or OpenAI client.
/// Provides the same `create_message_stream` interface regardless of backend.
use std::pin::Pin;
use std::task::{Context, Poll};

use super::anthropic_client::{AnthropicClient, SseStream};
use super::openai_client::{OpenAiClient, OpenAiSseStream};
use super::protocol::{ApiClientConfig, ApiError, ApiStreamEvent, CreateMessageRequest};
use crate::mesh::wire_scrubber::WireScrubber;

/// Unified stream that wraps either Anthropic SseStream or OpenAI stream.
pub enum UnifiedStream {
    Anthropic(SseStream),
    OpenAi(OpenAiSseStream),
}

impl Stream for UnifiedStream {
    type Item = Result<ApiStreamEvent, ApiError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        // SAFETY: we never move the inner stream
        unsafe {
            match self.get_unchecked_mut() {
                UnifiedStream::Anthropic(s) => Pin::new_unchecked(s).poll_next(cx),
                UnifiedStream::OpenAi(s) => Pin::new_unchecked(s).poll_next(cx),
            }
        }
    }
}

/// Unified API client.
pub enum UnifiedClient {
    Anthropic(AnthropicClient),
    OpenAi(OpenAiClient),
}

impl UnifiedClient {
    pub fn new_anthropic(config: ApiClientConfig) -> Self {
        Self::Anthropic(AnthropicClient::new(config))
    }

    pub fn new_openai(config: ApiClientConfig) -> Self {
        Self::OpenAi(OpenAiClient::new(config))
    }

    /// Install the daemon's secret-aware scrubber on the active adapter so a
    /// configured exact secret echoed in a provider 4xx body cannot reach
    /// `ApiError`, IPC events or gateway rendering (#1220).
    pub fn with_scrubber(self, scrubber: WireScrubber) -> Self {
        match self {
            Self::Anthropic(c) => Self::Anthropic(c.with_scrubber(scrubber)),
            Self::OpenAi(c) => Self::OpenAi(c.with_scrubber(scrubber)),
        }
    }

    /// Pre-warm the TLS connection pool for the active backend.
    pub async fn prewarm(&self) {
        match self {
            Self::Anthropic(c) => c.prewarm().await,
            Self::OpenAi(c) => c.prewarm().await,
        }
    }

    pub async fn create_message_stream(
        &self,
        request: CreateMessageRequest,
    ) -> Result<UnifiedStream, ApiError> {
        match self {
            Self::Anthropic(c) => {
                let stream = c.create_message_stream(request).await?;
                Ok(UnifiedStream::Anthropic(stream))
            }
            Self::OpenAi(c) => {
                let stream = c.create_message_stream(request).await?;
                Ok(UnifiedStream::OpenAi(stream))
            }
        }
    }
}
