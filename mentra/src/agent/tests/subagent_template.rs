//! `DisposableSubagentTemplate`'s builder: `with_tool_profile`, `with_model`,
//! `with_reasoning`, `with_system` and `with_max_rounds` each override one field of the parent clone, and
//! `spawn`/`Agent::spawn_subagent_from` must apply the same depth-guard,
//! hidden-tool, and subagent-system-prompt treatment regardless of which
//! fields were overridden.

use crate::{
    BuiltinProvider, ModelInfo,
    agent::ToolProfile,
    runtime::{Runtime, RuntimeError, RuntimeIntrinsicTool},
};

use super::support::{ScriptedProvider, model_info, text_stream};

#[tokio::test]
async fn narrowed_tool_profile_restricts_the_childs_roster_and_keeps_task_hidden() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let provider = ScriptedProvider::new(BuiltinProvider::Anthropic, vec![model.clone()], vec![]);
    let runtime = Runtime::empty_builder()
        .with_provider_instance(provider)
        .build()
        .expect("build runtime");
    let parent = runtime.spawn("parent", model).expect("spawn parent");

    // `task` is deliberately included in the allowlist to prove the
    // spawn-level hidden-tools set still wins over an overridden profile that
    // would otherwise allow it.
    let template = parent
        .disposable_subagent_template()
        .with_tool_profile(ToolProfile::only(["read", "grep", "task"]));
    let child = parent
        .spawn_subagent_from(template)
        .await
        .expect("spawn from an overridden template");

    assert!(
        child.can_use_tool("read"),
        "allowlisted tool must be usable"
    );
    assert!(
        child.can_use_tool("grep"),
        "allowlisted tool must be usable"
    );
    assert!(
        !child.can_use_tool("write"),
        "a tool outside the narrowed allowlist must be blocked"
    );
    assert!(
        !child.can_use_tool(&RuntimeIntrinsicTool::Task.to_string()),
        "task stays hidden from a subagent even when an overridden profile allows it"
    );
}

#[tokio::test]
async fn overridden_model_reaches_the_childs_config_and_routing() {
    let parent_model = model_info("parent-model", BuiltinProvider::Anthropic);
    let anthropic = ScriptedProvider::new(
        BuiltinProvider::Anthropic,
        vec![parent_model.clone()],
        vec![],
    );
    let anthropic_handle = anthropic.clone();

    let mut cheap_model = ModelInfo::new("cheap-model", BuiltinProvider::OpenAI);
    cheap_model.context_window = Some(4_096);
    let openai = ScriptedProvider::new(
        BuiltinProvider::OpenAI,
        vec![cheap_model.clone()],
        vec![text_stream(&cheap_model.id, "child done")],
    );
    let openai_handle = openai.clone();

    let runtime = Runtime::empty_builder()
        .with_provider_instance(anthropic)
        .with_provider_instance(openai)
        .build()
        .expect("build runtime");
    let parent = runtime.spawn("parent", parent_model).expect("spawn parent");

    let template = parent
        .disposable_subagent_template()
        .with_model(cheap_model.clone());
    let mut child = parent
        .spawn_subagent_from(template)
        .await
        .expect("spawn from an overridden template");

    assert_eq!(child.model(), cheap_model.id);
    assert_eq!(child.context_window(), cheap_model.context_window);

    // Prove the provider actually switched, not just the model id string: the
    // child's run must reach the OpenAI-kind provider, never the parent's.
    child
        .run(
            vec![crate::ContentBlock::text("go")],
            crate::runtime::RunOptions::default(),
        )
        .await
        .expect("child run succeeds on the overridden provider");

    assert_eq!(openai_handle.recorded_requests().await.len(), 1);
    assert_eq!(anthropic_handle.recorded_requests().await.len(), 0);
}

#[tokio::test]
async fn overridden_model_with_no_context_window_gets_the_runtime_listed_one() {
    // ModelInfo::new defaults context_window to None, so a hand-built
    // with_model override -- as opposed to one read back from
    // Runtime::list_models -- would otherwise silently degrade
    // window-relative compaction for the child, even though the runtime's
    // own listing knows the real number.
    let parent_model = model_info("parent-model", BuiltinProvider::Anthropic);
    let mut listed_cheap_model = ModelInfo::new("cheap-model", BuiltinProvider::Anthropic);
    listed_cheap_model.context_window = Some(8_192);
    let provider = ScriptedProvider::new(
        BuiltinProvider::Anthropic,
        vec![parent_model.clone(), listed_cheap_model],
        vec![],
    );
    let runtime = Runtime::empty_builder()
        .with_provider_instance(provider)
        .build()
        .expect("build runtime");
    let parent = runtime.spawn("parent", parent_model).expect("spawn parent");

    // The override itself carries no context_window.
    let hand_built_override = ModelInfo::new("cheap-model", BuiltinProvider::Anthropic);
    assert_eq!(hand_built_override.context_window, None);

    let template = parent
        .disposable_subagent_template()
        .with_model(hand_built_override);
    let child = parent
        .spawn_subagent_from(template)
        .await
        .expect("spawn from an overridden template");

    assert_eq!(child.context_window(), Some(8_192));
}

