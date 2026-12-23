//! Model attempts belong to an active run. Streaming borrows the projected
//! history and a custom compactor may issue concurrent requests, so admission
//! must work through a shared borrow. The counter protects no other state.

use std::sync::atomic::{AtomicUsize, Ordering};

use crate::runtime::RuntimeError;

pub(crate) struct ModelRequests {
    limit: usize,
    issued: AtomicUsize,
}

impl ModelRequests {
    pub(super) fn new(limit: usize) -> Self {
        Self {
            limit,
            issued: AtomicUsize::new(0),
        }
    }

    pub(super) fn issued(&self) -> usize {
        self.issued.load(Ordering::Relaxed)
    }

    /// A non-consuming check for deciding whether to drain or wait.
    pub(super) fn check(&self) -> Result<(), RuntimeError> {
        if self.issued() >= self.limit {
            return Err(RuntimeError::ModelBudgetExceeded(self.limit));
        }
        Ok(())
    }

    /// The authority for every actual attempt, including failed attempts.
    //
    // `fetch_update` is `try_update` in releases newer than the minimum
    // supported Rust; see `crate::counter`.
    #[allow(deprecated)]
    pub(crate) fn reserve(&self) -> Result<(), RuntimeError> {
        self.issued
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                (count < self.limit).then(|| count + 1)
            })
            .map(|_| ())
            .map_err(|_| RuntimeError::ModelBudgetExceeded(self.limit))
    }
}

impl super::Agent {
    pub(super) fn model_requests(&self) -> &ModelRequests {
        &self
            .current_run
            .as_ref()
            .expect("only an active runner opens a model stream")
            .requests
    }
}
