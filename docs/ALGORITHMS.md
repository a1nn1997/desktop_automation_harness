# Algorithms

## 1. Authorization decision (`src/permission.rs`, `src/tools/mod.rs`)

Inputs: effective typed mode, normalized tool name, validated object arguments, adapter approval decision (optional).

1. Parse/resolve mode and reject invalid/conflicting startup inputs.
2. Classify effect: explicit tool tables, prefix rules, manager action table; default `Unknown`.
3. Restricted modes: only `Read`/`Control` allowed; `Mutate`/`Unknown` denied before side effects and audited.
4. AskEveryTime (`Default`) with approval handler: build unique request with single-action scope and TTL; await handler under timeout; validate request ID, scope, timestamps, expiry; on approved re-check mode/tool and execute; otherwise deny/expire.
5. Emit redacted audit events (`argument_keys` only).

Complexity: O(1) expected for explicit tools, O(k) for manager action matching and argument keys. Security property: default-deny for unclassified tools in restricted modes; fail-closed on timeout/expiry/invalid decisions.

## 2. Approval validation (`src/approval.rs`)

- IDs: UUID v4 → negligible collision.
- Checks: exact request ID equality; scope equality; `now <= expires_at`; `decided_at` within `[created_at - 5s, now + 5s]`; approved boolean else Denied with bounded reason.
- Approvals are not cached and are consumed once per registry call.

## 3. Checkpoint snapshot/restore (`src/checkpoints.rs`)

- Traversal: iterative DFS stack with sorted directory entries, reverse push for deterministic order; depth cap 24; skip symlinks/special/heavy dirs; bounds file count/size/total; base64 encoding with Unix mode.
- Restore planning: union keys of pre/post; for auto checkpoint skip if pre == post; compare current regular file bytes+mode to expected postimage → conflict if live differs; if live already preimage → no-op; manual checkpoints compare current snapshot to preimage.
- Restore apply: all writes staged as temp files in target directories with mode + fsync before commit; deletes and renames commit afterward. Journal records `in_progress` then `partial`/`failed` on error; success removes journal. Recovery point checkpoint is created before applying. Parent chain symlink checks prevent path redirection.
- Time: O(F + B) snapshot, O(A log A) plan sorting, O(A) restore. Space bounded 32 MiB snapshot + temp copies.

## 4. Streaming chat cancellation (`src/tools/harness.rs`, `src/chat.rs`)

- `tokio::select!` race between cancel poll (20 ms) and network send, non-SSE body read, SSE `stream.next()`.
- SSE parser buffers bytes → lines → `process_sse_line`; on cancel, emitter checks flag and suppresses deltas; tool loop checks flag before each tool call and before emitting tool-end events.
- On cancellation/error, `ChatSession::send` truncates conversation messages to pre-turn length, preserving valid alternation and preventing unauthorized subsequent tool execution.
- UI uses monotonic `turn_id` per chat turn; stale events rejected; cancellation ignores late text/tool events and yields one terminal state.

## 5. Context accounting and persistence (`src/chat.rs`, `src/sessions.rs`)

- Provider usage recorded for each response; cumulative `SessionUsage` persisted per session (`prompt/completion/total_tokens`, requests, turns, tool_calls). Reopening loads persisted counters; new/forked sessions reset usage.
- Context estimate uses character-based heuristic (strings/tool_calls + system prompts) and is labelled estimated, not exact.
- Existing compaction uses model summary with deterministic extractive fallback, then replaces messages with one summary note. **Gap:** non-destructive progressive compaction/archive and recursive-shrink validation are not yet fully implemented.

## 6. Scheduling / orchestration (existing)

- `Scheduler` persists cron/interval tasks and spawns Tokio tasks; `agent_orchestration` launches subagent processes with IDs and result summaries. Existing tests cover jobs and MCP lifecycle; DAG topological planning, cycle detection, fair tenant scheduling, leases/fencing tokens and transactional outbox remain proposed enterprise algorithms, not implemented.

## 7. Planned enterprise algorithms (not yet implemented)

- BM25 + dense vector retrieval with HNSW, RRF/MRR reranking, parent-child retrieval, semantic caching keyed by tenant + authorization revision.
- Bounded semaphores/priority queues, exponential backoff with jitter, circuit breakers, idempotency keys, lease/fencing tokens, durable workflow outbox and compensations.
- Model routing filter/rank pipeline by residency, capability, context, quality/latency/cost/availability with canary evaluation and rollback.

These are recorded as design proposals only and are not claimed as implemented or benchmarked.
