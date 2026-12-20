//! The streaming view can change independently. A complete state load must
//! still match the live journal, including during a failed assistant commit.

use super::*;
use crate::{
    TokenUsage,
    agent::PendingToolUseSummary,
    memory::journal::{AgentMemory, PendingTurnState},
};

fn pending(text: &str) -> PendingTurnState {
    PendingTurnState::new(
        text.into(),
        vec![PendingToolUseSummary {
            id: "one".into(),
            name: "test".into(),
            input_json: "{".into(),
            complete: false,
        }],
    )
}

fn assert_loaded(store: &dyn RuntimeStore, id: &str, journal: &AgentMemory) {
    let saved = store.load_agent(id).unwrap().unwrap().memory;
    assert_eq!(
        serde_json::to_value(saved).unwrap(),
        serde_json::to_value(journal.state()).unwrap()
    );
}

fn open<S: RuntimeStore + Clone + 'static>(store: &S) -> (MockRuntime, crate::agent::Agent) {
    let mock = MockRuntime::builder()
        .with_store(store.clone())
        .build()
        .unwrap();
    let mut agent = mock.runtime().spawn("agent", mock.model()).unwrap();
    agent
        .memory
        .begin_run(
            "one".into(),
            Message::user(ContentBlock::text("source".repeat(500))),
        )
        .unwrap();
    (mock, agent)
}

fn stream(store: &dyn RuntimeStore, agent: &mut crate::agent::Agent) {
    let id = agent.id().to_owned();
    let journal = &mut agent.memory;
    let base = journal.revision();
    let account = store.current_accounting(&id).unwrap();
    for text in ["a", "a中", "a中😀", "a中😀"] {
        journal.update_pending_turn(pending(text)).unwrap();
        assert_loaded(store, &id, journal);
        assert_eq!(store.current_accounting(&id).unwrap(), account);
    }
    assert_eq!(
        journal.revision(),
        base + 3,
        "an identical preview is a no-op"
    );
}

#[tokio::test]
async fn volatile_previews_and_rollback_reconstruct_the_live_state() {
    let store = VolatileRuntimeStore::new();
    let (_mock, mut agent) = open(&store);
    stream(&store, &mut agent);
    agent.memory.rollback_failed_run().unwrap();
    assert_loaded(&store, agent.id(), &agent.memory);
}

#[tokio::test]
async fn stale_file_preview_cannot_cross_a_state_commit_or_a_run_boundary() {
    let root = Directory::new();
    let store = FileRuntimeStore::new(&root.0);
    let (_mock, mut agent) = open(&store);
    let dir = store.agent_dir(agent.id());
    let snapshot = dir.join("state.json");
    let draft = dir.join("pending.json");
    let before = fs::read(&snapshot).unwrap();
    stream(&store, &mut agent);
    assert_eq!(fs::read(&snapshot).unwrap(), before);
    let mut preview: serde_json::Value =
        serde_json::from_slice(&fs::read(&draft).unwrap()).unwrap();
    assert!(!preview.to_string().contains("source"));
    let id = agent.id().to_owned();
    let journal = &mut agent.memory;
    journal
        .commit_assistant_message(
            Message::assistant(ContentBlock::text("done")),
            Some(&TokenUsage::default()),
        )
        .unwrap();
    assert!(!draft.exists());
    // Simulate a crash between replacing state.json and removing pending.json.
    preview["preview"]["revision"] = serde_json::json!(journal.revision() + 10);
    fs::write(&draft, preview.to_string()).unwrap();
    assert_loaded(&FileRuntimeStore::new(&root.0), &id, journal);
    journal.finish_run().unwrap();
    journal
        .begin_run("two".into(), Message::user(ContentBlock::text("next")))
        .unwrap();
    preview["preview"]["base_revision"] = serde_json::json!(journal.revision());
    fs::write(&draft, preview.to_string()).unwrap();
    assert_loaded(&store, &id, journal);
}

#[cfg(feature = "store-sqlite")]
#[tokio::test]
async fn sqlite_preview_and_checkpoint_change_together_or_neither_does() {
    let dir = Directory::new();
    let plain = dir.0.join("db.sqlite");
    let hybrid = dir.0.join("hybrid.sqlite");
    exercise_sqlite(crate::runtime::SqliteRuntimeStore::new(&plain), &plain);
    exercise_sqlite(crate::HybridRuntimeStore::new(&hybrid), &hybrid);
}

