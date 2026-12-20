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
