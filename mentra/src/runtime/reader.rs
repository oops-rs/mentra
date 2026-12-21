//! Read persisted state without opening an execution runtime.

use std::collections::HashSet;

use super::{AgentStore, PersistedAgentSummary, RuntimeError};
use crate::{AgentTranscript, Message, TurnAccounting, TurnId};

/// A borrowed view of stored sessions. No model registration, execution
/// lease or recovery is involved. Each call reads the currently persisted
/// state, including any in-progress run, without attempting to settle it.
///
/// ```no_run
/// use mentra::{AgentStore, FileRuntimeStore};
/// let store = FileRuntimeStore::new("workspace");
/// let reader = store.reader();
/// for agent in reader.list_persisted_agents("default")? {
///     let usage = reader.latest_turn_accounting(&agent.id)?;
/// }
/// # Ok::<(), mentra::error::RuntimeError>(())
/// ```
#[derive(Clone, Copy)]
pub struct StoreReader<'a> {
    store: &'a dyn AgentStore,
}

impl<'a> StoreReader<'a> {
    /// Borrow a concrete store or a trait object. The caller controls
    /// access to the store and the identifiers it shares with readers.
    pub fn new(store: &'a dyn AgentStore) -> Self {
        Self { store }
    }

    /// Lists persisted agents for a runtime identifier without reviving them.
    pub fn list_persisted_agents(
        &self,
        runtime_identifier: &str,
    ) -> Result<Vec<PersistedAgentSummary>, RuntimeError> {
        self.store
            .list_agents_by_runtime(runtime_identifier)
            .map(|states| {
                states
                    .into_iter()
                    .map(|state| PersistedAgentSummary {
                        id: state.record.id,
                        runtime_identifier: state.record.runtime_identifier,
                        name: state.record.name,
                        is_teammate: state.record.teammate_identity.is_some(),
                        status: state.record.status,
                        history_len: state.memory.history_len(),
                        created_at: state.created_at,
                        updated_at: state.updated_at,
                    })
                    .collect()
            })
    }

    /// Source entries including archived branches. Streaming previews
    /// are separate from the transcript and never appear in this result.
    pub fn replay(&self, agent_id: &str) -> Result<Option<AgentTranscript>, RuntimeError> {
        Ok(self
            .store
            .load_agent(agent_id)?
            .map(|s| s.memory.transcript))
    }

    /// Working messages on the selected branch, with the same compaction
    /// and tool-result ordering as a live agent's history.
    pub fn history(&self, agent_id: &str) -> Result<Option<Vec<Message>>, RuntimeError> {
        Ok(self
            .store
            .load_agent(agent_id)?
            .map(|s| s.memory.messages()))
    }

    /// Latest selected turn, including delegated usage. A legacy session
    /// or an agent with no checkpoint has no accounting result.
    pub fn latest_turn_accounting(
        &self,
        agent_id: &str,
    ) -> Result<Option<TurnAccounting>, RuntimeError> {
        self.read_accounting(agent_id, None)
    }

    /// Read a cumulative checkpoint by its durable key. Missing linked
    /// turns are errors to prevent silently returning a partial total.
    pub fn turn_accounting(&self, id: &TurnId) -> Result<Option<TurnAccounting>, RuntimeError> {
        self.read_accounting(&id.agent_id, Some(id))
    }

    fn local_accounting(
        &self,
        agent_id: &str,
        id: Option<&TurnId>,
    ) -> Result<Option<TurnAccounting>, RuntimeError> {
        let store = self.store;
        let head = store.current_accounting(agent_id)?;
        match id {
            Some(turn) if head.as_ref().map(|record| &record.turn_id) != Some(turn) => {
                store.archived_accounting(turn)
            }
            _ => Ok(head),
        }
    }

    fn read_accounting(
        &self,
        agent_id: &str,
        id: Option<&TurnId>,
    ) -> Result<Option<TurnAccounting>, RuntimeError> {
        let Some(mut total) = self.local_accounting(agent_id, id)? else {
            return Ok(None);
        };
        let store = self.store;
        let mut pending = store.delegated_turns(&total.turn_id)?;
        if !pending.is_empty() {
            let mut seen = HashSet::from([total.turn_id.clone()]);
            while let Some(child) = pending.pop() {
                if !seen.insert(child.clone()) {
                    continue;
                }
                let part = self
                    .local_accounting(&child.agent_id, Some(&child))?
                    .ok_or_else(|| {
                        RuntimeError::Store(format!("Missing delegated accounting for {child:?}"))
                    })?;
                total.include_delegated(&part);
                pending.extend(store.delegated_turns(&child)?);
            }
        }
        Ok(Some(total))
    }
}
