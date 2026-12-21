mod decision;

use decision::Next;

use std::{borrow::Cow, collections::HashMap, ops::ControlFlow, time::Duration};

use crate::{
    ContentBlock, Message, Role,
    background::BackgroundNotification,
    compaction::CompactionBounds as RunBounds,
    error::RuntimeError,
    memory::journal::PendingTurnState,
    memory::{MemoryScope, MemorySearchRequest, build_search_query, recalled_memory_message},
    provider::Request,
    runtime::{RunOptions, RuntimeHookEvent, control::is_transient_provider_error},
    team::format_inbox,
    tool::{ToolCall, ToolRuntime},
    transcript::{DelegationArtifact, DelegationKind, DelegationStatus},
};

use super::{
    Agent, AgentEvent, AgentStatus, CompactionTrigger, PendingAssistantTurn,
    RequestToolResultElision,
    pending::InvalidToolUse,
    round_strategy::{
        ReasoningChange, RoundAdjustment, RoundBoundary, RoundContext, RoundDecision,
        RoundToolResult,
    },
};

const MEMORY_SEARCH_TIMEOUT: Duration = Duration::from_millis(250);

pub(super) struct TurnRunner<'a> {
    agent: &'a mut Agent,
    options: RunOptions,
    /// Transient transport-connection retries made so far, counted separately
    /// from `model_requests` (which includes them) and from the loop's `rounds`
    /// counter (which counts only completed logical rounds). See
    /// [`RoundContext::transport_retries`](crate::agent::RoundContext::transport_retries).
    transport_retries: usize,
    tool_runtime: ToolRuntime,
}

struct StreamedTurn {
    attempt: usize,
    pending: PendingAssistantTurn,
}

impl<'a> TurnRunner<'a> {
    pub(super) fn new(agent: &'a mut Agent, options: RunOptions) -> Self {
        let tool_runtime = ToolRuntime::new(agent);
        Self {
            agent,
            options,
            transport_retries: 0,
            tool_runtime,
        }
    }

    pub(super) async fn run(&mut self) -> Result<(), RuntimeError> {
        let mut rounds = 0;
        while self.admit_round(rounds)? {
            rounds += 1;
            self.agent.update_run_state("awaiting_model", None)?;
            let pending = self.receive_response().await?;
            if !pending.invalid_tool_uses().is_empty() {
                self.append_invalid_tool_input_feedback(pending.invalid_tool_uses())?;
                self.agent.note_round_without_task();
                self.agent.persist_agent_record()?;
                continue;
            }

            let calls = pending.ready_tool_calls()?;
            drop(pending);
            let (boundary, results) = if calls.is_empty() {
                (RoundBoundary::AssistantMessageCommitted, Vec::new())
            } else {
                let ControlFlow::Continue(results) = self.execute_tools(calls).await? else {
                    break;
                };
                (RoundBoundary::ToolResultsCommitted, results)
            };

            let proceed = self.advance(boundary, &results, rounds).await?;
            if boundary == RoundBoundary::AssistantMessageCommitted {
                self.agent.note_round_without_task();
                if proceed {
                    self.agent.persist_agent_record()?;
                }
            }
            if !proceed {
                break;
            }
        }
        Ok(())
    }

    /// Only a committed assistant response can emit usage and start tools.
    async fn receive_response(&mut self) -> Result<PendingAssistantTurn, RuntimeError> {
        let streamed = self.stream_turn().await?;
        if let Err(error) = self.commit_assistant_message(&streamed.pending) {
            self.emit_model_response_finished(
                streamed.attempt,
                false,
                Some(error.to_string()),
                None,
                None,
            )?;
            return Err(error);
        }
        let usage = streamed.pending.usage();
        self.emit_model_response_finished(
            streamed.attempt,
            true,
            None,
            streamed.pending.stop_reason().map(str::to_string),
            usage.cloned(),
        )?;

        if let Some(usage) = usage {
            self.agent.report_provider_usage(usage, Some(&self.options));
        }

        Ok(streamed.pending)
    }

