use async_trait::async_trait;
use std::collections::HashMap;
use std::sync::Arc;

use crate::definition::ProviderDescriptor;
use crate::definition::ProviderId;
use crate::definition::{ProviderCapabilities, ProviderDefinition, WireApi};
use crate::error::ProviderError;
use crate::model::ModelInfo;
use crate::request::CompactionRequest;
use crate::request::MemorySummarizeRequest;
use crate::request::Request;
use crate::response::CompactionResponse;
use crate::response::MemorySummarizeResponse;
use crate::response::Response;
use crate::response::collect_response_from_stream;
use crate::stream::ProviderEventStream;

/// Transport-neutral session used to stream model responses.
#[async_trait]
pub trait ProviderSession: Send + Sync {
    async fn stream(&self, request: Request<'_>) -> Result<ProviderEventStream, ProviderError>;

    async fn send(&self, request: Request<'_>) -> Result<Response, ProviderError> {
        collect_response_from_stream(self.stream(request).await?).await
    }

    async fn compact(
        &self,
        _request: CompactionRequest<'_>,
    ) -> Result<CompactionResponse, ProviderError> {
        Err(ProviderError::UnsupportedCapability(
            "history_compaction".to_string(),
        ))
    }

    async fn summarize_memories(
        &self,
        _request: MemorySummarizeRequest<'_>,
    ) -> Result<MemorySummarizeResponse, ProviderError> {
        Err(ProviderError::UnsupportedCapability(
            "memory_summarization".to_string(),
        ))
    }
}

/// Transport-neutral provider registration interface.
#[async_trait]
pub trait Provider: Send + Sync {
    /// Erase an owned provider for storage or registration. Already shared
    /// providers and session scopes transfer the original allocation.
    fn into_shared(self) -> Arc<dyn Provider>
    where
        Self: Sized + 'static,
    {
        Arc::new(self)
    }

    /// Stable identity of this provider, including a custom one with
    /// no relationship to any built-in transport.
    fn descriptor(&self) -> ProviderDescriptor;

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities::default()
    }

    /// Descriptive configuration. Custom providers have no implied wire
    /// format, credentials or endpoint.
    fn definition(&self) -> ProviderDefinition {
        let descriptor = self.descriptor();
        ProviderDefinition {
            wire_api: WireApi::Custom,
            capabilities: self.capabilities(),
            ..ProviderDefinition::from_descriptor(descriptor)
        }
    }

    async fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError>;

    /// The common execution entry point. A provider can be implemented
    /// directly or use its own stateful session to serve a request.
    async fn stream(&self, request: Request<'_>) -> Result<ProviderEventStream, ProviderError>;

    /// Open an explicit lower-level session when the adapter supports it.
    /// Direct streaming providers do not have to allocate a session per call.
    async fn create_session(&self) -> Result<Box<dyn ProviderSession>, ProviderError> {
        Err(ProviderError::UnsupportedCapability(
            "provider_session".into(),
        ))
    }

    /// Returns the same configured provider with an independent session scope.
    ///
    /// Creating a scope is a synchronous, local operation: it must not open a
    /// connection or otherwise perform network I/O. Ordinary clones of the
    /// returned value share that one scope; calling this method again creates a
    /// different one. Implementations must preserve their provider definition,
    /// including its descriptor identity.
    ///
    /// Providers that do not define how to separate configuration from session
    /// state remain usable for one-shot runtimes and report this capability as
    /// unsupported.
    fn fresh_session_scope(&self) -> Result<ProviderSessionScope, ProviderError> {
        Err(ProviderError::UnsupportedCapability(
            "fresh_session_scope".to_string(),
        ))
    }

    /// Returns the same configured provider with an independent conversation,
    /// still sharing this one's transport.
    ///
    /// The narrower half of [`fresh_session_scope`](Self::fresh_session_scope),
    /// under the same rules: synchronous, local, descriptor identity preserved.
    /// What it separates is the state that answers questions about one
    /// exchange — where its chain is, which turn it was routed to. What it
    /// keeps is the state that describes the endpoint, including any cached
    /// connection, so a caller minting one scope per conversation does not
    /// also pay one handshake per conversation.
    ///
    /// Providers with nothing to separate report this capability as
    /// unsupported, and a caller that sees that keeps the scope it has.
    fn fresh_conversation_scope(&self) -> Result<ProviderSessionScope, ProviderError> {
        Err(ProviderError::UnsupportedCapability(
            "fresh_conversation_scope".to_string(),
        ))
    }

    async fn send(&self, request: Request<'_>) -> Result<Response, ProviderError> {
        collect_response_from_stream(self.stream(request).await?).await
    }

    async fn compact(
        &self,
        request: CompactionRequest<'_>,
    ) -> Result<CompactionResponse, ProviderError> {
        self.create_session().await?.compact(request).await
    }

    async fn summarize_memories(
        &self,
        request: MemorySummarizeRequest<'_>,
    ) -> Result<MemorySummarizeResponse, ProviderError> {
        self.create_session()
            .await?
            .summarize_memories(request)
            .await
    }
}

/// One provider bound to one provider-owned session-state scope.
///
/// Cloning this value deliberately shares the current scope. Use
/// [`Provider::fresh_session_scope`] to retain the provider configuration while
/// allocating independent turn, response-chain, connection, and in-flight
/// state.
#[derive(Clone)]
pub struct ProviderSessionScope {
    inner: Arc<dyn Provider>,
}

impl ProviderSessionScope {
    /// Wraps a provider whose current session state is the scope to share.
    pub fn new<P>(provider: P) -> Self
    where
        P: Provider + 'static,
    {
        Self {
            inner: provider.into_shared(),
        }
    }

