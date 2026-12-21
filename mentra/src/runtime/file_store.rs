//! A file-backed [`RuntimeStore`](super::RuntimeStore) that links no database.
//!
//! [`FileRuntimeStore`] persists agents, transcripts, permission rules, and
//! run lifecycle events as plain files under one root the host names —
//! inspectable, greppable, `jq`-able:
//!
//! ```text
//! <root>/
//!   agents/<agent-id>/
//!     agent.json        the agent record and its store timestamps   (atomic replace)
//!     state.json        committed state and projected context       (atomic replace)
//!     pending.json      latest preview for an open response          (atomic replace)
//!     transcript.jsonl  one transcript entry per line               (append-only)
//!     leaf              the active entry id                         (atomic replace)
//!     turns/<entry-id>/accounting.json  previous checkpoint        (atomic replace)
//!     turns/<entry-id>/children/*.json  delegated turn references   (atomic replace)
//!   rules.json          durable permission rules                    (atomic replace)
//!   rules.lock          stable advisory lock for rules mutations
//!   runs.jsonl          run lifecycle events                        (append-only)
//! ```
//!
//! JSON files carry a `schema` field. New working snapshots use schema 2.
//! Existing schema 1 snapshots still load. The transcript log retains its
//! schema 1 entries, with one version per line.
//!
//! ## Durability model
//!
//! Each changed preview replaces only `pending.json`. A load uses the
//! preview if both the run ID and the base revision match `state.json`.
//! A commit appends the entries the log does not yet hold, replaces
//! `state.json`, removes the preview, and refreshes the `leaf` pointer.
//! Atomic replaces go through a temp file in the same directory,
//! fsync, and rename; appends fsync at each commit point. A crash leaves at
//! most a truncated final `transcript.jsonl` line, which the reader skips
//! and the next append starts on a fresh line; a leftover temp file is
//! ignored by every reader. `state.json` is the authoritative snapshot of
//! which logged entries are live and in what order — the transcript tree in
//! `transcript.jsonl` is the full log (including abandoned branches and
//! entries from rolled-back attempts), and `leaf` is
//! a best-effort pointer for shell tools. A failed pointer update can
//! leave it stale until the next full save. Recovery always uses the snapshot.
//!
//! ## Concurrency
//!
//! Same stance as the SQLite store's documented one: one writer per agent,
//! which mentra's runtime already holds. The file store adds no cross-process
//! locking beyond its atomic writes for per-agent state — two processes (or
//! two independently constructed stores) writing the same agent directory
//! concurrently are outside the contract. `rules.json` is the exception:
//! every mutation holds the stable `rules.lock` sidecar across its disk read,
//! update, and atomic replace, so independently constructed stores and
//! processes cannot lose one another's permission-rule updates. Within one
//! process, clones share state and writes are serialized per agent.
//!
//! ## What this store deliberately does not persist
//!
//! Each subsystem trait keeps the behavior that is honest for a durable
//! store without a database (issue #28's cut: those subsystems stay on the
//! SQLite store, behind the `store-sqlite` feature):
//!
//! - **Tasks, teams, and background jobs** are kept in process memory,
//!   through the same mechanism [`VolatileRuntimeStore`] uses, and vanish
//!   with the process. Tasks and team state are working coordination inside
//!   one runtime; background processes die with the process that spawned
//!   them, so their notification queues do too.
//! - **Leases** are advisory OS file locks under `leases/` — real
//!   cross-process exclusion, released automatically when the holding
//!   process dies (see the `leases` module for why the TTL is ignored and
//!   lock files are never unlinked).
//! - **Audit events** are accepted and discarded, as the volatile store
//!   does: the trait has no reader, so refusing the write would only break
//!   hosts that emit events, without making anything more durable.
//! - **Long-term memory** is refused with an error naming the fix: durable
//!   memory search is what the SQLite FTS index is for, and a "long-term"
//!   memory that silently forgot on restart would be worse than saying no.
//!   The runtime degrades gracefully around the refusal: automatic recall
//!   and ingest carry on without records, and an applied compaction whose
//!   summary write is refused still stands (the failure is reported through
//!   the memory hook events); the memory tools report the error text.

mod agent;
mod delegated;
mod fs_util;
mod leases;
mod rules;
mod runs;
#[cfg(test)]
mod tests;
mod transcript_log;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};

use super::error::RuntimeError;
use super::store::default_store_dir;
use super::volatile_store::VolatileRuntimeStore;
use transcript_log::TranscriptLogIndex;

/// Default layout revision for records other than the working snapshot.
const SCHEMA_VERSION: u32 = 1;

