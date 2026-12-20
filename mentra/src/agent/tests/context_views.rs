//! The public history is the working context. The replay tree stays intact
//! and can supply different contexts for two leaves with a common ancestor.

use std::{fs, path::PathBuf};

use crate::{
    AgentConfig, ContentBlock, EntryId, Message, Session, TranscriptKind,
    runtime::{FileRuntimeStore, RuntimeStore, VolatileRuntimeStore},
    test::MockRuntime,
};

fn input(text: &str) -> Vec<ContentBlock> {
    vec![ContentBlock::text(text)]
}

fn contains(messages: &[Message], text: &str) -> bool {
    messages.iter().any(|m| m.text().contains(text))
}

struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "mentra-context-{}-{}",
            std::process::id(),
            EntryId::new()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn config() -> AgentConfig {
    let mut cfg = AgentConfig::default();
    cfg.compaction.auto_compact_threshold_tokens = None;
    cfg.compaction.max_persisted_transcripts = Some(0);
    cfg.memory.auto_recall_enabled = false;
    cfg
}

async fn check_views<S: RuntimeStore + 'static>(store: impl Fn() -> S) {
    let (id, root, left, right, left_history, right_history, tree) = {
        let mock = MockRuntime::builder()
            .with_store(store())
            .text("shared answer")
            .text("left answer")
            .text("left summary")
            .text("right answer")
            .text("right summary")
            .build()
            .unwrap();
        let mut session = mock
            .runtime()
            .create_session_with_config("agent", mock.model(), config())
            .unwrap();
        session.append_turn(input("shared question")).await.unwrap();
        let root = session.leaf().unwrap().clone();
        session.append_turn(input("left question")).await.unwrap();
        let left = session.leaf().unwrap().clone();
        let before = session.replay().clone();
        let details = session.compact(None).await.unwrap().unwrap();
        assert_eq!(
            session.replay(),
            &before,
            "even the active links stay unchanged"
        );
        assert!(details.transcript_path.is_none());
        let left_history = session.history().to_vec();
        assert!(contains(&left_history, "left summary"));
        assert!(!contains(&left_history, "shared answer"));
        assert_eq!(details.resulting_transcript_len, left_history.len());
        session.branch_from(&root).unwrap();
        assert_eq!(session.history(), &before.to_messages()[..2]);
        session.branch_from(&left).unwrap();
        assert_eq!(session.history(), left_history);
        session.branch_from(&root).unwrap();
        session.append_turn(input("right question")).await.unwrap();
        let right = session.leaf().unwrap().clone();
        let tree = session.replay().clone();
        assert_eq!(tree.archived().len(), 2);
        assert_eq!(tree.children(&root).len(), 2);
        session.compact(None).await.unwrap().unwrap();
        let right_history = session.history().to_vec();
        assert!(contains(&right_history, "right summary"));
        assert!(!contains(&right_history, "left"));
        assert_eq!(session.replay(), &tree);
        let requests = mock.recorded_requests().await;
        assert!(!contains(&requests[3].messages, "left"));
        assert!(!contains(&requests[4].messages, "left"));
        (
            session.agent_id().to_string(),
            root,
            left,
            right,
            left_history,
            right_history,
            tree,
        )
    };

    let mock = MockRuntime::builder()
        .with_store(store())
        .text("new answer")
        .text("later summary")
        .build()
        .unwrap();
    let mut session = mock.runtime().resume_session(&id).unwrap();
    assert_eq!(session.replay(), &tree);
    for _ in 0..2 {
        select(&mut session, &left, &left_history);
        select(&mut session, &right, &right_history);
    }
    select(&mut session, &left, &left_history);
    session.append_turn(input("new question")).await.unwrap();
    session.compact(None).await.unwrap().unwrap();
    let requests = mock.recorded_requests().await;
    for r in requests {
        assert!(contains(&r.messages, "left summary"));
        assert!(!contains(&r.messages, "right"));
        assert!(
            !contains(&r.messages, "shared answer"),
            "never feed already summarized source into the next summary"
        );
    }
    assert!(contains(session.history(), "later summary"));
    let latest = session.leaf().unwrap().clone();
    let latest_history = session.history().to_vec();
    assert_eq!(session.replay().children(&root).len(), 2);
    assert!(
        session
            .replay()
            .items()
            .iter()
            .all(|i| !matches!(i.kind, TranscriptKind::CompactionSummary { .. }))
    );
    select(&mut session, &right, &right_history);
    select(&mut session, &left, &left_history);
    select(&mut session, &latest, &latest_history);
}

fn select(session: &mut Session, id: &EntryId, expected: &[Message]) {
    session.branch_from(id).unwrap();
    assert_eq!(session.leaf(), Some(id));
    assert_eq!(session.history(), expected);
}

