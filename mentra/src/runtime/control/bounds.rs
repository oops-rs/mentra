use std::{
    future::Future,
    time::{Duration, SystemTime},
};

use crate::{
    error::RuntimeError,
    runtime::{CancellationToken, RunOptions},
};

/// Hard bounds on asynchronous work during a run. Provider calls, tools,
/// strategies and compaction use the same cancellation and deadline rules.
/// A graceful stop is observed separately at a consistent round boundary.
#[derive(Debug, Clone, Default)]
pub struct RunBounds {
    pub cancellation: Option<CancellationToken>,
    pub deadline: Option<SystemTime>,
}

impl RunBounds {
    pub fn from_run_options(options: &RunOptions) -> Self {
        Self {
            cancellation: options.cancellation.clone(),
            deadline: options.deadline,
        }
    }

    pub fn is_bounded(&self) -> bool {
        self.cancellation.is_some() || self.deadline.is_some()
    }

    pub fn check(&self) -> Result<(), RuntimeError> {
        check(self.cancellation.as_ref(), self.deadline)
    }

    /// Check bounds before polling and abandon pending work on cancellation
    /// or expiry. Dropping a future cannot undo external effects.
    pub async fn guard<F: Future>(&self, future: F) -> Result<F::Output, RuntimeError> {
        if !self.is_bounded() {
            return Ok(future.await);
        }
        self.check()?;
        tokio::select! {
            biased;
            output = future => Ok(output),
            () = CancellationToken::wait_for(self.cancellation.as_ref()) => Err(RuntimeError::Cancelled),
            () = wait_for_deadline(self.deadline) => Err(RuntimeError::DeadlineExceeded),
        }
    }

    pub(crate) async fn sleep(&self, duration: Duration) -> Result<(), RuntimeError> {
        self.guard(tokio::time::sleep(duration)).await
    }
}

pub(super) fn check(
    cancellation: Option<&CancellationToken>,
    deadline: Option<SystemTime>,
) -> Result<(), RuntimeError> {
    if cancellation.is_some_and(CancellationToken::is_cancelled) {
        return Err(RuntimeError::Cancelled);
    }
    if deadline.is_some_and(|time| SystemTime::now() >= time) {
        return Err(RuntimeError::DeadlineExceeded);
    }
    Ok(())
}

async fn wait_for_deadline(deadline: Option<SystemTime>) {
    let Some(deadline) = deadline else {
        return std::future::pending().await;
    };
    // SystemTime is a wall clock. If it moved back, wait for the remainder.
    while let Ok(remaining) = deadline.duration_since(SystemTime::now()) {
        if remaining.is_zero() {
            return;
        }
        tokio::time::sleep(remaining).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_bounds_bind_nothing() {
        let bounds = RunBounds::default();

        assert!(!bounds.is_bounded());
        assert!(bounds.check().is_ok());
    }

    #[test]
    fn run_bounds_carry_cancellation_and_deadline_but_not_a_graceful_stop() {
        let cancellation = CancellationToken::default();
        let stop = CancellationToken::default();
        let deadline = SystemTime::now() + Duration::from_secs(30);
        let options = RunOptions {
            cancellation: Some(cancellation.clone()),
            stop: Some(stop.clone()),
            deadline: Some(deadline),
            ..RunOptions::default()
        };

        let bounds = RunBounds::from_run_options(&options);

        assert_eq!(bounds.deadline, Some(deadline));
        assert!(bounds.check().is_ok());
        stop.cancel();
        assert!(
            bounds.check().is_ok(),
            "a graceful stop ends a run at a boundary; it does not abandon work in flight"
        );
        cancellation.cancel();
        assert!(matches!(bounds.check(), Err(RuntimeError::Cancelled)));
    }

    // Virtual time: the claim is "the guard gives up without waiting for the
    // work", and a wall-clock bound measures the test machine's load as much
    // as the code. Under `start_paused` the clock only advances when the
    // runtime is idle, so the elapsed value below is exactly what the guard's
    // own sleeps asked for.
    #[tokio::test(start_paused = true)]
    async fn a_guarded_future_is_abandoned_when_the_token_trips() {
        let cancellation = CancellationToken::default();
        let bounds = RunBounds {
            cancellation: Some(cancellation.clone()),
            deadline: None,
        };

        let canceller = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            cancellation.cancel();
        });
        let started = tokio::time::Instant::now();
        let guarded: Result<(), RuntimeError> = bounds.guard(std::future::pending()).await;
        canceller.await.expect("canceller task");

        assert!(matches!(guarded, Err(RuntimeError::Cancelled)));
        assert!(
            started.elapsed() < Duration::from_millis(100),
            "the guard wakes on cancellation"
        );
    }

    #[tokio::test]
    async fn a_guarded_future_is_never_polled_past_the_deadline() {
        let bounds = RunBounds {
            cancellation: None,
            deadline: Some(SystemTime::now() - Duration::from_secs(1)),
        };
        let mut polled = false;

        let guarded = bounds
            .guard(async {
                polled = true;
            })
            .await;

        assert!(matches!(guarded, Err(RuntimeError::DeadlineExceeded)));
        assert!(!polled, "an expired bound must not start the work");
    }

    #[tokio::test(start_paused = true)]
    async fn a_guarded_sleep_ends_early_on_cancellation() {
        let cancellation = CancellationToken::default();
        let bounds = RunBounds {
            cancellation: Some(cancellation.clone()),
            deadline: None,
        };
        cancellation.cancel();

        let started = tokio::time::Instant::now();
        let slept = bounds.sleep(Duration::from_secs(30)).await;

        assert!(matches!(slept, Err(RuntimeError::Cancelled)));
        assert_eq!(
            started.elapsed(),
            Duration::ZERO,
            "an already-cancelled sleep waits for nothing at all"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn one_signal_wakes_every_waiter_without_advancing_the_clock() {
        let token = CancellationToken::default();
        let bounds = RunBounds {
            cancellation: Some(token.clone()),
            deadline: None,
        };
        let start = tokio::time::Instant::now();
        let (first, second, ()) = tokio::join!(biased;
            bounds.guard(std::future::pending::<()>()),
            bounds.guard(std::future::pending::<()>()),
            async {tokio::task::yield_now().await;token.cancel();}
        );
        for outcome in [first, second, bounds.guard(async {}).await] {
            assert!(matches!(outcome, Err(RuntimeError::Cancelled)));
        }
        assert_eq!(start.elapsed(), Duration::ZERO);
    }
}
