//! Existing sessions can be inspected without opening a writer, creating
//! tables or applying migrations. A missing database is an empty store.

use super::*;
use rusqlite::OpenFlags;

impl SqliteRuntimeStore {
    pub(super) fn read_connection(&self) -> Result<Option<Connection>, RuntimeError> {
        if !self
            .path
            .try_exists()
            .map_err(|e| RuntimeError::Store(e.to_string()))?
        {
            return Ok(None);
        }
        let conn = Connection::open_with_flags(
            &self.path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(sqlite_error)?;
        conn.busy_timeout(Duration::from_secs(5))
            .map_err(sqlite_error)?;
        // Pin the record, memory and preview to a single SQLite snapshot.
        conn.execute_batch("BEGIN DEFERRED").map_err(sqlite_error)?;
        Ok(Some(conn))
    }

    pub(super) fn read_agent(&self, id: &str) -> Result<Option<LoadedAgentState>, RuntimeError> {
        let Some(conn) = self.read_connection()? else {
            return Ok(None);
        };
        let previews = conn
            .table_exists(None, "agent_pending_turn")
            .map_err(sqlite_error)?;
        load(&conn, id, previews)
    }

    pub(super) fn read_agents(
        &self,
        identifier: Option<&str>,
    ) -> Result<Vec<LoadedAgentState>, RuntimeError> {
        let Some(conn) = self.read_connection()? else {
            return Ok(Vec::new());
        };
        let previews = conn
            .table_exists(None, "agent_pending_turn")
            .map_err(sqlite_error)?;
        ids(&conn, identifier)?
            .into_iter()
            .map(|id| {
                load(&conn, &id, previews)?
                    .ok_or_else(|| RuntimeError::Store(format!("Agent '{id}' disappeared")))
            })
            .collect()
    }
}

pub(super) fn ids(
    conn: &Connection,
    identifier: Option<&str>,
) -> Result<Vec<String>, RuntimeError> {
    let mut stmt = conn
        .prepare(
            "SELECT id FROM agents WHERE ?1 IS NULL OR runtime_identifier = ?1
         ORDER BY created_at,id",
        )
        .map_err(sqlite_error)?;
    stmt.query_map([identifier], |row| row.get(0))
        .map_err(sqlite_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sqlite_error)
}

fn load(
    conn: &Connection,
    agent_id: &str,
    has_previews: bool,
) -> Result<Option<LoadedAgentState>, RuntimeError> {
    let record = conn
        .query_row(
            r#"
                SELECT
                    id, runtime_identifier, name, model, provider_id, config_json,
                    hidden_tools_json, max_rounds, teammate_identity_json, rounds_since_task,
                    idle_requested, status_json, subagents_json, created_at, updated_at
                FROM agents WHERE id = ?1
                "#,
            params![agent_id],
            |row| {
                let provider_id: String = row.get(4)?;
                let config_json: String = row.get(5)?;
                let hidden_tools_json: String = row.get(6)?;
                let teammate_identity_json: Option<String> = row.get(8)?;
                let status_json: String = row.get(11)?;
                let subagents_json: String = row.get(12)?;
                let record = PersistedAgentRecord {
                    id: row.get(0)?,
                    runtime_identifier: row.get(1)?,
                    name: row.get(2)?,
                    model: row.get(3)?,
                    provider_id: ProviderId::from(provider_id),
                    config: from_json(&config_json).map_err(to_sql_error)?,
                    hidden_tools: from_json(&hidden_tools_json).map_err(to_sql_error)?,
                    max_rounds: row.get::<_, Option<i64>>(7)?.map(|value| value as usize),
                    teammate_identity: teammate_identity_json
                        .map(|json| from_json(&json))
                        .transpose()
                        .map_err(to_sql_error)?,
                    rounds_since_task: row.get::<_, i64>(9)? as usize,
                    idle_requested: row.get::<_, i64>(10)? != 0,
                    status: from_json(&status_json).map_err(to_sql_error)?,
                    subagents: from_json(&subagents_json).map_err(to_sql_error)?,
                };
                Ok((
                    record,
                    row.get::<_, i64>(13)? as u64,
                    row.get::<_, i64>(14)? as u64,
                ))
            },
        )
        .optional()
        .map_err(sqlite_error)?;
    let Some((record, created_at, updated_at)) = record else {
        return Ok(None);
    };

    let query = if has_previews {
        "SELECT state_json, pending_json FROM agent_memory
             LEFT JOIN agent_pending_turn USING(agent_id) WHERE agent_id = ?1"
    } else {
        "SELECT state_json, NULL FROM agent_memory WHERE agent_id = ?1"
    };
    let memory = conn
        .query_row(query, params![agent_id], |row| {
            let state_json: String = row.get(0)?;
            let envelope: MemoryEnvelope<AgentMemoryState> =
                from_json(&state_json).map_err(to_sql_error)?;
            let mut state = match envelope.journal_v2 {
                Some(current) => current,
                None => from_json(&state_json).map_err(to_sql_error)?,
            };
            if let Some(json) = row.get::<_, Option<String>>(1)? {
                let preview: Preview<'_> = from_json(&json).map_err(to_sql_error)?;
                preview.apply(&mut state);
            }
            Ok(state)
        })
        .optional()
        .map_err(sqlite_error)?;
    let Some(memory) = memory else {
        return Err(RuntimeError::Store(format!(
            "Agent '{agent_id}' is missing persisted memory"
        )));
    };

    Ok(Some(LoadedAgentState {
        record,
        memory,
        created_at: Some(created_at),
        updated_at: Some(updated_at),
    }))
}
