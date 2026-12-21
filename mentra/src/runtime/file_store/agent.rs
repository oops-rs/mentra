//! [`AgentStore`] on files: `agent.json` is the record and the commit point
//! of agent creation, `state.json` the authoritative working-memory snapshot
//! (source entries by ID), `pending.json` the current streaming preview,
//! `transcript.jsonl` the entry contents, `leaf` the
//! active entry id for tools that read no JSON.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::{
    memory::journal::{
        AgentMemoryState, ContextViews, PendingTurnState, RecoveryTargets, RunBaseline,
        RunMemoryState,
    },
    session::PermissionRuleScope,
    transcript::{AgentTranscript, EntryId, TranscriptItem},
};

use super::{
    super::store::{
        AgentStore, LoadedAgentState, PermissionRuleContext, PermissionRuleStore,
        PersistedAgentRecord, Preview, now_secs,
    },
    FileRuntimeStore, RuntimeError, SCHEMA_VERSION, fs_util, lock_unpoisoned, parse_up_to,
    parse_versioned, store_error, to_pretty_json, transcript_log,
};

const AGENT_FILE: &str = "agent.json";
const STATE_FILE: &str = "state.json";
// A v1 writer would discard the views and turn keys on its next save.
const STATE_SCHEMA: u32 = 2;
const PENDING_FILE: &str = "pending.json";
const TRANSCRIPT_FILE: &str = "transcript.jsonl";
const LEAF_FILE: &str = "leaf";

#[derive(Serialize, Deserialize)]
struct AgentFile {
    schema: u32,
    /// When this store first wrote the agent, in seconds since the epoch.
    created_at: u64,
    /// When this store last wrote the agent record.
    updated_at: u64,
    record: PersistedAgentRecord,
}

/// `state.json`: everything [`AgentMemoryState`] holds except transcript
/// entry contents, which live in the log and are named here by id. One
/// atomic file, so a crash between writes can never mix two snapshots.
#[derive(Serialize, Deserialize)]
struct StateFile {
    schema: u32,
    revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_turn: Option<PendingTurnState>,
    #[serde(flatten)]
    recovery: RecoveryTargets,
    transcript: TranscriptShape,
    #[serde(default, skip_serializing_if = "ContextViews::is_empty")]
    context_views: ContextViews,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    run: Option<RunFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    accounting: Option<crate::TurnAccounting>,
}

/// A transcript by reference: the active path root to leaf, then the
/// archived entries, both in their in-memory order.
#[derive(Serialize, Deserialize)]
struct TranscriptShape {
    items: Vec<EntryId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    archive: Vec<EntryId>,
}

#[derive(Serialize, Deserialize)]
struct RunFile {
    run_id: String,
    assistant_committed: bool,
    baseline: RunBaseline<TranscriptShape>,
    #[serde(default, skip_serializing_if = "ContextViews::is_empty")]
    staged_views: ContextViews,
}

#[derive(Serialize, Deserialize)]
struct PendingFile<'a> {
    schema: u32,
    preview: Preview<'a>,
}

#[derive(Serialize, Deserialize)]
struct ChildTurn {
    schema: u32,
    child: crate::TurnId,
}

#[derive(Serialize, Deserialize)]
struct ArchivedAccounting {
    schema: u32,
    checkpoint: crate::TurnAccounting,
}

impl AgentStore for FileRuntimeStore {
    fn initialize(&self) -> Result<(), RuntimeError> {
        self.check_layout()?;
        // Validate the selected root before the first turn. A builder
        // never acquires agent leases or requeues existing deliveries.
        let agents_dir = self.agents_dir();
        std::fs::create_dir_all(&agents_dir)
            .map_err(|error| store_error(&format!("create '{}'", agents_dir.display()), error))
    }

    fn commit_recovery(
        &self,
        record: &PersistedAgentRecord,
        memory: &AgentMemoryState,
        report: &mut crate::AgentRecovery,
    ) -> Result<(), RuntimeError> {
        use crate::runtime::RunStore;
        self.check_writer()?;
        // The working snapshot is the file store's commit point. Leave
        // the interrupted run present until all fallible metadata writes
        // have succeeded so a later claim can retry the repair.
        if let Some(run_id) = &report.interrupted_run_id {
            self.update_run_state(
                run_id,
                "interrupted",
                Some(crate::runtime::recovery::INTERRUPTED_REASON),
            )?;
            self.save_record(record)?;
        }
        if report.journal_repaired {
            self.save_memory(&record.id, memory)?;
        }
        self.volatile.recover_deliveries(record, report);
        Ok(())
    }

