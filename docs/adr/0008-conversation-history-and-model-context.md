# ADR-0008 — Keep conversation history independent of model context

Implemented for Mentra 0.39.0.

## Problem

A model has a finite context window. A host may need to replay a branch, resume
a failed turn, or account for a tool that never emitted a start event. Those
operations have to work after the model has stopped seeing the original
messages. A shorter list cannot identify the original parent of an entry or
the start of a run.

In a two-turn reproduction, replacing the source with the summary left a
retained entry pointing to a removed parent. Reparenting the retained entries
alone repaired that one path but still discarded its sibling. In another
reproduction a failed run left an indexed summary. The next model request
recalled text from the rolled-back run.

## Ownership

| Question | Authority | Read path |
| --- | --- | --- |
| What happened on this path? | Original entry IDs, payloads and parent links | `Session::replay`, `Agent::transcript` |
| What should the next round build on? | Nearest applicable view on this path plus later entries | `history()` |
| What does one request actually contain? | Working messages, request limits, recall and provider adaptation | Request projection |
| What did a run add? | Source suffix following the leaf captured at run start | Episode ingestion |
| What was reported or reserved? | Turn checkpoint and linked child checkpoints | `Runtime::turn_accounting` |
| What is still streaming? | The preview for the open run and committed revision | Agent snapshot or a loaded store |

The journal owns the active path. An append takes its parent from the current
leaf. A branch moves a suffix between the active and archived paths. Restoring
an archived path indexes the archive once and validates parent links before
moving entries. A rollback removes only the new suffix and restores the
previous working view. A live handle whose future was dropped recovers its
open journal before starting another run, switching branches or compacting.

## Compaction

A view is keyed by the last source entry covered by the operation. Retained
entries are references into that prefix. A view stores generated entries,
usually just the summary. Selecting a different branch selects its closest
applicable ancestor. A missing reference invalidates the whole candidate.
The reader tries an older view and ultimately falls back to the source.
Repeated compaction reads the selected context, so omitted source messages do
not reappear in the next summary request.

During a run the journal stages views separately. A continuation can compact
at the very same leaf as a previous pass. A failed continuation must still be
able to restore that previous view. Successful finalization promotes staged
views. Recovery keeps them when the assistant already committed, otherwise
it restores the run baseline. Recovery decides which tool calls remain open
from source messages and closes unknown outcomes without dispatching them.

The standard engine builds one provider-facing list for local and native
summarization. It pairs tool requests and results by ID, including reordered
batches. Journal-only events, host details, thinking and image payloads stay
out. The character limit applies to the serialized evidence. The engine keeps
recent entries, can excerpt a boundary text body, and skips the pass when it
cannot fit the last envelope. In the main request, a task's delegation messages
follow the paired tool result. Source order remains unchanged.

The runtime controls optional source archives. Their contents include private
host details and archived branches. Protect them like the journal. A volatile
store or a retention limit of zero skips both writing and pruning archives.
Retention of these extra files is independent of source retention.

## Accounting and search

A new user input gets a fresh entry ID even when the text is identical.
Retrying that input and continuing an earlier interrupted round are different
choices. Both can be available at once. Recovery records their respective IDs
and selects the matching checkpoint before accepting further work.

An assistant response and its usage share one state write. The runner reserves
the entire accepted batch before dispatch, including nested calls. The
checkpoint accumulates charges across attempts. The live per-run tool limit
still resets. Child turns contribute their reports through durable links and
have separate tool budgets. A read replaces the host's previous observation.
This contract cannot infer unreported usage or prove an external effect.

An episode is identified by the run ID and ends at a source entry. Its content
comes from the original run suffix, independent of view length. The runner
publishes its summaries and episode in one ordered batch after finalization.
A standalone summary is eligible after its view commits. A search write
failure is reported via memory hooks. The search index is a best-effort
derivative. A crash after the journal commit can leave it incomplete.

Automatic recall applies path eligibility before result and character limits
in the built-in search stores. Facts and pins remain shared. Unattributed
legacy episodes and summaries are excluded when a branch is archived.
Explicit search spans the agent. Use separate agents for isolated access.

## Storage and migration

- SQLite and Hybrid store a versioned journal in `agent_memory`. A preview
  updates `agent_pending_turn`. One query reads both. The next full state
  write clears the preview in the same transaction.
- File stores commit `state.json` after appending new entries to
  `transcript.jsonl`. A preview replaces `pending.json`. A reader accepts it
  only for the same run ID and base revision. The optional `leaf` hint can
  lag a commit. Recovery reads the authoritative state.
- Volatile stores update the pending fields in place. Custom backends inherit
  a full-save fallback for `AgentStore::save_pending_turn`.
- Version 1 file snapshots, unwrapped SQLite rows, message arrays and older
  in-flight baselines remain readable. Upgraded snapshots require a 0.39
  reader. Back up the store before upgrading. Earlier compactions may have
  permanently removed source entries. Missing ancestry and historical usage
  cannot be reconstructed from a summary.

Source history and view metadata can grow. Full commits still scale with
the stored history in SQLite. Streaming previews scale with the current draft.
No retention policy here deletes the original conversation or its charges.

## Checks

`mentra/tests/turn_accounting` exits child processes at commit and dispatch
boundaries. `agent::tests::context_views` exercises forks, repeated compaction,
failed recall, delegation order, preview faults and upgrades.
`memory::journal::tests::baseline` covers mixed recovery choices.

A local SQLite ablation used a previous 64 KiB answer and a 4 KiB answer in
256 deltas. The table sums the serialized state and preview payloads written
during the latter turn. It excludes WAL, index and filesystem overhead.

| Implementation | Prior context intact | Prior context compacted |
| --- | ---: | ---: |
| Replacing history and copying the baseline, `8fb92ea` | 35,715,044 B | 1,241,173 B |
| Retaining source with a leaf baseline, `9f1b18d` | 18,260,126 B | 18,450,662 B |
| Isolating previews, `a57eb7b` | 767,903 B | 770,061 B |

The middle row explains why retaining the source alone was insufficient.
The final case wrote three full snapshots and 257 previews, including the
initial empty one. No changed draft was coalesced. These counts describe
one synthetic workload. They do not predict end-to-end latency.
