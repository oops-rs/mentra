//! The SQLite-backed [`RuntimeStore`], mentra's default persistent store.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::{
    background::{
        BackgroundNotification, BackgroundStore, BackgroundTaskStatus, BackgroundTaskSummary,
    },
    memory::journal::AgentMemoryState,
    memory::{MemoryCursor, MemoryRecord, MemoryScope, MemorySearchRequest, MemoryStore},
    provider::ProviderId,
    runtime::TaskItem,
    session::permission::{RememberedRule, RuleKey},
    session::{PermissionRuleAddress, PermissionRuleScope},
    team::{TeamMemberSummary, TeamMessage, TeamProtocolRequestSummary, TeamStore},
};

use super::error::RuntimeError;
use super::store::{
    AgentStore, AuditStore, LeaseStore, LoadedAgentState, PermissionRuleContext,
    PermissionRuleStore, PersistedAgentRecord, Preview, RunStore, TaskStateSnapshot, TaskStore,
    canonicalize_permission_rules, default_store_dir, next_id, now_secs,
};

/// A legacy reader expects the required revision at the top level. The
/// envelope makes it refuse an upgraded journal instead of silently dropping
/// accounting and projecting the entire source tree on its next save.
#[derive(serde::Serialize, serde::Deserialize)]
struct MemoryEnvelope<T> {
    journal_v2: Option<T>,
}

const DELIVERY_PENDING: i64 = 0;
const DELIVERY_INFLIGHT: i64 = 1;
const DELIVERY_ACKED: i64 = 2;

impl TeamStore for SqliteRuntimeStore {
    fn unread_team_count(&self, team_dir: &Path, agent_name: &str) -> Result<usize, RuntimeError> {
        let conn = self.open()?;
        let count = conn
            .query_row(
                "SELECT COUNT(*) FROM team_inbox WHERE team_dir = ?1 AND recipient = ?2 AND delivery_state = ?3",
                params![Self::team_key(team_dir), agent_name, DELIVERY_PENDING],
                |row| row.get::<_, i64>(0),
            )
            .map_err(sqlite_error)?;
        Ok(count as usize)
    }

    fn load_team_members(&self, team_dir: &Path) -> Result<Vec<TeamMemberSummary>, RuntimeError> {
        let conn = self.open()?;
        let mut stmt = conn
            .prepare("SELECT summary_json FROM team_members WHERE team_dir = ?1 ORDER BY name")
            .map_err(sqlite_error)?;
        let rows = stmt
            .query_map(params![Self::team_key(team_dir)], |row| {
                row.get::<_, String>(0)
            })
            .map_err(sqlite_error)?;
        let mut members = Vec::new();
        for row in rows {
            members.push(from_json(&row.map_err(sqlite_error)?)?);
        }
        Ok(members)
    }

    fn upsert_team_member(
        &self,
        team_dir: &Path,
        summary: &TeamMemberSummary,
    ) -> Result<(), RuntimeError> {
        let conn = self.open()?;
        conn.execute(
            r#"
            INSERT INTO team_members (team_dir, name, summary_json)
            VALUES (?1, ?2, ?3)
            ON CONFLICT(team_dir, name) DO UPDATE SET summary_json = excluded.summary_json
            "#,
            params![Self::team_key(team_dir), summary.name, to_json(summary)?],
        )
        .map_err(sqlite_error)?;
        Ok(())
    }

    fn read_team_inbox(
        &self,
        team_dir: &Path,
        agent_name: &str,
    ) -> Result<Vec<TeamMessage>, RuntimeError> {
        let mut conn = self.open()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sqlite_error)?;
        let team_key = Self::team_key(team_dir);
        let ids_and_payloads = {
            let mut stmt = tx
                .prepare(
                    "SELECT id, payload_json FROM team_inbox WHERE team_dir = ?1 AND recipient = ?2 AND delivery_state = ?3 ORDER BY created_at, id",
                )
                .map_err(sqlite_error)?;
            stmt.query_map(params![team_key, agent_name, DELIVERY_PENDING], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(sqlite_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sqlite_error)?
        };

        for (id, _) in &ids_and_payloads {
            tx.execute(
                "UPDATE team_inbox SET delivery_state = ?2 WHERE id = ?1",
                params![id, DELIVERY_INFLIGHT],
            )
            .map_err(sqlite_error)?;
        }
        tx.commit().map_err(sqlite_error)?;

        ids_and_payloads
            .into_iter()
            .map(|(_, payload)| from_json(&payload))
            .collect()
    }

    fn ack_team_inbox(&self, team_dir: &Path, agent_name: &str) -> Result<(), RuntimeError> {
        let conn = self.open()?;
        conn.execute(
            "UPDATE team_inbox SET delivery_state = ?3 WHERE team_dir = ?1 AND recipient = ?2 AND delivery_state = ?4",
            params![Self::team_key(team_dir), agent_name, DELIVERY_ACKED, DELIVERY_INFLIGHT],
        )
        .map_err(sqlite_error)?;
        Ok(())
    }

    fn requeue_team_inbox(&self, team_dir: &Path, agent_name: &str) -> Result<(), RuntimeError> {
        let conn = self.open()?;
        conn.execute(
            "UPDATE team_inbox SET delivery_state = ?3 WHERE team_dir = ?1 AND recipient = ?2 AND delivery_state = ?4",
            params![Self::team_key(team_dir), agent_name, DELIVERY_PENDING, DELIVERY_INFLIGHT],
        )
        .map_err(sqlite_error)?;
        Ok(())
    }

    fn append_team_message(
        &self,
        team_dir: &Path,
        recipient: &str,
        message: &TeamMessage,
    ) -> Result<(), RuntimeError> {
        let conn = self.open()?;
        conn.execute(
            "INSERT INTO team_inbox (id, team_dir, recipient, payload_json, delivery_state, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                next_id("teammsg"),
                Self::team_key(team_dir),
                recipient,
                to_json(message)?,
                DELIVERY_PENDING,
                now_secs(),
            ],
        )
        .map_err(sqlite_error)?;
        Ok(())
    }

    fn load_team_requests(
        &self,
        team_dir: &Path,
    ) -> Result<Vec<TeamProtocolRequestSummary>, RuntimeError> {
        let conn = self.open()?;
        let mut stmt = conn
            .prepare(
                "SELECT payload_json FROM team_requests WHERE team_dir = ?1 ORDER BY created_at, request_id",
            )
            .map_err(sqlite_error)?;
        let rows = stmt
            .query_map(params![Self::team_key(team_dir)], |row| {
                row.get::<_, String>(0)
            })
            .map_err(sqlite_error)?;
        let mut requests = Vec::new();
        for row in rows {
            requests.push(from_json(&row.map_err(sqlite_error)?)?);
        }
        Ok(requests)
    }

    fn upsert_team_request(
        &self,
        team_dir: &Path,
        request: &TeamProtocolRequestSummary,
    ) -> Result<(), RuntimeError> {
        let conn = self.open()?;
        conn.execute(
            r#"
            INSERT INTO team_requests (request_id, team_dir, payload_json, created_at)
            VALUES (?1, ?2, ?3, ?4)
            ON CONFLICT(request_id) DO UPDATE SET
                team_dir = excluded.team_dir,
                payload_json = excluded.payload_json
            "#,
            params![
                request.request_id,
                Self::team_key(team_dir),
                to_json(request)?,
                request.created_at as i64,
            ],
        )
        .map_err(sqlite_error)?;
        Ok(())
    }

    fn list_team_agent_names(&self, team_dir: &Path) -> Result<Vec<String>, RuntimeError> {
        let conn = self.open()?;
        let mut stmt = conn
            .prepare("SELECT name FROM agents WHERE team_dir = ?1 ORDER BY name")
            .map_err(sqlite_error)?;
        stmt.query_map(params![Self::team_key(team_dir)], |row| {
            row.get::<_, String>(0)
        })
        .map_err(sqlite_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sqlite_error)
    }
}

impl BackgroundStore for SqliteRuntimeStore {
    fn load_background_tasks(
        &self,
        agent_id: &str,
    ) -> Result<Vec<BackgroundTaskSummary>, RuntimeError> {
        let conn = self.open()?;
        let mut stmt = conn
            .prepare(
                "SELECT payload_json FROM background_jobs WHERE agent_id = ?1 ORDER BY created_at, id",
            )
            .map_err(sqlite_error)?;
        let rows = stmt
            .query_map(params![agent_id], |row| row.get::<_, String>(0))
            .map_err(sqlite_error)?;
        let mut tasks = Vec::new();
        for row in rows {
            tasks.push(from_json(&row.map_err(sqlite_error)?)?);
        }
        Ok(tasks)
    }

    fn upsert_background_task(
        &self,
        agent_id: &str,
        task: &BackgroundTaskSummary,
        notification_state: i64,
    ) -> Result<(), RuntimeError> {
        let conn = self.open()?;
        conn.execute(
            r#"
            INSERT INTO background_jobs (agent_id, id, payload_json, notification_state, notification_seq, created_at, updated_at)
            VALUES (?1, ?2, ?3, ?4, (SELECT COALESCE(MAX(notification_seq), 0) + 1 FROM background_jobs), ?5, ?5)
            ON CONFLICT(agent_id, id) DO UPDATE SET
                payload_json = excluded.payload_json,
                notification_state = excluded.notification_state,
                notification_seq = excluded.notification_seq,
                updated_at = excluded.updated_at
            "#,
            params![agent_id, task.id, to_json(task)?, notification_state, now_secs()],
        )
        .map_err(sqlite_error)?;
        Ok(())
    }