#[tokio::test]
async fn manual_compaction_preserves_forks_and_rehydrates_the_selected_context() {
    let volatile = VolatileRuntimeStore::new();
    check_views(|| volatile.clone()).await;
    let root = Directory::new();
    check_views(|| FileRuntimeStore::new(root.0.join("file"))).await;
    #[cfg(feature = "store-sqlite")]
    {
        check_views(|| crate::runtime::SqliteRuntimeStore::new(root.0.join("db.sqlite"))).await;
        check_views(|| crate::HybridRuntimeStore::new(root.0.join("hybrid.sqlite"))).await;
    }
}

#[tokio::test]
async fn an_auto_compacted_episode_has_exactly_the_same_input_and_answer_as_an_uncompacted_one() {
    use crate::memory::{MemoryRecordKind, MemoryStore};

    for prior in [2, 3] {
        for compact in [false, true] {
            let store = VolatileRuntimeStore::new();
            let mut builder = MockRuntime::builder().with_store(store.clone());
            for _ in 0..prior {
                builder = builder.text("previous answer");
            }
            let mut cfg = config();
            cfg.compaction.auto_compact_threshold_percent = None;
            if compact {
                cfg.compaction.auto_compact_threshold_tokens = Some(2000);
                builder = builder.text("summary");
            }
            let mock = builder.text("currentAnswer").build().unwrap();
            let mut agent = mock
                .runtime()
                .spawn_with_config("agent", mock.model(), cfg)
                .unwrap();
            for _ in 0..prior {
                agent.send(input("previous question")).await.unwrap();
            }
            let question = format!("currentQuestion {}", "x".repeat(12000));
            let answer = agent.send(input(&question)).await.unwrap();
            assert_eq!(answer.text(), "currentAnswer");
            assert_eq!(
                mock.recorded_requests().await.len(),
                prior + 1 + usize::from(compact)
            );
            let mut records = store
                .search_records(agent.id(), "currentAnswer", 10)
                .unwrap();
            assert_eq!(records.len(), 1);
            let record = records.pop().unwrap();
            let source: serde_json::Value = serde_json::from_str(&record.metadata_json).unwrap();
            assert_eq!(source["source_entry_id"], serde_json::json!(agent.leaf()));
            assert!(source["run_id"].is_string());
            let earlier = store.search_records(agent.id(), "previous", 10).unwrap();
            assert_eq!(
                earlier
                    .iter()
                    .filter(|r| r.kind == MemoryRecordKind::Episode)
                    .count(),
                prior
            );
            let summaries = store.search_records(agent.id(), "summary", 10).unwrap();
            assert_eq!(summaries.len(), usize::from(compact));
            if let Some(summary) = summaries.first() {
                let provenance: serde_json::Value =
                    serde_json::from_str(&summary.metadata_json).unwrap();
                assert_eq!(provenance["run_id"], source["run_id"]);
                assert_eq!(
                    provenance["source_entry_id"],
                    serde_json::json!(agent.transcript().items()[2 * prior].id)
                );
            }
            assert_eq!(record.kind, MemoryRecordKind::Episode);
            assert_eq!(
                record.content,
                format!("user: {question}\nassistant: currentAnswer")
            );
        }
    }
}

#[tokio::test]
async fn rolled_back_summaries_are_never_published_or_recalled() {
    use crate::{
        ProviderError,
        memory::MemoryStore,
        test::MockToolCall,
        tool::{ToolSpec, tool_fn},
    };
    use serde_json::{Value, json};

    let store = VolatileRuntimeStore::new();
    let mock = MockRuntime::builder()
        .with_store(store.clone())
        .tool_calls([MockToolCall::new("measure", json!({}))])
        .text("pinetree AmberMarker")
        .failure(ProviderError::InvalidResponse("after measure".into()))
        .text("a new answer")
        .build()
        .unwrap();
    mock.runtime().register_tool(tool_fn(
        ToolSpec::builder("measure")
            .description("mock tool")
            .input_schema(json!({"type":"object","properties":{}}))
            .build(),
        |_, _: Value| async { Ok("x".repeat(4000)) },
    ));
    let mut cfg = config();
    cfg.memory.auto_recall_enabled = true;
    cfg.compaction.auto_compact_threshold_tokens = Some(300);
    cfg.compaction.auto_compact_threshold_percent = None;
    let mut agent = mock
        .runtime()
        .spawn_with_config("agent", mock.model(), cfg)
        .unwrap();
    let error = agent.send(input("pinetree AmberMarker")).await.unwrap_err();
    assert!(error.to_string().contains("after measure"));
    assert!(agent.history().is_empty());
    assert!(agent.transcript().is_empty());
    let records = store.search_records(agent.id(), "AmberMarker", 10).unwrap();
    assert!(
        records.is_empty(),
        "a rolled back run left {} search records",
        records.len()
    );
    agent.send(input("pinetree")).await.unwrap();
    let requests = mock.recorded_requests().await;
    assert_eq!(requests.len(), 4);
    assert!(contains(&requests[2].messages, "AmberMarker"));
    assert!(!contains(&requests[3].messages, "AmberMarker"));
    assert!(
        store
            .search_records(agent.id(), "AmberMarker", 10)
            .unwrap()
            .is_empty()
    );
}