#[tokio::test]
async fn overridden_model_naming_an_unregistered_provider_fails_at_spawn() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let provider = ScriptedProvider::new(BuiltinProvider::Anthropic, vec![model.clone()], vec![]);
    let runtime = Runtime::empty_builder()
        .with_provider_instance(provider)
        .build()
        .expect("build runtime");
    let parent = runtime.spawn("parent", model).expect("spawn parent");

    let ghost_model = ModelInfo::new("ghost-model", BuiltinProvider::Gemini);
    let template = parent
        .disposable_subagent_template()
        .with_model(ghost_model);

    match parent.spawn_subagent_from(template).await {
        Err(RuntimeError::ProviderNotFound(_)) => {}
        Err(other) => panic!("unexpected error: {other}"),
        Ok(_) => panic!("no provider is registered for the overridden model"),
    }
}

#[tokio::test]
async fn overridden_system_still_carries_the_subagent_suffix() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let provider = ScriptedProvider::new(BuiltinProvider::Anthropic, vec![model.clone()], vec![]);
    let runtime = Runtime::empty_builder()
        .with_provider_instance(provider)
        .build()
        .expect("build runtime");
    let parent = runtime.spawn("parent", model).expect("spawn parent");

    // The parent has no system prompt of its own, so a plain
    // `spawn_subagent()` child's system prompt is exactly the standard
    // subagent suffix -- derived here rather than duplicating its text.
    let baseline = parent.spawn_subagent().expect("spawn baseline child");
    let suffix = baseline
        .config()
        .system
        .clone()
        .expect("a subagent always gets a system prompt");

    let template = parent
        .disposable_subagent_template()
        .with_system("You are a narrow triage worker.");
    let overridden = parent
        .spawn_subagent_from(template)
        .await
        .expect("spawn from an overridden template");

    assert_eq!(
        overridden.config().system.as_deref(),
        Some(format!("You are a narrow triage worker.\n\n{suffix}").as_str())
    );
}

#[tokio::test]
async fn overridden_max_rounds_reaches_the_child_and_nothing_else() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let provider = ScriptedProvider::new(BuiltinProvider::Anthropic, vec![model.clone()], vec![]);
    let runtime = Runtime::empty_builder()
        .with_provider_instance(provider)
        .build()
        .expect("build runtime");
    let parent = runtime.spawn("parent", model).expect("spawn parent");

    let baseline = parent.spawn_subagent().expect("spawn baseline child");
    assert_eq!(baseline.max_rounds(), Some(30));

    let raised = parent
        .spawn_subagent_from(parent.disposable_subagent_template().with_max_rounds(120))
        .await
        .expect("spawn from a template with more rounds");
    assert_eq!(raised.max_rounds(), Some(120));
    assert_eq!(
        serde_json::to_value(baseline.config()).expect("serialize config"),
        serde_json::to_value(raised.config()).expect("serialize config")
    );
    assert!(!raised.can_use_tool("task"));

    let zero = parent
        .spawn_subagent_from(parent.disposable_subagent_template().with_max_rounds(0))
        .await
        .expect("spawn from a template with zero rounds");
    assert_eq!(zero.max_rounds(), Some(1));
}

#[tokio::test]
async fn overridden_reasoning_reaches_the_childs_requests_and_nothing_else() {
    use crate::provider::{ReasoningEffort, ReasoningOptions};

    let model = model_info("model", BuiltinProvider::OpenAI);
    let provider = ScriptedProvider::new(
        BuiltinProvider::OpenAI,
        vec![model.clone()],
        vec![text_stream(&model.id, "child done")],
    );
    let provider_handle = provider.clone();
    let runtime = Runtime::empty_builder()
        .with_provider_instance(provider)
        .build()
        .expect("build runtime");

    let low = ReasoningOptions {
        effort: Some(ReasoningEffort::Low),
        summary: None,
    };
    let medium = ReasoningOptions {
        effort: Some(ReasoningEffort::Medium),
        summary: None,
    };
    let mut parent = runtime.spawn("parent", model).expect("spawn parent");
    parent
        .set_reasoning(Some(low.clone()))
        .expect("set parent reasoning");

    // Without the override the child inherits the parent's reasoning.
    let inherited = parent.spawn_subagent().expect("spawn baseline child");
    assert_eq!(inherited.reasoning(), Some(&low));

    let mut child = parent
        .spawn_subagent_from(
            parent
                .disposable_subagent_template()
                .with_reasoning(Some(medium.clone())),
        )
        .await
        .expect("spawn from a template with other reasoning");
    assert_eq!(child.reasoning(), Some(&medium));
    assert_eq!(parent.reasoning(), Some(&low));

    // Only the reasoning field differs from the inheriting child's config.
    let mut expected = serde_json::to_value(inherited.config()).expect("serialize config");
    expected["provider_request_options"]["reasoning"] =
        serde_json::to_value(&medium).expect("serialize reasoning");
    assert_eq!(
        serde_json::to_value(child.config()).expect("serialize config"),
        expected
    );
    assert!(!child.can_use_tool("task"));

    // The effort is what the child's turns are actually sent with.
    child
        .run(
            vec![crate::ContentBlock::text("go")],
            crate::runtime::RunOptions::default(),
        )
        .await
        .expect("child run succeeds");
    let requests = provider_handle.recorded_requests().await;
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].provider_request_options.reasoning, Some(medium));

    // None clears the child's reasoning rather than inheriting the parent's.
    let cleared = parent
        .spawn_subagent_from(parent.disposable_subagent_template().with_reasoning(None))
        .await
        .expect("spawn from a template with reasoning cleared");
    assert_eq!(cleared.reasoning(), None);
    assert_eq!(parent.reasoning(), Some(&low));
}