    /// A terminal tool closes the round after all its results are durable.
    /// No steering or round policy may override it.
    async fn execute_tools(
        &mut self,
        tool_calls: Vec<ToolCall>,
    ) -> Result<ControlFlow<(), Vec<RoundToolResult>>, RuntimeError> {
        let call_names = self
            .options
            .round_strategy
            .as_ref()
            .map(|_| collect_tool_call_names(&tool_calls));

        let execution = self
            .tool_runtime
            .execute_calls(self.agent, &self.options, tool_calls)
            .await?;

        let tool_results = call_names
            .map(|names| summarize_tool_results(&execution.results, &names))
            .unwrap_or_default();

        let tool_result_message = Message {
            role: Role::User,
            content: execution.results,
        };
        if execution.details.is_empty() {
            self.agent.memory.append_message(tool_result_message)?;
        } else {
            self.agent
                .memory
                .append_message_with_details(tool_result_message, execution.details)?;
        }
        self.agent.sync_memory_snapshot();
        if execution.successful_task {
            self.agent.record_task_activity();
        } else {
            self.agent.note_round_without_task();
        }
        self.agent.persist_agent_record()?;
        Ok(if execution.end_turn {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(tool_results)
        })
    }

    /// Check before draining a queue or appending strategy input, as well as
    /// before starting a round. A graceful stop keeps the last answer intact.
    fn admit_round(&self, rounds: usize) -> Result<bool, RuntimeError> {
        self.options.check_limits()?;
        if let ControlFlow::Break(reason) = decision::admit(
            rounds,
            self.agent.max_rounds(),
            self.options.stop_requested(),
            self.options.token_budget_exceeded(),
        )? {
            self.options.record_early_end(reason);
            return Ok(false);
        }
        self.agent.model_requests().check()?;
        Ok(true)
    }

    /// Consult at most one strategy at either committed boundary. Take a
    /// fresh snapshot after awaiting it, since a deferred answer or input
    /// can arrive while the host decides.
    async fn advance(
        &mut self,
        boundary: RoundBoundary,
        results: &[RoundToolResult],
        rounds: usize,
    ) -> Result<bool, RuntimeError> {
        let mut strategy = self.options.round_strategy.clone();
        loop {
            let action = decision::next(
                boundary,
                self.agent.queued(),
                strategy.is_some(),
                boundary == RoundBoundary::AssistantMessageCommitted && self.agent.has_deferred(),
            );
            match action {
                Next::Finish => return Ok(false),
                Next::Request => return Ok(true),
                Next::Steer | Next::FollowUp => {
                    if !self.admit_round(rounds)? {
                        return Ok(false);
                    }
                    let content = if action == Next::Steer {
                        self.agent.drain_steer()
                    } else {
                        self.agent.drain_follow_up()
                    };
                    if let Some(content) = content {
                        self.inject_round_context(content)?;
                        return Ok(true);
                    }
                    // A concurrent clear won the race. Re-evaluate what remains.
                }
                Next::Consult => {
                    let policy = strategy
                        .take()
                        .expect("decision requires an available strategy");
                    let assistant = match boundary {
                        RoundBoundary::AssistantMessageCommitted => self
                            .agent
                            .last_message()
                            .filter(|m| m.role == Role::Assistant),
                        RoundBoundary::ToolResultsCommitted => None,
                    };
                    let context = RoundContext::new(
                        boundary,
                        assistant,
                        results,
                        rounds,
                        self.agent.model_requests().issued(),
                        self.transport_retries,
                    );
                    let decision = RunBounds::from_run_options(&self.options)
                        .guard(policy.on_round(context))
                        .await?;
                    self.options.check_limits()?;
                    match decision {
                        RoundDecision::Stop => return Ok(false),
                        RoundDecision::Continue(adjust) => self.apply_round_adjustment(adjust)?,
                        RoundDecision::Inject { content, adjust } => {
                            if !self.admit_round(rounds)? {
                                return Ok(false);
                            }
                            self.apply_round_adjustment(adjust)?;
                            self.inject_round_context(content)?;
                            return Ok(true);
                        }
                    }
                }
            }
        }
    }

