# Mentra

An agent runtime for building tool-using LLM applications with Rust. It is:

* **Composable**: Mentra gives you a runtime builder, provider abstraction, and
  async tool traits so you can assemble the agent loop you actually want.

* **Controllable**: Builtin policy and authorization hooks let you run
  permissive demos, fail closed, or inspect tool requests before execution.

* **Persistent**: Agents, teams, background work, and runtime state can live in
  a SQLite-backed store instead of disappearing after a single turn.

[![Crates.io][crates-badge]][crates-url]
[![Docs.rs][docs-badge]][docs-url]
[![MIT licensed][mit-badge]][mit-url]
[![Build Status][actions-badge]][actions-url]

[crates-badge]: https://img.shields.io/crates/v/mentra.svg
[crates-url]: https://crates.io/crates/mentra
[docs-badge]: https://img.shields.io/docsrs/mentra
[docs-url]: https://docs.rs/mentra
[mit-badge]: https://img.shields.io/badge/license-MIT-blue.svg
[mit-url]: ./LICENSE
[actions-badge]: https://github.com/oops-rs/mentra/actions/workflows/rust-ci.yml/badge.svg?branch=main
[actions-url]: https://github.com/oops-rs/mentra/actions/workflows/rust-ci.yml

[Crate README](./mentra/README.md) |
[Responses Coding Agent Guide](./docs/responses-coding-agent.md) |
[Inspection, ownership and rounds](./docs/adr/0009-inspection-ownership-and-rounds.md) |
[Conversation history and model context](./docs/adr/0008-conversation-history-and-model-context.md) |
[API Docs](https://docs.rs/mentra) |
[Examples](./examples) |
[Issues](https://github.com/oops-rs/mentra/issues)

## Overview

Mentra is a Rust runtime for applications where language models need to reason,
call tools, and keep working across turns. At a high level, it provides a few
major pieces:

* A runtime builder for wiring model providers, persistence, policies, skills,
  and host application state.

* Tool execution primitives, including builtin `shell`, `background_run`,
  `check_background`, `files`, `task`, and team coordination tools.

* Provider integrations for OpenAI, OpenRouter, Anthropic, Gemini, Ollama, and
  LM Studio, with streaming responses and normalized token usage reporting.

* Persistence and coordination for agents, subagents, teams, task boards,
  snapshots, memory compaction, and background notifications.

This repository is a small workspace:

* [`mentra/`](./mentra): the publishable runtime crate.
* [`mentra-provider/`](./mentra-provider): the publishable provider-core crate.
* [`examples/`](./examples): runnable examples built on top of the runtime.
* [`docs/`](./docs): design notes and feature-specific documentation.

When a release changes both crates, publish `mentra-provider` first and then
`mentra`. A runtime-only release publishes only `mentra`.

## Embedding Mentra

Use the defaults for built-in providers, MCP, file tools and SQLite.
For a custom provider, `default-features = false` keeps the agent loop,
policy, host tools, file-backed and volatile stores, and turn accounting.
See the [feature guide](./mentra/README.md#choosing-cargo-features).

A host can inspect a store without constructing a runtime. For example,
`FileRuntimeStore::new(root).reader().latest_turn_accounting(agent_id)`
requires only the `AgentStore` trait in scope. Building a runtime initializes
storage. Resuming a session claims and repairs that session. Use
`Runtime::recover_orphaned()` for an explicit sweep.

## Example

Add Mentra and Tokio to your `Cargo.toml`:

```toml
[dependencies]
mentra = "0.41.0"
tokio = { version = "1.50.0", features = ["macros", "rt-multi-thread"] }
```

Then, in your `main.rs`:

```rust,no_run
use mentra::{BuiltinProvider, ContentBlock, ModelSelector, Runtime};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let runtime = Runtime::builder()
        .with_provider(BuiltinProvider::OpenAI, std::env::var("OPENAI_API_KEY")?)
        .build()?;

    let model = runtime
        .resolve_model(BuiltinProvider::OpenAI, ModelSelector::NewestAvailable)
        .await?;

    let mut agent = runtime.spawn("Assistant", model)?;
    let message = agent
        .send(vec![ContentBlock::text(
            "Summarize why tool-using agents matter.",
        )])
        .await?;

    println!("{}", message.text());
    Ok(())
}
```

### Fresh provider scopes for rebuilt runtimes

A host rebuilding a private runtime can ask the current runtime for a cold,
independent provider session scope and feed it through the existing provider
instance seam:

```rust,no_run
use mentra::Runtime;

# fn rebuild(runtime: Runtime) -> Result<Runtime, Box<dyn std::error::Error>> {
let provider = runtime.fresh_provider_session_scope(None)?;
drop(runtime);
let replacement = Runtime::builder()
    .with_provider_instance(provider)
    .build()?;
# Ok(replacement)
# }
```

Cloning the returned scope shares it; calling `Provider::fresh_session_scope`
again splits it. Minting preserves provider configuration and reusable endpoint
knowledge while resetting provider-owned turn, response-chain, WebSocket, and
in-flight state. It performs no network I/O and does not implicitly prewarm a
connection. Hosts with a prewarm contract must retain their explicit warm
path over the concrete provider; this high-level scope solves cold freshness,
not provider-specific warming.

More examples can be found in the [`examples/`](./examples) workspace crate,
including:

* [`quickstart`](./examples/quickstart.rs): minimal single-agent setup.
* [`chat`](./examples/chat.rs): interactive, persisted runtime with skills,
  policies, and multiple providers.
* [`custom_tool`](./examples/custom_tool.rs): registering a custom tool with
  `ToolSpec::builder(...)` and `ToolExecutor`.
* [`subagent_tool`](./examples/subagent_tool.rs): disposable subagent
  delegation inside a tool.
* [`team_collaboration`](./examples/team_collaboration.rs): persistent teammate
  workflows.
* [`openai_oauth`](./examples/openai_oauth.rs): OpenAI OAuth-backed provider
  setup.

The builtin runtime shell uses `/bin/sh` on Unix hosts and `cmd.exe` on
Windows hosts. It is not a filesystem or network sandbox; use a custom
`RuntimeExecutor` or an outer container before granting a model shell access on
a normal host. The OpenAI OAuth example keeps `PersistentTokenStoreKind::Auto`
platform-native as well: macOS uses Keychain, while Windows and Linux use the
file-backed store.

## Getting Started

If you want to explore the workspace after cloning the repository, the quickest
path is the example crate.

Run the lightweight quickstart example:

```bash
cargo run -p mentra-examples --example quickstart -- "Summarize the benefits of tool-using agents."
```

Run the richer interactive example:

```bash
cargo run -p mentra-examples --example chat
```

The examples load environment variables from `.env` when available. Set
`OPENAI_API_KEY` for the OpenAI-backed quickstart, or `OPENAI_API_KEY`,
`OPENROUTER_API_KEY`, `ANTHROPIC_API_KEY`, and/or `GEMINI_API_KEY` for the
interactive chat example. You can also set `MENTRA_MODEL` to force a specific
OpenAI model instead of resolving the newest available OpenAI model.

## Getting Help

First, check the [crate README](./mentra/README.md) and the
[API documentation][docs-url]. If you want more implementation detail, the
[`docs/`](./docs) directory includes notes on file operations, memory, shell
safety, and parallel tool calls.

For release notes and migration guidance for the current tooling architecture,
see [CHANGELOG.md](./CHANGELOG.md).

If the answer is not there, please open an issue on the
[issue tracker](https://github.com/oops-rs/mentra/issues).

## Contributing

Thanks for helping improve Mentra.

Before sending changes, run the same checks as CI:

```bash
cargo +1.88.0 check --workspace --all-targets --all-features
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
cargo test -p mentra --no-default-features
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features
```

## Supported Rust Version

Mentra currently targets Rust 1.88 or newer.

## License

This project is licensed under the [MIT license](./LICENSE).

### Contribution

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in Mentra by you shall be licensed as MIT, without any additional
terms or conditions.
