//! Built-in provider factories. Presets perform the same registration as
//! a host-supplied provider and can also supply a paired embedding client.

use crate::{
    BuiltinProvider, Provider, ProviderCapabilities, ProviderDefinition, ProviderRegistry,
};
use async_trait::async_trait;
use std::sync::Arc;

impl ProviderRegistry {
    /// Install a built-in adapter. Responses and embeddings on a preset
    /// share the same HTTP client and credential source when possible.
    pub fn register_builtin_provider(
        &mut self,
        id: BuiltinProvider,
        api_key: impl Into<String>,
    ) -> Result<(), String> {
        match id {
            BuiltinProvider::Anthropic => {
                self.register_shared_provider(anthropic::provider(api_key))
            }
            BuiltinProvider::Gemini => self.register_shared_provider(gemini::provider(api_key)),
            BuiltinProvider::OpenAI | BuiltinProvider::OpenRouter => {
                let provider = Arc::new(if id == BuiltinProvider::OpenAI {
                    crate::responses::openai(api_key)
                } else {
                    crate::responses::openrouter(api_key)
                });
                self.register_with_embeddings(provider.clone(), provider);
            }
            BuiltinProvider::Ollama => self.register_ollama(),
            BuiltinProvider::LmStudio => self.register_lmstudio(),
        }
        Ok(())
    }

    /// Register Ollama using its local endpoint.
    pub fn register_ollama(&mut self) {
        self.register_with_embeddings(
            ollama::provider(),
            Arc::new(openai_compatible_embedding_provider(
                BuiltinProvider::Ollama,
                "http://127.0.0.1:11434/",
            )),
        );
    }

    /// Register LM Studio using its local endpoint.
    pub fn register_lmstudio(&mut self) {
        self.register_with_embeddings(
            lmstudio::provider(),
            Arc::new(openai_compatible_embedding_provider(
                BuiltinProvider::LmStudio,
                "http://127.0.0.1:1234/",
            )),
        );
    }
}

/// Builds a `ResponsesProvider` (with no credentials) for OpenAI-compatible
/// local providers (Ollama, LmStudio) so they can be used as embedding providers.
fn openai_compatible_embedding_provider(
    builtin: BuiltinProvider,
    base_url: &str,
) -> crate::responses::ResponsesProvider<NoCredentialsSource> {
    use crate::AuthScheme;
    use crate::WireApi;
    use std::collections::HashMap;

    let mut definition = ProviderDefinition::new(builtin);
    definition.wire_api = WireApi::Responses;
    definition.auth_scheme = AuthScheme::None;
    definition.capabilities = ProviderCapabilities {
        supports_model_listing: true,
        supports_streaming: true,
        supports_websockets: false,
        supports_tool_calls: true,
        supports_images: true,
        supports_history_compaction: false,
        supports_memory_summarization: false,
        supports_deferred_tools: false,
        supports_hosted_tool_search: false,
        supports_hosted_web_search: false,
        supports_image_generation: false,
        supports_reasoning_effort: false,
        reports_reasoning_tokens: false,
        reports_thoughts_tokens: false,
        supports_structured_tool_results: false,
        supports_embeddings: true,
    };
    definition.base_url = Some(base_url.to_string());
    definition.headers = Some(HashMap::new());
    crate::responses::ResponsesProvider::new(definition, NoCredentialsSource)
}

/// Builds a provider for an endpoint speaking the OpenAI `chat/completions`
/// wire.
///
/// This is the wire the OpenAI-compatible ecosystem actually implements.
/// `v1/responses` is OpenAI's own, and an endpoint that does not serve it
/// answers 404 to every turn — with an error that reads like a mistyped base
/// URL rather than like a wire mismatch.
fn chat_completions_provider(
    provider: impl Into<crate::ProviderId>,
    display_name: &str,
    description: &str,
    base_url: &str,
    credentials: Option<String>,
) -> Arc<dyn Provider> {
    let mut definition = crate::chat_completions::definition(provider, base_url);
    definition.descriptor.display_name = Some(display_name.to_string());
    definition.descriptor.description = Some(description.to_string());

    match credentials {
        Some(api_key) => Arc::new(crate::chat_completions::ChatCompletionsProvider::new(
            definition,
            crate::StaticCredentialSource::new(api_key),
        )),
        None => {
            definition.auth_scheme = crate::AuthScheme::None;
            Arc::new(crate::chat_completions::ChatCompletionsProvider::new(
                definition,
                NoCredentialsSource,
            ))
        }
    }
}

#[derive(Clone)]
struct NoCredentialsSource;

#[async_trait]
impl crate::CredentialSource for NoCredentialsSource {
    async fn credentials(&self) -> Result<crate::ProviderCredentials, crate::ProviderError> {
        Ok(crate::ProviderCredentials::default())
    }
}

pub mod openai {
    use std::sync::Arc;

    use async_trait::async_trait;

    use super::Provider;

    /// Supplies OpenAI API credentials on demand.
    #[async_trait]
    pub trait OpenAICredentialSource: Send + Sync {
        async fn api_key(&self) -> Result<String, String>;
    }

    /// Builds the OpenAI provider from a static API key.
    pub fn provider(api_key: impl Into<String>) -> Arc<dyn Provider> {
        Arc::new(crate::responses::openai(api_key))
    }

    /// Builds the OpenAI provider from a credential source resolved per request.
    pub fn with_credential_source(
        source: impl OpenAICredentialSource + 'static,
    ) -> Arc<dyn Provider> {
        with_shared_credential_source(Arc::new(source))
    }

