use std::{
    collections::BTreeMap,
    fs,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::{Notify, watch};

use crate::{
    BuiltinProvider, ContentBlock, Message, ProviderId, ReasoningFormat, ReasoningProvenance, Role,
    ToolAudience, TranscriptKind,
    agent::{AgentConfig, AgentSnapshot, AgentStatus, TeamConfig},
    provider::{ContentBlockDelta, ContentBlockStart, ProviderEvent},
    runtime::{AgentStore, Runtime},
    team::{TeamMemberStatus, TeamMessage, TeamStore},
    tool::{
        ToolContext, ToolDefinition, ToolDurability, ToolExecutor, ToolOutput, ToolResult,
        ToolSideEffectLevel, ToolSpec,
    },
};

use super::support::{
    PersistentStore, ScriptedProvider, controlled_stream, erroring_stream, model_info, ok_stream,
};

#[tokio::test]
async fn refused_resume_cannot_recover_the_live_writers_run() {
    let store = temp_store("exclusive-recovery");
    let model = model_info("model", BuiltinProvider::Anthropic);
    let (stream, _tx) = controlled_stream();
    let build = |scripts| {
        Runtime::empty_builder()
            .with_store(store.clone())
            .with_provider_instance(ScriptedProvider::new(
                BuiltinProvider::Anthropic,
                vec![model.clone()],
                scripts,
            ))
            .build()
            .unwrap()
    };
    let first = build(vec![stream]);
    let second = build(vec![]);
    let mut agent = first.spawn("agent", model.clone()).unwrap();
    let id = agent.id().to_owned();
    let mut snapshot = agent.watch_snapshot();
    {
        let run = agent.send(vec![ContentBlock::text("still running")]);
        tokio::select! {
            _ = run => panic!("stream unexpectedly completed"),
            () = wait_for_status(&mut snapshot, AgentStatus::Streaming) => {}
        }
    }
    let journal = || store.load_agent(&id).unwrap().unwrap().memory;
    let before = journal();
    assert!(before.run.is_some());
    for error in [
        second.resume_agent(&id).err(),
        second.resume_session(&id).err(),
        second.resume("default").err(),
        second.resume_all().err(),
    ] {
        assert!(matches!(
            error,
            Some(crate::error::RuntimeError::LeaseUnavailable(_))
        ));
    }
    let after = journal();
    assert_eq!(after.revision, before.revision);
    assert_eq!(after.transcript, before.transcript);
    assert_eq!(after.run.unwrap().run_id, before.run.unwrap().run_id);
    drop(agent);
    let resumed = second.resume_agent(&id).unwrap();
    assert!(resumed.history().is_empty());
    assert!(journal().run.is_none());
}

#[test]
fn failed_admission_releases_the_claim_and_old_drop_cannot_unlock_a_successor() {
    let store = temp_store("lease-generations");
    let build = |provider| {
        Runtime::empty_builder()
            .with_store(store.clone())
            .with_provider_instance(ScriptedProvider::new(provider, vec![], vec![]))
            .build()
            .unwrap()
    };
    let first = build(BuiltinProvider::Anthropic);
    let missing = build(BuiltinProvider::OpenAI);
    let agent = first
        .spawn("owner", model_info("model", BuiltinProvider::Anthropic))
        .unwrap();
    let id = agent.id().to_owned();
    drop(agent);
    assert!(matches!(
        missing.resume_agent(&id),
        Err(crate::error::RuntimeError::ProviderNotFound(_))
    ));
    let old = first.resume_agent(&id).unwrap();
    clear_leases(&store);
    let second = build(BuiltinProvider::Anthropic);
    let current = second.resume_agent(&id).unwrap();
    for write in [
        old.persist_agent_record(),
        old.runtime
            .store()
            .save_agent_memory(&id, old.memory.state()),
        old.runtime.store().start_run(&id).map(drop),
    ] {
        assert!(matches!(
            write,
            Err(crate::error::RuntimeError::LeaseUnavailable(_))
        ));
    }
    current.persist_agent_record().unwrap();
    drop(old);
    assert!(matches!(
        first.resume_agent(&id),
        Err(crate::error::RuntimeError::LeaseUnavailable(_))
    ));
    drop(current);
    first.resume_agent(&id).unwrap();
}

#[test]
fn reset_revokes_a_volatile_writer() {
    let store = crate::runtime::VolatileRuntimeStore::new();
    let mock = crate::test::MockRuntime::builder()
        .with_store(store.clone())
        .build()
        .unwrap();
    let stale = mock.runtime().spawn("old", mock.model()).unwrap();
    store.reset();
    assert!(matches!(
        stale.persist_agent_record(),
        Err(crate::error::RuntimeError::LeaseUnavailable(_))
    ));
    assert!(store.list_agents().unwrap().is_empty());
}

#[tokio::test]
async fn runtime_startup_preserves_memory_until_resume_and_resume_rolls_back_pending_turn() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let store = temp_store("pending-recovery");
    let (script, tx) = controlled_stream();
    let provider = ScriptedProvider::new(
        BuiltinProvider::Anthropic,
        vec![model.clone()],
        vec![script],
    );

    let runtime = Runtime::empty_builder()
        .with_store(store.clone())
        .with_provider_instance(provider)
        .build()
        .expect("build runtime");
    let agent = runtime.spawn("agent", model.clone()).expect("spawn agent");
    let agent_id = agent.id().to_string();
    let mut snapshot = agent.watch_snapshot();

    let send_task = tokio::spawn(async move {
        let mut agent = agent;
        let result = agent
            .send(vec![ContentBlock::Text {
                text: "hello".to_string(),
            }])
            .await;
        (agent, result)
    });

    wait_for_status(&mut snapshot, AgentStatus::Streaming).await;
    tx.send(Ok(ProviderEvent::MessageStarted {
        id: "msg-1".to_string(),
        model: model.id.clone(),
        role: Role::Assistant,
    }))
    .expect("message started");
    snapshot.changed().await.expect("snapshot changed");

    tx.send(Ok(ProviderEvent::ContentBlockStarted {
        index: 0,
        kind: ContentBlockStart::Text,
    }))
    .expect("block started");
    snapshot.changed().await.expect("snapshot changed");

    tx.send(Ok(ProviderEvent::ContentBlockDelta {
        index: 0,
        delta: ContentBlockDelta::Text("Hel".to_string()),
    }))
    .expect("delta");
    snapshot.changed().await.expect("snapshot changed");
    assert_eq!(snapshot.borrow().current_text, "Hel");

    send_task.abort();
    let _ = send_task.await;
    clear_leases(&store);

    let reboot_runtime = Runtime::empty_builder()
        .with_store(store.clone())
        .with_provider_instance(ScriptedProvider::new(
            BuiltinProvider::Anthropic,
            vec![model.clone()],
            Vec::new(),
        ))
        .build()
        .expect("rebuild runtime");

    let persisted_before_resume = store
        .load_agent(&agent_id)
        .expect("load interrupted state")
        .expect("agent state");
    assert_eq!(
        persisted_before_resume
            .memory
            .pending_turn
            .as_ref()
            .expect("pending turn persisted")
            .current_text,
        "Hel"
    );

    let resumed = reboot_runtime
        .resume_agent(&agent_id)
        .expect("resume interrupted agent");
    assert!(resumed.history().is_empty());
    assert_eq!(
        resumed.watch_snapshot().borrow().status,
        AgentStatus::Interrupted
    );
    assert!(resumed.watch_snapshot().borrow().current_text.is_empty());

    let persisted_after_resume = store
        .load_agent(&agent_id)
        .expect("load recovered state")
        .expect("agent state");
    assert!(persisted_after_resume.memory.pending_turn.is_none());
    assert!(persisted_after_resume.memory.run.is_none());
    assert!(persisted_after_resume.memory.transcript.is_empty());
}

