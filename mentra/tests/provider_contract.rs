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

#[test]
fn registering_a_shared_provider_does_not_wrap_or_chain_its_session() {
    let typed = Arc::new(Local);
    let original: Arc<dyn Provider> = typed.clone();
    assert!(Arc::ptr_eq(&original, &typed.into_shared()));
    let mut registry = mentra::ProviderRegistry::default();
    registry.register_provider_instance(original.clone());
    let shared = registry.get_provider(None).unwrap();
    assert!(Arc::ptr_eq(&original, &shared));
    registry.register_provider_instance(ProviderSessionScope::new(shared));
    assert!(Arc::ptr_eq(
        &original,
        &registry.get_provider(None).unwrap()
    ));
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

#[cfg(feature = "http-providers")]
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

#[cfg(feature = "http-providers")]
#[test]
fn replacing_a_preset_drops_its_old_embedding_credentials() {
    let mut registry = provider_core::ProviderRegistry::default();
    registry.register_builtin_provider(mentra::BuiltinProvider::OpenAI, "never-used");
    let id = mentra::ProviderId::from(mentra::BuiltinProvider::OpenAI);
    assert!(registry.embedding_provider_for(&id).is_some());
    registry.register_provider_instance(provider_core::responses::openai("second"));
    assert!(registry.embedding_provider_for(&id).is_none());
    assert!(registry.embedding_provider().is_none());
    assert_eq!(registry.descriptors().len(), 1);
}

#[derive(Default)]
struct Chained {
    turns: std::sync::atomic::AtomicUsize,
    refuse: bool,
}

#[async_trait]
impl Provider for Chained {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor::new("stateful")
    }
    fn fresh_conversation_scope(&self) -> Result<ProviderSessionScope, ProviderError> {
        if self.refuse {
            return Err(ProviderError::InvalidRequest(
                "cannot isolate conversation".into(),
            ));
        }
        Ok(ProviderSessionScope::new(Self::default()))
    }
    async fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        Ok(Vec::new())
    }
    async fn stream(&self, request: Request<'_>) -> Result<ProviderEventStream, ProviderError> {
        let index = self.turns.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        Ok(provider_event_stream_from_response(Response {
            id: format!("r{index}"),
            model: request.model.into_owned(),
            role: Role::Assistant,
            content: vec![ContentBlock::text(index.to_string())],
            stop_reason: None,
            usage: None,
        }))
    }
}

fn ring_runtime(refuse: bool) -> Runtime {
    let member: Arc<dyn Provider> = Arc::new(Chained {
        refuse,
        ..Default::default()
    });
    let ring =
        provider_core::GatewayRing::new([member], provider_core::GatewayRingPolicy::sticky())
            .unwrap();
    Runtime::empty_builder()
        .with_store(VolatileRuntimeStore::new())
        .with_provider_instance(ring)
        .build()
        .unwrap()
}

#[tokio::test]
async fn gateway_members_isolate_each_agents_response_chain() {
    let runtime = ring_runtime(false);
    let model = ModelInfo::new("model", "stateful");
    let mut a = runtime.spawn("a", model.clone()).unwrap();
    let mut b = runtime.spawn("b", model).unwrap();
    for (agent, expected) in [(&mut a, "1"), (&mut b, "1")] {
        assert_eq!(
            agent
                .send(vec![ContentBlock::text("turn")])
                .await
                .unwrap()
                .text(),
            expected
        );
    }
    assert_eq!(
        a.send(vec![ContentBlock::text("next")])
            .await
            .unwrap()
            .text(),
        "2"
    );
}

#[test]
fn failed_conversation_isolation_does_not_reuse_the_shared_member() {
    let runtime = ring_runtime(true);
    let error = runtime
        .spawn("a", ModelInfo::new("model", "stateful"))
        .err();
    assert!(matches!(
        error,
        Some(mentra::error::RuntimeError::FailedToCreateProviderSessionScope(_))
    ));
    assert!(runtime.list_persisted_agents("default").unwrap().is_empty());
}

#[tokio::test]
async fn file_profiles_are_available_or_explicitly_rejected() {
    use mentra::{FileToolProfile as Files, error::RuntimeError};
    for chosen in [Files::None, Files::Batched, Files::Split, Files::Both] {
        let builder = || {
            Runtime::builder()
                .with_store(VolatileRuntimeStore::new())
                .with_provider_instance(Local)
                .with_file_tools(chosen)
        };
        for built in [builder().build(), builder().build_async().await] {
            if chosen == Files::None || cfg!(feature = "builtin-files") {
                let tools = built.unwrap().tools();
                let has = |name: &str| tools.iter().any(|tool| tool.provider.name == name);
                assert_eq!(has("files"), matches!(chosen, Files::Batched | Files::Both));
                assert_eq!(has("edit"), matches!(chosen, Files::Split | Files::Both));
                assert!(has("shell"));
            } else {
                assert!(
                    matches!(built,Err(RuntimeError::OperationDenied(message)) if message.contains("builtin-files"))
                );
            }
        }
    }
}

#[test]
fn listing_uses_the_descriptor_captured_when_registering() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[derive(Default)]
    struct Counting(AtomicUsize);

    #[async_trait]
    impl Provider for Counting {
        fn descriptor(&self) -> ProviderDescriptor {
            self.0.fetch_add(1, Ordering::Relaxed);
            Local.descriptor()
        }
        async fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
            Local.list_models().await
        }
        async fn stream(&self, request: Request<'_>) -> Result<ProviderEventStream, ProviderError> {
            Local.stream(request).await
        }
    }

    let source = Arc::new(Counting::default());
    let runtime = Runtime::empty_builder()
        .with_store(VolatileRuntimeStore::new())
        .with_provider_instance(source.clone())
        .build()
        .unwrap();
    for _ in 0..2 {
        assert_eq!(runtime.providers(), [Local.descriptor()]);
    }
    assert_eq!(source.0.load(Ordering::Relaxed), 1);
}