    /// Give one conversation independent response state. A stateless
    /// adapter can explicitly decline, in which case its transport is
    /// reused. Any failure to create promised isolation is propagated.
    pub fn for_conversation(
        provider: Arc<dyn Provider>,
    ) -> Result<Arc<dyn Provider>, ProviderError> {
        match provider.fresh_conversation_scope() {
            Ok(scope) => scope.matching_provider(provider.as_ref()),
            Err(ProviderError::UnsupportedCapability(_)) => Ok(provider),
            Err(error) => Err(error),
        }
    }

    pub(crate) fn matching_provider(
        self,
        source: &dyn Provider,
    ) -> Result<Arc<dyn Provider>, ProviderError> {
        let expected = source.descriptor().id;
        let actual = self.descriptor().id;
        if actual != expected {
            return Err(ProviderError::InvalidRequest(format!(
                "provider scope changed identity from '{expected}' to '{actual}'"
            )));
        }
        Ok(self.into_provider())
    }

    /// Take the existing shared provider without an additional allocation.
    pub fn into_provider(self) -> Arc<dyn Provider> {
        self.inner
    }
}

// Only these pointer types forward the interface. Wrapping a provider
// must preserve its overrides, including compact, send and scope creation.
trait SharedProvider: Send + Sync {
    fn shared(&self) -> &dyn Provider;
    fn into_inner(self) -> Arc<dyn Provider>;
}

impl SharedProvider for ProviderSessionScope {
    fn shared(&self) -> &dyn Provider {
        self.inner.as_ref()
    }
    fn into_inner(self) -> Arc<dyn Provider> {
        self.inner
    }
}

impl<P: Provider + 'static> SharedProvider for Arc<P> {
    fn shared(&self) -> &dyn Provider {
        self.as_ref()
    }
    fn into_inner(self) -> Arc<dyn Provider> {
        self
    }
}

impl SharedProvider for Arc<dyn Provider> {
    fn shared(&self) -> &dyn Provider {
        self.as_ref()
    }
    fn into_inner(self) -> Arc<dyn Provider> {
        self
    }
}

#[async_trait]
impl<P: SharedProvider> Provider for P {
    fn into_shared(self) -> Arc<dyn Provider>
    where
        Self: Sized + 'static,
    {
        self.into_inner()
    }

    fn capabilities(&self) -> ProviderCapabilities {
        self.shared().capabilities()
    }

    async fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        self.shared().list_models().await
    }

    async fn create_session(&self) -> Result<Box<dyn ProviderSession>, ProviderError> {
        self.shared().create_session().await
    }

    fn definition(&self) -> ProviderDefinition {
        self.shared().definition()
    }

    fn descriptor(&self) -> ProviderDescriptor {
        self.shared().descriptor()
    }

    fn fresh_session_scope(&self) -> Result<ProviderSessionScope, ProviderError> {
        self.shared().fresh_session_scope()
    }

    fn fresh_conversation_scope(&self) -> Result<ProviderSessionScope, ProviderError> {
        self.shared().fresh_conversation_scope()
    }

    async fn stream(&self, request: Request<'_>) -> Result<ProviderEventStream, ProviderError> {
        self.shared().stream(request).await
    }

    async fn send(&self, request: Request<'_>) -> Result<Response, ProviderError> {
        self.shared().send(request).await
    }

    async fn compact(
        &self,
        request: CompactionRequest<'_>,
    ) -> Result<CompactionResponse, ProviderError> {
        self.shared().compact(request).await
    }

    async fn summarize_memories(
        &self,
        request: MemorySummarizeRequest<'_>,
    ) -> Result<MemorySummarizeResponse, ProviderError> {
        self.shared().summarize_memories(request).await
    }
}

