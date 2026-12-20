//! Select which search records can be added to a model request. A known
//! source must be an ancestor of the current leaf. The search index remains
//! agent-wide, so explicit lookup can still find an abandoned branch.

use std::{collections::HashSet, sync::OnceLock};

use serde::Deserialize;

use crate::AgentTranscript;

use super::{MemoryRecord, MemoryRecordKind};

/// Eligibility for retrieval. The default selects the entire agent.
/// `on_path` limits automatic recall to an active conversation path.
#[derive(Default)]
pub struct MemoryScope<'a> {
    path: Option<&'a AgentTranscript>,
    entries: OnceLock<HashSet<&'a str>>,
}

#[derive(Deserialize)]
struct Origin<'a> {
    source_entry_id: Option<&'a str>,
}

impl<'a> MemoryScope<'a> {
    pub fn on_path(transcript: &'a AgentTranscript) -> Self {
        Self {
            path: Some(transcript),
            entries: OnceLock::new(),
        }
    }

    /// Facts and pins belong to the whole agent. Old summaries and episodes
    /// that lack provenance are safe to place only on an unbranched path.
    pub fn includes(&self, record: &MemoryRecord) -> bool {
        let Some(path) = self.path else { return true };
        if record.pinned || record.kind == MemoryRecordKind::Fact {
            return true;
        }
        let Ok(origin) = serde_json::from_str::<Origin<'_>>(&record.metadata_json) else {
            return false;
        };
        let Some(id) = origin.source_entry_id else {
            return path.archived().is_empty();
        };
        self.entries
            .get_or_init(|| path.items().iter().map(|item| item.id.as_str()).collect())
            .contains(id)
    }

    /// A scoped query must count eligible rows. The cursor is consumed
    /// lazily and stops as soon as enough matching records have been read.
    #[cfg(feature = "store-sqlite")]
    pub(crate) fn sql_limit(&self, limit: usize) -> i64 {
        if self.path.is_some() {
            -1
        } else {
            limit as i64
        }
    }
}