#[tokio::test]
async fn aborted_partial_thinking_stream_rolls_back_instead_of_persisting_empty_signature() {
    let provider_id = ProviderId::new("anthropic-edge");
    let model = model_info("claude-requested", provider_id.clone());
    let store = temp_store("aborted-thinking");
    let provider = ScriptedProvider::new(
        provider_id.clone(),
        vec![model.clone()],
        vec![erroring_stream(
            vec![
                ProviderEvent::MessageStarted {
                    id: "msg-thinking".to_string(),
                    model: model.id.clone(),
                    role: Role::Assistant,
                },
                ProviderEvent::ContentBlockStarted {
                    index: 0,
                    kind: ContentBlockStart::Thinking {
                        encrypted_content: None,
                        id: None,
                        provenance: Some(ReasoningProvenance {
                            provider: provider_id,
                            model: model.id.clone(),
                            format: ReasoningFormat::AnthropicSigned,
                        }),
                        redacted: false,
                    },
                },
                ProviderEvent::ContentBlockDelta {
                    index: 0,
                    delta: ContentBlockDelta::ThinkingText("partial chain".to_string()),
                },
                ProviderEvent::ContentBlockStopped { index: 0 },
            ],
            crate::ProviderError::MalformedStream("aborted".to_string()),
        )],
    );
    let runtime = Runtime::empty_builder()
        .with_store(store.clone())
        .with_provider_instance(provider)
        .build()
        .expect("build runtime");
    let mut agent = runtime.spawn("agent", model).expect("spawn agent");
    let agent_id = agent.id().to_string();

    agent
        .send(vec![ContentBlock::text("hello")])
        .await
        .expect_err("aborted stream should fail");

    assert!(agent.history().is_empty());
    let persisted = store
        .load_agent(&agent_id)
        .expect("load agent")
        .expect("persisted agent");
    assert!(persisted.memory.transcript.is_empty());
}

#[tokio::test]
async fn resume_agent_keeps_committed_transcript_when_tool_execution_was_interrupted() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let store = temp_store("committed-recovery");
    let tool_started = Arc::new(Notify::new());
    let tool_release = Arc::new(Notify::new());
    let provider = ScriptedProvider::new(
        BuiltinProvider::Anthropic,
        vec![model.clone()],
        vec![tool_use_stream(
            &model.id,
            "tool-1",
            "blocking_tool",
            r#"{"value":"hi"}"#,
        )],
    );

    let runtime = Runtime::empty_builder()
        .with_store(store.clone())
        .with_provider_instance(provider)
        .with_tool(BlockingTool {
            started: tool_started.clone(),
            release: tool_release,
        })
        .build()
        .expect("build runtime");
    let agent = runtime.spawn("agent", model.clone()).expect("spawn agent");
    let agent_id = agent.id().to_string();

    let send_task = tokio::spawn(async move {
        let mut agent = agent;
        let result = agent
            .send(vec![ContentBlock::Text {
                text: "hello".to_string(),
            }])
            .await;
        (agent, result)
    });

    tool_started.notified().await;
    send_task.abort();
    let _ = send_task.await;
    clear_leases(&store);

    let persisted_before_resume = store
        .load_agent(&agent_id)
        .expect("load interrupted state")
        .expect("agent state");
    assert!(persisted_before_resume.memory.pending_turn.is_none());
    assert!(
        persisted_before_resume
            .memory
            .run
            .as_ref()
            .expect("run metadata")
            .assistant_committed
    );

    let reboot_provider = ScriptedProvider::new(
        BuiltinProvider::Anthropic,
        vec![model.clone()],
        vec![text_stream(&model.id, "checked; done")],
    );
    let reboot_runtime = Runtime::empty_builder()
        .with_store(store.clone())
        .with_provider_instance(reboot_provider.clone())
        .build()
        .expect("rebuild runtime");
    let mut resumed = reboot_runtime
        .resume_agent(&agent_id)
        .expect("resume interrupted agent");

    assert_eq!(
        resumed.watch_snapshot().borrow().status,
        AgentStatus::Interrupted
    );
    assert!(resumed.has_interrupted_turn());
    assert_eq!(resumed.history().len(), 3, "the running call was closed");
    assert_eq!(
        resumed.history()[0],
        Message::user(ContentBlock::text("hello"))
    );
    assert!(matches!(
        &resumed.history()[1].content[0],
        ContentBlock::ToolUse { name, .. } if name == "blocking_tool"
    ));
    assert!(matches!(
        &resumed.history()[2].content[..],
        [ContentBlock::ToolResult { tool_use_id, is_error: true, content }]
            if tool_use_id == "tool-1" && content.to_string().contains("effect is unknown")
    ));

    let persisted_after_resume = store
        .load_agent(&agent_id)
        .expect("load recovered state")
        .expect("agent state");
    assert!(persisted_after_resume.memory.run.is_none());
    assert!(persisted_after_resume.memory.recovery.interrupted_turn);
    assert_eq!(persisted_after_resume.memory.transcript.len(), 3);

    assert!(
        matches!(
            resumed.resume().await,
            Err(crate::runtime::RuntimeError::NoResumableTurn)
        ),
        "the prompt is already in the transcript; replaying it would ask twice"
    );

    let answer = resumed
        .continue_interrupted(crate::runtime::RunOptions::default())
        .await
        .expect("continue the interrupted turn");
    assert_eq!(
        answer,
        Message::assistant(ContentBlock::text("checked; done"))
    );
    assert!(!resumed.has_interrupted_turn());
    assert_eq!(resumed.history().len(), 4, "no user message was appended");
    assert_eq!(
        resumed.watch_snapshot().borrow().status,
        AgentStatus::Finished
    );

    let requests = reboot_provider.recorded_requests().await;
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].messages.last().map(|message| &message.role),
        Some(&Role::User),
        "the model is asked with the closed call as the transcript's end"
    );
    assert!(
        matches!(
            resumed.continue_interrupted(Default::default()).await,
            Err(crate::runtime::RuntimeError::NoInterruptedTurn)
        ),
        "a finished turn has nothing to continue"
    );
    let persisted_after_continue = store
        .load_agent(&agent_id)
        .expect("load continued state")
        .expect("agent state");
    assert!(!persisted_after_continue.memory.recovery.interrupted_turn);
}

