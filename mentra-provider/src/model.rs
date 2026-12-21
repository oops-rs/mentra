use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{fmt::Display, io};

/// Metadata describing a model available from a provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub provider: crate::ProviderId,
    pub display_name: Option<String>,
    pub description: Option<String>,
    /// When the model was created, as an instant in the Jiff timestamp range.
    /// Serialized values retain the legacy tuple format with a UTC offset.
    #[serde(default, with = "crate::legacy_timestamp::option")]
    pub created_at: Option<Timestamp>,
    /// How many tokens the model accepts in one request, when the provider
    /// says so.
    ///
    /// Most providers do not: neither Anthropic's nor OpenAI's model listing
    /// reports a limit, so this is `None` for them and a host that knows the
    /// number can set it. Gemini reports it as `inputTokenLimit`. It is the
    /// only thing that lets anything downstream — a compaction threshold, a
    /// context-usage report — be expressed relative to the model rather than
    /// as a constant that is wrong for most of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<usize>,
}

impl ModelInfo {
    pub fn new(id: impl Into<String>, provider: impl Into<crate::ProviderId>) -> Self {
        Self {
            id: id.into(),
            provider: provider.into(),
            display_name: None,
            description: None,
            created_at: None,
            context_window: None,
        }
    }

    /// Returns this model with its context window set.
    pub fn with_context_window(mut self, context_window: usize) -> Self {
        self.context_window = Some(context_window);
        self
    }
}

/// Selection strategy used when resolving a model from a provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelSelector {
    Id(String),
    NewestAvailable,
}

/// Provider-neutral token usage metadata for a completed or in-progress response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TokenUsage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub cache_read_input_tokens: Option<u64>,
    pub cache_creation_input_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub thoughts_tokens: Option<u64>,
    pub tool_input_tokens: Option<u64>,
}

impl TokenUsage {
    pub fn is_empty(&self) -> bool {
        self.input_tokens.is_none()
            && self.output_tokens.is_none()
            && self.total_tokens.is_none()
            && self.cache_read_input_tokens.is_none()
            && self.cache_creation_input_tokens.is_none()
            && self.reasoning_tokens.is_none()
            && self.thoughts_tokens.is_none()
            && self.tool_input_tokens.is_none()
    }
}

/// Provider-neutral chat role labels.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Assistant,
    Unknown(String),
}

impl Display for Role {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let value = match self {
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::Unknown(role) => role.as_str(),
        };
        f.write_str(value)
    }
}

/// Image payload supported by model providers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImageSource {
    Bytes { media_type: String, data: Vec<u8> },
    Url { url: String },
}

impl ImageSource {
    pub fn bytes(media_type: impl Into<String>, data: impl Into<Vec<u8>>) -> Self {
        Self::Bytes {
            media_type: media_type.into(),
            data: data.into(),
        }
    }

    pub fn url(url: impl Into<String>) -> Self {
        Self::Url { url: url.into() }
    }
}

/// Tool result payloads supported by provider streams and history replay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ToolResultContent {
    Text(String),
    Structured(Value),
}

impl ToolResultContent {
    pub fn text(value: impl Into<String>) -> Self {
        Self::Text(value.into())
    }

    /// Returns the UTF-8 byte length of text or compact JSON.
    pub fn len(&self) -> usize {
        match self {
            Self::Text(text) => text.len(),
            Self::Structured(value) => {
                let mut count = ByteCount(0);
                serde_json::to_writer(&mut count, value)
                    .expect("JSON value always serializes to the byte counter");
                count.0
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        matches!(self, Self::Text(text) if text.is_empty())
    }

    pub fn clear(&mut self) {
        *self = Self::Text(String::new());
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Text(text) => text.as_str(),
            Self::Structured(_) => panic!("ToolResultContent::as_str requires text content"),
        }
    }

    pub fn contains(&self, pattern: &str) -> bool {
        match self {
            Self::Text(text) => text.contains(pattern),
            Self::Structured(value) => value.to_string().contains(pattern),
        }
    }

    pub fn starts_with(&self, pattern: &str) -> bool {
        match self {
            Self::Text(text) => text.starts_with(pattern),
            Self::Structured(value) => value.to_string().starts_with(pattern),
        }
    }

    pub fn push_str(&mut self, value: &str) {
        match self {
            Self::Text(text) => text.push_str(value),
            Self::Structured(existing) => {
                let mut text = existing.to_string();
                text.push_str(value);
                *self = Self::Text(text);
            }
        }
    }

    pub fn to_display_string(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Structured(value) => value.to_string(),
        }
    }
}