/// A [`RuntimeStore`](super::RuntimeStore) backed by plain files under one
/// root directory. See the module docs for the layout, the durability model,
/// and what is deliberately kept volatile or refused.
#[derive(Clone)]
pub struct FileRuntimeStore {
    writer: Option<super::store::WriteClaim>,
    root: PathBuf,
    /// In-process subsystems (tasks, teams, background jobs, leases) — the
    /// volatile store already implements exactly the behavior this store
    /// keeps for them.
    volatile: VolatileRuntimeStore,
    /// Per-agent index of which transcript entries the on-disk log already
    /// holds, so a save appends only what is new or changed.
    transcript_logs: Arc<Mutex<HashMap<String, Arc<Mutex<TranscriptLogIndex>>>>>,
    /// Serializes clone-local rule access and carries the parsed-file cache.
    /// Cross-process mutations additionally hold `rules.lock`.
    rules_state: Arc<Mutex<rules::RulesState>>,
    /// The OS file locks this store currently holds as leases; dropping an
    /// entry (or the whole store, or the process) releases the lock.
    held_leases: Arc<Mutex<HashMap<String, leases::HeldLease>>>,
    /// Serializes appends to `runs.jsonl`.
    runs_lock: Arc<Mutex<()>>,
}

impl FileRuntimeStore {
    /// Creates a file store rooted at `root`. Nothing is created until the
    /// store is first written to or prepared for recovery.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            writer: None,
            volatile: VolatileRuntimeStore::new(),
            transcript_logs: Arc::new(Mutex::new(HashMap::new())),
            rules_state: Arc::new(Mutex::new(rules::RulesState::default())),
            held_leases: Arc::new(Mutex::new(HashMap::new())),
            runs_lock: Arc::new(Mutex::new(())),
        }
    }

    /// Returns the default root used when no explicit one is provided: the
    /// same per-workspace directory the SQLite default database lives in.
    pub fn default_root() -> PathBuf {
        default_store_dir()
    }

    /// The root directory holding this store's files.
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn agents_dir(&self) -> PathBuf {
        self.root.join("agents")
    }

    pub(crate) fn agent_dir(&self, agent_id: &str) -> PathBuf {
        self.agents_dir().join(fs_util::encode_component(agent_id))
    }

    pub(crate) fn rules_path(&self) -> PathBuf {
        self.root.join("rules.json")
    }

    pub(crate) fn rules_lock_path(&self) -> PathBuf {
        self.root.join("rules.lock")
    }

    pub(crate) fn runs_path(&self) -> PathBuf {
        self.root.join("runs.jsonl")
    }

    pub(crate) fn leases_dir(&self) -> PathBuf {
        self.root.join("leases")
    }

    /// The shared per-agent transcript-log index handle.
    fn transcript_log(&self, agent_id: &str) -> Arc<Mutex<TranscriptLogIndex>> {
        let mut logs = lock_unpoisoned(&self.transcript_logs);
        logs.entry(agent_id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(TranscriptLogIndex::default())))
            .clone()
    }

    fn forget_transcript_log(&self, agent_id: &str) {
        lock_unpoisoned(&self.transcript_logs).remove(agent_id);
    }

    /// Drops every lease this store holds, playing the part of the previous
    /// holding process having died. The store-parameterized suites hand one
    /// store to two runtimes in sequence and use this the way their SQLite
    /// variant DELETEs lease rows.
    #[cfg(all(test, not(feature = "store-sqlite")))]
    pub(crate) fn release_all_leases(&self) {
        lock_unpoisoned(&self.held_leases).clear();
    }
}

impl Default for FileRuntimeStore {
    /// A file store under the default per-workspace root — the same default
    /// path policy the SQLite store's default database uses.
    fn default() -> Self {
        Self::new(Self::default_root())
    }
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn store_error(context: &str, error: impl std::fmt::Display) -> RuntimeError {
    RuntimeError::Store(format!("{context}: {error}"))
}

/// Parses a whole-file JSON payload after checking its `schema` field, so a
/// file written by a newer layout is refused by name rather than misread.
fn parse_versioned<T: serde::de::DeserializeOwned>(
    contents: &str,
    file: &str,
) -> Result<T, RuntimeError> {
    parse_up_to(contents, file, SCHEMA_VERSION)
}

fn parse_up_to<T: serde::de::DeserializeOwned>(
    contents: &str,
    file: &str,
    supported: u32,
) -> Result<T, RuntimeError> {
    #[derive(serde::Deserialize)]
    struct SchemaOnly {
        schema: u32,
    }
    let schema: SchemaOnly = serde_json::from_str(contents)
        .map_err(|error| store_error(&format!("parse {file}"), error))?;
    if schema.schema > supported {
        return Err(RuntimeError::Store(format!(
            "{file} schema {} is newer than this build understands ({supported})",
            schema.schema
        )));
    }
    serde_json::from_str(contents).map_err(|error| store_error(&format!("parse {file}"), error))
}

fn to_pretty_json<T: serde::Serialize>(value: &T) -> Result<String, RuntimeError> {
    serde_json::to_string_pretty(value).map_err(|error| RuntimeError::Store(error.to_string()))
}
