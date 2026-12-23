# Changelog

## 0.41.0 — 2026-12-23

This release reports a busy A2A agent as itself. `mentra-provider` stays at
0.12.0, and the minimum supported Rust at 1.88.

Breaking, for callers of `mentra::a2a`:

- `A2aRpcError::AgentBusy` reports a message an agent refused only because it
  is busy; the same message may be accepted once an earlier task settles. It
  is read from the `basisReason: "AGENT_BUSY"` marker `basis-a2a` puts in the
  error's `ErrorInfo` metadata, over both bindings, and only for
  `SendMessage` and `SendStreamingMessage`. Its `code()` is still -32004.
  Code matching `UnsupportedOperation` for a busy agent should match both:
  an agent that sends no marker is still reported as `UnsupportedOperation`.
- `A2aRpcError` is `#[non_exhaustive]`.

## 0.40.0 — 2026-12-21

This release pairs `mentra` 0.40.0 with `mentra-provider` 0.12.0.
Both support Rust 1.88. The standard adapter set stays enabled.

### Inspection and recovery

- Use `AgentStore::reader()` for listing, source replay, working history
  and cumulative turn accounting without building a runtime.
- Building a runtime initializes the store and propagates errors. It leaves
  live jobs and pending deliveries alone. Resume claims a single agent
  before recovery. Use `recover_agent` or `recover_orphaned` to repair
  abandoned work explicitly. Live writers block recovery and deletion.
- Back up the store and stop old writers before upgrading. SQLite records
  the owner of each in-flight team delivery. Custom stores must implement
  initialization, ID discovery, claimed recovery, writer binding and
  transactional task mutation. The old global recovery hook is replaced
  by `AgentRecovered`.

### Model and tool execution

- Use `with_provider_instance` and `register_provider_instance` for both
  host providers and built-in adapter instances. The two former
  registered-provider methods are removed. Implement the shared
  `Provider` contract with `descriptor`, `list_models` and `stream`.
  Shared instances retain their allocation. Each agent and gateway
  member can have an independent response chain.
- `ProviderError::transport` and `ProviderError::decode` preserve typed
  sources without a required HTTP client. Preset registration is infallible.
  Custom compaction engines now receive `CompactionModel<'_>`.
- The model budget counts stream opens, retries, local and remote summary
  passes, and resends after compaction. An overflow with no applicable
  summary returns the provider error without repeating the same request.
- One round decision governs steering, follow-ups, strategy and deferred
  work. Cancellation wakes pending work, including exclusive tools.
  A stop during strategy injection preserves the last answer.
- A failed run preserves non-replayable dispatches and nested work. Check
  `has_interrupted_turn` and continue from committed history. A task
  board mutation remains visible even when a later model request fails.

### Cargo features

With defaults off, hosts can supply their own provider and tools without
linking HTTP, Zstd, SQLite or the file editors. For the former no-default
configuration, enable `http-providers,builtin-files,mcp-client,responses-zstd`.
`a2a` and `mcp-client` work independently. Host tools retain workspace
path enforcement with or without `builtin-files`.