    fn drain_background_notifications(
        &self,
        agent_id: &str,
    ) -> Result<Vec<BackgroundNotification>, RuntimeError> {
        let mut conn = self.open()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sqlite_error)?;
        let jobs = {
            let mut stmt = tx
                .prepare(
                    "SELECT id, payload_json FROM background_jobs WHERE agent_id = ?1 AND notification_state = ?2 ORDER BY notification_seq, updated_at, id",
                )
                .map_err(sqlite_error)?;
            stmt.query_map(params![agent_id, DELIVERY_PENDING], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(sqlite_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sqlite_error)?
        };
        for (id, _) in &jobs {
            tx.execute(
                "UPDATE background_jobs SET notification_state = ?3 WHERE agent_id = ?1 AND id = ?2",
                params![agent_id, id, DELIVERY_INFLIGHT],
            )
            .map_err(sqlite_error)?;
        }
        tx.commit().map_err(sqlite_error)?;

        jobs.into_iter()
            .map(|(_, payload)| {
                let task: BackgroundTaskSummary = from_json(&payload)?;
                Ok(BackgroundNotification {
                    task_id: task.id,
                    command: task.command,
                    cwd: task.cwd,
                    status: task.status,
                    output_preview: task
                        .output_preview
                        .unwrap_or_else(|| "(no output)".to_string()),
                })
            })
            .collect()
    }

    fn has_pending_background_notifications(&self, agent_id: &str) -> Result<bool, RuntimeError> {
        let conn = self.open()?;
        let exists = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM background_jobs WHERE agent_id = ?1 AND notification_state IN (?2, ?3))",
                params![agent_id, DELIVERY_PENDING, DELIVERY_INFLIGHT],
                |row| row.get::<_, i64>(0),
            )
            .map_err(sqlite_error)?;
        Ok(exists != 0)
    }

    fn has_deliverable_background_notifications(
        &self,
        agent_id: &str,
    ) -> Result<bool, RuntimeError> {
        let conn = self.open()?;
        let exists = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM background_jobs WHERE agent_id = ?1 AND notification_state = ?2)",
                params![agent_id, DELIVERY_PENDING],
                |row| row.get::<_, i64>(0),
            )
            .map_err(sqlite_error)?;
        Ok(exists != 0)
    }

    fn ack_background_notifications(&self, agent_id: &str) -> Result<(), RuntimeError> {
        let conn = self.open()?;
        conn.execute(
            "UPDATE background_jobs SET notification_state = ?2 WHERE agent_id = ?1 AND notification_state = ?3",
            params![agent_id, DELIVERY_ACKED, DELIVERY_INFLIGHT],
        )
        .map_err(sqlite_error)?;
        Ok(())
    }

    fn requeue_background_notifications(&self, agent_id: &str) -> Result<(), RuntimeError> {
        let conn = self.open()?;
        conn.execute(
            "UPDATE background_jobs SET notification_state = ?2 WHERE agent_id = ?1 AND notification_state = ?3",
            params![agent_id, DELIVERY_PENDING, DELIVERY_INFLIGHT],
        )
        .map_err(sqlite_error)?;
        Ok(())
    }
}

#[derive(Clone)]
/// SQLite-backed [`RuntimeStore`](crate::runtime::RuntimeStore) implementation used by default.
pub struct SqliteRuntimeStore {
    path: PathBuf,
}

impl Default for SqliteRuntimeStore {
    fn default() -> Self {
        Self::new(Self::default_path())
    }
}

impl SqliteRuntimeStore {
    /// Returns the default SQLite path used when no explicit store path is provided.
    pub fn default_path() -> PathBuf {
        default_store_dir().join("runtime.sqlite")
    }

    /// Returns the default directory used for Mentra runtime stores.
    pub fn default_directory() -> PathBuf {
        default_store_dir()
    }

    /// Creates a SQLite runtime store in the default directory using a runtime-scoped filename.
    pub fn for_runtime_identifier(runtime_identifier: &str) -> Self {
        Self::new(Self::path_for_runtime_identifier(runtime_identifier))
    }

    /// Returns the default SQLite path for a specific runtime identifier.
    pub fn path_for_runtime_identifier(runtime_identifier: &str) -> PathBuf {
        Self::default_directory().join(format!(
            "runtime-{}.sqlite",
            encode_runtime_identifier(runtime_identifier)
        ))
    }

    /// Lists runtime identifiers that have persisted SQLite stores in the default directory.
    pub fn list_persisted_runtime_identifiers() -> Result<Vec<String>, RuntimeError> {
        let base = Self::default_directory();
        let Ok(entries) = std::fs::read_dir(&base) else {
            return Ok(Vec::new());
        };

        let mut runtime_identifiers = entries
            .filter_map(|entry| entry.ok())
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter_map(|filename| decode_runtime_store_filename(&filename))
            .collect::<Vec<_>>();
        runtime_identifiers.sort();
        runtime_identifiers.dedup();
        Ok(runtime_identifiers)
    }

    /// Creates a SQLite runtime store at the provided path.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Returns the SQLite database path for the store.
    pub fn path(&self) -> &Path {
        self.path.as_path()
    }