    fn create_agent(
        &self,
        record: &PersistedAgentRecord,
        memory: &AgentMemoryState,
    ) -> Result<(), RuntimeError> {
        // Memory first, record last: `agent.json` is the commit point, so a
        // crash mid-create leaves a directory that no reader treats as an
        // agent rather than a record whose memory is missing.
        self.save_memory(&record.id, memory)?;
        self.save_record(record)
    }

    fn save_agent_record(&self, record: &PersistedAgentRecord) -> Result<(), RuntimeError> {
        self.save_record(record)
    }

    fn save_agent_memory(
        &self,
        agent_id: &str,
        memory: &AgentMemoryState,
    ) -> Result<(), RuntimeError> {
        self.save_memory(agent_id, memory)
    }

    fn save_pending_turn(
        &self,
        agent_id: &str,
        base_revision: u64,
        memory: &AgentMemoryState,
    ) -> Result<(), RuntimeError> {
        self.check_writer()?;
        let file = PendingFile {
            schema: SCHEMA_VERSION,
            preview: Preview::capture(base_revision, memory)?,
        };
        let log = self.transcript_log(agent_id);
        let _guard = lock_unpoisoned(&log);
        let path = self.agent_dir(agent_id).join(PENDING_FILE);
        fs_util::atomic_replace(&path, to_pretty_json(&file)?.as_bytes())
    }

    fn link_turn(&self, parent: &crate::TurnId, child: &crate::TurnId) -> Result<(), RuntimeError> {
        self.check_writer()?;
        let path = self.turn_dir(parent).join("children").join(format!(
            "{}.json",
            fs_util::encode_component(child.entry_id.as_str())
        ));
        let record = ChildTurn {
            schema: SCHEMA_VERSION,
            child: child.clone(),
        };
        fs_util::atomic_replace(&path, to_pretty_json(&record)?.as_bytes())
    }

    fn delegated_turns(&self, parent: &crate::TurnId) -> Result<Vec<crate::TurnId>, RuntimeError> {
        let dir = self.turn_dir(parent).join("children");
        let files = match std::fs::read_dir(&dir) {
            Ok(files) => files,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(store_error("list delegated turns", e)),
        };
        let mut children = Vec::new();
        for entry in files {
            let path = entry
                .map_err(|e| store_error("read delegated turn", e))?
                .path();
            if path.extension().is_some_and(|ext| ext == "json") {
                let data = std::fs::read_to_string(&path)
                    .map_err(|e| store_error("read delegated turn", e))?;
                children.push(parse_versioned::<ChildTurn>(&data, "delegated turn")?.child);
            }
        }
        Ok(children)
    }

    fn current_accounting(
        &self,
        agent_id: &str,
    ) -> Result<Option<crate::TurnAccounting>, RuntimeError> {
        self.check_layout()?;
        // state.json is the commit point. Reading the checkpoint never
        // requires replaying the transcript or preparing recovery.
        #[derive(Deserialize)]
        struct Head {
            accounting: Option<crate::TurnAccounting>,
        }
        let dir = self.agent_dir(agent_id);
        if !dir
            .join(AGENT_FILE)
            .try_exists()
            .map_err(|e| store_error("check agent", e))?
        {
            return Ok(None);
        }
        let data = fs_util::read_optional(&dir.join(STATE_FILE))?
            .ok_or_else(|| RuntimeError::Store(format!("Missing state for '{agent_id}'")))?;
        Ok(parse_up_to::<Head>(&data, STATE_FILE, STATE_SCHEMA)?.accounting)
    }

    fn archive_accounting(&self, checkpoint: &crate::TurnAccounting) -> Result<(), RuntimeError> {
        self.check_writer()?;
        let file = ArchivedAccounting {
            schema: SCHEMA_VERSION,
            checkpoint: checkpoint.clone(),
        };
        fs_util::atomic_replace(
            &self.accounting_path(&checkpoint.turn_id),
            to_pretty_json(&file)?.as_bytes(),
        )
    }

