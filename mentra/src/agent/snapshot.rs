use crate::{
    agent::AgentEvent,
    provider::TokenUsage,
    runtime::{PersistedAgentRecord, RunOptions},
};

use super::{ActiveRun, Agent, AgentEventTapGuard, AgentStatus};

impl Agent {
    pub(crate) fn emit_event(&self, event: AgentEvent) {
        self.event_bus.send(event);
    }

    /// Reports one exact provider usage sample through the agent event contract
    /// and, when this work belongs to a run, its shared token counter.
    pub(crate) fn report_provider_usage(
        &self,
        usage: &TokenUsage,
        run_options: Option<&RunOptions>,
    ) {
        self.emit_event(AgentEvent::UsageReport {
            input_tokens: usage.input_tokens.unwrap_or(0),
            output_tokens: usage.output_tokens.unwrap_or(0),
            cache_read_tokens: usage.cache_read_input_tokens.unwrap_or(0),
            cache_creation_tokens: usage.cache_creation_input_tokens.unwrap_or(0),
            reasoning_tokens: usage.reasoning_tokens.unwrap_or(0),
            thoughts_tokens: usage.thoughts_tokens.unwrap_or(0),
        });
        if let Some(options) = run_options {
            options
                .record_tokens(usage.input_tokens.unwrap_or(0) + usage.output_tokens.unwrap_or(0));
        }
    }

    pub(crate) fn event_sender(&self) -> super::AgentEventBus {
        self.event_bus.clone()
    }

    pub(crate) fn register_event_tap(
        &self,
        tap: impl Fn(&AgentEvent) + Send + Sync + 'static,
    ) -> AgentEventTapGuard {
        self.event_bus.register_tap(tap)
    }

    pub(crate) fn set_status(&mut self, status: AgentStatus) {
        self.mutate_snapshot(|snapshot| {
            snapshot.status = status;
        });
    }

    pub(super) fn publish_snapshot(&self) {
        let snapshot = self
            .snapshot
            .lock()
            .expect("agent snapshot poisoned")
            .clone();
        self.snapshot_tx.send_replace(snapshot);
    }

    pub(super) fn mutate_snapshot(&self, update: impl FnOnce(&mut crate::agent::AgentSnapshot)) {
        {
            let mut snapshot = self.snapshot.lock().expect("agent snapshot poisoned");
            update(&mut snapshot);
        }
        self.publish_snapshot();
    }

    pub(crate) fn sync_memory_snapshot(&self) {
        let memory_view = self.memory.snapshot_view();
        self.mutate_snapshot(|snapshot| {
            snapshot.history_len = memory_view.history_len;
            snapshot.current_text = memory_view.current_text;
            snapshot.pending_tool_uses = memory_view.pending_tool_uses;
        });
    }

    pub(crate) fn persisted_record(&self) -> PersistedAgentRecord {
        PersistedAgentRecord {
            id: self.id.clone(),
            runtime_identifier: self.runtime.persisted_runtime_identifier().to_string(),
            name: self.name.clone(),
            model: self.model.clone(),
            provider_id: self.provider_id.clone(),
            config: self.config.clone(),
            hidden_tools: self.hidden_tools.clone(),
            max_rounds: self.max_rounds,
            teammate_identity: self.teammate_identity.clone(),
            rounds_since_task: self.rounds_since_task,
            idle_requested: self.idle_requested,
            status: self.watch_snapshot().borrow().status.clone(),
            subagents: self.watch_snapshot().borrow().subagents.clone(),
        }
    }

    pub(crate) fn persist_agent_record(&self) -> Result<(), crate::error::RuntimeError> {
        self.runtime
            .store()
            .save_agent_record(&self.persisted_record())
    }

    pub(crate) fn start_run_checkpoint(
        &mut self,
        model_budget: usize,
    ) -> Result<String, crate::runtime::RuntimeError> {
        let run_id = self.runtime.store().start_run(&self.id)?;
        self.current_run = Some(ActiveRun {
            requests: super::ModelRequests::new(model_budget),
            preserve_dispatch: false,
            id: run_id.clone(),
            summaries: Vec::new(),
        });
        Ok(run_id)
    }

    pub(crate) fn update_run_state(
        &self,
        state: &str,
        error: Option<&str>,
    ) -> Result<(), crate::runtime::RuntimeError> {
        if let Some(run) = &self.current_run {
            self.runtime
                .store()
                .update_run_state(&run.id, state, error)?;
        }
        Ok(())
    }

    pub(super) fn finish_run_checkpoint(
        &mut self,
    ) -> Result<ActiveRun, crate::runtime::RuntimeError> {
        let run = self
            .current_run
            .take()
            .ok_or_else(|| crate::runtime::RuntimeError::Store("no run to finish".into()))?;
        if let Err(error) = self.runtime.store().finish_run(&run.id) {
            self.current_run = Some(run);
            return Err(error);
        }
        Ok(run)
    }

    pub(crate) fn fail_run_checkpoint(
        &mut self,
        error: &str,
    ) -> Result<(), crate::runtime::RuntimeError> {
        if let Some(run) = &self.current_run {
            self.runtime.store().fail_run(&run.id, error)?;
            self.current_run = None;
        }
        Ok(())
    }
}