#[tokio::test]
async fn a_crash_after_tool_results_continues_without_running_the_tool_again() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let store = temp_store("results-recovery");
    let provider = ScriptedProvider::new(
        BuiltinProvider::Anthropic,
        vec![model.clone()],
        vec![
            tool_use_stream(&model.id, "tool-1", "details_tool", "{}"),
            super::support::StreamScript::Pending,
        ],
    );
    let runtime = Runtime::empty_builder()
        .with_store(store.clone())
        .with_provider_instance(provider.clone())
        .with_tool(DetailsTool)
        .build()
        .expect("build runtime");
    let agent = runtime.spawn("agent", model.clone()).expect("spawn agent");
    let agent_id = agent.id().to_string();

    let send_task = tokio::spawn(async move {
        let mut agent = agent;
        let _ = agent.send(vec![ContentBlock::text("hello")]).await;
    });
    // The second request is the model being asked to answer the result.
    wait_for_recorded_requests(&provider, 2).await;
    send_task.abort();
    let _ = send_task.await;
    clear_leases(&store);

    let reboot_provider = ScriptedProvider::new(
        BuiltinProvider::Anthropic,
        vec![model.clone()],
        vec![text_stream(&model.id, "done")],
    );
    let reboot_runtime = Runtime::empty_builder()
        .with_store(store.clone())
        .with_provider_instance(reboot_provider.clone())
        .build()
        .expect("rebuild runtime");
    let mut resumed = reboot_runtime
        .resume_agent(&agent_id)
        .expect("resume interrupted agent");

    assert!(resumed.has_interrupted_turn());
    assert_eq!(resumed.history().len(), 3, "the real result is kept");
    assert!(matches!(
        &resumed.history()[2].content[..],
        [ContentBlock::ToolResult { is_error: false, content, .. }]
            if *content == "tool output"
    ));

    let answer = resumed
        .continue_interrupted(Default::default())
        .await
        .expect("continue");
    assert_eq!(answer, Message::assistant(ContentBlock::text("done")));
    assert_eq!(resumed.history().len(), 4);
    assert_eq!(reboot_provider.recorded_requests().await.len(), 1);
}

#[test]
fn resumed_session_exposes_the_persisted_agent_config() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let store = temp_store("session-config");
    let config = AgentConfig {
        system: Some("persist this exact system prompt".to_string()),
        temperature: Some(0.25),
        max_output_tokens: Some(1_234),
        metadata: BTreeMap::from([("scope".to_string(), "resumed-session".to_string())]),
        ..AgentConfig::default()
    };
    let serialized_config = serde_json::to_value(&config).expect("serialize original agent config");

    let agent_id = {
        let runtime = Runtime::empty_builder()
            .with_store(store.clone())
            .with_provider_instance(ScriptedProvider::new(
                BuiltinProvider::Anthropic,
                vec![model.clone()],
                Vec::new(),
            ))
            .build()
            .expect("build runtime");
        let session = runtime
            .create_session_with_config("configured", model.clone(), config)
            .expect("create configured session");
        session.agent_id().to_string()
    };

    let reboot_runtime = Runtime::empty_builder()
        .with_store(store)
        .with_provider_instance(ScriptedProvider::new(
            BuiltinProvider::Anthropic,
            vec![model],
            Vec::new(),
        ))
        .build()
        .expect("rebuild runtime");
    let resumed = reboot_runtime
        .resume_session(&agent_id)
        .expect("resume configured session");

    assert_eq!(
        serde_json::to_value(resumed.config()).expect("serialize resumed agent config"),
        serialized_config
    );
}

#[tokio::test]
async fn resume_all_rebuilds_agents_from_agent_memory() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let store = temp_store("resume-all");
    let runtime = Runtime::empty_builder()
        .with_store(store.clone())
        .with_provider_instance(ScriptedProvider::new(
            BuiltinProvider::Anthropic,
            vec![model.clone()],
            vec![text_stream(&model.id, "done")],
        ))
        .build()
        .expect("build runtime");
    let mut agent = runtime.spawn("agent", model.clone()).expect("spawn agent");
    let agent_id = agent.id().to_string();

    agent
        .send(vec![ContentBlock::Text {
            text: "hello".to_string(),
        }])
        .await
        .expect("send");
    clear_leases(&store);

    let reboot_runtime = Runtime::empty_builder()
        .with_store(store.clone())
        .with_provider_instance(ScriptedProvider::new(
            BuiltinProvider::Anthropic,
            vec![model],
            Vec::new(),
        ))
        .build()
        .expect("rebuild runtime");
    let resumed = reboot_runtime.resume_all().expect("resume all");

    assert_eq!(resumed.len(), 1);
    assert_eq!(resumed[0].id(), agent_id);
    assert_eq!(resumed[0].history().len(), 2);
    assert_eq!(
        resumed[0].last_message(),
        Some(&Message::assistant(ContentBlock::text("done")))
    );
}

