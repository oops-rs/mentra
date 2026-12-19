//! A logical user turn can span several run attempts. The accounting record
//! lives alongside the transcript, outside the rollback baseline. It does not
//! depend on delivery of events or on retaining any particular history view.

use serde::{Deserialize, Serialize};

use crate::{EntryId, TokenUsage};

/// Stable identity of a user turn, including its retries and continuations.
/// The entry is the original user input, even if it has since been compacted.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TurnId {
    pub agent_id: String,
    pub entry_id: EntryId,
}

/// Cumulative reported usage and reservations for a logical turn.
///
/// Treat this as a replacement snapshot. Adding two reads of the same
/// checkpoint would count the common prefix twice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct TurnAccounting {
    pub turn_id: TurnId,
    /// None until the first reported sample. A report whose fields are all
    /// zero or absent still counts. Individual fields sum only reported values.
    pub usage: Option<TokenUsage>,
    /// Number of reports, including all-zero reports.
    pub usage_samples: u64,
    /// Successful tool-budget reservations, including nested dispatch.
    /// A delegated agent has its own tool budget.
    pub tool_charges: u64,
}

impl TurnAccounting {
    pub(crate) fn new(agent_id: &str, entry_id: EntryId) -> Self {
        Self {
            turn_id: TurnId {
                agent_id: agent_id.to_owned(),
                entry_id,
            },
            usage: None,
            usage_samples: 0,
            tool_charges: 0,
        }
    }

    pub(crate) fn record(&mut self, sample: &TokenUsage) {
        self.add_usage(sample, 1);
    }

    pub(crate) fn include_delegated(&mut self, contribution: &Self) {
        // RunOptions::child shares usage and resets the tool budget.
        if let Some(sample) = &contribution.usage {
            self.add_usage(sample, contribution.usage_samples);
        }
    }

    fn add_usage(&mut self, sample: &TokenUsage, count: u64) {
        self.usage_samples = self.usage_samples.saturating_add(count);
        let totals = self.usage.get_or_insert_default();
        fn add(total: &mut Option<u64>, value: Option<u64>) {
            if let Some(n) = value {
                *total = Some(total.unwrap_or_default().saturating_add(n));
            }
        }
        add(&mut totals.input_tokens, sample.input_tokens);
        add(&mut totals.output_tokens, sample.output_tokens);
        add(&mut totals.total_tokens, sample.total_tokens);
        add(
            &mut totals.cache_read_input_tokens,
            sample.cache_read_input_tokens,
        );
        add(
            &mut totals.cache_creation_input_tokens,
            sample.cache_creation_input_tokens,
        );
        add(&mut totals.reasoning_tokens, sample.reasoning_tokens);
        add(&mut totals.thoughts_tokens, sample.thoughts_tokens);
        add(&mut totals.tool_input_tokens, sample.tool_input_tokens);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_preserve_presence_and_count_even_empty_samples() {
        let mut account = TurnAccounting::new("a", EntryId::new());
        assert_eq!(account.usage, None);
        account.record(&TokenUsage::default());
        assert_eq!(account.usage, Some(TokenUsage::default()));
        let sample = TokenUsage {
            input_tokens: Some(1),
            output_tokens: Some(2),
            total_tokens: Some(3),
            cache_read_input_tokens: Some(0),
            cache_creation_input_tokens: Some(4),
            reasoning_tokens: Some(5),
            thoughts_tokens: None,
            tool_input_tokens: Some(u64::MAX),
        };
        account.record(&sample);
        account.record(&sample);
        assert_eq!(account.usage_samples, 3);
        assert_eq!(
            account.usage,
            Some(TokenUsage {
                input_tokens: Some(2),
                output_tokens: Some(4),
                total_tokens: Some(6),
                cache_read_input_tokens: Some(0),
                cache_creation_input_tokens: Some(8),
                reasoning_tokens: Some(10),
                thoughts_tokens: None,
                tool_input_tokens: Some(u64::MAX),
            })
        );
    }
}
