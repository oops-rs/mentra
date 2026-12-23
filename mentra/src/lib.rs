#![doc = include_str!("../README.md")]

mod counter;
mod default_paths;
#[cfg(any(feature = "mcp-client", feature = "a2a"))]
mod remote;
#[cfg(any(feature = "mcp-client", feature = "a2a"))]
pub use remote::secret::SecretString;

pub use mentra_provider as provider_core;

/// Agent2Agent (A2A) protocol client and tool bridge.
#[cfg(feature = "a2a")]
pub mod a2a;
/// Agent configuration, lifecycle, and event handling.
pub mod agent;
/// Optional OAuth helpers for provider authentication.
#[cfg(feature = "openai-oauth")]
pub mod auth;
/// Background task coordination types and services.
pub mod background;
/// Transcript compaction engine and related types.
pub mod compaction;
pub mod frontmatter;
/// Model Context Protocol (MCP) client and tool bridge.
#[cfg(feature = "mcp-client")]
pub mod mcp;
/// Media types for files crossing a boundary: sniffed, named, and viewable.
pub mod media;
/// Working-memory journal and long-term memory services.
pub mod memory;
/// Host-owned process hygiene for running other programs with explicit bounds.
pub mod process;
/// Provider integrations and transport-neutral request/response types.
pub mod provider;
/// Runtime orchestration, persistence, policies, and agent APIs.
pub mod runtime;
/// Session types, metadata, and event stream primitives.
pub mod session;
/// Team coordination types and collaboration services.
pub mod team;
/// Optional test helpers for deterministic scripted runtimes.
#[cfg(any(test, feature = "test-utils"))]
pub mod test;
/// Tool traits, metadata, and builtin tools.
pub mod tool;
/// Canonical runtime transcript primitives.
pub mod transcript;

pub use mentra_provider::{
    AnthropicRequestOptions, BuiltinProvider, ContentBlock, ContentBlockDelta, ContentBlockStart,
    GeminiRequestOptions, ImageSource, Message, ModelInfo, ModelSelector, OpenAIRequestOptions,
    ProviderCapabilities, ProviderCredentials, ProviderDefinition, ProviderDescriptor,
    ProviderError, ProviderEvent, ProviderEventStream, ProviderId, ProviderRequestOptions,
    ReasoningEffort, ReasoningFormat, ReasoningOptions, ReasoningProvenance, Request,
    ResponsesRequestOptions, ResponsesStateMode, ResponsesTransport, Role, TokenUsage, ToolChoice,
    ToolSearchMode, WireApi, collect_response_from_stream, provider_event_stream_from_response,
};

pub use provider::{Provider, ProviderRegistry, ProviderSessionScope};

pub use agent::{
    Agent, AgentConfig, AgentWaitFuture, AgentWaitHandle, Deferred, DeferredItem, FinalOutput,
    QueueMode, ReasoningChange, RoundAdjustment, RoundBoundary, RoundContext, RoundDecision,
    RoundStrategy, RoundToolResult, SkillProfile, SpawnedAgentStatus, SpawnedAgentSummary,
    SteeringHandle, TerminalOutputDecision, TerminalOutputReservation, TerminalOutputSpec,
    ToolResultPagingConfig, TurnAccounting, TurnId,
};
pub use background::{BackgroundNotification, BackgroundTaskStatus, BackgroundTaskSummary};
pub use compaction::{
    CompactionBounds, CompactionEngine, CompactionMode, CompactionModel, StandardCompactionEngine,
};
#[cfg(feature = "mcp-client")]
pub use mcp::{
    McpClientError, McpManager, McpServerConfig, McpServerStatus, McpServerSummary, McpSseClient,
    McpSseConfigError, McpSseError, McpSseLimits, McpSseServerConfig, McpStreamableHttpClient,
    McpStreamableHttpConfigError, McpStreamableHttpError, McpStreamableHttpLimits,
    McpStreamableHttpServerConfig,
};
#[cfg(feature = "store-sqlite")]
pub use runtime::HybridRuntimeStore;
pub use runtime::{
    AgentRecovery, AgentStore, AuditStore, FileRuntimeStore, LeaseStore, NewTask,
    PermissionRuleContext, PermissionRuleStore, RunStore, Runtime, RuntimeBuilder, RuntimePolicy,
    ShellValidationMode, SkillInfo, SkillLoadError, StoreReader, TaskBoard, TaskBoardError,
    TaskPatch, TaskStore, skill_root_key,
};
pub use session::{
    PermissionDecision, PermissionRuleAddress, RememberedRule, RuleKey, RuleStore, Session,
    SessionEvent, SessionEventReceiver, SessionId, SessionMetadata, SessionPermissionHandle,
    SessionStatus, SubagentHandle,
};
pub use team::{
    TeamMemberStatus, TeamMemberSummary, TeamMessage, TeamMessageKind, TeamProtocolRequestSummary,
    TeamProtocolStatus,
};
pub use tool::{AudienceToolRegistration, FileToolProfile, PreparedTool, ToolAudience};
pub use transcript::{
    AgentTranscript, BranchError, CompactionSummary, DelegationArtifact, DelegationEdge,
    DelegationKind, DelegationStatus, EntryId, TranscriptItem, TranscriptKind,
};

pub mod error {
    pub use crate::provider::ProviderError;
    pub use crate::runtime::{ErrorCategory, RuntimeError};
}
