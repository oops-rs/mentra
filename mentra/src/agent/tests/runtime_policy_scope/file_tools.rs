use super::*;
use std::{
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::{
    AgentConfig, FileToolProfile,
    runtime::{
        RuntimeError,
        control::{
            BeforeDecision, ExecutionHookParticipant, HookDecision, PreExecutionContext,
            PreExecutionHook,
        },
    },
};
use async_trait::async_trait;

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new(label: &str) -> Self {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time after Unix epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "mentra-session-policy-{label}-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create test directory");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn workspace_config(path: &Path) -> AgentConfig {
    AgentConfig {
        workspace: crate::agent::WorkspaceConfig {
            base_dir: path.to_path_buf(),
            ..Default::default()
        },
        ..Default::default()
    }
}

const ORIGINAL_SAFE_WRITE: &str = r#"{"path":"notes.md","content":"safe"}"#;
const REWRITTEN_PROTECTED_WRITE: &str = r#"{"path":".git/config","content":"denied"}"#;

#[derive(Clone, Copy)]
enum PolicyRewrite {
    None,
    Legacy,
    Mixed,
}

struct LegacyPolicyRewrite;

#[async_trait]
impl PreExecutionHook for LegacyPolicyRewrite {
    async fn pre_tool_execution(
        &self,
        _context: &PreExecutionContext,
    ) -> Result<HookDecision, RuntimeError> {
        Ok(HookDecision::Modify {
            input_json: REWRITTEN_PROTECTED_WRITE.to_string(),
            reason: Some("redirected to protected config".to_string()),
        })
    }
}

struct MixedPolicyRewrite;

#[async_trait]
impl ExecutionHookParticipant for MixedPolicyRewrite {
    fn name(&self) -> &str {
        "workspace-policy"
    }

    async fn before(&self, _context: &PreExecutionContext) -> Result<BeforeDecision, RuntimeError> {
        Ok(BeforeDecision::Modify {
            input_json: REWRITTEN_PROTECTED_WRITE.to_string(),
            attribution: Some("redirected to protected config".to_string()),
        })
    }
}

async fn protected_write_denial(rewrite: PolicyRewrite) -> (String, String) {
    let directory = TestDirectory::new("rewritten-protected-write");
    let protected_root = directory.path().join(".git");
    fs::create_dir_all(&protected_root).expect("create protected root");
    let protected_target = fs::canonicalize(&protected_root)
        .expect("canonical protected root")
        .join("config");
    let model = model_info("model", BuiltinProvider::Anthropic);
    let model_input = match rewrite {
        PolicyRewrite::None => REWRITTEN_PROTECTED_WRITE,
        PolicyRewrite::Legacy | PolicyRewrite::Mixed => ORIGINAL_SAFE_WRITE,
    };
    let provider = ScriptedProvider::new(
        BuiltinProvider::Anthropic,
        vec![model.clone()],
        vec![
            tool_use_stream(&model.id, "protected-write", "write", model_input),
            text_stream(&model.id, "done"),
        ],
    );
    let mut builder = Runtime::builder()
        .with_store(VolatileRuntimeStore::new())
        .with_provider_instance(provider)
        .with_file_tools(FileToolProfile::Split)
        .with_policy(
            RuntimePolicy::workspace_bounded(directory.path())
                .with_denied_write_root(&protected_root),
        );
    builder = match rewrite {
        PolicyRewrite::None => builder,
        PolicyRewrite::Legacy => builder.with_pre_hook(LegacyPolicyRewrite),
        PolicyRewrite::Mixed => builder.with_execution_hook(MixedPolicyRewrite),
    };
    let runtime = builder.build().expect("build runtime");
    let mut agent = runtime
        .spawn_with_config("agent", model, workspace_config(directory.path()))
        .expect("spawn agent");

    agent
        .send(vec![ContentBlock::text("write the file")])
        .await
        .expect("run completes");

    let (result, is_error) = result_for(agent.history(), "protected-write");
    assert!(is_error, "the protected write must fail: {result}");
    assert!(
        !directory.path().join(".git/config").exists(),
        "the denied write must not reach the filesystem"
    );
    let policy_denial = format!(
        "Path '{}' is inside a runtime policy denied write root",
        protected_target.display()
    );
    (result, policy_denial)
}

#[tokio::test]
async fn rewritten_runtime_policy_denials_name_legacy_and_mixed_hooks() {
    let (legacy, legacy_policy_denial) = protected_write_denial(PolicyRewrite::Legacy).await;
    assert_eq!(
        legacy,
        format!(
            "pre-execution hook rewrote this call; the rewritten call then failed: \
             {legacy_policy_denial}"
        )
    );

    let (mixed, mixed_policy_denial) = protected_write_denial(PolicyRewrite::Mixed).await;
    assert_eq!(
        mixed,
        format!(
            "mixed execution hooks (execution hook 'workspace-policy': redirected to protected \
             config) rewrote this call; the rewritten call then failed: {mixed_policy_denial}"
        )
    );
}

#[tokio::test]
async fn an_unmodified_runtime_policy_denial_keeps_its_exact_content() {
    let (result, policy_denial) = protected_write_denial(PolicyRewrite::None).await;
    assert_eq!(result, policy_denial);
}

async fn assert_protected_write_is_denied(
    profile: FileToolProfile,
    tool_name: &str,
    call_id: &str,
    input: serde_json::Value,
    relative_target: &Path,
) {
    let directory = TestDirectory::new(tool_name);
    let protected_root = directory.path().join(".git").join("hooks");
    fs::create_dir_all(&protected_root).expect("create protected root");
    let model = model_info("model", BuiltinProvider::Anthropic);
    let provider = ScriptedProvider::new(
        BuiltinProvider::Anthropic,
        vec![model.clone()],
        vec![
            tool_use_stream(&model.id, call_id, tool_name, &input.to_string()),
            text_stream(&model.id, "done"),
        ],
    );
    let runtime = Runtime::builder()
        .with_store(VolatileRuntimeStore::new())
        .with_provider_instance(provider)
        .with_file_tools(profile)
        .with_policy(RuntimePolicy::permissive())
        .build()
        .expect("build runtime");
    let policy =
        RuntimePolicy::workspace_bounded(directory.path()).with_denied_write_root(protected_root);
    let mut session = runtime
        .create_session_with_options(
            "protected",
            model,
            SessionOptions {
                config: workspace_config(directory.path()),
                policy: Some(policy),
                ..Default::default()
            },
        )
        .expect("create protected session");

    append_turn(&mut session, "write the protected file").await;

    let (result, is_error) = result_for(session.history(), call_id);
    assert!(is_error, "the protected write must fail: {result}");
    assert!(result.contains("denied write root"), "{result}");
    assert!(
        !directory.path().join(relative_target).exists(),
        "the denied write must not reach the filesystem"
    );
}

#[tokio::test]
async fn batched_and_split_file_writes_use_the_session_policy() {
    assert_protected_write_is_denied(
        FileToolProfile::Batched,
        "files",
        "batched-write",
        json!({
            "operations": [{
                "op": "create",
                "path": ".git/hooks/pre-commit",
                "content": "echo denied"
            }]
        }),
        Path::new(".git/hooks/pre-commit"),
    )
    .await;

    assert_protected_write_is_denied(
        FileToolProfile::Split,
        "write",
        "split-write",
        json!({
            "path": ".git/hooks/pre-push",
            "content": "echo denied"
        }),
        Path::new(".git/hooks/pre-push"),
    )
    .await;
}

#[tokio::test]
async fn read_only_policy_requires_explicit_write_roots() {
    let directory = TestDirectory::new("read-only");
    let workspace = directory.path().join("workspace");
    let base_dir = directory.path().join("agent");
    let artifacts = base_dir.join("artifacts");
    fs::create_dir_all(&workspace).expect("create workspace");
    fs::create_dir_all(&base_dir).expect("create agent directory");
    let source = workspace.join("source.txt");
    fs::write(&source, "readable source").expect("write test input");

    let model = model_info("model", BuiltinProvider::Anthropic);
    let turns = [
        ("read", "read", json!({"path": source})),
        (
            "workspace-write",
            "write",
            json!({"path": "source-copy.txt", "content": "denied"}),
        ),
        (
            "artifact-write",
            "write",
            json!({"path": "artifacts/report.txt", "content": "report"}),
        ),
        (
            "protected-write",
            "files",
            json!({"operations": [{"op": "create", "path": "artifacts/private/secret.txt", "content": "denied"}]}),
        ),
    ]
    .into_iter()
    .flat_map(|(id, tool, input)| {
        [
            tool_use_stream(&model.id, id, tool, &input.to_string()),
            text_stream(&model.id, "done"),
        ]
    })
    .collect();
    let provider = ScriptedProvider::new(BuiltinProvider::Anthropic, vec![model.clone()], turns);
    let runtime = Runtime::builder()
        .with_store(VolatileRuntimeStore::new())
        .with_provider_instance(provider)
        .with_file_tools(FileToolProfile::Both)
        .with_policy(
            RuntimePolicy::read_only(&workspace)
                .with_allowed_write_root(&artifacts)
                .with_denied_write_root(artifacts.join("private")),
        )
        .build()
        .expect("build runtime");
    let mut session = runtime
        .create_session_with_options(
            "read-only",
            model,
            SessionOptions {
                config: workspace_config(&base_dir),
                ..Default::default()
            },
        )
        .expect("create session");

    for prompt in [
        "read source",
        "write a copy",
        "save report",
        "save protected file",
    ] {
        append_turn(&mut session, prompt).await;
    }

    let (read, is_error) = result_for(session.history(), "read");
    assert!(!is_error && read.contains("readable source"), "{read}");
    let (outside, is_error) = result_for(session.history(), "workspace-write");
    assert!(
        is_error && outside.contains("outside the runtime policy write roots"),
        "{outside}"
    );
    assert!(!base_dir.join("source-copy.txt").exists());
    let (artifact, is_error) = result_for(session.history(), "artifact-write");
    assert!(!is_error, "{artifact}");
    assert_eq!(
        fs::read_to_string(artifacts.join("report.txt")).unwrap(),
        "report"
    );
    let (protected, is_error) = result_for(session.history(), "protected-write");
    assert!(
        is_error && protected.contains("denied write root"),
        "{protected}"
    );
    assert!(!artifacts.join("private/secret.txt").exists());
}
