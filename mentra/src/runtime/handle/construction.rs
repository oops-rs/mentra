use super::*;
use crate::background::BackgroundHookSink;
use crate::compaction::StandardCompactionEngine;
use crate::memory::MemoryEngine;

#[derive(Clone)]
struct RuntimeBackgroundHookSink {
    store: Arc<dyn RuntimeStore>,
    hooks: RuntimeHooks,
}

impl BackgroundHookSink for RuntimeBackgroundHookSink {
    fn task_started(
        &self,
        agent_id: &str,
        task_id: &str,
        command: &str,
        cwd: &Path,
    ) -> Result<(), RuntimeError> {
        self.hooks.emit_runtime(
            self.store.as_ref(),
            &RuntimeHookEvent::BackgroundTaskStarted {
                agent_id: agent_id.to_string(),
                task_id: task_id.to_string(),
                command: command.to_string(),
                cwd: cwd.to_path_buf(),
            },
        )
    }

    fn task_finished(
        &self,
        agent_id: &str,
        task_id: &str,
        status: &str,
    ) -> Result<(), RuntimeError> {
        self.hooks.emit_runtime(
            self.store.as_ref(),
            &RuntimeHookEvent::BackgroundTaskFinished {
                agent_id: agent_id.to_string(),
                task_id: task_id.to_string(),
                status: status.to_string(),
            },
        )
    }
}

fn background_tasks(
    store: &Arc<dyn RuntimeStore>,
    executor: &Arc<dyn RuntimeExecutor>,
    hooks: &RuntimeHooks,
) -> BackgroundTaskManager {
    let sink = RuntimeBackgroundHookSink {
        store: store.clone(),
        hooks: hooks.clone(),
    };
    BackgroundTaskManager::new(store.clone(), executor.clone(), Arc::new(sink))
}

impl RuntimeHandle {
    /// Assembles a handle around the default store, without opening it.
    ///
    /// The default persistent store is SQLite-backed when the `store-sqlite`
    /// feature is on (the default), and the file-backed store under the same
    /// default path policy when it is off.
    ///
    /// A builder may replace the store before it settles, so nothing here may
    /// touch the disk. The builder initializes only the final store.
    pub fn new(runtime_intrinsics_enabled: bool) -> Self {
        #[cfg(feature = "store-sqlite")]
        let store: Arc<dyn RuntimeStore> =
            Arc::new(crate::runtime::sqlite_store::SqliteRuntimeStore::default());
        #[cfg(not(feature = "store-sqlite"))]
        let store: Arc<dyn RuntimeStore> = Arc::new(crate::runtime::FileRuntimeStore::default());
        let executor: Arc<dyn RuntimeExecutor> = Arc::new(LocalRuntimeExecutor);
        let policy = Arc::new(RuntimePolicy::default());
        let hooks = RuntimeHooks::new().with_hook(AuditHook);
        let compaction: Arc<dyn crate::compaction::CompactionEngine> =
            Arc::new(StandardCompactionEngine);
        let memory = Arc::new(MemoryEngine::new(store.clone(), hooks.clone()));
        let mut tool_registry = ToolRegistry::default();
        if runtime_intrinsics_enabled {
            crate::runtime::intrinsic::register_tools(&mut tool_registry);
            tool_registry.register_builtin_tools(crate::tool::FileToolProfile::default());
        }
        Self {
            execution: ExecutionServices {
                executor: executor.clone(),
                policy,
                tool_authorizer: None,
                hooks: hooks.clone(),
                pre_hooks: PreExecutionHooks::new(),
                post_hooks: PostExecutionHooks::new(),
                execution_hooks: ExecutionHooks::new(),
            },
            persistence: PersistenceServices {
                store: store.clone(),
                memory,
                compaction,
            },
            collaboration: CollaborationServices {
                background_tasks: background_tasks(&store, &executor, &hooks),
                deferred: crate::agent::DeferredQueue::default(),
                team: TeamManager::new(store),
                teammate_host: TeammateHost::new().expect("teammate host"),
            },
            tooling: ToolingServices {
                tool_registry: Arc::new(RwLock::new(tool_registry)),
                skills: Arc::new(RwLock::new(SkillRegistry::default())),
                app_contexts: Arc::new(RwLock::new(HashMap::new())),
            },
            runtime_intrinsics_enabled,
            tool_audience: None,
            persisted_runtime_identifier: Arc::<str>::from("default"),
            lease: None,
            agent_contexts: Arc::new(RwLock::new(HashMap::new())),
            provider_registry: Arc::new(RwLock::new(ProviderRegistry::default())),
        }
    }

    /// Set up only services which capture this store and its event sink.
    /// A session gets its own hook bridge and per-agent execution contexts,
    /// while the runtime's tool registrations stay live across sessions.
    fn bind_session_services(&mut self) {
        let store = &self.persistence.store;
        let hooks = &self.execution.hooks;
        self.persistence.memory = Arc::new(MemoryEngine::new(store.clone(), hooks.clone()));
        self.collaboration.background_tasks =
            background_tasks(store, &self.execution.executor, hooks);
        self.agent_contexts = Arc::default();
    }

