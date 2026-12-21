//! One transaction per claimed agent, including the run and its deliveries.

use super::*;
use crate::runtime::{AgentRecovery, recovery::INTERRUPTED_REASON};

impl SqliteRuntimeStore {
    pub(super) fn recover_owned(
        &self,
        record: &PersistedAgentRecord,
        memory: &AgentMemoryState,
        report: &mut AgentRecovery,
    ) -> Result<(), RuntimeError> {
        let id = &record.id;
        if self
            .writer
            .as_ref()
            .is_none_or(|claim| claim.key != format!("agent:{id}"))
        {
            return Err(RuntimeError::LeaseUnavailable(format!(
                "No recovery claim for '{id}'"
            )));
        }
        self.write(|tx| {
            if let Some(run_id) = &report.interrupted_run_id {
                tx.execute(
                    "UPDATE agent_runs SET state='interrupted', error=?3, updated_at=?4
                     WHERE id=?1 AND agent_id=?2",
                    params![run_id, id, INTERRUPTED_REASON, now_secs()],
                )
                .map_err(sqlite_error)?;
                self.write_agent(tx, record)?;
            }
            if report.journal_repaired {
                self.write_agent_memory(tx, id, memory)?;
            }
            recover_deliveries(tx, record, report)
        })
    }
}

fn recover_deliveries(
    tx: &Connection,
    record: &PersistedAgentRecord,
    report: &mut AgentRecovery,
) -> Result<(), RuntimeError> {
    let id = &record.id;
    // The mailbox address is shared. New deliveries remember the exact
    // consumer. For legacy rows, defer while any namesake is active.
    report.requeued_messages = tx
        .execute(
            "UPDATE team_inbox SET delivery_state = ?1, delivery_key=NULL
         WHERE delivery_state = ?2 AND team_dir = ?3 AND recipient = ?4
           AND (delivery_key = 'agent:' || ?5 OR (delivery_key IS NULL AND NOT EXISTS (
             SELECT 1 FROM agents AS a JOIN leases AS l ON l.key='agent:' || a.id
             WHERE a.team_dir=?3 AND a.name=?4 AND a.id<>?5 AND l.expires_at>?6
           )))",
            params![
                DELIVERY_PENDING,
                DELIVERY_INFLIGHT,
                SqliteRuntimeStore::team_key(&record.config.team.team_dir),
                record.name,
                id,
                now_secs()
            ],
        )
        .map_err(sqlite_error)?;
    report.requeued_notifications = tx
        .execute(
            "UPDATE background_jobs SET notification_state=?1
         WHERE notification_state=?2 AND agent_id=?3",
            params![DELIVERY_PENDING, DELIVERY_INFLIGHT, id],
        )
        .map_err(sqlite_error)?;

    let mut stmt = tx
        .prepare(
            "SELECT id,payload_json FROM background_jobs WHERE agent_id=?1 ORDER BY created_at,id",
        )
        .map_err(sqlite_error)?;
    let jobs = stmt
        .query_map([id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(sqlite_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sqlite_error)?;
    for (job_id, payload) in jobs {
        let mut task: BackgroundTaskSummary = from_json(&payload)?;
        if task.status == BackgroundTaskStatus::Running {
            task.status = BackgroundTaskStatus::Interrupted;
            report.interrupted_tasks += tx
                .execute(
                    "UPDATE background_jobs SET payload_json=?3,notification_state=?4,
                 notification_seq=(SELECT COALESCE(MAX(notification_seq),0)+1 FROM background_jobs),
                 updated_at=?5 WHERE agent_id=?1 AND id=?2",
                    params![id, job_id, to_json(&task)?, DELIVERY_PENDING, now_secs()],
                )
                .map_err(sqlite_error)?;
        }
    }
    Ok(())
}