#[tokio::test]
async fn default_template_spawns_byte_identically_to_spawn_subagent() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let provider = ScriptedProvider::new(BuiltinProvider::Anthropic, vec![model.clone()], vec![]);
    let runtime = Runtime::empty_builder()
        .with_provider_instance(provider)
        .build()
        .expect("build runtime");
    let parent = runtime.spawn("parent", model).expect("spawn parent");

    let via_spawn_subagent = parent.spawn_subagent().expect("spawn via spawn_subagent");
    let via_template = parent
        .spawn_subagent_from(parent.disposable_subagent_template())
        .await
        .expect("spawn via an un-overridden template");

    assert_eq!(via_spawn_subagent.name(), via_template.name());
    assert_eq!(via_spawn_subagent.model(), via_template.model());
    assert_eq!(
        via_spawn_subagent.context_window(),
        via_template.context_window()
    );
    // AgentConfig has no PartialEq (it holds an f32 temperature, and its
    // default workspace/team/task dirs are per-call-unique under cfg(test)),
    // so compare its serialized shape instead -- AgentConfig is Serialize.
    assert_eq!(
        serde_json::to_value(via_spawn_subagent.config()).expect("serialize config"),
        serde_json::to_value(via_template.config()).expect("serialize config")
    );
    assert_eq!(via_spawn_subagent.max_rounds(), via_template.max_rounds());

    for tool in ["read", "grep", "write", "task"] {
        assert_eq!(
            via_spawn_subagent.can_use_tool(tool),
            via_template.can_use_tool(tool),
            "tool visibility diverged for {tool:?}"
        );
    }
}

#[tokio::test]
async fn spawn_subagent_from_refuses_a_template_from_a_different_agent() {
    // A template is a value with no lifetime tied to its source agent:
    // nothing but this check stops one agent's template from being handed to
    // a sibling agent on the same runtime, which would otherwise announce and
    // register a child that is actually wired to the other agent's name and
    // config.
    let model = model_info("model", BuiltinProvider::Anthropic);
    let provider = ScriptedProvider::new(BuiltinProvider::Anthropic, vec![model.clone()], vec![]);
    let runtime = Runtime::empty_builder()
        .with_provider_instance(provider)
        .build()
        .expect("build runtime");
    let agent_a = runtime
        .spawn("agent-a", model.clone())
        .expect("spawn agent a");
    let agent_b = runtime.spawn("agent-b", model).expect("spawn agent b");

    let template = agent_a.disposable_subagent_template();

    match agent_b.spawn_subagent_from(template).await {
        Err(RuntimeError::SubagentTemplateMismatch { .. }) => {}
        Err(other) => panic!("unexpected error: {other}"),
        Ok(_) => panic!("a template from agent_a must not spawn through agent_b"),
    }
}

#[tokio::test]
async fn spawn_subagent_from_refuses_a_template_from_a_different_runtime() {
    // Two runtimes can spawn agents with coincidentally-equal names (and, in
    // a resumed-agent scenario, even the same persisted id); the runtime
    // check is what still catches a template crossing between them.
    let model = model_info("model", BuiltinProvider::Anthropic);

    let provider_a = ScriptedProvider::new(BuiltinProvider::Anthropic, vec![model.clone()], vec![]);
    let runtime_a = Runtime::empty_builder()
        .with_provider_instance(provider_a)
        .build()
        .expect("build runtime a");
    let agent_a = runtime_a
        .spawn("agent", model.clone())
        .expect("spawn agent on runtime a");

    let provider_b = ScriptedProvider::new(BuiltinProvider::Anthropic, vec![model.clone()], vec![]);
    let runtime_b = Runtime::empty_builder()
        .with_provider_instance(provider_b)
        .build()
        .expect("build runtime b");
    let agent_b = runtime_b
        .spawn("agent", model)
        .expect("spawn agent on runtime b");

    let template = agent_a.disposable_subagent_template();

    match agent_b.spawn_subagent_from(template).await {
        Err(RuntimeError::SubagentTemplateMismatch { .. }) => {}
        Err(other) => panic!("unexpected error: {other}"),
        Ok(_) => panic!("a template from runtime_a must not spawn through runtime_b"),
    }
}
