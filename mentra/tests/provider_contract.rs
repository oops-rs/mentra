//! Both crates consume the same model contract. This entire first test runs
//! with transport adapters compiled out.
use async_trait::async_trait;
use mentra::{
    ContentBlock, ModelInfo, Provider, ProviderCapabilities, ProviderDescriptor, ProviderError,
    ProviderEventStream, ProviderSessionScope, Request, Role, Runtime,
    provider::{Response, WireApi},
    provider_core, provider_event_stream_from_response,
    runtime::VolatileRuntimeStore,
};
use std::sync::Arc;

struct Local;

#[async_trait]
impl Provider for Local {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor::new("local")
    }
    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            supports_streaming: true,
            ..Default::default()
        }
    }
    async fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        Ok(vec![ModelInfo::new("model", "local")])
    }
    async fn stream(&self, request: Request<'_>) -> Result<ProviderEventStream, ProviderError> {
        Ok(provider_event_stream_from_response(Response {
            id: "answer".into(),
            model: request.model.into_owned(),
            role: Role::Assistant,
            content: vec![ContentBlock::text("handled")],
            stop_reason: None,
            usage: None,
        }))
    }
}

#[tokio::test]
async fn a_runtime_provider_round_trips_through_the_protocol_registry() {
    let scope: provider_core::ProviderSessionScope = ProviderSessionScope::new(Local);
    let mut registry: mentra::ProviderRegistry = provider_core::ProviderRegistry::default();
    registry.register_provider_instance(scope);
    let shared: Arc<dyn Provider> = registry.get_provider(None).unwrap();
    assert_eq!(shared.definition().wire_api, WireApi::Custom);
    assert_eq!(shared.capabilities(), shared.definition().capabilities);
    assert!(shared.capabilities().supports_streaming);
    let runtime = Runtime::empty_builder()
        .with_store(VolatileRuntimeStore::new())
        .with_provider_instance(shared)
        .build()
        .unwrap();
    let mut agent = runtime
        .spawn("agent", ModelInfo::new("model", "local"))
        .unwrap();
    assert_eq!(
        agent
            .send(vec![ContentBlock::text("test")])
            .await
            .unwrap()
            .text(),
        "handled"
    );
}

#[test]
fn a_protocol_adapter_uses_the_same_registration_entry_point() {
    let adapter = provider_core::responses::openai("never-contacted");
    let expected = adapter.definition().clone();
    let provider: Arc<dyn Provider> = Arc::new(adapter);
    assert_eq!(provider.capabilities(), expected.capabilities);
    let runtime = Runtime::empty_builder()
        .with_store(VolatileRuntimeStore::new())
        .with_provider_instance(provider)
        .build()
        .unwrap();
    assert_eq!(runtime.providers(), [expected.descriptor]);
}

#[test]
fn replacing_a_preset_drops_its_old_embedding_credentials() {
    let mut registry = provider_core::ProviderRegistry::default();
    registry
        .register_builtin_provider(mentra::BuiltinProvider::OpenAI, "never-used")
        .unwrap();
    let id = mentra::ProviderId::from(mentra::BuiltinProvider::OpenAI);
    assert!(registry.embedding_provider_for(&id).is_some());
    registry.register_provider_instance(provider_core::responses::openai("second"));
    assert!(registry.embedding_provider_for(&id).is_none());
    assert!(registry.embedding_provider().is_none());
    assert_eq!(registry.descriptors().len(), 1);
}
