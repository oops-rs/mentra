//! A compaction changes the model's view through one specific leaf. The
//! source tree never needs to adopt the view's ordering or parent links.
//! A branch inherits only views anchored on its own path.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

use crate::{AgentTranscript, EntryId, Message, TranscriptItem};

use super::state::AgentMemoryState;

/// At most one view for each source leaf. A run stages new views separately
/// so rolling back a continuation cannot overwrite the view it started from.
pub(crate) type ContextViews = BTreeMap<EntryId, ContextView>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ContextView(Vec<ViewEntry>);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ViewEntry {
    /// A retained item, independent of its position in the compacted view.
    Source(EntryId),
    /// The summary, or an item synthesized by a custom compaction engine.
    Generated(Box<TranscriptItem>),
}

impl ContextView {
    pub(super) fn capture(source: &AgentTranscript, projection: AgentTranscript) -> Self {
        let originals = index(source.items());
        let entries = projection
            .into_items()
            .into_iter()
            .map(|item| {
                if let Some(original) = originals.get(&item.id)
                    && original.kind == item.kind
                    && original.message == item.message
                    && original.details() == item.details()
                {
                    ViewEntry::Source(item.id)
                } else {
                    ViewEntry::Generated(Box::new(item))
                }
            })
            .collect();
        Self(entries)
    }

    // Resolve the complete selection against the covered prefix only. If
    // one ID is missing, never feed a partial selection to a provider.
    fn resolve<'a>(&'a self, prefix: &'a [TranscriptItem]) -> Option<Vec<&'a TranscriptItem>> {
        let originals = index(prefix);
        self.0
            .iter()
            .map(|slot| match slot {
                ViewEntry::Source(id) => originals.get(id).copied(),
                ViewEntry::Generated(item) => Some(item.as_ref()),
            })
            .collect()
    }
}

fn index(items: &[TranscriptItem]) -> HashMap<&EntryId, &TranscriptItem> {
    items.iter().map(|item| (&item.id, item)).collect()
}

/// Incremental provider order, shared by live appends and reconstruction.
/// A task writes delegation events while its parent call is open. Keep
/// those events visible just after the result so providers see a contiguous
/// tool exchange. The source path retains the actual order of events.
#[derive(Default)]
pub(super) struct WorkingHistory {
    pub(super) messages: Vec<Message>,
    delegation_start: Option<usize>,
}

impl WorkingHistory {
    pub(super) fn push(&mut self, item: &TranscriptItem) {
        let Some(message) = item.project_message() else {
            return;
        };
        if item.is_delegation() {
            self.delegation_start.get_or_insert(self.messages.len());
        } else if let Some(start) = self.delegation_start.take()
            && start > 0
            && item.answers(&self.messages[start - 1])
        {
            self.messages.insert(start, message);
            return;
        }
        self.messages.push(message);
    }
}

impl AgentMemoryState {
    pub(super) fn target_views(&mut self) -> &mut ContextViews {
        match &mut self.run {
            Some(run) => &mut run.staged_views,
            None => &mut self.context_views,
        }
    }

    /// Use the closest applicable ancestor, then all appends since that
    /// boundary. With no views this just iterates the original slice.
    fn context_items(&self) -> impl Iterator<Item = &TranscriptItem> {
        let items = self.transcript.items();
        let staged = self.run.as_ref().map(|run| &run.staged_views);
        let mut prefix = Vec::new();
        let mut suffix = items;
        if !self.context_views.is_empty() || staged.is_some_and(|s| !s.is_empty()) {
            for (i, item) in items.iter().enumerate().rev() {
                if let Some(view) = staged
                    .and_then(|s| s.get(&item.id))
                    .or_else(|| self.context_views.get(&item.id))
                    && let Some(resolved) = view.resolve(&items[..=i])
                {
                    prefix = resolved;
                    suffix = &items[i + 1..];
                    break;
                }
            }
        }
        prefix.into_iter().chain(suffix)
    }

    pub(crate) fn history_len(&self) -> usize {
        self.context_items()
            .filter(|item| item.message.is_some())
            .count()
    }

    pub(super) fn history(&self) -> WorkingHistory {
        let mut history = WorkingHistory::default();
        for item in self.context_items() {
            history.push(item);
        }
        history
    }

    pub(crate) fn messages(&self) -> Vec<Message> {
        self.history().messages
    }

    pub(crate) fn context_transcript(&self) -> AgentTranscript {
        AgentTranscript::new(self.context_items().cloned().collect())
    }
}
