use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::{
    BuiltinProvider, ContentBlock, Message, Role,
    agent::{AgentConfig, CompactionConfig, TaskConfig},
    provider::{ContentBlockDelta, ContentBlockStart, ProviderError, ProviderEvent},
    runtime::{
        NewTask, Runtime, TaskItem, TaskPatch, TaskStatus, TaskStore, task::TASK_REMINDER_TEXT,
    },
};

use super::super::TeammateIdentity;
use super::support::{PersistentStore, ScriptedProvider, erroring_stream, model_info, ok_stream};

#[test]
fn task_board_exposes_typed_lead_operations_and_agent_namespace() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let tasks_dir = temp_tasks_dir("typed-board");
    let runtime = Runtime::builder()
        .with_provider_instance(ScriptedProvider::new(
            BuiltinProvider::Anthropic,
            vec![model.clone()],
            vec![],
        ))
        .build()
        .expect("build runtime");
    let board = runtime.task_board(&tasks_dir);

    let first = board
        .create(NewTask {
            owner: "alice".to_string(),
            ..NewTask::new("design")
        })
        .expect("create first task");
    let second = board
        .create(NewTask {
            working_directory: Some("workspace".to_string()),
            ..NewTask::new("implement")
        })
        .expect("create second task");
    assert_eq!((first.id, second.id), (1, 2));

    let dependent = board
        .add_dependency(first.id, second.id)
        .expect("add dependency");
    assert_eq!(dependent.blocked_by, vec![first.id]);
    assert_eq!(
        board.get(first.id).expect("get first").blocks,
        vec![second.id]
    );
    assert_eq!(board.list().expect("list tasks").len(), 2);

    let unblocked = board
        .remove_dependency(first.id, second.id)
        .expect("remove dependency");
    assert!(unblocked.blocked_by.is_empty());
    let updated = board
        .update(
            second.id,
            TaskPatch {
                status: Some(TaskStatus::InProgress),
                working_directory: Some(None),
                ..TaskPatch::default()
            },
        )
        .expect("update task");
    assert_eq!(updated.status, TaskStatus::InProgress);
    assert_eq!(updated.working_directory, None);

    let deserialized_patch: TaskPatch = serde_json::from_value(serde_json::json!({
        "workingDirectory": null
    }))
    .expect("deserialize explicit task working-directory clear");
    assert_eq!(deserialized_patch.working_directory, Some(None));

    let agent = runtime
        .spawn_with_config("lead", model, task_config(tasks_dir))
        .expect("spawn agent");
    assert_eq!(
        agent.task_board().list().expect("agent board list").len(),
        2
    );
}

#[test]
fn task_board_preserves_teammate_access_and_explicit_lead_claimant() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let tasks_dir = temp_tasks_dir("typed-board-access");
    let runtime = Runtime::builder()
        .with_provider_instance(ScriptedProvider::new(
            BuiltinProvider::Anthropic,
            vec![model.clone()],
            vec![],
        ))
        .build()
        .expect("build runtime");
    let lead_board = runtime.task_board(&tasks_dir);
    let alice_task = lead_board
        .create(NewTask {
            owner: "alice".to_string(),
            ..NewTask::new("alice-owned")
        })
        .expect("create alice task");
    let bob_task = lead_board
        .create(NewTask {
            owner: "bob".to_string(),
            ..NewTask::new("bob-owned")
        })
        .expect("create bob task");
    let unowned = lead_board
        .create(NewTask::new("claimable"))
        .expect("create claimable task");

    let mut alice = runtime
        .spawn_with_config("alice", model, task_config(tasks_dir))
        .expect("spawn alice");
    alice.teammate_identity = Some(TeammateIdentity {
        role: "worker".to_string(),
        lead: "lead".to_string(),
    });
    let alice_board = alice.task_board();

    alice_board
        .update(
            alice_task.id,
            TaskPatch {
                description: Some("mine".to_string()),
                ..TaskPatch::default()
            },
        )
        .expect("update own task");
    assert!(
        alice_board
            .update(
                bob_task.id,
                TaskPatch {
                    description: Some("not mine".to_string()),
                    ..TaskPatch::default()
                },
            )
            .expect_err("cannot update another teammate task")
            .to_string()
            .contains("cannot update")
    );
    assert!(
        alice_board
            .add_dependency(alice_task.id, bob_task.id)
            .expect_err("teammate cannot edit dependencies")
            .to_string()
            .contains("cannot update")
    );
    assert!(
        alice_board
            .claim(Some(unowned.id), "bob")
            .expect_err("teammate cannot pose as bob")
            .to_string()
            .contains("cannot claim a task for")
    );

    let claimed = lead_board
        .claim(Some(unowned.id), "carol")
        .expect("lead board uses explicit claimant");
    assert_eq!(claimed.owner, "carol");
}