#[test]
fn resume_all_preserves_heterogeneous_runtime_identifiers_on_write() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let store = temp_store("resume-all-runtime-identifiers");
    let first_id = mint_agent(&store, &model, "workspace-a", "agent-a");
    let second_id = mint_agent(&store, &model, "workspace-b", "agent-b");
    let runtime = runtime_with_identifier(&store, &model, "reboot-runtime");

    let mut resumed = runtime.resume_all().expect("resume every agent");
    assert_eq!(resumed.len(), 2);
    for agent in &mut resumed {
        let name = format!("{} resumed", agent.name());
        agent.set_name(name).expect("persist resumed agent");
    }

    assert_eq!(persisted_agent_ids(&runtime, "workspace-a"), vec![first_id]);
    assert_eq!(
        persisted_agent_ids(&runtime, "workspace-b"),
        vec![second_id]
    );
    assert!(persisted_agent_ids(&runtime, "reboot-runtime").is_empty());
}

#[tokio::test]
async fn signed_and_redacted_thinking_survive_commit_persist_resume_and_replay() {
    let provider_id = ProviderId::new("anthropic-edge");
    let model = model_info("claude-requested", provider_id.clone());
    let store = temp_store("thinking-replay");
    let expected_thinking = vec![
        ContentBlock::Thinking {
            thinking: "private chain".to_string(),
            signature: Some("opaque-signature".to_string()),
            encrypted_content: None,
            id: None,
            provenance: Some(ReasoningProvenance {
                provider: provider_id.clone(),
                model: model.id.clone(),
                format: ReasoningFormat::AnthropicSigned,
            }),
            redacted: false,
        },
        ContentBlock::Thinking {
            thinking: String::new(),
            signature: Some("opaque-redacted-data".to_string()),
            encrypted_content: None,
            id: None,
            provenance: Some(ReasoningProvenance {
                provider: provider_id.clone(),
                model: model.id.clone(),
                format: ReasoningFormat::AnthropicSigned,
            }),
            redacted: true,
        },
    ];
    let first_provider = ScriptedProvider::new(
        provider_id.clone(),
        vec![model.clone()],
        vec![thinking_stream(
            &provider_id,
            &model.id,
            "private chain",
            "opaque-signature",
            "opaque-redacted-data",
            "visible answer",
        )],
    );
    let runtime = Runtime::empty_builder()
        .with_store(store.clone())
        .with_provider_instance(first_provider)
        .build()
        .expect("build runtime");
    let mut agent = runtime.spawn("agent", model.clone()).expect("spawn agent");
    let agent_id = agent.id().to_string();

    let response = agent
        .send(vec![ContentBlock::text("hello")])
        .await
        .expect("commit thinking response");
    assert_eq!(&response.content[..2], expected_thinking.as_slice());
    assert_eq!(response.text(), "visible answer");

    let persisted = store
        .load_agent(&agent_id)
        .expect("load agent")
        .expect("persisted agent");
    let persisted_assistant = persisted
        .memory
        .transcript
        .to_messages()
        .into_iter()
        .find(|message| message.role == Role::Assistant)
        .expect("persisted assistant message");
    assert_eq!(
        &persisted_assistant.content[..2],
        expected_thinking.as_slice()
    );
    clear_leases(&store);

    let replay_provider = ScriptedProvider::new(
        provider_id,
        vec![model.clone()],
        vec![text_stream(&model.id, "continued")],
    );
    let reboot_runtime = Runtime::empty_builder()
        .with_store(store)
        .with_provider_instance(replay_provider.clone())
        .build()
        .expect("rebuild runtime");
    let mut resumed = reboot_runtime
        .resume_agent(&agent_id)
        .expect("resume persisted agent");

    resumed
        .send(vec![ContentBlock::text("continue")])
        .await
        .expect("replay persisted thinking");
    let requests = replay_provider.recorded_requests().await;
    let replayed_assistant = requests[0]
        .messages
        .iter()
        .find(|message| message.role == Role::Assistant)
        .expect("replayed assistant message");
    assert_eq!(
        &replayed_assistant.content[..2],
        expected_thinking.as_slice()
    );
}

#[tokio::test]
async fn responses_reasoning_and_paired_tool_ids_survive_agent_replay() {
    let provider_id = ProviderId::new("openai-edge");
    let model = model_info("gpt-requested", provider_id.clone());
    let provider = ScriptedProvider::new(
        provider_id.clone(),
        vec![model.clone()],
        vec![
            responses_reasoning_tool_stream(&provider_id, &model.id),
            text_stream(&model.id, "done"),
        ],
    );
    let runtime = Runtime::empty_builder()
        .with_store(temp_store("responses-reasoning-replay"))
        .with_provider_instance(provider.clone())
        .with_tool(DetailsTool)
        .build()
        .expect("build runtime");
    let mut agent = runtime.spawn("agent", model).expect("spawn agent");

    agent
        .send(vec![ContentBlock::text("use the tool")])
        .await
        .expect("Responses reasoning tool loop should complete");

    let requests = provider.recorded_requests().await;
    assert_eq!(requests.len(), 2);
    let replayed_assistant = requests[1]
        .messages
        .iter()
        .find(|message| message.role == Role::Assistant)
        .expect("assistant reasoning turn should replay");
    assert!(matches!(
        &replayed_assistant.content[0],
        ContentBlock::Thinking {
            id: Some(id),
            encrypted_content: Some(encrypted_content),
            ..
        } if id == "rs_1" && encrypted_content == "encrypted-1"
    ));
    assert!(matches!(
        &replayed_assistant.content[1],
        ContentBlock::ToolUse { id, .. } if id == "call_1|fc_1"
    ));
    assert!(requests[1].messages.iter().any(|message| {
        message.content.iter().any(|block| {
            matches!(
                block,
                ContentBlock::ToolResult { tool_use_id, .. } if tool_use_id == "call_1|fc_1"
            )
        })
    }));
}