    fn archived_accounting(
        &self,
        id: &crate::TurnId,
    ) -> Result<Option<crate::TurnAccounting>, RuntimeError> {
        fs_util::read_optional(&self.accounting_path(id))?
            .map(|data| {
                parse_versioned::<ArchivedAccounting>(&data, "turn accounting")
                    .map(|f| f.checkpoint)
            })
            .transpose()
    }

    fn load_agent(&self, agent_id: &str) -> Result<Option<LoadedAgentState>, RuntimeError> {
        self.check_layout()?;
        let dir = self.agent_dir(agent_id);
        let Some(contents) = fs_util::read_optional(&dir.join(AGENT_FILE))? else {
            return Ok(None);
        };
        let agent_file: AgentFile = parse_versioned(&contents, AGENT_FILE)?;
        Ok(Some(finish_load(&dir, agent_file)?))
    }

    fn delete_agent(&self, agent_id: &str) -> Result<(), RuntimeError> {
        self.check_layout()?;
        let _claim = crate::runtime::handle::AgentLease::acquire(self, agent_id)?;
        self.forget_transcript_log(agent_id);
        let dir = self.agent_dir(agent_id);

        // agent.json is the commit point of creation, so it goes first on
        // deletion too: a delete that crashes midway then leaves the same
        // record-less directory readers already ignore, never a listed
        // agent with half its files gone.
        let agent_path = dir.join(AGENT_FILE);
        match std::fs::remove_file(&agent_path) {
            Ok(()) => fs_util::fsync_dir(&dir)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(store_error(
                    &format!("remove '{}'", agent_path.display()),
                    error,
                ));
            }
        }

        match std::fs::remove_dir_all(&dir) {
            Ok(()) => fs_util::fsync_dir(&self.agents_dir()),
            // The caller's goal is that the agent be gone; it already is.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(store_error(&format!("remove '{}'", dir.display()), error)),
        }?;

        // The record is the deletion commit point. Clear its owned rules only
        // after that commit so a rule-store failure cannot strip permissions
        // from an agent that remains resumable. A retry against an absent
        // record reaches this step again and finishes the orphan cleanup.
        self.clear_scope(
            &PermissionRuleContext {
                session_id: agent_id.to_owned(),
                project_id: None,
            },
            PermissionRuleScope::Session,
        )?;
        Ok(())
    }

    fn agent_ids(&self, identifier: Option<&str>) -> Result<Vec<String>, RuntimeError> {
        Ok(self
            .records(identifier)?
            .into_iter()
            .map(|(_, file)| file.record.id)
            .collect())
    }

    fn list_agents(&self) -> Result<Vec<LoadedAgentState>, RuntimeError> {
        self.load_records(None)
    }

    fn list_agents_by_runtime(
        &self,
        runtime_identifier: &str,
    ) -> Result<Vec<LoadedAgentState>, RuntimeError> {
        self.load_records(Some(runtime_identifier))
    }
}

impl FileRuntimeStore {
    /// Also runs on standalone reader and delete paths, which never
    /// initialize a runtime and must not create a directory just to check it.
    fn check_layout(&self) -> Result<(), RuntimeError> {
        // With the SQLite store compiled out, an existing runtime.sqlite in
        // this root means previous sessions live in a database this build
        // cannot read. Starting an empty file store beside it would look
        // exactly like silent data loss, so name the situation and the two
        // ways out instead. With the feature on, the check would misfire:
        // both defaults share this root, and running the file store beside
        // a SQLite database is then a legitimate arrangement.
        #[cfg(not(feature = "store-sqlite"))]
        {
            let sqlite_db = self.root().join("runtime.sqlite");
            if sqlite_db
                .try_exists()
                .map_err(|e| store_error("check existing SQLite store", e))?
            {
                return Err(RuntimeError::Store(format!(
                    "'{}' holds an existing SQLite runtime store, but this build compiled \
                     mentra without the `store-sqlite` feature; enable that feature to keep \
                     reading it, or point the file store at a different root",
                    sqlite_db.display()
                )));
            }
        }

        Ok(())
    }

    fn load_records(
        &self,
        identifier: Option<&str>,
    ) -> Result<Vec<LoadedAgentState>, RuntimeError> {
        self.records(identifier)?
            .into_iter()
            .map(|(dir, file)| finish_load(&dir, file))
            .collect()
    }

