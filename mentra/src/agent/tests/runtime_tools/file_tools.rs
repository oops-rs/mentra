use super::*;
use crate::FileToolProfile;
#[cfg(unix)]
use tokio::time::timeout;

#[tokio::test]
async fn files_tool_reads_numbered_lines() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let provider = ScriptedProvider::new(
        BuiltinProvider::Anthropic,
        vec![model.clone()],
        vec![
            tool_use_stream(
                &model.id,
                "files-read",
                "files",
                r#"{"operations":[{"op":"read","path":"note.txt","offset":2,"limit":1}]}"#,
            ),
            text_stream(&model.id, "done"),
        ],
    );

    let repo_dir = temp_team_dir("files-read");
    fs::write(repo_dir.join("note.txt"), "alpha\nbeta\ngamma\n").expect("write note");
    let runtime = Runtime::builder()
        .with_provider_instance(provider)
        .build()
        .expect("build runtime");
    let mut agent = runtime
        .spawn_with_config(
            "agent",
            model,
            AgentConfig {
                workspace: workspace_config(&repo_dir),
                ..Default::default()
            },
        )
        .expect("spawn agent");

    agent
        .send(vec![ContentBlock::Text {
            text: "read the second line".to_string(),
        }])
        .await
        .expect("send");

    assert_eq!(
        agent.history()[2],
        Message::user(ContentBlock::ToolResult {
            tool_use_id: "files-read".to_string(),
            content: "read note.txt\nL2: beta".into(),
            is_error: false,
        })
    );
}

#[tokio::test]
async fn files_tool_shows_an_image_it_reads() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let provider = ScriptedProvider::new(
        BuiltinProvider::Anthropic,
        vec![model.clone()],
        vec![
            tool_use_stream(
                &model.id,
                "files-read",
                "files",
                r#"{"operations":[{"op":"read","path":"shot.png"}]}"#,
            ),
            text_stream(&model.id, "done"),
        ],
    );

    let repo_dir = temp_team_dir("files-read-image");
    let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    fs::write(repo_dir.join("shot.png"), &png).expect("write image");
    let runtime = Runtime::builder()
        .with_provider_instance(provider)
        .build()
        .expect("build runtime");
    let mut agent = runtime
        .spawn_with_config(
            "agent",
            model,
            AgentConfig {
                workspace: workspace_config(&repo_dir),
                ..Default::default()
            },
        )
        .expect("spawn agent");

    agent
        .send(vec![ContentBlock::text("look at the screenshot")])
        .await
        .expect("send");

    assert_eq!(
        agent.history()[2],
        Message {
            role: Role::User,
            content: vec![
                ContentBlock::ToolResult {
                    tool_use_id: "files-read".to_string(),
                    content: format!(
                        "read shot.png\nan image (image/png, {} bytes), shown after this result",
                        png.len()
                    )
                    .into(),
                    is_error: false,
                },
                ContentBlock::Image {
                    source: crate::ImageSource::bytes("image/png", png),
                },
            ],
        }
    );
}

#[tokio::test]
async fn oversized_files_read_is_truncated_by_runtime_policy() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let provider = ScriptedProvider::new(
        BuiltinProvider::Anthropic,
        vec![model.clone()],
        vec![
            tool_use_stream(
                &model.id,
                "files-read-truncated",
                "files",
                r#"{"operations":[{"op":"read","path":"note.txt"}]}"#,
            ),
            text_stream(&model.id, "done"),
        ],
    );

    let repo_dir = temp_team_dir("files-read-truncated");
    fs::write(repo_dir.join("note.txt"), "alpha\nbeta\ngamma\n").expect("write note");
    let runtime = Runtime::builder()
        .with_provider_instance(provider)
        .with_policy(
            RuntimePolicy::default()
                .with_max_tool_result_bytes(usize::MAX)
                .with_max_tool_result_lines(2)
                .spill_full_tool_output(false),
        )
        .build()
        .expect("build runtime");
    let mut agent = runtime
        .spawn_with_config(
            "agent",
            model,
            AgentConfig {
                workspace: workspace_config(&repo_dir),
                ..Default::default()
            },
        )
        .expect("spawn agent");

    agent
        .send(vec![ContentBlock::Text {
            text: "read the note".to_string(),
        }])
        .await
        .expect("send");

    let content = match &agent.history()[2] {
        Message {
            role: Role::User,
            content,
        } => match content.first().expect("tool result") {
            ContentBlock::ToolResult {
                content, is_error, ..
            } => {
                assert!(!is_error);
                content.to_display_string()
            }
            other => panic!("unexpected content block: {other:?}"),
        },
        other => panic!("expected tool result message, got {other:?}"),
    };

    fs::remove_dir_all(&repo_dir).expect("remove files-read workspace");
    assert_eq!(
        content,
        "read note.txt\nL1: alpha\n[truncated: showing 2 of 4 lines; full output was not saved because spill-to-file is disabled by runtime policy]"
    );
}