    /// Builds the OpenAI provider from an already-shared credential source.
    pub fn with_shared_credential_source(
        source: Arc<dyn OpenAICredentialSource>,
    ) -> Arc<dyn Provider> {
        Arc::new(crate::responses::openai_with_credential_source(
            OpenAICredentialAdapter { source },
        ))
    }

    #[derive(Clone)]
    struct OpenAICredentialAdapter {
        source: Arc<dyn OpenAICredentialSource>,
    }

    #[async_trait]
    impl crate::CredentialSource for OpenAICredentialAdapter {
        async fn credentials(&self) -> Result<crate::ProviderCredentials, crate::ProviderError> {
            let api_key = self
                .source
                .api_key()
                .await
                .map_err(crate::ProviderError::InvalidRequest)?;

            Ok(crate::ProviderCredentials {
                bearer_token: Some(api_key),
                account_id: None,
                headers: Default::default(),
            })
        }
    }
}

pub mod openrouter {
    use std::sync::Arc;

    use super::Provider;

    /// Builds the OpenRouter provider from a static API key.
    pub fn provider(api_key: impl Into<String>) -> Arc<dyn Provider> {
        Arc::new(crate::responses::openrouter(api_key))
    }
}

pub mod anthropic {
    use std::sync::Arc;

    use super::Provider;

    /// Builds the Anthropic provider from a static API key.
    pub fn provider(api_key: impl Into<String>) -> Arc<dyn Provider> {
        Arc::new(crate::anthropic::AnthropicProvider::new(api_key))
    }
}

pub mod gemini {
    use std::sync::Arc;

    use super::Provider;

    /// Builds the Gemini provider from a static API key.
    pub fn provider(api_key: impl Into<String>) -> Arc<dyn Provider> {
        Arc::new(crate::gemini::GeminiProvider::new(api_key))
    }
}

/// Providers for any endpoint speaking the OpenAI `chat/completions` wire.
///
/// DeepSeek, Groq, Together, Fireworks, Mistral, xAI, OpenRouter, vLLM,
/// llama.cpp, Ollama and LM Studio all serve this wire; almost none of them
/// serve `v1/responses`. Point this at a base URL and it will speak the thing
/// on the other end.
pub mod openai_compatible {
    use std::sync::Arc;

    use super::Provider;

    const DESCRIPTION: &str = "OpenAI-compatible chat/completions provider";

    /// Builds a provider for one OpenAI-compatible endpoint that authenticates
    /// with a bearer token.
    ///
    /// `id` is the name the runtime will know this provider by, and can be
    /// anything not already registered.
    ///
    /// ```rust,no_run
    /// use mentra_provider::presets::openai_compatible;
    ///
    /// let deepseek = openai_compatible::new(
    ///     "deepseek",
    ///     "https://api.deepseek.com/",
    ///     std::env::var("DEEPSEEK_API_KEY").unwrap(),
    /// );
    /// ```
    pub fn new(
        id: impl Into<crate::ProviderId>,
        base_url: impl AsRef<str>,
        api_key: impl Into<String>,
    ) -> Arc<dyn Provider> {
        let id = id.into();
        let display_name = id.as_str().to_string();
        super::chat_completions_provider(
            id,
            &display_name,
            DESCRIPTION,
            base_url.as_ref(),
            Some(api_key.into()),
        )
    }

    /// Builds a provider for an endpoint that wants no credentials — a local
    /// vLLM or llama.cpp server, say.
    pub fn without_credentials(
        id: impl Into<crate::ProviderId>,
        base_url: impl AsRef<str>,
    ) -> Arc<dyn Provider> {
        let id = id.into();
        let display_name = id.as_str().to_string();
        super::chat_completions_provider(id, &display_name, DESCRIPTION, base_url.as_ref(), None)
    }
}

pub mod ollama {
    use std::sync::Arc;

    use super::BuiltinProvider;
    use super::Provider;

    const DEFAULT_BASE_URL: &str = "http://127.0.0.1:11434/";

    /// Builds the Ollama provider against the default local base URL.
    pub fn provider() -> Arc<dyn Provider> {
        with_base_url(DEFAULT_BASE_URL)
    }

    /// Builds the Ollama provider against a specific base URL.
    pub fn with_base_url(base_url: impl AsRef<str>) -> Arc<dyn Provider> {
        // Ollama serves `v1/chat/completions` and has never served
        // `v1/responses`.
        super::chat_completions_provider(
            BuiltinProvider::Ollama,
            "Ollama",
            "Ollama OpenAI-compatible chat/completions provider",
            base_url.as_ref(),
            None,
        )
    }
}

pub mod lmstudio {
    use std::sync::Arc;

    use super::BuiltinProvider;
    use super::Provider;

    const DEFAULT_BASE_URL: &str = "http://127.0.0.1:1234/";

    /// Builds the LM Studio provider against the default local base URL.
    pub fn provider() -> Arc<dyn Provider> {
        with_base_url(DEFAULT_BASE_URL)
    }

    /// Builds the LM Studio provider against a specific base URL.
    pub fn with_base_url(base_url: impl AsRef<str>) -> Arc<dyn Provider> {
        // LM Studio's OpenAI-compatible surface is `v1/chat/completions`; only
        // recent builds serve `v1/responses` at all.
        super::chat_completions_provider(
            BuiltinProvider::LmStudio,
            "LM Studio",
            "LM Studio OpenAI-compatible chat/completions provider",
            base_url.as_ref(),
            None,
        )
    }
}
