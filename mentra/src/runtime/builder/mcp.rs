//! Optional transport setup. Local validation and store initialization
//! must succeed before any external process or server is contacted.

use super::{Runtime, RuntimeBuilder, RuntimeError};
use crate::{
    mcp::{McpManager, McpServerConfig, McpSseServerConfig, McpStreamableHttpServerConfig},
    runtime::McpServerSummary,
};
use std::sync::Arc;

/// An MCP server to connect to during build, and how to reach it.
///
/// This is internal so that the two public registration methods keep taking
/// their own configuration types: [`McpServerConfig`] stays the stdio
/// configuration and callers never gain a transport field to fill in.
pub(super) enum McpRegistration {
    Stdio(Box<McpServerConfig>),
    Sse(Box<McpSseServerConfig>),
    StreamableHttp(Box<McpStreamableHttpServerConfig>),
}

impl McpRegistration {
    /// The configured server name, used for diagnostics.
    pub(super) fn name(&self) -> &str {
        match self {
            Self::Stdio(config) => &config.name,
            Self::Sse(config) => &config.name,
            Self::StreamableHttp(config) => &config.name,
        }
    }
}

impl RuntimeBuilder {
    /// Registers an MCP server, reached over stdio, to connect to during build.
    pub fn with_mcp_server(mut self, config: McpServerConfig) -> Self {
        self.mcp_configs
            .push(McpRegistration::Stdio(Box::new(config)));
        self
    }

    /// Registers multiple stdio MCP servers to connect to during build.
    pub fn with_mcp_servers(mut self, configs: impl IntoIterator<Item = McpServerConfig>) -> Self {
        self.mcp_configs.extend(
            configs
                .into_iter()
                .map(|config| McpRegistration::Stdio(Box::new(config))),
        );
        self
    }

    /// Registers an MCP server reached over the legacy HTTP+SSE transport.
    ///
    /// Every tool the server advertises is bridged into the runtime under a
    /// namespaced name. Use [`McpSseClient`](crate::mcp::McpSseClient) directly
    /// when a host needs to apply its own allowlist before anything is
    /// registered.
    ///
    /// ```rust,no_run
    /// use mentra::{Provider, McpSseServerConfig, Runtime};
    /// # async fn demo(provider:impl Provider + 'static) -> Result<(), Box<dyn std::error::Error>> {
    /// let runtime = Runtime::builder()
    ///     .with_provider_instance(provider)
    ///     .with_mcp_sse_server(
    ///         McpSseServerConfig::new("observability", "https://mcp.example.com/sse")
    ///             .with_bearer_token("<token>"),
    ///     )
    ///     .build_async()
    ///     .await?;
    /// # let _ = runtime;
    /// # Ok(())
    /// # }
    /// ```
    pub fn with_mcp_sse_server(mut self, config: McpSseServerConfig) -> Self {
        self.mcp_configs
            .push(McpRegistration::Sse(Box::new(config)));
        self
    }

    /// Registers multiple HTTP+SSE MCP servers to connect to during build.
    pub fn with_mcp_sse_servers(
        mut self,
        configs: impl IntoIterator<Item = McpSseServerConfig>,
    ) -> Self {
        self.mcp_configs.extend(
            configs
                .into_iter()
                .map(|config| McpRegistration::Sse(Box::new(config))),
        );
        self
    }

    /// Registers an MCP server reached over the Streamable HTTP transport.
    ///
    /// This is the transport current MCP servers ship, and the one to reach for
    /// unless a server is known to serve only the legacy `/sse` path. Every tool
    /// the server advertises is bridged into the runtime under a namespaced
    /// name; use
    /// [`McpStreamableHttpClient`](crate::mcp::McpStreamableHttpClient) directly
    /// when a host needs to apply its own allowlist before anything is
    /// registered.
    ///
    /// ```rust,no_run
    /// use mentra::{Provider, McpStreamableHttpServerConfig, Runtime};
    /// # async fn demo(provider:impl Provider + 'static) -> Result<(), Box<dyn std::error::Error>> {
    /// let runtime = Runtime::builder()
    ///     .with_provider_instance(provider)
    ///     .with_mcp_streamable_http_server(
    ///         McpStreamableHttpServerConfig::new("observability", "https://mcp.example.com/mcp")
    ///             .with_bearer_token("<token>"),
    ///     )
    ///     .build_async()
    ///     .await?;
    /// # let _ = runtime;
    /// # Ok(())
    /// # }
    /// ```
    pub fn with_mcp_streamable_http_server(
        mut self,
        config: McpStreamableHttpServerConfig,
    ) -> Self {
        self.mcp_configs
            .push(McpRegistration::StreamableHttp(Box::new(config)));
        self
    }

    /// Registers multiple Streamable HTTP MCP servers to connect to during build.
    pub fn with_mcp_streamable_http_servers(
        mut self,
        configs: impl IntoIterator<Item = McpStreamableHttpServerConfig>,
    ) -> Self {
        self.mcp_configs.extend(
            configs
                .into_iter()
                .map(|config| McpRegistration::StreamableHttp(Box::new(config))),
        );
        self
    }

    pub(super) async fn build_with_mcp(mut self) -> Result<Runtime, RuntimeError> {
        let configs = std::mem::take(&mut self.mcp_configs);
        let mut runtime = self.build()?;
        // Connect to MCP servers and register their tools.
        let mut outcomes = Vec::new();
        if !configs.is_empty() {
            let mut manager = McpManager::new();
            for config in &configs {
                let connected = match config {
                    McpRegistration::Stdio(config) => manager
                        .connect(config)
                        .await
                        .map_err(|error| error.to_string()),
                    McpRegistration::Sse(config) => manager
                        .connect_sse(config)
                        .await
                        .map_err(|error| error.to_string()),
                    McpRegistration::StreamableHttp(config) => manager
                        .connect_streamable_http(config)
                        .await
                        .map_err(|error| error.to_string()),
                };

                match connected {
                    Ok(bridged_tools) => {
                        let tools = bridged_tools.len();
                        for tool in bridged_tools {
                            runtime.handle.register_tool(tool);
                        }
                        outcomes.push(McpServerSummary {
                            name: config.name().to_string(),
                            tools,
                            error: None,
                        });
                    }
                    Err(error) => {
                        // Degraded mode: one unreachable server must not sink a
                        // session. Recorded rather than only printed, so a host
                        // can say which servers are live instead of a user
                        // wondering why a tool is missing.
                        eprintln!(
                            "Warning: MCP server '{}' failed to connect: {error}",
                            config.name()
                        );
                        outcomes.push(McpServerSummary {
                            name: config.name().to_string(),
                            tools: 0,
                            error: Some(error),
                        });
                    }
                }
            }
            // Store the manager in the app context for later use.
            runtime
                .handle
                .register_app_context(Arc::new(tokio::sync::Mutex::new(manager)));
        }

        runtime.mcp_servers = outcomes;
        Ok(runtime)
    }
}