// M3 test 1: `ToolOutput::details` survives a real restart — persisted to
// the SQLite `agent_memory` row by a live tool round, then recovered by a
// brand new `AgentMemory` built from `RuntimeStore::load_agent` (the same
// `resume_all` path every crash-recovery test in this file exercises),
// keyed by the originating `tool_use_id`.
#[tokio::test]
async fn resumed_agent_keeps_tool_result_details_after_restart() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let store = temp_store("resume-details");
    let runtime = Runtime::empty_builder()
        .with_store(store.clone())
        .with_provider_instance(ScriptedProvider::new(
            BuiltinProvider::Anthropic,
            vec![model.clone()],
            vec![
                tool_use_stream(&model.id, "call-1", "details_tool", r#"{}"#),
                text_stream(&model.id, "done"),
            ],
        ))
        .with_tool(DetailsTool)
        .build()
        .expect("build runtime");
    let mut agent = runtime.spawn("agent", model.clone()).expect("spawn agent");
    let agent_id = agent.id().to_string();

    agent
        .send(vec![ContentBlock::Text {
            text: "run the details tool".to_string(),
        }])
        .await
        .expect("send");
    clear_leases(&store);

    let reboot_runtime = Runtime::empty_builder()
        .with_store(store)
        .with_provider_instance(ScriptedProvider::new(
            BuiltinProvider::Anthropic,
            vec![model],
            Vec::new(),
        ))
        .build()
        .expect("rebuild runtime");
    let resumed = reboot_runtime.resume_all().expect("resume all");

    assert_eq!(resumed.len(), 1);
    assert_eq!(resumed[0].id(), agent_id);

    let item = resumed[0]
        .transcript()
        .items()
        .iter()
        .find(|item| matches!(item.kind, TranscriptKind::ToolExchange { .. }))
        .expect("resumed transcript keeps the tool exchange item");
    assert_eq!(
        item.details(),
        Some(&BTreeMap::from([(
            "call-1".to_string(),
            json!({ "marker": "keep-me" }),
        )]))
    );
}

#[test]
fn resume_agent_paths_preserve_stored_runtime_identifiers_on_write() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let store = temp_store("resume-agent-runtime-identifiers");
    let plain_id = mint_agent(&store, &model, "workspace-plain", "plain");
    let audience_id = mint_agent(&store, &model, "workspace-audience", "audience");
    let runtime = runtime_with_identifier(&store, &model, "reboot-runtime");

    let mut plain = runtime.resume_agent(&plain_id).expect("resume by id");
    let current_audience = ToolAudience::new("current-audience");
    let mut audience = runtime
        .resume_agent_for_audience(&audience_id, current_audience.clone())
        .expect("resume by id for audience");
    assert_eq!(plain.tool_audience(), None);
    assert_eq!(audience.tool_audience(), Some(&current_audience));

    plain
        .set_name("plain resumed")
        .expect("persist plain agent");
    audience
        .set_name("audience resumed")
        .expect("persist audience agent");

    assert_eq!(
        persisted_agent_ids(&runtime, "workspace-plain"),
        vec![plain_id]
    );
    assert_eq!(
        persisted_agent_ids(&runtime, "workspace-audience"),
        vec![audience_id]
    );
    assert!(persisted_agent_ids(&runtime, "reboot-runtime").is_empty());
}

#[test]
fn resume_filters_agents_by_runtime_identifier() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let store = temp_store("resume-filter");
    let first_a_id = mint_agent(&store, &model, "session-a", "agent-a-1");
    let second_a_id = mint_agent(&store, &model, "session-a", "agent-a-2");
    let agent_b_id = mint_agent(&store, &model, "session-b", "agent-b");
    let runtime = runtime_with_identifier(&store, &model, "reboot-runtime");

    let mut resumed_a = runtime.resume("session-a").expect("resume session-a");
    assert_eq!(resumed_a.len(), 2);
    for agent in &mut resumed_a {
        let name = format!("{} resumed", agent.name());
        agent.set_name(name).expect("persist filtered agent");
    }

    let bulk_audience = ToolAudience::new("bulk-current");
    let mut resumed_b = runtime
        .resume_for_audience("session-b", bulk_audience.clone())
        .expect("resume session-b for audience");
    assert_eq!(resumed_b.len(), 1);
    assert_eq!(resumed_b[0].tool_audience(), Some(&bulk_audience));
    resumed_b[0]
        .set_name("agent-b resumed")
        .expect("persist audience-filtered agent");

    assert_eq!(
        persisted_agent_ids(&runtime, "session-a"),
        vec![first_a_id, second_a_id]
    );
    assert_eq!(persisted_agent_ids(&runtime, "session-b"), vec![agent_b_id]);
    assert!(persisted_agent_ids(&runtime, "reboot-runtime").is_empty());
}

#[tokio::test]
async fn list_persisted_agents_includes_teammates_for_runtime() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let store = temp_store("persisted-agent-list");
    let runtime_identifier = "persisted-agent-list";

    let runtime = Runtime::builder()
        .with_runtime_identifier(runtime_identifier)
        .with_store(store.clone())
        .with_provider_instance(ScriptedProvider::new(
            BuiltinProvider::Anthropic,
            vec![model.clone()],
            Vec::new(),
        ))
        .build()
        .expect("build runtime");
    let mut lead = runtime
        .spawn_with_config(
            "lead",
            model,
            AgentConfig {
                team: team_config(temp_team_dir("persisted-agent-list-team")),
                ..Default::default()
            },
        )
        .expect("spawn lead");
    lead.spawn_teammate("alice", "researcher", None)
        .await
        .expect("spawn teammate");

    let persisted = runtime
        .list_persisted_agents(runtime_identifier)
        .expect("list persisted agents");
    assert_eq!(persisted.len(), 2);
    assert_eq!(persisted[0].name, "lead");
    assert!(!persisted[0].is_teammate);
    assert_eq!(persisted[1].name, "alice");
    assert!(persisted[1].is_teammate);
}