    fn records(
        &self,
        identifier: Option<&str>,
    ) -> Result<Vec<(std::path::PathBuf, AgentFile)>, RuntimeError> {
        self.check_layout()?;
        let agents_dir = self.agents_dir();
        let entries = match std::fs::read_dir(&agents_dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(store_error(
                    &format!("list '{}'", agents_dir.display()),
                    error,
                ));
            }
        };

        let mut agents = Vec::new();
        for entry in entries {
            let entry = entry
                .map_err(|error| store_error(&format!("list '{}'", agents_dir.display()), error))?;
            let dir = entry.path();
            // Only a directory holding an agent.json is an agent; anything
            // else — a stray file, a crashed create, a leftover temp — is not.
            let agent_path = dir.join(AGENT_FILE);
            if !dir.is_dir() || !agent_path.is_file() {
                continue;
            }
            let Some(contents) = fs_util::read_optional(&agent_path)? else {
                continue;
            };
            let agent_file: AgentFile = parse_versioned(&contents, AGENT_FILE)?;
            if identifier.is_none_or(|tag| tag == agent_file.record.runtime_identifier) {
                agents.push((dir, agent_file));
            }
        }

        agents.sort_by(|(_, a), (_, b)| {
            (a.created_at, &a.record.id).cmp(&(b.created_at, &b.record.id))
        });
        Ok(agents)
    }

    fn turn_dir(&self, id: &crate::TurnId) -> std::path::PathBuf {
        self.agent_dir(&id.agent_id)
            .join("turns")
            .join(fs_util::encode_component(id.entry_id.as_str()))
    }

    fn accounting_path(&self, id: &crate::TurnId) -> std::path::PathBuf {
        self.turn_dir(id).join("accounting.json")
    }

    fn save_record(&self, record: &PersistedAgentRecord) -> Result<(), RuntimeError> {
        self.check_writer()?;
        let path = self.agent_dir(&record.id).join(AGENT_FILE);
        let now = now_secs() as u64;
        // Mirrors the SQLite upsert: the first write settles created_at, and
        // every later one moves only updated_at.
        let created_at = match fs_util::read_optional(&path)? {
            Some(contents) => parse_versioned::<AgentFile>(&contents, AGENT_FILE)?.created_at,
            None => now,
        };
        let file = AgentFile {
            schema: SCHEMA_VERSION,
            created_at,
            updated_at: now,
            record: record.clone(),
        };
        fs_util::atomic_replace(&path, to_pretty_json(&file)?.as_bytes())
    }

    fn save_memory(&self, agent_id: &str, memory: &AgentMemoryState) -> Result<(), RuntimeError> {
        self.check_writer()?;
        let dir = self.agent_dir(agent_id);
        let log = self.transcript_log(agent_id);
        let mut index = lock_unpoisoned(&log);

        // 1. The entry log gains whatever this snapshot references that it
        //    does not already hold.
        index.append_missing(&dir.join(TRANSCRIPT_FILE), entries_of(memory))?;

        // 2. The snapshot itself, atomically: after this write the new state
        //    is what loads; before it, the old one still does.
        let state_file = decompose_memory(memory);
        fs_util::atomic_replace(
            &dir.join(STATE_FILE),
            to_pretty_json(&state_file)?.as_bytes(),
        )?;

        // A crash before cleanup leaves a preview for the old revision.
        // A reader can never apply it to the new snapshot.
        let _ = std::fs::remove_file(dir.join(PENDING_FILE));

        // state.json has already committed the turn and its charges.
        // A shell hint cannot reject that commit. Refresh it on every
        // full save so a transient error repairs itself.
        let leaf_path = dir.join(LEAF_FILE);
        if let Some(leaf) = memory.transcript.leaf() {
            let _ = fs_util::atomic_replace(&leaf_path, format!("{leaf}\n").as_bytes());
        } else {
            let _ = std::fs::remove_file(leaf_path);
        }
        Ok(())
    }
}

