use crate::{
    BackgroundTaskStatus, BackgroundTaskSummary, TeamMessage,
    runtime::{RuntimeStore, VolatileRuntimeStore},
    test::MockRuntime,
};

fn seed(store: &dyn RuntimeStore, agent: &crate::Agent) {
    let dir = &agent.config().team.team_dir;
    store
        .upsert_background_task(
            agent.id(),
            &BackgroundTaskSummary {
                id: "synthetic".to_owned(),
                command: "not executed".to_owned(),
                cwd: dir.clone(),
                status: BackgroundTaskStatus::Running,
                output_preview: None,
            },
            2,
        )
        .unwrap();
    store
        .append_team_message(
            dir,
            agent.name(),
            &TeamMessage::message("parent".into(), "pending".into()),
        )
        .unwrap();
    assert_eq!(agent.read_team_inbox().unwrap().len(), 1);
    assert_eq!(store.unread_team_count(dir, agent.name()).unwrap(), 0);
}

fn exercise<S: RuntimeStore + Clone + 'static>(store: S) {
    let build = || {
        MockRuntime::builder()
            .runtime_identifier("workspace")
            .with_store(store.clone())
            .build()
            .unwrap()
    };
    let first = build();
    let a = first.runtime().spawn("active", first.model()).unwrap();
    let b = first
        .runtime()
        .spawn_with_config("other", first.model(), a.config().clone())
        .unwrap();
    seed(&store, &a);
    seed(&store, &b);
    let team_dir = a.config().team.team_dir.clone();
    let status = |id: &str| store.load_background_tasks(id).unwrap()[0].status.clone();
    let observer = build();
    assert!(matches!(
        store.delete_agent(a.id()),
        Err(super::RuntimeError::LeaseUnavailable(_))
    ));
    assert_eq!(status(a.id()), BackgroundTaskStatus::Running);
    assert_eq!(store.unread_team_count(&team_dir, a.name()).unwrap(), 0);
    assert!(observer.runtime().resume_agent(a.id()).is_err());
    assert_eq!(status(a.id()), BackgroundTaskStatus::Running);
    assert!(observer.runtime().recover_orphaned().unwrap().is_empty());
    assert!(matches!(
        observer.runtime().recover_agent(a.id()),
        Err(super::RuntimeError::LeaseUnavailable(_))
    ));
    let id = b.id().to_string();
    let name = b.name().to_string();
    drop(b);
    let foreign = MockRuntime::builder()
        .runtime_identifier("separate")
        .with_store(store.clone())
        .build()
        .unwrap();
    assert!(foreign.runtime().recover_orphaned().unwrap().is_empty());
    assert_eq!(status(&id), BackgroundTaskStatus::Running);
    let reports = observer.runtime().recover_orphaned().unwrap();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].agent_id, id);
    assert_eq!(reports[0].interrupted_tasks, 1);
    assert_eq!(reports[0].requeued_messages, 1);
    assert_eq!(store.unread_team_count(&team_dir, &name).unwrap(), 1);
    assert_eq!(status(&id), BackgroundTaskStatus::Interrupted);
    assert_eq!(status(a.id()), BackgroundTaskStatus::Running);
    assert_eq!(store.unread_team_count(&team_dir, a.name()).unwrap(), 0);
    assert!(!observer.runtime().recover_agent(&id).unwrap().changed());
    assert!(observer.runtime().recover_orphaned().unwrap().is_empty());
    let resumed = observer.runtime().resume_agent(&id).unwrap();
    assert_eq!(
        store
            .drain_background_notifications(resumed.id())
            .unwrap()
            .len(),
        1
    );
    let _third = build();
    assert!(
        store
            .drain_background_notifications(resumed.id())
            .unwrap()
            .is_empty()
    );
    drop(resumed);
    let report = observer.runtime().recover_agent(&id).unwrap();
    assert_eq!(report.requeued_notifications, 1);
    assert_eq!(report.interrupted_tasks, 0);
    assert!(!observer.runtime().recover_agent(&id).unwrap().changed());
    assert_eq!(store.drain_background_notifications(&id).unwrap().len(), 1);

    // The address can be shared. Only the delivery this actor took can
    // become eligible again after it exits.
    let peer = observer
        .runtime()
        .spawn_with_config(a.name(), observer.model(), a.config().clone())
        .unwrap();
    store
        .append_team_message(
            &team_dir,
            a.name(),
            &TeamMessage::message("peer".into(), "second".into()),
        )
        .unwrap();
    assert_eq!(peer.read_team_inbox().unwrap()[0].content, "second");
    let peer_id = peer.id().to_owned();
    drop(peer);
    assert_eq!(
        first
            .runtime()
            .recover_agent(&peer_id)
            .unwrap()
            .requeued_messages,
        1
    );
    let redelivered = a.read_team_inbox().unwrap();
    assert_eq!(redelivered.len(), 1);
    assert_eq!(redelivered[0].content, "second");
    assert_eq!(
        first
            .runtime()
            .recover_agent(&peer_id)
            .unwrap()
            .requeued_messages,
        0
    );
}

