use std::{collections::BTreeMap, sync::Arc};

use crate::{
    Message,
    error::RuntimeError,
    runtime::RuntimeStore,
    transcript::{AgentTranscript, EntryId, TranscriptItem, transcript_item_from_message},
};

use super::{
    context::{ContextView, WorkingHistory},
    recovery::{RecoveryOutcome, TurnState, closing_message},
    snapshot::AgentSnapshotMemoryView,
    state::{AgentMemoryState, PendingTurnState, RunBaseline, RunMemoryState},
};

pub(crate) struct AgentMemory {
    agent_id: String,
    store: Arc<dyn RuntimeStore>,
    state: AgentMemoryState,
    history_cache: WorkingHistory,
    /// The last full snapshot. All previews of one response refer to it.
    base_revision: u64,
}

impl AgentMemory {
    pub fn new(
        agent_id: impl Into<String>,
        store: Arc<dyn RuntimeStore>,
        state: AgentMemoryState,
    ) -> Self {
        let history_cache = state.history();
        Self {
            agent_id: agent_id.into(),
            store,
            base_revision: state.revision,
            state,
            history_cache,
        }
    }

    pub fn begin_run(&mut self, run_id: String, user_message: Message) -> Result<(), RuntimeError> {
        let item = transcript_item_from_message(user_message);
        self.replace_accounting(Some(crate::TurnAccounting::new(
            &self.agent_id,
            item.id.clone(),
        )))?;
        self.open_run(run_id, item)
    }

    pub fn replay_run(
        &mut self,
        run_id: String,
        user_message: Message,
    ) -> Result<(), RuntimeError> {
        let mut item = transcript_item_from_message(user_message);
        let target = self.state.recovery.replay_entry.clone();
        self.select_accounting(target.as_ref())?;
        if let Some(entry_id) = target {
            item.id = entry_id;
        }
        self.open_run(run_id, item)
    }

    // Only the active checkpoint travels with each state write. Archive it
    // before replacing it. A crash between copies is harmless because readers
    // always prefer the current checkpoint.
    fn replace_accounting(
        &mut self,
        next: Option<crate::TurnAccounting>,
    ) -> Result<(), RuntimeError> {
        if let Some(previous) = &self.state.accounting {
            self.store.archive_accounting(previous)?;
        }
        self.state.accounting = next;
        Ok(())
    }

    fn select_accounting(&mut self, entry: Option<&EntryId>) -> Result<(), RuntimeError> {
        if self.accounting_entry() == entry {
            return Ok(());
        }
        let next = if let Some(id) = entry {
            let turn = crate::TurnId {
                agent_id: self.agent_id.clone(),
                entry_id: id.clone(),
            };
            Some(
                self.store
                    .archived_accounting(&turn)?
                    .filter(|record| record.turn_id == turn)
                    .ok_or_else(|| {
                        RuntimeError::Store(format!("missing checkpoint for turn {id}"))
                    })?,
            )
        } else {
            // A legacy interrupted turn has no trustworthy usage baseline.
            None
        };
        self.replace_accounting(next)
    }

    fn accounting_entry(&self) -> Option<&EntryId> {
        self.state
            .accounting
            .as_ref()
            .map(|record| &record.turn_id.entry_id)
    }

    fn open_run(&mut self, run_id: String, item: TranscriptItem) -> Result<(), RuntimeError> {
        self.state.run = Some(RunMemoryState::open(run_id, &self.state.transcript));
        self.state.pending_turn = None;
        self.state.recovery.resumable_user_message = item.message.clone();
        self.state.recovery.replay_entry = self.accounting_entry().cloned();
        self.push_transcript_item(item);
        self.persist()
    }

    pub fn append_message(&mut self, message: Message) -> Result<(), RuntimeError> {
        self.append_transcript_item(transcript_item_from_message(message))
    }

    /// Additive counterpart to [`Self::append_message`] that also attaches
    /// opaque per-call host metadata (keyed by `tool_use_id`) to the
    /// resulting transcript item, so it survives persistence and replay
    /// without mentra interpreting it (ADR-0001 §4).
    pub fn append_message_with_details(
        &mut self,
        message: Message,
        details: BTreeMap<String, serde_json::Value>,
    ) -> Result<(), RuntimeError> {
        self.append_transcript_item(transcript_item_from_message(message).with_details(details))
    }