struct ByteCount(usize);

impl io::Write for ByteCount {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self.0.saturating_add(bytes.len());
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Default for ToolResultContent {
    fn default() -> Self {
        Self::Text(String::new())
    }
}

impl From<String> for ToolResultContent {
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}

impl Display for ToolResultContent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.to_display_string())
    }
}

impl PartialEq<&str> for ToolResultContent {
    fn eq(&self, other: &&str) -> bool {
        self.to_display_string() == *other
    }
}

impl PartialEq<str> for ToolResultContent {
    fn eq(&self, other: &str) -> bool {
        self.to_display_string() == other
    }
}

impl PartialEq<ToolResultContent> for &str {
    fn eq(&self, other: &ToolResultContent) -> bool {
        *self == other.to_display_string()
    }
}

impl PartialEq<ToolResultContent> for str {
    fn eq(&self, other: &ToolResultContent) -> bool {
        self == other.to_display_string()
    }
}

impl From<&str> for ToolResultContent {
    fn from(value: &str) -> Self {
        Self::Text(value.to_string())
    }
}

/// Provider-neutral hosted tool search action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostedToolSearchCall {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
}

/// Provider-neutral hosted web search actions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WebSearchAction {
    Search {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        queries: Option<Vec<String>>,
    },
    OpenPage {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
    },
    FindInPage {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pattern: Option<String>,
    },
}

/// Provider-neutral hosted web search call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostedWebSearchCall {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<WebSearchAction>,
}

/// Provider-neutral image generation result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ImageGenerationResult {
    Image { source: ImageSource },
    ArtifactRef { artifact_id: String },
}

/// Provider-neutral image generation call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageGenerationCall {
    pub id: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revised_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<ImageGenerationResult>,
}

/// Provider-specific format carried by a provider-neutral reasoning block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningFormat {
    AnthropicSigned,
    OpenAiEncrypted,
    GeminiThought,
}

/// Origin required to decide whether opaque reasoning metadata is safe to replay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReasoningProvenance {
    pub provider: crate::ProviderId,
    pub model: String,
    pub format: ReasoningFormat,
}

/// A provider-neutral content block exchanged with models.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContentBlock {
    Text {
        text: String,
    },
    Thinking {
        #[serde(default, skip_serializing_if = "String::is_empty")]
        thinking: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        encrypted_content: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provenance: Option<ReasoningProvenance>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        redacted: bool,
    },
    Image {
        source: ImageSource,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        tool_use_id: String,
        content: ToolResultContent,
        is_error: bool,
    },
    HostedToolSearch {
        call: HostedToolSearchCall,
    },
    HostedWebSearch {
        call: HostedWebSearchCall,
    },
    ImageGeneration {
        call: ImageGenerationCall,
    },
}