#[tokio::test]
async fn task_updates_snapshot_and_persists_for_new_agents() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let tasks_dir = temp_tasks_dir("persist");
    let store = temp_store("persist");
    let provider = ScriptedProvider::new(
        BuiltinProvider::Anthropic,
        vec![model.clone()],
        vec![
            task_tool_stream(
                "tool-1",
                "task_create",
                r#"{"subject":"Plan work","owner":"agent-a"}"#,
            ),
            text_stream("created"),
        ],
    );

    let runtime = Runtime::builder()
        .with_store(store.clone())
        .with_provider_instance(provider)
        .build()
        .expect("build runtime");
    let config = task_config(tasks_dir.clone());
    let mut agent = runtime
        .spawn_with_config("agent", model.clone(), config.clone())
        .expect("spawn agent");

    agent
        .send(vec![ContentBlock::Text {
            text: "start".to_string(),
        }])
        .await
        .expect("send");

    assert_eq!(
        agent.watch_snapshot().borrow().tasks,
        vec![TaskItem {
            id: 1,
            subject: "Plan work".to_string(),
            description: String::new(),
            status: TaskStatus::Pending,
            blocked_by: Vec::new(),
            blocks: Vec::new(),
            owner: "agent-a".to_string(),
            working_directory: None,
        }]
    );
    assert_eq!(
        store
            .load_tasks(tasks_dir.as_path())
            .expect("load persisted tasks")
            .len(),
        1
    );

    let other_provider = ScriptedProvider::new(
        BuiltinProvider::Anthropic,
        vec![model.clone()],
        vec![text_stream("ok")],
    );
    let other_runtime = Runtime::builder()
        .with_store(store)
        .with_provider_instance(other_provider)
        .build()
        .expect("build runtime");
    let other_agent = other_runtime
        .spawn_with_config("other", model, config)
        .expect("spawn other agent");
    assert_eq!(other_agent.watch_snapshot().borrow().tasks.len(), 1);
}

#[tokio::test]
async fn task_reminder_is_injected_after_three_rounds_without_task_tools() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let tasks_dir = temp_tasks_dir("reminder");
    let provider = ScriptedProvider::new(
        BuiltinProvider::Anthropic,
        vec![model.clone()],
        vec![
            task_tool_stream("tool-1", "task_create", r#"{"subject":"Plan work"}"#),
            text_stream("created"),
            text_stream("round 1"),
            text_stream("round 2"),
            text_stream("round 3"),
            text_stream("round 4"),
        ],
    );
    let provider_handle = provider.clone();

    let runtime = Runtime::builder()
        .with_provider_instance(provider)
        .build()
        .expect("build runtime");
    let mut agent = runtime
        .spawn_with_config(
            "agent",
            model,
            AgentConfig {
                system: Some("Base system prompt".to_string()),
                task: TaskConfig {
                    tasks_dir,
                    reminder_threshold: 3,
                },
                ..Default::default()
            },
        )
        .expect("spawn agent");

    agent
        .send(vec![ContentBlock::Text {
            text: "set task".to_string(),
        }])
        .await
        .expect("create task");

    for round in 1..=4 {
        agent
            .send(vec![ContentBlock::Text {
                text: format!("round {round}"),
            }])
            .await
            .expect("send round");
    }

    let requests = provider_handle.recorded_requests().await;
    assert_eq!(requests.len(), 6);
    assert_eq!(requests[0].system.as_deref(), Some("Base system prompt"));
    assert_eq!(requests[3].system.as_deref(), Some("Base system prompt"));

    let expected_system = format!("{TASK_REMINDER_TEXT}\n\nBase system prompt");
    assert_eq!(
        requests[4].system.as_deref(),
        Some(expected_system.as_str())
    );
    assert_eq!(
        requests[5].system.as_deref(),
        Some(expected_system.as_str())
    );
}

#[tokio::test]
async fn a_published_task_survives_failure_and_cannot_be_created_twice_by_resume() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let tasks_dir = temp_tasks_dir("published-task");
    let store = temp_store("published-task");
    let provider = ScriptedProvider::new(
        BuiltinProvider::Anthropic,
        vec![model.clone()],
        vec![
            task_tool_stream("tool-1", "task_create", r#"{"subject":"Plan work"}"#),
            erroring_stream(
                vec![ProviderEvent::MessageStarted {
                    id: "msg-fail".to_string(),
                    model: model.id.clone(),
                    role: Role::Assistant,
                }],
                ProviderError::MalformedStream("boom".to_string()),
            ),
            text_stream("checked"),
        ],
    );

    let runtime = Runtime::builder()
        .with_store(store.clone())
        .with_provider_instance(provider)
        .build()
        .expect("build runtime");
    let mut agent = runtime
        .spawn_with_config("agent", model, task_config(tasks_dir.clone()))
        .expect("spawn agent");

    let result = agent
        .send(vec![ContentBlock::Text {
            text: "create task".to_string(),
        }])
        .await;

    assert!(result.is_err());
    assert!(agent.has_interrupted_turn());
    let published = store.load_tasks(&tasks_dir).unwrap();
    assert_eq!(published.len(), 1);
    assert_eq!(published[0].subject, "Plan work");
    assert_eq!(agent.watch_snapshot().borrow().tasks, published);
    assert!(matches!(
        agent.resume().await,
        Err(crate::runtime::RuntimeError::NoResumableTurn)
    ));
    agent
        .continue_interrupted(Default::default())
        .await
        .unwrap();
    assert_eq!(store.load_tasks(&tasks_dir).unwrap(), published);
}