    fn open(&self) -> Result<Connection, RuntimeError> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| RuntimeError::Store(error.to_string()))?;
        }
        let conn = Connection::open(&self.path).map_err(sqlite_error)?;
        conn.busy_timeout(Duration::from_secs(5))
            .map_err(sqlite_error)?;
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(sqlite_error)?;
        conn.pragma_update(None, "foreign_keys", "ON")
            .map_err(sqlite_error)?;
        self.ensure_schema(&conn)?;
        Ok(conn)
    }

    fn ensure_schema(&self, conn: &Connection) -> Result<(), RuntimeError> {
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS agents (
                id TEXT PRIMARY KEY,
                runtime_identifier TEXT NOT NULL,
                name TEXT NOT NULL,
                model TEXT NOT NULL,
                provider_id TEXT NOT NULL,
                team_dir TEXT NOT NULL,
                tasks_namespace TEXT NOT NULL,
                is_teammate INTEGER NOT NULL,
                config_json TEXT NOT NULL,
                hidden_tools_json TEXT NOT NULL,
                max_rounds INTEGER,
                teammate_identity_json TEXT,
                rounds_since_task INTEGER NOT NULL,
                idle_requested INTEGER NOT NULL,
                status_json TEXT NOT NULL,
                subagents_json TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS agent_memory (
                agent_id TEXT PRIMARY KEY,
                revision INTEGER NOT NULL,
                state_json TEXT NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS agent_pending_turn (
                agent_id TEXT PRIMARY KEY REFERENCES agent_memory(agent_id) ON DELETE CASCADE,
                pending_json TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS turn_delegations (
                agent_id TEXT NOT NULL,
                entry_id TEXT NOT NULL,
                child_json TEXT NOT NULL,
                PRIMARY KEY (agent_id, entry_id, child_json)
            );
            CREATE TABLE IF NOT EXISTS turn_accounting (
                agent_id TEXT NOT NULL,
                entry_id TEXT NOT NULL,
                checkpoint TEXT NOT NULL,
                PRIMARY KEY (agent_id, entry_id)
            );
            CREATE TABLE IF NOT EXISTS agent_runs (
                id TEXT PRIMARY KEY,
                agent_id TEXT NOT NULL,
                state TEXT NOT NULL,
                error TEXT,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS tasks (
                namespace TEXT NOT NULL,
                id INTEGER NOT NULL,
                payload_json TEXT NOT NULL,
                PRIMARY KEY (namespace, id)
            );
            CREATE TABLE IF NOT EXISTS task_edges (
                namespace TEXT NOT NULL,
                blocker_id INTEGER NOT NULL,
                dependent_id INTEGER NOT NULL,
                PRIMARY KEY (namespace, blocker_id, dependent_id)
            );
            CREATE TABLE IF NOT EXISTS team_members (
                team_dir TEXT NOT NULL,
                name TEXT NOT NULL,
                summary_json TEXT NOT NULL,
                PRIMARY KEY (team_dir, name)
            );
            CREATE TABLE IF NOT EXISTS team_inbox (
                id TEXT PRIMARY KEY,
                team_dir TEXT NOT NULL,
                recipient TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                delivery_state INTEGER NOT NULL,
                created_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS team_requests (
                request_id TEXT PRIMARY KEY,
                team_dir TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS background_jobs (
                agent_id TEXT NOT NULL,
                id TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                notification_state INTEGER NOT NULL,
                notification_seq INTEGER NOT NULL DEFAULT 0,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                PRIMARY KEY (agent_id, id)
            );
            CREATE TABLE IF NOT EXISTS audit_events (
                id TEXT PRIMARY KEY,
                scope TEXT NOT NULL,
                event_type TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS leases (
                key TEXT PRIMARY KEY,
                owner TEXT NOT NULL,
                expires_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS permission_rules (
                session_id TEXT NOT NULL,
                project_id TEXT,
                tool_name TEXT NOT NULL,
                pattern TEXT,
                allow INTEGER NOT NULL,
                scope TEXT NOT NULL,
                reason TEXT
            );
            CREATE TABLE IF NOT EXISTS long_term_memory (
                record_id TEXT PRIMARY KEY,
                agent_id TEXT NOT NULL,
                kind TEXT NOT NULL,
                content TEXT NOT NULL,
                source_revision INTEGER NOT NULL,
                created_at INTEGER NOT NULL,
                metadata_json TEXT NOT NULL
            );
            CREATE VIRTUAL TABLE IF NOT EXISTS long_term_memory_fts USING fts5(
                record_id UNINDEXED,
                agent_id UNINDEXED,
                content
            );
            CREATE TABLE IF NOT EXISTS long_term_memory_cursor (
                agent_id TEXT PRIMARY KEY,
                cursor_json TEXT NOT NULL,
                updated_at INTEGER NOT NULL
            );
            "#,
        )
        .map_err(sqlite_error)?;
        self.migrate_background_jobs_schema(conn)?;
        self.migrate_permission_rules_schema(conn)
    }

    fn migrate_permission_rules_schema(&self, conn: &Connection) -> Result<(), RuntimeError> {
        let Some(schema_sql) = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'permission_rules'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(sqlite_error)?
        else {
            return Ok(());
        };

        if !schema_sql.contains("project_id") {
            conn.execute_batch("ALTER TABLE permission_rules ADD COLUMN project_id TEXT;")
                .map_err(sqlite_error)?;
        }

        // Rules written before a refusal could carry its reason have no such
        // column; they gain a nullable one and keep loading as reasonless.
        if !schema_sql.contains("reason") {
            conn.execute_batch("ALTER TABLE permission_rules ADD COLUMN reason TEXT;")
                .map_err(sqlite_error)?;
        }

        // Ensure indexes exist (safe to run every time).
        conn.execute_batch(
            r#"
            CREATE INDEX IF NOT EXISTS idx_perm_session ON permission_rules (session_id);
            CREATE INDEX IF NOT EXISTS idx_perm_project ON permission_rules (project_id);
            CREATE INDEX IF NOT EXISTS idx_perm_global ON permission_rules (scope);
            "#,
        )
        .map_err(sqlite_error)?;

        Ok(())
    }

    fn migrate_background_jobs_schema(&self, conn: &Connection) -> Result<(), RuntimeError> {
        let Some(schema_sql) = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'background_jobs'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(sqlite_error)?
        else {
            return Ok(());
        };

        if !(schema_sql.contains("PRIMARY KEY (agent_id, id)")
            || schema_sql.contains("PRIMARY KEY(agent_id, id)"))
        {
            Self::rekey_legacy_background_jobs(conn)?;
        }

        // Notifications drain in the order their rows were written. The
        // second-resolution `updated_at` cannot order two completions in the
        // same second, so a monotonic sequence does; rows written before the
        // column existed keep 0 and fall back to `updated_at, id`.
        let has_notification_seq = conn
            .prepare("SELECT 1 FROM pragma_table_info('background_jobs') WHERE name = 'notification_seq'")
            .and_then(|mut stmt| stmt.exists([]))
            .map_err(sqlite_error)?;
        if !has_notification_seq {
            conn.execute_batch(
                "ALTER TABLE background_jobs ADD COLUMN notification_seq INTEGER NOT NULL DEFAULT 0;",
            )
            .map_err(sqlite_error)?;
        }

        Ok(())
    }

    fn rekey_legacy_background_jobs(conn: &Connection) -> Result<(), RuntimeError> {
        conn.execute_batch(
            r#"
            ALTER TABLE background_jobs RENAME TO background_jobs_legacy;
            CREATE TABLE background_jobs (
                agent_id TEXT NOT NULL,
                id TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                notification_state INTEGER NOT NULL,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                PRIMARY KEY (agent_id, id)
            );
            INSERT INTO background_jobs (agent_id, id, payload_json, notification_state, created_at, updated_at)
            SELECT agent_id, id, payload_json, notification_state, created_at, updated_at
            FROM background_jobs_legacy;
            DROP TABLE background_jobs_legacy;
            "#,
        )
        .map_err(sqlite_error)?;

        Ok(())
    }

    fn write_agent(
        &self,
        conn: &Connection,
        record: &PersistedAgentRecord,
    ) -> Result<(), RuntimeError> {
        let now = now_secs();
        conn.execute(
            r#"
            INSERT INTO agents (
                id, runtime_identifier, name, model, provider_id, team_dir, tasks_namespace, is_teammate, config_json,
                hidden_tools_json, max_rounds, teammate_identity_json, rounds_since_task,
                idle_requested, status_json, subagents_json, created_at, updated_at
            )
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
            ON CONFLICT(id) DO UPDATE SET
                runtime_identifier = excluded.runtime_identifier,
                name = excluded.name,
                model = excluded.model,
                provider_id = excluded.provider_id,
                team_dir = excluded.team_dir,
                tasks_namespace = excluded.tasks_namespace,
                is_teammate = excluded.is_teammate,
                config_json = excluded.config_json,
                hidden_tools_json = excluded.hidden_tools_json,
                max_rounds = excluded.max_rounds,
                teammate_identity_json = excluded.teammate_identity_json,
                rounds_since_task = excluded.rounds_since_task,
                idle_requested = excluded.idle_requested,
                status_json = excluded.status_json,
                subagents_json = excluded.subagents_json,
                updated_at = excluded.updated_at
            "#,
            params![
                record.id,
                record.runtime_identifier,
                record.name,
                record.model,
                record.provider_id.as_str(),
                record.config.team.team_dir.to_string_lossy().into_owned(),
                record.config.task.tasks_dir.to_string_lossy().into_owned(),
                i64::from(record.teammate_identity.is_some()),
                to_json(&record.config)?,
                to_json(&record.hidden_tools)?,
                record.max_rounds.map(|value| value as i64),
                maybe_json(&record.teammate_identity)?,
                record.rounds_since_task as i64,
                i64::from(record.idle_requested),
                to_json(&record.status)?,
                to_json(&record.subagents)?,
                now,
                now,
            ],
        )
        .map_err(sqlite_error)?;
        Ok(())
    }

    fn write_agent_memory(
        &self,
        conn: &Connection,
        agent_id: &str,
        memory: &AgentMemoryState,
    ) -> Result<(), RuntimeError> {
        conn.execute(
            r#"
            INSERT INTO agent_memory (agent_id, revision, state_json, updated_at)
            VALUES (?1, ?2, ?3, ?4)
            ON CONFLICT(agent_id) DO UPDATE SET
                revision = excluded.revision,
                state_json = excluded.state_json,
                updated_at = excluded.updated_at
            "#,
            params![
                agent_id,
                memory.revision as i64,
                to_json(&MemoryEnvelope {
                    journal_v2: Some(memory)
                })?,
                now_secs()
            ],
        )
        .map_err(sqlite_error)?;
        // Same transaction as the assistant message and its accounting.
        conn.execute(
            "DELETE FROM agent_pending_turn WHERE agent_id = ?1",
            params![agent_id],
        )
        .map_err(sqlite_error)?;
        Ok(())
    }

    fn team_key(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    fn task_namespace(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }
}

impl AgentStore for SqliteRuntimeStore {
    fn prepare_recovery(&self) -> Result<(), RuntimeError> {
        let mut conn = self.open()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sqlite_error)?;

        tx.execute(
            "UPDATE team_inbox SET delivery_state = ?1 WHERE delivery_state = ?2",
            params![DELIVERY_PENDING, DELIVERY_INFLIGHT],
        )
        .map_err(sqlite_error)?;
        tx.execute(
            "UPDATE background_jobs SET notification_state = ?1 WHERE notification_state = ?2",
            params![DELIVERY_PENDING, DELIVERY_INFLIGHT],
        )
        .map_err(sqlite_error)?;

        {
            let mut stmt = tx
                .prepare("SELECT agent_id, id, payload_json FROM background_jobs")
                .map_err(sqlite_error)?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                })
                .map_err(sqlite_error)?;
            for row in rows {
                let (agent_id, id, payload) = row.map_err(sqlite_error)?;
                let mut task: BackgroundTaskSummary = from_json(&payload)?;
                if task.status == BackgroundTaskStatus::Running {
                    task.status = BackgroundTaskStatus::Interrupted;
                    tx.execute(
                        "UPDATE background_jobs SET payload_json = ?3, notification_state = ?4, notification_seq = (SELECT COALESCE(MAX(notification_seq), 0) + 1 FROM background_jobs), updated_at = ?5 WHERE agent_id = ?1 AND id = ?2",
                        params![agent_id, id, to_json(&task)?, DELIVERY_PENDING, now_secs()],
                    )
                    .map_err(sqlite_error)?;
                }
            }
        }

        tx.execute(
            "DELETE FROM leases WHERE expires_at <= ?1",
            params![now_secs()],
        )
        .map_err(sqlite_error)?;
        prune_stale_runtime_leases(&tx)?;
        tx.commit().map_err(sqlite_error)
    }

    fn create_agent(
        &self,
        record: &PersistedAgentRecord,
        memory: &AgentMemoryState,
    ) -> Result<(), RuntimeError> {
        let mut conn = self.open()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sqlite_error)?;
        self.write_agent(&tx, record)?;
        self.write_agent_memory(&tx, &record.id, memory)?;
        tx.commit().map_err(sqlite_error)
    }

    fn save_agent_record(&self, record: &PersistedAgentRecord) -> Result<(), RuntimeError> {
        let mut conn = self.open()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sqlite_error)?;
        self.write_agent(&tx, record)?;
        tx.commit().map_err(sqlite_error)
    }

    fn save_agent_memory(
        &self,
        agent_id: &str,
        memory: &AgentMemoryState,
    ) -> Result<(), RuntimeError> {
        let mut conn = self.open()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sqlite_error)?;
        self.write_agent_memory(&tx, agent_id, memory)?;
        tx.commit().map_err(sqlite_error)
    }

    fn save_pending_turn(
        &self,
        agent_id: &str,
        base_revision: u64,
        memory: &AgentMemoryState,
    ) -> Result<(), RuntimeError> {
        let preview = Preview::capture(base_revision, memory)?;
        let written = self
            .open()?
            .execute(
                "INSERT INTO agent_pending_turn (agent_id, pending_json)
             SELECT agent_id, ?2 FROM agent_memory WHERE agent_id = ?1 AND revision = ?3
             ON CONFLICT(agent_id) DO UPDATE SET pending_json = excluded.pending_json",
                params![agent_id, to_json(&preview)?, base_revision as i64],
            )
            .map_err(sqlite_error)?;
        if written == 0 {
            return Err(RuntimeError::Store(format!(
                "missing preview base for agent '{agent_id}'"
            )));
        }
        Ok(())
    }

    fn link_turn(&self, parent: &crate::TurnId, child: &crate::TurnId) -> Result<(), RuntimeError> {
        self.open()?.execute(
            "INSERT OR IGNORE INTO turn_delegations (agent_id,entry_id,child_json) VALUES (?1,?2,?3)",
            params![parent.agent_id,parent.entry_id.as_str(),to_json(child)?],
        ).map_err(sqlite_error)?;
        Ok(())
    }

    fn delegated_turns(&self, parent: &crate::TurnId) -> Result<Vec<crate::TurnId>, RuntimeError> {
        let conn = self.open()?;
        let mut stmt = conn
            .prepare("SELECT child_json FROM turn_delegations WHERE agent_id=?1 AND entry_id=?2")
            .map_err(sqlite_error)?;
        stmt.query_map(params![parent.agent_id, parent.entry_id.as_str()], |r| {
            r.get::<_, String>(0)
        })
        .map_err(sqlite_error)?
        .map(|row| from_json(&row.map_err(sqlite_error)?))
        .collect()
    }

    fn current_accounting(
        &self,
        agent_id: &str,
    ) -> Result<Option<crate::TurnAccounting>, RuntimeError> {
        let json: Option<String> = self.open()?.query_row(
            "SELECT json_extract(state_json, '$.journal_v2.accounting') FROM agent_memory WHERE agent_id = ?1",
            [agent_id], |row| row.get(0)
        ).optional().map_err(sqlite_error)?.flatten();
        json.as_deref().map(from_json).transpose()
    }

    fn archive_accounting(&self, checkpoint: &crate::TurnAccounting) -> Result<(), RuntimeError> {
        let id = &checkpoint.turn_id;
        self.open()?.execute(
            "INSERT OR REPLACE INTO turn_accounting (agent_id, entry_id, checkpoint) VALUES (?1, ?2, ?3)",
            params![id.agent_id, id.entry_id.as_str(), to_json(checkpoint)?],
        ).map_err(sqlite_error)?;
        Ok(())
    }

    fn archived_accounting(
        &self,
        id: &crate::TurnId,
    ) -> Result<Option<crate::TurnAccounting>, RuntimeError> {
        let json: Option<String> = self
            .open()?
            .query_row(
                "SELECT checkpoint FROM turn_accounting WHERE agent_id = ?1 AND entry_id = ?2",
                params![id.agent_id, id.entry_id.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(sqlite_error)?;
        json.as_deref().map(from_json).transpose()
    }

    fn load_agent(&self, agent_id: &str) -> Result<Option<LoadedAgentState>, RuntimeError> {
        let conn = self.open()?;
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

        let memory = conn
            .query_row(
                "SELECT state_json, pending_json FROM agent_memory
                 LEFT JOIN agent_pending_turn USING(agent_id) WHERE agent_id = ?1",
                params![agent_id],
                |row| {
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
                },
            )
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

    fn delete_agent(&self, agent_id: &str) -> Result<(), RuntimeError> {
        let conn = self.open()?;
        // One transaction, because a record without its memory cannot be
        // resumed, memory without its record is unreachable, and session
        // permission rules are private state owned by the agent.
        conn.execute("BEGIN", []).map_err(sqlite_error)?;
        let result = (|| -> Result<(), RuntimeError> {
            conn.execute(
                "DELETE FROM agent_memory WHERE agent_id = ?1",
                params![agent_id],
            )
            .map_err(sqlite_error)?;
            conn.execute(
                "DELETE FROM turn_accounting WHERE agent_id = ?1",
                params![agent_id],
            )
            .map_err(sqlite_error)?;
            conn.execute(
                "DELETE FROM turn_delegations WHERE agent_id = ?1",
                params![agent_id],
            )
            .map_err(sqlite_error)?;
            conn.execute("DELETE FROM agents WHERE id = ?1", params![agent_id])
                .map_err(sqlite_error)?;
            clear_permission_namespace(
                &conn,
                &permission_context(agent_id, None),
                PermissionRuleScope::Session,
            )?;
            Ok(())
        })();

        match result {
            Ok(()) => {
                conn.execute("COMMIT", []).map_err(sqlite_error)?;
                Ok(())
            }
            Err(error) => {
                let _ = conn.execute("ROLLBACK", []);
                Err(error)
            }
        }
    }

    fn list_agents(&self) -> Result<Vec<LoadedAgentState>, RuntimeError> {
        let conn = self.open()?;
        let mut stmt = conn
            .prepare("SELECT id FROM agents ORDER BY created_at, id")
            .map_err(sqlite_error)?;
        let ids = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(sqlite_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sqlite_error)?;
        ids.into_iter()
            .map(|id| {
                self.load_agent(&id)?
                    .ok_or_else(|| RuntimeError::Store(format!("Agent '{id}' disappeared")))
            })
            .collect()
    }

    fn list_agents_by_runtime(
        &self,
        runtime_identifier: &str,
    ) -> Result<Vec<LoadedAgentState>, RuntimeError> {
        let conn = self.open()?;
        let mut stmt = conn
            .prepare("SELECT id FROM agents WHERE runtime_identifier = ?1 ORDER BY created_at, id")
            .map_err(sqlite_error)?;
        let ids = stmt
            .query_map(params![runtime_identifier], |row| row.get::<_, String>(0))
            .map_err(sqlite_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sqlite_error)?;
        ids.into_iter()
            .map(|id| {
                self.load_agent(&id)?
                    .ok_or_else(|| RuntimeError::Store(format!("Agent '{id}' disappeared")))
            })
            .collect()
    }
}

impl RunStore for SqliteRuntimeStore {
    fn start_run(&self, agent_id: &str) -> Result<String, RuntimeError> {
        let run_id = next_id("run");
        let conn = self.open()?;
        conn.execute(
            "INSERT INTO agent_runs (id, agent_id, state, error, created_at, updated_at) VALUES (?1, ?2, 'running', NULL, ?3, ?3)",
            params![run_id, agent_id, now_secs()],
        )
        .map_err(sqlite_error)?;
        Ok(run_id)
    }

    fn update_run_state(
        &self,
        run_id: &str,
        state: &str,
        error: Option<&str>,
    ) -> Result<(), RuntimeError> {
        let conn = self.open()?;
        conn.execute(
            "UPDATE agent_runs SET state = ?2, error = ?3, updated_at = ?4 WHERE id = ?1",
            params![run_id, state, error, now_secs()],
        )
        .map_err(sqlite_error)?;
        Ok(())
    }

    fn finish_run(&self, run_id: &str) -> Result<(), RuntimeError> {
        self.update_run_state(run_id, "finished", None)
    }

    fn fail_run(&self, run_id: &str, error: &str) -> Result<(), RuntimeError> {
        self.update_run_state(run_id, "failed", Some(error))
    }
}

impl TaskStore for SqliteRuntimeStore {
    fn load_tasks(&self, namespace: &Path) -> Result<Vec<TaskItem>, RuntimeError> {
        let conn = self.open()?;
        self.load_tasks_from_conn(&conn, namespace)
    }

    fn capture_tasks(&self, namespace: &Path) -> Result<TaskStateSnapshot, RuntimeError> {
        Ok(TaskStateSnapshot {
            tasks: self.load_tasks(namespace)?,
        })
    }

    fn restore_tasks(
        &self,
        namespace: &Path,
        snapshot: &TaskStateSnapshot,
    ) -> Result<(), RuntimeError> {
        self.replace_tasks(namespace, &snapshot.tasks)
    }

    fn replace_tasks(&self, namespace: &Path, tasks: &[TaskItem]) -> Result<(), RuntimeError> {
        let mut conn = self.open()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sqlite_error)?;
        self.replace_tasks_in_conn(&tx, namespace, tasks)?;
        tx.commit().map_err(sqlite_error)
    }

    fn mutate(
        &self,
        namespace: &Path,
        mutation: &mut dyn FnMut(&mut Vec<TaskItem>) -> Result<(), RuntimeError>,
    ) -> Result<(), RuntimeError> {
        let mut conn = self.open()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sqlite_error)?;
        let mut tasks = self.load_tasks_from_conn(&tx, namespace)?;
        mutation(&mut tasks)?;
        self.replace_tasks_in_conn(&tx, namespace, &tasks)?;
        tx.commit().map_err(sqlite_error)
    }
}

impl AuditStore for SqliteRuntimeStore {
    fn record_audit_event(
        &self,
        scope: &str,
        event_type: &str,
        payload: serde_json::Value,
    ) -> Result<(), RuntimeError> {
        let conn = self.open()?;
        conn.execute(
            "INSERT INTO audit_events (id, scope, event_type, payload_json, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![next_id("audit"), scope, event_type, payload.to_string(), now_secs()],
        )
        .map_err(sqlite_error)?;
        Ok(())
    }
}

impl LeaseStore for SqliteRuntimeStore {
    fn acquire_lease(&self, key: &str, owner: &str, ttl: Duration) -> Result<bool, RuntimeError> {
        let mut conn = self.open()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sqlite_error)?;
        let now = now_secs();
        tx.execute("DELETE FROM leases WHERE expires_at <= ?1", params![now])
            .map_err(sqlite_error)?;
        prune_stale_runtime_leases(&tx)?;
        let inserted = tx
            .execute(
                "INSERT OR IGNORE INTO leases (key, owner, expires_at) VALUES (?1, ?2, ?3)",
                params![key, owner, now + ttl.as_secs() as i64],
            )
            .map_err(sqlite_error)?;
        tx.commit().map_err(sqlite_error)?;
        Ok(inserted == 1)
    }

    fn release_lease(&self, key: &str, owner: &str) -> Result<(), RuntimeError> {
        let conn = self.open()?;
        conn.execute(
            "DELETE FROM leases WHERE key = ?1 AND owner = ?2",
            params![key, owner],
        )
        .map_err(sqlite_error)?;
        Ok(())
    }
}

fn permission_context(session_id: &str, project_id: Option<&str>) -> PermissionRuleContext {
    PermissionRuleContext {
        session_id: session_id.to_owned(),
        project_id: project_id.map(str::to_owned),
    }
}

fn delete_permission_address(
    conn: &Connection,
    context: &PermissionRuleContext,
    address: &PermissionRuleAddress,
) -> Result<usize, RuntimeError> {
    let scope = to_json(&address.scope)?;
    let removed = match address.scope {
        PermissionRuleScope::Process => unreachable!("process scope is rejected before SQL"),
        PermissionRuleScope::Session => conn.execute(
            "DELETE FROM permission_rules WHERE scope = ?1 AND session_id = ?2 AND tool_name = ?3 AND pattern IS ?4",
            params![scope, context.session_id, address.key.tool_name, address.key.pattern],
        ),
        PermissionRuleScope::Project => conn.execute(
            "DELETE FROM permission_rules WHERE scope = ?1 AND project_id = ?2 AND tool_name = ?3 AND pattern IS ?4",
            params![scope, context.project_id, address.key.tool_name, address.key.pattern],
        ),
        PermissionRuleScope::Global => conn.execute(
            "DELETE FROM permission_rules WHERE scope = ?1 AND tool_name = ?2 AND pattern IS ?3",
            params![scope, address.key.tool_name, address.key.pattern],
        ),
    }
    .map_err(sqlite_error)?;
    Ok(removed)
}

fn clear_permission_namespace(
    conn: &Connection,
    context: &PermissionRuleContext,
    scope: PermissionRuleScope,
) -> Result<usize, RuntimeError> {
    let scope_json = to_json(&scope)?;
    let removed = match scope {
        PermissionRuleScope::Process => unreachable!("process scope is rejected before SQL"),
        PermissionRuleScope::Session => conn.execute(
            "DELETE FROM permission_rules WHERE scope = ?1 AND session_id = ?2",
            params![scope_json, context.session_id],
        ),
        PermissionRuleScope::Project => conn.execute(
            "DELETE FROM permission_rules WHERE scope = ?1 AND project_id = ?2",
            params![scope_json, context.project_id],
        ),
        PermissionRuleScope::Global => conn.execute(
            "DELETE FROM permission_rules WHERE scope = ?1",
            params![scope_json],
        ),
    }
    .map_err(sqlite_error)?;
    Ok(removed)
}

fn insert_permission_rule(
    conn: &Connection,
    context: &PermissionRuleContext,
    rule: &RememberedRule,
) -> Result<(), RuntimeError> {
    let scope = to_json(&rule.scope)?;
    let project_id = match rule.scope {
        PermissionRuleScope::Project => context.project_id.as_deref(),
        PermissionRuleScope::Process
        | PermissionRuleScope::Session
        | PermissionRuleScope::Global => None,
    };
    conn.execute(
        r#"
        INSERT INTO permission_rules (session_id, project_id, tool_name, pattern, allow, scope, reason)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
        "#,
        params![
            context.session_id,
            project_id,
            rule.key.tool_name,
            rule.key.pattern,
            rule.allow as i32,
            scope,
            rule.reason,
        ],
    )
    .map_err(sqlite_error)?;
    Ok(())
}

impl PermissionRuleStore for SqliteRuntimeStore {
    fn upsert_rule(
        &self,
        context: &PermissionRuleContext,
        rule: &RememberedRule,
    ) -> Result<(), RuntimeError> {
        context.validate_persisted_scope(rule.scope)?;
        let mut conn = self.open()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sqlite_error)?;
        delete_permission_address(&tx, context, &PermissionRuleAddress::from(rule))?;
        insert_permission_rule(&tx, context, rule)?;
        tx.commit().map_err(sqlite_error)
    }

    fn load_applicable_rules(
        &self,
        context: &PermissionRuleContext,
    ) -> Result<Vec<RememberedRule>, RuntimeError> {
        let conn = self.open()?;
        let session_scope = to_json(&PermissionRuleScope::Session)?;
        let project_scope = to_json(&PermissionRuleScope::Project)?;
        let global_scope = to_json(&PermissionRuleScope::Global)?;
        let sql = r#"
            SELECT tool_name, pattern, allow, scope, reason
            FROM permission_rules
            WHERE session_id = ?1 AND scope = ?2
            UNION ALL
            SELECT tool_name, pattern, allow, scope, reason
            FROM permission_rules
            WHERE ?3 IS NOT NULL AND project_id = ?3 AND scope = ?4
            UNION ALL
            SELECT tool_name, pattern, allow, scope, reason
            FROM permission_rules
            WHERE scope = ?5
        "#;
        let mut stmt = conn.prepare(sql).map_err(sqlite_error)?;
        let rows = stmt
            .query_map(
                params![
                    context.session_id,
                    session_scope,
                    context.project_id.as_deref(),
                    project_scope,
                    global_scope,
                ],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, i32>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, Option<String>>(4)?,
                    ))
                },
            )
            .map_err(sqlite_error)?;
        let mut rules = Vec::new();
        for row in rows {
            let (tool_name, pattern, allow, scope, reason) = row.map_err(sqlite_error)?;
            rules.push(RememberedRule {
                key: RuleKey { tool_name, pattern },
                allow: allow != 0,
                scope: from_json(&scope)?,
                reason,
            });
        }
        Ok(canonicalize_permission_rules(rules))
    }

    fn revoke_rule(
        &self,
        context: &PermissionRuleContext,
        address: &PermissionRuleAddress,
    ) -> Result<bool, RuntimeError> {
        context.validate_persisted_scope(address.scope)?;
        let mut conn = self.open()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sqlite_error)?;
        let removed = delete_permission_address(&tx, context, address)?;
        tx.commit().map_err(sqlite_error)?;
        Ok(removed != 0)
    }

    fn clear_scope(
        &self,
        context: &PermissionRuleContext,
        scope: PermissionRuleScope,
    ) -> Result<usize, RuntimeError> {
        context.validate_persisted_scope(scope)?;
        let mut conn = self.open()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sqlite_error)?;
        let removed = clear_permission_namespace(&tx, context, scope)?;
        tx.commit().map_err(sqlite_error)?;
        Ok(removed)
    }

    fn save_rules(
        &self,
        session_id: &str,
        project_id: Option<&str>,
        rules: &[RememberedRule],
    ) -> Result<(), RuntimeError> {
        let context = permission_context(session_id, project_id);
        for rule in rules {
            context.validate_persisted_scope(rule.scope)?;
        }
        let mut conn = self.open()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sqlite_error)?;
        clear_permission_namespace(&tx, &context, PermissionRuleScope::Session)?;
        for rule in rules {
            delete_permission_address(&tx, &context, &PermissionRuleAddress::from(rule))?;
            insert_permission_rule(&tx, &context, rule)?;
        }
        tx.commit().map_err(sqlite_error)?;
        Ok(())
    }

    fn load_rules(
        &self,
        session_id: &str,
        project_id: Option<&str>,
    ) -> Result<Vec<RememberedRule>, RuntimeError> {
        self.load_applicable_rules(&permission_context(session_id, project_id))
    }

    fn clear_rules(&self, session_id: &str) -> Result<(), RuntimeError> {
        let conn = self.open()?;
        conn.execute(
            "DELETE FROM permission_rules WHERE session_id = ?1",
            params![session_id],
        )
        .map_err(sqlite_error)?;
        Ok(())
    }
}

