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
  `HARNESS_CONTEXT_OUTPUT_RESERVE`, `HARNESS_COMPACTION_BACKEND`,
  `HARNESS_NODE_BRIDGE_ROOT`.

Occupancy uses a conservative character-based estimate (`estimate_text_tokens`,
scalar-value `.div_ceil(4)`; JSON framing/schema estimates via `estimate_value_tokens`).
UTF-8 multibyte text is counted by characters, never bytes. This estimate is always
labeled estimated and is kept separate from provider-reported prompt/completion/total
usage and request counters (`SessionUsage`).

## Compaction backends

Configuration: `harness.compaction_backend` (or status/context preference) accepts
`node-bridge`, `native` or `auto` (default `auto`).

- **`node-bridge`** invokes the optional Node.js compaction bridge in a bounded
  helper process. Missing packages, missing Node, provider errors, empty summaries,
  shrink failures, timeouts and cancellation return actionable errors;
  projection/history are left unchanged. There is no silent fallback in explicit
  mode. Legacy config values `deepseek-harness` / `dsh` remain accepted aliases.
- **`native`** is the built-in Rust implementation behind the same compaction
  contract. It deterministically extracts active goals/priorities/requests,
  constraints, decisions, failures, corrections and paths/files with committed-history
  provenance (`[#seq role]` tags), bounded to the target budget. Native compaction
  also bounds its framed checkpoint so a small projection cannot grow.
- **`auto`** prefers the Node bridge when discoverable and configured; if packages
  are unavailable or the bridge fails (non-cancellation), it falls back to native
  and records a labeled `fallback_reason` plus `degraded` status
  (`native (fallback from auto)`), shown in `/context`, desktop status and
  compaction records.

When the Node bridge is requested, packages are discovered from
`harness.node_bridge_root` (legacy key `dsh_package_root`), the canonical env var
`HARNESS_NODE_BRIDGE_ROOT`, legacy `HARNESS_DSH_ROOT` aliases, or bounded
`node_modules` ancestor walks. A local loopback provider needs no secret; the
helper receives only the configured provider credential for the configured endpoint
in a cleared environment.

## Projection, checkpoint framing and injection resistance

Compaction selects a safe recent tail (bounded by target/4 and at most roughly one
third of projection tokens, avoiding splitting assistant tool calls from tool results)
and summarizes the older span. For the Node bridge, a tiny boundary node is appended to the
private seed session so `compactNow` includes every supplied message in its summary
range. The replacement is a **user-role** checkpoint with `<compacted-summary>` tags,
backend/source-range/compaction-id attributes and provenance metadata. Summary text is
sanitized so it cannot close the boundary tag or inject `<system>`/`<developer>` tags.
Tool declarations, permission state and execution authorization never come from
summary text; prompt-injection content in history remains data.

Native compaction enforces shrink by trimming its extract if the framed checkpoint
would exceed the compacted range. The Node bridge checks shrink and fails closed if its framed
summary is not smaller. Checkpoint messages remain subject to the same permission,
tool validation and cancellation rules as any other model message.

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

- Native compaction checks the session cancellation flag and yields between checks.
- The Node bridge runs as a kill-on-drop child process; the Rust helper wait is selected against
  the cancellation flag and a timeout. On cancellation the child is dropped/killed,
  the projection/history remain unchanged, and no compaction record is written.
- CLI `/compact` and desktop `compact_chat` surface cancellation separately from
  errors and leave the projection unchanged.

## Verification summary

- `src/context.rs` unit tests (13): capacity/ratios, Unicode estimator/truncation,
  native preservation categories, pruning/history integrity, explicit bridge
  unavailable errors without mutation, auto fallback labeling, cancellation
  no-mutation, injection framing, tool schema fitting, automatic threshold/reduced
  limits, native recoverable repeated compaction, three compactions over 100 turns
  with critical facts and full 200-message history, plus equal long-session native
  vs Node bridge comparison in `tests/context_memory.rs`.