#[tokio::test]
async fn task_survives_auto_compaction() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let tasks_dir = temp_tasks_dir("compact");
    let provider = ScriptedProvider::new(
        BuiltinProvider::Anthropic,
        vec![model.clone()],
        vec![
            task_tool_stream("tool-1", "task_create", r#"{"subject":"Plan work"}"#),
            text_stream("created"),
            text_stream("summary"),
            text_stream("after compact"),
        ],
    );

    let runtime = Runtime::builder()
        .with_provider_instance(provider)
        .build()
        .expect("build runtime");
    let mut agent = runtime
        .spawn_with_config(
            "agent",
            model,
            AgentConfig {
                task: TaskConfig {
                    tasks_dir,
                    reminder_threshold: 3,
                },
                compaction: CompactionConfig {
                    auto_compact_threshold_tokens: Some(500),
                    ..CompactionConfig::default()
                },
                ..Default::default()
            },
        )
        .expect("spawn agent");

    agent
        .send(vec![ContentBlock::Text {
            text: "create task".to_string(),
        }])
        .await
        .expect("create task");
    agent
        .send(vec![ContentBlock::Text {
            text: "trigger compact ".repeat(100),
        }])
        .await
        .expect("trigger compact");

    assert_eq!(agent.watch_snapshot().borrow().tasks.len(), 1);
    assert!(agent.history().iter().any(|message| {
        matches!(
            message,
            Message {
                role: Role::User,
                content,
            } if matches!(content.first(), Some(ContentBlock::Text { text }) if text.contains("[Compaction summary]"))
        )
    }));
}

fn task_config(tasks_dir: PathBuf) -> AgentConfig {
    AgentConfig {
        task: TaskConfig {
            tasks_dir,
            reminder_threshold: 3,
        },
        ..Default::default()
    }
}

fn task_tool_stream(
    tool_id: &str,
    tool_name: &str,
    input_json: &str,
) -> super::support::StreamScript {
    ok_stream(vec![
        ProviderEvent::MessageStarted {
            id: format!("msg-{tool_id}"),
            model: "model".to_string(),
            role: Role::Assistant,
        },
        ProviderEvent::ContentBlockStarted {
            index: 0,
            kind: ContentBlockStart::ToolUse {
                id: tool_id.to_string(),
                name: tool_name.to_string(),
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

fn text_stream(text: &str) -> super::support::StreamScript {
    ok_stream(vec![
        ProviderEvent::MessageStarted {
            id: format!("msg-{text}"),
            model: "model".to_string(),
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

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(1);

fn temp_tasks_dir(label: &str) -> PathBuf {
    let unique = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system time")
        .as_nanos();
    let path =
        std::env::temp_dir().join(format!("mentra-task-runtime-{label}-{timestamp}-{unique}"));
    fs::create_dir_all(&path).expect("create temp dir");
    path
}

fn temp_store(label: &str) -> PersistentStore {
    let unique = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system time")
        .as_nanos();
    PersistentStore::new(std::env::temp_dir().join(format!(
        "mentra-task-runtime-store-{label}-{timestamp}-{unique}.store"
    )))
}

#[tokio::test]
async fn a_failed_run_cannot_rewind_another_writer_on_the_shared_board() {
    let namespace = temp_tasks_dir("concurrent");
    let model = model_info("model", BuiltinProvider::Anthropic);
    let (stream, tx) = super::support::controlled_stream();
    let provider = ScriptedProvider::new(
        BuiltinProvider::Anthropic,
        vec![model.clone()],
        vec![stream],
    );
    let runtime = Runtime::empty_builder()
        .with_store(temp_store("concurrent"))
        .with_provider_instance(provider.clone())
        .build()
        .unwrap();
    let board = runtime.task_board(&namespace);
    let mut agent = runtime
        .spawn_with_config("agent", model, task_config(namespace))
        .unwrap();
    let publish = async {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while provider.recorded_requests().await.is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let task = board.create(NewTask::new("someone else's work")).unwrap();
        tx.send(Err(ProviderError::MalformedStream(
            "transport closed".into(),
        )))
        .unwrap();
        task
    };
    let (outcome, task) = tokio::join!(
        agent.send(vec![ContentBlock::text("no tools here")]),
        publish
    );
    assert!(outcome.is_err());
    assert!(agent.history().is_empty());
    assert_eq!(board.list().unwrap(), vec![task.clone()]);
    assert_eq!(agent.watch_snapshot().borrow().tasks, vec![task]);
}
