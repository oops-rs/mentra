use super::*;

fn restored(wire: serde_json::Value) -> AgentMemory {
    AgentMemory::new(
        "again",
        Arc::new(VolatileRuntimeStore::new()),
        serde_json::from_value(wire).unwrap(),
    )
}

#[test]
fn an_open_run_references_one_leaf_and_can_undo_every_append_after_it() {
    let mut journal = memory();
    for text in ["source", "other branch"] {
        journal
            .append_message(Message::user(ContentBlock::text(text)))
            .unwrap();
    }
    let root = journal.transcript().items()[0].id.clone();
    journal.branch_from(&root).unwrap();
    let baseline = journal.transcript().clone();
    journal
        .begin_run("run".into(), Message::user(ContentBlock::text("new input")))
        .unwrap();
    let wire = serde_json::to_value(journal.state()).unwrap();
    assert_eq!(wire["run"]["baseline_transcript"], json!(root));
    assert!(!wire["run"].to_string().contains("other branch"));
    let mut crash = restored(wire);
    crash.recover().unwrap();
    assert_eq!(crash.transcript(), &baseline);
    assert_eq!(crash.resumable_user_message().unwrap().text(), "new input");

    journal
        .commit_assistant_message(Message::assistant(tool_use("a")), None)
        .unwrap();
    journal
        .append_message(Message::user(tool_result("a", "ok")))
        .unwrap();
    journal.rollback_failed_run().unwrap();
    assert_eq!(journal.transcript(), &baseline);
    assert_eq!(journal.history(), baseline.to_messages());
}

#[test]
fn only_original_run_messages_contribute_to_an_episode_across_repeated_compactions() {
    let mut journal = memory();
    journal
        .append_message(Message::user(ContentBlock::text("old")))
        .unwrap();
    let input = Message::user(ContentBlock::text("new"));
    let tool = Message::assistant(tool_use("call"));
    let result = Message::user(tool_result("call", "done"));
    let answer = Message::assistant(ContentBlock::text("answer"));
    journal.begin_run("run".into(), input.clone()).unwrap();
    for label in ["first summary", "second summary"] {
        let view = AgentTranscript::from_messages(vec![Message::user(ContentBlock::text(label))]);
        assert!(
            journal
                .try_apply_compaction(journal.revision(), view, &[])
                .unwrap()
        );
        if label == "first summary" {
            journal
                .commit_assistant_message(tool.clone(), None)
                .unwrap();
            let mut side_record = TranscriptItem::canonical_context(input.clone());
            side_record.message = None;
            journal.append_transcript_item(side_record).unwrap();
            journal.append_message(result.clone()).unwrap();
        }
    }
    journal
        .commit_assistant_message(answer.clone(), None)
        .unwrap();
    assert_eq!(journal.history().len(), 2);
    assert_eq!(
        journal.current_run_delta().unwrap(),
        [input, tool, result, answer]
    );
    journal.finish_run().unwrap();
    journal.begin_continuation("next".into()).unwrap();
    assert!(journal.current_run_delta().unwrap().is_empty());
}

#[test]
fn legacy_snapshots_can_restore_entries_already_removed_by_an_old_compactor() {
    let old = vec![Message::user(ContentBlock::text("original"))];
    let tree = AgentTranscript::from_messages(old.clone());
    for baseline in [json!(tree), json!(old)] {
        let mut journal = restored(json!({
            "transcript": [Message::user(ContentBlock::text("replacement"))],
            "revision": 3,
            "run": {"run_id":"run", "baseline_transcript":baseline, "assistant_committed":false}
        }));
        assert_eq!(journal.history()[0].text(), "replacement");
        journal.recover().unwrap();
        assert_eq!(journal.history(), old);
    }
}

#[test]
fn an_unknown_baseline_neither_erases_the_source_nor_indexes_the_entire_path() {
    let mut journal = memory();
    journal
        .begin_run(
            "run".into(),
            Message::user(ContentBlock::text("user input")),
        )
        .unwrap();
    journal
        .update_pending_turn(PendingTurnState::new("part".into(), vec![]))
        .unwrap();
    let mut wire = serde_json::to_value(journal.state()).unwrap();
    assert!(wire["run"]["baseline_transcript"].is_null());
    wire["run"]["baseline_transcript"] = json!("missing");
    let mut broken = restored(wire.clone());
    assert!(broken.current_run_delta().is_none());
    assert!(matches!(
        broken.recover(),
        Err(crate::error::RuntimeError::Branch(_))
    ));
    assert_eq!(serde_json::to_value(broken.state()).unwrap(), wire);
}

#[test]
fn retry_and_continuation_have_independent_charges_even_when_both_are_available() {
    let store = Arc::new(VolatileRuntimeStore::new());
    let mut journal = AgentMemory::new("journal", store.clone(), AgentMemoryState::default());
    let input = Message::user(ContentBlock::text("identical"));
    let sample = |count| crate::TokenUsage {
        input_tokens: Some(count),
        ..Default::default()
    };
    journal.begin_run("older".into(), input.clone()).unwrap();
    journal
        .commit_assistant_message(Message::assistant(tool_use("a")), Some(&sample(1)))
        .unwrap();
    journal.reserve_tools(1).unwrap();
    journal.recover().unwrap();
    let older = journal.state().accounting.as_ref().unwrap().turn_id.clone();
    journal.begin_run("newer".into(), input.clone()).unwrap();
    journal
        .commit_assistant_message(Message::assistant(tool_use("b")), Some(&sample(10)))
        .unwrap();
    journal.reserve_tools(2).unwrap();
    journal.rollback_failed_run().unwrap();
    let newer = journal.state().accounting.as_ref().unwrap().turn_id.clone();
    assert_ne!(older, newer);

    let reopen = |journal: &AgentMemory| {
        AgentMemory::new(
            "journal",
            store.clone(),
            serde_json::from_slice(&serde_json::to_vec(journal.state()).unwrap()).unwrap(),
        )
    };
    let mut journal = reopen(&journal);
    journal.begin_continuation("older again".into()).unwrap();
    assert_eq!(journal.state().accounting.as_ref().unwrap().turn_id, older);
    journal
        .commit_assistant_message(Message::assistant(tool_use("c")), Some(&sample(2)))
        .unwrap();
    journal.reserve_tools(3).unwrap();
    journal.rollback_failed_run().unwrap();
    let mut journal = reopen(&journal);
    journal.replay_run("newer again".into(), input).unwrap();
    assert_eq!(journal.transcript().leaf(), Some(&newer.entry_id));
    journal
        .commit_assistant_message(Message::assistant(tool_use("d")), Some(&sample(20)))
        .unwrap();
    journal.reserve_tools(4).unwrap();
    journal.rollback_failed_run().unwrap();

    let mut journal = reopen(&journal);
    journal.begin_continuation("older finish".into()).unwrap();
    journal
        .commit_assistant_message(
            Message::assistant(ContentBlock::text("done")),
            Some(&sample(4)),
        )
        .unwrap();
    journal.finish_run().unwrap();
    let head = journal.state().accounting.as_ref().unwrap();
    assert_eq!(head.turn_id, older);
    assert_eq!(head.usage, Some(sample(7)));
    assert_eq!(head.tool_charges, 4);
    use crate::runtime::AgentStore;
    let prior = store.archived_accounting(&newer).unwrap().unwrap();
    assert_eq!(prior.usage, Some(sample(30)));
    assert_eq!(prior.tool_charges, 6);
}