/// One model registration and its optional embedding adapter. Replacing
/// the model also removes any credentials attached to the old embedding.
struct Registration {
    descriptor: ProviderDescriptor,
    model: Arc<dyn Provider>,
    embeddings: Option<Arc<dyn crate::EmbeddingProvider>>,
}

/// Ordered by first registration. Replacing a provider keeps its position.
#[derive(Default)]
pub struct ProviderRegistry {
    entries: HashMap<ProviderId, Registration>,
    order: Vec<ProviderId>,
}

impl ProviderRegistry {
    pub fn register_provider_instance<P: Provider + 'static>(&mut self, provider: P) {
        self.insert(provider.into_shared(), None);
    }

    pub fn register_with_embeddings(
        &mut self,
        model: Arc<dyn Provider>,
        embeddings: Arc<dyn crate::EmbeddingProvider>,
    ) {
        self.insert(model, Some(embeddings));
    }

    fn insert(
        &mut self,
        model: Arc<dyn Provider>,
        embeddings: Option<Arc<dyn crate::EmbeddingProvider>>,
    ) {
        // Capture the identity once. Listing the registry is local and
        // cannot observe a different ID than the key used for resolution.
        let descriptor = model.descriptor();
        let id = descriptor.id.clone();
        let entry = Registration {
            descriptor,
            model,
            embeddings,
        };
        if self.entries.insert(id.clone(), entry).is_none() {
            self.order.push(id);
        }
    }

    pub fn get_provider(&self, id: Option<&ProviderId>) -> Option<Arc<dyn Provider>> {
        self.entries
            .get(id.or_else(|| self.order.first())?)
            .map(|p| p.model.clone())
    }

    fn registrations(&self) -> impl Iterator<Item = &Registration> {
        self.order.iter().map(|id| &self.entries[id])
    }

    pub fn definitions(&self) -> Vec<ProviderDefinition> {
        self.registrations().map(|p| p.model.definition()).collect()
    }

    pub fn descriptors(&self) -> Vec<ProviderDescriptor> {
        self.registrations().map(|p| p.descriptor.clone()).collect()
    }

    /// First embedding-capable registration, if any.
    pub fn embedding_provider(&self) -> Option<Arc<dyn crate::EmbeddingProvider>> {
        self.registrations().find_map(|p| p.embeddings.clone())
    }

    pub fn embedding_provider_for(
        &self,
        id: &ProviderId,
    ) -> Option<Arc<dyn crate::EmbeddingProvider>> {
        self.entries.get(id)?.embeddings.clone()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::mpsc;

    #[derive(Clone)]
    struct TestProvider {
        definition: ProviderDefinition,
        models: Vec<ModelInfo>,
    }

    struct TestSession;

    #[derive(Clone)]
    struct RefreshableProvider {
        definition: ProviderDefinition,
        models: Vec<ModelInfo>,
        fresh_scopes: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl Provider for TestProvider {
        fn descriptor(&self) -> ProviderDescriptor {
            self.definition.descriptor()
        }

        async fn stream(&self, request: Request<'_>) -> Result<ProviderEventStream, ProviderError> {
            self.create_session().await?.stream(request).await
        }

        async fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
            Ok(self.models.clone())
        }

        async fn create_session(&self) -> Result<Box<dyn ProviderSession>, ProviderError> {
            Ok(Box::new(TestSession))
        }

        fn definition(&self) -> ProviderDefinition {
            self.definition.clone()
        }
    }

    #[async_trait]
    impl Provider for RefreshableProvider {
        async fn stream(&self, request: Request<'_>) -> Result<ProviderEventStream, ProviderError> {
            self.create_session().await?.stream(request).await
        }

        async fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
            Ok(self.models.clone())
        }

        async fn create_session(&self) -> Result<Box<dyn ProviderSession>, ProviderError> {
            Ok(Box::new(TestSession))
        }

        fn definition(&self) -> ProviderDefinition {
            self.definition.clone()
        }

        fn descriptor(&self) -> ProviderDescriptor {
            let mut descriptor = self.definition.descriptor.clone();
            descriptor.description = Some("delegated descriptor".to_string());
            descriptor
        }

        fn fresh_session_scope(&self) -> Result<ProviderSessionScope, ProviderError> {
            self.fresh_scopes.fetch_add(1, Ordering::SeqCst);
            Ok(ProviderSessionScope::new(self.clone()))
        }
    }

    #[async_trait]
    impl ProviderSession for TestSession {
        async fn stream(
            &self,
            _request: Request<'_>,
        ) -> Result<ProviderEventStream, ProviderError> {
            let (_tx, rx) = mpsc::unbounded_channel();
            Ok(rx)
        }
    }

    #[tokio::test]
    async fn registry_returns_registered_provider_descriptors() {
        let mut registry = ProviderRegistry::default();
        let provider = TestProvider {
            definition: ProviderDefinition::new("test-provider"),
            models: vec![ModelInfo::new("model-1", "test-provider")],
        };

        registry.register_provider_instance(provider);

        assert_eq!(registry.descriptors().len(), 1);
        assert_eq!(registry.definitions().len(), 1);
        assert_eq!(
            registry
                .get_provider(None)
                .expect("provider should exist")
                .definition()
                .descriptor
                .id
                .as_str(),
            "test-provider"
        );
    }

    #[test]
    fn an_arbitrary_provider_is_not_reusable_without_an_explicit_scope_contract() {
        let provider = TestProvider {
            definition: ProviderDefinition::new("one-shot"),
            models: Vec::new(),
        };
        let provider: &dyn Provider = &provider;

        let error = provider
            .fresh_session_scope()
            .err()
            .expect("a provider cannot claim freshness by default");

        assert!(matches!(
            error,
            ProviderError::UnsupportedCapability(capability)
                if capability == "fresh_session_scope"
        ));
    }

    #[tokio::test]
    async fn a_scope_clone_shares_its_provider_while_freshening_delegates_repeatedly() {
        let model = ModelInfo::new("model-1", "refreshable");
        let fresh_scopes = Arc::new(AtomicUsize::new(0));
        let scope = ProviderSessionScope::new(RefreshableProvider {
            definition: ProviderDefinition::new("refreshable"),
            models: vec![model.clone()],
            fresh_scopes: Arc::clone(&fresh_scopes),
        });
        let shared = scope.clone();

        assert!(Arc::ptr_eq(&scope.inner, &shared.inner));

        let first = scope
            .fresh_session_scope()
            .expect("the provider mints its first independent scope");
        let second = first
            .fresh_session_scope()
            .expect("the wrapper delegates repeated freshening");

        assert!(!Arc::ptr_eq(&scope.inner, &first.inner));
        assert!(!Arc::ptr_eq(&first.inner, &second.inner));
        assert_eq!(fresh_scopes.load(Ordering::SeqCst), 2);
        assert_eq!(first.definition(), scope.definition());
        assert_eq!(second.definition(), scope.definition());
        assert_eq!(
            second.descriptor().description.as_deref(),
            Some("delegated descriptor")
        );
        assert_eq!(
            second.list_models().await.expect("delegated catalog"),
            vec![model]
        );
        let _ = second
            .create_session()
            .await
            .expect("delegated session factory");
    }

    #[cfg(feature = "http-providers")]
    #[test]
    fn each_concrete_provider_preserves_its_definition_in_a_fresh_scope() {
        let mut anthropic_definition = crate::anthropic::definition();
        anthropic_definition.descriptor.id = ProviderId::new("custom-anthropic");
        anthropic_definition.base_url = Some("https://anthropic.example/v1/".to_string());

        let chat_definition =
            crate::chat_completions::definition("custom-chat", "https://chat.example/v1/");

        let mut gemini_definition = ProviderDefinition::new("custom-gemini");
        gemini_definition.base_url = Some("https://gemini.example/v1/".to_string());

        let mut responses_definition = crate::responses::openai_definition();
        responses_definition.descriptor.id = ProviderId::new("custom-responses");
        responses_definition.base_url = Some("https://responses.example/v1/".to_string());

        let providers: Vec<Box<dyn Provider>> = vec![
            Box::new(
                crate::anthropic::AnthropicProvider::with_definition_and_credential_source(
                    anthropic_definition,
                    crate::StaticCredentialSource::new("anthropic-key"),
                ),
            ),
            Box::new(crate::chat_completions::ChatCompletionsProvider::new(
                chat_definition,
                crate::StaticCredentialSource::new("chat-key"),
            )),
            Box::new(
                crate::gemini::GeminiProvider::with_definition_and_credential_source(
                    gemini_definition,
                    crate::StaticCredentialSource::new("gemini-key"),
                ),
            ),
            Box::new(crate::responses::ResponsesProvider::new(
                responses_definition,
                crate::StaticCredentialSource::new("responses-key"),
            )),
        ];

        for provider in providers {
            let expected = provider.definition();
            let fresh = provider
                .fresh_session_scope()
                .expect("each concrete provider supports fresh scopes");
            assert_eq!(fresh.definition(), expected);
        }
    }
}