    /// Applies a strategy-requested model/reasoning switch to subsequent rounds,
    /// reusing the live-config mechanics of [`Agent::set_model`] and
    /// [`Agent::set_reasoning`] (which `stream_turn` reads live on the next round).
    fn apply_round_adjustment(&mut self, adjustment: RoundAdjustment) -> Result<(), RuntimeError> {
        if let Some(model) = adjustment.model {
            self.agent.set_model(model)?;
        }
        match adjustment.reasoning {
            Some(ReasoningChange::Set(options)) => self.agent.set_reasoning(Some(options))?,
            Some(ReasoningChange::Clear) => self.agent.set_reasoning(None)?,
            None => {}
        }
        Ok(())
    }

    /// Appends strategy-supplied corrective context as a committed user turn,
    /// mirroring [`append_invalid_tool_input_feedback`](Self::append_invalid_tool_input_feedback)
    /// so the injection is part of the replayable transcript.
    fn inject_round_context(&mut self, content: Vec<ContentBlock>) -> Result<(), RuntimeError> {
        self.agent.memory.append_message(Message {
            role: Role::User,
            content,
        })?;
        self.agent.sync_memory_snapshot();
        Ok(())
    }

    /// Builds the request for this round and opens the model stream, retrying
    /// transient transport failures on the host's schedule.
    ///
    /// Separated from [`stream_turn`](Self::stream_turn) so the request — which
    /// borrows the agent to avoid copying the system prompt and metadata every
    /// round — is dropped before the caller may need to mutate the agent to
    /// recover.
    ///
    /// Returns the stream and the attempt number it was opened on.
    async fn open_model_stream(
        &mut self,
    ) -> Result<(crate::provider::ProviderEventStream, usize), RuntimeError> {
        let provider = self.agent.provider.clone();
        let tools = self.agent.tools();
        let projection = self.agent.projected_tool_result_history();
        let mut request_elision = projection.report.map(|report| RequestToolResultElision {
            agent_id: self.agent.id().to_string(),
            policy: report.policy,
            canonical_tool_result_content_bytes: report.canonical_tool_result_content_bytes,
            projected_tool_result_content_bytes: report.projected_tool_result_content_bytes,
            results: report.results,
        });
        let mut request_history = projection.messages;
        if let Some(recalled) = self.recalled_memory_message(&request_history).await {
            request_history.to_mut().push(recalled);
        }
        self.agent.inject_teammate_identity(&mut request_history);
        let provider_request_options = self.agent.runtime.request_defaults.resolve(
            provider.as_ref(),
            &self.agent.config.provider_request_options,
        )?;
        let request = Request {
            model: self.agent.model.as_str().into(),
            system: self.agent.effective_system_prompt(),
            // Keep the projection alive here so retries can clone the request
            // without cloning its messages, even when the projection is owned.
            messages: Cow::Borrowed(&request_history),
            tools: tools.as_ref().into(),
            tool_choice: self.agent.tool_choice(),
            temperature: self.agent.config.temperature,
            max_output_tokens: self.agent.config.max_output_tokens,
            metadata: Cow::Borrowed(&self.agent.config.metadata),
            provider_request_options,
        };
        let mut attempt = 0usize;
        let bounds = RunBounds::from_run_options(&self.options);
        let stream = loop {
            self.options.check_limits()?;
            self.agent.model_requests().reserve()?;
            attempt += 1;
            if attempt > 1 {
                self.transport_retries += 1;
            }
            self.agent
                .runtime
                .emit_hook(RuntimeHookEvent::ModelRequestStarted {
                    agent_id: self.agent.id().to_string(),
                    model: self.agent.model().to_string(),
                    attempt,
                })?;
            if attempt == 1
                && let Some(details) = request_elision.take()
            {
                self.agent
                    .emit_event(AgentEvent::RequestToolResultsElided { details });
            }
            match bounds.guard(provider.stream(request.clone())).await? {
                Ok(stream) => {
                    self.agent
                        .runtime
                        .emit_hook(RuntimeHookEvent::ModelRequestFinished {
                            agent_id: self.agent.id().to_string(),
                            model: self.agent.model().to_string(),
                            attempt,
                            success: true,
                            error: None,
                        })?;
                    break stream;
                }
                Err(error)
                    if attempt <= self.options.retry_budget
                        && is_transient_provider_error(&error) =>
                {
                    self.agent
                        .runtime
                        .emit_hook(RuntimeHookEvent::ModelRequestFinished {
                            agent_id: self.agent.id().to_string(),
                            model: self.agent.model().to_string(),
                            attempt,
                            success: false,
                            error: Some(error.to_string()),
                        })?;
                    self.agent.model_requests().check()?;
                    // The provider's own answer, when it gave one, beats a
                    // schedule that cannot know how long the window is. See
                    // `ProviderRetry::delay_for` for which of the two wins.
                    let delay = self
                        .options
                        .provider_retry
                        .delay_for(attempt, error.retry_after());
                    self.agent.emit_event(AgentEvent::RetryAttempt {
                        agent_id: self.agent.id().to_string(),
                        error_message: error.to_string(),
                        attempt: attempt as u32,
                        max_attempts: self.options.retry_budget as u32,
                        next_delay_ms: delay.as_millis() as u64,
                    });
                    bounds.sleep(delay).await?;
                    continue;
                }
                Err(error) => {
                    self.agent
                        .runtime
                        .emit_hook(RuntimeHookEvent::ModelRequestFinished {
                            agent_id: self.agent.id().to_string(),
                            model: self.agent.model().to_string(),
                            attempt,
                            success: false,
                            error: Some(error.to_string()),
                        })?;
                    return Err(RuntimeError::FailedToStreamResponse(error));
                }
            }
        };

        Ok((stream, attempt))
    }

