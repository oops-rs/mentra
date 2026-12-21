use std::sync::Mutex;

use super::*;
use crate::{
    tool::{ToolCall, ToolResultContent},
    transcript::{ChildToolEvent, transcript_item_from_message},
};

#[derive(Default)]
struct ObserveFallback {
    remote: Mutex<Vec<CompactionInputItem>>,
    local: Mutex<String>,
}

#[async_trait]
impl Provider for ObserveFallback {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor::new("observer")
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            supports_history_compaction: true,
            ..Default::default()
        }
    }

    async fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        Ok(vec![])
    }

    async fn compact(
        &self,
        request: ProviderCompactionRequest<'_>,
    ) -> Result<ProviderCompactionResponse, ProviderError> {
        *self.remote.lock().unwrap() = request.input.into_owned();
        // An empty remote result causes a local retry of the very same prefix.
        Ok(ProviderCompactionResponse {
            output: vec![],
            usage: None,
        })
    }

    async fn stream(&self, request: Request<'_>) -> Result<ProviderEventStream, ProviderError> {
        *self.local.lock().unwrap() = request.messages[0].text();
        Ok(provider_event_stream_from_response(Response {
            id: "response".into(),
            model: "test".into(),
            role: Role::Assistant,
            content: vec![ContentBlock::text("summary")],
            stop_reason: None,
            usage: None,
        }))
    }
}

#[tokio::test]
async fn both_summarizers_receive_only_visible_blocks_and_matching_tool_evidence() {
    let model = ModelInfo::new("test", "observer");
    let provider = Arc::new(ObserveFallback::default());
    let call = |id: &str| ContentBlock::ToolUse {
        id: id.into(),
        name: "measure".into(),
        input: json!({"path": format!("{id}.rs")}),
    };
    let assistant = TranscriptItem::assistant_turn(Message {
        role: Role::Assistant,
        content: vec![
            ContentBlock::thinking("private-reasoning"),
            ContentBlock::text("checking"),
            call("a"),
            call("b"),
        ],
    });
    let nested = TranscriptItem::child_tool_event(
        "a",
        &ToolCall {
            name: "internal-operation".into(),
            id: "subcall".into(),
            input: json!({}),
        },
        ChildToolEvent::Started,
    );
    let results = transcript_item_from_message(Message {
        role: Role::User,
        content: vec![
            ContentBlock::ToolResult {
                tool_use_id: "b".into(),
                content: "failed at src/check.rs".into(),
                is_error: true,
            },
            ContentBlock::ToolResult {
                tool_use_id: "a".into(),
                content: ToolResultContent::Structured(json!({"length":"15cm"})),
                is_error: false,
            },
            ContentBlock::image_url("opaque-media"),
        ],
    })
    .with_details(BTreeMap::from([(
        "a".into(),
        json!({"internal":"denied hidden.rs"}),
    )]));
    let items = vec![
        user_turn_item("measure the length"),
        assistant,
        nested,
        results,
        user_turn_item("next"),
    ];
    let request = request_for(items, "visibility", &model);
    let outcome = StandardCompactionEngine
        .compact(
            CompactionModel::new(provider.as_ref()),
            CompactionRequest {
                mode: CompactionMode::PreferRemote,
                ..request
            },
        )
        .await
        .unwrap()
        .unwrap();
    let prompt = provider.local.lock().unwrap();
    for forbidden in [
        "private-reasoning",
        "internal-operation",
        "subcall",
        "hidden.rs",
        "opaque-media",
        "parent_id",
        "details",
    ] {
        assert!(
            !prompt.contains(forbidden),
            "{forbidden} entered the summary"
        );
    }
    let local: Vec<CompactionInputItem> =
        serde_json::from_str(prompt.split_once("Transcript JSON:\n").unwrap().1).unwrap();
    assert_eq!(local, *provider.remote.lock().unwrap());
    let [
        CompactionInputItem::UserTurn { .. },
        CompactionInputItem::AssistantTurn { content },
        CompactionInputItem::ToolExchange {
            request: Some(a),
            result: ok,
            is_error: false,
        },
        CompactionInputItem::ToolExchange {
            request: Some(b),
            result: err,
            is_error: true,
        },
        CompactionInputItem::CanonicalContext { content: img },
    ] = local.as_slice()
    else {
        panic!("unexpected projection {local:?}")
    };
    assert_eq!(content, "checking");
    for (raw, id) in [(a, "a"), (b, "b")] {
        assert_eq!(
            serde_json::from_str::<Value>(raw).unwrap(),
            json!({"id":id,"name":"measure","input":{"path":format!("{id}.rs")}})
        );
    }
    assert_eq!(
        serde_json::from_str::<Value>(ok).unwrap(),
        json!({"length":"15cm"})
    );
    assert_eq!(err, "failed at src/check.rs");
    assert_eq!(img, "[image]");
    assert_eq!(
        outcome.summary.files_touched,
        ["a.rs", "b.rs", "src/check.rs"]
    );
}

