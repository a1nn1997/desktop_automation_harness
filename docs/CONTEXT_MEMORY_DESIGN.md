# Context and Memory Architecture (MEM-01..07)

## Ownership and invariants

Harness's context system is a shared Rust implementation in `src/context.rs`, used by
both the CLI (`src/repl.rs` -> `ChatSession`) and desktop UI (`src/ui_layer.rs` ->
`ChatSession`). Rust owns sessions, permissions, tool execution, persistence,
request validation and provider selection. No second agent executes user tasks, and
no model/provider is switched implicitly by compaction.

Every `ChatSession` has one `ContextManager` containing:

- **Committed history** (`history`, `HistoryEntry{seq, role, message, turn, source}`):
  ordered, recoverable source messages. Compaction never deletes it. `SessionRecord`
  persists it via `context`, atomically with `turn_completed` finalization and across
  resume/fork/restart.
- **Bounded model projection** (`projection`, `projection_spans`): the messages sent
  to the provider. Spans point to committed history ranges; checkpoint spans carry a
  `summary_id`. Rewind/rollback rebuilds or clears stale projection references.
- **Projection version** (`projection_version`), compaction records, last/requested
  backend, degraded/fallback reason, pruning counters, last model/provider/usage and
  last error. `ContextStatus` exposes backend, budget, threshold/target, estimated
  occupancy, committed/projected counts, last compaction (source range, retained
  range, summary metadata, model/provider/usage), degraded state and last error.

`/context` and the desktop Settings > Models context card render this same status.
`/compact` (CLI) and `More > Compact context` / `Compact conversation` (desktop)
invoke the same `ContextManager` compaction path.

## Capacity and token accounting

`resolve_capacity` resolves explicit configuration only; it never infers capacity
from a model name or billing counters:

- `harness.context_window_tokens`: optional explicit window.
- `harness.context_input_budget_tokens`: optional explicit input budget, capped by
  `window - output_reserve` when both are set.
- `harness.context_output_reserve_tokens`: defaults to `harness.max_tokens` or 4096.
- `harness.context_threshold_ratio` (default 0.80) and
  `harness.context_target_ratio` (default 0.60, capped below threshold).
- Environment equivalents: `HARNESS_CONTEXT_WINDOW`, `HARNESS_CONTEXT_BUDGET`,
  `HARNESS_CONTEXT_OUTPUT_RESERVE`, `HARNESS_COMPACTION_BACKEND`.

Occupancy uses a conservative character-based estimate (`estimate_text_tokens`,
scalar-value `.div_ceil(4)`; JSON framing/schema estimates via `estimate_value_tokens`).
UTF-8 multibyte text is counted by characters, never bytes. This estimate is always
labeled estimated and is kept separate from provider-reported prompt/completion/total
usage and request counters (`SessionUsage`).

## Compaction backends

Configuration: `harness.compaction_backend` accepts `native` or `auto` (default
`auto`). Both values run the built-in Rust compactor; legacy backend names from
earlier releases (`node-bridge`, `deepseek-harness`, `dsh`) are accepted as
aliases and resolve to `native` so saved configs and sessions keep working.

- **`native`** deterministically extracts active goals/priorities/requests,
  constraints, decisions, failures, corrections and paths/files with committed-history
  provenance (`[#seq tag]`), bounded to the target budget. It requires no external
  runtime or package dependency and works offline.
- **`auto`** selects the built-in compactor automatically. It performs no network
  request for summarization and never switches the active provider or model.
- Compaction also bounds its framed checkpoint so a small projection cannot grow.

## Projection, checkpoint framing and injection resistance

Compaction selects a safe recent tail (bounded by target/4 and at most roughly one
third of projection tokens, avoiding splitting assistant tool calls from tool results)
and summarizes the older span. The replacement is a **user-role** checkpoint with
`<compacted-summary>` tags, backend/source-range/compaction-id attributes and
provenance metadata. Summary text is sanitized so it cannot close the boundary tag
or inject `<system>`/`<developer>` tags. Tool declarations, permission state and
execution authorization never come from summary text; prompt-injection content in
history remains data. Compaction enforces shrink by trimming its extract if the
framed checkpoint would exceed the compacted range. Checkpoint messages remain
subject to the same permission, tool validation and cancellation rules as any other
model message.

## Oversized inputs and reduced limits

- Chat/tool schemas are fitted into the remaining input budget in `ChatSession::run_turn`
  using `fit_tool_definitions`, preserving core tools and the `run_code` fallback note
  when schemas are omitted.
- Oversized tool outputs, text and images (`image_url`/`data:` payloads) are pruned only
  in the projection when needed; original image/tool content remains recoverable in
  committed history.
- Projection pruning uses character-safe middle truncation with markers and increments
  projection version. If fixed system/tool overhead alone exceeds the configured input
  budget, automatic compaction does not make pointless summary calls; status is marked
  degraded with the budget cause.
- Automatic compaction triggers at the configured threshold relative to remaining
  budget after fixed overhead, and targets the configured target ratio/remaining budget.

## Persistence, resume, fork, rewind/redo and cancellation

`SessionRecord.context` persists committed history, projection/spans, version,
compaction records and degraded status. `TurnFinalize` accepts an optional context
snapshot committed in the same locked transactional finalize as the turn, avoiding an
extra revision and reducing multi-writer races. `SessionStore::set_context_state` is
used for explicit compaction metadata/failure persistence. Conversation replacement
(rewind/rollback) resets context so stale summaries cannot resurrect removed turns;
the next load rebuilds from restored messages. Fork copies context history,
projection and compaction metadata alongside copied messages.

Cancellation is cooperative and authoritative during compaction:

- The compactor checks the session cancellation flag and yields between checks.
- On cancellation the projection/history remain unchanged and no compaction record
  is written.
- CLI `/compact` and desktop `compact_chat` surface cancellation separately from
  errors and leave the projection unchanged.

## Verification summary

- `src/context.rs` unit tests: capacity/ratios, Unicode estimator/truncation,
  native preservation categories, pruning/history integrity, legacy alias mapping,
  cancellation no-mutation, injection framing, tool schema fitting, automatic
  threshold/reduced limits and recoverable repeated compaction.
- `tests/context_memory.rs` covers CLI `/compact`, restart/resume and fork with the
  built-in compactor and full committed-history recovery; desktop UI compaction is
  covered in `src/ui_layer.rs`.