    async fn stream_turn(&mut self) -> Result<StreamedTurn, RuntimeError> {
        self.agent.inject_team_inbox()?;
        self.agent.inject_background_notifications()?;
        self.agent.apply_deferred()?;
        self.agent.set_status(AgentStatus::AwaitingModel);
        self.agent.refresh_tasks_from_disk()?;
        // The compaction about to happen is part of this turn, so it runs
        // under this turn's bounds: a cancel mid-summarization ends the run
        // instead of waiting for the summarizer.
        let compaction_bounds = RunBounds::from_run_options(&self.options);
        self.agent
            .auto_compact_if_needed(&compaction_bounds, Some(&self.options))
            .await?;
        let (mut stream, attempt) = match self.open_model_stream().await {
            Ok(opened) => opened,
            // The estimate said the request fit and the provider says it did
            // not. An estimate is all a runtime has before sending, so being
            // wrong here is expected rather than exceptional: compact on the
            // provider's word and send once more. Only once — a second
            // overflow after compacting is not something more compacting
            // fixes.
            Err(RuntimeError::FailedToStreamResponse(error))
                if error.is_context_length_exceeded() =>
            {
                // With only a protected tail there is no shorter context to
                // send. Preserve the provider's refusal without a duplicate call.
                let Some(_) = self
                    .agent
                    .compact_history(
                        CompactionTrigger::Auto,
                        None,
                        &compaction_bounds,
                        Some(&self.options),
                    )
                    .await?
                else {
                    return Err(RuntimeError::FailedToStreamResponse(error));
                };
                self.open_model_stream().await?
            }
            Err(error) => return Err(error),
        };

        let mut pending = PendingAssistantTurn::default();
        self.agent.set_status(AgentStatus::Streaming);
        self.agent
            .memory
            .update_pending_turn(Self::pending_state(&pending))?;
        self.agent.sync_memory_snapshot();

        loop {
            let event = compaction_bounds
                .guard(stream.recv())
                .await
                .and_then(|event| {
                    if event.is_some() {
                        self.options.check_limits()?;
                    }
                    Ok(event)
                });
            let event = match event {
                Ok(Some(event)) => event,
                Ok(None) => break,
                Err(error) => {
                    self.emit_model_response_finished(
                        attempt,
                        false,
                        Some(error.to_string()),
                        None,
                        None,
                    )?;
                    return Err(error);
                }
            };
            let event = match event {
                Ok(event) => event,
                Err(error) => {
                    let runtime_error = RuntimeError::FailedToStreamResponse(error);
                    let error_message = runtime_error.to_string();
                    self.emit_model_response_finished(
                        attempt,
                        false,
                        Some(error_message),
                        None,
                        None,
                    )?;
                    return Err(runtime_error);
                }
            };
            let derived_events = match pending.apply(event) {
                Ok(derived_events) => derived_events,
                Err(error) => {
                    self.emit_model_response_finished(
                        attempt,
                        false,
                        Some(error.to_string()),
                        None,
                        None,
                    )?;
                    return Err(error);
                }
            };
            self.agent
                .memory
                .update_pending_turn(Self::pending_state(&pending))?;
            self.agent.sync_memory_snapshot();

            for event in derived_events {
                self.agent.emit_event(event);
            }
        }

        Ok(StreamedTurn { attempt, pending })
    }