#[tokio::test]
async fn dropping_runtime_releases_agent_lease_for_next_resume() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let store = temp_store("lease-release");

    let runtime = Runtime::empty_builder()
        .with_runtime_identifier("lease-release")
        .with_store(store.clone())
        .with_provider_instance(ScriptedProvider::new(
            BuiltinProvider::Anthropic,
            vec![model.clone()],
            vec![text_stream(&model.id, "done")],
        ))
        .build()
        .expect("build runtime");
    let mut agent = runtime.spawn("agent", model.clone()).expect("spawn agent");
    let agent_id = agent.id().to_string();

    agent
        .send(vec![ContentBlock::Text {
            text: "hello".to_string(),
        }])
        .await
        .expect("send");
    drop(agent);
    drop(runtime);

    let reboot_runtime = Runtime::empty_builder()
        .with_runtime_identifier("lease-release")
        .with_store(store)
        .with_provider_instance(ScriptedProvider::new(
            BuiltinProvider::Anthropic,
            vec![model],
            Vec::new(),
        ))
        .build()
        .expect("rebuild runtime");

    let resumed = reboot_runtime
        .resume("lease-release")
        .expect("resume runtime after drop");
    assert_eq!(resumed.len(), 1);
    assert_eq!(resumed[0].id(), agent_id);
}

#[tokio::test]
async fn resume_revives_persisted_teammate_actors_for_lead_runtime() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let store = temp_store("teammate-revive-resume");
    let runtime_identifier = "teammate-revive";

    let initial_runtime = Runtime::builder()
        .with_runtime_identifier(runtime_identifier)
        .with_store(store.clone())
        .with_provider_instance(ScriptedProvider::new(
            BuiltinProvider::Anthropic,
            vec![model.clone()],
            Vec::new(),
        ))
        .build()
        .expect("build initial runtime");
    let mut lead = initial_runtime
        .spawn_with_config(
            "lead",
            model.clone(),
            AgentConfig {
                team: team_config(temp_team_dir("resume-revive-team")),
                ..Default::default()
            },
        )
        .expect("spawn lead");
    lead.spawn_teammate("alice", "researcher", None)
        .await
        .expect("spawn teammate");
    drop(lead);
    drop(initial_runtime);
    clear_leases(&store);

    let provider = ScriptedProvider::new(
        BuiltinProvider::Anthropic,
        vec![model.clone()],
        vec![
            tool_use_stream(
                &model.id,
                "revived-send",
                "team_send",
                r#"{"to":"lead","content":"revived and responsive"}"#,
            ),
            text_stream(&model.id, "done"),
            text_stream(&model.id, "checked"),
        ],
    );
    let provider_handle = provider.clone();
    let runtime = Runtime::builder()
        .with_runtime_identifier(runtime_identifier)
        .with_store(store)
        .with_provider_instance(provider)
        .build()
        .expect("build resumed runtime");

    let mut resumed = runtime.resume(runtime_identifier).expect("resume runtime");
    assert_eq!(resumed.len(), 1);
    let mut lead = resumed.pop().expect("lead agent");
    assert!(!lead.is_teammate());

    lead.send_team_message("alice", "Ping me after restart")
        .expect("send team message");
    wait_for_recorded_requests(&provider_handle, 2).await;
    wait_for_teammate_status(&lead, TeamMemberStatus::Idle).await;

    lead.send(vec![ContentBlock::Text {
        text: "status?".to_string(),
    }])
    .await
    .expect("send status check");

    let requests = provider_handle.recorded_requests().await;
    assert_eq!(requests.len(), 3);
    let inbox = latest_team_inbox_text(&requests[2]).expect("team inbox");
    assert!(inbox.contains("alice"));
    assert!(inbox.contains("revived and responsive"));
}

#[tokio::test]
async fn resume_wakes_revived_teammate_for_persisted_inbox_work() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let store = temp_store("teammate-revive-pending-inbox");
    let runtime_identifier = "teammate-revive-pending-inbox";
    let team_dir = temp_team_dir("resume-pending-inbox-team");

    let initial_runtime = Runtime::builder()
        .with_runtime_identifier(runtime_identifier)
        .with_store(store.clone())
        .with_provider_instance(ScriptedProvider::new(
            BuiltinProvider::Anthropic,
            vec![model.clone()],
            Vec::new(),
        ))
        .build()
        .expect("build initial runtime");
    let mut lead = initial_runtime
        .spawn_with_config(
            "lead",
            model.clone(),
            AgentConfig {
                team: team_config(team_dir.clone()),
                ..Default::default()
            },
        )
        .expect("spawn lead");
    lead.spawn_teammate("alice", "researcher", None)
        .await
        .expect("spawn teammate");
    drop(lead);
    drop(initial_runtime);
    clear_leases(&store);

    <PersistentStore as TeamStore>::append_team_message(
        &store,
        team_dir.as_path(),
        "alice",
        &TeamMessage::message(
            "lead".to_string(),
            "Handle this persisted inbox work after restart".to_string(),
        ),
    )
    .expect("append persisted inbox message");

    let provider = ScriptedProvider::new(
        BuiltinProvider::Anthropic,
        vec![model.clone()],
        vec![
            tool_use_stream(
                &model.id,
                "persisted-inbox-send",
                "team_send",
                r#"{"to":"lead","content":"processed persisted inbox"}"#,
            ),
            text_stream(&model.id, "done"),
        ],
    );
    let provider_handle = provider.clone();
    let runtime = Runtime::builder()
        .with_runtime_identifier(runtime_identifier)
        .with_store(store)
        .with_provider_instance(provider)
        .build()
        .expect("build resumed runtime");

    let mut resumed = runtime.resume(runtime_identifier).expect("resume runtime");
    assert_eq!(resumed.len(), 1);
    let lead = resumed.pop().expect("lead agent");
    assert!(!lead.is_teammate());

    wait_for_recorded_requests(&provider_handle, 2).await;
    wait_for_teammate_status(&lead, TeamMemberStatus::Idle).await;

    let requests = provider_handle.recorded_requests().await;
    assert_eq!(requests.len(), 2);
    let inbox = latest_team_inbox_text(&requests[0]).expect("team inbox");
    assert!(inbox.contains("Handle this persisted inbox work after restart"));
}

/// A tool that returns opaque `ToolOutput::details` metadata, used to prove
/// details survive a real restart (persist/reload through the SQLite store).
struct DetailsTool;

#[async_trait]
impl ToolDefinition for DetailsTool {
    fn descriptor(&self) -> ToolSpec {
        ToolSpec::builder("details_tool")
            .description("test tool: returns opaque details metadata")
            .input_schema(json!({
                "type": "object",
                "properties": {}
            }))
            .side_effect_level(ToolSideEffectLevel::None)
            .durability(ToolDurability::ReplaySafe)
            .build()
    }
}

