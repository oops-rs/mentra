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

/// Fit a suffix of complete typed entries into the JSON character budget.
/// Only the boundary entry's text can be excerpted. The tool envelope,
/// including the call ID, arguments and error bit, remains indivisible.
/// If even the last envelope cannot fit, there is no useful pass to make.
pub(super) fn fit_input(
    mut items: Vec<Input>,
    limit: usize,
) -> Result<Vec<Input>, crate::error::RuntimeError> {
    let mut left = limit.saturating_sub(2); // array brackets
    let mut first = items.len();
    for item in items.iter_mut().rev() {
        // Serialize only the envelope when measuring. Tool output can
        // be much larger than the entire budget.
        let text = std::mem::take(body(item));
        let envelope = encoded_len(item)?;
        let room = left.saturating_sub(envelope);
        let cost = envelope
            + text
                .chars()
                .take(room.saturating_add(1))
                .map(json_width)
                .sum::<usize>();
        if cost > left {
            if let Some(excerpt) = excerpt(&text, room) {
                *body(item) = excerpt;
                first -= 1;
            }
            break;
        }
        *body(item) = text;
        first -= 1;
        left = left.saturating_sub(cost + 1); // separator before the next item
    }
    items.drain(..first);
    Ok(items)
}

fn encoded_len(item: &Input) -> Result<usize, crate::error::RuntimeError> {
    serde_json::to_string(item)
        .map(|encoded| encoded.chars().count())
        .map_err(crate::error::RuntimeError::FailedToSerializeTranscript)
}

fn body(item: &mut Input) -> &mut String {
    match item {
        Input::ToolExchange { result, .. } => result,
        Input::AssistantTurn { content }
        | Input::UserTurn { content }
        | Input::CanonicalContext { content }
        | Input::MemoryRecall { content }
        | Input::DelegationResult { content, .. }
        | Input::CompactionSummary { content } => content,
    }
}

// Count escaped JSON characters while slicing the original UTF-8 string.
// A byte boundary in the serialized text could split a JSON escape.
fn excerpt(text: &str, room: usize) -> Option<String> {
    const GAP: &str = "[…]";
    let available = room.checked_sub(GAP.chars().count())?;
    let mut head = 0;
    let mut tail = text.len();
    let mut remaining = available;
    for ch in text.chars() {
        let width = json_width(ch);
        if remaining - available / 2 < width {
            break;
        }
        remaining -= width;
        head += ch.len_utf8();
    }
    for ch in text[head..].chars().rev() {
        let width = json_width(ch);
        if remaining < width {
            break;
        }
        remaining -= width;
        tail -= ch.len_utf8();
    }
    (head > 0 || tail < text.len()).then(|| format!("{}{GAP}{}", &text[..head], &text[tail..]))
}

fn json_width(ch: char) -> usize {
    match ch {
        '"' | '\\' | '\n' | '\r' | '\t' | '\x08' | '\x0c' => 2,
        '\x00'..='\x1f' => 6,
        _ => 1,
    }
}