impl ContentBlock {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text { text: text.into() }
    }

    pub fn thinking(thinking: impl Into<String>) -> Self {
        Self::Thinking {
            thinking: thinking.into(),
            signature: None,
            encrypted_content: None,
            id: None,
            provenance: None,
            redacted: false,
        }
    }

    #[cfg(feature = "http-providers")]
    pub(crate) fn thinking_fallback_text(&self) -> Option<String> {
        let Self::Thinking {
            thinking, redacted, ..
        } = self
        else {
            return None;
        };

        if !thinking.is_empty() {
            Some(thinking.clone())
        } else if *redacted {
            Some("[redacted reasoning]".to_string())
        } else {
            Some("[reasoning unavailable]".to_string())
        }
    }

    pub fn image_bytes(media_type: impl Into<String>, data: impl Into<Vec<u8>>) -> Self {
        Self::Image {
            source: ImageSource::bytes(media_type, data),
        }
    }

    pub fn image_url(url: impl Into<String>) -> Self {
        Self::Image {
            source: ImageSource::url(url),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_existing_model_timestamp_keeps_its_instant_and_tuple_encoding() {
        use serde_json::json;

        let mut fixture =
            serde_json::to_value(ModelInfo::new("legacy", crate::BuiltinProvider::OpenAI))
                .expect("model fixture");
        for legacy in [
            json!([1970, 1, 0, 30, 0, 123456789, 1, 0, 0]),
            json!("1970-01-01 00:30:00.123456789 +01:00:00"),
        ] {
            fixture["created_at"] = legacy;
            let model: ModelInfo = serde_json::from_value(fixture.clone()).expect("legacy model");
            assert_eq!(
                model.created_at,
                Some("1969-12-31T23:30:00.123456789Z".parse().unwrap())
            );
            let serialized = serde_json::to_value(model).expect("serialize model");
            assert_eq!(
                serialized["created_at"],
                json!([1969, 365, 23, 30, 0, 123456789, 0, 0, 0])
            );
        }
        fixture.as_object_mut().unwrap().remove("created_at");
        let absent: ModelInfo = serde_json::from_value(fixture).expect("model without timestamp");
        assert_eq!(absent.created_at, None);
    }

    #[test]
    fn tool_result_length_matches_compact_json_bytes() {
        use serde_json::json;

        for value in [
            Value::Null,
            json!(""),
            json!(["🧪", "\n", "\u{0000}", true]),
            json!({"\"escaped": {"field": -1.25}, "empty": []}),
        ] {
            let compact_length = value.to_string().len();
            let content = ToolResultContent::Structured(value);
            assert_eq!(content.len(), compact_length);
            assert!(!content.is_empty());
        }
        assert!(ToolResultContent::text("").is_empty());
        assert_eq!(ToolResultContent::text("🧪").len(), 4);
    }

    #[test]
    fn thinking_serde_is_externally_tagged_and_omits_empty_optional_fields() {
        let block = ContentBlock::Thinking {
            thinking: "private chain".to_string(),
            signature: Some("opaque-signature".to_string()),
            encrypted_content: None,
            id: None,
            provenance: Some(ReasoningProvenance {
                provider: crate::ProviderId::new("anthropic-edge"),
                model: "claude-test".to_string(),
                format: ReasoningFormat::AnthropicSigned,
            }),
            redacted: false,
        };

        let json = serde_json::to_value(&block).expect("thinking block should serialize");
        assert_eq!(json["Thinking"]["thinking"], "private chain");
        assert_eq!(json["Thinking"]["signature"], "opaque-signature");
        assert_eq!(json["Thinking"]["provenance"]["provider"], "anthropic-edge");
        assert_eq!(json["Thinking"]["provenance"]["format"], "anthropic_signed");
        assert!(json["Thinking"].get("encrypted_content").is_none());
        assert!(json["Thinking"].get("id").is_none());
        assert!(json["Thinking"].get("redacted").is_none());
        assert_eq!(
            serde_json::from_value::<ContentBlock>(json).expect("thinking block should load"),
            block
        );
    }

    #[test]
    fn thinking_serde_defaults_omitted_payload_fields() {
        let block: ContentBlock = serde_json::from_value(serde_json::json!({
            "Thinking": {
                "provenance": {
                    "provider": "anthropic",
                    "model": "claude-test",
                    "format": "anthropic_signed"
                }
            }
        }))
        .expect("omitted thinking payload fields should default");

        assert_eq!(
            block,
            ContentBlock::Thinking {
                thinking: String::new(),
                signature: None,
                encrypted_content: None,
                id: None,
                provenance: Some(ReasoningProvenance {
                    provider: crate::ProviderId::new("anthropic"),
                    model: "claude-test".to_string(),
                    format: ReasoningFormat::AnthropicSigned,
                }),
                redacted: false,
            }
        );
    }

    #[test]
    fn pre_thinking_content_block_json_still_deserializes_unchanged() {
        let json = serde_json::json!({"Text":{"text":"legacy"}});

        assert_eq!(
            serde_json::from_value::<ContentBlock>(json).expect("legacy block should load"),
            ContentBlock::text("legacy")
        );
    }
}

/// Provider-neutral chat message content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: Vec<ContentBlock>,
}

impl Message {
    pub fn user(content: ContentBlock) -> Self {
        Self {
            role: Role::User,
            content: vec![content],
        }
    }

    pub fn assistant(content: ContentBlock) -> Self {
        Self {
            role: Role::Assistant,
            content: vec![content],
        }
    }

    pub fn unknown(role: impl Into<String>, content: ContentBlock) -> Self {
        Self {
            role: Role::Unknown(role.into()),
            content: vec![content],
        }
    }

    pub fn text(&self) -> String {
        self.content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("")
    }
}

/// Provider-neutral tool choice hint passed to model APIs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ToolChoice {
    #[default]
    Auto,
    Any,
    Tool {
        name: String,
    },
}