    fn commit_assistant_message(
        &mut self,
        pending: &PendingAssistantTurn,
    ) -> Result<(), RuntimeError> {
        let assistant_message = pending.to_message()?;
        self.agent
            .memory
            .commit_assistant_message(assistant_message.clone(), pending.usage())?;
        self.agent.sync_memory_snapshot();
        if assistant_message.content.is_empty() {
            return Ok(());
        }
        self.agent
            .emit_event(AgentEvent::AssistantMessageCommitted {
                message: assistant_message,
            });
        Ok(())
    }

    fn append_invalid_tool_input_feedback(
        &mut self,
        invalid_tool_uses: &[InvalidToolUse],
    ) -> Result<(), RuntimeError> {
        self.agent
            .memory
            .append_message(Message::user(ContentBlock::text(
                format_invalid_tool_input_feedback(invalid_tool_uses),
            )))?;
        self.agent.sync_memory_snapshot();
        Ok(())
    }

    fn pending_state(pending: &PendingAssistantTurn) -> PendingTurnState {
        PendingTurnState::new(
            pending.current_text().to_string(),
            pending.pending_tool_use_summaries(),
        )
    }

    fn emit_model_response_finished(
        &self,
        attempt: usize,
        success: bool,
        error: Option<String>,
        stop_reason: Option<String>,
        usage: Option<crate::provider::TokenUsage>,
    ) -> Result<(), RuntimeError> {
        self.agent
            .runtime
            .emit_hook(RuntimeHookEvent::ModelResponseFinished {
                agent_id: self.agent.id().to_string(),
                model: self.agent.model().to_string(),
                attempt,
                success,
                error,
                stop_reason,
                usage,
            })
    }

    async fn recalled_memory_message(&self, request_history: &[Message]) -> Option<Message> {
        if !self.agent.config().memory.auto_recall_enabled {
            return None;
        }
        let query = build_search_query(request_history, self.agent.tasks());
        if query.trim().is_empty() {
            return None;
        }

        let memory = self.agent.runtime.memory_engine();
        let search = memory.search_in_scope(
            MemorySearchRequest {
                agent_id: self.agent.id().to_string(),
                query,
                limit: self.agent.config().memory.auto_recall_limit,
                char_budget: Some(self.agent.config().memory.auto_recall_char_budget),
            },
            MemoryScope::on_path(self.agent.transcript()),
        );
        let hits = match tokio::time::timeout(MEMORY_SEARCH_TIMEOUT, search).await {
            Ok(Ok(hits)) => hits,
            Ok(Err(_error)) => return None,
            Err(_) => {
                let _ = self
                    .agent
                    .runtime
                    .emit_hook(RuntimeHookEvent::MemorySearchFinished {
                        agent_id: self.agent.id().to_string(),
                        success: false,
                        result_count: 0,
                        error: Some("memory search timed out".to_string()),
                    });
                return None;
            }
        };
        recalled_memory_message(&hits, self.agent.config().memory.auto_recall_char_budget)
    }
}

/// Builds a `tool_use_id -> tool_name` map from the round's tool calls so a
/// committed tool result (which carries only `tool_use_id`) can be summarized
/// with its originating tool name for a [`super::RoundStrategy`].
fn collect_tool_call_names(calls: &[ToolCall]) -> HashMap<String, String> {
    calls
        .iter()
        .map(|call| (call.id.clone(), call.name.clone()))
        .collect()
}