#[tokio::test]
async fn files_tool_can_stage_create_then_read_in_one_call() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let provider = ScriptedProvider::new(
        BuiltinProvider::Anthropic,
        vec![model.clone()],
        vec![
            tool_use_stream(
                &model.id,
                "files-create-read",
                "files",
                r#"{"operations":[{"op":"create","path":"draft.txt","content":"hello"},{"op":"read","path":"draft.txt"}]}"#,
            ),
            text_stream(&model.id, "done"),
        ],
    );

    let repo_dir = temp_team_dir("files-create-read");
    let runtime = Runtime::builder()
        .with_provider_instance(provider)
        .build()
        .expect("build runtime");
    let mut agent = runtime
        .spawn_with_config(
            "agent",
            model,
            AgentConfig {
                workspace: workspace_config(&repo_dir),
                ..Default::default()
            },
        )
        .expect("spawn agent");

    agent
        .send(vec![ContentBlock::Text {
            text: "create a draft and read it back".to_string(),
        }])
        .await
        .expect("send");

    let content = match &agent.history()[2] {
        Message {
            role: Role::User,
            content,
        } => content.first().expect("tool result"),
        _ => panic!("expected tool result"),
    };
    match content {
        ContentBlock::ToolResult {
            tool_use_id,
            content,
            is_error,
        } => {
            assert_eq!(tool_use_id, "files-create-read");
            assert!(!is_error);
            assert!(content.contains("create draft.txt"));
            assert!(content.contains("read draft.txt"));
            assert!(content.contains("L1: hello"));
        }
        other => panic!("unexpected content block: {other:?}"),
    }
    assert_eq!(
        fs::read_to_string(repo_dir.join("draft.txt")).expect("read draft"),
        "hello"
    );
}

#[tokio::test]
async fn files_tool_can_update_existing_files() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let provider = ScriptedProvider::new(
        BuiltinProvider::Anthropic,
        vec![model.clone()],
        vec![
            tool_use_stream(
                &model.id,
                "files-set-read",
                "files",
                r#"{"operations":[{"op":"set","path":"note.txt","content":"updated\n"},{"op":"read","path":"note.txt"}]}"#,
            ),
            text_stream(&model.id, "done"),
        ],
    );

    let repo_dir = temp_team_dir("files-set-read");
    fs::write(repo_dir.join("note.txt"), "original\n").expect("write note");
    let runtime = Runtime::builder()
        .with_provider_instance(provider)
        .build()
        .expect("build runtime");
    let mut agent = runtime
        .spawn_with_config(
            "agent",
            model,
            AgentConfig {
                workspace: workspace_config(&repo_dir),
                ..Default::default()
            },
        )
        .expect("spawn agent");

    agent
        .send(vec![ContentBlock::Text {
            text: "update the note and read it back".to_string(),
        }])
        .await
        .expect("send");

    let content = match &agent.history()[2] {
        Message {
            role: Role::User,
            content,
        } => content.first().expect("tool result"),
        _ => panic!("expected tool result"),
    };
    match content {
        ContentBlock::ToolResult {
            tool_use_id,
            content,
            is_error,
        } => {
            assert_eq!(tool_use_id, "files-set-read");
            assert!(!is_error);
            assert!(content.contains("set note.txt"));
            assert!(content.contains("L1: updated"));
        }
        other => panic!("unexpected content block: {other:?}"),
    }
    assert_eq!(
        fs::read_to_string(repo_dir.join("note.txt")).expect("read note"),
        "updated\n"
    );
}