impl MemoryStore for SqliteRuntimeStore {
    fn upsert_records(&self, records: &[MemoryRecord]) -> Result<(), RuntimeError> {
        if records.is_empty() {
            return Ok(());
        }

        let mut conn = self.open()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sqlite_error)?;

        for record in records {
            tx.execute(
                r#"
                INSERT INTO long_term_memory (
                    record_id, agent_id, kind, content, source_revision, created_at, metadata_json
                )
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                ON CONFLICT(record_id) DO UPDATE SET
                    agent_id = excluded.agent_id,
                    kind = excluded.kind,
                    content = excluded.content,
                    source_revision = excluded.source_revision,
                    created_at = excluded.created_at,
                    metadata_json = excluded.metadata_json
                "#,
                params![
                    record.record_id,
                    record.agent_id,
                    format!("{:?}", record.kind).to_lowercase(),
                    record.content,
                    record.source_revision as i64,
                    record.created_at,
                    record.metadata_json,
                ],
            )
            .map_err(sqlite_error)?;
            tx.execute(
                "DELETE FROM long_term_memory_fts WHERE record_id = ?1",
                params![record.record_id],
            )
            .map_err(sqlite_error)?;
            tx.execute(
                "INSERT INTO long_term_memory_fts (record_id, agent_id, content) VALUES (?1, ?2, ?3)",
                params![record.record_id, record.agent_id, record.content],
            )
            .map_err(sqlite_error)?;
        }