/// Summarizes committed tool-result blocks into provider-neutral
/// [`RoundToolResult`]s for a [`super::RoundStrategy`], correlating each result with its
/// originating tool name via `names`.
fn summarize_tool_results(
    results: &[ContentBlock],
    names: &HashMap<String, String>,
) -> Vec<RoundToolResult> {
    results
        .iter()
        .filter_map(|block| match block {
            ContentBlock::ToolResult {
                tool_use_id,
                is_error,
                ..
            } => Some(RoundToolResult {
                tool_use_id: tool_use_id.clone(),
                tool_name: names.get(tool_use_id).cloned().unwrap_or_default(),
                is_error: *is_error,
            }),
            _ => None,
        })
        .collect()
}

fn format_invalid_tool_input_feedback(invalid_tool_uses: &[InvalidToolUse]) -> String {
    let mut feedback = String::from(
        "One or more tool calls could not be executed because their JSON arguments were invalid. \
Please retry with valid JSON that matches the tool schema exactly.\n\n",
    );

    for invalid in invalid_tool_uses {
        feedback.push_str(&format!(
            "Tool '{}' ({}) failed to parse: {}.\nRaw arguments (truncated): {}\n\n",
            invalid.name,
            invalid.id,
            invalid.error,
            truncate_tool_input(&invalid.input_json, 240)
        ));
    }

    feedback.truncate(feedback.trim_end().len());
    feedback
}

fn truncate_tool_input(input: &str, max_chars: usize) -> String {
    let mut truncated = input.chars().take(max_chars).collect::<String>();
    if input.chars().count() > max_chars {
        truncated.push_str("...");
    }
    truncated
}

impl Agent {
    pub(super) fn inject_team_inbox(&mut self) -> Result<(), RuntimeError> {
        let messages = self
            .runtime
            .read_team_inbox(self.config.team.team_dir.as_path(), &self.name)?;
        if messages.is_empty() {
            return Ok(());
        }

        self.inflight_team_messages.extend(messages.iter().cloned());
        for message in &messages {
            let content = format_inbox(std::slice::from_ref(message));
            self.record_delegation_request(
                content,
                DelegationArtifact {
                    kind: DelegationKind::Teammate,
                    agent_id: message.sender.clone(),
                    agent_name: message.sender.clone(),
                    role: Some("teammate".to_string()),
                    status: DelegationStatus::Requested,
                    task_summary: message.content.clone(),
                    result_summary: None,
                    artifacts: Vec::new(),
                },
                None,
            )?;
        }
        self.sync_memory_snapshot();
        Ok(())
    }

    pub(super) fn clear_inflight_team_messages(&mut self) {
        let _ = self
            .runtime
            .acknowledge_team_messages(self.config.team.team_dir.as_path(), &self.name);
        self.inflight_team_messages.clear();
    }

    pub(super) fn requeue_inflight_team_messages(&mut self) -> Result<(), RuntimeError> {
        self.inflight_team_messages.clear();
        self.runtime
            .requeue_team_messages(self.config.team.team_dir.as_path(), &self.name)
    }

    pub(super) fn inject_background_notifications(&mut self) -> Result<(), RuntimeError> {
        let notifications = self.runtime.drain_background_notifications(&self.id);
        if notifications.is_empty() {
            return Ok(());
        }

        self.inflight_background_notifications
            .extend(notifications.iter().cloned());
        self.record_canonical_context(format_background_results(&notifications))?;
        self.sync_memory_snapshot();
        Ok(())
    }

    pub(super) fn clear_inflight_background_notifications(&mut self) {
        self.runtime.acknowledge_background_notifications(&self.id);
        self.inflight_background_notifications.clear();
    }

    pub(super) fn requeue_inflight_background_notifications(&mut self) {
        let notifications = std::mem::take(&mut self.inflight_background_notifications);
        self.runtime
            .requeue_background_notifications(&self.id, notifications);
    }
}

fn format_background_results(notifications: &[BackgroundNotification]) -> String {
    let lines = notifications
        .iter()
        .map(|notification| {
            format!(
                "[bg:{}] status={} command=\"{}\" output=\"{}\"",
                notification.task_id,
                notification.status,
                escape_background_field(&notification.command),
                escape_background_field(&notification.output_preview),
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    format!("<background-results>\n{lines}\n</background-results>")
}

fn escape_background_field(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}
