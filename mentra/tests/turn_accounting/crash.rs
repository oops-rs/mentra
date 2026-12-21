//! Real process death with no Rust unwinding, no flushed host counters and
//! no synthetic lease clearing. Only the stable agent ID is handed back.
use std::{
    fs,
    path::Path,
    process::{self, Command},
    sync::atomic::{AtomicUsize, Ordering},
};

use super::{Temp, input, model, response, runtime};
use async_trait::async_trait;
use mentra::{
    AgentConfig, ContentBlock, Runtime, TokenUsage,
    agent::AgentEvent,
    runtime::{FileRuntimeStore, RunOptions},
    tool::{
        ToolContext, ToolDefinition, ToolExecutionCategory, ToolExecutor, ToolResult, ToolSpec,
        tool_fn,
    },
};
use serde_json::{Value, json};

const WORKER_DIR: &str = "MENTRA_ACCOUNTING_TEST_WORKER_DIR";
const EXIT_CODE: i32 = 63;
const SCENARIOS: [&str; 5] = ["assistant", "parallel", "nested", "delegated", "compact"];

fn usage(n: u64) -> TokenUsage {
    TokenUsage {
        input_tokens: Some(n),
        output_tokens: Some(2 * n),
        total_tokens: Some(3 * n),
        cache_read_input_tokens: Some(4 * n),
        cache_creation_input_tokens: Some(5 * n),
        reasoning_tokens: Some(6 * n),
        thoughts_tokens: Some(7 * n),
        tool_input_tokens: Some(8 * n),
    }
}

fn setup(dir: &Path, script: Vec<mentra::provider::Response>) -> Runtime {
    #[cfg(feature = "store-sqlite")]
    if dir.join("sqlite").exists() {
        return runtime(
            mentra::runtime::SqliteRuntimeStore::new(dir.join("session.db")),
            script,
        );
    }
    runtime(FileRuntimeStore::new(dir.join("store")), script)
}

fn call(name: &str, id: &str) -> ContentBlock {
    ContentBlock::ToolUse {
        id: id.into(),
        name: name.into(),
        input: json!({}),
    }
}

struct Delegate;

impl ToolDefinition for Delegate {
    fn descriptor(&self) -> ToolSpec {
        ToolSpec::builder("delegate").build()
    }
}

#[async_trait]
impl ToolExecutor for Delegate {
    async fn execute_mut(&self, ctx: ToolContext<'_>, _: Value) -> ToolResult {
        let mut child = ctx.spawn_subagent().unwrap();
        let _guard = ctx.relay_subagent_events(&child, |event| {
            // The parent's usage relay has not even received the sample.
            match event {
                AgentEvent::AssistantMessageCommitted { .. } => process::exit(EXIT_CODE),
                AgentEvent::UsageReport { .. } => panic!("unexpected earlier usage"),
                _ => false,
            }
        });
        child.run(input(), ctx.child_run_options()).await.unwrap();
        panic!("child should have exited")
    }
}

struct Compose;

impl ToolDefinition for Compose {
    fn descriptor(&self) -> ToolSpec {
        ToolSpec::builder("compose").build()
    }
}

#[async_trait]
impl ToolExecutor for Compose {
    async fn execute_mut(&self, mut ctx: ToolContext<'_>, _: Value) -> ToolResult {
        ctx.invoke_child("probe", json!({})).await;
        panic!("nested dispatch should have exited")
    }
}

async fn run_until_exit(dir: &Path, case: &str) {
    let block = match case {
        "assistant" => ContentBlock::text("done"),
        "parallel" | "compact" => call("probe", "a"),
        "delegated" => call("delegate", "a"),
        "nested" => call("compose", "a"),
        _ => unreachable!(),
    };
    let mut first = response(block, Some(usage(1)));
    if case == "parallel" {
        first.content.push(call("probe", "b"));
    }
    let rt = setup(
        dir,
        vec![
            first,
            response(ContentBlock::text("reply"), Some(usage(10))),
        ],
    );
    rt.register_tool(Delegate);
    rt.register_tool(Compose);
    rt.register_tool(tool_fn(
        ToolSpec::builder("probe")
            .execution_category(ToolExecutionCategory::ReadOnlyParallel)
            .build(),
        |_, _: Value| async { Ok("x".repeat(4000)) },
    ));
    let mut config = AgentConfig::default();
    config.memory.auto_recall_enabled = false;
    config.compaction.transcript_dir = dir.join("summaries");
    config.compaction.auto_compact_threshold_tokens = (case == "compact").then_some(300);
    config.compaction.auto_compact_threshold_percent = None;
    let mut s = rt
        .create_session_with_config("parent", model(), config)
        .unwrap();
    fs::write(dir.join("id"), s.agent_id()).unwrap();
    let reports = AtomicUsize::new(0);
    let scenario = case.to_owned();
    let _tap = s.register_agent_event_tap(move |event| {
        match event {
            AgentEvent::UsageReport { .. } => {
                reports.fetch_add(1, Ordering::Relaxed);
            }
            AgentEvent::AssistantMessageCommitted { .. } if scenario == "assistant" => {
                assert_eq!(reports.load(Ordering::Relaxed), 0);
                process::exit(EXIT_CODE)
            }
            AgentEvent::ToolExecutionStarted { call }
                if call.name == "probe" && scenario != "compact" =>
            {
                // On a parallel batch this is only the first observed start.
                assert_eq!(reports.load(Ordering::Relaxed), 1);
                process::exit(EXIT_CODE)
            }
            AgentEvent::ContextCompacted { .. } if scenario == "compact" => {
                assert_eq!(reports.load(Ordering::Relaxed), 1);
                process::exit(EXIT_CODE)
            }
            _ => {}
        }
    });
    let result = s.append_turn(input()).await;
    panic!("worker missed {case} boundary: {result:?}");
}