#[cfg(feature = "store-sqlite")]
#[test]
fn opening_sqlite_preserves_live_work() {
    let path = std::env::temp_dir().join(format!("mentra-recovery-{}", crate::EntryId::new()));
    exercise(crate::runtime::SqliteRuntimeStore::new(
        path.join("test.db"),
    ));
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn opening_volatile_preserves_live_work() {
    exercise(VolatileRuntimeStore::new());
}

#[test]
fn opening_file_store_preserves_live_work() {
    let path = std::env::temp_dir().join(format!("mentra-recovery-{}", crate::EntryId::new()));
    exercise(crate::runtime::FileRuntimeStore::new(&path));
    std::fs::remove_dir_all(path).unwrap();
}
#[cfg(feature = "store-sqlite")]
#[test]
fn opening_hybrid_preserves_live_work() {
    let path = std::env::temp_dir().join(format!("mentra-recovery-{}", crate::EntryId::new()));
    exercise(crate::runtime::HybridRuntimeStore::new(
        path.join("test.db"),
    ));
    std::fs::remove_dir_all(path).unwrap();
}

#[cfg(feature = "store-sqlite")]
#[test]
fn failed_recovery_rolls_back_all_deliveries_and_releases_the_claim() {
    use crate::{background::BackgroundStore, team::TeamStore};
    let root =
        std::env::temp_dir().join(format!("mentra-failed-recovery-{}", crate::EntryId::new()));
    let store = crate::runtime::SqliteRuntimeStore::new(root.join("test.db"));
    let mock = MockRuntime::builder()
        .with_store(store.clone())
        .build()
        .unwrap();
    let runtime = mock.runtime();
    let agent = runtime.spawn("writer", mock.model()).unwrap();
    seed(&store, &agent);
    let team = agent.config().team.team_dir.clone();
    let id = agent.id().to_owned();
    drop(agent);
    let conn = rusqlite::Connection::open(store.path()).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER reject_repair BEFORE UPDATE ON background_jobs
            BEGIN SELECT RAISE(ABORT,'fixture: fail after inbox update'); END;",
    )
    .unwrap();
    let error = runtime.recover_agent(&id).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("fixture: fail after inbox update"),
        "{error}"
    );
    assert_eq!(store.unread_team_count(&team, "writer").unwrap(), 0);
    assert_eq!(
        store.load_background_tasks(&id).unwrap()[0].status,
        BackgroundTaskStatus::Running
    );
    conn.execute_batch("DROP TRIGGER reject_repair").unwrap();
    drop(conn);
    let repaired = runtime.recover_agent(&id).unwrap();
    assert_eq!(
        (repaired.interrupted_tasks, repaired.requeued_messages),
        (1, 1)
    );
    assert!(!runtime.recover_agent(&id).unwrap().changed());
    drop(mock);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn initialization_failure_cannot_be_reported_as_success() {
    let root = std::env::temp_dir().join(format!("mentra-refused-{}", crate::EntryId::new()));
    std::fs::write(&root, b"not a directory").unwrap();
    let result = MockRuntime::builder()
        .with_store(crate::runtime::FileRuntimeStore::new(&root))
        .build();
    assert!(matches!(result, Err(super::RuntimeError::Store(_))));
    std::fs::remove_file(root).unwrap();
}

#[cfg(feature = "store-sqlite")]
#[test]
fn legacy_inflight_rows_wait_for_the_last_live_namesake() {
    use crate::team::TeamStore;
    let root = std::env::temp_dir().join(format!("mentra-old-inbox-{}", crate::EntryId::new()));
    let store = crate::runtime::SqliteRuntimeStore::new(root.join("db"));
    let first = MockRuntime::builder()
        .with_store(store.clone())
        .build()
        .unwrap();
    let live = first.runtime().spawn("shared", first.model()).unwrap();
    let old = first
        .runtime()
        .spawn_with_config("shared", first.model(), live.config().clone())
        .unwrap();
    let id = old.id().to_owned();
    let team = old.config().team.team_dir.clone();
    seed(&store, &old);
    drop(old);
    let db = rusqlite::Connection::open(store.path()).unwrap();
    db.execute_batch("ALTER TABLE team_inbox DROP COLUMN delivery_key;")
        .unwrap();
    drop(db);
    let observer = MockRuntime::builder()
        .with_store(store.clone())
        .build()
        .unwrap();
    let db = rusqlite::Connection::open(store.path()).unwrap();
    assert!(
        db.column_exists(None, "team_inbox", "delivery_key")
            .unwrap()
    );
    assert_eq!(
        observer
            .runtime()
            .recover_agent(&id)
            .unwrap()
            .requeued_messages,
        0
    );
    assert_eq!(store.unread_team_count(&team, "shared").unwrap(), 0);
    drop(live);
    assert_eq!(
        observer
            .runtime()
            .recover_agent(&id)
            .unwrap()
            .requeued_messages,
        1
    );
    assert_eq!(store.unread_team_count(&team, "shared").unwrap(), 1);
    assert!(!observer.runtime().recover_agent(&id).unwrap().changed());
    drop(db);
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(feature = "store-sqlite")]
#[test]
fn discovery_skips_a_claimed_journal_before_decoding_it() {
    let root = std::env::temp_dir().join(format!("mentra-discovery-{}", crate::EntryId::new()));
    let store = crate::runtime::SqliteRuntimeStore::new(root.join("db"));
    let mock = MockRuntime::builder()
        .with_store(store.clone())
        .build()
        .unwrap();
    let agent = mock.runtime().spawn("owner", mock.model()).unwrap();
    let db = rusqlite::Connection::open(store.path()).unwrap();
    // A writer may use a journal format this maintenance reader cannot read.
    db.execute(
        "UPDATE agent_memory SET state_json='unreadable' WHERE agent_id=?1",
        [agent.id()],
    )
    .unwrap();
    assert!(mock.runtime().recover_orphaned().unwrap().is_empty());
    assert!(matches!(
        mock.runtime().resume_all(),
        Err(super::RuntimeError::LeaseUnavailable(_))
    ));
    drop(agent);
    assert!(matches!(
        mock.runtime().recover_orphaned(),
        Err(super::RuntimeError::Store(_))
    ));
    drop(db);
    std::fs::remove_dir_all(root).unwrap();
}