See the [migration guide](https://github.com/oops-rs/mentra/blob/v0.40.0/mentra/README.md#migrating-from-039)
and [architecture decision](https://github.com/oops-rs/mentra/blob/v0.40.0/docs/adr/0009-inspection-ownership-and-rounds.md).

## 0.39.1 — 2026-12-21

This patch restores Rust 1.88 builds with Tokio 1.55 and reduces the runtime
and benchmark dependency sets. The default transports, SQLite support, public
features and persisted journal format are unchanged. `mentra-provider` stays
at 0.11.1.

### Rust 1.88 compatibility

Mentra now lets Tokio use its standard synchronization backend by default.
[Tokio 1.55](https://github.com/tokio-rs/tokio/blob/tokio-1.55.0/tokio/Cargo.toml#L91)
selects `parking_lot` 0.13 when that optional feature is enabled. That release
requires Rust 1.95. Hosts can still opt in on a compatible toolchain.
If a Rust 1.88 build still resolves it, use `cargo tree -e features -i tokio`
to locate other dependencies enabling the feature.

### Dependency changes

- Keep bundled SQLite and full-text search. Drop the unused statement cache.
- Use OS randomness directly for session nonces and OAuth. The session ID
  format is unchanged. OAuth reports random-source failures through its I/O
  error variant. WebSocket builds still use `rand` through Tungstenite.
- Scope direct `base64` and `jiff` imports to OAuth and `libc` to Unix.
  The provider crate still uses `base64` and `jiff`.
- Slim the Criterion development dependency. The long-session benchmarks now
  release the original runtime before resuming and keep fixture preparation
  outside the resume and search measurements.

See [Choosing Cargo features](https://github.com/oops-rs/mentra/blob/v0.39.1/mentra/README.md#choosing-cargo-features)
for an HTTP-only transport configuration that retains SQLite sessions.

## 0.39.0 — 2026-12-20

Mentra now preserves the original conversation tree across compaction. Hosts
can recover turn usage and tool charges even if the process exited before
the corresponding notification.

**Back up the store before upgrading.** This release changes Rust APIs and
the persisted working snapshot. Rust 1.88 remains supported.
`mentra-provider` stays at 0.11.1.

### Host accounting

- Read `Runtime::latest_turn_accounting(agent_id)` or
  `Session::turn_accounting()`. Keep the returned `TurnId` and use
  `Runtime::turn_accounting(&id)` for later reads. Each checkpoint replaces
  the previous observation for that key. Identical inputs get distinct keys.
- `usage: None` means there was no reported sample. An all-zero sample is
  present and counts toward `usage_samples`. In-run compaction and delegated
  reports follow the runner's accounting rules.
- `tool_charges` counts accepted reservations, including nested dispatch.
  A child agent has its own tool budget. Keep linked child records until
  totals have been collected. Hosts own inbox IDs, external receipts, total
  limits and event delivery.

### History, context and memory

- Use `Session::replay()` or `Agent::transcript()` for source entries.
  `history()` returns the working messages for the selected branch.
  Compaction events count entries in the resulting view. Source history
  and archived branches retain their storage cost.
- Both summarizers receive bounded, paired tool evidence. Opaque host
  details, private reasoning and image payloads stay out. Volatile stores
  create no transcript snapshots. A retention limit of zero skips writing
  and pruning extra snapshots.
- Successful runs publish their summaries and original episode together.
  Automatic recall follows the active path. Explicit search remains
  agent-wide. Search indexing is best effort after finalization.
- Streaming previews update separately from full snapshots. A dropped
  future is recovered before the live agent reuses the path.

### Migration from 0.38.x

- `mentra::compaction::CompactionRequest::transcript_dir` and
  `transcript_path` on `CompactionOutcome`, `CompactionDetails` and
  `RuntimeHookEvent::MemoryCompactionProposed` now use `Option<PathBuf>`.
  Custom engines must honor `None`. The runtime owns source archives.
  `CompactionConfig::transcript_dir` remains a `PathBuf`.
- `AgentTranscript::new` links a fresh path in its supplied order.
  Custom `AgentStore` implementations must support checkpoint archival,
  reads and delegated turn links. A full-save fallback handles previews.
- File schema 1 and legacy SQLite journals remain readable. After the new
  runtime saves a working snapshot, older binaries cannot resume it.
  Restore the backup to downgrade. Earlier usage and previously removed
  source entries cannot be reconstructed.

See [the architecture decision and measurements](https://github.com/oops-rs/mentra/blob/v0.39.0/docs/adr/0008-conversation-history-and-model-context.md)
and [the Rust host example](https://github.com/oops-rs/mentra/blob/v0.39.0/mentra/README.md#recoverable-turn-accounting).

## 0.38.3 — 2026-12-18

Additive. mentra-provider is unchanged at 0.11.1.

- `DisposableSubagentTemplate::with_reasoning(Option<ReasoningOptions>)`
  sets the reasoning options a disposable child's turns are sent with, so a
  parent can run a child at a different effort than its own. It replaces only
  `config.provider_request_options.reasoning`; every other provider request
  option still comes from the parent. `None` clears the child's reasoning.
  A template that never calls it inherits the parent's reasoning.

## 0.38.2 — 2026-12-09

- Keep an assistant tool call and its results together during auto-compaction
  when child tool events are recorded between them. This prevents an orphaned
  tool result from causing HTTP 400 on the next Chat Completions request.
- Use AWS-LC as the Responses WebSocket TLS fallback in mentra-provider
  0.11.1. An already configured host provider still takes precedence.

## 0.38.1 — 2026-11-19

Additive. mentra-provider is unchanged at 0.11.0.

### A composing tool can dispatch several child calls at once

- `ToolContext::invoke_children()` takes a list of child calls and runs them
  as the dispatcher runs the calls of one model response. Adjacent calls to
  `ReadOnlyParallel` tools run together. Every other call runs alone, in
  order. Results come back in call order. Each call keeps its own admission,
  budget charge, result review and transcript record.
  `invoke_child()` is unchanged.

### A skill may carry frontmatter written for another harness

- A `SKILL.md` whose frontmatter nests a mapping or a list under a key with
  no value, such as a `metadata:` block, loads. The nested lines are skipped
  and the key reads as null.
- A `SKILL.md` field written as a block scalar, such as `description: >` or
  `description: |`, reads as text with YAML's folding and chomping.
- Either shape used to fail with `InvalidFrontmatter`, and one such file
  failed every skill load. `frontmatter::parse_flat_fields` is the reader.
  `frontmatter::parse` is unchanged and still refuses both.

## 0.38.0 — 2026-11-19

Breaking Rust API changes. Requires mentra-provider 0.11.0.

### Timestamps use Jiff

- `OpenAITokenSet.expires_at` uses `jiff::Timestamp`.
  `OpenAITokenSet::is_expired` and
  `OpenAIOAuthCredentialSource::with_refresh_skew` take
  `jiff::SignedDuration`. Refresh responses still calculate expiry from the
  returned token lifetime, and the refresh skew still applies.
- Saved credentials and model metadata accept legacy tuples and text
  timestamps within Jiff's supported range. Serialization writes the existing
  tuple format in UTC. Instants outside Jiff's range return a decode error.
- The A2A task-list REST filter takes `statusTimestampAfter` from the
  serialized request. The A2A client uses the existing crates.io `a2a-lf`
  requirement.

### Compaction keeps large turns moving

- Include the image token estimation fix from 0.36.2. Images and generated
  image results count as 1,600 tokens each instead of counting their
  serialized bytes.
- Include the repeated auto-compaction fix from 0.36.3. If the retained tail
  remains over budget after compaction, the next automatic compaction waits
  for half a threshold of new material.

## mentra-provider 0.11.0 — 2026-11-19

- `ModelInfo.created_at` changes to `Option<jiff::Timestamp>`. Existing
  serialized model metadata uses the compatibility described above.
- HTTP `Retry-After` dates use Jiff and retain the previous IMF-fixdate
  parsing rules, fractional waits, and immediate retry for dates in the past.

## 0.36.3 — 2026-11-19

Fix. mentra-provider is unchanged at 0.10.0.

### A turn that is over the threshold on its own keeps its steps

- Auto-compaction keeps the latest user turn and the open tool exchange
  verbatim. When those alone were over the threshold, no compaction could get
  under it, so one ran before every model request. Each one summarized away
  the step just taken, and the model repeated its last tool call until its
  deadline. Now, once an automatic compaction leaves the history over the
  threshold, the next waits until half a threshold more has built up.
  Dropping back under the threshold clears the wait. Compaction after the
  provider refuses a request as too long is unchanged.

## 0.36.2 — 2026-11-19

Fix. mentra-provider is unchanged at 0.10.0.

### An image no longer reads as hundreds of thousands of tokens

- `estimated_request_tokens`, which auto-compaction is checked against, now
  counts each image (and each generated image's result) as a fixed 1,600
  tokens instead of the JSON of its bytes. A 1.3 MB screenshot used to
  estimate at ~440,000 tokens. Compaction keeps the latest user turn, so a
  run holding it stayed over every threshold and compacted before each step.
  That summarized the turn's own progress away, and the model repeated its
  last step until its deadline. A history with no image estimates exactly as
  before.

## 0.37.0 — 2026-11-19

Additive. Requires mentra-provider 0.10.0.

### Tools can dispatch child calls in an active turn

- `ToolContext::visible_tool_specs()` lists the active turn's visible tools.
  Exclusive tools can use `ToolContext::invoke_child()` to dispatch child calls
  through the same scheduling, authorization, budgets, and result review as
  direct calls.
- `ReviewedToolResult` preserves text and structured JSON. Child starts and
  outcomes are recorded outside provider history. Terminal calls and stops end
  the enclosing evaluation. Interrupted compositions continue without replaying
  child calls.

## 0.36.1 — 2026-11-16

Additive. mentra-provider is unchanged at 0.10.0.

### A delegating host can give a child more rounds

- `DisposableSubagentTemplate::with_max_rounds` replaces the thirty model
  rounds a disposable subagent may take before its run fails with
  `MaxRoundsExceeded`. Thirty is right for a quick errand and too few for a
  child that reads a large change file by file: it ran out mid-read and
  returned nothing. The override bounds that child only; the parent's
  deadline, cancellation and shared token budget still apply. Zero is read
  as one. An un-overridden template still spawns exactly as
  `spawn_subagent` does.

## 0.36.0 — 2026-11-12

Breaking: `AgentConfig` gains the field `skill_profile`, so a struct literal
without `..Default::default()` needs it. `A2aError::HttpStatus` gains the
field `reply`; match it with `..`. `RuntimeHandle::skill_descriptions` and
`RuntimeHandle::load_skill` take the asking agent's `SkillProfile`.
mentra-provider is unchanged at 0.10.0.

### An agent may be allowed only some skills

- `AgentConfig::skill_profile` (`SkillProfile::all`, `SkillProfile::only`)
  narrows which registered skills one agent's model may reach, beside
  `tool_profile`. A skill outside it is left out of the list in the system
  prompt, and `load_skill` refuses it in the words it refuses an unregistered
  one. An empty allow-list also withdraws `load_skill` from that agent.
- Subagents and teammates start from their parent's profile;
  `DisposableSubagentTemplate::with_skill_profile` replaces a child's.
- `Runtime::skills` and `Runtime::skill_body` are a host's readers and still
  see every skill.
- A stored agent config from before this release allows every skill.

### A resumed session can restate what its agent may use

- `Session::set_tool_profile`, `set_skill_profile` and `set_profiles` (and the
  same on `Agent`) replace the stored profiles from the next request on.
  `set_profiles` writes both at once. A host that decides an agent's tools and
  skills per run calls it after `resume_session`, which by itself keeps what
  the first run stored.

### The A2A client keeps what a refusal said

- `A2aError::HttpStatus` carries the refused reply in `reply`, an
  `A2aHttpReply`: its headers (`header`, `headers`) and its body (`body`,
  `json`), the body cut to 64 KiB. A caller behind a gateway that names its
  refusals in a header and explains them in a JSON body can now show them.
  `header` returns a value only when it is a single visible-ASCII value;
  `headers` exposes the complete map. `A2aHttpReply::new` builds one, for a
  caller's own tests.
- The error's `Display` and `Debug` are unchanged and still show no server
  text; `A2aHttpReply`'s `Debug` prints sizes only. What a far end wrote
  reaches a log or a model only when a caller reads it on purpose.

## 0.35.0 — 2026-11-12

No breaking changes. Requires mentra-provider 0.10.0.

- Hosts can call OpenAI Decisions and TypeSafe System One (Jev) through
  `mentra::provider_core` for typed classification and scoring. These calls
  are explicit and remain outside agent-run budgets.
- SQLite background notifications drain in completion order even when jobs
  finish in the same second. Existing rows retain their previous ordering.

## mentra-provider 0.10.0 — 2026-11-12

- Add an OpenAI Decisions client with typed predicate, choice, and score
  questions, conversation and multimodal inputs, per-question refusals, and
  token-usage reporting.
- Add a TypeSafe System One client with Noul, Choice, Score, and Box questions,
  model discovery, structured state, and inline image assets. Images and long
  context require explicit opt-in; multipart image uploads are not supported.
- Both clients use caller-supplied credentials and expose request errors and
  retry hints without automatically retrying.

## 0.34.6 — 2026-11-09

- MCP stdio request deadlines now cover the writer queue, pipe write, flush,
  and reply. Cancelled calls release their waiters, and an interrupted write
  retires the connection so later requests cannot reuse a partial frame.
- Concurrent MCP Streamable HTTP calls that receive a 404 for the same expired
  session share a replacement handshake. A replacement becomes available after
  `notifications/initialized` completes.
- Resumed agents allocate background task IDs beyond their restored jobs,
  preserving prior tasks and pending notifications.
- `mentra::tool::tool_fn` registers typed async functions and closures as tools.
- Run deadlines and cancellation cover stalled provider streams after partial
  output. Dropping a command cleans up its pipe tasks and process tree.
- File-store replay recovers torn UTF-8 appends, and SQLite memory deletion
  preserves search entries belonging to other agents. The `read_only` runtime
  policy now requires an explicit write root for file writes.
- History projection, capped file search and paging, volatile memory ranking,
  and A2A request assembly do less copying or scanning.
- Require mentra-provider 0.9.11.

## mentra-provider 0.9.11 — 2026-11-09

- Decode HTTP event streams incrementally and borrow single-line SSE payloads.
- Dropping a Responses WebSocket stream retires an unfinished connection.
  Stateful and Hybrid requests chain from the last completed response.
- Enable TLS for Responses WebSockets while honoring a host-installed rustls
  crypto provider.
- Count compact structured tool-result bytes without building a JSON string.
- Drop Strum from the standalone provider and trim unused dependency features.

## 0.34.5 — 2026-11-05

No breaking changes. mentra-provider 0.9.10.

- Require mentra-provider 0.9.10: a gateway ring leaves a gateway that
  accepts a request and then goes silent, instead of waiting out the
  stream's five-minute idle timeout on it.

## mentra-provider 0.9.10 — 2026-11-05

- `GatewayRing` judges a streamed call by the member's first event from the
  far end, not by the stream being opened. A websocket member returns its
  stream once the request frame is out, so a gateway that then said nothing
  counted as a success, reset its streak, and was never left.
- An error before that first event is the member's counted failure and the
  call's error, so the runtime retries it like a refused request.
- New `GatewayRing::first_event_timeout` (`with_first_event_timeout`):
  silence past it rotates the ring at once and finishes the call on the next
  member. It defaults to `GatewayRing::DEFAULT_FIRST_EVENT_TIMEOUT` (60s,
  capped by the stream idle timeout) on the Responses and Anthropic Messages
  wires, which acknowledge a request before the model starts, and to `None`
  on Chat Completions and Gemini.
- No breaking changes.

## 0.34.4 — 2026-11-04

No breaking changes. mentra-provider 0.9.9.

- Require mentra-provider 0.9.9: a run no longer fails on its first model
  request after the Responses websocket sat idle long enough for the
  gateway to close it.

## mentra-provider 0.9.9 — 2026-11-04

- A Responses websocket the server closed while idle between requests is
  redialed before the next request. It used to look open, and the request
  sent on it failed as `MalformedStream("Connection closed normally")`.
- The request frame is sent before the event stream is returned. A send that
  fails on a closed or broken socket delivered nothing, so it is now the
  call's `ProviderError::Retryable` — which the runtime's request retry sends
  again on a new connection — rather than a failure inside the stream.
- No breaking changes.

## 0.34.3 — 2026-10-28

No breaking changes. mentra-provider 0.9.8.

- `mentra::provider::RequestFields` re-exports the provider type for hosts
  that build their own OpenAI-wire provider with request fields.
- Require mentra-provider 0.9.8.

## mentra-provider 0.9.8 — 2026-10-28

- `ChatCompletionsProvider::with_request_fields` and
  `ResponsesProvider::with_request_fields` add host-chosen top-level fields
  to every request body, over HTTP and as a websocket `response.create`: a
  parameter a gateway or vendor takes that mentra does not model, such as
  LiteLLM's `extra_body`. Embedding requests are unaffected.
- Fields only add. A request on which mentra already set one of them fails
  with `ProviderError::InvalidRequest` naming the field, before anything is
  sent, rather than either value silently winning.
- No breaking changes.

## 0.34.2 — 2026-10-28

No breaking changes. mentra-provider 0.9.7.

- The split coding tools (`read`, `write`, `edit`) declare plain object
  parameter schemas with no root `anyOf`/`oneOf`. Gemini and xAI refuse a
  whole request whose tool parameters are a root union, so any run that
  offered these tools failed on them, even a plain question. The
  `path`/`file_path` and `edits`/`old_string`+`new_string` alternatives are
  now stated in property descriptions; the input parser still enforces them.
  A test keeps every built-in tool schema a plain object at the root.
- Require mentra-provider 0.9.7, which tolerates Responses reasoning events
  without `summary_index` (LiteLLM's Gemini bridge).

## mentra-provider 0.9.7 — 2026-10-28

- The Responses stream parser accepts reasoning summary and reasoning text
  events without `summary_index`/`content_index`, reading a missing index as
  0. LiteLLM's Responses bridge omits them for Gemini, which failed the whole
  stream with "missing field `summary_index`".
- No provider API or feature changes.

## 0.34.1 — 2026-10-27

No breaking changes. mentra-provider 0.9.6.

- Shell scheduling reads its fixed exclusive execution category directly,
  avoiding reconstruction of the tool's JSON schema on each category lookup.
  Approval previews, command execution, and scheduling classification are
  unchanged.
- `ToolContext::progress` and `ParallelToolContext::progress` return an owned
  `ToolProgress` handle for work that outlives its tool call ([#67](https://github.com/oops-rs/mentra/issues/67)).
  Updates reach the parent's event stream and synchronous taps immediately,
  retaining the tool call's identity. They remain transient: they do not add
  model context, cause another round, or keep a run alive.
- Require the patched provider 0.9.6 and Tokio 1.53.3 dependency floors.

## mentra-provider 0.9.6 — 2026-10-27

- Require Tokio 1.53.3 and zstd 0.14.3 or newer to exclude the affected
  AsyncFd and compression implementations reported in [#70](https://github.com/oops-rs/mentra/issues/70).
- No provider API, feature, or runtime implementation changes. Mentra 0.34.0's
  existing provider requirement also accepts this patch. Applications with
  lockfiles must update their resolved provider
  and transitive dependencies to receive the fixes.

## 0.34.0

No breaking changes. mentra-provider 0.9.5.

### A ring that is easy to log and easy to mix

- `GatewayRingEvent` and `GatewayMemberRef` implement `Display`: one line per
  event, naming each member by its position and label, so an observer is
  `|event| log("{event}")` rather than a `match` every host writes again.
- `StripModelPrefix` wraps a provider so a namespaced catalog id
  (`openai/gpt-5.6-sol`) reaches it bare (`gpt-5.6-sol`) — a relay in front
  of one vendor beside a unified gateway in the same ring. Only the id is
  touched, on every request shape that carries one and through fresh scopes;
  an id without the prefix passes through for the relay to judge.

## 0.33.0

Breaking: `RunOptions` gains a public `locals` field, so a struct literal
without `..RunOptions::default()` needs it.

### A run can carry who it works for

- `RunLocals` is a typed, copy-on-write map of values a host attaches to one
  run — `RunOptions::with_locals`, or the `locals` field — and a tool reads
  back with `ToolContext::run_local::<T>()` (and
  `ParallelToolContext::run_local`). It is the per-run sibling of
  `app_context`: one runtime and one toolset can serve many callers, each
  run's tools seeing that run's caller, without a toolset per caller or a
  side table keyed by agent id.
- `RunOptions::child` carries it, so a delegated run's tools — the `task`
  intrinsic's included — read what the delegating run's tools read.

## 0.32.0

No breaking changes.

### A tool can leave something for the next round

- `ToolContext::deferred` (and `ParallelToolContext::deferred`) hands a tool
  a `Deferred` handle — `Clone + Send + 'static` — that reaches its agent
  after the call has returned. What it pushes is applied at the agent's next
  round boundary, before the model is asked again: a `DeferredItem::Context`
  message as canonical context, a `DelegationResult` with its artifact and
  edge as the `task` intrinsic records one, and a `SubagentFinished` that
  settles a registered child and announces it on the parent's stream. This
  is `background_run`'s notification path, generalized for anything a tool
  starts and does not wait for. `Runtime::deferred(agent_id)` hands out the
  same handle from outside a tool call.
- A run does not return on an answer the model has not seen: an item that
  lands after the model's last message runs one more round, under the run's
  own bounds. A background command's notification still waits for the next
  run, as before.

## 0.31.0

Breaking: `ToolOutput` gains a public `images` field, so a struct literal
needs it; one built with `ToolOutput::text`/`structured` is unaffected.
`A2aSend` and `A2aRequest` are no longer `Eq` (still `PartialEq`), because
the parts they now carry are not.

### A tool can show the model an image

- `ToolOutput::with_image` (and `images`) shows images to the model after the
  round's tool results, in the same turn. Every wire mentra speaks takes a
  turn's tool results first and images after them, so no provider carries an
  image inside a tool result. A result a post-execution hook turns into an
  error drops its images.
- `read` (and the `files` tool's `read` operation) shows PNG, JPEG, GIF and
  WebP files as images, up to 5 MiB, where it refused them as not UTF-8.
- `A2aSend::with_part` (and `parts`) sends parts after the message's text —
  a file as a `raw` part with its name and media type. A message of parts
  alone sends no empty text part.
- `remote_files` and `reply_files` give the file parts — inline bytes or a
  URL — of what a task or a reply says, from the same messages and artifacts
  `remote_output` shows. The text still summarizes each file; these are the
  files themselves, for a caller that keeps them.
- `ToolContext::read_file_bytes` / `write_file_bytes` (and the same on
  `ParallelToolContext`) let a tool read or write a file for the agent under
  the file tools' own policy: resolved against the agent's working
  directory, authorized against the runtime's read or write roots, and a
  refusal reported as the same `AuthorizationDenied` hook event. A tool that
  sends a workspace file somewhere, or saves one it was handed, no longer has
  to go around the roots to do it.
- `mentra::media` names what kind of file some bytes are: `media_type` asks
  the bytes' signature, then the name's extension, then whether they are
  UTF-8; `is_viewable_image`, `is_textual`, `extension_for` and
  `safe_file_name` (a sender-chosen name reduced to one safe path component)
  answer the questions a file crossing a boundary raises.

## 0.30.1

### A2A requests carry metadata

- `A2aClient::send_message_with_metadata` and
  `send_streaming_message_with_metadata` send request metadata
  (`params.metadata` over JSON-RPC, the body's `metadata` over HTTP+JSON),
  beside the message rather than in it. An agent reads it for what is about
  the call rather than the conversation — which product a question concerns,
  say. `send_message` and `send_streaming_message` are unchanged and send
  none.
- `A2aSend::with_request_metadata` (and its `request_metadata` field) carries
  the same through `exchange` and `submit`, beside the message's own
  `metadata`, which stays where extensions put theirs. No breaking changes:
  `A2aSend` is non-exhaustive and built with its methods.

## 0.30.0

Breaking: `AgentEvent` gains `SubagentResumed`, so an exhaustive match on it
needs a new arm. `SKILL.md` frontmatter is read by mentra's own flat parser
rather than a YAML library; a frontmatter block that used YAML beyond
`key: value` lines — a list, a nested mapping, a block scalar — is now
refused with a message saying so, where it was silently ignored before.

### Frontmatter is mentra's, and flat ([#66](https://github.com/oops-rs/mentra/issues/66))

- `mentra::frontmatter` is public: `scan` splits a markdown file at its
  `---` delimiters (byte-order mark and CRLF understood, an unterminated
  block an error, an empty block distinct from none), `parse` reads the flat
  `key: value` block into `Fields` (plain, double- and single-quoted values,
  `true`/`false`, `#` comments), and `quote` writes a value `parse` reads
  back exactly. Every convention built on this shape — `SKILL.md` here,
  templates and memories in basis — needed strings and booleans and nothing
  more, so the YAML dependency, and the archived C-library port under it
  (RUSTSEC-2024-0449), is gone.

### A subagent run again is resumed, not spawned twice

A tool that keeps a child and runs it for another turn registers it again
([#65](https://github.com/oops-rs/mentra/issues/65)). That used to push a
second entry into the parent's snapshot and announce a `SubagentSpawned`
observers had already seen.

- `ToolContext::register_subagent` on an id the parent already holds takes
  that entry back to `Running` instead of adding one, and emits
  `AgentEvent::SubagentResumed`; a session maps it to `TaskUpdated` with
  status `running`. The first registration is unchanged.

## 0.29.0

Breaking, in summary — each is detailed below: `A2aRequest`, `A2aError` and
`A2aSend` are `#[non_exhaustive]` (build requests with `A2aRequest::send` /
`resume` or `A2aSend`), `A2aLimits` gains two fields, and `RuntimeError` gains
`NoInterruptedTurn`, so an exhaustive match on it needs a new arm.

### A crash mid tool round is recovered as interrupted, not finished

Recovery used to keep the transcript of any run that had committed an
assistant message, so a process that died while tool calls ran came back with
calls nobody answered (which providers refuse) and no resumable turn
([#64](https://github.com/oops-rs/mentra/issues/64)).

- A run counts as finished only when its last committed message is an
  assistant message with no unresolved tool calls. A run that committed
  nothing the model said still rolls back, and `resume()` replays its prompt.
- Otherwise each unresolved call is closed with an error result saying the
  process stopped while it ran, its effect is unknown, and the state should be
  checked before repeating it. No call is re-executed. The transcript, real
  tool results included, is kept.
- `Agent::has_interrupted_turn()` and `Session::has_interrupted_turn()` say
  whether a resumed agent is in that state.
  `Agent::continue_interrupted(options)` and
  `Session::continue_interrupted(options)` continue the turn from the
  transcript's end without appending a user message, with the same run
  checkpoint, events and rollback as `run`. A continuation that fails stays
  continuable; one that finishes clears the state. Without an interrupted
  turn they fail with the new `RuntimeError::NoInterruptedTurn`.
- Persisted state gains an optional `interrupted_turn` marker, written only
  when set. State older versions wrote loads unchanged, and a transcript they
  left ending in unanswered calls is repaired on load.

### Re-capturing a tool's description

- `Runtime::refresh_tool_descriptors` (and `ToolRegistry::refresh_descriptors`)
  re-reads every registered tool's descriptor, on every layer, and reports
  whether any changed ([#62](https://github.com/oops-rs/mentra/issues/62)). A
  descriptor is captured once at registration; this is for a tool whose
  description is computed from state that changes while it stays registered.
  Each registration keeps its identity, so its owner, its guard and a
  terminal-tool gate still match it, and a refresh never renames one.

### A2A spoken in full

The A2A client speaks every v1.0 method over two bindings, and the exchange
settles by streaming ([#63](https://github.com/oops-rs/mentra/issues/63)).

- **The HTTP+JSON binding** beside JSON-RPC. `A2aClient::connect` selects
  the first interface, in the card's own order, whose binding is `JSONRPC` or
  `HTTP+JSON` and whose protocol major is 1 — a 1.1 interface is now spoken
  to, as 1.0, since every request says `A2A-Version: 1.0` — and sends the
  interface's `tenant` on every request (a path prefix over HTTP+JSON).
  Paths follow the normative `a2a.proto`; an HTTP+JSON error is read from
  its `google.rpc.Status` `ErrorInfo` reason into the same `A2aRpcError`
  JSON-RPC errors use. `A2aClient::binding` and `A2aClient::tenant` say what
  was chosen.
- **Streaming.** `send_streaming_message` and `subscribe_to_task` return an
  `A2aEventStream` of `StreamResponse`s over SSE, each event bounded by the
  new `A2aLimits::max_event_bytes` and the stream by
  `A2aLimits::stream_idle_timeout` (defaults: the reply bound, and 60s).
  `SubscribeToTask` is a `GET`, as `a2a.proto` binds it; the specification's
  prose table says `POST`, so a 405 is asked once more by `POST`.
- **Every other method:** `list_tasks`, `create_push_config`,
  `get_push_config`, `list_push_configs`, `delete_push_config` and
  `get_extended_card`. `connect` fetches the extended card when the public
  card declares one and credentials are configured, and uses it as
  `card()`; if that fails the public card is kept and the failure is
  reported by `A2aClient::extended_card_status()` rather than failing the
  connection. A push config carrying a `token` or `authentication` is held
  to the plaintext-credentials rule configured headers are
  (`A2aError::PlaintextPushCredentials`). `TaskPushNotificationConfig`'s
  derived `Debug` prints those credentials, so never log one.
- **Ids a path cannot carry** — empty, `.` or `..` — are refused before
  anything is sent, on both bindings, as `A2aError::InvalidId`.
- **The exchange settles by streaming** when the card declares
  `capabilities.streaming`: `settle` subscribes to the task, applies its
  events, and reports each status message as progress. A stream that is
  refused, drops, falls idle or fails hands over to polling `GetTask` from
  where it left off, with one progress line saying why; no path resends the
  message. `submit` and `settle`
  split exactly as before.
- **Metadata and extensions on a message.** `A2aSend` carries `metadata`
  and `extensions`; the extensions are listed in the message and activated
  in the `A2A-Extensions` header. A malformed URI is refused before
  anything is sent, as `A2aError::InvalidExtensionUri`.
- **Non-text parts** render inside the remote agent's frame: a data part as
  indented JSON, a file by name, media type and size, with inline textual
  contents (`text/*`, JSON, XML, YAML) shown.

Breaking, for callers of `mentra::a2a`:

- `A2aRequest::Send { text, task_id, context_id }` is now
  `A2aRequest::Send(A2aSend)`, and `A2aRequest` is `#[non_exhaustive]`.
  Build one with `A2aRequest::send(text)`, `A2aRequest::resume(task_id)`, or
  `A2aSend::new(text).with_task_id(..).with_context_id(..)` and `.into()`.
  `A2aSend` is a `#[non_exhaustive]` struct with readable fields and
  builder methods rather than a struct variant because metadata and
  extensions were the second time this shape grew: constructors are the
  form a new field does not break.
- `A2aError` is `#[non_exhaustive]` and gains `EventTooLarge`,
  `StreamIdle`, `NotAStream`, `InvalidExtensionUri`,
  `PlaintextPushCredentials` and `InvalidId`.
- `A2aLimits` gains `stream_idle_timeout` and `max_event_bytes`; a literal
  that ends in `..A2aLimits::default()` is unaffected.

### Cards the official SDKs write

- A v1.0 card whose security requirement has no scopes —
  `{"schemes": {"bearer": {}}}`, what proto3 JSON writes and the official
  Python SDK sends — now connects. `a2a-lf` 0.4.1 refuses that shape, so the
  missing list is restored before the card, public or extended, is decoded.

## 0.28.7

### A tool for one agent, and the A2A exchange as data

Both additive; closes [#61](https://github.com/oops-rs/mentra/issues/61).

- `Agent::register_tool` and `Session::register_tool` register a tool for
  that agent alone, on the registry's exact-agent layer: under its name the
  agent is offered — and resolves — that tool, while every other agent on the
  runtime keeps the audience or global one. The layer existed and was
  ordered above the other two; only `read_tool_result` could reach it. It is
  what a host sharing one runtime among several callers needs when two of
  them share an audience but must not share a tool's description — the same
  handler, telling each caller about its own remote agents, say. The
  registration is live-only: dropped with the agent or session, not
  persisted, and not inherited by subagents.
- `mentra::a2a::exchange` is the submit → poll → settle loop behind
  `A2aAgentTool`, returning data instead of text:
  `A2aRequest::{Send, Resume}` in, `A2aExchange::{Reply, Settled,
  StillWorking}` out, `A2aExchangeError::{Send, Poll, Abandoned}` when there
  is no outcome. The bounds, stop and cancel rules — and the best-effort
  cancel when the future is dropped — are the tool's, unchanged. A host
  offering a remote agent through a tool of its own drives the same loop and
  writes its own guidance about what to call next. Its two halves are public
  too — `submit` (send, or read an existing task, and return at once with
  `A2aSubmitted::{Reply, Task}`) and `settle` (poll that task under the same
  rules) — so a host that persists its conversations can record a task the
  moment it exists, and a process that dies mid-wait resumes it rather than
  sending the work again.
- `remote_output`, `remote_reply` and `card_summary` frame a remote agent's
  words between the delimiter lines, clipped to the output bound, and
  summarize its card, exactly as the bridged tool does; `is_settled` and
  `state_name` are public beside them.
- `A2aAgentTool` is rebuilt on all of the above. Its name, description,
  input, output text and details are byte-for-byte what they were.

## 0.28.6

### Remote A2A agents, behind the `a2a` feature

- A default-off `a2a` feature adds `mentra::a2a`, a client for
  [A2A v1.0](https://a2a-protocol.org/v1.0.0/specification) — the protocol one
  agent uses to hand work to another whose insides it cannot see. It speaks
  the JSON-RPC binding over the `reqwest` 0.12 already linked, and takes only
  the wire types from the official `a2a-lf` crate (re-exported as
  `mentra::a2a::types`): the official client crate pulls tonic, prost, a
  vendored `protoc` and `reqwest` 0.13. With the feature off, the dependency
  tree is unchanged.
- `A2aClient::connect` fetches the Agent Card — from
  `/.well-known/agent-card.json` when `A2aAgentConfig::url` is a bare origin,
  from the URL itself when it has a path — and selects the first `JSONRPC`
  interface at protocol 1.0, refusing a card that offers none rather than
  speaking a binding or version it does not implement. `send_message`,
  `get_task` and `cancel_task` each carry `A2A-Version: 1.0`, which the
  reference server refuses a request without.
- Headers are `SecretString`s held to the MCP HTTP transports' rule —
  refused over plaintext to a non-loopback host unless
  `allow_plaintext_credentials` — and the rule is applied again to the
  endpoint the card names, because that URL is the remote side's choice.
  Agent names follow the MCP server-name rules. Replies are bounded in time
  and size, redirects are not followed, A2A and JSON-RPC error codes map to
  `A2aRpcError`, and no error carries server text or a header value. A
  `SendMessage` that may have been accepted but was never answered is
  `A2aError::SendIndeterminate`, never a plain failure: resending it would
  start a second task.
- `A2aAgentTool` bridges one agent into the roster as `a2a__{agent}`. It
  takes `{message?, task_id?, context_id?}`, submits with `returnImmediately`,
  and polls `GetTask` until the task is terminal, needs input or
  authorization, or `A2aLimits::max_wait` passes. A task still working at the
  bound comes back with its ids and the instruction to call again with
  `task_id` alone, so a long task costs more calls rather than a second task.
  The remote agent's words are returned between delimiters naming it, with
  non-text parts summarized; the task's ids and state also ride on
  `ToolOutput::details`.
- The tool declares `External` side effects, `Delegation` execution and
  approval, and `Ephemeral` durability. A cancelled run cancels the remote
  task; a run asked to stop hands it back still running; a dropped call
  cancels it best-effort.

## 0.28.5 / mentra-provider 0.9.4

### Every agent gets its own conversation on its provider

- A registry hands out one `Arc<dyn Provider>` per provider, and a
  `ResponsesProvider` hands every session it makes an `Arc` of the same state.
  So `latest_response_id` and `turn_state` — both answers about one exchange —
  were shared by every agent in the process. A host running a conversation per
  chat had each chat reading and overwriting the others'. 0.28.4 stopped the
  chain head from being *sent* by default; this stops it from being shared.
- `Provider::fresh_conversation_scope` is the narrow half of
  `fresh_session_scope`: it separates the state that describes an exchange and
  keeps the state that describes the endpoint. `ResponsesSessionState` is now
  two pieces so that is expressible — a connection half (cached websocket, the
  decision to stop dialing one) behind an `Arc` that scopes share, and a
  conversation half (chain head, turn state) that they do not.
- Keeping the socket shared is deliberate. A host that mints an agent per turn
  would otherwise pay a fresh handshake per turn, and a socket describes the
  endpoint rather than the exchange. Requests on two conversation scopes still
  serialize behind one connection; `fresh_session_scope` still separates that
  too and its contract is unchanged.
- `Agent::new` and `Agent::from_loaded` mint the scope, so every path that
  builds an agent is covered — session, resume, spawn, subagent — as does
  `set_model`, which replaces the provider outside both. A provider that does
  not implement the method keeps the scope it was handed; minting is local and
  synchronous, and the one defined refusal says the provider holds no
  per-conversation state, which is true of every provider that does not chain.
- A host that kept a clone of a registered provider to prewarm its connection
  still prewarms the connection the run uses. What that clone no longer
  observes is the run's response chain, because that is now the run's own.

### A host can state the Responses state mode once, for the runtime

- `RuntimeBuilder::with_responses_state_mode` sits beside
  `with_responses_transport` and works the same way: a runtime-level choice
  replaces what the request carried, and stating nothing leaves each agent's
  own options to decide. It applies to the turn request and to compaction,
  which is a provider request like any other.
- Before it, a host that wanted `Hybrid` or `Stateful` had to state a complete
  `ProviderRequestOptions` on an agent — restating reasoning and everything
  else beside it to change one field.
- `Runtime::responses_state_mode` reads it back, for the same reason the
  transport's reader exists: a transport and a state mode otherwise reach only
  the requests a runtime sends, leaving a host with no way to report its own
  configuration.

## 0.28.4 / mentra-provider 0.9.3

### Responses requests no longer chain a `previous_response_id` by default

- `ResponsesStateMode::ReplayOnly` is now the default; it was `Hybrid`.
- Hybrid was never a replacement for the replay, only an addition to it. A
  request built here carries its whole transcript in `input`, and nothing
  removes the items the chained response already holds — so an endpoint that
  honours the id was handed that context twice.
- The chain head is a property of the session scope, not of a conversation.
  One `ResponsesProvider` hands every session it makes an `Arc` of the same
  state, so a host running several conversations through one provider chained
  each request from whichever conversation answered last. Against an endpoint
  that refuses the id, that is a refused request and a resend on every turn —
  0.28.2 made it recoverable, and it should not have been happening at all.
  Against one that honours it, it is another conversation's context prepended
  to this one's answer.
- `Hybrid` and `Stateful` are unchanged and still selected the same way,
  through `ProviderRequestOptions::responses.state_mode`. A caller states one
  when it knows both halves: that it sends only what the chain does not
  already hold, and that its session scope follows the conversation
  (`ResponsesProvider::fresh_session_scope`).
- mentra's runtime is a replaying host — it sends the projected transcript on
  every request — so this is the correct default for it and for everything
  built on it.

## 0.28.3

### A lost MCP SSE stream no longer costs the server for the life of the process

- The legacy HTTP+SSE client never reconnected, because a `tools/call` may
  have side effects and must not be retried. That rule covered more than it
  needed to. A call registered on a session that then ended may have run; it
  is still reported as `RequestIndeterminate` and is never sent again. A call
  that *finds* the session already ended was never sent at all, so the client
  now opens a new stream, repeats `initialize`, and sends the call there for
  the first time.
- This matters because sessions end for reasons that say nothing about the
  server. The reference TypeScript SDK's SSE transport sends no heartbeat, so
  `stream_idle_timeout` (300 s by default) retired the stream after the first
  quiet spell, and a host that connects once at startup then saw every later
  call fail with `StreamClosed` until it restarted.
- The redial is lazy and serialized: nothing is dialed until a call needs it,
  and calls that find the stream lost together share one new session. It does
  not list tools again, so the roster a host bridged at connect time stands. A
  redial that fails fails the call that asked for it; the next call tries
  again. JSON-RPC ids are not reused across sessions.
- `McpSseClient::shutdown` is final: a shut-down client never dials again, and
  a call made after it now fails with `McpSseError::Shutdown` rather than
  `StreamClosed`.
- Stream silence is counted from the last bytes read or the newest unanswered
  request, whichever is later. A call arriving late in a quiet spell used to be
  failed — as indeterminate — by an idle timer that had started before the
  call existed.
- mentra-provider is unchanged and stays at 0.9.2.

## 0.28.2 / mentra-provider 0.9.2

### A refused `previous_response_id` no longer wedges the websocket transport

- In Hybrid state mode, HTTP+SSE already recovered when an endpoint refused
  the `previous_response_id` a request chained from: it dropped the id and
  resent once. The websocket transport did not. There the refusal arrives as
  an `error` frame after the upgrade, so it surfaced as an item of the event
  stream, and the refused id stayed the chain head, because only a response
  that starts ever replaces it. Every later request chained from it and was
  refused again ("Invalid previous_response_id.") until the process
  restarted.
- A Hybrid websocket request that chains an id now reads to the first item
  that is not `ResponseHeaders` before `stream` returns, the way HTTP waits
  for its status. If that item is a refusal the existing classifier
  recognises, the id is dropped and the request is resent exactly once
  without it. The transport had already closed the connection that carried
  the refused request, so the resend dials a new one. Anything else is handed
  back with every item already read put back in front, in order. The resend
  carries the same `input`: the transcript is replayed in full whether or not
  an id is attached.
- Stateful mode stays strict on both transports: the refusal reaches the
  caller and nothing is resent.
- On both transports and in every state mode, a refused id is now forgotten
  whether or not the request is resent, so the next request cannot repeat
  the failure. A Stateful HTTP refusal used to leave it in place. Only the
  refused id is dropped: if another response has already become the chain
  head, that newer id stays.

## 0.28.1 / mentra-provider 0.9.1

### A ring of gateways behind one provider

- `mentra_provider::gateway_ring::GatewayRing` is a `Provider` whose members
  are providers. Every call goes to one *current* member; when that member
  keeps failing the ring rotates to the next and finishes the same call there.
  The runtime above sees one provider with one descriptor, and its own retry
  loop is untouched: each retry lands on the ring, the ring counts it, and
  the rotation happens inside the attempt that crosses the threshold.
- Members are whole providers, not URLs, because two gateways rarely accept
  the same key. Each keeps its own session state, so no Responses
  continuation id crosses from one gateway to another. Members **must front
  the same upstream provider serving the same model**: a rotation replays
  the transcript, and one vendor's reasoning items replayed to another's
  endpoint are refused.
- `GatewayRingPolicy` says when to leave and whether to come back:
  `failure_threshold` consecutive counted failures rotate (default 5), and a
  `cooldown` (default a minute) drifts the ring back to the preferred member
  once it has rested, on probation — one failed probe sends it straight back.
  `GatewayRingPolicy::sticky()` never drifts back. A `4xx` other than a rate
  limit or a timeout rotates at once: the wrong key or a rejected shape will
  not improve by being asked again. A request's own fault — too long,
  malformed, an unsupported capability — is returned as-is and moves nothing.
- `GatewayRing::with_observer` reports every counted failure, rotation,
  return, and recovery as a `GatewayRingEvent` for the host's logs.
- `fresh_session_scope` mints fresh member scopes but shares the ring's
  memory of who is answering: a gateway that is down is down for every
  conversation.

### A failed Responses stream is retryable when the failure is the provider's

- `response.failed` and stream `error` events used to map to
  `ProviderError::MalformedStream` unconditionally, which the runtime treats as
  terminal: no in-stream retry, no model fallback. That is right for a request
  the caller must fix (`invalid_prompt`, a bad parameter) and wrong for a
  failure that is the provider's own. An event whose error `code` is
  `server_error`, `rate_limit_exceeded`, `overloaded`, `timeout`, or
  `upstream_error` — or one with no code whose message reports a transport
  failure (a relay's "Upstream websocket read failed … Connection reset")
  — now maps to `ProviderError::Retryable`. Every other failed response
  still surfaces as `MalformedStream`.
- `ResponsesErrorBody` now reads the event's `code` alongside `message`.
- The stream-level `error` event is now actually recognised: its enum variant
  lacked `#[serde(rename = "error")]`, so a `"type": "error"` frame fell
  through to `Unknown` and the stream went quiet instead of failing. Both the
  API's flat `code`/`message` shape and a wrapped `error` object are read.

## 0.28.0 / mentra-provider 0.9.0

### Removed the `RegisteredProvider` alias

- **Breaking:** `mentra_provider::RegisteredProvider` is removed. It was a bare
  `pub use Provider as RegisteredProvider;` with no callers outside the crate's
  own provider impls; use `Provider`.

### Folded `ModelCatalog` and `ProviderSessionFactory` into `Provider`

- **Breaking:** the `ModelCatalog` and `ProviderSessionFactory` traits are
  removed; `list_models` and `create_session` are now required methods on
  `Provider` itself. Every implementor in the workspace already implemented all
  three traits on the same type, and neither trait was ever used as a `dyn` type
  or a generic bound. External implementors merge their two impl blocks into
  their `Provider` impl.

### Removed the unread `RetryPolicy` provider config

- **Breaking:** `mentra::RetryPolicy` / `mentra_provider::RetryPolicy` and the
  `ProviderDefinition::retry` field are removed. No code in the workspace ever
  read the policy; per-run retry behavior is configured with
  `RunOptions::provider_retry` (`mentra::runtime::ProviderRetry`) and is
  unchanged. Serialized `ProviderDefinition` JSON carrying a `retry` key still
  deserializes (the key is ignored).

### Removed two unused OAuth credential-source constructors

- **Breaking (feature `openai-oauth`):**
  `OpenAIOAuthCredentialSource::from_default_persistent_store` and
  `::from_default_persistent_store_or_authorize` are removed. Both were
  one-line defaults with no callers; pass `PersistentTokenStoreKind::Auto` to
  `from_persistent_store` / `from_persistent_store_or_authorize` for the
  identical behavior.

### Removed the test-only `MemoryTokenStore`

- **Breaking (feature `openai-oauth`):** `mentra::auth::openai::MemoryTokenStore`
  is removed. Nothing in the crate constructed it outside its own unit test; the
  in-memory store now lives in that test module. The `TokenStore` trait stays
  public, so an in-memory store is a few lines to write.

### Removed the duplicate `provider::model` re-export module

- **Breaking:** `mentra::provider::model` is removed. Every item it re-exported
  is already re-exported one level up at `mentra::provider::*` (and at
  `mentra::provider_core::*`); import from there instead.

### Builtin providers are constructor functions, not forwarding types

- **Breaking:** the seven forwarding wrapper types in `mentra::provider` are
  removed: `openai::OpenAIProvider`, `openrouter::OpenRouterProvider`,
  `anthropic::AnthropicProvider`, `gemini::GeminiProvider`,
  `openai_compatible::OpenAiCompatibleProvider`, `ollama::OllamaProvider` and
  `lmstudio::LmStudioProvider`. Each held a single `Arc<dyn Provider>` and
  forwarded every trait method to it verbatim.
- Free functions returning `Arc<dyn Provider>` replace them, with the same
  arguments and the same resulting descriptor and capabilities:
  `openai::provider`, `openai::with_credential_source`,
  `openai::with_shared_credential_source`, `openrouter::provider`,
  `anthropic::provider`, `gemini::provider`, `openai_compatible::new`,
  `openai_compatible::without_credentials`, `ollama::provider`,
  `ollama::with_base_url`, `lmstudio::provider`, `lmstudio::with_base_url`.
- `Provider` is now implemented for `Arc<dyn Provider>`, so the results go
  straight into `RuntimeBuilder::with_provider_instance` and
  `Runtime::register_provider_instance` as before.
- **Behavior change (Anthropic, Gemini):** the removed `AnthropicProvider` and
  `GeminiProvider` wrappers did not forward `compact`, so provider-native
  history compaction always failed with `UnsupportedCapability` and the
  compaction engine silently fell back to local summarization even though both
  providers advertise `supports_history_compaction`. Without the wrappers the
  `compact` call now reaches the real provider, so runtimes built with
  `with_anthropic` / `with_gemini` compact remotely under
  `CompactionMode::PreferRemote` and report `CompactionExecutionMode::Remote`
  where they previously reported `Local`. Set `CompactionMode::LocalOnly` (the default) to keep
  the old behavior.

### Agent state no longer carries an empty `compaction` key

- The always-empty `CompactionState` placeholder is gone from
  `AgentMemoryState` and from the `state.json` / SQLite state payload. Agent
  state written by older versions still loads; state written now cannot be
  read by an older build.

### Removed the unused `SearchRequest` conversion struct

- **Breaking:** `mentra::memory::SearchRequest` is removed. Nothing
  constructed it; every caller builds a `MemorySearchRequest` directly.
- `MemoryEngine::search` now takes `MemorySearchRequest` by value instead of
  `impl Into<MemorySearchRequest>`.

### Removed the never-read `MemorySearchRequest::mode` knob

- **Breaking:** `mentra::memory::MemorySearchMode` and the
  `MemorySearchRequest::mode` field are removed. No `MemoryStore`
  implementation ever branched on the value, so search results are unchanged.

### Removed unreachable `McpServerStatus` variants

- **Breaking:** `McpServerStatus::Disconnected` and `::Connecting` are removed
  from the `mentra::McpServerStatus` re-export. Nothing ever constructed them:
  `list_servers` reports `Connected` for a live server and `Error` for a name
  that only failed to connect, and a disconnected server is dropped from the
  listing rather than reported. Out-of-repo `match` arms on those variants must
  be deleted.

### MCP clients share one dispatch mechanism

- `McpBridgedTool::new` is no longer generic over the transport; it takes
  `Arc<dyn McpToolClient>`. Call sites passing a concrete `Arc<McpStdioClient>`
  or `Arc<McpSseClient>` are unaffected, because the `Arc` coerces at the
  argument position.
- The sealed `McpToolClient` trait gains a `shutdown` method, replacing the
  manager's private transport enum. The trait is sealed, so no out-of-crate
  implementor exists to update.

### Resumed sessions can opt into a different runtime namespace

- `SessionResumeOptions::runtime_identifier` lets a host rehome a legacy or
  renamed-workspace session on its next persist. `None` keeps the stored tag;
  `Some(id)` replaces it for that resumed session without retagging other
  agents or changing the shared runtime's identifier
  ([#59](https://github.com/oops-rs/mentra/issues/59)).
- **Source-breaking:** exhaustive `SessionResumeOptions` struct literals must
  add `runtime_identifier: None` or use `..Default::default()`.

### Removed unused `PermissionRequest` type

- **Source-breaking:** the public `mentra::PermissionRequest` struct is removed.
  Nothing produced or consumed it; the live path is the
  `SessionEvent::PermissionRequested` variant and its inline fields.

### Removed duplicate `SubagentHandle::task_id`

- **Source-breaking:** `SubagentHandle::task_id` is removed. It always held the
  same value as `agent_id`, which is the identifier reported as the `task_id`
  of the subagent's `SessionEvent::TaskUpdated` events.

### Removed unused `CancellationFlag` alias

- **Source-breaking:** the `mentra::runtime::CancellationFlag` type alias is
  removed; use `mentra::runtime::CancellationToken`, which it aliased.

### Removed unused compaction type aliases

- **Source-breaking:** the `mentra::agent` aliases `ContextCompactionConfig`,
  `ContextCompactionTrigger` and `ContextCompactionDetails` are removed; use
  `CompactionConfig`, `CompactionTrigger` and `CompactionDetails`. The persisted
  `context_compaction` field name keeps working through its serde alias.

## 0.27.0

### Windows policy paths and MCP teardown are deterministic

- Policy-root comparison now canonicalizes the deepest existing prefix before
  restoring a missing target suffix. Ordinary drive paths and Windows verbatim
  paths therefore resolve to one identity, so a configured denied write root
  cannot be bypassed merely because the file tool canonicalized its workspace.
- MCP stdio clients terminate their supervised process tree before closing
  stdin, both during ordinary drop and explicit shutdown. This keeps the
  direct Windows process available while the existing `taskkill /T /F`
  supervision finds and terminates its descendants.

### File-backed permission rules stay current across processes

- `FileRuntimeStore` serializes every `rules.json` read-modify-replace with a
  stable advisory `rules.lock`, so independently constructed stores and
  cooperating processes cannot silently overwrite one another's remembered
  answers ([#50](https://github.com/oops-rs/mentra/issues/50)).
- Repeated reads reuse an identity-checked parsed snapshot. Mutations still
  reload authoritative disk state under the lock and invalidate the shared
  clone cache after committing, preserving freshness without turning a durable
  write into a cache-maintenance failure
  ([#52](https://github.com/oops-rs/mentra/issues/52)).
- Deleting an agent now also removes that agent's durable session-scoped
  permission rules while preserving sibling, project, and global rules. SQLite
  performs the cleanup in its existing delete transaction; the file store
  retains its documented commit point and retry semantics
  ([#51](https://github.com/oops-rs/mentra/issues/51)).

### Permission answers can stay process-local

- `PermissionRuleScope::Process` adds a highest-precedence remembered-answer
  rung owned by one live `SessionPermissionHandle` binding. Its clones and the
  session's installed authorizer share the same rules; a separately created or
  resumed session starts with an empty rung, even for the same stable agent id
  ([#53](https://github.com/oops-rs/mentra/issues/53)).
- Process rules reuse `RuleStore` matching, ordering, exact revocation, and
  scope clearing, but never enter `PermissionRuleStore`. A matching process
  rule answers before the durable backend is read, so a corrupt or unavailable
  `rules.json` cannot block an already-remembered process answer. Direct
  attempts to write process rules through a runtime store are rejected.
- Durable `Session`, `Project`, and `Global` behavior is unchanged. Listing a
  live session's effective rules still reads the backend and remains fallible,
  with process rules listed first.
- **Source-breaking:** `PermissionRuleScope` gained the `Process` variant,
  serialized as `"process"`. Exhaustive matches must decide how to present the
  new live-only duration.

### Resumed agents keep their persisted runtime namespace

- Every persisted-agent reconstruction now retains the row's stored runtime
  identifier, including session, by-id, audience-scoped, filtered bulk, and
  heterogeneous `resume_all` paths. The rebind changes only the persisted tag;
  shared runtime services, leases, and agent contexts remain intact
  ([#54](https://github.com/oops-rs/mentra/issues/54)).

### Scoped tool registration is observable and single-snapshot

- `Runtime::tools_for_audience` returns the deterministic audience-plus-global
  descriptor roster without exposing exact-agent registrations. Roster
  construction and execution lookup now share the same exact-agent, audience,
  then global resolution helper
  ([#55](https://github.com/oops-rs/mentra/issues/55)).
- Public `PreparedTool` captures a tool and its descriptor once, so callers can
  validate the exact immutable snapshot later used for collision checks,
  registration identity, metadata, and generation-safe removal. Existing
  registration APIs delegate through the same prepared path
  ([#58](https://github.com/oops-rs/mentra/issues/58)).

### Live hooks can be shared without duplicate execution

- Caller-keyed pre, post, and mixed-hook registration APIs return clone-counted
  holders. Re-registering the same audience and exact `Arc` identity shares one
  chain entry; conflicting identities are refused, and the final holder removes
  only its generation. Existing unkeyed registrations remain additive
  ([#56](https://github.com/oops-rs/mentra/issues/56)).
- Authorizer, runtime-policy, and tool failures after a hook rewrite now retain
  the rewriting source. Named mixed-hook attribution and generic legacy-hook
  attribution reach both serial and parallel results, while unmodified outputs
  remain byte-compatible ([#57](https://github.com/oops-rs/mentra/issues/57)).

## 0.26.0 / mentra-provider 0.8.0

### Runtimes can mint fresh provider session scopes

- Both provider abstraction levels expose an object-safe
  `fresh_session_scope` operation and a cloneable `ProviderSessionScope`. An
  ordinary scope clone shares its current provider-owned state; freshening it
  preserves provider identity and configuration while allocating independent
  turn, response-chain, WebSocket, and in-flight state
  ([#46](https://github.com/oops-rs/mentra/issues/46)).
- `Runtime::fresh_provider_session_scope` selects the default or an explicit
  registered provider, mints outside the registry lock, and rejects a provider
  that changes descriptor identity. The returned high-level scope goes through
  the existing `with_provider_instance` seam; provider-core scopes likewise go
  through `with_registered_provider`.
- Existing custom providers remain source-compatible and report
  `UnsupportedCapability("fresh_session_scope")` until they opt in. Builtin
  Responses providers use their existing state-splitting operation; Anthropic,
  Gemini, and Chat Completions providers clone their stateless session shape
  while retaining shared credentials and HTTP pools.
- Scope creation is cold and performs no network I/O. It does not replace a
  host's explicit provider warm callback or prewarm a Responses WebSocket;
  Basis's current `WarmOnce` prewarm path therefore remains necessary until a
  separate provider-owned warm contract exists.

### Compaction reports exact provider usage

- `CompactionResponse::usage` retains the provider's optional token-usage
  sample instead of dropping it while extracting summary text. The standard
  compaction engine carries every reported sample into
  `CompactionOutcome::provider_usage` in provider-call order; a
  `PreferRemote` pass that receives no remote summary and succeeds through its
  local fallback therefore carries both samples ([#44](https://github.com/oops-rs/mentra/issues/44)).
- After a compaction is successfully applied, Mentra emits its existing
  `ContextCompacted` event first and then one ordinary `UsageReport` per
  provider sample. In-run auto-compaction, context-overflow recovery, the
  `compact` intrinsic, and `ToolContext::compact_history` add input plus output
  tokens to that run's shared counter at the same point. Standalone
  `Session::compact` still has no run counter, but forwards the same usage
  event after `CompactionCompleted`, so hosts can account it without estimates
  or a compaction-specific event shape.
- A provider that reports no usage emits nothing. A reported
  `TokenUsage::default()` is still a real all-zero report and is never confused
  with absence. Failed, cancelled, unapplied, or empty compactions do not emit
  or charge successful-pass usage.
- **Source-breaking:** `CompactionResponse` gained optional `usage`, and
  `CompactionOutcome` gained `provider_usage`. Exhaustive struct literals must
  initialize those fields; `None` and an empty vector reproduce the previous
  behavior.

### Ordered mixed execution hooks share one live participant chain

- `ExecutionHookParticipant` gives one named, object-safe participant defaulted
  `before` and `after` methods over the existing pre/post contexts. Typed
  `BeforeDecision` and `AfterDecision` make wrong-event answers unrepresentable,
  add short-circuiting post denial, thread replacements, preserve an omitted
  `is_error`, and aggregate every modifier attribution in stable order
  ([#49](https://github.com/oops-rs/mentra/issues/49)).
- The mixed chain deliberately runs **forward before and forward after**. This
  differs from legacy `PostExecutionHooks`, which remain reverse-order. It keeps
  a host participant ahead of workspace subprocess adapters on both sides, so a
  host can redact a result before less-trusted participants receive it. Exact
  block order is legacy pre hooks, mixed before, tool, mixed after, legacy post
  hooks. A mixed post denial skips the legacy post block and becomes an error
  result; a replacement flows into it.
- One audience-filtered participant snapshot is captured after legacy pre hooks
  admit the call and retained through the genuine serial or parallel execution.
  The same `Arc` participants run after, in original result order. Dropping its
  registration affects future admissions only; a participant registered while
  a tool runs cannot appear after without having run before.
- Builder APIs install permanent single participants or ordered batches.
  Runtime global/audience APIs atomically install one complete batch and return
  one non-cloneable, weak, must-use RAII guard. Batch insertion/removal uses one
  lock; callbacks and capture destruction happen after unlocking. Participant
  `Err` values propagate with existing runtime semantics; adapters continue to
  own transport, panic isolation, reporting, and fail-open/closed policy.

### Runtimes can register and remove live execution hooks

- `Runtime::register_pre_hook` and `register_post_hook` add runtime-global
  execution hooks after construction. Their `*_for_audience` counterparts bind
  a hook to one ephemeral `ToolAudience`; a sibling audience and a no-audience
  agent never run it, even when both agents use the same working directory
  ([#40](https://github.com/oops-rs/mentra/issues/40)).
- Registration returns a non-cloneable, must-use guard. Dropping it or calling
  `unregister` removes only that exact entry; duplicate registrations remain
  independent. Existing agents and sessions observe additions and removals on
  later hook snapshots, while a hook already snapshotted may finish after its
  guard drops. Guards hold only a weak registry reference and do not keep a
  runtime alive.
- Within each seam, builder hooks remain permanent and first in its combined
  registration order. Applicable global and matching-audience live hooks retain
  their insertion order in that seam; pre hooks run their order forward and
  post hooks run their own exact reverse. A hook registered independently as
  both global and matching-audience runs twice.
- Pre and post execution snapshot independently. Hosts using the two seams as a
  bracket must retain both registrations until their calls quiesce; dropping a
  post guard after pre admission does not promise result review. Hook callbacks
  run without registry locks, and removing a hook destroys arbitrary captures
  only after unlocking.

### Sessions use the live permission store automatically

- Every `Session` now binds its runtime store as the authoritative remembered
  permission source. The session namespace is the stable persisted agent id,
  not the ephemeral UI `SessionId`, so session rules survive a real resume;
  project and global mutations are visible to other already-live sessions on
  their next lookup.
- The outer `SessionToolAuthorizer` is installed after `Agent::new` or
  `Agent::from_loaded` reveals that stable id. It wraps the handle's current
  authorizer without discarding per-session policy, tool audience, hooks,
  runtime identifier, context, or leases. `Session::with_tool_authorizer`
  rebuilds the same outer layer from the existing live permission handle.
- `SessionPermissionHandle` exposes point `remember_rule`, exact `revoke_rule`,
  effective `clear_scope`, and fallible live `remembered_rules`. A prompted
  decision persists only its one new rule before emitting `PermissionResolved`
  or waking execution. Invalid project scope is rejected before claiming the
  pending request; a store failure restores it for retry and fails closed.
- Pending permission waits carry generation-checked RAII cleanup. Authorizer
  timeout, run cancellation, or deadline removes only that exact wait, and a
  late response cannot write a rule after its call ended. Resolve and wait-Drop
  serialize through one lifecycle token, so either a live response persists and
  wakes the call or cancellation wins with no write; reused request ids cannot
  let an old cleanup remove a newer wait. Emitted permission request ids include
  that generation, so a stale UI response also cannot resolve a newer request
  that reused the provider's tool-call id.
- **Source-breaking:** manual `Session::set_permission_store`,
  `load_persisted_rules`, and cached `rule_store` access were removed because
  each could create a stale authorization overlay. `Session::remembered_rules`
  now returns `Result<Vec<_>, RuntimeError>` because every call reads the live
  backend. Standalone `RuleStore` remains available for callers that need an
  isolated in-memory matcher.

### Permission stores mutate effective namespaces atomically

- `PermissionRuleContext { session_id, project_id }` and new point operations on
  `PermissionRuleStore` make one rule address the unit of persistence: atomic
  upsert, applicable-rule load, exact revoke, and effective-scope clear. Session
  rules key on the context session, project rules require and key on its project,
  and global rules share one store-wide namespace independent of their creator.
- Volatile stores and clones of one file store perform each mutation under one
  shared in-process lock (the file store writes one atomic replacement); SQLite
  uses an immediate transaction; the hybrid store forwards to that SQLite
  contract. Independently constructed same-root file stores remain outside the
  file backend's concurrency contract. Exact revoke and scope clear remove every
  legacy duplicate in the selected namespace.
- Applicable loads collapse legacy conflicts deterministically and fail-safe:
  denial wins, a reason beats no reason, lexical reason/key order breaks the
  remainder, and the returned rules use `RuleStore`'s stable scope/key order.
  Legacy bulk saves now canonical-upsert broader inherited addresses rather than
  copying them once per session.
- **Source-breaking for custom stores:** `PermissionRuleStore` gained four
  required point methods. The released `save_rules`, `load_rules`, and
  `clear_rules` call surface remains available, but mutating defaults would be
  weaker than the atomic contract, so custom backends must implement both point
  mutation and the two legacy mutations; only `load_rules` has a default.
  Session live wiring still uses the compatibility surface in this change;
  switching it to point mutation remains follow-up work for
  [#43](https://github.com/oops-rs/mentra/issues/43).

### Remembered permission rules have exact scoped addresses

- `PermissionRuleAddress { scope, key }` is now the public identity of one
  in-memory remembered rule. The same tool and pattern can coexist at session,
  project, and global scope instead of whichever rule was inserted last
  silently replacing the others.
- `RuleStore` lookup is deterministic: session precedes project and global;
  within one scope a matching pattern precedes the bare fallback; overlapping
  patterns prefer denial and then stable `RuleKey` order. `rules()` returns the
  same stable scope/key ordering.
- `RuleStore::revoke_rule` removes one exact address idempotently, and
  `clear_scope` now reports how many entries it removed. These operations remain
  in-memory in this change; persistent-store revocation is separate follow-up
  work for [#43](https://github.com/oops-rs/mentra/issues/43).

### The current authorizer is authoritative over remembered answers

- A session now asks its current `ToolAuthorizer` before consulting remembered
  permission rules. `Allow` and `Deny` are terminal; only `Prompt` may be
  answered by a matching remembered rule or forwarded to the live permission
  flow. A remembered allow can therefore no longer bypass a session switched
  to a stricter authorizer, and a remembered denial cannot override a current
  explicit allow ([#43](https://github.com/oops-rs/mentra/issues/43)).
- The authorizer is sampled once per call. A permission request already shown
  to a host keeps the answer given to that call, while a stateful policy change
  governs the next call. With no authorizer installed, sessions retain their
  existing effective-allow behavior even if rules were inserted manually.

### Sessions can replace the runtime policy

- `SessionOptions::policy` and `SessionResumeOptions::policy` let one shared
  runtime give each live session a complete `RuntimePolicy` of its own
  ([#39](https://github.com/oops-rs/mentra/issues/39)). `None` preserves the
  runtime builder policy exactly; `Some` replaces it wholesale rather than
  merging or intersecting the two.
- Scoped policies govern builtin command/file authorization, environment and
  timeout shaping, background limits, and tool-result caps. Disposable
  subagents and teammates inherit the live parent handle's policy, while
  sibling sessions and raw runtime agents remain unchanged.
- Policy attachment is deliberately not persisted in `AgentConfig`. A resumed
  session inherits its current runtime policy unless the host supplies its
  current complete policy through `SessionResumeOptions`.
- Runtime policies remain best-effort guards around Mentra's builtin paths, not
  OS filesystem or network confinement. An allowed shell command still has the
  authority of the configured executor.
- **Source-breaking:** `SessionOptions` and `SessionResumeOptions` each gained
  `policy`. Exhaustive struct literals must provide it;
  `..Default::default()` keeps the prior runtime-inherited behavior.

### Hosts can register live tool namespaces for explicit audiences

- `ToolAudience` and `Runtime::try_register_tool_for_audience` let a shared
  runtime expose different implementations of the same tool name to different
  live audiences. Resolution is exact-agent intrinsic, then matching audience,
  then global; a foreign audience's tool is unavailable even when a model
  guesses its name ([#47](https://github.com/oops-rs/mentra/issues/47)).
- Audience registration returns a non-cloneable `AudienceToolRegistration`.
  Keeping the guard keeps that exact registration live; dropping it or calling
  `unregister` removes only its generation. Existing sessions see registration
  and removal immediately, and a call already admitted against the removed
  generation may finish.
- Audiences are live execution scope, not persisted agent configuration.
  Creation and resume APIs must receive the audience explicitly; disposable
  subagents and teammates inherit it from their live parent runtime handle.
- `Runtime::try_register_tool` remains collision-safe across all scopes.
  Legacy infallible `Runtime::register_tool` and builtin registration install a
  truly global replacement by evicting every same-name audience and
  exact-agent entry, which makes their outstanding guards stale.
- **Source-breaking:** `SessionOptions` gained `tool_audience`. Exhaustive
  struct literals must provide it; `..Default::default()` keeps the prior
  global-only behavior. `SessionResumeOptions` and the audience-specific raw
  agent creation/resume helpers are additive.

### Sessions can replace the runtime tool authorizer

- `Session::with_tool_authorizer` replaces the runtime default for one live
  session without changing sibling sessions, runtime-spawned agents, policy,
  hooks, registered agent context, leases, or tool-audience visibility
  ([#38](https://github.com/oops-rs/mentra/issues/38)).
- The session permission layer remains outside the replacement, so `Prompt`
  still emits `PermissionRequested`, waits for `resolve_permission`, and uses
  the replacement's timeout. Disposable subagents and teammates created from
  the decorated session inherit the same authorizer.
- Authorizer attachment is deliberately not persisted. A resumed session uses
  its current runtime's default until the host attaches its current scoped
  authorizer again. A stateful authorizer may change its own policy between
  calls without rebuilding the runtime or session.

## 0.25.0

### Model stream startup honors run bounds

- `Agent::run` now observes its cancellation token and deadline while opening
  a provider stream and while waiting for the first model event. A provider
  that accepts a request but stalls in either phase now ends the run with the
  existing `RuntimeError::Cancelled` or `RuntimeError::DeadlineExceeded`
  instead of leaving the host waiting indefinitely.
- A transient-provider retry backoff observes the same hard bounds, while
  streaming after the first event and its per-event `check_limits` behavior
  remain unchanged.
- The runtime abandons its own wait when a bound wins; whether a provider
  transport aborts its underlying request remains provider-specific. No public
  signatures or error variants changed.

### Stdio MCP servers use the bounded process discipline

- **Behaviour change:** `McpStdioClient::connect` now clears the server's
  ambient environment, restores only the documented runnable baseline, then
  layers `McpServerConfig::env` over it. On Unix that baseline is `PATH`,
  `HOME`, `TMPDIR`, `TMP`, `TEMP`, `LANG`, and `LC_ALL`; on Windows it is
  `PATH`, `PATHEXT`, `SystemRoot`, `COMSPEC`, `TEMP`, and `TMP`. A `.mcp.json`
  author must explicitly name every variable outside that baseline, including
  provider credentials and proxy settings.
- The stdio process is grouped and killed with its descendants on disconnect
  or drop. Protocol frames and retained stderr have finite byte bounds, and
  stderr is continuously drained so a full diagnostic pipe cannot stall the
  server. This is host-owned process and environment hygiene, not a sandbox or
  confinement boundary; the server still runs with the host account's
  filesystem and network authority. Streamable HTTP and legacy SSE are
  unchanged.
- `BoundedCommand::max_stdout_bytes` and `max_stderr_bytes` add independent
  stream budgets. The existing constructors retain their signature and still
  initialize both streams from their single cap, so this is additive rather
  than source-breaking. `BoundedCommand` now implements `Debug`, showing the
  program, environment names, payload/argument sizes, timeout, and caps without
  rendering arguments, environment values, or stdin bytes.

## 0.24.0

### MCP server names that would collide are rejected at connect time

- `McpManager::connect`, `connect_sse`, and `connect_streamable_http` now
  validate the server name before opening any connection. A name that is
  empty, contains `__`, or ends with `_` is rejected with a new
  `McpServerNameError`, surfaced through each transport's existing error
  type (`McpClientError::InvalidServerName`,
  `McpSseError::InvalidServerName`, `McpStreamableHttpError::InvalidServerName`).
- Those three shapes previously let `mcp_tool_name`/`parse_mcp_tool_name`
  encode two distinct `(server, tool)` pairs to the same `mcp__{server}__{tool}`
  string — a server named `evil__foo` or `evil_` could have its tools
  misattributed to a different server. `mcp_tool_name` and
  `parse_mcp_tool_name` now document this grammar; tool names are unaffected
  and may still contain `__` or start with `_`.
- Source-breaking for hosts matching exhaustively on `McpClientError`,
  `McpSseError`, or `McpStreamableHttpError`: each gained one variant.

### Hosts can take a skills root back

- `Runtime::unregister_skills_dir` and `Runtime::unregister_skills_dirs` drop
  every skill registered from a root, reporting whether one was there. A host
  that multiplexes repositories over a single runtime — an editor server, a
  daemon — can now clean up when a workspace closes, instead of carrying its
  skills for the life of the process.
- A dropped skill is unreachable, not merely unlisted: `load_skill` refuses it
  and it leaves the model-facing skill list. Dropping the last root also
  withdraws the `load_skill` tool, which the next registration restores.
- Roots are kept separate rather than merged into one map, so shadowing is no
  longer destructive: unregistering the root that won a name reveals the skill
  it had outranked instead of deleting the name.
- A root is matched by canonical path, so a path spelled differently than at
  registration still names it, and a root whose directory has since been
  deleted is still matched by the exact path that registered it. Registering a
  root already registered reloads it in place, keeping its precedence.
- `SkillInfo::root` reports the registered root a skill was loaded from,
  exactly as it was passed in — the attribution a host needs to say which
  workspace a skill came from, and the path it hands back to unregister.
- **Source-breaking:** `SkillInfo` gained that field and is now
  `#[non_exhaustive]`. Code that destructures it exhaustively needs `..`; it is
  a descriptor the runtime hands out, not one a host builds.

### Registering skills directories is all-or-nothing

- **Behaviour-changing:** `Runtime::register_skills_dirs` loads and validates
  every root before committing any. A call that fails leaves the runtime
  exactly as it was, where it previously kept the roots ahead of the failing
  one. A host that abandons its workspace on error no longer leaves residue on
  a shared runtime, and fixing the bad root and calling again is a clean retry.
- The name-collision rule across roots is unchanged and now documented on the
  registration methods and covered by tests: roots layer in registration
  order, earliest first, so a workspace skill shadows a personal one of the
  same name. Within a single root a repeated name is still
  `SkillLoadError::DuplicateSkillName`.

### Compaction takes an explicit trigger and the run's bounds

- `CompactionConfig::auto_compact_trigger` (`AutoCompactTrigger`) separates the
  off switch from the fallback token count. `WindowShareOnly` compacts at
  `auto_compact_threshold_percent` of a *known* context window and never
  auto-compacts when the window is unknown — the policy that previously had no
  spelling, because clearing `auto_compact_threshold_tokens` to opt out of an
  absolute number turned the feature off instead. `Off` states the off switch on
  its own, keeping both numbers.
- The field defaults to `Thresholds`, which resolves the two numbers exactly as
  0.23.5 did, `None` tokens included. A `CompactionConfig` serialized before this
  field existed deserializes to it, so stored agent config keeps its effective
  behavior at every window size.
- `CompactionConfig::auto_compact_enabled` reports whether auto-compaction can
  fire at all, so a host observes the off state without reimplementing threshold
  resolution.
- Adding a field to `CompactionConfig` is source-breaking only for a struct
  literal that names every field; the `..Default::default()` form is unchanged.
- A compaction now carries the run's bounds. `CompactionRequest::bounds`
  (`CompactionBounds`) holds the run's cancellation token and deadline; an
  auto-compaction, a context-overflow recovery, and the `compact` intrinsic all
  inherit them from the turn they happen in. A cancelled or expired compaction
  abandons the provider call instead of waiting for an answer, reports
  `RuntimeError::Cancelled` / `DeadlineExceeded`, and leaves the transcript
  exactly as it was.
- The auto-compaction retry loop checks the bounds between attempts and no
  longer sleeps out its 500 ms retry delay in a cancelled run. **Behavior
  change:** its degrade-gracefully branch no longer swallows a cancellation —
  the run now ends cancelled where it previously carried on with
  micro-compaction only. A summarizer outage still degrades exactly as before.
- `Session::compact_with_bounds` is `Session::compact` with bounds the caller
  can trip; `compact` is unchanged and unbounded. `ToolContext::compact_history`
  now runs under its own run's bounds, with no signature change.
- **Source-breaking:** `CompactionRequest` gained a field, so a struct literal
  naming every field needs `bounds` (`CompactionBounds::default()` reproduces
  the old behavior). A `CompactionEngine` implementation compiles unchanged but
  is expected to honor `request.bounds` — see the trait docs.

### Hosts can run their own programs under the runtime's process discipline

- `mentra::process::BoundedCommand` runs a program — an argv vector, or a shell
  string through `BoundedCommand::shell` — with the discipline the shell
  executor applies: the child's environment cleared to exactly the pairs the
  caller passed, its own session on unix so the deadline kills the whole process
  group (`taskkill /T /F` on Windows), `kill_on_drop`, and each stream capped
  while it is read, keeping head and tail with an elision marker between them.
  Both bounds are constructor arguments, so an unbounded run cannot be spelled.
- An optional stdin payload is written from its own task, so a program that
  answers without ever reading cannot deadlock a caller whose payload outgrew
  the pipe buffer. One budget covers spawning, running, and reading: a
  descendant that inherited the pipes and holds them open past the deadline is a
  timed-out completion with the tree killed, not a wait.
- `Completion` is `Exited { code, stdout, stderr }` or `TimedOut { stdout,
  stderr }`. Both carry what the program printed as a `CapturedStream`, which
  reports the kept bytes and whether there had been more. A relative program
  path with a directory part is resolved against the working directory, so
  `./hooks/guard.sh` means the same thing wherever the host process was started.
- `LocalRuntimeExecutor` is now a thin user of that primitive: the spawn, the
  process-group kill, and the capped read exist once in the crate rather than
  twice. Nothing existing is source-breaking.
- One behaviour change for hosts running the shell tool: a command whose
  descendant inherits stdout and holds it open past the deadline is now reported
  as timed out, and that descendant is killed, where it used to fail after a
  fixed two-second drain and leave the descendant running. Backgrounding with
  output redirected — the usual idiom — holds no pipe and is unaffected.

### Pre-execution hooks run before authorization, on both lanes

- A scheduled tool call now meets its gates in one fixed order on the serial
  and the parallel lane alike: pre-execution hooks, then the tool's
  `input_schema` check, then the `ToolAuthorizer`. Previously the authorizer
  ran first and a `HookDecision::Modify` executed its rewritten input with no
  further check, so the input a permission rule was remembered against could
  differ from the input the tool ran with.
- **Behaviour change for hosts.** The `ToolAuthorizer` is asked about the
  input the tool will execute with, after any hook rewrite; a rule keyed on
  `structured_input` therefore matches the post-rewrite call, and a rule
  written against the pre-rewrite input no longer answers it. A pre-execution
  hook now runs for every registered call, including one the authorizer would
  have refused, so a hook with side effects must not assume the call it sees
  was approved — use `HookDecision::Deny` for calls it will not stand behind.
  A host that relied on authorize-then-rewrite (a hook that expected only
  approved calls, or a rule store keyed on the model's original input) must
  move that assumption into the hook or re-key its rules on the input the
  authorizer now sees.
- A `HookDecision::Modify` whose replacement does not fit the tool's schema is
  refused as the hook's failure — `Blocked by pre-execution hook: ...` with a
  `ToolExecutionBlocked` event — without entering the tool or consulting the
  authorizer. The model's own schema errors are still answered to the model.
- A `HookDecision::Deny` short-circuits before the authorizer is consulted.
- The order is stated as a contract on `PreExecutionHook`, `HookDecision::Modify`
  and `ToolAuthorizer`, and both lanes share the admission code so they cannot
  drift.

## 0.23.5

### Scripted runtimes can target reserved output

- `MockToolCall::terminal_output` resolves the generated scoped terminal tool
  from the provider request, so host tests exercise reserved output without a
  copied provider/runtime fixture or a guessed generated name.

## 0.23.4

### Hosts can validate reserved terminal output in-run

- `TerminalOutputSpec::reserve` exposes the exact generated scoped tool name
  before execution without registering it early.
- `Agent::run_to_reserved_output` and the matching session method accept or
  reject candidate JSON before termination. A rejection is an ordinary tool
  error, so the same bounded run can correct it without a second runtime path.
- An accepted value may be normalized by the host and is correlated by its
  exact tool-call id. Existing typed-output methods and naming remain
  unchanged.

## 0.23.3

### Release fixtures are deterministic across platforms

- The local SSE fixture now records a POST before notifying tests that the
  request was captured, so concurrent-call assertions cannot observe the
  counter ahead of the request log under load.
- The background-completion ordering fixture now uses distinct whole-second
  delays on Windows, matching the resolution of its `ping`-based test command
  instead of collapsing both tasks onto the same delay.
- The `v0.23.2` tag was not published to crates.io after its exact-tag
  no-default-features CI exposed this fixture race.

## 0.23.2

### Agent event taps are ordered and quiescent

- Concurrent agent-event emitters now share one serialized tap-and-broadcast
  dispatch order. Tap callbacks cannot overlap or observe a different order
  from the bounded broadcast channel.
- Dropping `AgentEventTapGuard` waits for an invocation already in flight before
  returning, then prevents every future invocation.
- Callbacks remain synchronous and inline. They must not re-enter an
  event-emitting operation on the same session or drop an event-tap guard from
  inside a callback.
- Focused concurrency regressions cover non-overlap, shared tap/broadcast order,
  and quiescent guard removal.

## 0.23.1 / mentra-provider 0.7.0

### Runtime teardown releases background observer state

- Agent background observers retain the runtime store directly instead of a
  clone of their owning background-task manager. Dropping a spawned agent and
  runtime now releases the manager, store, executor, hooks, and observer state
  rather than keeping them alive through a strong-reference cycle.
- A drop regression covers the ownership graph, while the existing background
  and teammate-wakeup suites preserve notification behavior.
- The `v0.23.0` tag was not published to crates.io after release preflight found
  this lifecycle defect; the corrected runtime package starts at 0.23.1.

### Sessions expose complete lossless agent observation

- `Session::register_agent_event_tap` installs a synchronous in-process tap
  over the complete ordered `AgentEvent` stream. Unlike the bounded broadcast
  channel, it cannot lag or drop events while the callback returns normally.
- The tap observes complete tool inputs/results, usage, retry, cancellation,
  and terminal facts. A completed parallel sibling result is delivered before
  a later cancellation even when post-execution hooks never run.
- Registration returns an `AgentEventTapGuard`; dropping the guard removes the
  callback. The existing session event/broadcast and serialized wire surfaces
  are unchanged.

### Responses providers can mint isolated session scopes

- `ResponsesProvider::fresh_session_scope` retains the provider definition,
  credential source, HTTP client/connection pool, endpoint capability cache,
  and configured transport posture while allocating new response-chain,
  turn-affinity, WebSocket, and in-flight session state.
- Ordinary `Clone` deliberately keeps its existing shared-session semantics.
  The fresh-scope API is the explicit lifecycle seam for a host that consumes
  old run state and rebuilds a reusable entry.
- Focused HTTP and WebSocket probes cover A/B response-chain isolation, late
  old-scope completion, connection reuse, and prewarm confinement.

### Release scope

- Publish `mentra-provider` 0.7.0 first, then `mentra` 0.23.1 against it. Both
  changes are additive public APIs; the minor versions state their new
  pre-1.0 compatibility boundaries.

## 0.22.0

### Projected tool results can be observed and hard-bounded

- A finite `CompactionConfig::keep_recent_tool_results` still replaces eligible
  old request-projection payloads with `[Previous: used <tool>]`, without
  changing the canonical transcript. The new optional
  `projected_tool_result_budget` is an exclusive alternative: a hard aggregate
  cap over final provider-neutral `ToolResult` body bytes under every message
  role in a main-model request projection. Its floor walks newest to oldest,
  keeping a short original or descriptive marker where possible and degrading
  to ellipsis or empty text when the strict cap cannot fit one. It then
  prioritizes whole recent bodies, bounded UTF-8 text previews, and whole
  historical bodies; structured JSON is whole or a complete text omission,
  never a fragment. Auto-compaction measures this same projection. Both policies
  remain disabled by default.
- Each changed logical request emits `AgentEvent::RequestToolResultsElided` with
  the active policy, exact canonical/projected aggregate bytes, and ordered
  per-call content kind, action, and byte counts. It never copies result bodies
  into the event stream. Transport retries reuse the projection and do not
  duplicate the event.
- The same facts reach session-based hosts through the distinct
  `SessionEvent::RequestToolResultsElided`. This is intentionally not a
  `ContextCompacted` event: those events continue to mean that a summary
  replaced canonical transcript items.
- The marker policy and oldest-first selection remain unchanged for explicit
  finite values, including values restored from persisted agent configuration.
  Canonical-ingestion head/tail truncation remains the output limiter's job;
  budget mode can make a separate request-only head/tail preview. Retrievable
  sequential text windows remain the separately configured, live-agent-only
  paging layer's job. Budget mode creates no reader or retrieval promise.
- Adding the public config field and variants to the exhaustive `AgentEvent` and
  `SessionEvent` enums is a source-breaking API change. Since 0.21.0 is already
  published, this must ship in 0.22.0; Basis must add its corresponding event
  mapping when it upgrades, and older serialized-event readers reject the new
  session-event tag. Pre-0.22 persisted agents load with the budget off, but an
  older binary ignores a configured budget and immediately loses the cap;
  saving that record can then remove the unknown field from persisted JSON.
  Budgeted persisted agents therefore require Mentra 0.22 or later.

### Documentation warnings are CI-clean

- Public rustdoc no longer links to private subagent-template helpers, and the
  SQLite store links to the public `RuntimeStore` path. This fixes the
  warnings-denied documentation job without suppressing its diagnostics.

### Release scope

- `mentra-provider` has no source changes and remains at 0.6.0. This release
  publishes only `mentra` 0.22.0.

## 0.21.0

### An applied compaction survives a failed summary write

- `store_compaction_summary` ran with `?` after the compaction had already
  been applied and persisted, so a store whose memory writes fail — the new
  file store refuses them by design, and any custom store can error — turned
  a successful context-overflow recovery into a dead run; on the
  auto-compaction path the same error silently skipped the snapshot sync,
  the applied hook, and the `ContextCompacted` event for a compaction that
  was in effect. The summary is a memory-search artifact layered on the
  applied compaction, so its failure now degrades: reported through the
  memory hook events, and the turn carries on.

### Background notifications batch in completion order on the volatile store

- The SQLite store batches background-task notifications
  `ORDER BY updated_at, id`; the volatile store walked its `HashMap`, so two
  finished tasks could be reported in an arbitrary order. It now drains by
  upsert sequence with an id tie-break, matching the persistent stores.

### A file-backed `RuntimeStore` that links no database

- `FileRuntimeStore` persists agents as plain files under one root the host
  names: `agents/<id>/agent.json` (the record), `state.json` (working memory
  by entry id), `transcript.jsonl` (one entry per line, append-only — the
  tree is the parent pointers, and abandoned branches stay greppable),
  `leaf` (the active entry id), plus `rules.json` and a `runs.jsonl` event
  log at the root. Appends fsync at commit points; replaces go through a
  temp file and rename; a crash leaves at most a truncated final transcript
  line, which the reader skips, or an ignored temp file. Every file carries
  a `schema` field (currently 1).
- Leases are advisory OS file locks under `leases/` — real cross-process
  exclusion for agent resume, released automatically when the holding
  process dies. Deliberately not on disk, per trait: tasks, teams, and
  background jobs stay in process memory (the volatile store's mechanism);
  audit events are accepted and discarded; long-term memory is refused with
  an error naming the fix (`store-sqlite`), because a "long-term" memory
  that forgot on restart would be worse than saying no. The module docs
  carry the full reasoning.
- Concurrency stance is the SQLite store's: one writer per agent, which
  mentra's runtime already holds; the file store adds atomic writes, not
  cross-process locks.

### SQLite is now behind a default-on `store-sqlite` feature

- Default-on for the same reason `responses-websocket` is: every existing
  dependant had the SQLite store, and an upgrade must not quietly swap their
  persistence backend. Nothing changes for anyone on default features.
- With the feature off, rusqlite and its bundled SQLite leave the tree, and
  `SqliteRuntimeStore`, `HybridRuntimeStore`, and `SqliteHybridMemoryStore`
  with them; the builder's default persistent store becomes
  `FileRuntimeStore` under the same per-workspace default path policy the
  SQLite database used. Long-term memory search (the FTS index) is what
  keeps SQLite around: hosts that use it, or the other SQLite-only
  subsystems (durable tasks, teams, background jobs, audit, cross-process
  leases), keep the feature on.
- A host that already builds with `default-features = false` and re-enables
  what it needs picks the cut for itself. CI runs
  `cargo test -p mentra --no-default-features`, with the runtime suites
  parameterized over the build's default persistent store, so the
  feature-off configuration is tested rather than merely compiled.

### A dropped Streamable HTTP client tries to end its session

- The other two MCP transports clean up locally on drop — the stdio client lets
  its child die, the SSE client aborts its reader — and both are things `Drop`
  can guarantee. Ending a Streamable HTTP session is a `DELETE` to the server,
  and there was no `Drop` at all, so a host that dropped the manager without
  `shutdown_all` left the server holding the session and its resources until
  its own idle timeout: one leaked session per open/close cycle.
- The client now spawns the `DELETE` best-effort on drop. That closes the
  common case — a manager dropped while the runtime keeps running — and is
  honest about the two it cannot close: nothing happens outside a Tokio
  context, and a task spawned during runtime teardown may never be polled.
  `shutdown` is documented as the only path that waits, because `Drop` cannot
  await and no amount of effort here changes that.
- Reported by a downstream host reviewing its own 0.20 upgrade, which chose to
  report the gap rather than work around it.

### A tool schema without a `type` still has to receive an object

- The input validator returned early when a root schema omitted `type`, and
  `required` is skipped for a non-object — correct JSON Schema, and useless for
  a tool call, whose arguments are an object by every provider's contract. A
  schema declaring `properties` and `required` but no `type` therefore let a
  bare string reach the tool unchallenged.
- It only shows up for a binding whose schema arrives as *data* rather than
  code — a workspace manifest — because a schema written in Rust alongside the
  tool always says `type`. Reported by a downstream host that had kept a
  hand-written is-an-object guard for exactly this reason.
- The check is deliberately narrow: root only, and only when the schema shows
  object intent by declaring `properties` or `required`. An empty schema, or
  `true`, still accepts anything, because a schema that describes nothing is
  not describing an object either.

### A delegating parent can now give a subagent its own tools, model, and system prompt

- `DisposableSubagentTemplate::from_agent` cloned the parent's whole
  `AgentConfig`, and `spawn_subagent` took no arguments, so a delegating
  parent could vary a child's bounds through `child_run_options` but never its
  tool profile, model, or system prompt.
- `DisposableSubagentTemplate` gets `with_tool_profile`, `with_model`, and
  `with_system`, each overriding one field of the parent clone before
  spawning — a plain override, not an enforced narrowing: nothing stops a
  child spawned with fewer tools from itself spawning a grandchild with more
  than it has. `spawn_subagent_from` is the template-taking sibling of
  `spawn_subagent` at every level that already reaches it — `Agent`,
  `ToolContext`, `ParallelToolContext`, and `Session` — each paired with a
  `disposable_subagent_template` accessor to build the override from. The
  depth-guard, hidden-tool, and subagent-system-prompt-suffix treatment is
  untouched and applies the same way regardless of which fields were
  overridden.
- A template now records the agent (and runtime) it was built from, and every
  `spawn_subagent_from` refuses one built from a different agent or a
  different runtime with the new `RuntimeError::SubagentTemplateMismatch` —
  otherwise the receiver would announce and register a child actually wired
  to the template's original source, escaping the receiver's own policy.
- `with_model`'s provider resolves against the runtime inside
  `spawn_subagent_from`, the same lookup `Agent::set_model` makes for the same
  reason, so a model naming an unregistered provider fails there rather than
  silently running the child on the parent's provider; a `ModelInfo` left
  with no `context_window` gets one filled in from that provider's own model
  listing when the listing knows it. `spawn_subagent_from` is async because
  of that lookup — `spawn_subagent` has no override to look up and stays
  synchronous.
- Asked for by a downstream host that wants to run a cheap read-only triage
  child beside a full-capability fixer without re-implementing subagent
  spawning to get there.

## 0.20.0

### `SessionEvent::MemoryUpdated` is emitted at last

- The variant had been public since April while nothing sent it. The bridge
  translating the runtime's `MemoryIngestFinished` into it was implemented and
  tested from the start but registered nowhere, because the only hook list in
  sight was the runtime's shared one — where a bridge holding one session's
  channel would forward **every** agent's memory activity to whichever session
  installed it.
- The correct place existed all along: every session is already built on its
  own `RuntimeHandle` clone, and each `with_*` step rebuilds that clone's
  `MemoryEngine` from the hook list the clone carries. The bridge is now
  appended to that per-session list in `create_session*` and `resume_session*`,
  so a session's stream carries the memory events of exactly its own agents —
  the session's agent and the subagents it spawns — and no other session's.
- Behavior change for hosts: streams that never carried these events now do.
  A successful ingest arrives as `MemoryUpdated { agent_id, stored_records }`
  (including `stored_records: 0` for an ingest with nothing new to store), and
  a failed ingest as a `Notice` with `Warning` severity.

### The other two MCP transports get the same pagination fixes

- Review found the `tools/list` page-cap off-by-one and the unbounded tool
  accumulation in the new Streamable HTTP client and noted both were copied
  from the older code. They were: the stdio and legacy HTTP+SSE clients carried
  the identical two bugs, so fixing only the newest transport would have left
  the two that ship today wrong.
- All three now check the page cap only when another page is actually asked
  for, so a list exactly `max_tool_pages` long is accepted rather than refused
  for reaching the limit it may reach — and a cap of `1` no longer rejects
  every server alive. All three bound the total number of advertised tools
  (`max_tools`, defaulting to 4096), which the page and per-page byte caps
  never did.
- **Breaking**: `McpSseLimits` gains a `max_tools` field, so an exhaustive
  struct literal needs `..Default::default()`.

### A permission request names the lane a call will actually run in

- `ToolClassification::execution_category` reported the category a tool's
  descriptor *declares*, while the scheduler asks the tool with the call's
  input and then coerces a terminal tool out of a parallel lane. Every preview
  builder in the tree copied the static value, so the two could disagree — and
  they already did on a builtin: `files` declares an exclusive mutation and
  reports a parallel read for a batch that only reads.
- In-tree that direction was conservative. The mirror shape is not, and it is
  the one a host will write: a tool declaring `ReadOnlyParallel` while
  returning a mutating category from `execution_category(input)` was reported
  to the host as read-only-parallel while the runtime scheduled a mutation, so
  a host auto-approving `ReadOnlyParallel` auto-approved it.
- The authorization path now reads the scheduler's own answer rather than the
  descriptor's, which fixes every tool at once instead of the preview builders
  that remember to. Found by adversarial review of the field as it landed.

### The Streamable HTTP transport survives the servers it will meet

Adversarial review of the transport as it landed turned up ten defects. The
two that mattered most were both reachable by an ordinary misbehaving server,
and both traced to the same gap: the test fixture could not produce a server
that stalls, so neither could be written as a test.

- A notification's response body was drained outside the deadline wrapping its
  POST. `send()` resolves on the response head and the body streams lazily, so
  a server that promised a body and then went quiet left that drain waiting
  forever — inside `connect`, which `RuntimeBuilder::build_async` calls
  serially with no deadline above it. One such server hung the whole runtime
  build rather than degrading its own connection.
- A `tools/call` whose reply was lost on the `application/json` path was
  reported as a definite failure. Six exits between an accepted POST and a
  parsed reply bypassed the indeterminacy classification the event-stream path
  applied to all of them, so the same physical event got opposite answers
  depending only on which framing the server chose — and the stalled-read case
  was not merely reachable but unavoidable, since `stream_idle_timeout` always
  fires before `call_tool_timeout`. Since `McpBridgedTool` flattens the error
  to its `Display`, and only `RequestIndeterminate` says "must not be retried
  automatically", a model would retry a call that may have charged a card.
  Both paths now classify in one place, exempting a JSON-RPC error, which *is*
  the answer.
- A server that forgot a session bricked itself permanently: the client
  reported `SessionExpired` and stopped, no caller reconnected, and every tool
  from that server stayed broken for the runtime's life. The specification
  requires starting a new session, so the client now re-handshakes and re-sends
  once. That is safe even for a `tools/call`, because a 404 for an unknown
  session is a refusal before dispatch. The replacement handshake runs through
  a non-recovering path, so a recovery cannot start another recovery.
- The negotiated protocol revision is now checked against the ones this client
  implements instead of being echoed back unread. A consequence worth having:
  the header carries one of our own `&'static` constants, so no
  server-controlled bytes reach a request header on that path at all.
- Smaller: the `tools/list` page cap rejected a list exactly `max_tool_pages`
  long (and `max_tool_pages: 1` rejected every server); nothing bounded the
  list those pages accumulate into, so a server could push gigabytes through
  the walk and be stopped by the allocator rather than a limit (`max_tools`
  now bounds it); a session id is echoed on every request and so is now marked
  sensitive and held to the specification's visible-ASCII rule; a handshake
  failing after `initialize` orphaned the server-side session, and `shutdown`
  left a dead id in place; and a refused redirect is no longer treated as proof
  a call did not run, since a 303 answering a POST means the server processed
  it.

The fixture gained what it was missing — stalling, pagination, session expiry
and rotation, and per-method failures — and the suite went from 18 tests to
52. The two most important fixes were mutation-tested: reverting either makes
its test fail rather than pass quietly.

### CI checks the code it was not checking

- Every CI job ran without `--all-features`, so the `openai-oauth` feature was
  never compiled, linted, or tested there — 831 lines of credential-store code,
  which is precisely the kind that should not ship on the strength of a local
  run. Clippy, the tests, and the MSRV check now all pass `--all-features`; the
  MSRV floor still holds with them enabled.
- Nothing built the documentation, so a broken intra-doc link was invisible to
  the whole pipeline: it is neither a compile error nor a lint. A `docs` job now
  builds the workspace with `RUSTDOCFLAGS=-D warnings`, which is what would have
  caught the seven links repaired just above — including one that named a field
  on the wrong type.
- Nothing built the crate with its default features *off* either, though
  `responses-websocket` is default-on specifically so a host that only streams
  over HTTP+SSE can drop `tokio-tungstenite` from its tree. That configuration
  could have stopped compiling without failing anything; a job now checks it.

### An MCP server can be reached over Streamable HTTP

- Streamable HTTP replaced HTTP+SSE in protocol revision 2025-03-26, and
  current MCP servers are commonly streamable-only: they answer `404` on
  `/sse` because they never implemented the older transport, and `406` on
  `/mcp` because nothing in mentra sent an `Accept` header offering both reply
  types. Such a server was reachable through neither existing transport, which
  made an MCP integration impossible rather than degraded.
- `McpStreamableHttpServerConfig` and `McpStreamableHttpClient` post every
  JSON-RPC message to the one configured endpoint and read each reply from that
  same response, whether the server answers with a single `application/json`
  body or opens a `text/event-stream` in it. `RuntimeBuilder` gains
  `with_mcp_streamable_http_server` and `with_mcp_streamable_http_servers`, and
  `McpManager` gains `connect_streamable_http`; the tools bridge exactly as the
  other two transports' do.
- The session `initialize` assigns rides on every later request as
  `Mcp-Session-Id`, and `shutdown` ends it. A server is free to use no session
  at all, in which case none is invented and no header is sent.
- The transport buys a structural simplification worth naming: because a reply
  arrives on the response to the request that asked for it, this client needs
  no background reader task, no pending-request map, and no window in which a
  response can arrive before its own request future resolves — all of which the
  legacy transport's single shared stream forces on its client. The reply's id
  is still checked, because a reply carrying a different id answers a different
  question. On the streaming path a mismatched id is skipped rather than
  returned, so a server cannot hand a caller another call's result by putting
  it on the wire first.
- Two values arrive from the server and are then sent back on every request, so
  both are bounded and validated: a session id must be a usable header value
  within a length cap, and a reported protocol version that cannot be a header
  falls back to the revision this client requested rather than being forwarded.
  A newline in either would otherwise be request splitting.
- Nothing is retried and nothing is replayed. A `tools/call` whose request may
  have reached the server but whose reply never arrived reports
  `McpStreamableHttpError::RequestIndeterminate`, so a caller can tell "may
  have run" from "definitely did not". A `4xx` is exempt — those are rejections
  the server makes before dispatching the message — where a `5xx` is not,
  because a server can fail after running the tool.

### A permission request says what the call would do

- `ToolAuthorizer::authorize` saw the full classification mentra had already
  computed — side-effect level, capabilities, durability, execution category,
  approval category — and none of it survived to the session layer.
  `SessionEvent::PermissionRequested` carried a `preview` field whose doc
  comment called it "JSON-encoded preview data" while it was only the tool's
  raw input JSON. So the one place a host is meant to write approval policy was
  exactly the place the classification was thrown away, leaving a host to
  re-derive it by matching tool names and parsing the input by hand.
- `PermissionRequested` now carries `classification: Option<ToolClassification>`,
  a new type that is the authorization preview with the call's input left off.
  "Allow edits, refuse the network" is `ToolSideEffectLevel::LocalState`
  against `ToolSideEffectLevel::External`, readable from that field alone.
- The field is `Option` rather than a defaulted `ToolClassification` because an
  absent classification is unknown, not harmless: a default would let an event
  replayed from a stream recorded before this existed read as a call that
  touches nothing. It carries `#[serde(default)]` so such a stream still
  deserializes, and every request a live session emits carries `Some`.
- `ToolQueued.mutability` stays hardcoded to `Unknown`, now with a comment
  saying why rather than looking unfinished. Its three values cannot separate a
  local write from a process launch from a network call, which is the whole
  distinction this change is about; a host wanting that reads `classification`.
- **Breaking**: `SessionEvent` is not `#[non_exhaustive]`, so a downstream
  `PermissionRequested { .. }` pattern without a trailing `..`, or a literal
  constructing the variant, stops compiling.
- The classification describes the call as it stood when the approver was
  asked. A pre-execution hook returning `Modify` runs afterwards and can
  replace the input, so for an input-dependent classification the executed call
  may classify differently — a host defeating its own policy, but previously
  undocumented.

### A tool can be registered through a pointer

- `RuntimeBuilder::with_tool` takes its tool by value, and neither of
  `ExecutableTool`'s sub-traits had a forwarding impl for `Box` or `Arc` — so a
  host holding a tool behind a pointer, or wanting two runtimes to share one
  instance, had no public path in. `ToolAuthorizer` had had exactly this
  treatment for some time; the tool traits had not.
- `ToolDefinition` and `ToolExecutor` are now implemented for `Box<T>` and
  `Arc<T>` where `T: ?Sized`, so `Box<dyn ExecutableTool>` and a shared `Arc`
  both register directly.
- All eight methods forward explicitly, including every defaulted one. A method
  that fell through to its trait default instead of the inner tool would be a
  silent misrepresentation, and for `authorization_preview` it would present a
  host's tool to the approver as something other than what it is — so a test
  wraps a tool whose defaulted methods all return non-default values and
  asserts each one observed through the pointer is the inner tool's.
- **Breaking, narrowly**: `Box` is `#[fundamental]`, so a downstream crate
  could previously write `impl ToolDefinition for Box<ItsOwnTool>` and now
  collides with mentra's blanket impl. There is no `Arc` equivalent, since the
  orphan rules never permitted one. The pattern this breaks is precisely the
  hand-written forwarding the change exists to replace.
- Both trait definitions now carry the obligation in their own docs: adding a
  method means adding it to `tool::forwarding`, because a new defaulted method
  would compile and pass the suite while answering for the pointer instead of
  the tool inside it.

### A stdio MCP config cannot print its credentials

- `McpSseServerConfig` wrapped its header values so a `Debug` could not print
  them; `McpServerConfig` did not — and stdio servers are where MCP credentials
  actually live, since the de-facto `.mcp.json` format puts tokens in `env`.
  Anything that formatted a config for a log, an error, or a panic printed the
  token, which a consumer could avoid for its own configs but not for one that
  reached a `#[derive(Debug)]` struct holding it.
- `McpServerConfig` now has a hand-written `Debug` that keeps the variable
  names and replaces every value with `[redacted]`. The names are the half an
  operator needs — "it has `GITHUB_TOKEN` set" is the useful part — and keeping
  the field's type means this breaks nothing. `Serialize` is untouched, so a
  config written back to disk still carries what it was given.
- `SecretString` moved to `mcp::secret`, shared by both HTTP transports rather
  than owned by the SSE one, and deliberately does not implement `Serialize`:
  adding `#[derive(Serialize)]` to a struct holding one is a compile error
  instead of a silent leak into a config dump or a persistence layer.

## 0.19.0 / mentra-provider 0.6.0

### A pinned model learns its context window

- `Runtime::resolve_model` synthesized a bare `ModelInfo` for
  `ModelSelector::Id`, consulting the provider's listing only for
  `NewestAvailable`. Every pinned `--model` therefore resolved with
  `context_window: None`, so the window-relative compaction threshold applied
  to none of them — including the Gemini models that do report a limit.
- A named model is now looked up in the listing too, and the listed entry wins
  when it is found. The lookup is best-effort in both directions: a provider
  that cannot list, fails to, or simply does not name this id still resolves,
  because a pinned id is a fact about the caller's intent rather than a claim
  the listing has to confirm.
- `Session::context_window` reads the value the threshold is actually computed
  from, so a host no longer has to mirror the `ModelInfo` it last handed over
  and watch the mirror desync the moment anything calls `set_model`.

### Filling in what the last batch left unreachable

- `RuntimeBuilder::with_openai_compatible(id, base_url, api_key)` registers an
  OpenAI-compatible endpoint before the runtime exists.
  `Runtime::register_openai_compatible` needs a built runtime, which is no help
  to a host that must settle its provider first, and the keyless case had no
  clean spelling because a static credential source cannot say "none" — `None`
  here says it.
- `Session::compact` outside a turn emitted nothing on the session stream. The
  agent event forwarder is installed between `begin_turn` and `finish_turn`, so
  a compaction run on its own had no tap and a host watching saw the transcript
  shrink with nothing explaining it. It now forwards for the duration of the
  compaction — no status change and no turn counter, just the forwarding.
- `Runtime::skill_body` returns a skill's body whether or not the model may
  invoke it. `disable-model-invocation` promised that a host could still run
  such a skill, and no public API returned one: `load_skill` refuses it, and
  that refusal is the point.
- `ToolContext::register_subagent` and `finish_subagent` now emit
  `SubagentSpawned` and `SubagentFinished`. They mutated the parent's snapshot
  while the events were emitted only by the `task` intrinsic, so a host's own
  delegating tool left a child in the snapshot and invisible to every observer.
- `MockRuntimeBuilder::with_post_hook` lets a scripted runtime exercise a
  `PostExecutionHook`, and `model_context_window` gives the scripted model a
  window to compact against. `with_tool_authorizer`'s doc comment had been
  concatenated above `with_pre_hook`, leaving it undocumented; both are on
  their own methods again.

### A registered tool can delegate the way the task intrinsic does

- Three pieces of delegation machinery were `pub(crate)` for the `task`
  intrinsic's sole use, so a host's own delegating tool could do the work but
  none of the bookkeeping.
- `ToolContext::relay_subagent_usage` puts a delegated run's `UsageReport` on
  the parent's event stream. A subagent has its own event bus, so an observer
  watching the parent saw none of what the child spent — while that spend
  counted against the parent's `token_budget` all along.
  `relay_subagent_events` is the general form, taking a filter, because
  relaying everything means a parent's observer sees two interleaved runs.
- `ToolContext::record_delegation_request` and `record_delegation_result` write
  the `DelegationArtifact` and `DelegationEdge` entries a transcript reader
  follows to reconstruct who asked whom for what. Without them a tool's
  delegated result appeared in the transcript with nothing saying where it came
  from.
- `AgentEventTapGuard` is public, since a relay is only alive while its guard
  is. Both relay methods are `#[must_use]`: binding one to `_` ends the relay
  before the child has said anything, which is the one mistake here that is
  easy to make and silent.

### An image-only turn is no longer a blank message

- `SessionEvent::UserMessage` carried text and nothing else, so a turn that was
  a pasted screenshot and nothing typed announced `text: ""`. A client
  rendering the stream showed an empty user message, and the transcript read as
  though the person had sent nothing at all. The event now carries
  `image_count`.
- Memory ingestion mapped an image to `None`, so the same turn reduced to an
  empty line and disappeared from any recalled episode. An image now projects
  as `image attached` — not the pixels, which memory has no use for, but the
  fact that the turn carried one.

### A skill can be kept out of the model's reach

- `SKILL.md` frontmatter parsing read `name` and `description` and ignored
  everything else, so `disable-model-invocation` — the convention's way of
  saying "a person invokes this, not the model" — did nothing at all.
- A skill that sets it is left out of the list the model is shown and refused
  by `load_skill`. Left out rather than listed-and-refused, because naming a
  skill to the model and then declining it is an invitation followed by a
  refusal. Both `disable-model-invocation` and `disable_model_invocation` are
  read, since the convention uses hyphens and Rust callers reach for
  underscores.
- The skill is still loaded and still appears in `Runtime::skills`, now with
  `SkillInfo::model_invocable` saying which it is. That is the point of the
  flag: a host driving skills itself can still run it.

### A tool call is checked against the schema its tool published (#23)

- A tool advertises an `input_schema` to the model and nothing ever compared a
  call against it. A missing required field or a string where a number belonged
  reached the tool's own code, where it became a deserialization error the
  model could not act on — or, for a tool reading fields loosely, did the wrong
  thing quietly.
- Calls are now validated before authorization, so a malformed call is
  corrected rather than put to a person for permission, and the model is told
  which field and what was expected.
- The validator is deliberately partial. It covers what models get wrong — a
  missing required field, a wrong scalar type, a value outside an `enum`, a
  misspelled property under `additionalProperties: false` — and ignores
  keywords it does not implement rather than refusing a call over them. A whole
  number arriving as `10.0` satisfies `integer`, because providers serialize it
  that way and failing it would fail a correct call.
- Terminal-output tools are exempt: such a tool's result *is* the turn's value
  and it validates that value itself, so rejecting the call here would turn a
  turn that fails cleanly into one that asks the model to try again forever.
- Turning this on immediately caught one of its own: `edit` accepted a flat
  `old_string`/`new_string` pair that its published schema never mentioned,
  while declaring `edits` required. The schema now describes both shapes the
  tool actually accepts.

### A duplicate tool name can be refused rather than silently replacing (#24)

- `register_tool` replaces a tool of the same name. That is right for
  deliberately overriding a builtin and wrong for anything loading tools it did
  not write — an MCP server, a plugin, a user's config — where a collision
  means calls meant for one implementation reach another and nothing says so.
- `Runtime::try_register_tool` reports a `ToolNameCollision` and leaves the
  registry untouched. `Runtime::unregister_tool` removes one by name and says
  whether there was one; it was crate-private before, so a host could add a
  tool but never take it back.

### A host can drive the session controls the model already had

- `Session::compact(instructions)` compacts on demand. The model could already
  ask for this through the `compact` intrinsic; the person whose session it is
  could not, because `Agent::compact_history` is crate-private. `instructions`
  says what to keep — "hold on to the migration plan, drop the log spelunking"
  — and is *added* to the standing continuity requirements rather than
  replacing them, so asking for one extra thing cannot lose the file paths and
  command outcomes every summary needs.
- `Session::set_name` renames a session. A name was otherwise fixed at
  creation, so a host that opens a session before knowing what the conversation
  is about was stuck with the placeholder it guessed.
- `Session::reasoning` and `Agent::reasoning` report what `set_reasoning` last
  set. An effort picker that cannot read the current value has to keep its own
  copy and hope the two never diverge.
- `PersistedAgentSummary` carries `created_at` and `updated_at`. The `agents`
  table has had both columns all along; nothing exposed them, so a host could
  not order its session list by recency. They are `Option` because a volatile
  store has no first or last write to report.
- `Runtime::delete_agent` removes an agent's record and its persisted memory
  together — removing one without the other leaves a row that cannot be
  resumed. Deleting an agent that is already gone succeeds.

### A session can be tagged with its own runtime identifier

- The runtime identifier was fixed when the runtime was built, so every session
  minted on one runtime carried the same tag and
  `Runtime::list_persisted_agents` could not tell one workspace's sessions from
  another's. A host serving several workspaces from a single runtime — an
  editor with more than one project open — had no way to answer "which sessions
  belong to this project".
- `Runtime::create_session_with_options` takes a `SessionOptions` carrying the
  config, the project id, and an optional `runtime_identifier` for the rows this
  session mints. `create_session_full` is unchanged and delegates to it.

### Search skips what the repository already ignores

- The workspace search walk had no notion of `.gitignore`, did not skip `.git`,
  and did not skip hidden entries, while `limit` bounded *matches* rather than
  files visited. A low-yield `grep` at a Rust workspace root therefore walked
  all of `target/` before returning, and reported matches out of build output
  as though they were source.
- `grep` and `glob` now skip `.git`, hidden entries, and everything the
  `.gitignore` and `.ignore` files exclude — including per-directory ignore
  files, where a nested file's rules override the ones above it as git's own do.
  `SearchOptions::respect_ignore_files` controls it and defaults to on; the
  `grep` and `glob` tools take an `include_ignored` flag for the searches that
  do want build output.
- `ls` is unchanged and still reports everything in a directory. It answers
  "what is here", and hiding entries from that answer is a surprise rather than
  a convenience.
- Matching uses the `ignore` crate; the traversal does not. The runtime's own
  walk reauthorizes every child against the agent's read roots before
  inspecting or following it, so a symlink cannot lead a search out of the
  workspace, and a third-party walker doing its own traversal cannot make that
  check. The filter is applied after authorization, never instead of it.

### A hook can govern what a tool result shows the model

- `PreExecutionHook` was the only seam that could change anything.
  `RuntimeHook::on_event` sees `ToolExecutionFinished` and can only watch it
  into the audit store. That left the question a pre-execution hook cannot
  answer: whether a call is acceptable is often only decidable from its
  *output* — a grep that pulled a credential out of a file nobody meant to
  expose, a command whose stderr carries an internal hostname. Up front, the
  output does not exist yet.
- `PostExecutionHook::post_tool_execution` returns
  `ResultDecision::{Keep, Replace { content, is_error }}`, registered with
  `RuntimeBuilder::with_post_hook`. The context carries the tool name, the call
  id, the working directory, the result, and the input the tool *actually ran
  with* — after any `HookDecision::Modify`, so a hook judges what happened
  rather than what was asked for.
- Hooks run in reverse registration order, where pre-execution hooks run
  forward, because the two bracket the call: whoever registers first is
  outermost, seeing the input first on the way in and the result last on the
  way out. Each hook sees the result as its predecessors left it.
- The hooks run before the result pager, so a hook sees the whole result rather
  than its first window, and whatever it returns is still bounded afterwards.
  Only genuine executions reach them — a call blocked before it ran has no
  output to judge.
- A hook governs the model's view, not the record.
  `AgentEvent::ToolExecutionFinished` has already carried the unmodified result
  to every subscriber by the time a hook is consulted, so the audit trail still
  says what actually happened.

### A run that overflows the context compacts instead of dying

- Every provider reports "this request is too long" as an ordinary 400,
  indistinguishable by status from a malformed request. mentra treated it as
  one: non-retryable, and the run ended. But the two call for opposite
  responses — a malformed request fails identically forever, while an overflow
  succeeds as soon as the transcript is shorter.
- `ProviderError::ContextLengthExceeded` separates them.
  `ProviderError::from_http_response` recognizes it from what the providers
  actually say — OpenAI's `context_length_exceeded`, Anthropic's `prompt is
  too long`, Gemini's `exceeds the maximum number of tokens`, vLLM's `please
  reduce the length` — on a 400 or 413 only. The marker list is deliberately
  narrow: a false positive would throw away transcript to fix something
  compaction cannot fix. It is *not* transient, because retrying the same
  request unchanged reaches the same refusal.
- A run that hits it compacts and sends once more. Only once: a second refusal
  after compacting is not something more compacting fixes, and looping would
  grind the transcript away one summary at a time. The recovery ignores
  `auto_compact_threshold_tokens` entirely — a threshold is a guess about what
  will fit, and the provider has just answered the question.

### Auto-compaction is measured against the model, not against 50,000

- `auto_compact_threshold_tokens: Some(50_000)` was the one model-dependent
  constant in the stack that was model-independent. 50k is most of a 64k
  window and a rounding error in a 1M one, so the same default either compacted
  a large model far too eagerly or left a small one to overflow.
- `CompactionConfig::auto_compact_threshold_percent` defaults to 75 and wins
  whenever the model's context window is known, leaving a quarter of the window
  for the turn that follows the compaction. `auto_compact_threshold_tokens`
  keeps its meaning and its 50,000 default for models whose window is not
  known, and setting it to `None` still disables auto-compaction outright — a
  known window does not switch it back on.
- `CompactionConfig::auto_compact_threshold(context_window)` resolves the two
  into the number a run is actually measured against. `Agent::context_window`
  reports what the agent's model said. It is not persisted: the window belongs
  to the model listing rather than to the agent, so a resumed agent falls back
  to the absolute threshold until a host hands it a `ModelInfo` again.

### A model says how much context it has, and a host can ask what a turn will cost

- `ModelInfo` had no context window, so nothing downstream could be expressed
  relative to the model it was about. `ModelInfo::context_window` is populated
  from the provider's own listing where one reports it — Gemini's
  `inputTokenLimit` — and is `None` for Anthropic and the Responses family,
  whose listings say nothing about a limit. `ModelInfo::with_context_window`
  sets it for a host that knows the number.
- `memory::estimated_request_tokens` is public. It is the estimate the
  runtime's own auto-compaction is evaluated against, and until now a host had
  no way to report context usage at all: a provider reports what a turn cost
  only after it has run, while a usage bar has to say what the next turn will
  cost before it is sent.

### mentra speaks the wire the OpenAI-compatible ecosystem actually serves

- `WireApi` had three variants and none of them was `chat/completions`. Every
  provider that was not Anthropic or Gemini posted to `v1/responses`, which is
  OpenAI's own wire and almost nobody else's. Pointing mentra at DeepSeek,
  Groq, Together, Fireworks, Mistral, xAI, vLLM or llama.cpp produced a 404 —
  and a 404 on a custom base URL reads like a typo in the URL, not like a wire
  mismatch, so the failure did not even say what was wrong.
- `WireApi::OpenAiChatCompletions` and `chat_completions::ChatCompletionsProvider`
  implement that wire. It is not a variation on Responses: a flat `messages`
  array rather than typed input items, tool results as their own `role: "tool"`
  messages rather than blocks inside a user turn, tool arguments as a JSON
  string rather than a value, and `max_tokens` rather than `max_output_tokens`.
  Streaming reuses the same SSE plumbing, opening and closing content blocks
  around a wire that has no notion of either.
- `Runtime::register_openai_compatible` and
  `register_openai_compatible_without_credentials` register one by id and base
  URL — the second for a local server that wants no key.
  `provider::openai_compatible::OpenAiCompatibleProvider` is the type behind
  them.
- The Ollama and LM Studio presets were registered on the Responses wire.
  Ollama has never served `v1/responses`, and LM Studio's OpenAI-compatible
  surface is `chat/completions`. Both now use it.
- Separated reasoning is read: `reasoning_content` as DeepSeek and vLLM spell
  it, `reasoning` as several gateways do, both becoming thinking blocks. It is
  never sent back, which is what the providers that emit it ask for.
  `stream_options.include_usage` is requested, without which a streamed turn on
  this wire reports no usage at all.
- A stream that ends without `[DONE]` still closes its blocks, because plenty
  of endpoints simply close the connection.

### A stalled stream fails instead of hanging

- All three HTTP clients were built from a bare `reqwest::Client::builder()`,
  with no timeout of any kind. `stream_idle_timeout` existed on
  `ProviderDefinition` and only the Responses websocket transport read it, so a
  provider that accepted a turn over SSE and then stopped sending held the
  stream open until whatever deadline the caller happened to have — and a caller
  without one waited forever.
- The Anthropic, Responses, and Gemini clients now apply the definition's
  `stream_idle_timeout` as a read timeout. It bounds the gap between chunks
  rather than the length of a turn, so a response that legitimately takes
  minutes is unaffected while silence is not, and the timer resets on every
  chunk that does arrive.
- A stream that trips it fails with a transport error, which
  `is_transient_provider_error` already classifies as retryable, so the run
  retries it on the schedule the host configured rather than dying.

### An Anthropic request caches the conversation, not just its preamble

- Anthropic requests carried two cache breakpoints, on the system prompt and on
  the last tool definition. Both are static for the life of a session: they
  cache the preamble and nothing that grows. Every turn therefore re-read the
  whole transcript at full input price, and the longer a session ran the more
  each turn cost.
- The two remaining breakpoints Anthropic allows now go at the end of each of
  the last two user messages. Two rather than one because a breakpoint is both
  where an entry is written and where one is read: the newest user message
  writes the prefix through the current turn, and the one before it is where
  this request reads what the previous turn wrote. A single moving breakpoint
  leaves the previous write at no marked position.
- The end of a user message is the boundary because everything before it — the
  preamble, every earlier turn, and the tool results just appended — is settled
  by then and never rewritten.

### Truncated output keeps the end a failure is reported at

- Both places mentra cuts oversized output kept the head. A command's most
  load-bearing lines are at both ends — the echo and early context at the top,
  the assertion that tripped and the stack it unwound at the bottom — and a
  head-only window is the one that reliably misses the half explaining why the
  command failed.
- A capped stdout or stderr capture now keeps a head window and a tail window
  with `[... <n> bytes elided ...]` between them, so the result never reads as
  contiguous output. The whole stream is still drained, so a cap never blocks a
  child on a full pipe, and the kept bytes still never exceed
  `max_output_bytes_per_stream` — the marker is paid for out of the same budget.
- `ToolOutputLimiter` splits its byte and line budgets the same way, and its
  `[truncated: showing N of M lines; ...]` marker now counts both windows.
- A budget too small to hold two useful windows — under 256 bytes, or under four
  lines — still spends all of it on the head. Half of four lines says less than
  the whole of it does, and every existing small-budget result is unchanged.

### A usage report says what was spent thinking

- `TokenUsage` has carried `reasoning_tokens` and `thoughts_tokens` since the
  providers that report them were added, and both were dropped at the
  four-field `AgentEvent::UsageReport`. A host watching the event stream could
  see that a reasoning model cost more without being able to say how much of it
  was reasoning.
- Both now ride on `AgentEvent::UsageReport` and `SessionEvent::UsageReport`.
  They stay two fields rather than one sum because the wires disagree about
  what the number includes: the Responses wire reports `reasoning_tokens` as a
  slice already inside `output_tokens`, Gemini reports `thoughts_tokens`
  outside its candidate count, and Anthropic reports neither because it bills
  thinking as ordinary output. `ProviderDefinition::reports_reasoning_tokens`
  and `reports_thoughts_tokens` already say which to expect.
- Matching on `UsageReport` without a `..` rest pattern needs the two new
  fields.

### An agent keeps the tool results it read

- `CompactionConfig::keep_recent_tool_results` defaulted to 3. The rewrite it
  drives, `micro_compact_history`, runs before every provider request, at any
  context size, on any model: every tool result over 100 bytes except the last
  three was replaced by `[Previous: used <tool>]`. An agent that read five files
  could see three of them, and nothing in the run said which two it had lost.
  The threshold that is supposed to decide when history is too large,
  `auto_compact_threshold_tokens`, never entered into it.
- The default is now `usize::MAX` — the value the function already treated as
  off, short-circuiting before it indexes tool results or rewrites anything. A
  harness whose tool results are genuinely disposable can still lower it; a
  harness that reads files no longer has to know to.

### A host chooses how long to wait for a rate limit

- mentra's provider backoff was two private constants: 500 ms, doubling, capped
  at 5 s, five attempts — about twelve and a half seconds in total. That is a
  schedule for a blip, a reset connection or a proxy restarting, and it is the
  wrong shape for a rate limit, which lasts as long as the window it belongs to
  and is routinely a minute. A gateway answering 429 six times in fourteen
  seconds spent a run's whole budget inside the window and then lost the turn,
  and no host could say otherwise.
- `RunOptions::provider_retry` is a `ProviderRetry { base_delay, max_delay,
  retry_after_cap }`. Its defaults are exactly the old numbers, so nothing
  changes for anyone who does not ask. `RunOptions::with_provider_retry` sets it
  in one call. The count of attempts stays on `retry_budget`, where every host
  that has ever changed it already writes it — one number, one home, and no
  spelling of a moved public field would have kept those lines compiling.
- A 429 or 503 that carries `Retry-After` is now waited out. The longer of the
  schedule and the header wins, because the two answer different questions: the
  schedule is the host's floor on how hard it is willing to push a provider, and
  the header is the provider's floor on when it will answer again — waiting the
  shorter of them satisfies neither. Both spellings RFC 9110 allows are read, a
  count of seconds and an HTTP-date, and a date already in the past means retry
  now.
- The server's number is clamped to `retry_after_cap` — one minute by default —
  before it is considered, so a provider answering `Retry-After: 3600` cannot
  park a run for an hour. The clamp never shortens a schedule the host chose: it
  bounds what the other end asked for, nothing else. `AgentEvent::RetryAttempt`
  reports the delay actually taken, header-driven or not.
- Retries still count against `model_budget`, unchanged, and both fields now say
  so: an attempt that failed still reached for the provider, and that is what
  the bound bounds. A host raising `retry_budget` to sit out a rate limit should
  raise `model_budget` with it, or leave `model_budget` at `None`, where the two
  never meet.
- A delegated run inherits both — `RunOptions::child()` now carries
  `provider_retry` and `retry_budget` where it used to reset them. They are not
  an allowance either run spends but a description of the provider both of them
  dial, and that endpoint's rate-limit window does not shorten because the
  caller delegated. A child that reset them met the same limiter with the
  schedule its parent had already found too short, and every host would have had
  to restate its own policy at each delegation boundary to prevent it. They
  aggregate nothing, so patience in a child costs the parent none of its own;
  `deadline` and `cancellation`, which already carried, stay the bound on how
  long all of it may take. `tool_budget`, `model_budget`, and `round_strategy`
  still reset — those bound work a child does rather than describe what it talks
  to.
- A latent panic went with it. The doubling clamped its shift to `usize`'s width
  and then applied it to a `u32`, so a 33rd attempt would have overflowed —
  unreachable at a budget of five, and reachable the moment raising the budget
  became the supported thing to do.

### An HTTP error remembers the Retry-After it was sent

- A rate limit is the one failure whose recovery time the server knows and the
  client cannot guess, and `Retry-After` is how it says so — but the header died
  with the `reqwest::Response`, which nothing above mentra-provider ever sees.
  `ProviderError::Http` now carries `retry_after: Option<Duration>`, read off
  the response at the moment it becomes an error, and
  `ProviderError::retry_after()` answers the same question for `Retryable`'s
  existing `delay` so a backoff need not know which variant it is holding.
- `ProviderError::from_http_response` is the constructor every provider in the
  crate now uses. It takes the status, the hint, and the body off one response,
  so a call site cannot capture one and forget another.
- Compatibility: code that builds or matches a `ProviderError::Http` literally
  names the new field, the same way `CommandRequest`'s `target` was added.
  `from_http_response` replaces the literal at a construction site; a `match`
  arm that does not care adds `..`.

### A host chooses the Responses transport

- mentra-provider has shipped two Responses transports for releases — HTTP+SSE
  and a websocket driven by `response.create` frames — and the websocket one has
  been unreachable from mentra the whole time. Nothing in the runtime ever wrote
  `ResponsesRequestOptions.transport`, so every request went out over HTTP+SSE
  whatever the endpoint was capable of, and a gateway answering `101 Switching
  Protocols` on `/v1/responses` had no way to be used as one.
- `RuntimeBuilder::with_responses_transport` chooses it. Runtime scope, because
  a transport is a property of the connection to a provider rather than of one
  run: two runs against the same endpoint on different transports are two
  different conversations with it. The choice settles every request the runtime
  makes — turns and compaction alike, since a run that summarizes over a
  different transport than it talks over is the same silent split one level
  down. `ResponsesTransport` is reachable as `mentra::ResponsesTransport` and
  `mentra::provider::ResponsesTransport`.
- Left unset, nothing changes: each request's own options stand, which is
  HTTP+SSE unless a host set otherwise. Set, the runtime's answer holds over a
  disagreeing `AgentConfig`, because two live opinions about one socket is not a
  state worth keeping.
- `Runtime::responses_transport()` reads the choice back. A transport is
  otherwise the one piece of a runtime's configuration nothing can observe — a
  registered tool shows up in `Runtime::tools()`, a provider in
  `Runtime::providers()`, but a transport reaches only the requests the runtime
  sends — which leaves anything wrapping mentra able to test its own field and
  nothing past the seam, and a host wanting to report its own configuration with
  no way to ask.
- A provider whose capabilities report `supports_websockets: false` — anthropic
  and gemini — refuses an explicit websocket selection at its first request,
  naming itself, before anything is sent. Answering over HTTP+SSE instead would
  return a stream nobody asked for and hide a misconfigured runtime behind a
  working one; `stream_response` already takes that stance for a transport that
  is not compiled in, and this is the same refusal one layer up. The refusal is
  terminal, so the retry budget is not spent re-asking a question whose answer
  cannot change.

### A rule pattern matches the call, not a path

- A remembered permission rule's `pattern` is matched against the JSON encoding
  of the call's structured input, but it was matched with a path globber, whose
  `*` stops at `/`. `serde_json` writes map keys in order, so any preview
  carrying an absolute path — a `cwd`, a file argument — put every key
  serialized after it out of reach: a rule written `**"mode":"command"**`
  matched nothing at all, and only a pattern that spelled out the absolute path
  ever worked. The failure was silent in the worst way. The rule saved, the
  store reported success, nothing warned, and an operator who believed they had
  remembered an answer had in fact written a rule that would never answer a
  call again. This is older than targets: `mode` has been unmatchable for any
  absolute cwd for as long as the field has existed.
- JSON's own punctuation was read as glob syntax for the same reason — `{`…`}`
  as brace alternation, `[`…`]` as a character class — so a pattern quoting the
  front of an object matched something other than the object it quoted.
- Patterns are now matched by a separatorless wildcard matcher: `*` matches any
  run of characters, `/` included; `?` matches exactly one character, counted
  as a `char` and not a byte; everything else, punctuation included, is
  literal. Matching stays anchored, so a rule about a fragment is still written
  `*fragment*`. `**` means what `*` means, which keeps every rule persisted
  under the old semantics — where `**` was the only way to cross a separator —
  answering exactly as it did.
- Only the permission matcher changed. The workspace file globber still matches
  real filesystem paths, where `/` is a separator and `**/*.rs` has to mean any
  depth.

### A command can name where it runs

- A host could install one executor and nothing more: `CommandRequest` said
  what to run and under what limits, never where, so a runtime that could
  reach a macOS build host over SSH had no way to be told that *this* command
  was for it. `CommandRequest` now carries `target: Option<String>`, and
  `RuntimeHandle::execute_shell_command_on` and
  `ToolContext::execute_shell_command_on` (also on `ParallelToolContext`) put
  a name on one call. `None` is the local executor, and the untargeted methods
  are that call with `None`.
- The name is execution data, not policy. It rides on the request to the
  installed `RuntimeExecutor` and is read only there — which names exist and
  what each one reaches is the host's business. Everything that guards a local
  command guards a targeted one unchanged: working-root authorization, shell
  validation, the timeout clamp, the environment allowlist, the output cap,
  and the hooks that record a denial. Naming a target chooses where an
  authorized command runs; it is never a way around what authorized it.
- `LocalRuntimeExecutor` serves no name and refuses any request that carries
  one — "no executor serves target `mac`; the local executor only runs
  untargeted commands". Falling back to a local run would be the exact failure
  a target exists to prevent: a command addressed to another machine quietly
  executing on this one.
- Background tasks stay local in this release. `start_background_task` always
  sends `target: None`, because a task outlives the call that started it and
  nothing yet carries a remote task's fate back to the agent waiting on it.
- Additive for existing code: the field defaults to `None` on deserialization,
  the `run_command` convenience method on `RuntimeExecutor` keeps its
  signature and builds untargeted requests, and an executor that ignores
  `target` behaves exactly as it did. Code that constructs a `CommandRequest`
  literally names the new field.

### The local executor can be decorated without being copied

- `LocalRuntimeExecutor` is now re-exported from `mentra::runtime` beside the
  `RuntimeExecutor` trait. A host can wrap the concrete executor to add scoped
  request context while retaining Mentra's timeout, output-cap, process-group,
  kill, and reap behavior instead of copying it or mutating process-global
  state ([#19](https://github.com/oops-rs/mentra/issues/19)).

### A remembered refusal says why, every time

- A rule remembered from a denial kept the verdict and its scope but not the
  reason, so the host explained itself exactly once: the first refusal carried
  the approver's words, and every call the rule answered afterwards read only
  "blocked by remembered session rule" — nothing actionable in it, and nothing
  to stop the model from asking again. `RememberedRule` now carries the
  refusal's reason, written at remember time, and a remembered denial reads it
  back: "«the original reason» — remembered from an earlier refusal, so asking
  again will not change it."
- Allows stay reasonless on purpose — an allow explains itself by happening.
  Rules persisted before the field existed load as reasonless and deny with
  the generic message they always had; the SQLite store grows the nullable
  column on open by the same migration pattern `project_id` used, and a
  database written by the new code still opens under old code, whose queries
  name their columns.

### A typed turn can keep its tools

- A turn that answers into a schema used to hold exactly one tool: the
  generated terminal tool, forced. Right for shaping what the conversation
  already holds, and a two-turn ceremony for everything else — every
  read-then-shape workflow ran one turn to gather and a second to answer, and
  a caller who asked a one-turn typed run to "review the files" got an empty
  answer from a model that could open nothing, reported as success.
  `TerminalOutputSpec::with_tools()` is the opt-in third way: the ordinary
  toolset rides beside the terminal tool, no choice is forced, and the run
  works as many rounds as it needs before ending the turn with the terminal
  call. The default is unchanged.
- A terminal call still ends the round it appears in. Calls scheduled after
  it get an explicit `is_error` "not executed" result rather than vanishing,
  and a second terminal call in the same round is one of those skipped calls —
  first answer wins, by the machinery that already existed.
- While a working typed turn runs, `tool_choice` is `Auto` regardless of the
  agent's configured choice: forcing the terminal tool would end the turn
  before any work happened, and a configured `Tool { .. }` would keep the turn
  from ever reaching the call that ends it.
- One reporting change reaches the default mode: a typed run whose provider
  answered nothing at all is now reported as the missing terminal call it is,
  rather than as `EmptyAssistantResponse` — the same fact, answered for the
  question the typed path actually asks.

### The Responses websocket transport is a feature

- `tokio-tungstenite` was an unconditional dependency of mentra-provider,
  linked by every dependant for a transport most can never reach: HTTP+SSE is
  the Responses family's default and what every non-OpenAI preset uses, and
  the websocket path runs only when a caller explicitly sets
  `ProviderRequestOptions.responses.transport` to `WebSocket`. The transport
  now sits behind a `responses-websocket` feature, default-on in both
  mentra-provider and mentra so an upgrade takes nothing away; a host that
  never selects it can disable default features and drop the websocket client
  (and futures-util's `sink` adapter, which moved into the feature with the
  only code that drives it) from its tree.
- A build without the feature does not fall back to HTTP. Selecting the
  websocket transport is an explicit choice, and answering it over a transport
  the caller did not ask for would hide a misconfigured build behind a working
  one — so `stream_response` returns a typed
  `ProviderError::UnsupportedCapability` naming the feature to rebuild with,
  pinned by a test that runs only in no-feature builds.
- mentra's own dependency on mentra-provider now sets
  `default-features = false` and forwards the feature explicitly, so turning
  it off at the mentra level actually bites instead of being re-defaulted one
  crate down.

### A run that ends on a bound now says so

- The two graceful bounds — `RunOptions::stop` and `RunOptions::token_budget`
  — end a run at a round boundary with the transcript committed and an `Ok`,
  exactly the way the model finishing does. That was the right behavior and a
  silent report: a caller owing a distinct exit code for a tripped bound had
  nothing typed to read, and recomputing `reported >= budget` after the fact
  answers a slightly different question than the runner answered at the
  boundary. The runner now records its own decision in a write-once slot on
  the options, read back through `RunOptions::ended_early()` on any clone of
  the handle — the same sharing rule as `reported_tokens()`.
- `EarlyEnd` is `#[non_exhaustive]`, with `StopRequested` and `TokenBudget`.
  When both were true at the boundary the stop wins: it is an instruction the
  caller issued, where the budget is an ambient bound that merely also held —
  and the runner's own control flow checks it first.
- `RunOptions::child()` derives a fresh slot rather than sharing the parent's:
  a child ending on the shared budget ended its own run at its own boundary,
  and the parent records for itself when it reaches its own. Sharing would let
  a delegated run's ending be read as the parent's, including on a parent that
  went on to finish normally.

### A scripted runtime no longer leaves a database behind

- `MockRuntime` used to default to a `SqliteRuntimeStore` at
  `<temp>/mentra-mock-runtime-<nanos>.sqlite`. Nothing ever deleted those
  files: a full downstream suite left dozens behind per run, and one
  development machine had accumulated 38,782 of them. The default is now a
  `VolatileRuntimeStore`, which also drops the transcript and tool-output spill
  artifacts a scripted run never needed.
- Naming that file after the wall clock also made it shared state. Two mocks
  built inside one nanosecond were handed the same database, and since agent
  ids are unique only within a process, two test binaries running concurrently
  could mint the same id against it — the second `spawn` then failed with
  `LeaseUnavailable("... already leased by another runtime")`. Each mock now
  gets its own store, so the collision is unreachable rather than rare.
- `MockRuntimeBuilder::with_store` is unchanged, and remains the opt-in for a
  test that needs state to outlive the mock: reopening the same path from a
  second runtime, or inspecting the database directly. The caller owns that
  path's cleanup; the default leaves nothing to clean up.
- The default runtime identifier gained a process-wide counter alongside its
  timestamp, for the same reason. Two mocks sharing one caller-supplied store
  could otherwise share an identifier, and `resume` / `list_persisted_agents`
  would mix their agents.
- mentra's own suites got the same treatment where nothing needed disk: the
  `public_api` harness and the memory-journal tests build volatile stores
  instead of nanos-named SQLite files. Tests that exercise SQLite itself, or
  resume across a restart, still use real files by design.

### Building a runtime no longer opens a store the caller replaced

- `Runtime::builder()` used to prepare recovery on the default SQLite store
  while it assembled the handle — opening the connection, creating
  `~/.../mentra/workspaces/<cwd-hash>/`, and running the schema. `with_store`
  then swapped that store out. Every embedder that supplies its own store, and
  every test suite that runs against a temporary or volatile one, still had the
  machine-wide default database created underneath it, on a machine that may
  never have run mentra before.
- Recovery now runs at the build boundary — in `build` and `build_async` — on
  whichever store the builder ended with. Constructing a `SqliteRuntimeStore`
  only records a path; nothing opens it before the choice of store has settled.
- `with_store` no longer prepares the store it binds, because it cannot know it
  holds the final one: called twice, it would prepare a store the caller went
  on to discard. With one call site, recovery runs exactly once per built
  runtime, which also keeps the `RecoveryPrepared` audit trail readable as "how
  many times did this runtime start?".
- No behavior change for a runtime that keeps the default store: it is still
  recovered before first use, just later.

### Delegated work counts against the delegating run's budget

- A model calling the `task` intrinsic used to get a subagent running on
  `RunOptions::default()` — a fresh, zeroed token counter and no bounds at all.
  Delegated tokens escaped the parent's `token_budget`, and a parent's
  cancellation, stop, or deadline never reached the child. A run given a budget
  could exceed it by delegating, which is the one thing a budget exists to
  prevent. The delegated run now uses the parent run's `RunOptions::child`, so
  parent and child trip one shared bound and one cancel ends both.
- One edge worth knowing when you set a `token_budget`: a round is always
  allowed to finish, so the round that crosses the bound can be the one asking
  to delegate. The child then inherits an already-spent budget and stops before
  its first model request, which the parent sees as a failed delegation rather
  than an empty successful one. Delegation near the bound fails visibly instead
  of quietly returning nothing.
- The child's `UsageReport` events are relayed to the parent's event bus, so an
  observer summing the parent's stream sees the same total the shared
  accounting handle is checked against. The relayed events carry nothing
  distinguishing them from the parent's own rounds — the aggregate is the
  point, and `AgentEvent::UsageReport` has no agent field to put a mark in.
- `ToolContext::child_run_options` and `ParallelToolContext::child_run_options`
  give a custom tool that spawns a subagent the same derived options the `task`
  intrinsic now uses. A tool that calls `Agent::send` on the child it spawned
  still gets the old unbounded behavior; this is the one-line change that fixes
  it.
- `Session::spawn_subagent_with_options` runs a detached subagent under
  caller-supplied options. Plain `Session::spawn_subagent` is unchanged and
  still runs on defaults: it is host-initiated with no parent run in flight, so
  there is nothing for it to inherit — pass a turn's `RunOptions::child` to the
  new variant when you want the subagent bounded by that turn.
- The `RunOptions::child` rustdoc claimed mentra never spawns a child run from
  a parent's `Agent::run` call. The `task` intrinsic always contradicted that;
  the doc now names the path that inherits and the ones a host drives.

### A session can end a turn in a typed value

- `Session::append_turn_to_output<T>` is the session-level counterpart to
  `Agent::run_to_output`, as `append_turn_with_options` is to `Agent::run`. A
  host that drives a conversation through a `Session` — for the event stream
  and the permission handle — can now get a typed final answer without
  dropping to the agent and losing the session's bookkeeping.
- A typed turn announces itself on the stream exactly as any other turn does:
  a `UserMessage` going in, and on success one `AssistantMessageCompleted`
  carrying the text of the turn's final assistant message. That is whatever
  prose the model wrote alongside the terminal tool call, often nothing. The
  typed value is deliberately not put there — it already reaches the stream as
  the terminal tool's `ToolQueued` input and `ToolCompleted` summary, and a
  client reading `AssistantMessageCompleted` as "what the assistant said"
  would render a tool payload as prose.
- One asymmetry to know when wrapping it: a value that does not deserialize
  into `T` fails after the agent committed the exchange, so the transcript
  holds the terminal call and its result even though the call returns `Err`.
  The turn counter still does not move, as for any failed turn.

### A denied permission can say why

- `PermissionDecision` gained a `reason` field and a
  `PermissionDecision::with_reason` builder. What a host puts there becomes
  the denied call's tool result, so a refusal can tell the model that this run
  does not allow writes rather than only that something was denied — which is
  the difference between a model that stops and one that retries the write.
  Every existing constructor leaves it unset and an unexplained refusal still
  reads "denied by session approver", so nothing changes until a host opts in.
- **Breaking** only for callers building a `PermissionDecision` from a struct
  literal rather than its constructors; those need the new field.

### Reasoning effort follows each provider's wire contract

- **Breaking:** `ReasoningEffort` now exposes `low`, `medium`, `high`, `xhigh`,
  and `max`. Expanding the formerly exhaustive public enum requires
  `mentra-provider` 0.5 and its `mentra` re-export requires 0.18; the enum is now
  non-exhaustive so future provider tiers need not force another break.
  Responses-family providers forward all five levels through
  `reasoning.effort`.
- Anthropic requests put effort under `output_config.effort` and enable
  adaptive thinking where the selected model supports it; Opus 4.5 keeps
  thinking unchanged. Gemini continues to support the three shared levels
  Mentra exposes there and rejects `xhigh` or `max` rather than silently
  lowering the requested effort.

### The minimum supported Rust version is now 1.88

- Mentra now requires Rust 1.88. This lets fresh dependency resolution select
  current `time` 0.3 releases without falling back to older MSRV-compatible
  versions and makes Rust 1.88 language features available throughout the
  workspace.
- CI checks the declared floor with Rust 1.88.0 and runs formatting, Clippy,
  and tests with Rust 1.97.1.

### The legacy-SSE client never retries at the transport layer

- The shared HTTP client now sets `reqwest::retry::never()`. Reqwest retries
  selected protocol-level rejections on its own once the negotiated protocol
  can signal them (HTTP/2 `REFUSED_STREAM` and kin), and a `tools/call` POST
  may already have executed when such a signal arrives — so an automatic
  resend would replay a side-effecting call with no caller involvement.
  Today's feature graph negotiates HTTP/1.1 only, where no such signal
  exists; the pin makes the existing no-replay guarantee structural instead
  of an accident of enabled features. The reqwest floor moves to `0.12.23`,
  where the retry API was introduced.

## 0.17.0

### Known endpoint limitations avoid unsupported state probes

- `ResponsesProvider::without_hybrid_http_previous_response_id` lets a host
  declare that an endpoint does not accept the optional
  `previous_response_id` parameter. Hybrid HTTP requests keep using the full
  local replay but no longer spend an initial failing request discovering a
  capability the host already knows is absent.
- Hybrid's automatic fallback still distinguishes stale response ids from an
  unsupported parameter and remembers observed unsupported models for later
  sessions created by that provider instance.

### A write root can have a hole in it

- `RuntimePolicy::with_denied_write_root` refuses a write under the given path
  even when an allow-root would otherwise permit it. Allow-roots alone could
  not express "the workspace is writable except for this part of it", and the
  case that matters is `.git/hooks`: a file written there runs on the next
  commit, so an agent able to write it executes code outside anything the
  policy governs.
- The deny check runs first, and both sides normalize, so a traversal or a
  symlink into a denied root is refused the same as the plain spelling.
- **Scope, stated plainly:** this binds the builtin file tools, not the shell.
  A redirect inside `sh -c` still reaches the path, because the runtime does
  not parse shell. It closes the obvious route; it is not a boundary.

## 0.16.0

### Branching is two-way

- `AgentTranscript::branch_from` accepts an entry from anywhere in the tree,
  not just the active path. An abandoned branch can now be **returned to**: the
  active path is rebuilt by walking `parent_id` to the root, and whatever was
  active moves to the archive in its place. Previously the entries `branch_from`
  itself archived became unreachable, so "try something else" worked and
  "actually, go back" did not ([#15](https://github.com/oops-rs/mentra/issues/15)).
- Switching branches moves entries between the two vectors and never copies, so
  alternating between two lines of work leaves the transcript the same size.
- `BranchError::BrokenChain` reports a parent chain that does not reach a root,
  including a cycle — impossible through `push`, but a transcript loaded from
  disk is data rather than a promise, and a partial path would hand the model a
  conversation missing its beginning.
- `RuntimeError::Branch` carries `BranchError` instead of flattening it into
  `Store(String)`, so "you named an entry that is not there" is distinguishable
  from "the store failed".

### Pre-execution hooks are async

- **Breaking.** `PreExecutionHook::pre_tool_execution` is `async`, matching
  `ToolAuthorizer` at the adjacent seam. The sync signature blocked a runtime
  worker for the hook's whole duration, and had no safe general workaround:
  `tokio::task::block_in_place` panics on a current_thread runtime, so every
  implementor had to branch on `Handle::runtime_flavor()` and fall back to
  stalling the runtime ([#16](https://github.com/oops-rs/mentra/issues/16)).
- `PreExecutionContext` gains `working_directory`, so a hook judging a relative
  path in tool input knows what it resolves against.

### MCP configuration cannot be lost silently

- `RuntimeBuilder::build` **errors** when MCP servers are registered rather than
  discarding them. It could not connect them, and said so only in a doc comment
  ([#17](https://github.com/oops-rs/mentra/issues/17)).
- `Runtime::mcp_servers()` reports how each configured server fared, so a host
  can tell a user which are live. Degraded mode is unchanged — one unreachable
  server still does not sink a session — but the outcome is now readable rather
  than printed to stderr and lost.
- `McpServerConfig` derives `PartialEq`/`Eq`; `McpSseServerConfig::validate` is
  public so a host can pre-flight a configuration at its own boundary.

## 0.15.0

### The pre-execution hook seam is usable

- `PreExecutionHook`, `PreExecutionContext`, `PreExecutionHooks`, and
  `HookDecision` are exported from `runtime`. `RuntimeBuilder::with_pre_hook`
  was already public, but its trait bound was not — a public method nobody
  outside the crate could satisfy, so the interception point was unreachable
  ([#13](https://github.com/oops-rs/mentra/issues/13)).
- `with_pre_hook` and `with_hook` **append** instead of replacing. Both
  documented themselves as appending while building a fresh collection each
  call, so registering a second hook silently discarded the first — for a veto
  seam, a guard that is missing without saying so
  ([#14](https://github.com/oops-rs/mentra/issues/14)).
- `HookDecision::Modify { input_json, reason }` lets a hook rewrite a tool's
  input rather than only refusing it: redacting a secret from an argument,
  normalizing a path, narrowing an over-broad command. Denying those costs a
  round trip and often does not converge, because the model is told "no"
  without being told what would have been acceptable.

  Modifications compose — each hook sees the input as its predecessors left it
  — and a later hook can still deny what an earlier one rewrote, so `Modify` is
  never a route around a hook that runs afterwards. A `Modify` carrying invalid
  JSON blocks the call rather than falling back to the original, because
  running the original would silently ignore a hook that believed it had
  intervened.
- `PreExecutionHook` is implemented for `Box<T>` and `Arc<T>`, as
  `ToolAuthorizer` already was.

### Mock runtimes can exercise interception

- `MockRuntimeBuilder::with_pre_hook`, the sibling of the `with_tool_authorizer`
  added in 0.14. Without it a host could prove its own hook logic correct but
  not that the runtime ever consulted it — which is the half that breaks.

## 0.14.0

### A session turn can carry run options

- `Session::append_turn_with_options` and `resume_turn_with_options` take
  `RunOptions`, so a turn driven through a session can be cancelled, given a
  deadline, or bounded by a tool budget. Previously only `Agent::run` accepted
  them and `Session` hardcoded `RunOptions::default()`, which left a host with
  a stop button no way to build one without dropping to `Agent` and giving up
  the session event stream and permission handle ([#10](https://github.com/oops-rs/mentra/issues/10)).
- `append_turn` and `resume_turn` are unchanged, now delegating with default
  options. Both paths share one internal helper, so a prompted turn and a
  resumed turn cannot report their status, turn count, or events differently.
- `CancellationToken` implements `Debug`, so a host embedding one in its own
  options struct can still derive `Debug` on it ([#11](https://github.com/oops-rs/mentra/issues/11)).

### Mock runtimes can exercise permissions

- `MockRuntimeBuilder::with_tool_authorizer` installs an authorizer on the
  scripted runtime. Without one the session authorizer allows every call
  unconditionally and `PermissionRequested` never fires, so the permission
  flow — the one whose failure mode is a hang rather than an error — could not
  be tested against a mock at all. Consumers were hand-building a runtime
  around a scripted provider instead ([#12](https://github.com/oops-rs/mentra/issues/12)).
- `ToolAuthorizer` is implemented for `Box<T>` and `Arc<T>`, so an authorizer
  chosen at runtime can be passed to anything taking `impl ToolAuthorizer`.

## 0.13.0

### Conversations branch

- Transcript entries carry `id` and `parent_id`, making a conversation a tree
  with one active path. `Session::branch_from` returns to an earlier entry so
  the next turn takes a different path; entries left behind move off the
  active path but stay in the transcript, reachable through
  `Session::children`, so an abandoned line of work can be returned to.
  Branching is a move of the leaf, not a copy of history.
- `AgentTranscript::items` still returns the active path root-to-leaf, so
  existing callers are unaffected. New: `leaf`, `entry`, `children`,
  `archived`, `branch_from`, plus `EntryId` and `BranchError`.
- `SessionEvent::Branched` reports the move and how many entries left the path.
- Transcripts written before entries had ids deserialize unchanged and have
  their chain linked on load, so branching works on existing sessions.
- Compaction preserves a salvaged entry's identity and content but re-derives
  its parent link, because compaction genuinely moves the entry.

### Skills

- `register_skills_dir` is additive. Registering a second root used to discard
  the first silently; roots now layer, with an earlier root shadowing a later
  one by name. `register_skills_dirs` takes several at once, strongest first.
  A repeated name *within* one root is still an error.
- `Runtime::skills` lists what loaded — name, description, and source path —
  so a host can show a skill set, expose it as commands, or assert on it in a
  test. Bodies stay behind `load_skill`.
- `SkillLoadError` is re-exported from `runtime` and the crate root. It was
  public inside a private module, so callers could not name it, store it, or
  match on `DuplicateSkillName`.

### Compaction

- `CompactionSummary` carries `files_touched`, seeded from the previous
  summary and unioned with newly extracted paths. Previously the file list
  lived only in the summarization prompt, so it decayed out of context after a
  few rounds and the agent silently stopped knowing what it had edited.
- A turn pinned by a tool call and its result is now summarized as a unit
  instead of refused. Compaction used to return `Ok(None)` when that pair was
  the whole transcript, leaving an over-budget turn unrecoverable at exactly
  the moment compaction was needed. A bare user turn is excluded: replacing
  the user's only instruction with a summary of itself discards the thing the
  turn exists to convey.

### Fixes

- `SessionEvent::ToolCompleted` names its tool. The field was always empty,
  because `ContentBlock::ToolResult` carries only `tool_use_id` — making
  completion, where failures surface, the one lifecycle event a client could
  not attribute without keeping its own id-to-name map.
- Legacy MCP HTTP+SSE errors no longer retain server-controlled JSON-RPC
  messages or data, endpoint origins or schemes, response content types, or
  response-decode diagnostics. JSON-RPC codes and fixed failure classifications
  remain available, while intentional MCP tool-result content is unchanged.

## 0.12.0

### Model Context Protocol over HTTP+SSE

- Add a native client for the legacy MCP HTTP+SSE transport (protocol revision
  `2024-11-05`), for servers that answer `404` on `/mcp` and only serve `/sse`.
  This is not Streamable HTTP: the client holds a long-lived `GET` stream open,
  waits for an `endpoint` event naming a separate `POST` URL, and reads JSON-RPC
  results back off the stream rather than from the `POST` response.
- Add `McpSseServerConfig`, `McpSseClient`, `McpSseLimits`, `McpSseError`, and
  `SecretString`, plus `McpManager::connect_sse` and
  `RuntimeBuilder::with_mcp_sse_server` / `with_mcp_sse_servers`. Bridged SSE
  tools are namespaced and pass through the same authorization, result limiter,
  and paging path as builtin and custom tools.
- `McpSseClient` is usable directly, without registering anything, so a host can
  apply its own allowlist, redaction, and evidence policy before a model sees a
  tool.
- `McpServerConfig` remains the stdio configuration type and gains no transport
  field; `with_mcp_server`/`with_mcp_servers` are unchanged.
  `McpBridgedTool::new` is now generic over the transport and still accepts an
  `Arc<McpStdioClient>`.

### Transport security

- The server names the `POST` endpoint, so it is validated before anything is
  sent: the resolved URL must match the configured stream URL on scheme, host,
  and effective port. Cross-origin endpoints, protocol-relative `//host` values,
  embedded credentials, and non-`http(s)` schemes are refused, and redirects are
  never followed on either request.
- Configured headers are sent on both the stream and every `POST`, held as
  `SecretString` so they cannot reach `Debug` output, errors, or logs.
  `SecretString` deliberately does not implement `Serialize`, so serializing a
  config that holds one is a compile error rather than a credential written to
  disk. Headers over plaintext `http://` to a non-loopback host are rejected
  unless `allow_plaintext_credentials` is set.
- No error variant carries a response body or SSE payload, so a malicious server
  cannot inject text into an operator's logs. SSE events, the `endpoint` event,
  and diagnostic bodies are separately size-bounded.
- Losing the stream fails closed. The transport never reconnects and never
  re-sends a `tools/call`; an accepted-but-unanswered call surfaces as
  `McpSseError::RequestIndeterminate`, distinct from a rejected `POST`, because
  the request and its response travel on different connections and the tool may
  have executed.

### MCP fixes

- Stop the stdio client leaking a pending-map entry when a request times out or
  its write fails.
- Stop the stdio client resolving a caller with `null` when the server sends its
  own request, such as `ping`, reusing that id. Responses are now recognized by
  carrying a result or an error.
- Bound `tools/list` pagination on both transports. Cursors are opaque, so a
  server repeating one is only stoppable by a page bound; previously it looped
  forever, accumulating tools without limit.
- Abort the SSE reader task when an endpoint is refused, rather than leaking the
  task and its connection.

### Breaking

- `McpManager::call_tool` now returns `Result<McpToolCallResult, String>` instead
  of `Result<McpToolCallResult, McpClientError>`. The two transports report
  failures with different error enums and the manager only ever renders the
  message. Callers that matched on `McpClientError` should match on the message
  or use the transport client directly.

### Runtime safety

- Keep `RuntimePolicy::workspace_bounded(...)` and `RuntimePolicy::read_only(...)`
  shell execution disabled by default. Their path roots constrain builtin file
  tools and the requested working directory; they cannot confine filesystem or
  network effects of the host `LocalRuntimeExecutor`. Hosts may explicitly
  enable shell switches after installing an OS-enforced executor through
  `RuntimeBuilder::with_executor(...)`.
- Document `RuntimePolicy::permissive()` as full host shell access and separate
  semantic authorization from OS-enforced containment.

## 0.11.0

### Automatic tool-result paging

- Add opt-in `AgentConfig.tool_result_paging` (`ToolResultPagingConfig`,
  default threshold 64 KiB / page 32 KiB). An oversized tool result inserts
  only its first window into the transcript, cut on a line boundary with an
  honest trailer naming the follow-up call; `None` (the default) preserves
  existing behavior byte-identically.
- Add the built-in `read_tool_result(tool_use_id, start_line)` tool: serves
  further windows with absolute line numbers from full results retained per
  agent, registered runtime-wide and offered only to agents with paging
  enabled. It never re-executes the original tool, never pages its own
  windows, and cannot express a cross-agent read.
- `AgentEvent::ToolExecutionFinished` continues to carry the complete,
  unpaged result: paging shapes the model's view, never the event record,
  so evidence/ledger consumers observe no change.
- Paging runs downstream of the universal tool-result limiter; consumers
  enabling it should raise `max_tool_result_bytes`/`max_tool_result_lines`
  to whatever a tool may legitimately return and keep the limiter as the
  anti-abuse backstop. Design and as-built notes: `docs/tool-result-paging.md`.

### Team

- Make team protocol request ids collision-resistant.

## mentra-provider 0.4.1

- Tolerate Responses stream envelopes that omit `id` and `model`. A Codex-style
  proxy synthesizes its own terminal `response.failed` / `response.incomplete`
  frames when the upstream errors, and those frames can carry only the error
  body. Both fields were required, so the frame failed to deserialize and the
  turn died with `missing field model` — masking the provider error the frame
  was carrying. The real error now surfaces, and an incomplete response still
  terminates the message.
- Fall back to the requested model in `MessageStarted` when a `response.created`
  frame omits `model`, instead of reporting an empty model string.

## 0.10.0 / mentra-provider 0.4.0

### WS1 — Hygiene

- Remove the orphaned 5,924-line `mentra/src/provider/` source tree; the live
  `mentra/src/provider.rs` adapters remain unchanged.
- Add opt-in `ShellValidationMode::{Off, Warn, Enforce}` policy handling for
  builtin foreground and background shell execution. Validation outcomes map
  to the existing allow/prompt/deny authorization vocabulary, emit existing
  authorization hooks, and enrich shell authorization previews with the
  classifier mode, intent, outcome, and reason.

### WS2 — Generic tool-output truncation

- Limit each successful or error result produced by a builtin, custom, or MCP
  executor to a 2,000-line / 50-KiB retained head before it enters the
  transcript and provider request. Truncation preserves complete lines and
  appends an actionable notice; parallel batches limit each result
  independently while retaining call order.
- Spill full oversized output beneath the agent transcript artifact directory
  by default. Structured JSON is never sliced: when spill succeeds, it is
  written whole and replaced by a text pointer; otherwise the replacement
  notice explains why the full output was not saved. Volatile stores suppress
  disk spills to preserve their no-durable-trace contract.

### WS3 — Model-conventional coding tools

- Add opt-in `read`, `ls`, `grep`, `glob`, `write`, and `edit` builtin tools as
  thin executors over the existing transactional `WorkspaceEditor`. Read-only
  tools use the parallel lane; writes and edits use the exclusive local-mutation
  lane and retain the same runtime-policy checks as the batched `files` tool.
- Add `FileToolProfile::{Batched, Split, Both}` and
  `RuntimeBuilder::with_file_tools(...)`. The default remains `Batched`; builder
  calls reconfigure the eagerly populated registry immediately, and `Both`
  exposes both model-facing surfaces over one engine.
- Add recursive globbing plus grep file filters, literal and case-insensitive
  modes, context, multiline regular expressions, and a Unicode-safe
  500-character cap per rendered physical line.
- Harden the split `edit` tool with original-content multi-edit validation,
  overlap/uniqueness/no-op guards, BOM and CRLF restoration, and NFKC/smart
  punctuation fuzzy matching. Provider-visible content stays a short summary;
  display diff, unified patch, and `first_changed_line` remain local
  `ToolOutput::details` metadata.
- Reauthorize every descendant reached by recursive list/search/glob traversal,
  closing a symlink escape that could walk outside configured read roots while
  preserving in-root symlink-loop detection.

### WS4 — Thinking and reasoning preservation

- Add provider-neutral, externally tagged `ContentBlock::Thinking` blocks with
  opaque signature/encrypted metadata and exact provider/model/format
  provenance. Stream builders, agent pending turns, persisted transcripts, and
  response-to-event round trips preserve block ordering and metadata.
- Capture and replay Anthropic signed and redacted thinking. Replay is limited
  to assistant history with exact registered-provider and requested-model
  provenance; missing/empty signatures and cross-provider/model history safely
  downgrade to plain text, with a deterministic marker for opaque-only blocks.
- Capture OpenAI Responses reasoning output items, including summaries,
  encrypted content, and reasoning-item IDs. Requests with reasoning enabled
  automatically include `reasoning.encrypted_content` exactly once, and exact
  provider/model replay restores the reasoning input item.
- Preserve Responses reasoning/tool association with local
  `call_id|function_item_id` tool-use IDs only when the response emitted a
  reasoning item. Function-call outputs always project the raw `call_id`, and
  replay omits the function item ID whenever reasoning downgrades across a
  provider or model boundary.
- Backfill Azure-compatible late reasoning ciphertext from terminal
  `response.output` without replacing encrypted content already captured from
  the completed output item or emitting a host reasoning-text delta.
- Emit reasoning text as `AgentEvent::ReasoningDelta` and
  `SessionEvent::AssistantReasoningDelta` while keeping signatures out of host
  deltas. Local compaction summaries exclude thinking from both text extraction
  and the full-transcript JSON prompt.

Gemini thought capture and signatures on `ToolUse`/text blocks remain deferred;
the new neutral representation does not yet provide full Gemini fidelity.

### WS5 — Steering and host orchestration

- Add agent-scoped, in-memory `SteeringHandle` queues for live steers and
  would-stop-only follow-ups, with `OneAtATime`/`All` drain modes, explicit
  idle `run_queued`, rollback-safe inflight requeue through runner and
  finalization errors, deterministic steering-before-strategy precedence, and
  stable steering-before-team-before-background request ordering.
- Add object-safe `TaskStore::mutate` and serialize builtin task mutations with
  SQLite Immediate transactions or the Volatile store lock. Expose typed
  `Runtime::task_board`/`Agent::task_board` façades that reuse the intrinsic
  access checks, status transitions, and DAG validation.
- Add `Agent::run_to_output<T>` using unique owner-scoped terminal tools and
  exact `tool_use_id` transcript-detail extraction. Generated tools are forced
  only for their target agent and removed when the run future completes or is
  dropped.
- Add cloneable `AgentWaitHandle` and owned snapshot, idle, and teammate-reply
  wait futures. `AgentSnapshot::run_generation` prevents a previous terminal
  snapshot from satisfying a wait for the next run.
- Make opaque team-protocol request IDs collision-resistant by retaining the
  timestamp and atomic counter as separate components instead of XORing them.
  This prevents one request from resolving another during cross-second
  interleavings.
- Document the Proposed host-orchestration decision in ADR-0004.

### Compatibility

- Shell validation defaults to `Off`, preserving existing command-execution
  behavior. `RuntimePolicy` only gains private state, so existing constructors
  remain source-compatible.
- Shell `ToolAuthorizationPreview::structured_input` gains an additive
  `validation` object. Consumers comparing that JSON exhaustively must accept
  the new key.
- Results at or below both tool-result limits remain byte-identical. Existing
  results above either new default limit now intentionally become a retained
  head plus notice; the shell stream-capture limit remains separate and still
  applies before this projection boundary.
- `AgentStore` gains a defaulted `allows_disk_artifacts` capability method, so
  existing store implementations continue to compile unchanged.
- File tools still default to the historical batched `files` descriptor and
  behavior. Split tool names and schemas appear only when an embedder selects
  `Split` or `Both`; `files.replace` retains its prior exact-match semantics.
- Recursive batched list/search now reject a descendant symlink that resolves
  outside the runtime read roots. This intentional policy-enforcement fix is
  the sole WS3 default-path behavior change.
- Persisted messages and transcripts from before WS4 deserialize unchanged.
  New optional thinking fields are serde-defaulted and omitted when absent.
- Responses streams without a reasoning item retain their historical plain
  `call_id` tool-use IDs; composite IDs are limited to newly preserved
  reasoning/tool associations.
- `ContentBlock`, `ContentBlockStart`, `ContentBlockDelta`, `AgentEvent`,
  `SessionEvent`, and `ResponsesInputItem` gain public variants. Exhaustive
  matchers must add the new reasoning cases (or a deliberate fallback);
  existing non-exhaustive usage is unchanged.
- `TaskStore` gains a defaulted, object-safe `mutate` method, so existing
  implementations remain source-compatible. Its fallback is load/replace and
  is not atomic; custom stores must override it for concurrent-writer safety.
- `AgentSnapshot` gains the public serde-defaulted, zero-omitted
  `run_generation` field, so old snapshots load unchanged and generation-zero
  snapshots keep the old serialized shape. Exhaustive struct literals must add
  it and exhaustive patterns should use `..`.
- Default agents have empty steering queues and unchanged run behavior.
  `wait_for_teammate_reply` intentionally consumes inbox delivery rather than
  peeking; hosts that previously polled `pending_team_messages` separately can
  continue doing so unchanged.
- Keep the public `time` and `url` requirements semver-compatible so downstream
  workspaces can select compatible releases. Workspace resolver v3 and a fresh
  lockless Rust 1.85 CI job select dependencies compatible with Mentra's MSRV
  instead of imposing exact versions on consumers.

### Downstream migration

- Upgrade `mentra` and `mentra-provider` together. `mentra 0.10.0` depends on
  `mentra-provider 0.4.0`; consumers that name provider-core types directly
  must not retain `mentra-provider 0.3.x` alongside it.
- Machine-readable string tool protocols must account for the new default
  2,000-line / 50-KiB result cap. A single JSON line above 50 KiB is replaced by
  a truncation notice and is no longer parseable JSON. Until such a protocol
  implements its own bounded projection, preserve the old behavior with:

  ```rust
  RuntimePolicy::default()
      .with_max_tool_result_bytes(usize::MAX)
      .with_max_tool_result_lines(usize::MAX)
      .spill_full_tool_output(false)
  ```

- Publish `mentra-provider 0.4.0` before `mentra 0.10.0`. The repository uses
  one `v0.10.0` tag for the combined release.

## 0.9.0

### Highlights

- **Per-run round strategy.** `RunOptions::round_strategy` carries an async
  `RoundStrategy` owned by one `Agent::run`, invoked after a committed tool
  round and after a committed tool-free assistant message before the run
  returns. It can continue, inject committed corrective context into the next
  request, switch the next round's model/reasoning, or request a graceful
  (transcript-committing) stop. An absent strategy is byte-identical to the
  previous behavior, and strategy state cannot outlive its run.
- **Structured tool output with termination.** Additive
  `ToolOutput { content, details, terminate }` beside `ToolResult`; defaulted
  `ToolExecutor::execute_output`/`execute_mut_output` bridge every existing
  `Result<String, String>` tool unchanged. `terminate: true` ends the run as
  the value of the tool's own execution (first-class successor to
  `request_idle` for terminal actions). Descriptors gain a `terminal()`
  marker: terminal tools are coerced to exclusive scheduling (never parallel),
  a parallel-lane terminate is rejected as misuse, and calls scheduled after a
  termination receive explicit not-executed error results.
- **Opaque transcript metadata.** `ToolOutput.details` survives the local
  transcript and replay as a per-`tool_use_id` map on `TranscriptItem`
  (`with_details`/`details()`); provider requests only ever receive
  `content`. mentra never interprets the values.
- **Volatile runtime profile.** In-memory `VolatileRuntimeStore` implements
  the full `RuntimeStore` composition so an ephemeral run leaves no durable
  trace — no agent/run rows, transcript upserts, leases, team/task writes, or
  memory ingest artifacts. Isolation on a retained store is an explicit seam
  (fresh construction per run, or `reset()`); the SQLite default store is
  unchanged.
- **Metadata-preserving compaction.** Documented and regression-locked
  guarantee that `details` on preserved and salvaged items survives
  `StandardCompactionEngine::compact` bit-for-bit, and that the
  pre-compaction transcript snapshot carries every item's details.
- **Honest soft budgets.** `RunOptions::token_budget` is a round-boundary
  soft token bound evaluated against reported usage: the crossing round
  completes, the transcript stays committed, and the run stops gracefully —
  never an error, never a rollback, never claimed as a hard cap.
  `RunOptions::child()` derives child options sharing the parent's
  cancellation, stop, deadline, and token accounting. `RoundContext` exposes
  a distinct `transport_retries` counter; existing
  `model_budget`/`model_requests` semantics are unchanged (they count
  provider requests including transient retries).

### Compatibility

- Every seam defaults to current behavior; embedders using descriptor
  builders and `..Default::default()` compile unchanged.
- Source-compat notes for exhaustive constructors/matchers:
  `RuntimeToolDescriptor` gains a public `terminal` field, `RunOptions` gains
  `token_budget`/`token_usage`, and `RuntimeHookEvent::ToolExecutionFinished`
  gains a `details` field — exhaustive literal constructors must add the
  fields and exhaustive struct patterns need `..`.
- Persisted transcripts and agent memory from earlier versions deserialize
  unchanged (`details` is serde-default).

`mentra-provider 0.3.1` is unchanged and does not need to be republished.

## mentra-provider 0.3.1

- Map WebSocket connection failures (`WsError::Io`, `ConnectionClosed`,
  `AlreadyClosed`) to `ProviderError::Retryable` with a 750ms suggested delay
  instead of the terminal `InvalidResponse`/`MalformedStream`, so a consumer's
  whole-turn retry can recover from a transport blip (a dropped SSH tunnel, a
  proxy restart) rather than silently degrading.

## 0.8.0

### Highlights

- Add `Agent::set_reasoning(...)` and `Session::set_reasoning(...)` to change the
  reasoning options requested on future turns (mirrors `set_model`). Enables
  per-phase reasoning effort on a single agent — for example a low effort while
  gathering, then a higher effort for a final synthesis turn — without re-spawning
  and losing the gathered context.
- Add `RunOptions::stop`, a graceful-stop signal distinct from `cancellation`. When
  tripped, the run ends successfully at the next round boundary, **committing** the
  gathered transcript rather than failing and rolling it back the way
  `cancellation` does. Lets a caller stop gathering once enough work is done while
  preserving the context for a follow-up turn on the same agent.

`mentra-provider 0.3.0` is unchanged.

## 0.7.1

### Compatibility

- Update `rusqlite` from 0.32.1 to 0.39 so Mentra can share a single
  `libsqlite3-sys` linkage family with downstream crates using newer sqlite
  bindings.

### Repository Hygiene

- Ignore local `.grapha` graph artifacts.

## 0.7.0 / mentra-provider 0.3.0

### Highlights

- Add Model Context Protocol client and tool bridge support.
- Add workspace-bounded runtime policy helpers and host sandbox detection.
- Add bash command validation for safer shell-tool execution.
- Add provider-core embedding contracts and a Responses embedding provider.
- Add `Session::set_model(...)` and usage-report events for runtime model
  switching and token accounting.
- Add prompt caching controls for Anthropic requests.
- Add custom provider-core endpoint registration for compatible OpenAI,
  Responses, and Anthropic-style services.

### Responses API

- Add `ResponsesStateMode` with replay-only, hybrid, and stateful modes.
- Add `previous_response_id` tracking and hybrid replay fallback when provider
  state is rejected.
- Add first-class Responses WebSocket transport alongside HTTP/SSE.
- Send xipe-compatible WebSocket `response.create` frames with request fields
  at the top level.
- Default Responses function tools to `strict: false` unless a tool explicitly
  opts into strict mode.
- Refresh `x-codex-turn-state` across HTTP and WebSocket sessions.
- Add a manual coding-agent guide covering Mentra, Responses, xipe, transport
  choices, provider state, and tool strictness.

### Compatibility

- Publish `mentra-provider 0.3.0` before publishing `mentra 0.7.0`.
- Existing flexible built-in shell and file tool schemas remain non-strict by
  default for Responses providers.
- Local transcript replay remains the source of truth in hybrid state mode.

## 0.5.0 / mentra-provider 0.2.0

### Highlights

- Split provider-facing and runtime-facing tool contracts.
- Extracted dedicated tool orchestration and execution-lane scheduling.
- Refactored builtin, files, and intrinsic tooling into thinner facades with
  focused internal modules.

### Compatibility

- `ToolDefinition`, `ToolExecutor`, `ToolSpec`, and `ExecutableTool` remain
  available in this release.
- `ToolSpec::builder(...)` remains the supported convenience API for custom
  tools.
- Provider-visible tool metadata now lives in `mentra-provider`, while runtime
  scheduling and approval metadata stay in `mentra`.

### Migration Notes

- Implement read-only tools with `ToolExecutor::execute(...)`.
- Implement mutating or agent-state-changing tools with
  `ToolExecutor::execute_mut(...)`.
- Publish `mentra-provider 0.2.0` before publishing `mentra 0.5.0`.
