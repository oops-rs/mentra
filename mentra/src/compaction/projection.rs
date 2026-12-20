//! The two summarizers consume the same provider-facing evidence. Only
//! messages cross this boundary. A journal entry can have no message at all
//! (for example the start and finish of a nested tool call).

use std::collections::HashMap;

use serde::Serialize;
use serde_json::Value;

use crate::{ContentBlock, TranscriptItem, TranscriptKind, provider::CompactionInputItem as Input};

#[derive(Serialize)]
struct Call<'a> {
    id: &'a str,
    name: &'a str,
    input: &'a Value,
}

/// One exchange per result. Fill the request's slot by ID, since a batch can
/// return in a different order and journal-only records can intervene. Until
/// paired, a tool proposal remains an assistant action, never a fake success.
pub(super) fn summary_input(items: &[TranscriptItem]) -> Vec<Input> {
    let mut input = Vec::with_capacity(items.len());
    let mut pending = HashMap::new();
    for item in items {
        let Some(message) = &item.message else {
            continue;
        };
        let has_results = message
            .content
            .iter()
            .any(|block| matches!(block, ContentBlock::ToolResult { .. }));
        if matches!(item.kind, TranscriptKind::AssistantTurn)
            || (!has_results && item.is_real_user_turn())
        {
            pending.clear();
        }
        let mut text = String::new();
        for block in &message.content {
            match block {
                ContentBlock::Text { text: part } => text.push_str(part),
                ContentBlock::Thinking { .. } => {}
                ContentBlock::Image { .. } => text.push_str("[image]"),
                ContentBlock::ImageGeneration { call } => {
                    text.push_str(&format!("[image generation {}: {}]", call.id, call.status));
                }
                ContentBlock::HostedToolSearch { call } => {
                    text.push_str(&serde_json::to_string(call).expect("serializable tool search"));
                }
                ContentBlock::HostedWebSearch { call } => {
                    text.push_str(&serde_json::to_string(call).expect("serializable web search"));
                }
                ContentBlock::ToolUse {
                    id,
                    name,
                    input: args,
                } => {
                    if !text.is_empty() {
                        input.push(prose(&item.kind, std::mem::take(&mut text)));
                    }
                    let content = serde_json::to_string(&Call {
                        id,
                        name,
                        input: args,
                    })
                    .expect("a call contains only strings and JSON");
                    pending.insert(id.as_str(), input.len());
                    input.push(Input::AssistantTurn { content });
                }
                ContentBlock::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                } => {
                    let result = content.to_display_string();
                    if let Some(index) = pending.remove(tool_use_id.as_str())
                        && let Input::AssistantTurn { content } = &mut input[index]
                    {
                        input[index] = Input::ToolExchange {
                            request: Some(std::mem::take(content)),
                            result,
                            is_error: *is_error,
                        };
                    } else {
                        input.push(Input::ToolExchange {
                            request: None,
                            result: format!("[tool result {tool_use_id}] {result}"),
                            is_error: *is_error,
                        });
                    }
                }
            }
        }
        if !text.is_empty() {
            // The images after a batch have no result ID or error status.
            input.push(if has_results {
                Input::CanonicalContext { content: text }
            } else {
                prose(&item.kind, text)
            });
        }
    }
    input
}

fn prose(kind: &TranscriptKind, content: String) -> Input {
    match kind {
        TranscriptKind::UserTurn => Input::UserTurn { content },
        TranscriptKind::AssistantTurn => Input::AssistantTurn { content },
        TranscriptKind::ToolExchange { is_error, .. } => Input::ToolExchange {
            request: None,
            result: content,
            is_error: *is_error,
        },
        TranscriptKind::CanonicalContext => Input::CanonicalContext { content },
        TranscriptKind::MemoryRecall => Input::MemoryRecall { content },
        TranscriptKind::DelegationRequest { delegation, .. }
        | TranscriptKind::DelegationResult { delegation, .. } => Input::DelegationResult {
            agent_id: delegation.agent_id.clone(),
            agent_name: delegation.agent_name.clone(),
            role: delegation.role.clone(),
            status: format!("{:?}", delegation.status).to_lowercase(),
            content,
        },
        TranscriptKind::CompactionSummary { .. } => Input::CompactionSummary { content },
    }
}
