//! A claim belongs to one live agent and work still running on its
//! behalf. Failed construction and the last handle drop release it once.

use super::{Arc, Duration, RuntimeError, RuntimeHandle, RuntimeStore};
use crate::runtime::{LoadedAgentState, next_id};

pub(crate) struct AgentLease {
    pub(crate) store: Arc<dyn RuntimeStore>,
    key: String,
    owner: String,
}

impl Drop for AgentLease {
    fn drop(&mut self) {
        let _ = self.store.release_lease(&self.key, &self.owner);
    }
}

impl AgentLease {
    pub(crate) fn acquire(store: &dyn RuntimeStore, id: &str) -> Result<Self, RuntimeError> {
        let key = format!("agent:{id}");
        // The PID allows prompt crash reclamation. The suffix prevents a
        // delayed release from unlocking a newer claim in the same process.
        let owner = format!("runtime-{}:{}", std::process::id(), next_id("claim"));
        if !store.acquire_lease(&key, &owner, Duration::MAX)? {
            return Err(RuntimeError::LeaseUnavailable(format!(
                "Agent '{id}' already has a writer"
            )));
        }
        let store = store.bind_writer(&key, &owner);
        Ok(Self { store, key, owner })
    }
}

impl RuntimeHandle {
    pub(crate) fn claim_agent(mut self, id: &str) -> Result<Self, RuntimeError> {
        self.lease = Some(Arc::new(AgentLease::acquire(
            self.persistence.store.as_ref(),
            id,
        )?));
        Ok(self)
    }

    /// A listing is a discovery hint. Only state loaded after acquisition
    /// can be repaired or handed to the runner.
    pub(crate) fn load_for_recovery(
        self,
        id: &str,
    ) -> Result<(Self, LoadedAgentState), RuntimeError> {
        let writer = self.claim_agent(id)?;
        let state = writer
            .store()
            .load_agent(id)?
            .ok_or_else(|| RuntimeError::Store(format!("No persisted agent with id '{id}'")))?;
        if state.record.id != id {
            return Err(RuntimeError::Store(format!(
                "Mismatched agent record for '{id}'"
            )));
        }
        Ok((writer, state))
    }
}
