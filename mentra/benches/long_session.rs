use std::{fs, path::PathBuf, time::SystemTime};

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use mentra::{
    ContentBlock, EntryId,
    memory::{
        MemoryRecord, MemoryRecordKind, MemorySearchRequest, MemoryStore, SqliteHybridMemoryStore,
    },
    runtime::SqliteRuntimeStore,
    test::MockRuntime,
};

/// One database per sample, including any SQLite sidecar files. Criterion
/// drops the directory outside the measured interval.
struct Database(PathBuf);

impl Database {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "mentra-bench-{}-{}",
            std::process::id(),
            EntryId::new()
        ));
        fs::create_dir(&dir).expect("create benchmark directory");
        Self(dir)
    }

    fn path(&self) -> PathBuf {
        self.0.join("bench.sqlite")
    }

    fn runtime(&self, responses: usize) -> MockRuntime {
        let mut builder = MockRuntime::builder().with_store(SqliteRuntimeStore::new(self.path()));
        for i in 0..responses {
            builder = builder.text(format!("turn {i} response"));
        }
        builder.build().expect("build mock runtime")
    }

    /// Return only the ID. The runtime owns the lease and must be dropped
    /// along with the agent before a second runtime can resume it.
    async fn drive(&self, turns: usize) -> String {
        let mock = self.runtime(turns);
        let mut agent = mock
            .runtime()
            .spawn("bench-agent", mock.model())
            .expect("spawn agent");
        for i in 0..turns {
            agent
                .send(vec![ContentBlock::text(format!("message {i}"))])
                .await
                .expect("send turn");
        }
        agent.id().to_owned()
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn bench_500_turn_session(c: &mut Criterion) {
    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
    c.bench_function("500_turn_session", |b| {
        b.iter_batched_ref(
            Database::new,
            |db| rt.block_on(db.drive(500)),
            BatchSize::PerIteration,
        );
    });
}

fn bench_resume_after_heavy_session(c: &mut Criterion) {
    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
    c.bench_function("resume_after_200_turn_session", |b| {
        b.iter_batched_ref(
            || {
                let db = Database::new();
                let id = rt.block_on(db.drive(200));
                (db, id)
            },
            |(db, id)| {
                rt.block_on(async {
                    let mock = db.runtime(1);
                    let mut resumed = mock.runtime().resume_agent(id).expect("resume agent");
                    assert_eq!(resumed.transcript().len(), 400);
                    resumed
                        .send(vec![ContentBlock::text("resumed message")])
                        .await
                        .expect("send after resume")
                })
            },
            BatchSize::PerIteration,
        );
    });
}

fn bench_memory_scaling_1000_records(c: &mut Criterion) {
    let db = Database::new();
    let store = SqliteHybridMemoryStore::new(db.path());
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let records: Vec<_> = (0..1000usize)
        .map(|i| MemoryRecord {
            record_id: format!("rec-{i:04}"),
            agent_id: "bench-agent".to_string(),
            kind: match i % 3 {
                0 => MemoryRecordKind::Episode,
                1 => MemoryRecordKind::Fact,
                _ => MemoryRecordKind::Summary,
            },
            content: format!("memory record {i}: the agent discussed topic {i} in session {i}"),
            source_revision: i as u64,
            created_at: now - i as i64,
            metadata_json: "{}".to_string(),
            source: None,
            pinned: false,
            score: None,
        })
        .collect();
    store.upsert_records(&records).expect("seed records");
    let request = MemorySearchRequest {
        agent_id: "bench-agent".to_string(),
        query: "agent discussed topic session".to_string(),
        limit: 20,
        char_budget: None,
    };
    c.bench_function("memory_search_1000_records", |b| {
        b.iter(|| {
            store
                .search_records_with_options(&request)
                .expect("search records")
        });
    });
}

criterion_group! {
    name = benches;
    config = Criterion::default().sample_size(10);
    targets = bench_500_turn_session, bench_resume_after_heavy_session, bench_memory_scaling_1000_records
}
criterion_main!(benches);
