use std::sync::Arc;

pub use mentra_provider::AnthropicRequestOptions;
pub use mentra_provider::AuthScheme;
pub use mentra_provider::BuiltinProvider;
pub use mentra_provider::CompactionInputItem;
pub use mentra_provider::CompactionRequest;
pub use mentra_provider::CompactionResponse;
pub use mentra_provider::ContentBlock;
pub use mentra_provider::ContentBlockDelta;
pub use mentra_provider::ContentBlockStart;
pub use mentra_provider::EmbeddingData;
pub use mentra_provider::EmbeddingModelInfo;
pub use mentra_provider::EmbeddingProvider;
pub use mentra_provider::EmbeddingRequest;
pub use mentra_provider::EmbeddingResponse;
pub use mentra_provider::EmbeddingUsage;
pub use mentra_provider::GeminiRequestOptions;
pub use mentra_provider::ImageSource;
pub use mentra_provider::MemorySummarizeOutput;
pub use mentra_provider::MemorySummarizeRequest;
pub use mentra_provider::MemorySummarizeResponse;
pub use mentra_provider::Message;
pub use mentra_provider::ModelInfo;
pub use mentra_provider::ModelSelector;
pub use mentra_provider::OpenAIRequestOptions;
pub use mentra_provider::ProviderCapabilities;
pub use mentra_provider::ProviderCredentials;
pub use mentra_provider::ProviderDefinition;
pub use mentra_provider::ProviderDescriptor;
pub use mentra_provider::ProviderError;
pub use mentra_provider::ProviderEvent;
pub use mentra_provider::ProviderEventStream;
pub use mentra_provider::ProviderId;
pub use mentra_provider::ProviderRequestOptions;
pub use mentra_provider::RawMemory;
pub use mentra_provider::RawMemoryMetadata;
pub use mentra_provider::ReasoningEffort;
pub use mentra_provider::ReasoningFormat;
pub use mentra_provider::ReasoningOptions;
pub use mentra_provider::ReasoningProvenance;
pub use mentra_provider::Request;
pub use mentra_provider::RequestFields;
pub use mentra_provider::Response;
pub use mentra_provider::ResponsesRequestOptions;
pub use mentra_provider::ResponsesStateMode;
pub use mentra_provider::ResponsesTransport;
pub use mentra_provider::Role;
pub use mentra_provider::StatusCode;
pub use mentra_provider::TokenUsage;
pub use mentra_provider::ToolChoice;
pub use mentra_provider::ToolSearchMode;
pub use mentra_provider::WireApi;
pub use mentra_provider::collect_response_from_stream;
pub use mentra_provider::provider_event_stream_from_response;

pub use mentra_provider::{Provider, ProviderSession, ProviderSessionScope};

pub use mentra_provider::ProviderRegistry;
#[cfg(feature = "http-providers")]
pub use mentra_provider::presets::{
    anthropic, gemini, lmstudio, ollama, openai, openai_compatible, openrouter,
};

/// Every agent gets an independent response chain with the same identity.
pub(crate) fn conversation_scoped(
    provider: Arc<dyn Provider>,
) -> Result<Arc<dyn Provider>, crate::error::RuntimeError> {
    ProviderSessionScope::for_conversation(provider)
        .map_err(crate::error::RuntimeError::FailedToCreateProviderSessionScope)
}

/// Per-runtime overrides shared by inference and compaction. Settle once
/// before any retry so an impossible transport never reaches the adapter.
#[derive(Default, Clone, Copy)]
pub(crate) struct RequestDefaults {
    pub transport: Option<ResponsesTransport>,
    pub state_mode: Option<ResponsesStateMode>,
}

impl RequestDefaults {
    pub fn resolve(
        self,
        provider: &dyn Provider,
        base: &ProviderRequestOptions,
    ) -> Result<ProviderRequestOptions, crate::error::RuntimeError> {
        let mut options = base.clone();
        if let Some(transport) = self.transport {
            options.responses.transport = transport;
        }
        if let Some(mode) = self.state_mode {
            options.responses.state_mode = mode;
        }
        if options.responses.transport == ResponsesTransport::WebSocket
            && !provider.capabilities().supports_websockets
        {
            let descriptor = provider.descriptor();
            let name = descriptor
                .display_name
                .unwrap_or_else(|| descriptor.id.as_str().to_string());
            return Err(crate::error::RuntimeError::OperationDenied(format!(
                "provider '{name}' does not serve the Responses websocket transport. Select ResponsesTransport::HttpSse or register a provider that supports WebSocket"
            )));
        }
        Ok(options)
    }
}

#[cfg(test)]
mod conversation_scope_tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use async_trait::async_trait;

    use super::{
        BuiltinProvider, ModelInfo, Provider, ProviderDescriptor, ProviderError,
        ProviderEventStream, ProviderSessionScope, Request, conversation_scoped,
    };

    /// Mints a scope and counts how many it was asked for, so a call site that
    /// stopped asking shows up as a count that never moves.
    struct Minting(Arc<AtomicUsize>);

    #[async_trait]
    impl Provider for Minting {
        fn descriptor(&self) -> ProviderDescriptor {
            ProviderDescriptor::new(BuiltinProvider::OpenAI)
        }

        fn fresh_conversation_scope(&self) -> Result<ProviderSessionScope, ProviderError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(ProviderSessionScope::new(Minting(Arc::clone(&self.0))))
        }

        async fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
            Ok(Vec::new())
        }

        async fn stream(
            &self,
            _request: Request<'_>,
        ) -> Result<ProviderEventStream, ProviderError> {
            unreachable!("no turn is run in these tests")
        }
    }

    /// The default: holds no per-conversation state and says so.
    struct Declining;

    #[async_trait]
    impl Provider for Declining {
        fn descriptor(&self) -> ProviderDescriptor {
            ProviderDescriptor::new(BuiltinProvider::OpenAI)
        }

        async fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
            Ok(Vec::new())
        }

        async fn stream(
            &self,
            _request: Request<'_>,
        ) -> Result<ProviderEventStream, ProviderError> {
            unreachable!("no turn is run in these tests")
        }
    }

    #[test]
    fn a_provider_that_mints_gets_a_new_scope_each_time() {
        let minted = Arc::new(AtomicUsize::new(0));
        let shared: Arc<dyn Provider> = Arc::new(Minting(Arc::clone(&minted)));

        let first = conversation_scoped(Arc::clone(&shared)).unwrap();
        let second = conversation_scoped(Arc::clone(&shared)).unwrap();

        assert_eq!(minted.load(Ordering::SeqCst), 2);
        assert!(!Arc::ptr_eq(&first, &shared));
        assert!(!Arc::ptr_eq(&first, &second));
    }

    #[test]
    fn a_provider_that_declines_keeps_the_scope_it_was_handed() {
        let shared: Arc<dyn Provider> = Arc::new(Declining);

        let scoped = conversation_scoped(Arc::clone(&shared)).unwrap();

        // Not an error path: a provider that does not chain has nothing to
        // separate, and wrapping it would allocate for nothing.
        assert!(Arc::ptr_eq(&scoped, &shared));
    }
}