#[tokio::test]
async fn files_tool_lists_and_searches_with_staged_state() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let provider = ScriptedProvider::new(
        BuiltinProvider::Anthropic,
        vec![model.clone()],
        vec![
            tool_use_stream(
                &model.id,
                "files-list-search",
                "files",
                r#"{"operations":[{"op":"create","path":"src/new.txt","content":"beta\ncreated\n"},{"op":"list","path":".","depth":2,"limit":10},{"op":"search","path":".","pattern":"beta","limit":10}]}"#,
            ),
            text_stream(&model.id, "done"),
        ],
    );

    let repo_dir = temp_team_dir("files-list-search");
    fs::create_dir_all(repo_dir.join("src")).expect("create src");
    fs::write(repo_dir.join("note.txt"), "alpha\nbeta\n").expect("write note");
    let runtime = Runtime::builder()
        .with_provider_instance(provider)
        .build()
        .expect("build runtime");
    let mut agent = runtime
        .spawn_with_config(
            "agent",
            model,
            AgentConfig {
                workspace: workspace_config(&repo_dir),
                ..Default::default()
            },
        )
        .expect("spawn agent");

    agent
        .send(vec![ContentBlock::Text {
            text: "create a file, then list and search".to_string(),
        }])
        .await
        .expect("send");

    let tool_output = match &agent.history()[2] {
        Message {
            role: Role::User,
            content,
        } => match content.first().expect("tool result") {
            ContentBlock::ToolResult { content, .. } => content.clone(),
            other => panic!("unexpected content block: {other:?}"),
        },
        _ => panic!("expected tool result"),
    };
    assert!(tool_output.contains("create src/new.txt"));
    assert!(tool_output.contains("[file] note.txt"));
    assert!(tool_output.contains("[dir] src"));
    assert!(tool_output.contains("[file] src/new.txt"));
    assert!(tool_output.contains("note.txt:2: beta"));
    assert!(tool_output.contains("src/new.txt:1: beta"));
}

#[tokio::test]
async fn files_tool_aborts_without_partial_mutation_on_validation_error() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let provider = ScriptedProvider::new(
        BuiltinProvider::Anthropic,
        vec![model.clone()],
        vec![
            tool_use_stream(
                &model.id,
                "files-fail",
                "files",
                r#"{"operations":[{"op":"create","path":"draft.txt","content":"hello"},{"op":"replace","path":"draft.txt","old":"missing","new":"present"}]}"#,
            ),
            text_stream(&model.id, "handled"),
        ],
    );

    let repo_dir = temp_team_dir("files-no-partial");
    let runtime = Runtime::builder()
        .with_provider_instance(provider)
        .build()
        .expect("build runtime");
    let mut agent = runtime
        .spawn_with_config(
            "agent",
            model,
            AgentConfig {
                workspace: workspace_config(&repo_dir),
                ..Default::default()
            },
        )
        .expect("spawn agent");

    agent
        .send(vec![ContentBlock::Text {
            text: "this edit should fail cleanly".to_string(),
        }])
        .await
        .expect("send");

    match &agent.history()[2] {
        Message {
            role: Role::User,
            content,
        } => match content.first().expect("tool result") {
            ContentBlock::ToolResult {
                is_error: true,
                content,
                ..
            } => assert!(content.contains("Expected 1 replacement(s)")),
            other => panic!("unexpected content block: {other:?}"),
        },
        _ => panic!("expected tool result"),
    }
    assert!(!repo_dir.join("draft.txt").exists());
}

