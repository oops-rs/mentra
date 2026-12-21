use crate::{
    agent::ModelRequests,
    provider::{
        CompactionRequest, CompactionResponse, Provider, ProviderCapabilities, Request, Response,
    },
    runtime::RuntimeError,
};

/// Borrowed model access for one compaction. Every call made through this
/// handle counts toward the active run's model budget, including native
/// compaction and local fallback. Engines cannot retain the session after
/// they return or bypass admission by opening a raw provider session.
#[derive(Clone, Copy)]
pub struct CompactionModel<'a> {
    provider: &'a dyn Provider,
    requests: Option<&'a ModelRequests>,
}

impl<'a> CompactionModel<'a> {
    /// Standalone compaction outside an agent run has no model request cap.
    pub fn new(provider: &'a dyn Provider) -> Self {
        Self {
            provider,
            requests: None,
        }
    }

    pub(crate) fn in_run(provider: &'a dyn Provider, requests: &'a ModelRequests) -> Self {
        Self {
            provider,
            requests: Some(requests),
        }
    }

    pub fn capabilities(&self) -> ProviderCapabilities {
        self.provider.capabilities()
    }

    fn reserve(&self) -> Result<(), RuntimeError> {
        if let Some(requests) = self.requests {
            requests.reserve()?;
        }
        Ok(())
    }

    /// Ask the model to summarize projected history.
    pub async fn send(&self, request: Request<'_>) -> Result<Response, RuntimeError> {
        self.reserve()?;
        self.provider
            .send(request)
            .await
            .map_err(RuntimeError::FailedToCompactHistory)
    }

    /// Use the provider's native compaction endpoint.
    pub async fn compact(
        &self,
        request: CompactionRequest<'_>,
    ) -> Result<CompactionResponse, RuntimeError> {
        self.reserve()?;
        self.provider
            .compact(request)
            .await
            .map_err(RuntimeError::FailedToCompactHistory)
    }
}