#[cfg(feature = "store-sqlite")]
fn exercise_sqlite<S: RuntimeStore + Clone + 'static>(store: S, path: &std::path::Path) {
    let (_mock, mut agent) = open(&store);
    let db = rusqlite::Connection::open(path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER reject_state BEFORE UPDATE OF state_json ON agent_memory
        BEGIN SELECT RAISE(ABORT, 'history rewrite'); END;",
    )
    .unwrap();
    stream(&store, &mut agent);
    let id = agent.id().to_owned();
    let journal = &mut agent.memory;
    db.execute_batch(
        "CREATE TRIGGER reject_draft BEFORE UPDATE ON agent_pending_turn
        BEGIN SELECT RAISE(ABORT, 'draft write'); END;",
    )
    .unwrap();
    let error = journal
        .update_pending_turn(pending("never saved"))
        .unwrap_err();
    assert!(error.to_string().contains("draft write"));
    assert_loaded(&store, &id, journal);
    db.execute_batch("DROP TRIGGER reject_draft").unwrap();
    let answer = Message::assistant(ContentBlock::text("answer"));
    let usage = TokenUsage::default();
    let error = journal
        .commit_assistant_message(answer.clone(), Some(&usage))
        .unwrap_err();
    assert!(error.to_string().contains("history rewrite"));
    assert_eq!(journal.snapshot_view().current_text, "a中😀");
    assert_loaded(&store, &id, journal);
    db.execute_batch(
        "DROP TRIGGER reject_state;
        CREATE TRIGGER reject_clear BEFORE DELETE ON agent_pending_turn
        BEGIN SELECT RAISE(ABORT, 'cannot clear'); END;",
    )
    .unwrap();
    let error = journal
        .commit_assistant_message(answer.clone(), Some(&usage))
        .unwrap_err();
    assert!(error.to_string().contains("cannot clear"));
    assert_loaded(&store, &id, journal);
    assert_eq!(
        store
            .current_accounting(&id)
            .unwrap()
            .unwrap()
            .usage_samples,
        0
    );
    db.execute_batch("DROP TRIGGER reject_clear").unwrap();
    journal
        .commit_assistant_message(answer, Some(&usage))
        .unwrap();
    assert_loaded(&store, &id, journal);
    assert_eq!(
        store
            .current_accounting(&id)
            .unwrap()
            .unwrap()
            .usage_samples,
        1
    );
    let rows: i64 = db
        .query_row("SELECT count(*) FROM agent_pending_turn", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 0);
}

#[tokio::test]
async fn a_failed_leaf_hint_cannot_reject_already_committed_text_and_usage() {
    let root = Directory::new();
    let store = FileRuntimeStore::new(&root.0);
    let (_mock, mut agent) = open(&store);
    stream(&store, &mut agent);
    let dir = store.agent_dir(agent.id());
    let hint = dir.join("leaf");
    fs::rename(&hint, dir.join("first-leaf")).unwrap();
    fs::create_dir(&hint).unwrap(); // Reject atomic replacement on every platform.
    let usage = TokenUsage {
        input_tokens: Some(17),
        ..Default::default()
    };
    let committed = agent.memory.commit_assistant_message(
        Message::assistant(ContentBlock::text("answer")),
        Some(&usage),
    );
    let saved = agent.turn_accounting().unwrap().unwrap();
    assert_eq!(saved.usage.as_ref(), Some(&usage));
    committed.expect("the authoritative state is already committed");
    assert_loaded(&FileRuntimeStore::new(&root.0), agent.id(), &agent.memory);
    fs::rename(&hint, dir.join("blocked")).unwrap();
    agent.memory.finish_run().unwrap();
    assert_eq!(
        fs::read_to_string(&hint).unwrap().trim(),
        agent.leaf().unwrap().as_str()
    );
}

#[tokio::test]
async fn only_the_working_snapshot_requires_an_upgraded_file_reader() {
    use crate::runtime::AgentStore;
    let root = Directory::new();
    let store = FileRuntimeStore::new(&root.0);
    let (_runtime, agent) = open(&store);
    let dir = store.agent_dir(agent.id());
    let path = dir.join("state.json");
    let mut data: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(data["schema"], 2);
    let record: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.join("agent.json")).unwrap()).unwrap();
    assert_eq!(record["schema"], 1);
    data["schema"] = serde_json::json!(1);
    data["run"]["baseline"] = serde_json::json!({"items":[]});
    data.as_object_mut().unwrap().remove("accounting");
    fs::write(&path, data.to_string()).unwrap();
    let saved = store.load_agent(agent.id()).unwrap().unwrap();
    assert_eq!(saved.memory.transcript, *agent.transcript());
    assert_eq!(store.current_accounting(agent.id()).unwrap(), None);
    data["schema"] = serde_json::json!(99);
    fs::write(&path, data.to_string()).unwrap();
    assert!(store.load_agent(agent.id()).is_err());
    assert!(store.current_accounting(agent.id()).is_err());
}

#[cfg(feature = "store-sqlite")]
#[tokio::test]
async fn sqlite_loads_legacy_rows_and_guards_new_journals_against_legacy_readers() {
    use crate::runtime::AgentStore;
    let dir = Directory::new();
    let path = dir.0.join("upgrade.sqlite");
    let store = crate::runtime::SqliteRuntimeStore::new(&path);
    let (_runtime, mut agent) = open(&store);
    agent.memory.finish_run().unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    let row: String = db
        .query_row("SELECT state_json FROM agent_memory", [], |r| r.get(0))
        .unwrap();
    let value: serde_json::Value = serde_json::from_str(&row).unwrap();
    assert!(
        value.get("revision").is_none(),
        "a v1 reader requires this field"
    );
    let mut legacy = value["journal_v2"].clone();
    legacy.as_object_mut().unwrap().remove("accounting");
    db.execute(
        "UPDATE agent_memory SET state_json=?1",
        [legacy.to_string()],
    )
    .unwrap();
    let saved = store.load_agent(agent.id()).unwrap().unwrap();
    assert_eq!(saved.memory.transcript, *agent.transcript());
    assert_eq!(store.current_accounting(agent.id()).unwrap(), None);
}