#[async_trait]
impl ToolExecutor for DetailsTool {
    async fn execute_mut_output(
        &self,
        _ctx: ToolContext<'_>,
        _input: Value,
    ) -> Result<ToolOutput, String> {
        Ok(ToolOutput::text("tool output").with_details(json!({ "marker": "keep-me" })))
    }
}

struct BlockingTool {
    started: Arc<Notify>,
    release: Arc<Notify>,
}

#[async_trait]
impl ToolDefinition for BlockingTool {
    fn descriptor(&self) -> ToolSpec {
        ToolSpec::builder("blocking_tool")
            .description("blocks until released")
            .input_schema(json!({
                "type": "object",
                "properties": {
                    "value": { "type": "string" }
                }
            }))
            .side_effect_level(ToolSideEffectLevel::None)
            .durability(ToolDurability::ReplaySafe)
            .build()
    }
}

#[async_trait]
impl ToolExecutor for BlockingTool {
    async fn execute_mut(&self, _ctx: ToolContext<'_>, _input: Value) -> ToolResult {
        self.started.notify_one();
        self.release.notified().await;
        Ok("released".to_string())
    }
}

async fn wait_for_status(receiver: &mut watch::Receiver<AgentSnapshot>, status: AgentStatus) {
    loop {
        if receiver.borrow().status == status {
            return;
        }
        receiver.changed().await.expect("snapshot changed");
    }
}

async fn wait_for_teammate_status(agent: &crate::agent::Agent, status: TeamMemberStatus) {
    let mut receiver = agent.watch_snapshot();
    loop {
        if receiver
            .borrow()
            .teammates
            .iter()
            .any(|teammate| teammate.name == "alice" && teammate.status == status)
        {
            return;
        }
        receiver.changed().await.expect("snapshot changed");
    }
}

fn tool_use_stream(
    model: &str,
    id: &str,
    name: &str,
    input_json: &str,
) -> super::support::StreamScript {
    ok_stream(vec![
        ProviderEvent::MessageStarted {
            id: format!("msg-{id}"),
            model: model.to_string(),
            role: Role::Assistant,
        },
        ProviderEvent::ContentBlockStarted {
            index: 0,
            kind: ContentBlockStart::ToolUse {
                id: id.to_string(),
                name: name.to_string(),
            },
        },
        ProviderEvent::ContentBlockDelta {
            index: 0,
            delta: ContentBlockDelta::ToolUseInputJson(input_json.to_string()),
        },
        ProviderEvent::ContentBlockStopped { index: 0 },
        ProviderEvent::MessageStopped,
    ])
}

fn text_stream(model: &str, text: &str) -> super::support::StreamScript {
    ok_stream(vec![
        ProviderEvent::MessageStarted {
            id: format!("msg-{text}"),
            model: model.to_string(),
            role: Role::Assistant,
        },
        ProviderEvent::ContentBlockStarted {
            index: 0,
            kind: ContentBlockStart::Text,
        },
        ProviderEvent::ContentBlockDelta {
            index: 0,
            delta: ContentBlockDelta::Text(text.to_string()),
        },
        ProviderEvent::ContentBlockStopped { index: 0 },
        ProviderEvent::MessageStopped,
    ])
}

fn thinking_stream(
    provider: &ProviderId,
    model: &str,
    thinking: &str,
    signature: &str,
    redacted_data: &str,
    text: &str,
) -> super::support::StreamScript {
    let provenance = Some(ReasoningProvenance {
        provider: provider.clone(),
        model: model.to_string(),
        format: ReasoningFormat::AnthropicSigned,
    });
    ok_stream(vec![
        ProviderEvent::MessageStarted {
            id: "msg-thinking".to_string(),
            model: model.to_string(),
            role: Role::Assistant,
        },
        ProviderEvent::ContentBlockStarted {
            index: 0,
            kind: ContentBlockStart::Thinking {
                encrypted_content: None,
                id: None,
                provenance: provenance.clone(),
                redacted: false,
            },
        },
        ProviderEvent::ContentBlockDelta {
            index: 0,
            delta: ContentBlockDelta::ThinkingText(thinking.to_string()),
        },
        ProviderEvent::ContentBlockDelta {
            index: 0,
            delta: ContentBlockDelta::ThinkingSignature(signature.to_string()),
        },
        ProviderEvent::ContentBlockStopped { index: 0 },
        ProviderEvent::ContentBlockStarted {
            index: 1,
            kind: ContentBlockStart::Thinking {
                encrypted_content: None,
                id: None,
                provenance,
                redacted: true,
            },
        },
        ProviderEvent::ContentBlockDelta {
            index: 1,
            delta: ContentBlockDelta::ThinkingSignature(redacted_data.to_string()),
        },
        ProviderEvent::ContentBlockStopped { index: 1 },
        ProviderEvent::ContentBlockStarted {
            index: 2,
            kind: ContentBlockStart::Text,
        },
        ProviderEvent::ContentBlockDelta {
            index: 2,
            delta: ContentBlockDelta::Text(text.to_string()),
        },
        ProviderEvent::ContentBlockStopped { index: 2 },
        ProviderEvent::MessageStopped,
    ])
}

fn responses_reasoning_tool_stream(
    provider: &ProviderId,
    model: &str,
) -> super::support::StreamScript {
    ok_stream(vec![
        ProviderEvent::MessageStarted {
            id: "resp-reasoning-tool".to_string(),
            model: model.to_string(),
            role: Role::Assistant,
        },
        ProviderEvent::ContentBlockStarted {
            index: 0,
            kind: ContentBlockStart::Thinking {
                encrypted_content: None,
                id: Some("rs_1".to_string()),
                provenance: Some(ReasoningProvenance {
                    provider: provider.clone(),
                    model: model.to_string(),
                    format: ReasoningFormat::OpenAiEncrypted,
                }),
                redacted: false,
            },
        },
        ProviderEvent::ContentBlockDelta {
            index: 0,
            delta: ContentBlockDelta::ThinkingText("short summary".to_string()),
        },
        ProviderEvent::ContentBlockDelta {
            index: 0,
            delta: ContentBlockDelta::ThinkingEncryptedContent("encrypted-1".to_string()),
        },
        ProviderEvent::ContentBlockStopped { index: 0 },
        ProviderEvent::ContentBlockStarted {
            index: 1,
            kind: ContentBlockStart::ToolUse {
                id: "call_1|fc_1".to_string(),
                name: "details_tool".to_string(),
            },
        },
        ProviderEvent::ContentBlockDelta {
            index: 1,
            delta: ContentBlockDelta::ToolUseInputJson("{}".to_string()),
        },
        ProviderEvent::ContentBlockStopped { index: 1 },
        ProviderEvent::MessageStopped,
    ])
}

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(1);