#[tokio::test]
async fn recover_at_commit_boundaries() {
    if let Some(dir) = std::env::var_os(WORKER_DIR) {
        let path = Path::new(&dir);
        run_until_exit(path, &fs::read_to_string(path.join("scenario")).unwrap()).await;
        unreachable!()
    }
    for sqlite in [false, true] {
        if sqlite && !cfg!(feature = "store-sqlite") {
            continue;
        }
        for case in SCENARIOS {
            let dir = Temp::new();
            if sqlite {
                fs::write(dir.0.join("sqlite"), "").unwrap();
            }
            fs::write(dir.0.join("scenario"), case).unwrap();
            let worker = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "crash::recover_at_commit_boundaries",
                    "--nocapture",
                ])
                .env(WORKER_DIR, &dir.0)
                .output()
                .unwrap();
            assert_eq!(
                worker.status.code(),
                Some(EXIT_CODE),
                "sqlite={sqlite} {case}: {worker:?}"
            );
            let id = fs::read_to_string(dir.0.join("id")).unwrap();
            let file = FileRuntimeStore::new(dir.0.join("store"));
            let store: &dyn mentra::AgentStore = &file;
            #[cfg(feature = "store-sqlite")]
            let db = mentra::runtime::SqliteRuntimeStore::new(dir.0.join("session.db"));
            #[cfg(feature = "store-sqlite")]
            let store: &dyn mentra::AgentStore = if sqlite { &db } else { store };
            let reader = mentra::StoreReader::new(store);
            let before = reader.latest_turn_accounting(&id).unwrap().unwrap();
            assert_eq!(
                reader.turn_accounting(&before.turn_id).unwrap().as_ref(),
                Some(&before)
            );
            let rt = setup(
                &dir.0,
                vec![response(ContentBlock::text("continued"), Some(usage(100)))],
            );
            let saved = rt.latest_turn_accounting(&id).unwrap().unwrap();
            assert_eq!(before, saved);
            let (samples, tokens, charged) = match case {
                "assistant" => (1, 1, 0),
                "nested" | "parallel" => (1, 1, 2),
                "delegated" | "compact" => (2, 11, 1),
                _ => unreachable!(),
            };
            assert_eq!(saved.usage, Some(usage(tokens)), "{case}");
            assert_eq!(
                (saved.usage_samples, saved.tool_charges),
                (samples, charged),
                "{case}"
            );
            let mut session = rt.resume_session(&id).unwrap();
            for _ in 0..2 {
                assert_eq!(
                    rt.turn_accounting(&saved.turn_id).unwrap().as_ref(),
                    Some(&saved)
                );
                assert_eq!(session.turn_accounting().unwrap().as_ref(), Some(&saved));
            }
            if case == "assistant" {
                assert!(!session.has_interrupted_turn());
                assert_eq!(session.history().last().unwrap().text(), "done");
            } else if case == "compact" {
                assert!(session.has_interrupted_turn());
                assert!(session.history().iter().any(|m| m.text().contains("reply")));
                assert_eq!(session.replay().items()[0].id, saved.turn_id.entry_id);
                assert!(session.replay().items().iter().all(|item| !matches!(
                    item.kind,
                    mentra::TranscriptKind::CompactionSummary { .. }
                )));
            } else {
                assert!(session.has_interrupted_turn());
                // An identical later prompt may fail while the earlier tool
                // round is still continuable. Reopen once more with *both*
                // recovery targets, and make sure only the chosen one moves.
                let other = if case == "parallel" {
                    let error = session
                        .append_turn_with_options(
                            input(),
                            RunOptions {
                                model_budget: Some(0),
                                ..Default::default()
                            },
                        )
                        .await
                        .unwrap_err();
                    assert!(matches!(
                        error,
                        mentra::runtime::RuntimeError::ModelBudgetExceeded(0)
                    ));
                    let other = session.turn_accounting().unwrap().unwrap();
                    assert_ne!(other.turn_id, saved.turn_id);
                    assert_eq!(other.usage, None);
                    Some(other)
                } else {
                    None
                };
                drop(session);
                drop(rt);
                let rt = setup(
                    &dir.0,
                    vec![response(ContentBlock::text("continued"), Some(usage(100)))],
                );
                let mut session = rt.resume_session(&id).unwrap();
                session
                    .continue_interrupted(RunOptions::default())
                    .await
                    .unwrap();
                let next = session.turn_accounting().unwrap().unwrap();
                assert_eq!(next.turn_id, saved.turn_id);
                assert_eq!(next.usage_samples, samples + 1);
                assert_eq!(next.usage, Some(usage(tokens + 100)));
                assert_eq!(next.tool_charges, charged);
                if let Some(other) = other {
                    assert_eq!(
                        rt.turn_accounting(&other.turn_id).unwrap().as_ref(),
                        Some(&other)
                    );
                }
            }
        }
    }
}