/// Completes a load whose record file is already parsed: reads the memory
/// snapshot and the entry log out of `dir` and assembles the loaded state.
/// Shared by [`AgentStore::load_agent`] and the listing walk, so a listed
/// agent is parsed once rather than twice.
fn finish_load(
    dir: &std::path::Path,
    agent_file: AgentFile,
) -> Result<LoadedAgentState, RuntimeError> {
    let Some(state_contents) = fs_util::read_optional(&dir.join(STATE_FILE))? else {
        return Err(RuntimeError::Store(format!(
            "Agent '{}' is missing persisted memory",
            agent_file.record.id
        )));
    };
    let state_file: StateFile = parse_up_to(&state_contents, STATE_FILE, STATE_SCHEMA)?;
    let entries = transcript_log::read_log(&dir.join(TRANSCRIPT_FILE))?;
    let mut memory = compose_memory(state_file, &entries)?;
    if memory.run.is_some()
        && let Some(json) = fs_util::read_optional(&dir.join(PENDING_FILE))?
    {
        parse_versioned::<PendingFile<'_>>(&json, PENDING_FILE)?
            .preview
            .apply(&mut memory);
    }

    Ok(LoadedAgentState {
        record: agent_file.record,
        memory,
        created_at: Some(agent_file.created_at),
        updated_at: Some(agent_file.updated_at),
    })
}

/// Only a legacy run can reference entries outside the current tree.
fn entries_of(memory: &AgentMemoryState) -> impl Iterator<Item = &TranscriptItem> {
    let baseline = memory.run.as_ref().and_then(|run| match &run.baseline {
        RunBaseline::Leaf(_) => None,
        RunBaseline::Snapshot(tree) => Some(tree),
    });
    memory
        .transcript
        .items()
        .iter()
        .chain(memory.transcript.archived())
        .chain(
            baseline
                .into_iter()
                .flat_map(|transcript| transcript.items().iter().chain(transcript.archived())),
        )
}

fn decompose_memory(memory: &AgentMemoryState) -> StateFile {
    StateFile {
        schema: STATE_SCHEMA,
        revision: memory.revision,
        accounting: memory.accounting.clone(),
        pending_turn: memory.pending_turn.clone(),
        recovery: memory.recovery.clone(),
        transcript: shape_of(&memory.transcript),
        context_views: memory.context_views.clone(),
        run: memory.run.as_ref().map(|run| RunFile {
            run_id: run.run_id.clone(),
            assistant_committed: run.assistant_committed,
            baseline: match &run.baseline {
                RunBaseline::Leaf(id) => RunBaseline::Leaf(id.clone()),
                RunBaseline::Snapshot(tree) => RunBaseline::Snapshot(shape_of(tree)),
            },
            staged_views: run.staged_views.clone(),
        }),
    }
}

fn compose_memory(
    state: StateFile,
    entries: &HashMap<String, TranscriptItem>,
) -> Result<AgentMemoryState, RuntimeError> {
    Ok(AgentMemoryState {
        transcript: transcript_from(&state.transcript, entries)?,
        context_views: state.context_views,
        pending_turn: state.pending_turn,
        recovery: state.recovery,
        revision: state.revision,
        accounting: state.accounting,
        run: state
            .run
            .map(|run| {
                Ok::<_, RuntimeError>(RunMemoryState {
                    run_id: run.run_id,
                    baseline: match run.baseline {
                        RunBaseline::Leaf(id) => RunBaseline::Leaf(id),
                        RunBaseline::Snapshot(shape) => {
                            RunBaseline::Snapshot(transcript_from(&shape, entries)?)
                        }
                    },
                    staged_views: run.staged_views,
                    assistant_committed: run.assistant_committed,
                })
            })
            .transpose()?,
    })
}

fn shape_of(transcript: &AgentTranscript) -> TranscriptShape {
    TranscriptShape {
        items: transcript
            .items()
            .iter()
            .map(|item| item.id.clone())
            .collect(),
        archive: transcript
            .archived()
            .iter()
            .map(|item| item.id.clone())
            .collect(),
    }
}

fn transcript_from(
    shape: &TranscriptShape,
    entries: &HashMap<String, TranscriptItem>,
) -> Result<AgentTranscript, RuntimeError> {
    let resolve = |id: &EntryId| {
        entries.get(id.as_str()).cloned().ok_or_else(|| {
            RuntimeError::Store(format!(
                "transcript entry '{id}' is named by state.json but missing from transcript.jsonl"
            ))
        })
    };
    Ok(AgentTranscript::from_parts(
        shape.items.iter().map(resolve).collect::<Result<_, _>>()?,
        shape
            .archive
            .iter()
            .map(resolve)
            .collect::<Result<_, _>>()?,
    ))
}
