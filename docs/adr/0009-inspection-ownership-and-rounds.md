# 0009. Separate inspection, execution and recovery

Accepted for Mentra 0.40 and mentra-provider 0.12.

## Context

Three operations need different authority. A session list or a charge lookup
needs access to stored facts. A model turn needs one writer plus the provider
and tools selected by the host. Recovering interrupted work needs evidence
that its previous owner can no longer write.

In 0.39 a host sometimes built a runtime with a placeholder provider just
to read a checkpoint. Building another runtime over an active SQLite store
could interrupt running jobs and requeue in-flight deliveries. A refused
resume could repair the journal before discovering the live owner. A run
could also restore an old snapshot over tasks committed by a peer.

## Decision

### Read through the store

`AgentStore::reader()` borrows the store. `StoreReader::new` accepts a trait
object. Both routes share the same branch, history and accounting logic as
runtime queries. They require no provider, perform no migration, acquire no
writer lease and deliver no events. A missing store has no sessions.
An incompatible layout or a missing linked checkpoint is an error.

A read of an active tree of delegated turns can see different contributors
at different instants. Keep the contributing agents until work has settled,
then replace the host's saved total with the final read for that `TurnId`.
A notification is only a hint to read again.

### Acquire before loading mutable state

| Operation | Owner and effect |
| --- | --- |
| Build | Validate settings and initialize the selected backend. Surface errors before connecting MCP servers. |
| Spawn | Claim the new agent ID before publishing its record. |
| Resume | Claim the ID, reload it, reconcile its journal and deliveries, then return the live handle. |
| Recover | Use the same path but release the claim after returning an `AgentRecovery` report. |
| Delete | Require an exclusive claim. A live agent or its background work blocks deletion. |

`recover_orphaned` discovers IDs under the runtime identifier and skips
claimed agents. It rechecks the identifier under the lease. Each agent is a
separate commit. A retry reports only new repairs. The event
`RuntimeHookEvent::AgentRecovered` follows the commit.

The claim is unique per acquisition and follows the live handle and work
that retains it. Store initialization and a read do not imply ownership.
SQLite and Hybrid check the owner under the write transaction and recover
the selected journal, job status and deliveries together. Team inbox rows
identify their consumer as well as the shared address. Legacy rows wait for
a live namesake to release its claim. File holds an OS lock and replaces
the working snapshot last. Volatile checks ownership under its state mutex.
File and Volatile keep team, background and shared task state in memory.

SQLite's local process check assumes a shared host and PID namespace.
An unknown process state is treated conservatively. A shared database
across hosts requires its own coordination. Stop old writers and back up
the store before upgrading. An old runtime can still run global recovery.

### Keep one provider contract and one round driver

The provider crate owns the streaming contract, registration, model metadata,
gateway selection and optional HTTP adapters. A preset, a configured adapter
and a host implementation enter the same ordered registry. A scope can
share a connection while isolating the conversation's response chain. A
gateway mints independent state for each member. The runtime resolves
request overrides once for each projection, including the summary request.

The driver retains the only mutable agent. The decisions in
`agent/runner/decision.rs` take explicit boundary facts and perform no I/O.
A terminal tool closes its round. Otherwise steering wins, a follow-up is
eligible after a tool-free answer, and a strategy runs at most once. The
driver checks admission before consuming input. A deferred answer that
arrives while the strategy is waiting can require another request.

| Bound | Unit and point of enforcement |
| --- | --- |
| Cancellation and deadline | Interrupt pending asynchronous work, including strategy, authorization, model, tool and compaction waits. |
| Stop and tokens | Finish at a consistent boundary. A requested stop has priority. Reported token usage can exceed a soft limit within a round. |
| Rounds | Count logical rounds independently of retries. |
| Model budget | Reserve each provider attempt, including failures, summary passes, retries and a single resend after applied compaction. |
| Tool budget | Reserve the accepted batch before dispatch. Direct and composed calls share the same dispatcher. |

Provider attempts and reported usage answer different questions. A rejected
request can spend an attempt without reporting a sample. A zero sample is
still a report. The response or applied summary and its reported usage
commit before observers run. Refer to [ADR 0008](0008-conversation-history-and-model-context.md)
for source history, context views and durable turn IDs.

### Roll back only what the run owns

Authorization refusals and explicitly replay-safe handlers can leave a
failed input eligible for replay. Once an admitted handler without
`ToolDurability::ReplaySafe` starts, or a composition starts child dispatch,
failure preserves the committed transcript. Recovery closes unfinished calls
with unknown outcomes. Continue from this history with
`continue_interrupted`. Dropping a future cannot recall a remote operation.

A task board belongs to all its participants. Its `mutate` operation must
serialize writers and publish only successful mutations. An agent can
restore its own reminder counter, but cannot replace the board on failure.

## Consequences and checks

The base libraries need no HTTP client, SQLite, MCP, file editors or Zstd.
Those capabilities remain enabled in the standard runtime. File access
policy stays available to host tools in the minimal build. CI separately
exercises the two libraries without defaults, the remote clients, HTTP
without compression, the former file-store profile and the full workspace.

The regressions include two live openers, failure during SQLite recovery,
a process exit before usage delivery, stale writes after takeover, repeated
reads, identical inputs, a shared mailbox, direct and child dispatch after
failure, a concurrent board writer and cancellation while policy is waiting.
Host-level inbox identity, delivery receipts, idempotency of external work,
total limits across runs and event delivery remain host responsibilities.
