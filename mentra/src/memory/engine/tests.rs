use super::*;
use crate::runtime::VolatileRuntimeStore;

#[tokio::test]
async fn run_keys_are_idempotent_and_independent_of_import_order() {
    let store = Arc::new(VolatileRuntimeStore::new());
    let engine = MemoryEngine::new(store.clone(), RuntimeHooks::new());
    let request = |revision| IngestRequest {
        agent_id: "one".into(),
        source_revision: revision,
        messages: vec![Message::user(ContentBlock::text("identical"))],
    };
    engine.ingest(request(30)).await.unwrap();
    let first = EntryId::new();
    let second = EntryId::new();
    for (run, leaf, revision) in [("b", &second, 20), ("30", &first, 10), ("b", &second, 20)] {
        engine
            .publish_run(request(revision), run, leaf, vec![])
            .unwrap();
    }
    assert!(engine.ingest(request(30)).await.unwrap().skipped);
    let records = store.search_records("one", "identical", 10).unwrap();
    assert_eq!(records.len(), 3, "two runs and one import");
    for (id, leaf) in [("30", first), ("b", second)] {
        let record = records
            .iter()
            .find(|r| r.record_id == format!("episode:one:run:{id}"))
            .unwrap();
        let source: serde_json::Value = serde_json::from_str(&record.metadata_json).unwrap();
        assert_eq!(source["source_entry_id"], serde_json::json!(leaf));
        assert_eq!(source["run_id"], id);
    }
}