    /// Commit the replay guard and the audit entry before a child can run.
    pub fn start_child_tool_call(&mut self, item: TranscriptItem) -> Result<(), RuntimeError> {
        let run = self
            .state
            .run
            .as_mut()
            .filter(|run| run.assistant_committed)
            .ok_or_else(|| {
                RuntimeError::Store("child tool call requires a committed turn".into())
            })?;
        run.child_dispatch_started = true;
        self.state.recovery.clear_replay();
        self.append_transcript_item(item)
    }

    /// A whole accepted batch is charged before any of its members can start.
    /// Never derive this count from tool events or surviving result blocks.
    pub fn reserve_tools(&mut self, count: usize) -> Result<(), RuntimeError> {
        if self.state.accounting.is_none() {
            return Ok(()); // Legacy turn without a trustworthy baseline.
        }
        self.persist_accounting(|accounting| {
            accounting.tool_charges = accounting.tool_charges.saturating_add(count as u64);
        })
    }

    pub fn has_open_child_dispatch(&self) -> bool {
        self.state
            .run
            .as_ref()
            .is_some_and(|run| run.child_dispatch_started)
    }

    pub fn append_transcript_item(&mut self, item: TranscriptItem) -> Result<(), RuntimeError> {
        self.push_transcript_item(item);
        self.persist()
    }

    pub fn update_pending_turn(&mut self, pending: PendingTurnState) -> Result<(), RuntimeError> {
        if self.state.pending_turn.as_ref() == Some(&pending) {
            return Ok(());
        }
        let previous = self.state.pending_turn.replace(pending);
        let revision = self.state.revision;
        self.state.revision = revision.saturating_add(1);
        if let Err(error) =
            self.store
                .save_pending_turn(&self.agent_id, self.base_revision, &self.state)
        {
            self.state.pending_turn = previous;
            self.state.revision = revision;
            return Err(error);
        }
        Ok(())
    }

    /// Commit the normalized message and the report with the same state write.
    /// Empty responses can still report usage, but do not add a message.
    pub fn commit_assistant_message(
        &mut self,
        message: Message,
        usage: Option<&crate::TokenUsage>,
    ) -> Result<(), RuntimeError> {
        let pending = self.state.pending_turn.take();
        let append = !message.content.is_empty();
        let was_committed = self
            .state
            .run
            .as_ref()
            .is_some_and(|run| run.assistant_committed);
        if append {
            self.push_transcript_item(transcript_item_from_message(message));
            if let Some(run) = &mut self.state.run {
                run.assistant_committed = true;
            }
        }
        if let Err(error) = self.persist_usage(usage) {
            self.state.pending_turn = pending;
            if append {
                self.state.transcript.discard_uncommitted_leaf();
                self.sync_history_cache();
                if let Some(run) = &mut self.state.run {
                    run.assistant_committed = was_committed;
                }
            }
            return Err(error);
        }
        Ok(())
    }