fn runtime_with_identifier(
    store: &PersistentStore,
    model: &crate::ModelInfo,
    runtime_identifier: &str,
) -> Runtime {
    Runtime::empty_builder()
        .with_runtime_identifier(runtime_identifier)
        .with_store(store.clone())
        .with_provider_instance(ScriptedProvider::new(
            BuiltinProvider::Anthropic,
            vec![model.clone()],
            Vec::new(),
        ))
        .build()
        .expect("build runtime")
}

fn mint_agent(
    store: &PersistentStore,
    model: &crate::ModelInfo,
    runtime_identifier: &str,
    name: &str,
) -> String {
    runtime_with_identifier(store, model, runtime_identifier)
        .spawn(name, model.clone())
        .expect("mint agent")
        .id()
        .to_string()
}

fn persisted_agent_ids(runtime: &Runtime, runtime_identifier: &str) -> Vec<String> {
    runtime
        .list_persisted_agents(runtime_identifier)
        .expect("list persisted agents")
        .into_iter()
        .map(|agent| agent.id)
        .collect()
}

pub(super) fn temp_store(label: &str) -> PersistentStore {
    let unique = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system time")
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "mentra-runtime-resume-{label}-{timestamp}-{unique}.store"
    ));
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create temp dir");
    }
    PersistentStore::new(path)
}

fn temp_team_dir(label: &str) -> std::path::PathBuf {
    let unique = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system time")
        .as_nanos();
    let path =
        std::env::temp_dir().join(format!("mentra-runtime-team-{label}-{timestamp}-{unique}"));
    fs::create_dir_all(&path).expect("create temp team dir");
    path
}

fn team_config(team_dir: std::path::PathBuf) -> TeamConfig {
    TeamConfig {
        team_dir,
        ..Default::default()
    }
}

/// Simulates the previous lease holder having died, so a second runtime on
/// the same store can resume: a SQL DELETE for the SQLite store, dropping
/// the held OS locks for the file store.
#[cfg(feature = "store-sqlite")]
pub(super) fn clear_leases(store: &PersistentStore) {
    let conn = rusqlite::Connection::open(store.path()).expect("open store");
    conn.execute("DELETE FROM leases", [])
        .expect("clear leases");
}

#[cfg(not(feature = "store-sqlite"))]
pub(super) fn clear_leases(store: &PersistentStore) {
    store.release_all_leases();
}

async fn wait_for_recorded_requests(provider: &ScriptedProvider, expected: usize) {
    for _ in 0..250 {
        if provider.recorded_requests().await.len() >= expected {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for {expected} recorded requests");
}

fn latest_team_inbox_text(request: &crate::provider::Request<'_>) -> Option<String> {
    request.messages.iter().rev().find_map(|message| {
        message.content.iter().find_map(|block| match block {
            ContentBlock::Text { text } if text.contains("<team-inbox>") => Some(text.clone()),
            _ => None,
        })
    })
}

#[tokio::test]
async fn reusing_a_live_agent_after_dropping_a_run_matches_reopening_the_journal() {
    use super::support::StreamScript;
    use crate::runtime::{RuntimeError, VolatileRuntimeStore};
    let model = model_info("model", BuiltinProvider::Anthropic);
    let provider = ScriptedProvider::new(
        BuiltinProvider::Anthropic,
        vec![model.clone()],
        vec![
            StreamScript::Pending,
            text_stream(&model.id, "first answer"),
            tool_use_stream(&model.id, "tool", "details_tool", "{}"),
            StreamScript::Pending,
            text_stream(&model.id, "after result"),
            StreamScript::Pending,
            text_stream(&model.id, "on another branch"),
        ],
    );
    let runtime = Runtime::empty_builder()
        .with_store(VolatileRuntimeStore::new())
        .with_provider_instance(provider.clone())
        .with_tool(DetailsTool)
        .build()
        .unwrap();
    let mut agent = runtime.spawn("agent", model).unwrap();
    for (count, question) in [(1, "first question"), (4, "run tool"), (6, "abandoned")] {
        tokio::select! {
            result = agent.send(vec![ContentBlock::text(question)]) => panic!("unexpected result {result:?}"),
            () = wait_for_recorded_requests(&provider, count) => {}
        }
        let before = agent.turn_accounting().unwrap().unwrap();
        match count {
            1 => {
                assert_eq!(agent.resume().await.unwrap().text(), "first answer");
                assert_eq!(agent.transcript().len(), 2);
                assert_eq!(agent.transcript().items()[0].id, before.turn_id.entry_id);
            }
            4 => {
                assert!(agent.has_interrupted_turn());
                assert!(matches!(
                    agent.resume().await,
                    Err(RuntimeError::NoResumableTurn)
                ));
                let answer = agent
                    .continue_interrupted(Default::default())
                    .await
                    .unwrap();
                assert_eq!(answer.text(), "after result");
                assert_eq!(agent.transcript().len(), 6);
                assert_eq!(
                    agent.turn_accounting().unwrap().unwrap().turn_id,
                    before.turn_id
                );
            }
            _ => {
                let first_answer = agent.transcript().items()[1].id.clone();
                agent.branch_from(&first_answer).unwrap();
                assert!(agent.transcript().entry(&before.turn_id.entry_id).is_none());
                assert!(matches!(
                    agent.resume().await,
                    Err(RuntimeError::NoResumableTurn)
                ));
                agent
                    .send(vec![ContentBlock::text("abandoned")])
                    .await
                    .unwrap();
                assert_ne!(
                    agent.turn_accounting().unwrap().unwrap().turn_id,
                    before.turn_id
                );
                assert_eq!(agent.transcript().archived().len(), 4);
                assert_eq!(agent.transcript().len(), 4);
            }
        }
    }
    assert_eq!(provider.recorded_requests().await.len(), 7);
}
