//! Runtime convenience methods for transport adapters. Host-supplied
//! providers use the same registry without compiling any of these presets.

use super::{Runtime, RuntimeBuilder};
use mentra_provider::BuiltinProvider;

impl RuntimeBuilder {
    /// Registers a builtin provider when an API key is present.
    pub fn with_optional_provider(
        mut self,
        id: BuiltinProvider,
        api_key: Option<impl Into<String>>,
    ) -> Self {
        if let Some(api_key) = api_key {
            let _ = self
                .handle
                .registry_mut()
                .register_builtin_provider(id, api_key.into());
        }
        self
    }

    /// Registers a builtin provider from an API key.
    pub fn with_provider(mut self, id: BuiltinProvider, api_key: impl Into<String>) -> Self {
        let _ = self
            .handle
            .registry_mut()
            .register_builtin_provider(id, api_key);
        self
    }

    /// Registers the local Ollama provider using its default OpenAI-compatible endpoint.
    pub fn with_ollama(mut self) -> Self {
        self.handle.registry_mut().register_ollama();
        self
    }

    /// Registers the local LM Studio provider using its default OpenAI-compatible endpoint.
    pub fn with_lmstudio(mut self) -> Self {
        self.handle.registry_mut().register_lmstudio();
        self
    }

    /// Registers an endpoint speaking the OpenAI `chat/completions` wire,
    /// before the runtime exists.
    ///
    /// The builder-time counterpart to
    /// [`Runtime::register_openai_compatible`](crate::Runtime::register_openai_compatible),
    /// for a host that must settle its provider before it has a runtime to
    /// register one on. `api_key` is `None` for an endpoint that wants no
    /// credentials — a local vLLM or llama.cpp server — which is otherwise
    /// awkward to express, since a static credential source has no way to say
    /// "none".
    ///
    /// ```rust,no_run
    /// # use mentra::Runtime;
    /// let runtime = Runtime::empty_builder()
    ///     .with_openai_compatible("deepseek", "https://api.deepseek.com/", Some("key".into()))
    ///     .with_openai_compatible("local", "http://127.0.0.1:8000/", None)
    ///     .build();
    /// ```
    pub fn with_openai_compatible(
        mut self,
        id: impl Into<crate::provider::ProviderId>,
        base_url: impl AsRef<str>,
        api_key: Option<String>,
    ) -> Self {
        let provider = match api_key {
            Some(api_key) => crate::provider::openai_compatible::new(id, base_url, api_key),
            None => crate::provider::openai_compatible::without_credentials(id, base_url),
        };
        self.handle
            .registry_mut()
            .register_shared_provider(provider);
        self
    }
}

impl Runtime {
    /// Registers a builtin provider from an API key.
    pub fn register_provider(
        &mut self,
        id: BuiltinProvider,
        api_key: impl Into<String>,
    ) -> Result<(), String> {
        self.handle
            .registry_mut()
            .register_builtin_provider(id, api_key)
    }

    /// Registers the local Ollama provider using its default OpenAI-compatible endpoint.
    pub fn register_ollama(&mut self) {
        self.handle.registry_mut().register_ollama();
    }

    /// Registers the local LM Studio provider using its default OpenAI-compatible endpoint.
    pub fn register_lmstudio(&mut self) {
        self.handle.registry_mut().register_lmstudio();
    }

    /// Registers any endpoint speaking the OpenAI `chat/completions` wire.
    ///
    /// `id` is the name this runtime will know the provider by. Almost every
    /// OpenAI-compatible endpoint — DeepSeek, Groq, Together, Fireworks,
    /// Mistral, xAI, vLLM, llama.cpp — serves this wire and not OpenAI's own
    /// `v1/responses`.
    ///
    /// ```rust,no_run
    /// # let mut runtime = mentra::Runtime::empty_builder().build().unwrap();
    /// runtime.register_openai_compatible(
    ///     "groq",
    ///     "https://api.groq.com/openai/",
    ///     std::env::var("GROQ_API_KEY").unwrap(),
    /// );
    /// ```
    pub fn register_openai_compatible(
        &mut self,
        id: impl Into<crate::provider::ProviderId>,
        base_url: impl AsRef<str>,
        api_key: impl Into<String>,
    ) {
        self.handle.registry_mut().register_shared_provider(
            crate::provider::openai_compatible::new(id, base_url, api_key),
        );
    }

    /// Registers an OpenAI-compatible endpoint that wants no credentials, such
    /// as a local vLLM or llama.cpp server.
    pub fn register_openai_compatible_without_credentials(
        &mut self,
        id: impl Into<crate::provider::ProviderId>,
        base_url: impl AsRef<str>,
    ) {
        self.handle.registry_mut().register_shared_provider(
            crate::provider::openai_compatible::without_credentials(id, base_url),
        );
    }
}