        tx.commit().map_err(sqlite_error)
    }

    fn search_records_with_options(
        &self,
        request: &MemorySearchRequest,
    ) -> Result<Vec<MemoryRecord>, RuntimeError> {
        self.search_records_in_scope(request, &MemoryScope::default())
    }

    fn search_records_in_scope(
        &self,
        request: &MemorySearchRequest,
        scope: &MemoryScope<'_>,
    ) -> Result<Vec<MemoryRecord>, RuntimeError> {
        if request.query.trim().is_empty() || request.limit == 0 {
            return Ok(Vec::new());
        }
        let Some(query) = fts_query(&request.query) else {
            return Ok(Vec::new());
        };

        let conn = self.open()?;
        let mut stmt = conn
            .prepare(
                r#"
                SELECT
                    memory.record_id,
                    memory.agent_id,
                    memory.kind,
                    memory.content,
                    memory.source_revision,
                    memory.created_at,
                    memory.metadata_json,
                    bm25(long_term_memory_fts) AS rank
                FROM long_term_memory_fts
                JOIN long_term_memory AS memory ON memory.record_id = long_term_memory_fts.record_id
                WHERE long_term_memory_fts.agent_id = ?1
                  AND long_term_memory_fts.content MATCH ?2
                ORDER BY rank, memory.created_at DESC
                    LIMIT ?3
                "#,
            )
            .map_err(sqlite_error)?;

        stmt.query_map(
            params![request.agent_id, query, scope.sql_limit(request.limit)],
            |row| {
                let kind = row.get::<_, String>(2)?;
                Ok(MemoryRecord {
                    record_id: row.get(0)?,
                    agent_id: row.get(1)?,
                    kind: parse_memory_kind(&kind),
                    content: row.get(3)?,
                    source_revision: row.get::<_, i64>(4)? as u64,
                    created_at: row.get(5)?,
                    metadata_json: row.get(6)?,
                    source: None,
                    pinned: false,
                    score: row.get::<_, Option<f64>>(7)?,
                })
            },
        )
        .map_err(sqlite_error)?
        .filter(|row| row.as_ref().map_or(true, |record| scope.includes(record)))
        .take(request.limit)
        .collect::<Result<Vec<_>, _>>()
        .map_err(sqlite_error)
    }

    fn delete_records(&self, record_ids: &[String]) -> Result<(), RuntimeError> {
        if record_ids.is_empty() {
            return Ok(());
        }

        let mut conn = self.open()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sqlite_error)?;
        for record_id in record_ids {
            tx.execute(
                "DELETE FROM long_term_memory_fts WHERE record_id = ?1",
                params![record_id],
            )
            .map_err(sqlite_error)?;
            tx.execute(
                "DELETE FROM long_term_memory WHERE record_id = ?1",
                params![record_id],
            )
            .map_err(sqlite_error)?;
        }
        tx.commit().map_err(sqlite_error)
    }

    fn tombstone_records(
        &self,
        agent_id: &str,
        record_ids: &[String],
    ) -> Result<usize, RuntimeError> {
        if record_ids.is_empty() {
            return Ok(0);
        }

        let mut conn = self.open()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sqlite_error)?;
        let mut affected = 0usize;
        for record_id in record_ids {
            let deleted = tx
                .execute(
                    "DELETE FROM long_term_memory WHERE record_id = ?1 AND agent_id = ?2",
                    params![record_id, agent_id],
                )
                .map_err(sqlite_error)?;
            if deleted != 0 {
                tx.execute(
                    "DELETE FROM long_term_memory_fts WHERE record_id = ?1",
                    params![record_id],
                )
                .map_err(sqlite_error)?;
                affected += deleted;
            }
        }
        tx.commit().map_err(sqlite_error)?;
        Ok(affected)
    }

    fn load_agent_memory_cursor(
        &self,
        agent_id: &str,
    ) -> Result<Option<MemoryCursor>, RuntimeError> {
        let conn = self.open()?;
        conn.query_row(
            "SELECT cursor_json FROM long_term_memory_cursor WHERE agent_id = ?1",
            params![agent_id],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(sqlite_error)?
        .map(|json| from_json(&json))
        .transpose()
    }

    fn save_agent_memory_cursor(
        &self,
        agent_id: &str,
        cursor: &MemoryCursor,
    ) -> Result<(), RuntimeError> {
        let conn = self.open()?;
        conn.execute(
            r#"
            INSERT INTO long_term_memory_cursor (agent_id, cursor_json, updated_at)
            VALUES (?1, ?2, ?3)
            ON CONFLICT(agent_id) DO UPDATE SET
                cursor_json = excluded.cursor_json,
                updated_at = excluded.updated_at
            "#,
            params![agent_id, to_json(cursor)?, now_secs()],
        )
        .map_err(sqlite_error)?;
        Ok(())
    }
}

