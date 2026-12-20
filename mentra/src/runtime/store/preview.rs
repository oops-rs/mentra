//! A streaming preview can advance only the pending response. Its base
//! revision and run identity must both match the committed journal. A late
//! preview cannot resurrect a draft after commit, rollback or another run.

use std::borrow::Cow;

use serde::{Deserialize, Serialize};

use crate::memory::journal::{AgentMemoryState, PendingTurnState};
use crate::runtime::RuntimeError;

#[derive(Serialize, Deserialize)]
pub(crate) struct Preview<'a> {
    base_revision: u64,
    revision: u64,
    run_id: Cow<'a, str>,
    pending_turn: Cow<'a, PendingTurnState>,
}

impl<'a> Preview<'a> {
    pub(crate) fn capture(
        base_revision: u64,
        state: &'a AgentMemoryState,
    ) -> Result<Self, RuntimeError> {
        let (Some(run), Some(pending)) = (&state.run, &state.pending_turn) else {
            return Err(RuntimeError::Store(
                "preview requires an open model request".into(),
            ));
        };
        Ok(Self {
            base_revision,
            revision: state.revision,
            run_id: Cow::Borrowed(&run.run_id),
            pending_turn: Cow::Borrowed(pending),
        })
    }

    pub(crate) fn apply(self, state: &mut AgentMemoryState) {
        if state.revision == self.base_revision
            && self.revision > self.base_revision
            && state
                .run
                .as_ref()
                .is_some_and(|run| run.run_id == self.run_id)
        {
            state.revision = self.revision;
            state.pending_turn = Some(self.pending_turn.into_owned());
        }
    }
}
