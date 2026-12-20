use std::{
    collections::HashSet,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use super::MemoryScope;

use crate::{
    EntryId, Message,
    compaction::truncate_to_char_boundary,
    provider::ContentBlock,
    runtime::{RuntimeError, RuntimeHookEvent, RuntimeHooks, RuntimeStore, TaskItem},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryRecordKind {
    Episode,
    Summary,
    Fact,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryRecord {
    pub record_id: String,
    pub agent_id: String,
    pub kind: MemoryRecordKind,
    pub content: String,
    pub source_revision: u64,
    pub created_at: i64,
    pub metadata_json: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
}

impl MemoryRecord {
    pub(crate) fn summary(agent_id: &str, source_revision: u64, content: String) -> Self {
        Self {
            record_id: format!("summary:{agent_id}:{source_revision}"),
            agent_id: agent_id.to_string(),
            kind: MemoryRecordKind::Summary,
            content,
            source_revision,
            created_at: now_secs(),
            metadata_json: "{}".to_string(),
            source: Some("auto_compaction".to_string()),
            pinned: false,
            score: None,
        }
    }

    pub(crate) fn at_entry(mut self, leaf: &EntryId, run_id: Option<&str>) -> Self {
        self.metadata_json = serde_json::json!({
            "source_entry_id": leaf,
            "run_id": run_id,
        })
        .to_string();
        self
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryCursor {
    /// High-water mark for revision-ordered imports through `MemoryEngine::ingest`.
    /// Runtime episodes have their own run IDs and do not consume this cursor.
    pub last_ingested_revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemorySearchRequest {
    pub agent_id: String,
    pub query: String,
    pub limit: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub char_budget: Option<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MemoryHit {
    pub record_id: String,
    pub kind: MemoryRecordKind,
    pub content: String,
    pub source_revision: u64,
    pub created_at: i64,
    pub metadata_json: String,
    pub source: Option<String>,
    pub why_retrieved: Option<String>,
    pub score: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct IngestRequest {
    pub agent_id: String,
    pub source_revision: u64,
    pub messages: Vec<Message>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IngestOutcome {
    pub stored_records: usize,
    pub skipped: bool,
}

pub trait MemoryStore: Send + Sync {
    fn upsert_records(&self, records: &[MemoryRecord]) -> Result<(), RuntimeError>;
    fn search_records_with_options(
        &self,
        request: &MemorySearchRequest,
    ) -> Result<Vec<MemoryRecord>, RuntimeError>;
    /// Built-in search backends apply eligibility before the result limit.
    /// Custom stores may override this to fill the page with eligible hits.
    fn search_records_in_scope(
        &self,
        request: &MemorySearchRequest,
        scope: &MemoryScope<'_>,
    ) -> Result<Vec<MemoryRecord>, RuntimeError> {
        let mut records = self.search_records_with_options(request)?;
        records.retain(|record| scope.includes(record));
        Ok(records)
    }
    fn search_records(
        &self,
        agent_id: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<MemoryRecord>, RuntimeError> {
        self.search_records_with_options(&MemorySearchRequest {
            agent_id: agent_id.to_string(),
            query: query.to_string(),
            limit,
            char_budget: None,
        })
    }
    fn delete_records(&self, record_ids: &[String]) -> Result<(), RuntimeError>;
    fn tombstone_records(
        &self,
        agent_id: &str,
        record_ids: &[String],
    ) -> Result<usize, RuntimeError>;
    fn load_agent_memory_cursor(
        &self,
        agent_id: &str,
    ) -> Result<Option<MemoryCursor>, RuntimeError>;
    fn save_agent_memory_cursor(
        &self,
        agent_id: &str,
        cursor: &MemoryCursor,
    ) -> Result<(), RuntimeError>;
}

#[derive(Clone)]
pub struct MemoryEngine {
    store: Arc<dyn RuntimeStore>,
    hooks: RuntimeHooks,
}

impl MemoryEngine {
    pub fn new(store: Arc<dyn RuntimeStore>, hooks: RuntimeHooks) -> Self {
        Self { store, hooks }
    }

    pub async fn search(
        &self,
        request: MemorySearchRequest,
    ) -> Result<Vec<MemoryHit>, RuntimeError> {
        self.search_in_scope(request, MemoryScope::default()).await
    }

    pub(crate) async fn search_in_scope(
        &self,
        request: MemorySearchRequest,
        scope: MemoryScope<'_>,
    ) -> Result<Vec<MemoryHit>, RuntimeError> {
        let _ = self.hooks.emit_runtime(
            self.store.as_ref(),
            &RuntimeHookEvent::MemorySearchStarted {
                agent_id: request.agent_id.clone(),
                limit: request.limit,
                query_preview: preview_text(&request.query, 120),
            },
        );
        let records = match self.store.search_records_in_scope(&request, &scope) {
            Ok(records) => records,
            Err(error) => {
                let _ = self.hooks.emit_runtime(
                    self.store.as_ref(),
                    &RuntimeHookEvent::MemorySearchFinished {
                        agent_id: request.agent_id,
                        success: false,
                        result_count: 0,
                        error: Some(error.to_string()),
                    },
                );
                return Err(error);
            }
        };
        let mut hits = records
            .into_iter()
            .map(|record| {
                let why_retrieved = build_why_retrieved(&request.query, &record);
                MemoryHit {
                    record_id: record.record_id,
                    kind: record.kind,
                    content: record.content,
                    source_revision: record.source_revision,
                    created_at: record.created_at,
                    metadata_json: record.metadata_json,
                    source: record.source,
                    why_retrieved,
                    score: record.score,
                }
            })
            .collect::<Vec<_>>();
        if let Some(char_budget) = request.char_budget {
            trim_hits_to_char_budget(&mut hits, char_budget);
        }
        let _ = self.hooks.emit_runtime(
            self.store.as_ref(),
            &RuntimeHookEvent::MemorySearchFinished {
                agent_id: request.agent_id,
                success: true,
                result_count: hits.len(),
                error: None,
            },
        );
        Ok(hits)
    }

    pub fn schedule_ingest(&self, request: IngestRequest) {
        let engine = self.clone();
        tokio::spawn(async move {
            let _ = engine.ingest(request).await;
        });
    }

    pub async fn ingest(&self, request: IngestRequest) -> Result<IngestOutcome, RuntimeError> {
        self.ingest_batch(request, None, Vec::new())
    }

    pub(crate) fn publish_run(
        &self,
        request: IngestRequest,
        run_id: &str,
        leaf: &EntryId,
        summaries: Vec<MemoryRecord>,
    ) -> Result<IngestOutcome, RuntimeError> {
        self.ingest_batch(request, Some((run_id, leaf)), summaries)
    }

    fn ingest_batch(
        &self,
        request: IngestRequest,
        run: Option<(&str, &EntryId)>,
        mut records: Vec<MemoryRecord>,
    ) -> Result<IngestOutcome, RuntimeError> {
        let agent_id = request.agent_id.as_str();
        let revision = request.source_revision;
        self.with_ingest_hooks(agent_id, revision, || {
            // Only legacy, revision-based imports share a high-water mark.
            // The runner supplies a stable identity for this exact episode.
            if run.is_none()
                && self
                    .store
                    .load_agent_memory_cursor(agent_id)?
                    .is_some_and(|cursor| cursor.last_ingested_revision >= revision)
            {
                return Ok(IngestOutcome {
                    stored_records: 0,
                    skipped: true,
                });
            }
            let content = summarize_episode(&request.messages);
            if !content.is_empty() {
                let record_id = match run {
                    Some((id, _)) => format!("episode:{agent_id}:run:{id}"),
                    None => format!("episode:{agent_id}:{revision}"),
                };
                let episode = MemoryRecord {
                    record_id,
                    agent_id: agent_id.to_string(),
                    kind: MemoryRecordKind::Episode,
                    content,
                    source_revision: revision,
                    created_at: now_secs(),
                    metadata_json: "{}".to_string(),
                    source: Some("auto_ingest".to_string()),
                    pinned: false,
                    score: None,
                };
                records.push(match run {
                    Some((id, leaf)) => episode.at_entry(leaf, Some(id)),
                    None => episode,
                });
            }
            if !records.is_empty() {
                self.store.upsert_records(&records)?;
            }
            if run.is_none() {
                self.store.save_agent_memory_cursor(
                    agent_id,
                    &MemoryCursor {
                        last_ingested_revision: revision,
                    },
                )?;
            }
            Ok(IngestOutcome {
                stored_records: records.len(),
                skipped: false,
            })
        })
    }

    fn with_ingest_hooks(
        &self,
        agent_id: &str,
        source_revision: u64,
        write: impl FnOnce() -> Result<IngestOutcome, RuntimeError>,
    ) -> Result<IngestOutcome, RuntimeError> {
        let _ = self.hooks.emit_runtime(
            self.store.as_ref(),
            &RuntimeHookEvent::MemoryIngestStarted {
                agent_id: agent_id.to_owned(),
                source_revision,
            },
        );
        let result = write();
        let _ = self.hooks.emit_runtime(
            self.store.as_ref(),
            &RuntimeHookEvent::MemoryIngestFinished {
                agent_id: agent_id.to_owned(),
                source_revision,
                success: result.is_ok(),
                stored_records: result.as_ref().map_or(0, |outcome| outcome.stored_records),
                error: result.as_ref().err().map(ToString::to_string),
            },
        );
        result
    }

    pub(crate) fn publish_summary(
        &self,
        record: MemoryRecord,
    ) -> Result<IngestOutcome, RuntimeError> {
        self.with_ingest_hooks(&record.agent_id, record.source_revision, || {
            self.store.upsert_records(std::slice::from_ref(&record))?;
            Ok(IngestOutcome {
                stored_records: 1,
                skipped: false,
            })
        })
    }

    pub fn store_compaction_summary(
        &self,
        agent_id: &str,
        source_revision: u64,
        summary: &str,
    ) -> Result<(), RuntimeError> {
        self.store.upsert_records(&[MemoryRecord::summary(
            agent_id,
            source_revision,
            summary.to_owned(),
        )])
    }

    pub fn pin(
        &self,
        agent_id: &str,
        source_revision: u64,
        content: &str,
    ) -> Result<MemoryRecord, RuntimeError> {
        let record = MemoryRecord {
            record_id: format!("fact:{agent_id}:manual:{}", now_nanos()),
            agent_id: agent_id.to_string(),
            kind: MemoryRecordKind::Fact,
            content: content.trim().to_string(),
            source_revision,
            created_at: now_secs(),
            metadata_json: r#"{"origin":"manual_pin"}"#.to_string(),
            source: Some("manual_pin".to_string()),
            pinned: true,
            score: None,
        };
        self.store.upsert_records(std::slice::from_ref(&record))?;
        Ok(record)
    }

    pub fn forget(&self, agent_id: &str, record_id: &str) -> Result<bool, RuntimeError> {
        self.store
            .tombstone_records(agent_id, &[record_id.to_string()])
            .map(|count| count > 0)
    }
}

pub(crate) fn build_search_query(history: &[Message], tasks: &[TaskItem]) -> String {
    let mut parts = history.iter().rev().take(6).collect::<Vec<_>>();
    parts.reverse();

    let mut query = parts
        .into_iter()
        .flat_map(message_to_lines)
        .collect::<Vec<_>>()
        .join("\n");

    let unfinished = tasks
        .iter()
        .filter(|task| !matches!(task.status, crate::runtime::TaskStatus::Completed))
        .map(|task| {
            let description = task.description.trim();
            if description.is_empty() {
                task.subject.clone()
            } else {
                format!("{}: {}", task.subject, description)
            }
        })
        .collect::<Vec<_>>();
    if !unfinished.is_empty() {
        if !query.is_empty() {
            query.push('\n');
        }
        query.push_str("Tasks:\n");
        query.push_str(&unfinished.join("\n"));
    }
    query
}

pub(crate) fn recalled_memory_message(hits: &[MemoryHit], char_limit: usize) -> Option<Message> {
    let mut seen = HashSet::new();
    let mut entries = Vec::new();
    let mut used = 0usize;

    for hit in hits {
        if !seen.insert(hit.record_id.clone()) {
            continue;
        }
        let line = format!(
            "[{} rev={}{}{}] {}",
            kind_label(hit.kind),
            hit.source_revision,
            hit.source
                .as_deref()
                .map(|source| format!(" source={source}"))
                .unwrap_or_default(),
            hit.why_retrieved
                .as_deref()
                .map(|why| format!(" why={why}"))
                .unwrap_or_default(),
            hit.content.trim()
        );
        if line.trim().is_empty() {
            continue;
        }
        if !entries.is_empty() && used + line.len() + 1 > char_limit {
            break;
        }
        used += if entries.is_empty() {
            line.len()
        } else {
            line.len() + 1
        };
        entries.push(line);
    }

    if entries.is_empty() {
        return None;
    }

    Some(Message::user(ContentBlock::text(format!(
        "<recalled-memory>\n{}\n</recalled-memory>",
        entries.join("\n")
    ))))
}

fn summarize_episode(messages: &[Message]) -> String {
    let mut lines = Vec::new();
    for message in messages {
        let label = match message.role {
            crate::Role::User => "user",
            crate::Role::Assistant => "assistant",
            crate::Role::Unknown(_) => "unknown",
        };
        for line in message_to_lines(message) {
            lines.push(format!("{label}: {line}"));
        }
    }
    lines.join("\n")
}

fn message_to_lines(message: &Message) -> Vec<String> {
    message
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.trim().to_string()),
            ContentBlock::ToolUse { name, input, .. } => Some(format!("tool use {name} {input}")),
            ContentBlock::ToolResult { content, .. } => Some(format!("tool result {content}")),
            // Not the pixels, which memory has no use for, but the fact that
            // the turn carried one. A turn that was a screenshot and nothing
            // else otherwise reduces to an empty line and vanishes from a
            // recalled episode entirely.
            ContentBlock::Image { .. } => Some("image attached".to_string()),
            ContentBlock::Thinking { .. }
            | ContentBlock::HostedToolSearch { .. }
            | ContentBlock::HostedWebSearch { .. }
            | ContentBlock::ImageGeneration { .. } => None,
        })
        .filter(|text| !text.is_empty())
        .collect()
}

fn kind_label(kind: MemoryRecordKind) -> &'static str {
    match kind {
        MemoryRecordKind::Episode => "episode",
        MemoryRecordKind::Summary => "summary",
        MemoryRecordKind::Fact => "fact",
    }
}

fn preview_text(text: &str, limit: usize) -> String {
    truncate_to_char_boundary(text.trim(), limit).to_string()
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

fn trim_hits_to_char_budget(hits: &mut Vec<MemoryHit>, char_budget: usize) {
    if char_budget == 0 {
        hits.clear();
        return;
    }

    let mut kept = Vec::with_capacity(hits.len());
    let mut used = 0usize;
    for hit in hits.drain(..) {
        let line_len = hit.content.len()
            + hit.source.as_deref().map_or(0, str::len)
            + hit.why_retrieved.as_deref().map_or(0, str::len);
        if !kept.is_empty() && used + line_len > char_budget {
            break;
        }
        used += line_len;
        kept.push(hit);
    }
    *hits = kept;
}

fn build_why_retrieved(query: &str, record: &MemoryRecord) -> Option<String> {
    let mut reasons = Vec::new();
    let matched = query
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .filter(|token| {
            record
                .content
                .to_lowercase()
                .contains(&token.to_lowercase())
        })
        .take(2)
        .map(ToString::to_string)
        .collect::<Vec<_>>();
    if !matched.is_empty() {
        reasons.push(format!("matched {}", matched.join(",")));
    }
    match record.kind {
        MemoryRecordKind::Fact => reasons.push("fact".to_string()),
        MemoryRecordKind::Summary => reasons.push("summary".to_string()),
        MemoryRecordKind::Episode => {}
    }
    if record.pinned || record.source.as_deref() == Some("manual_pin") {
        reasons.push("manual".to_string());
    }
    if reasons.is_empty() {
        None
    } else {
        Some(reasons.join("; "))
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[cfg(test)]
mod tests;