#[test]
fn reused_call_ids_are_scoped_to_the_assistant_that_emitted_them() {
    let call = |name: &str| {
        TranscriptItem::assistant_turn(Message::assistant(ContentBlock::ToolUse {
            id: "same".into(),
            name: name.into(),
            input: json!({}),
        }))
    };
    let result = || {
        transcript_item_from_message(Message::user(ContentBlock::ToolResult {
            tool_use_id: "same".into(),
            content: "answer".into(),
            is_error: false,
        }))
    };
    let projected = summary_input(&[
        call("first"),
        result(),
        call("second"),
        result(),
        call("open"),
    ]);
    assert!(matches!(
        &projected[..],
        [
            CompactionInputItem::ToolExchange { request: Some(a), .. },
            CompactionInputItem::ToolExchange { request: Some(b), .. },
            CompactionInputItem::AssistantTurn { content: c }
        ] if a.contains("first") && b.contains("second") && c.contains("open")
    ));
}

#[tokio::test]
async fn bounded_summary_is_the_same_valid_json_for_remote_and_local_fallback() {
    let model = ModelInfo::new("test", "observer");
    let items = vec![
        user_turn_item("obsolete material"),
        TranscriptItem::assistant_turn(Message::assistant(ContentBlock::ToolUse {
            id: "id".into(),
            name: "read".into(),
            input: json!({"path":"src/main.rs"}),
        })),
        transcript_item_from_message(Message::user(ContentBlock::ToolResult {
            tool_use_id: "id".into(),
            content: format!("start {} end", "中😀\n\t\x01\\\"".repeat(200)).into(),
            is_error: true,
        })),
        TranscriptItem::assistant_turn(Message::assistant(ContentBlock::text("latest"))),
        user_turn_item("continue"),
    ];
    let provider = Arc::new(ObserveFallback::default());
    let mut request = request_for(items, "limited", &model);
    request.mode = CompactionMode::PreferRemote;
    request.summary_max_input_chars = 320;
    let result = StandardCompactionEngine
        .compact(CompactionModel::new(provider.as_ref()), request)
        .await
        .unwrap();
    assert!(result.is_some());
    let prompt = provider.local.lock().unwrap();
    let json = prompt.split_once("Transcript JSON:\n").unwrap().1;
    assert!(json.chars().count() <= 320);
    let local: Vec<CompactionInputItem> = serde_json::from_str(json).expect("complete JSON");
    assert_eq!(local, *provider.remote.lock().unwrap());
    let [
        CompactionInputItem::ToolExchange {
            request: Some(call),
            result,
            is_error: true,
        },
        CompactionInputItem::AssistantTurn { content },
    ] = local.as_slice()
    else {
        panic!("wrong selection")
    };
    assert_eq!(content, "latest");
    assert_eq!(serde_json::from_str::<Value>(call).unwrap()["id"], "id");
    assert!(result.starts_with("start") && result.contains("…") && result.ends_with("end"));
}

#[test]
fn every_limit_preserves_json_boundaries_and_exact_fit_loses_no_content() {
    let text = (0..=127u8).map(char::from).collect::<String>() + "😀你好\u{2028}";
    let input = vec![
        CompactionInputItem::UserTurn {
            content: text.clone(),
        },
        CompactionInputItem::AssistantTurn { content: text },
    ];
    let size = serde_json::to_string(&input).unwrap().chars().count();
    for limit in 0..=size {
        let fitted = fit_input(input.clone(), limit).unwrap();
        if !fitted.is_empty() {
            let encoded = serde_json::to_string(&fitted).unwrap();
            assert!(encoded.chars().count() <= limit, "{limit}");
        }
        assert_eq!(fitted == input, limit == size);
    }
}

#[tokio::test]
async fn an_unrepresentable_envelope_skips_both_providers_and_the_archive() {
    let model = ModelInfo::new("test", "observer");
    let provider = Arc::new(ObserveFallback::default());
    let mut request = request_for(
        vec![user_turn_item("hello"), user_turn_item("next")],
        "tiny",
        &model,
    );
    request.mode = CompactionMode::PreferRemote;
    request.summary_max_input_chars = 1;
    let archive = request.transcript_dir.clone().unwrap();
    assert!(
        StandardCompactionEngine
            .compact(CompactionModel::new(provider.as_ref()), request)
            .await
            .unwrap()
            .is_none()
    );
    assert!(!archive.exists());
    assert!(provider.remote.lock().unwrap().is_empty());
    assert!(provider.local.lock().unwrap().is_empty());
}