    fn persist_usage<'a>(
        &mut self,
        samples: impl IntoIterator<Item = &'a crate::TokenUsage>,
    ) -> Result<(), RuntimeError> {
        self.persist_accounting(|accounting| {
            for sample in samples {
                accounting.record(sample);
            }
        })
    }

    /// Restore rejected charges before the failure path persists the journal again.
    fn persist_accounting(
        &mut self,
        update: impl FnOnce(&mut crate::TurnAccounting),
    ) -> Result<(), RuntimeError> {
        let previous = self.state.accounting.clone();
        if let Some(accounting) = &mut self.state.accounting {
            update(accounting);
        }
        if let Err(error) = self.persist() {
            self.state.accounting = previous;
            return Err(error);
        }
        Ok(())
    }

    fn restore_baseline(&mut self, run: RunMemoryState) -> Result<(), RuntimeError> {
        match run.baseline {
            RunBaseline::Leaf(ref id) => {
                if let Err(error) = self.state.transcript.discard_after(id.as_ref()) {
                    self.state.run = Some(run);
                    return Err(RuntimeError::Branch(error));
                }
            }
            RunBaseline::Snapshot(snapshot) => self.state.transcript = snapshot,
        }
        self.sync_history_cache();
        Ok(())
    }

    pub fn rollback_failed_run(&mut self) -> Result<(), RuntimeError> {
        if let Some(run) = self.state.run.take() {
            self.restore_baseline(run)?;
        }
        self.state.pending_turn = None;
        self.persist()
    }

    /// Opens a run that continues the interrupted turn from the transcript's
    /// end, appending no user message of its own.
    ///
    /// The baseline is the transcript as recovery left it, and the
    /// interrupted marker stays set until the run finishes: a continuation
    /// that fails, or crashes before the model commits anything, rolls back
    /// to exactly the turn it set out to continue.
    pub fn begin_continuation(&mut self, run_id: String) -> Result<(), RuntimeError> {
        let target = self.state.recovery.interrupted_entry.clone();
        self.select_accounting(target.as_ref())?;
        self.state.run = Some(RunMemoryState::open(run_id, &self.state.transcript));
        self.state.pending_turn = None;
        self.persist()
    }

    pub fn finish_run(&mut self) -> Result<(), RuntimeError> {
        self.state.pending_turn = None;
        if let Some(run) = self.state.run.take() {
            self.state.context_views.extend(run.staged_views);
        }
        self.state.recovery = Default::default();
        self.persist()
    }

    /// Settles a run the previous process left open.
    ///
    /// - Nothing the model said was committed: the run rolls back to its
    ///   baseline and its user message stays resumable, as before #64.
    /// - The last committed message is an assistant message with no
    ///   unresolved tool calls: the turn finished, and only its bookkeeping
    ///   was lost.
    /// - Otherwise the turn was interrupted: every unresolved call is closed
    ///   with an error result (never re-executed), the transcript is kept,
    ///   and the turn is marked for [`begin_continuation`](Self::begin_continuation).
    ///
    /// With no open run, state that an older version recovered — its
    /// transcript ending in calls nobody answered — is repaired the same way.
    pub fn recover(&mut self) -> Result<RecoveryOutcome, RuntimeError> {
        let outcome = self.reconcile()?;
        if outcome.changed {
            self.persist()?;
        }
        Ok(outcome)
    }

    /// Stage the journal portion of an owned store recovery. The caller
    /// commits this snapshot together with the run and delivery updates,
    /// or discards this freshly loaded AgentMemory on failure.
    pub(crate) fn prepare_restore(&mut self) -> Result<RecoveryOutcome, RuntimeError> {
        let outcome = self.reconcile()?;
        if outcome.changed {
            self.state.revision = self.state.revision.saturating_add(1);
            self.base_revision = self.state.revision;
        }
        Ok(outcome)
    }

    fn reconcile(&mut self) -> Result<RecoveryOutcome, RuntimeError> {
        let Some(run) = self.state.run.take() else {
            if let TurnState::Interrupted { unresolved } = TurnState::of(&self.state.transcript)
                && !unresolved.is_empty()
            {
                self.close_interrupted_turn(&unresolved);
                return Ok(RecoveryOutcome {
                    changed: true,
                    interrupted_run_id: None,
                });
            }
            return Ok(RecoveryOutcome::default());
        };

        let interrupted_run_id = run.run_id.clone();
        if run.assistant_committed {
            self.state.recovery.clear_replay();
            self.state.context_views.extend(run.staged_views);
            match TurnState::of(&self.state.transcript) {
                TurnState::Finished => self.state.recovery.clear_interruption(),
                TurnState::Interrupted { unresolved } => self.close_interrupted_turn(&unresolved),
            }
        } else {
            self.restore_baseline(run)?;
        }

        self.state.pending_turn = None;
        Ok(RecoveryOutcome {
            changed: true,
            interrupted_run_id: Some(interrupted_run_id),
        })
    }

    fn close_interrupted_turn(&mut self, unresolved: &[String]) {
        if let Some(message) = closing_message(unresolved) {
            self.push_transcript_item(transcript_item_from_message(message));
        }
        self.state.recovery.interrupted_turn = true;
        self.state.recovery.interrupted_entry = self.accounting_entry().cloned();
    }

    /// Whether the transcript ends inside a turn a crash interrupted, which
    /// [`begin_continuation`](Self::begin_continuation) picks back up.
    pub fn has_interrupted_turn(&self) -> bool {
        if self
            .state
            .run
            .as_ref()
            .is_some_and(|run| run.assistant_committed)
        {
            return matches!(
                TurnState::of(&self.state.transcript),
                TurnState::Interrupted { .. }
            );
        }
        self.state.recovery.interrupted_turn
    }

    /// Moves the transcript leaf back to `id` and re-derives history.
    pub fn branch_from(&mut self, id: &EntryId) -> Result<usize, RuntimeError> {
        let changed = self.state.transcript.leaf() != Some(id);
        let moved = self
            .state
            .transcript
            .branch_from(id)
            .map_err(RuntimeError::Branch)?;
        // The next turn now starts from `id`, chosen by the host, so whatever
        // turn the old leaf was interrupted in is no longer the one to finish.
        self.state.recovery.clear_interruption();
        if changed {
            // Replaying the same entry under another parent would change
            // its immutable identity and charge the abandoned turn.
            self.state.recovery.clear_replay();
        }
        self.sync_history_cache();
        self.persist()?;
        Ok(moved)
    }

    pub fn transcript(&self) -> &AgentTranscript {
        &self.state.transcript
    }

    pub fn history(&self) -> &[Message] {
        &self.history_cache.messages
    }

    pub fn revision(&self) -> u64 {
        self.state.revision
    }

    pub fn last_message(&self) -> Option<&Message> {
        self.state
            .transcript
            .items()
            .iter()
            .rev()
            .find_map(|item| item.message.as_ref())
    }

    pub fn resumable_user_message(&self) -> Option<&Message> {
        self.state.recovery.resumable_user_message.as_ref()
    }

    pub fn snapshot_view(&self) -> AgentSnapshotMemoryView {
        AgentSnapshotMemoryView::new(&self.state, self.history().len())
    }

    pub fn state(&self) -> &AgentMemoryState {
        &self.state
    }

    pub fn current_run_delta(&self) -> Option<Vec<Message>> {
        let run = self.state.run.as_ref()?;
        let previous = match &run.baseline {
            RunBaseline::Leaf(id) => id.as_ref(),
            RunBaseline::Snapshot(snapshot) => snapshot.leaf(),
        };
        let start = self.state.transcript.suffix_start(previous).ok()?;
        Some(self.state.transcript.projected_messages_from(start))
    }

    pub fn try_apply_compaction(
        &mut self,
        base_revision: u64,
        transcript: AgentTranscript,
        usage: &[crate::TokenUsage],
    ) -> Result<bool, RuntimeError> {
        if self.state.revision != base_revision {
            return Ok(false);
        }
        let Some(anchor) = self.state.transcript.leaf().cloned() else {
            return Ok(false);
        };
        let view = ContextView::capture(&self.state.transcript, transcript);
        let previous = self.state.target_views().insert(anchor.clone(), view);
        if let Err(error) = self.persist_usage(usage) {
            let views = self.state.target_views();
            if let Some(previous) = previous {
                views.insert(anchor, previous);
            } else {
                views.remove(&anchor);
            }
            return Err(error);
        }
        self.sync_history_cache();
        Ok(true)
    }

    fn push_transcript_item(&mut self, item: TranscriptItem) {
        self.history_cache.push(&item);
        self.state.transcript.push(item);
    }

    fn sync_history_cache(&mut self) {
        self.history_cache = self.state.history();
    }

    fn persist(&mut self) -> Result<(), RuntimeError> {
        let revision = self.state.revision;
        self.state.revision = revision.saturating_add(1);
        if let Err(error) = self.store.save_agent_memory(&self.agent_id, &self.state) {
            self.state.revision = revision;
            return Err(error);
        }
        self.base_revision = self.state.revision;
        Ok(())
    }
}

impl PendingTurnState {
    pub fn new(
        current_text: String,
        pending_tool_uses: Vec<crate::agent::PendingToolUseSummary>,
    ) -> Self {
        Self {
            current_text,
            pending_tool_uses,
        }
    }
}