    pub fn rebind_store(&self, store: Arc<dyn RuntimeStore>) -> Self {
        let mut handle = self.clone();
        handle.lease = None;
        handle.collaboration.team = TeamManager::new(store.clone());
        handle.persistence.store = store;
        handle.bind_session_services();
        handle
    }

    pub fn with_executor(&self, executor: Arc<dyn RuntimeExecutor>) -> Self {
        let mut handle = self.clone();
        handle.collaboration.background_tasks =
            background_tasks(&self.persistence.store, &executor, &self.execution.hooks);
        handle.execution.executor = executor;
        handle
    }

    pub fn with_hooks(&self, hooks: RuntimeHooks) -> Self {
        let mut handle = self.clone();
        handle.execution.hooks = hooks;
        handle.bind_session_services();
        handle
    }

    pub fn with_runtime_identifier(&self, runtime_identifier: impl Into<Arc<str>>) -> Self {
        self.clone()
            .rebind_persisted_runtime_identifier(runtime_identifier)
    }

    pub fn with_policy(&self, policy: RuntimePolicy) -> Self {
        let mut handle = self.clone();
        handle.execution.policy = Arc::new(policy);
        handle
    }

    pub fn with_tool_authorizer(&self, authorizer: Arc<dyn ToolAuthorizer>) -> Self {
        let mut handle = self.clone();
        handle.execution.tool_authorizer = Some(authorizer);
        handle
    }

    pub fn with_compaction_engine(&self, engine: Arc<dyn CompactionEngine>) -> Self {
        let mut handle = self.clone();
        handle.persistence.compaction = engine;
        handle
    }

    pub fn with_pre_hooks(&self, hooks: PreExecutionHooks) -> Self {
        let mut handle = self.clone();
        handle.execution.pre_hooks = hooks;
        handle
    }

    pub fn with_post_hooks(&self, hooks: PostExecutionHooks) -> Self {
        let mut handle = self.clone();
        handle.execution.post_hooks = hooks;
        handle
    }

    pub fn with_execution_hooks(&self, hooks: ExecutionHooks) -> Self {
        let mut handle = self.clone();
        handle.execution.execution_hooks = hooks;
        handle
    }
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;

    use super::*;
    use crate::tool::{ToolDefinition, ToolExecutor, ToolSpec};

    struct NamedTool {
        description: &'static str,
    }

    impl ToolDefinition for NamedTool {
        fn descriptor(&self) -> ToolSpec {
            ToolSpec::builder("clone_race")
                .description(self.description)
                .build()
        }
    }

    #[async_trait]
    impl ToolExecutor for NamedTool {}

    #[test]
    fn policy_and_metadata_changes_reuse_store_services() {
        let root = RuntimeHandle::new(false);
        let adjusted = root
            .with_policy(RuntimePolicy::default())
            .with_pre_hooks(PreExecutionHooks::new())
            .with_post_hooks(PostExecutionHooks::new())
            .with_runtime_identifier("different");
        assert!(Arc::ptr_eq(
            &root.persistence.memory,
            &adjusted.persistence.memory
        ));
        assert!(Arc::ptr_eq(&root.agent_contexts, &adjusted.agent_contexts));
        let session = adjusted.with_hooks(RuntimeHooks::new());
        assert!(!Arc::ptr_eq(
            &adjusted.persistence.memory,
            &session.persistence.memory
        ));
        assert!(!Arc::ptr_eq(
            &adjusted.agent_contexts,
            &session.agent_contexts
        ));
        let new_store =
            adjusted.rebind_store(Arc::new(crate::runtime::VolatileRuntimeStore::new()));
        assert!(!Arc::ptr_eq(
            &adjusted.persistence.memory,
            &new_store.persistence.memory
        ));
    }

    #[test]
    fn derived_handles_share_live_tool_registration_and_removal() {
        let runtime = RuntimeHandle::new(false);
        let derived = runtime.with_hooks(runtime.hooks().clone());
        assert!(Arc::ptr_eq(
            &runtime.tooling.tool_registry,
            &derived.tooling.tool_registry
        ));
        assert!(Arc::ptr_eq(
            &runtime.tooling.skills,
            &derived.tooling.skills
        ));

        runtime.register_tool(NamedTool {
            description: "registered late",
        });
        assert_eq!(
            derived
                .get_tool_descriptor("clone_race")
                .expect("derived handle sees late registration")
                .provider
                .description
                .as_deref(),
            Some("registered late")
        );
        assert!(runtime.unregister_tool_by_name("clone_race"));
        assert!(derived.get_tool_descriptor("clone_race").is_none());
    }
}
