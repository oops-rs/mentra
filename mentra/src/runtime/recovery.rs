//! An opener can validate the store. Only an exclusive agent claim can
//! settle the journal, rewind deliveries or interrupt abandoned work.

use super::{PersistedAgentRecord, Runtime, RuntimeError, RuntimeHandle, RuntimeHookEvent};
use crate::{
    agent::AgentStatus,
    memory::journal::{AgentMemory, AgentMemoryState},
};

#[cfg(test)]
mod tests;

pub(super) const INTERRUPTED_REASON: &str = "recovered after interruption";

/// Repairs committed for one agent. A repeated recovery without new
/// work has no changes. Task completions never cause tool re-execution.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentRecovery {
    pub agent_id: String,
    pub journal_repaired: bool,
    pub interrupted_run_id: Option<String>,
    pub interrupted_tasks: usize,
    pub requeued_messages: usize,
    pub requeued_notifications: usize,
}

impl AgentRecovery {
    /// Whether this claim actually repaired anything.
    pub fn changed(&self) -> bool {
        self.journal_repaired
            || self.interrupted_tasks != 0
            || self.requeued_messages != 0
            || self.requeued_notifications != 0
    }
}

impl Runtime {
    /// Repair a specific agent without resuming it or contacting a model.
    /// Returns [`RuntimeError::LeaseUnavailable`] if a writer is still active.
    /// The temporary claim is released on success and failure.
    pub fn recover_agent(&self, id: &str) -> Result<AgentRecovery, RuntimeError> {
        let (writer, mut state) = self.handle.clone().load_for_recovery(id)?;
        let (_, report) = writer.recover_claimed(&mut state.record, state.memory)?;
        Ok(report)
    }

    /// Reconcile abandoned work for this runtime identifier. Live agents
    /// are skipped. Only changed records are returned. Each agent is a
    /// separate commit, so it is safe to repeat this after a partial failure.
    /// Ordinary resume performs the same repair on the selected agent.
    pub fn recover_orphaned(&self) -> Result<Vec<AgentRecovery>, RuntimeError> {
        let scope = self.handle.persisted_runtime_identifier();
        let mut repaired = Vec::new();
        for candidate in self.handle.store().list_agents_by_runtime(scope)? {
            let id = &candidate.record.id;
            let (writer, mut state) = match self.handle.clone().load_for_recovery(id) {
                Err(RuntimeError::LeaseUnavailable(_)) => continue,
                result => result?,
            };
            if state.record.runtime_identifier != scope {
                continue;
            }
            let (_, report) = writer.recover_claimed(&mut state.record, state.memory)?;
            if report.changed() {
                repaired.push(report);
            }
        }
        Ok(repaired)
    }
}

impl RuntimeHandle {
    pub(crate) fn recover_claimed(
        &self,
        record: &mut PersistedAgentRecord,
        state: AgentMemoryState,
    ) -> Result<(AgentMemory, AgentRecovery), RuntimeError> {
        let store = self.store();
        let mut memory = AgentMemory::new(record.id.clone(), store.clone(), state);
        let plan = memory.prepare_restore()?;
        if plan.interrupted_run_id.is_some() {
            record.status = AgentStatus::Interrupted;
        }
        let mut report = AgentRecovery {
            agent_id: record.id.clone(),
            journal_repaired: plan.changed,
            interrupted_run_id: plan.interrupted_run_id,
            ..Default::default()
        };
        store.commit_recovery(record, memory.state(), &mut report)?;
        if report.changed() {
            let _ = self.emit_hook(RuntimeHookEvent::AgentRecovered {
                agent_id: record.id.clone(),
                interrupted_run_id: report.interrupted_run_id.clone(),
            });
        }
        Ok((memory, report))
    }
}
