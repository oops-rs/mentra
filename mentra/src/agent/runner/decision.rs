//! Decisions at committed boundaries. Only the driver drains queues, awaits
//! a strategy, mutates the transcript or records why the run stopped.

use std::ops::ControlFlow;

use crate::{
    agent::{RoundBoundary, steering::Queued},
    runtime::{EarlyEnd, RuntimeError},
};

/// A graceful stop takes precedence over token exhaustion and both keep
/// completed work. Hard cancellation and deadlines are checked by the driver.
pub(super) fn admit(
    rounds: usize,
    limit: Option<usize>,
    stop: bool,
    tokens_spent: bool,
) -> Result<ControlFlow<EarlyEnd>, RuntimeError> {
    if stop {
        return Ok(ControlFlow::Break(EarlyEnd::StopRequested));
    }
    if tokens_spent {
        return Ok(ControlFlow::Break(EarlyEnd::TokenBudget));
    }
    if let Some(limit) = limit
        && rounds >= limit
    {
        return Err(RuntimeError::MaxRoundsExceeded(limit));
    }
    Ok(ControlFlow::Continue(()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Next {
    Steer,
    FollowUp,
    Consult,
    Request,
    Finish,
}

pub(super) fn next(
    boundary: RoundBoundary,
    queued: Queued,
    strategy: bool,
    deferred: bool,
) -> Next {
    use RoundBoundary::{AssistantMessageCommitted, ToolResultsCommitted};
    if queued.steer {
        Next::Steer
    } else if boundary == AssistantMessageCommitted && queued.follow_up {
        Next::FollowUp
    } else if strategy {
        Next::Consult
    } else if boundary == ToolResultsCommitted || deferred {
        Next::Request
    } else {
        Next::Finish
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graceful_bounds_win_over_a_last_round() {
        assert_eq!(
            admit(1, Some(1), true, true).unwrap(),
            ControlFlow::Break(EarlyEnd::StopRequested)
        );
        assert_eq!(
            admit(1, Some(1), false, true).unwrap(),
            ControlFlow::Break(EarlyEnd::TokenBudget)
        );
        assert!(matches!(
            admit(1, Some(1), false, false),
            Err(RuntimeError::MaxRoundsExceeded(1))
        ));
        assert!(admit(0, Some(1), false, false).unwrap().is_continue());
    }

    #[test]
    fn a_follow_up_waits_for_an_answer_and_steering_always_precedes_policy() {
        use RoundBoundary::{AssistantMessageCommitted as Answer, ToolResultsCommitted as Tools};
        let both = Queued {
            steer: true,
            follow_up: true,
        };
        let follow = Queued {
            steer: false,
            follow_up: true,
        };
        let empty = Queued {
            steer: false,
            follow_up: false,
        };
        for boundary in [Answer, Tools] {
            assert_eq!(next(boundary, both, true, true), Next::Steer);
            assert_eq!(next(boundary, empty, true, true), Next::Consult);
            assert_eq!(next(boundary, empty, false, true), Next::Request);
        }
        assert_eq!(next(Answer, follow, true, true), Next::FollowUp);
        assert_eq!(next(Tools, follow, true, true), Next::Consult);
        assert_eq!(next(Tools, follow, false, false), Next::Request);
        assert_eq!(next(Answer, empty, false, false), Next::Finish);
    }
}
