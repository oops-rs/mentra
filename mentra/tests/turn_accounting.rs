//! Public accounting contract. Run against the real stores with a scripted
//! provider. Identical prompts and provider response IDs are intentional.
use std::{collections::VecDeque, fs, path::PathBuf, sync::Mutex};

use async_trait::async_trait;
use mentra::{
    BuiltinProvider, ContentBlock, EntryId, ModelInfo, Provider, ProviderDescriptor, ProviderError,
    ProviderEventStream, Request, Role, Runtime, TokenUsage,
    provider::Response,
    provider_event_stream_from_response,
    runtime::{FileRuntimeStore, RuntimeStore, VolatileRuntimeStore},
};

struct Script(Mutex<VecDeque<Response>>);

fn model() -> ModelInfo {
    ModelInfo::new("test", BuiltinProvider::Anthropic)
}

fn response(content: ContentBlock, usage: Option<TokenUsage>) -> Response {
    Response {
        id: "same".into(),
        model: "test".into(),
        role: Role::Assistant,
        content: vec![content],
        stop_reason: None,
        usage,
    }
}

#[async_trait]
impl Provider for Script {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor::new(BuiltinProvider::Anthropic)
    }
    async fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        Ok(vec![model()])
    }
    async fn stream(&self, _: Request<'_>) -> Result<ProviderEventStream, ProviderError> {
        let next = self
            .0
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected request");
        Ok(provider_event_stream_from_response(next))
    }
}

fn runtime(store: impl RuntimeStore + 'static, script: Vec<Response>) -> Runtime {
    Runtime::empty_builder()
        .with_store(store)
        .with_provider_instance(Script(Mutex::new(script.into())))
        .build()
        .unwrap()
}

fn input() -> Vec<ContentBlock> {
    vec![ContentBlock::text("same")]
}

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "mentra-turn-{}-{}",
            std::process::id(),
            EntryId::new()
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

async fn check_turns<S: RuntimeStore + 'static>(store: impl Fn() -> S) {
    let zero = TokenUsage {
        input_tokens: Some(0),
        output_tokens: Some(0),
        ..Default::default()
    };
    let (id, first, second) = {
        let rt = runtime(
            store(),
            vec![
                response(ContentBlock::text("ok"), Some(zero.clone())),
                response(ContentBlock::text("ok"), None),
            ],
        );
        let mut session = rt.create_session("account", model()).unwrap();
        assert_eq!(session.turn_accounting().unwrap(), None);
        session.append_turn(input()).await.unwrap();
        let first = session.turn_accounting().unwrap().unwrap();
        assert_eq!(&first.turn_id.entry_id, &session.replay().items()[0].id);
        assert_eq!(first.usage, Some(zero));
        assert_eq!(first.usage_samples, 1);
        session.append_turn(input()).await.unwrap();
        let second = session.turn_accounting().unwrap().unwrap();
        assert_ne!(first.turn_id, second.turn_id);
        assert_eq!(second.usage, None);
        assert_eq!(second.usage_samples, 0);
        (session.agent_id().to_owned(), first, second)
    };
    let rt = runtime(store(), vec![]);
    for _ in 0..2 {
        assert_eq!(
            rt.turn_accounting(&first.turn_id).unwrap().as_ref(),
            Some(&first)
        );
        assert_eq!(
            rt.latest_turn_accounting(&id).unwrap().as_ref(),
            Some(&second)
        );
        assert_eq!(
            rt.turn_accounting(&second.turn_id).unwrap().as_ref(),
            Some(&second)
        );
    }
    let mut unknown = first.turn_id.clone();
    unknown.entry_id = EntryId::new();
    assert_eq!(rt.turn_accounting(&unknown).unwrap(), None);
    let agent = rt.resume_agent(&id).unwrap();
    assert_eq!(agent.turn_accounting().unwrap(), Some(second));
    drop(agent);
    rt.delete_agent(&id).unwrap();
    assert_eq!(rt.turn_accounting(&first.turn_id).unwrap(), None);
}

#[tokio::test]
async fn identical_prompts_are_distinct_durable_turns() {
    let dir = Temp::new();
    let volatile = VolatileRuntimeStore::new();
    check_turns(|| volatile.clone()).await;
    check_turns(|| FileRuntimeStore::new(dir.0.join("file"))).await;
    #[cfg(feature = "store-sqlite")]
    {
        check_turns(|| mentra::runtime::SqliteRuntimeStore::new(dir.0.join("db.sqlite"))).await;
        check_turns(|| mentra::HybridRuntimeStore::new(dir.0.join("hybrid.sqlite"))).await;
    }
}

#[path = "turn_accounting/crash.rs"]
mod crash;

#[cfg(feature = "store-sqlite")]
#[tokio::test]
async fn failed_response_write_cannot_publish_a_sample_through_rollback() {
    use mentra::runtime::SqliteRuntimeStore;
    let dir = Temp::new();
    let path = dir.0.join("fault.sqlite");
    let usage = TokenUsage {
        input_tokens: Some(7),
        ..TokenUsage::default()
    };
    let rt = runtime(
        SqliteRuntimeStore::new(&path),
        vec![
            response(ContentBlock::text("first"), Some(usage.clone())),
            response(ContentBlock::text("accepted"), Some(usage.clone())),
        ],
    );
    let mut agent = rt.spawn("commit", model()).unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER refuse_assistant BEFORE UPDATE ON agent_memory
        WHEN json_extract(NEW.state_json,'$.journal_v2.run.assistant_committed')=1
        BEGIN SELECT RAISE(ABORT,'refuse-commit'); END;",
    )
    .unwrap();
    let err = agent.send(input()).await.unwrap_err();
    assert!(err.to_string().contains("refuse-commit"));
    let failed = agent.turn_accounting().unwrap().unwrap();
    assert!(agent.history().is_empty());
    assert_eq!(failed.usage_samples, 0);
    assert_eq!(failed.usage, None);
    db.execute_batch("DROP TRIGGER refuse_assistant").unwrap();
    agent.resume().await.unwrap();
    let resumed = agent.turn_accounting().unwrap().unwrap();
    assert_eq!(resumed.turn_id, failed.turn_id);
    assert_eq!(resumed.usage_samples, 1);
    assert_eq!(resumed.usage, Some(usage));
}
