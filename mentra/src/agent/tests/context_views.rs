//! The public history is the working context. The replay tree stays intact
//! and can supply different contexts for two leaves with a common ancestor.

mod preview;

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
            .durability(crate::tool::ToolDurability::ReplaySafe)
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

#[tokio::test]
async fn automatic_recall_stays_on_the_selected_branch_while_manual_search_spans_the_tree() {
    check_recall(VolatileRuntimeStore::new()).await;
    #[cfg(feature = "store-sqlite")]
    {
        let dir = Directory::new();
        check_recall(crate::runtime::SqliteRuntimeStore::new(
            dir.0.join("db.sqlite"),
        ))
        .await;
        check_recall(crate::HybridRuntimeStore::new(dir.0.join("hybrid.sqlite"))).await;
    }
}

async fn check_recall<S: RuntimeStore + Clone + 'static>(store: S) {
    use crate::memory::{
        MemoryEngine, MemoryRecord, MemoryRecordKind, MemoryScope, MemorySearchRequest,
    };
    let mut cfg = config();
    cfg.memory.auto_recall_enabled = true;
    cfg.memory.auto_recall_limit = 10;
    let (id, left) = {
        let mock = MockRuntime::builder()
            .with_store(store.clone())
            .text("common answer")
            .text("needle LeftEpisode")
            .text("needle LeftSummary")
            .build()
            .unwrap();
        let mut session = mock
            .runtime()
            .create_session_with_config("recall", mock.model(), cfg)
            .unwrap();
        session.append_turn(input("common")).await.unwrap();
        let root = session.leaf().unwrap().clone();
        session.append_turn(input("needle left")).await.unwrap();
        let left = session.leaf().unwrap().clone();
        session.compact(None).await.unwrap().unwrap();
        let id = session.agent_id().to_owned();
        let engine = MemoryEngine::new(std::sync::Arc::new(store.clone()), Default::default());
        engine.pin(&id, 0, "needle SharedFact").unwrap();
        session.branch_from(&root).unwrap();
        (id, left)
    };
    let mock = MockRuntime::builder()
        .with_store(store.clone())
        .text("needle RightEpisode")
        .text("left again")
        .build()
        .unwrap();
    let mut session = mock.runtime().resume_session(&id).unwrap();
    session.append_turn(input("needle right")).await.unwrap();
    let records = store.search_records(&id, "needle", 10).unwrap();
    for (kind, text) in [
        (MemoryRecordKind::Episode, "LeftEpisode"),
        (MemoryRecordKind::Summary, "LeftSummary"),
        (MemoryRecordKind::Episode, "RightEpisode"),
        (MemoryRecordKind::Fact, "SharedFact"),
    ] {
        assert!(
            records
                .iter()
                .any(|r| r.kind == kind && r.content.contains(text)),
            "explicit search lost {text}"
        );
    }
    // More hidden candidates than the hybrid rerank window. Even with a
    // limit of one, the visible match must still reach the caller.
    let mut candidates = (1..=60)
        .map(|rev| {
            let mut record = MemoryRecord::summary(&id, 100 + rev, "crowded crowded".into())
                .at_entry(&left, None);
            record.created_at = 100 + rev as i64;
            record
        })
        .collect::<Vec<_>>();
    candidates.push(MemoryRecord::summary(&id, 200, "crowded legacy".into()));
    let mut visible = MemoryRecord::summary(&id, 201, "crowded from here".into())
        .at_entry(session.leaf().unwrap(), None);
    visible.created_at = 1;
    candidates.push(visible);
    store.upsert_records(&candidates).unwrap();
    let records = store
        .search_records_in_scope(
            &MemorySearchRequest {
                agent_id: id.clone(),
                query: "crowded".into(),
                limit: 1,
                char_budget: None,
            },
            &MemoryScope::on_path(session.replay()),
        )
        .unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].content, "crowded from here");
    session.branch_from(&left).unwrap();
    session.append_turn(input("needle again")).await.unwrap();
    let requests = mock.recorded_requests().await;
    assert_eq!(requests.len(), 2);
    let right = &requests[0].messages;
    assert!(contains(right, "SharedFact"));
    assert!(
        !contains(right, "LeftEpisode"),
        "right request recalled the other branch's episode"
    );
    assert!(
        !contains(right, "LeftSummary"),
        "right request recalled the other branch's summary"
    );
    let left = &requests[1].messages;
    assert!(contains(left, "SharedFact"));
    assert!(contains(left, "LeftSummary"));
    assert!(!contains(left, "RightEpisode"));
}

#[tokio::test]
async fn a_delegating_round_stays_paired_before_during_and_after_compaction() {
    use crate::test::MockToolCall;
    use serde_json::json;

    for mode in ["auto", "inline", "off"] {
        let mut calls =
            vec![MockToolCall::new("task", json!({"prompt":"child work"})).with_id("delegation")];
        if mode == "inline" {
            calls.push(MockToolCall::new("compact", json!({})).with_id("summary"));
        }
        let store = VolatileRuntimeStore::new();
        let mut builder = MockRuntime::builder()
            .with_store(store.clone())
            .tool_calls(calls)
            .text("e".repeat(4000));
        let mut cfg = config();
        cfg.compaction.auto_compact_threshold_percent = None;
        if mode == "auto" {
            cfg.compaction.auto_compact_threshold_tokens = Some(500);
        }
        if mode != "off" {
            builder = builder.text("progress");
        }
        let mock = builder.text("done").build().unwrap();
        let mut agent = mock
            .runtime()
            .spawn_with_config("parent", mock.model(), cfg)
            .unwrap();
        assert_eq!(
            agent.send(input("delegate")).await.unwrap().text(),
            "done",
            "{mode}"
        );
        let requests = mock.recorded_requests().await;
        let messages = &requests.last().unwrap().messages;
        assert_eq!(requests.len(), if mode == "off" { 3 } else { 4 });
        assert!(contains(messages, "delegation-result"));
        let call = messages
            .iter()
            .position(|m| {
                m.content
                    .iter()
                    .any(|b| matches!(b, ContentBlock::ToolUse { id, .. } if id == "delegation"))
            })
            .unwrap_or_else(|| panic!("{mode} lost the parent call"));
        let results = messages[call + 1]
            .content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::ToolResult { tool_use_id, .. } => Some(tool_use_id.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        if mode == "inline" {
            assert_eq!(results, ["delegation", "summary"]);
        } else {
            assert_eq!(results, ["delegation"], "{mode}");
        }
        let source = agent.transcript().items();
        assert!(matches!(source[1].kind, TranscriptKind::AssistantTurn));
        assert!(matches!(
            source[2].kind,
            TranscriptKind::DelegationRequest { .. }
        ));
        assert!(matches!(
            source[3].kind,
            TranscriptKind::DelegationResult { .. }
        ));
        assert!(matches!(
            source[4].kind,
            TranscriptKind::ToolExchange { .. }
        ));
        let id = agent.id().to_owned();
        let history = agent.history().to_vec();
        drop(agent);
        drop(mock);
        let reopened = MockRuntime::builder().with_store(store).build().unwrap();
        let resumed = reopened.runtime().resume_agent(&id).unwrap();
        assert_eq!(resumed.history(), history, "reconstructed {mode} order");
    }
}
