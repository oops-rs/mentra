use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use tokio::{
    runtime::{Builder as RuntimeBuilder, Handle as TokioHandle, Runtime as TokioRuntime},
    sync::{Mutex as AsyncMutex, mpsc},
    task::{AbortHandle, JoinHandle},
};

use crate::{agent::Agent, error::RuntimeError, runtime::CancellationToken};

use super::{TeamManager, teammate_actor_loop};

#[derive(Clone)]
pub(crate) struct TeammateHost {
    backend: Arc<TeammateRuntimeBackend>,
}

enum TeammateRuntimeBackend {
    Current(TokioHandle),
    Dedicated(Mutex<Option<TokioRuntime>>),
}

pub(crate) struct TeammateActorHandle {
    pub(crate) wake_tx: mpsc::UnboundedSender<()>,
    pub(crate) cancellation: CancellationToken,
    pub(crate) abort: AbortHandle,
}

impl Drop for TeammateActorHandle {
    fn drop(&mut self) {
        self.cancellation.cancel();
        self.abort.abort();
    }
}

impl Drop for TeammateRuntimeBackend {
    fn drop(&mut self) {
        // A host built synchronously can have its last clone released by
        // an async worker, where a blocking Runtime drop would panic.
        if let Self::Dedicated(slot) = self
            && let Some(runtime) = slot.get_mut().unwrap_or_else(|e| e.into_inner()).take()
        {
            runtime.shutdown_background();
        }
    }
}

impl TeammateHost {
    pub(crate) fn new() -> Self {
        // Preserve the caller's runtime when one is present. A synchronous
        // embedder only pays for a dedicated pool on the first teammate.
        let backend = match TokioHandle::try_current() {
            Ok(handle) => TeammateRuntimeBackend::Current(handle),
            Err(_) => TeammateRuntimeBackend::Dedicated(Mutex::default()),
        };
        Self {
            backend: Arc::new(backend),
        }
    }

    pub(crate) fn spawn_teammate(
        &self,
        manager: TeamManager,
        team_dir: PathBuf,
        teammate_name: String,
        agent: Arc<AsyncMutex<Agent>>,
    ) -> Result<TeammateActorHandle, RuntimeError> {
        let (wake_tx, wake_rx) = mpsc::unbounded_channel();
        let cancellation = CancellationToken::default();
        let task = self.spawn_task(teammate_actor_loop(
            manager,
            team_dir,
            teammate_name,
            agent,
            wake_rx,
            cancellation.clone(),
        ))?;
        let abort = task.abort_handle();
        Ok(TeammateActorHandle {
            wake_tx,
            cancellation,
            abort,
        })
    }

    fn spawn_task(
        &self,
        future: impl std::future::Future<Output = ()> + Send + 'static,
    ) -> Result<JoinHandle<()>, RuntimeError> {
        let handle = match self.backend.as_ref() {
            TeammateRuntimeBackend::Current(handle) => handle.clone(),
            TeammateRuntimeBackend::Dedicated(slot) => {
                let mut locked = slot.lock().unwrap_or_else(|e| e.into_inner());
                let runtime = match &mut *locked {
                    Some(runtime) => runtime,
                    None => locked.insert(
                        RuntimeBuilder::new_multi_thread()
                            .worker_threads(2)
                            .enable_all()
                            .build()
                            .map_err(|error| {
                                RuntimeError::Store(format!(
                                    "Failed to create shared teammate runtime: {error}"
                                ))
                            })?,
                    ),
                };
                runtime.handle().clone()
            }
        };
        Ok(handle.spawn(future))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_an_unused_synchronous_builder_in_async_code_is_safe() {
        let builder = crate::Runtime::empty_builder();
        let executor = RuntimeBuilder::new_current_thread().build().unwrap();
        executor.block_on(async move {
            drop(builder);
        });
    }

    #[test]
    fn dedicated_pool_is_lazy_shared_and_safe_to_release_inside_async_code() {
        let host = TeammateHost::new();
        let TeammateRuntimeBackend::Dedicated(slot) = host.backend.as_ref() else {
            panic!("expected synchronous host")
        };
        assert!(slot.lock().unwrap().is_none());
        let other = host.clone();
        let task = host.spawn_task(async {}).unwrap();
        let current = slot.lock().unwrap().as_ref().unwrap().handle().id();
        let again = other.spawn_task(async {}).unwrap();
        assert_eq!(
            slot.lock().unwrap().as_ref().unwrap().handle().id(),
            current
        );
        let executor = RuntimeBuilder::new_current_thread().build().unwrap();
        executor.block_on(async move {
            task.await.unwrap();
            again.await.unwrap();
            drop((host, other));
        });
    }
}
