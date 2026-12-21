use std::collections::HashMap;

use crate::{
    background::{BackgroundNotification, BackgroundStore, BackgroundTaskSummary},
    runtime::RuntimeError,
};

use super::{DeliveryState, VolatileRuntimeStore};

struct BackgroundJobEntry {
    task: BackgroundTaskSummary,
    notification_state: DeliveryState,
    /// When this entry was last upserted, as a store-local sequence number —
    /// the in-memory stand-in for the SQLite store's `updated_at` column,
    /// with strictly finer resolution than its one-second timestamps.
    updated_seq: u64,
}

/// Background-task notifications keyed by `(agent_id, task_id)`, mirroring
/// the default store's `background_jobs` table.
#[derive(Default)]
pub(super) struct BackgroundState {
    jobs: HashMap<(String, String), BackgroundJobEntry>,
    next_seq: u64,
}

fn notification_state_from_raw(value: i64) -> DeliveryState {
    match value {
        0 => DeliveryState::Pending,
        1 => DeliveryState::Inflight,
        _ => DeliveryState::Acked,
    }
}

impl BackgroundState {
    pub(super) fn recover(&mut self, id: &str, report: &mut crate::AgentRecovery) {
        for ((agent_id, _), job) in &mut self.jobs {
            if agent_id != id {
                continue;
            }
            if job.task.status == crate::BackgroundTaskStatus::Running {
                job.task.status = crate::BackgroundTaskStatus::Interrupted;
                self.next_seq += 1;
                job.updated_seq = self.next_seq;
                report.interrupted_tasks += 1;
            } else if job.notification_state == DeliveryState::Inflight {
                report.requeued_notifications += 1;
            } else {
                continue;
            }
            job.notification_state = DeliveryState::Pending;
        }
    }
}

impl BackgroundStore for VolatileRuntimeStore {
    fn load_background_tasks(
        &self,
        agent_id: &str,
    ) -> Result<Vec<BackgroundTaskSummary>, RuntimeError> {
        let state = self.lock();
        let mut tasks: Vec<_> = state
            .background
            .jobs
            .iter()
            .filter(|((aid, _), _)| aid == agent_id)
            .map(|(_, entry)| entry.task.clone())
            .collect();
        tasks.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(tasks)
    }

    fn upsert_background_task(
        &self,
        agent_id: &str,
        task: &BackgroundTaskSummary,
        notification_state: i64,
    ) -> Result<(), RuntimeError> {
        let mut state = self.writer_lock()?;
        state.background.next_seq += 1;
        let updated_seq = state.background.next_seq;
        state.background.jobs.insert(
            (agent_id.to_string(), task.id.clone()),
            BackgroundJobEntry {
                task: task.clone(),
                notification_state: notification_state_from_raw(notification_state),
                updated_seq,
            },
        );
        Ok(())
    }

    fn drain_background_notifications(
        &self,
        agent_id: &str,
    ) -> Result<Vec<BackgroundNotification>, RuntimeError> {
        let mut state = self.lock();
        // Completion order, id tie-break — the default store's
        // `ORDER BY updated_at, id`. Map iteration order would batch two
        // finished tasks in an arbitrary order.
        let mut pending: Vec<(&(String, String), &mut BackgroundJobEntry)> = state
            .background
            .jobs
            .iter_mut()
            .filter(|((aid, _), entry)| {
                aid == agent_id && entry.notification_state == DeliveryState::Pending
            })
            .collect();
        pending.sort_by(|((_, id_a), entry_a), ((_, id_b), entry_b)| {
            (entry_a.updated_seq, id_a).cmp(&(entry_b.updated_seq, id_b))
        });

        let mut out = Vec::new();
        for (_, entry) in pending {
            entry.notification_state = DeliveryState::Inflight;
            out.push(BackgroundNotification {
                task_id: entry.task.id.clone(),
                command: entry.task.command.clone(),
                cwd: entry.task.cwd.clone(),
                status: entry.task.status.clone(),
                output_preview: entry
                    .task
                    .output_preview
                    .clone()
                    .unwrap_or_else(|| "(no output)".to_string()),
            });
        }
        Ok(out)
    }

    fn has_deliverable_background_notifications(
        &self,
        agent_id: &str,
    ) -> Result<bool, RuntimeError> {
        Ok(self.lock().background.jobs.iter().any(|((aid, _), entry)| {
            aid == agent_id && entry.notification_state == DeliveryState::Pending
        }))
    }

    fn has_pending_background_notifications(&self, agent_id: &str) -> Result<bool, RuntimeError> {
        Ok(self.lock().background.jobs.iter().any(|((aid, _), entry)| {
            aid == agent_id
                && matches!(
                    entry.notification_state,
                    DeliveryState::Pending | DeliveryState::Inflight
                )
        }))
    }

    fn ack_background_notifications(&self, agent_id: &str) -> Result<(), RuntimeError> {
        let mut state = self.lock();
        for ((aid, _), entry) in state.background.jobs.iter_mut() {
            if aid == agent_id && entry.notification_state == DeliveryState::Inflight {
                entry.notification_state = DeliveryState::Acked;
            }
        }
        Ok(())
    }

    fn requeue_background_notifications(&self, agent_id: &str) -> Result<(), RuntimeError> {
        let mut state = self.lock();
        for ((aid, _), entry) in state.background.jobs.iter_mut() {
            if aid == agent_id && entry.notification_state == DeliveryState::Inflight {
                entry.notification_state = DeliveryState::Pending;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use crate::background::{BackgroundStore, BackgroundTaskStatus, BackgroundTaskSummary};

    use super::super::VolatileRuntimeStore;

    fn summary(id: &str) -> BackgroundTaskSummary {
        BackgroundTaskSummary {
            id: id.to_string(),
            command: "echo hi".to_string(),
            cwd: PathBuf::from("/tmp"),
            status: BackgroundTaskStatus::Running,
            output_preview: None,
        }
    }

    #[test]
    fn drain_then_ack_notifications() {
        let store = VolatileRuntimeStore::new();
        store
            .upsert_background_task("agent-1", &summary("bg-1"), 0)
            .expect("seed pending task");

        assert!(
            store
                .has_deliverable_background_notifications("agent-1")
                .expect("has deliverable")
        );

        let drained = store
            .drain_background_notifications("agent-1")
            .expect("drain notifications");
        assert_eq!(drained.len(), 1);
        assert_eq!(drained[0].task_id, "bg-1");

        // Draining moves the notification to in-flight; it is no longer
        // freshly deliverable, but it is still pending overall.
        assert!(
            !store
                .has_deliverable_background_notifications("agent-1")
                .expect("has deliverable after drain")
        );
        assert!(
            store
                .has_pending_background_notifications("agent-1")
                .expect("has pending after drain")
        );

        store
            .ack_background_notifications("agent-1")
            .expect("ack notifications");
        assert!(
            !store
                .has_pending_background_notifications("agent-1")
                .expect("has pending after ack")
        );
    }

    #[test]
    fn background_tasks_are_scoped_per_agent() {
        let store = VolatileRuntimeStore::new();
        store
            .upsert_background_task("agent-a", &summary("bg-1"), 2)
            .expect("seed agent a");
        store
            .upsert_background_task("agent-b", &summary("bg-1"), 2)
            .expect("seed agent b");

        assert_eq!(
            store
                .load_background_tasks("agent-a")
                .expect("load agent a")
                .len(),
            1
        );
        assert_eq!(
            store
                .load_background_tasks("agent-b")
                .expect("load agent b")
                .len(),
            1
        );
    }
}