#[tokio::test]
async fn files_tool_denies_writes_outside_workspace_roots() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let provider = ScriptedProvider::new(
        BuiltinProvider::Anthropic,
        vec![model.clone()],
        vec![
            tool_use_stream(
                &model.id,
                "files-denied",
                "files",
                r#"{"operations":[{"op":"create","path":"../outside.txt","content":"nope"}]}"#,
            ),
            text_stream(&model.id, "handled"),
        ],
    );

    let repo_dir = temp_team_dir("files-denied");
    let runtime = Runtime::builder()
        .with_provider_instance(provider)
        .build()
        .expect("build runtime");
    let mut agent = runtime
        .spawn_with_config(
            "agent",
            model,
            AgentConfig {
                workspace: workspace_config(&repo_dir),
                ..Default::default()
            },
        )
        .expect("spawn agent");

    agent
        .send(vec![ContentBlock::Text {
            text: "try to write outside the repo".to_string(),
        }])
        .await
        .expect("send");

    match &agent.history()[2] {
        Message {
            role: Role::User,
            content,
        } => match content.first().expect("tool result") {
            ContentBlock::ToolResult {
                is_error: true,
                content,
                ..
            } => assert!(content.contains("outside the runtime policy write roots")),
            other => panic!("unexpected content block: {other:?}"),
        },
        _ => panic!("expected tool result"),
    }
    assert!(!repo_dir.join("..").join("outside.txt").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn files_tool_search_handles_symlink_loops() {
    use std::os::unix::fs::symlink;

    let model = model_info("model", BuiltinProvider::Anthropic);
    let provider = ScriptedProvider::new(
        BuiltinProvider::Anthropic,
        vec![model.clone()],
        vec![
            tool_use_stream(
                &model.id,
                "files-search-loop",
                "files",
                r#"{"operations":[{"op":"search","path":".","pattern":"never-match","limit":10}]}"#,
            ),
            text_stream(&model.id, "done"),
        ],
    );

    let repo_dir = temp_team_dir("files-search-loop");
    fs::write(repo_dir.join("note.txt"), "alpha\nbeta\n").expect("write note");
    symlink(".", repo_dir.join("loop")).expect("create loop symlink");

    let runtime = Runtime::builder()
        .with_provider_instance(provider)
        .build()
        .expect("build runtime");
    let mut agent = runtime
        .spawn_with_config(
            "agent",
            model,
            AgentConfig {
                workspace: workspace_config(&repo_dir),
                ..Default::default()
            },
        )
        .expect("spawn agent");

    timeout(
        Duration::from_secs(2),
        agent.send(vec![ContentBlock::Text {
            text: "search the repo".to_string(),
        }]),
    )
    .await
    .expect("search should finish")
    .expect("send");

    match &agent.history()[2] {
        Message {
            role: Role::User,
            content,
        } => match content.first().expect("tool result") {
            ContentBlock::ToolResult {
                is_error: false,
                content,
                ..
            } => assert!(content.contains("(no matches)")),
            other => panic!("unexpected content block: {other:?}"),
        },
        _ => panic!("expected tool result"),
    }
}

#[cfg(unix)]
#[tokio::test]
async fn files_tool_list_rejects_symlink_escape_during_recursive_traversal() {
    assert_files_recursive_operation_rejects_symlink_escape(
        r#"{"op":"list","path":".","depth":2,"limit":10}"#,
        "list",
    )
    .await;
}

#[cfg(unix)]
#[tokio::test]
async fn files_tool_search_rejects_symlink_escape_during_recursive_traversal() {
    assert_files_recursive_operation_rejects_symlink_escape(
        r#"{"op":"search","path":".","pattern":"outside-secret","limit":10}"#,
        "search",
    )
    .await;
}

#[cfg(unix)]
async fn assert_files_recursive_operation_rejects_symlink_escape(operation: &str, label: &str) {
    use std::os::unix::fs::symlink;

    let model = model_info("model", BuiltinProvider::Anthropic);
    let input = format!(r#"{{"operations":[{operation}]}}"#);
    let provider = ScriptedProvider::new(
        BuiltinProvider::Anthropic,
        vec![model.clone()],
        vec![
            tool_use_stream(
                &model.id,
                &format!("files-{label}-symlink-escape"),
                "files",
                &input,
            ),
            text_stream(&model.id, "handled"),
        ],
    );

    let repo_dir = temp_team_dir(&format!("files-{label}-symlink-root"));
    let outside_dir = temp_team_dir(&format!("files-{label}-symlink-outside"));
    fs::write(outside_dir.join("secret.txt"), "outside-secret\n").expect("write outside file");
    symlink(&outside_dir, repo_dir.join("escape")).expect("create escape symlink");

    let runtime = Runtime::builder()
        .with_provider_instance(provider)
        .build()
        .expect("build runtime");
    let mut agent = runtime
        .spawn_with_config(
            "agent",
            model,
            AgentConfig {
                workspace: workspace_config(&repo_dir),
                ..Default::default()
            },
        )
        .expect("spawn agent");

    agent
        .send(vec![ContentBlock::text("inspect the repo")])
        .await
        .expect("send");

    match &agent.history()[2] {
        Message {
            role: Role::User,
            content,
        } => match content.first().expect("tool result") {
            ContentBlock::ToolResult {
                is_error: true,
                content,
                ..
            } => assert!(
                content.contains("outside the runtime policy read roots"),
                "unexpected denial: {content}"
            ),
            other => panic!("unexpected content block: {other:?}"),
        },
        other => panic!("expected tool result, got {other:?}"),
    }

    fs::remove_dir_all(&repo_dir).expect("remove workspace");
    fs::remove_dir_all(&outside_dir).expect("remove outside directory");
}

#[test]
fn builtin_file_tool_profiles_default_to_batched_and_reconfigure_eagerly() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let provider = ScriptedProvider::new(BuiltinProvider::Anthropic, vec![model], Vec::new());

    let default_runtime = Runtime::builder()
        .with_provider_instance(provider.clone())
        .build()
        .expect("build default runtime");
    let default_names = default_runtime
        .tools()
        .into_iter()
        .map(|tool| tool.provider.name)
        .collect::<std::collections::HashSet<_>>();
    assert!(default_names.contains("files"));
    assert!(!default_names.contains("read"));

    let split_runtime = Runtime::builder()
        .with_file_tools(FileToolProfile::Both)
        .with_file_tools(FileToolProfile::Split)
        .with_provider_instance(provider.clone())
        .build()
        .expect("build split runtime");
    let split_names = split_runtime
        .tools()
        .into_iter()
        .map(|tool| tool.provider.name)
        .collect::<std::collections::HashSet<_>>();
    assert!(!split_names.contains("files"));
    for name in ["read", "ls", "grep", "glob", "write", "edit"] {
        assert!(split_names.contains(name), "missing {name}");
    }

    let both_runtime = Runtime::builder()
        .with_file_tools(FileToolProfile::Split)
        .with_file_tools(FileToolProfile::Both)
        .with_provider_instance(provider)
        .build()
        .expect("build combined runtime");
    let both_names = both_runtime
        .tools()
        .into_iter()
        .map(|tool| tool.provider.name)
        .collect::<std::collections::HashSet<_>>();
    assert!(both_names.contains("files"));
    for name in ["read", "ls", "grep", "glob", "write", "edit"] {
        assert!(both_names.contains(name), "missing {name}");
    }
}

#[tokio::test]
async fn split_read_list_and_grep_match_equivalent_files_batches() {
    let repo_dir = temp_team_dir("split-read-parity");
    fs::create_dir_all(repo_dir.join("src")).expect("create src");
    fs::write(repo_dir.join("note.txt"), "alpha\nbeta\n").expect("write note");
    fs::write(repo_dir.join("src/lib.rs"), "fn beta() {}\n").expect("write source");

    let cases = [
        (
            "read",
            json!({ "path": "note.txt", "offset": 2, "limit": 1 }),
            json!({ "operations": [{ "op": "read", "path": "note.txt", "offset": 2, "limit": 1 }] }),
        ),
        (
            "ls",
            json!({ "path": ".", "depth": 2, "limit": 20 }),
            json!({ "operations": [{ "op": "list", "path": ".", "depth": 2, "limit": 20 }] }),
        ),
        (
            "grep",
            json!({ "path": ".", "pattern": "beta", "limit": 20 }),
            json!({ "operations": [{ "op": "search", "path": ".", "pattern": "beta", "limit": 20 }] }),
        ),
    ];

    for (tool, split_input, batched_input) in cases {
        let split =
            run_builtin_file_tool(FileToolProfile::Split, tool, split_input, &repo_dir).await;
        let batched =
            run_builtin_file_tool(FileToolProfile::Batched, "files", batched_input, &repo_dir)
                .await;

        assert_eq!(
            first_tool_result(&split.0),
            first_tool_result(&batched.0),
            "{tool} must project the same workspace-engine result as files"
        );
    }

    fs::remove_dir_all(repo_dir).expect("remove workspace");
}

#[tokio::test]
async fn split_write_and_edit_match_equivalent_files_mutations() {
    let batched_dir = temp_team_dir("batched-mutation-parity");
    let split_dir = temp_team_dir("split-mutation-parity");
    fs::write(batched_dir.join("note.txt"), "before\n").expect("write batched note");
    fs::write(split_dir.join("note.txt"), "before\n").expect("write split note");

    run_builtin_file_tool(
        FileToolProfile::Batched,
        "files",
        json!({ "operations": [{ "op": "set", "path": "note.txt", "content": "alpha beta\n" }] }),
        &batched_dir,
    )
    .await;
    run_builtin_file_tool(
        FileToolProfile::Split,
        "write",
        json!({ "filePath": "note.txt", "content": "alpha beta\n" }),
        &split_dir,
    )
    .await;
    assert_eq!(
        fs::read(batched_dir.join("note.txt")).expect("read batched write"),
        fs::read(split_dir.join("note.txt")).expect("read split write")
    );

    run_builtin_file_tool(
        FileToolProfile::Batched,
        "files",
        json!({ "operations": [{ "op": "replace", "path": "note.txt", "old": "beta", "new": "gamma" }] }),
        &batched_dir,
    )
    .await;
    let (split_agent, _) = run_builtin_file_tool(
        FileToolProfile::Split,
        "edit",
        json!({
            "file_path": "note.txt",
            "old_string": "beta",
            "new_string": "gamma"
        }),
        &split_dir,
    )
    .await;
    assert_eq!(
        fs::read(batched_dir.join("note.txt")).expect("read batched edit"),
        fs::read(split_dir.join("note.txt")).expect("read split edit")
    );
    let detail = split_agent
        .transcript()
        .items()
        .iter()
        .find_map(|item| item.detail("call-edit"))
        .expect("edit details");
    assert!(detail["diff"].as_str().is_some_and(|diff| !diff.is_empty()));
    assert!(
        detail["patch"]
            .as_str()
            .is_some_and(|patch| !patch.is_empty())
    );
    assert_eq!(detail["first_changed_line"], json!(1));

    fs::remove_dir_all(batched_dir).expect("remove batched workspace");
    fs::remove_dir_all(split_dir).expect("remove split workspace");
}

#[tokio::test]
async fn every_split_file_tool_enforces_its_workspace_policy() {
    let repo_dir = temp_team_dir("split-policy-root");
    let outside_dir = temp_team_dir("split-policy-outside");
    fs::write(outside_dir.join("secret.txt"), "outside-secret\n").expect("write secret");
    let outside = outside_dir.to_string_lossy().into_owned();
    let secret = outside_dir
        .join("secret.txt")
        .to_string_lossy()
        .into_owned();
    let denied_write = outside_dir.join("new.txt").to_string_lossy().into_owned();
    let cases = [
        ("read", json!({ "path": secret }), "read roots"),
        ("ls", json!({ "path": outside.clone() }), "read roots"),
        (
            "grep",
            json!({ "path": outside.clone(), "pattern": "secret" }),
            "read roots",
        ),
        (
            "glob",
            json!({ "path": outside, "pattern": "**/*.txt" }),
            "read roots",
        ),
        (
            "write",
            json!({ "path": denied_write, "content": "denied" }),
            "write roots",
        ),
        (
            "edit",
            json!({
                "path": outside_dir.join("secret.txt"),
                "edits": [{ "old_string": "outside-secret", "new_string": "changed" }]
            }),
            "write roots",
        ),
    ];

    for (tool, input, expected) in cases {
        let (agent, _) =
            run_builtin_file_tool(FileToolProfile::Split, tool, input, &repo_dir).await;
        let (content, is_error) = first_tool_result(&agent);
        assert!(is_error, "{tool} should be denied: {content}");
        assert!(
            content.contains(expected),
            "unexpected {tool} denial: {content}"
        );
    }

    fs::remove_dir_all(repo_dir).expect("remove workspace");
    fs::remove_dir_all(outside_dir).expect("remove outside directory");
}

#[tokio::test]
async fn split_read_only_batch_preserves_provider_call_order() {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let provider = ScriptedProvider::new(
        BuiltinProvider::Anthropic,
        vec![model.clone()],
        vec![
            multi_tool_use_stream(
                &model.id,
                &[
                    ("call-read", "read", r#"{"path":"note.txt"}"#),
                    ("call-glob", "glob", r#"{"pattern":"**/*.txt"}"#),
                    ("call-ls", "ls", r#"{"path":"."}"#),
                ],
            ),
            text_stream(&model.id, "done"),
        ],
    );
    let repo_dir = temp_team_dir("split-parallel-order");
    fs::write(repo_dir.join("note.txt"), "alpha\n").expect("write note");
    let runtime = Runtime::builder()
        .with_file_tools(FileToolProfile::Split)
        .with_provider_instance(provider)
        .build()
        .expect("build runtime");
    let mut agent = runtime
        .spawn_with_config(
            "agent",
            model,
            AgentConfig {
                workspace: workspace_config(&repo_dir),
                ..Default::default()
            },
        )
        .expect("spawn agent");

    agent
        .send(vec![ContentBlock::text("inspect in parallel")])
        .await
        .expect("send");

    let result_ids = agent.history()[2]
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::ToolResult { tool_use_id, .. } => Some(tool_use_id.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(result_ids, ["call-read", "call-glob", "call-ls"]);
    fs::remove_dir_all(repo_dir).expect("remove workspace");
}

async fn run_builtin_file_tool(
    profile: FileToolProfile,
    tool_name: &str,
    input: serde_json::Value,
    workspace: &Path,
) -> (Agent, ScriptedProvider) {
    let model = model_info("model", BuiltinProvider::Anthropic);
    let provider = ScriptedProvider::new(
        BuiltinProvider::Anthropic,
        vec![model.clone()],
        vec![
            tool_use_stream(
                &model.id,
                &format!("call-{tool_name}"),
                tool_name,
                &input.to_string(),
            ),
            text_stream(&model.id, "done"),
        ],
    );
    let runtime = Runtime::builder()
        .with_file_tools(profile)
        .with_provider_instance(provider.clone())
        .build()
        .expect("build file-tool runtime");
    let mut agent = runtime
        .spawn_with_config(
            "agent",
            model,
            AgentConfig {
                workspace: workspace_config(workspace),
                ..Default::default()
            },
        )
        .expect("spawn file-tool agent");
    agent
        .send(vec![ContentBlock::text(format!("run {tool_name}"))])
        .await
        .expect("run file tool");
    (agent, provider)
}

fn first_tool_result(agent: &Agent) -> (String, bool) {
    agent
        .history()
        .iter()
        .flat_map(|message| message.content.iter())
        .find_map(|block| match block {
            ContentBlock::ToolResult {
                content, is_error, ..
            } => Some((content.to_display_string(), *is_error)),
            _ => None,
        })
        .expect("tool result")
}
