# mentra-provider

The model protocol and provider adapters used by
[mentra](https://crates.io/crates/mentra). Hosts can use this crate on
its own for model types, streaming, tool schemas, the provider registry
and gateway selection.

## Choosing a build

```toml
[dependencies]
mentra-provider = { version = "0.12.0", default-features = false }
```

This build accepts a custom provider without linking an HTTP client.
Enable `http-providers` for built-in HTTP and SSE adapters.
`responses-websocket` and `responses-zstd` independently add the WebSocket
transport and compression. Both enable `http-providers`. The standard
build includes all three features.

## Implementing a provider

`Provider` is shared with Mentra 0.40. Supply `descriptor`, `list_models`
and `stream`. The default `send` collects the stream. A custom provider
can override `definition`, `capabilities`, native compaction and memory
summarization. A transport exposing lower-level sessions can also implement
`create_session` and `ProviderSession`.

Register a concrete provider, an `Arc` or a `ProviderSessionScope` with
`ProviderRegistry::register_provider_instance`. The registry captures the
descriptor at registration. Replacing a model keeps its position and
removes any embedding adapter tied to the old credentials.

A stateful provider should implement `fresh_conversation_scope` to isolate
each agent's response chain while retaining reusable transport resources.
`fresh_session_scope` mints independent session state for a new runtime.
Scope creation is synchronous and local.

Use `ProviderError::transport` and `ProviderError::decode` to retain typed
error sources. HTTP integrations can classify an already-read response
with `ProviderError::from_http_parts`.