impl SqliteRuntimeStore {
    fn load_tasks_from_conn(
        &self,
        conn: &Connection,
        namespace: &Path,
    ) -> Result<Vec<TaskItem>, RuntimeError> {
        let mut stmt = conn
            .prepare("SELECT payload_json FROM tasks WHERE namespace = ?1 ORDER BY id")
            .map_err(sqlite_error)?;
        let rows = stmt
            .query_map(params![Self::task_namespace(namespace)], |row| {
                row.get::<_, String>(0)
            })
            .map_err(sqlite_error)?;
        let mut tasks = Vec::new();
        for row in rows {
            tasks.push(from_json(&row.map_err(sqlite_error)?)?);
        }
        Ok(tasks)
    }

    fn replace_tasks_in_conn(
        &self,
        conn: &Connection,
        namespace: &Path,
        tasks: &[TaskItem],
    ) -> Result<(), RuntimeError> {
        let namespace = Self::task_namespace(namespace);
        conn.execute(
            "DELETE FROM tasks WHERE namespace = ?1",
            params![namespace.clone()],
        )
        .map_err(sqlite_error)?;
        conn.execute(
            "DELETE FROM task_edges WHERE namespace = ?1",
            params![namespace.clone()],
        )
        .map_err(sqlite_error)?;
        for task in tasks {
            conn.execute(
                "INSERT INTO tasks (namespace, id, payload_json) VALUES (?1, ?2, ?3)",
                params![namespace.clone(), task.id as i64, to_json(task)?],
            )
            .map_err(sqlite_error)?;
            for blocker in &task.blocked_by {
                conn.execute(
                    "INSERT OR IGNORE INTO task_edges (namespace, blocker_id, dependent_id) VALUES (?1, ?2, ?3)",
                    params![namespace.clone(), *blocker as i64, task.id as i64],
                )
                .map_err(sqlite_error)?;
            }
        }
        Ok(())
    }
}

fn to_json<T: serde::Serialize>(value: &T) -> Result<String, RuntimeError> {
    serde_json::to_string(value).map_err(|error| RuntimeError::Store(error.to_string()))
}

fn maybe_json<T: serde::Serialize>(value: &Option<T>) -> Result<Option<String>, RuntimeError> {
    value.as_ref().map(to_json).transpose()
}

fn from_json<T: serde::de::DeserializeOwned>(value: &str) -> Result<T, RuntimeError> {
    serde_json::from_str(value).map_err(|error| RuntimeError::Store(error.to_string()))
}

fn sqlite_error(error: rusqlite::Error) -> RuntimeError {
    RuntimeError::Store(error.to_string())
}

fn parse_memory_kind(kind: &str) -> crate::memory::MemoryRecordKind {
    match kind {
        "summary" => crate::memory::MemoryRecordKind::Summary,
        "fact" => crate::memory::MemoryRecordKind::Fact,
        _ => crate::memory::MemoryRecordKind::Episode,
    }
}

fn fts_query(query: &str) -> Option<String> {
    let tokens = query
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .map(|token| format!("\"{token}\""))
        .collect::<Vec<_>>();

    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" OR "))
    }
}

fn to_sql_error(error: RuntimeError) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        0,
        rusqlite::types::Type::Text,
        Box::new(std::io::Error::other(error.to_string())),
    )
}

fn prune_stale_runtime_leases(tx: &rusqlite::Transaction<'_>) -> Result<(), RuntimeError> {
    let mut stmt = tx
        .prepare("SELECT key, owner FROM leases")
        .map_err(sqlite_error)?;
    let leases = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(sqlite_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sqlite_error)?;
    drop(stmt);

    for (key, owner) in leases {
        if runtime_owner_is_stale(&owner) {
            tx.execute("DELETE FROM leases WHERE key = ?1", params![key])
                .map_err(sqlite_error)?;
        }
    }

    Ok(())
}

fn runtime_owner_is_stale(owner: &str) -> bool {
    let Some(pid) = owner
        .strip_prefix("runtime-")
        .and_then(|value| value.parse::<u32>().ok())
    else {
        return false;
    };

    #[cfg(unix)]
    {
        let pid = pid as i32;
        let result = unsafe { libc::kill(pid, 0) };
        if result == 0 {
            return false;
        }

        match std::io::Error::last_os_error().raw_os_error() {
            Some(code) if code == libc::ESRCH => true,
            Some(code) if code == libc::EPERM => false,
            _ => false,
        }
    }

    #[cfg(windows)]
    {
        use windows_sys::Win32::{
            Foundation::{CloseHandle, STILL_ACTIVE},
            System::Threading::{
                GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
            },
        };

        const ERROR_ACCESS_DENIED: i32 = 5;
        const ERROR_INVALID_PARAMETER: i32 = 87;

        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return match std::io::Error::last_os_error().raw_os_error() {
                    Some(ERROR_INVALID_PARAMETER) => true,
                    Some(ERROR_ACCESS_DENIED) => false,
                    _ => false,
                };
            }

            let mut exit_code = 0u32;
            let result = GetExitCodeProcess(handle, &mut exit_code);
            let close_result = CloseHandle(handle);
            debug_assert_ne!(close_result, 0, "process handle should close");

            if result == 0 {
                return false;
            }

            exit_code != STILL_ACTIVE as u32
        }
    }

    #[cfg(not(any(unix, windows)))]
    {
        false
    }
}

fn encode_runtime_identifier(runtime_identifier: &str) -> String {
    let mut encoded = String::with_capacity(runtime_identifier.len() * 2);
    for byte in runtime_identifier.as_bytes() {
        use std::fmt::Write as _;
        let _ = write!(&mut encoded, "{byte:02x}");
    }
    encoded
}

