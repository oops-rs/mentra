use serde::{Deserialize, Serialize};

use super::ContextViews;

use crate::{EntryId, Message, agent::PendingToolUseSummary, transcript::AgentTranscript};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentMemoryState {
    #[serde(default)]
    pub transcript: AgentTranscript,
    #[serde(default, skip_serializing_if = "ContextViews::is_empty")]
    pub(crate) context_views: ContextViews,
    pub pending_turn: Option<PendingTurnState>,
    pub resumable_user_message: Option<Message>,
    pub revision: u64,
    pub run: Option<RunMemoryState>,
    /// The most recent turn, including after finish, rollback or recovery.
    /// Absence on legacy snapshots means no trustworthy checkpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accounting: Option<crate::TurnAccounting>,
    /// The committed transcript ends inside a turn a crash interrupted after
    /// the model had already acted on it: tool calls ran (their unknown
    /// outcomes closed by recovery) and the model has not answered since.
    /// Such a turn is continued from the transcript's end, never replayed
    /// from its user message. Cleared once any run finishes.
    ///
    /// Written only when set, and absent from state older versions wrote,
    /// which reads as `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interrupted_turn: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PendingTurnState {
    pub current_text: String,
    pub pending_tool_uses: Vec<PendingToolUseSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunMemoryState {
    pub run_id: String,
    #[serde(default, rename = "baseline_transcript")]
    pub(crate) baseline: RunBaseline<AgentTranscript>,
    #[serde(default, skip_serializing_if = "ContextViews::is_empty")]
    pub(crate) staged_views: ContextViews,
    pub assistant_committed: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub child_dispatch_started: bool,
}

/// New runs store the previous leaf (null for the empty path). Before
/// compaction was non-destructive, rollback needed a separate tree. Keep
/// reading it, since a legacy snapshot can contain entries that no longer
/// exist in the live path. File stores encode that tree by reference.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum RunBaseline<T> {
    Leaf(Option<EntryId>),
    Snapshot(T),
}

impl<T> Default for RunBaseline<T> {
    fn default() -> Self {
        Self::Leaf(None)
    }
}

impl RunMemoryState {
    pub(super) fn open(run_id: String, source: &AgentTranscript) -> Self {
        Self {
            run_id,
            baseline: RunBaseline::Leaf(source.leaf().cloned()),
            staged_views: Default::default(),
            assistant_committed: false,
            child_dispatch_started: false,
        }
    }
}