fn decode_runtime_store_filename(filename: &str) -> Option<String> {
    let encoded = filename.strip_prefix("runtime-")?.strip_suffix(".sqlite")?;
    if encoded.len() % 2 != 0 || encoded.is_empty() {
        return None;
    }

    let mut bytes = Vec::with_capacity(encoded.len() / 2);
    let mut index = 0;
    while index < encoded.len() {
        let byte = u8::from_str_radix(&encoded[index..index + 2], 16).ok()?;
        bytes.push(byte);
        index += 2;
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{MemoryRecord, MemoryRecordKind, MemoryStore};
    use crate::runtime::store::now_nanos;

    #[test]
    fn runtime_identifier_round_trips_through_filename_encoding() {
        let runtime_identifier = "chat/example 01";
        let filename = format!(
            "runtime-{}.sqlite",
            encode_runtime_identifier(runtime_identifier)
        );
        assert_eq!(
            decode_runtime_store_filename(&filename).as_deref(),
            Some(runtime_identifier)
        );
    }

    #[test]
    fn path_for_runtime_identifier_uses_runtime_specific_filename() {
        let path = SqliteRuntimeStore::path_for_runtime_identifier("session-a");
        assert!(
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("runtime-"))
        );
        assert!(
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(".sqlite"))
        );
    }

    #[test]
    fn stale_runtime_owner_can_be_reclaimed() {
        let store = SqliteRuntimeStore::new(
            std::env::temp_dir().join(format!("mentra-store-lease-{}.sqlite", now_nanos())),
        );
        let conn = Connection::open(store.path()).expect("open store");
        store.ensure_schema(&conn).expect("ensure schema");
        conn.execute(
            "INSERT INTO leases (key, owner, expires_at) VALUES (?1, ?2, ?3)",
            params!["agent:test", "runtime-999999", now_secs() + 3600],
        )
        .expect("insert stale lease");

        let acquired = store
            .acquire_lease("agent:test", "runtime-123", Duration::from_secs(60))
            .expect("acquire lease");
        assert!(acquired);
    }

    #[test]
    fn background_tasks_are_scoped_per_agent() {
        let store = SqliteRuntimeStore::new(
            std::env::temp_dir().join(format!("mentra-store-background-{}.sqlite", now_nanos())),
        );

        store
            .upsert_background_task(
                "agent-a",
                &BackgroundTaskSummary {
                    id: "bg-1".to_string(),
                    command: "echo a".to_string(),
                    cwd: std::env::temp_dir().join("a"),
                    status: BackgroundTaskStatus::Running,
                    output_preview: None,
                },
                DELIVERY_ACKED,
            )
            .expect("seed agent a background task");
        store
            .upsert_background_task(
                "agent-b",
                &BackgroundTaskSummary {
                    id: "bg-1".to_string(),
                    command: "echo b".to_string(),
                    cwd: std::env::temp_dir().join("b"),
                    status: BackgroundTaskStatus::Finished,
                    output_preview: Some("done".to_string()),
                },
                DELIVERY_PENDING,
            )
            .expect("seed agent b background task");

        let agent_a_tasks = store
            .load_background_tasks("agent-a")
            .expect("load agent a background tasks");
        let agent_b_tasks = store
            .load_background_tasks("agent-b")
            .expect("load agent b background tasks");

        assert_eq!(agent_a_tasks.len(), 1);
        assert_eq!(agent_a_tasks[0].command, "echo a");
        assert_eq!(agent_a_tasks[0].status, BackgroundTaskStatus::Running);
        assert_eq!(agent_b_tasks.len(), 1);
        assert_eq!(agent_b_tasks[0].command, "echo b");
        assert_eq!(agent_b_tasks[0].status, BackgroundTaskStatus::Finished);
    }

    fn finished_task(id: &str) -> BackgroundTaskSummary {
        BackgroundTaskSummary {
            id: id.to_string(),
            command: format!("echo {id}"),
            cwd: std::env::temp_dir(),
            status: BackgroundTaskStatus::Finished,
            output_preview: Some(id.to_string()),
        }
    }

    #[test]
    fn same_second_completions_drain_in_the_order_they_were_written() {
        // `updated_at` has one-second resolution, so ordering by it fell back
        // to the id's string order for completions inside one second, which
        // puts bg-10 before bg-9 and bg-1 before a bg-2 that finished first.
        let store = SqliteRuntimeStore::new(
            std::env::temp_dir().join(format!("mentra-store-bg-order-{}.sqlite", now_nanos())),
        );
        for id in ["bg-2", "bg-10", "bg-9", "bg-1"] {
            store
                .upsert_background_task("agent", &finished_task(id), DELIVERY_PENDING)
                .expect("record completion");
        }

        let drained = store
            .drain_background_notifications("agent")
            .expect("drain notifications");
        let ids: Vec<_> = drained.iter().map(|n| n.task_id.as_str()).collect();
        assert_eq!(ids, ["bg-2", "bg-10", "bg-9", "bg-1"]);
    }

    #[test]
    fn a_background_jobs_table_without_a_notification_sequence_is_migrated() {
        let store = SqliteRuntimeStore::new(
            std::env::temp_dir().join(format!("mentra-store-bg-legacy-{}.sqlite", now_nanos())),
        );
        let conn = Connection::open(store.path()).expect("open store");
        conn.execute_batch(
            r#"
            CREATE TABLE background_jobs (
                agent_id TEXT NOT NULL,
                id TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                notification_state INTEGER NOT NULL,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                PRIMARY KEY (agent_id, id)
            );
            "#,
        )
        .expect("create pre-sequence table");
        conn.execute(
            "INSERT INTO background_jobs (agent_id, id, payload_json, notification_state, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
            params![
                "agent",
                "bg-1",
                to_json(&finished_task("bg-1")).expect("encode task"),
                DELIVERY_PENDING,
                now_secs()
            ],
        )
        .expect("seed a pending notification from before the migration");
        drop(conn);

        store
            .upsert_background_task("agent", &finished_task("bg-2"), DELIVERY_PENDING)
            .expect("record completion after migration");

        let drained = store
            .drain_background_notifications("agent")
            .expect("drain notifications");
        let ids: Vec<_> = drained.iter().map(|n| n.task_id.as_str()).collect();
        assert_eq!(ids, ["bg-1", "bg-2"]);
    }

    #[test]
    fn fts_query_returns_none_when_input_has_no_searchable_terms() {
        assert_eq!(fts_query("... --- \"\""), None);
    }

    #[test]
    fn sqlite_memory_search_sanitizes_punctuation_heavy_queries() {
        let store = SqliteRuntimeStore::new(
            std::env::temp_dir().join(format!("mentra-store-memory-{}.sqlite", now_nanos())),
        );
        store
            .upsert_records(&[MemoryRecord {
                record_id: "episode:agent:1".to_string(),
                agent_id: "agent-1".to_string(),
                kind: MemoryRecordKind::Episode,
                content: "shared phrase alpha".to_string(),
                source_revision: 1,
                created_at: 1,
                metadata_json: "{}".to_string(),
                source: Some("seed".to_string()),
                pinned: false,
                score: None,
            }])
            .expect("seed records");

        let records = store
            .search_records("agent-1", "(shared) alpha!!!", 10)
            .expect("search records");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].record_id, "episode:agent:1");
    }

    #[test]
    fn forgetting_memory_preserves_records_owned_by_another_agent() {
        let store = SqliteRuntimeStore::new(
            std::env::temp_dir().join(format!("mentra-store-forget-{}.sqlite", now_nanos())),
        );
        let record = MemoryRecord {
            record_id: "episode:owner:1".to_string(),
            agent_id: "owner".to_string(),
            kind: MemoryRecordKind::Episode,
            content: "remember alpha".to_string(),
            source_revision: 1,
            created_at: 1,
            metadata_json: "{}".to_string(),
            source: None,
            pinned: false,
            score: None,
        };
        store
            .upsert_records(std::slice::from_ref(&record))
            .expect("seed memory");
        let ids = std::slice::from_ref(&record.record_id);
        assert_eq!(
            store
                .tombstone_records("other", ids)
                .expect("forget as other"),
            0
        );
        let hits = store
            .search_records("owner", "alpha", 10)
            .expect("search as owner");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].record_id, record.record_id);
        assert_eq!(
            store
                .tombstone_records("owner", ids)
                .expect("forget as owner"),
            1
        );
        assert!(
            store
                .search_records("owner", "alpha", 10)
                .expect("search after forget")
                .is_empty()
        );
    }

    #[test]
    fn sqlite_memory_search_ignores_non_searchable_queries() {
        let store = SqliteRuntimeStore::new(
            std::env::temp_dir().join(format!("mentra-store-empty-query-{}.sqlite", now_nanos())),
        );
        store
            .upsert_records(&[MemoryRecord {
                record_id: "episode:agent:1".to_string(),
                agent_id: "agent-1".to_string(),
                kind: MemoryRecordKind::Episode,
                content: "shared phrase alpha".to_string(),
                source_revision: 1,
                created_at: 1,
                metadata_json: "{}".to_string(),
                source: Some("seed".to_string()),
                pinned: false,
                score: None,
            }])
            .expect("seed records");

        let records = store
            .search_records("agent-1", "... ---", 10)
            .expect("search records");
        assert!(records.is_empty());
    }

    // -- PermissionRuleStore --

    fn permission_store() -> SqliteRuntimeStore {
        SqliteRuntimeStore::new(
            std::env::temp_dir().join(format!("mentra-store-perm-{}.sqlite", now_nanos())),
        )
    }

    #[test]
    fn permission_rules_save_and_load_round_trip() {
        use crate::session::PermissionRuleScope;

        let store = permission_store();

        // Session-scoped rule under session-1 (no project).
        let session_rule = RememberedRule {
            key: RuleKey {
                tool_name: "shell".to_string(),
                pattern: None,
            },
            allow: true,
            scope: PermissionRuleScope::Session,
            reason: None,
        };
        // Project-scoped rule saved under session-1 with an explicit project_id.
        let project_rule = RememberedRule {
            key: RuleKey {
                tool_name: "read".to_string(),
                pattern: Some("/tmp/*".to_string()),
            },
            allow: false,
            scope: PermissionRuleScope::Project,
            reason: None,
        };

        store
            .save_rules("session-1", Some("proj-x"), &[session_rule, project_rule])
            .expect("save rules");

        // Load with matching project_id: both session + project rules come back.
        let loaded = store
            .load_rules("session-1", Some("proj-x"))
            .expect("load rules");

        assert_eq!(loaded.len(), 2, "expected 2 rules, got {loaded:?}");

        let shell_rule = loaded
            .iter()
            .find(|r| r.key.tool_name == "shell")
            .expect("shell rule present");
        assert!(shell_rule.allow);
        assert_eq!(shell_rule.scope, PermissionRuleScope::Session);
        assert_eq!(shell_rule.key.pattern, None);

        let read_rule = loaded
            .iter()
            .find(|r| r.key.tool_name == "read")
            .expect("read rule present");
        assert!(!read_rule.allow);
        assert_eq!(read_rule.scope, PermissionRuleScope::Project);
        assert_eq!(read_rule.key.pattern, Some("/tmp/*".to_string()));
    }

    #[test]
    fn permission_point_operations_follow_the_shared_store_contract() {
        let store = permission_store();
        crate::runtime::store::permission_contract::assert_permission_rule_store_contract(&store);
    }

    #[test]
    fn permission_point_operations_survive_sqlite_reopen() {
        let path = std::env::temp_dir().join(format!(
            "mentra-store-perm-point-reopen-{}.sqlite",
            now_nanos()
        ));
        let context = PermissionRuleContext {
            session_id: "session-1".to_owned(),
            project_id: Some("project-1".to_owned()),
        };
        {
            let store = SqliteRuntimeStore::new(&path);
            for scope in [
                PermissionRuleScope::Global,
                PermissionRuleScope::Project,
                PermissionRuleScope::Session,
            ] {
                store
                    .upsert_rule(
                        &context,
                        &RememberedRule {
                            key: RuleKey {
                                tool_name: "shell".to_owned(),
                                pattern: None,
                            },
                            allow: scope != PermissionRuleScope::Project,
                            scope,
                            reason: None,
                        },
                    )
                    .expect("upsert point rule");
            }
        }

        let reopened = SqliteRuntimeStore::new(&path);
        let loaded = reopened
            .load_applicable_rules(&context)
            .expect("load point rules after reopen");
        assert_eq!(loaded.len(), 3);
        assert_eq!(
            loaded.iter().map(|rule| rule.scope).collect::<Vec<_>>(),
            vec![
                PermissionRuleScope::Session,
                PermissionRuleScope::Project,
                PermissionRuleScope::Global,
            ]
        );
    }

    #[test]
    fn sqlite_legacy_duplicates_load_fail_safe_and_exact_mutations_remove_all_rows() {
        let store = permission_store();
        let scope = to_json(&PermissionRuleScope::Global).expect("serialize scope");
        {
            let conn = store.open().expect("open store");
            for (session_id, allow, reason) in [
                ("legacy-allow", true, Some("allowed")),
                ("legacy-reasonless", false, None),
                ("legacy-zeta", false, Some("zeta")),
                ("legacy-alpha", false, Some("alpha")),
            ] {
                conn.execute(
                    "INSERT INTO permission_rules (session_id, project_id, tool_name, pattern, allow, scope, reason) VALUES (?1, NULL, 'shell', NULL, ?2, ?3, ?4)",
                    params![session_id, allow as i32, scope, reason],
                )
                .expect("insert legacy duplicate");
            }
        }
        let context = PermissionRuleContext {
            session_id: "current".to_owned(),
            project_id: None,
        };

        let loaded = store
            .load_applicable_rules(&context)
            .expect("load legacy duplicates");
        assert_eq!(loaded.len(), 1);
        assert!(!loaded[0].allow);
        assert_eq!(loaded[0].reason.as_deref(), Some("alpha"));

        let address = PermissionRuleAddress {
            scope: PermissionRuleScope::Global,
            key: loaded[0].key.clone(),
        };
        assert!(
            store
                .revoke_rule(&context, &address)
                .expect("revoke legacy duplicates")
        );
        let remaining: i64 = store
            .open()
            .expect("open after revoke")
            .query_row(
                "SELECT COUNT(*) FROM permission_rules WHERE scope = ?1",
                params![scope],
                |row| row.get(0),
            )
            .expect("count rows after revoke");
        assert_eq!(remaining, 0);

        {
            let conn = store.open().expect("reopen for clear fixture");
            for session_id in ["legacy-one", "legacy-two"] {
                conn.execute(
                    "INSERT INTO permission_rules (session_id, project_id, tool_name, pattern, allow, scope, reason) VALUES (?1, NULL, 'shell', NULL, 0, ?2, 'denied')",
                    params![session_id, scope],
                )
                .expect("insert clear duplicate");
            }
        }
        assert_eq!(
            store
                .clear_scope(&context, PermissionRuleScope::Global)
                .expect("clear duplicate namespace"),
            2
        );
    }

    #[test]
    fn permission_rules_clear_removes_all_for_session() {
        use crate::session::PermissionRuleScope;

        let store = permission_store();
        let rules = vec![RememberedRule {
            key: RuleKey {
                tool_name: "shell".to_string(),
                pattern: None,
            },
            allow: true,
            scope: PermissionRuleScope::Session,
            reason: None,
        }];

        store
            .save_rules("session-1", None, &rules)
            .expect("save rules");
        store.clear_rules("session-1").expect("clear rules");

        let loaded = store
            .load_rules("session-1", None)
            .expect("load rules after clear");
        assert!(loaded.is_empty());
    }

    #[test]
    fn permission_rules_are_scoped_per_session() {
        use crate::session::PermissionRuleScope;

        // Use an isolated store so global rules from one session don't bleed
        // into assertions about another session.
        let store = permission_store();
        let rules_a = vec![RememberedRule {
            key: RuleKey {
                tool_name: "shell".to_string(),
                pattern: None,
            },
            allow: true,
            scope: PermissionRuleScope::Session,
            reason: None,
        }];
        // session-b uses a project-scoped rule (not global) so it doesn't show
        // up when loading session-a without a matching project_id.
        let rules_b = vec![RememberedRule {
            key: RuleKey {
                tool_name: "read".to_string(),
                pattern: None,
            },
            allow: false,
            scope: PermissionRuleScope::Project,
            reason: None,
        }];

        store
            .save_rules("session-a", None, &rules_a)
            .expect("save rules a");
        store
            .save_rules("session-b", Some("proj-b"), &rules_b)
            .expect("save rules b");

        // Load session-a without project_id: only its own session-scoped rules.
        let loaded_a = store.load_rules("session-a", None).expect("load rules a");
        // Load session-b with its project_id: project-scoped rules come back.
        let loaded_b = store
            .load_rules("session-b", Some("proj-b"))
            .expect("load rules b");

        assert_eq!(loaded_a.len(), 1, "session-a should have 1 rule");
        assert_eq!(loaded_a[0].key.tool_name, "shell");
        assert_eq!(loaded_b.len(), 1, "session-b should have 1 rule");
        assert_eq!(loaded_b[0].key.tool_name, "read");
    }

    #[test]
    fn permission_rules_save_replaces_existing_session_rules() {
        use crate::session::PermissionRuleScope;

        let store = permission_store();
        let initial = vec![RememberedRule {
            key: RuleKey {
                tool_name: "shell".to_string(),
                pattern: None,
            },
            allow: true,
            scope: PermissionRuleScope::Session,
            reason: None,
        }];

        store
            .save_rules("session-1", None, &initial)
            .expect("save initial");

        // Replace with a different session-scoped rule.
        let updated = vec![RememberedRule {
            key: RuleKey {
                tool_name: "write".to_string(),
                pattern: None,
            },
            allow: false,
            scope: PermissionRuleScope::Session,
            reason: None,
        }];

        store
            .save_rules("session-1", None, &updated)
            .expect("save updated");

        let loaded = store
            .load_rules("session-1", None)
            .expect("load after replace");
        assert_eq!(loaded.len(), 1, "should have exactly 1 rule after replace");
        assert_eq!(loaded[0].key.tool_name, "write");
        assert!(!loaded[0].allow);
    }

    #[test]
    fn permission_rules_load_returns_empty_for_unknown_session() {
        let store = permission_store();
        let loaded = store
            .load_rules("nonexistent", None)
            .expect("load unknown session");
        assert!(loaded.is_empty());
    }

    #[test]
    fn a_remembered_refusal_keeps_its_reason_across_a_restart() {
        use crate::session::PermissionRuleScope;

        let store = permission_store();
        let refusal = RememberedRule {
            key: RuleKey {
                tool_name: "shell".to_string(),
                pattern: None,
            },
            allow: false,
            scope: PermissionRuleScope::Session,
            reason: Some("this run does not allow writes".to_string()),
        };

        store
            .save_rules("session-1", None, &[refusal])
            .expect("save refusal");

        // A fresh handle on the same file, as a restarted process would open.
        let reopened = SqliteRuntimeStore::new(store.path());
        let loaded = reopened
            .load_rules("session-1", None)
            .expect("load refusal");

        assert_eq!(loaded.len(), 1);
        assert_eq!(
            loaded[0].reason.as_deref(),
            Some("this run does not allow writes")
        );
    }

    #[test]
    fn a_rule_stored_before_the_reason_column_loads_without_one() {
        use crate::session::PermissionRuleScope;

        let store = permission_store();
        // permission_rules as it stood before a refusal could carry its
        // reason, written straight to the file the store is about to open.
        {
            let conn = Connection::open(store.path()).expect("open a pre-migration database");
            conn.execute_batch(
                r#"
                CREATE TABLE permission_rules (
                    session_id TEXT NOT NULL,
                    project_id TEXT,
                    tool_name TEXT NOT NULL,
                    pattern TEXT,
                    allow INTEGER NOT NULL,
                    scope TEXT NOT NULL
                );
                INSERT INTO permission_rules (session_id, project_id, tool_name, pattern, allow, scope)
                VALUES ('session-1', NULL, 'shell', NULL, 0, '"session"');
                "#,
            )
            .expect("write a rule in the old shape");
        }

        let loaded = store.load_rules("session-1", None).expect("load rules");

        assert_eq!(
            loaded.len(),
            1,
            "opening the database must not lose the row"
        );
        assert_eq!(loaded[0].key.tool_name, "shell");
        assert!(!loaded[0].allow);
        assert_eq!(loaded[0].scope, PermissionRuleScope::Session);
        assert_eq!(
            loaded[0].reason, None,
            "a rule remembered before reasons existed has none to restate"
        );
    }
}
