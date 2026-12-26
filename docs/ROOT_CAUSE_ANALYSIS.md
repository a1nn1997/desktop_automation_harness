# Root cause analysis: conversation memory (2026-12-20)

| ID | Root cause | Fix |
|---|---|---|
| MEM-08 | `finalize_turn` merged messages under the lock, then replaced the stored context with the writer's pre-inference snapshot. Last writer won. | Compare-and-swap on `context_revision`; a stale writer appends only its own turn. Missing turns are rebuilt from history. |
| MEM-08b | `set_context_state` (compaction) overwrote the context in the same way. | Rebased onto newer turns, or discarded with a message when obsolete. |
| UI-09 | One global `chat_input` was never saved, cleared or restored on a session switch. | Drafts keyed by workspace and session. The composer widget ID changes per switch, so its undo history is not shared. |
| MEM-19 | Open shells and the desktop never re-read a session changed elsewhere. | Refresh from the committed record before every turn. |
| MEM-21 | `/undo`, `/redo` and conversation rollback replaced all stored messages with the in-memory projection. This erased other writers' turns and, after compaction, the original history. | Rewind by turn reference. Only turns known to the caller are removed. |
| MEM-22 | More than 80 messages: the oldest were dropped from the model context without a summary. | No count cap by default; the token budget and recorded compaction bound the context. |
| MEM-23 | Native compaction summarized its own earlier checkpoint and ignored fixed prompt/tool overhead, so it ran on almost every request and lost the objective. | Summarize original history; size the result from the remaining budget; share space between sections. |
| MEM-24 | A failed turn after automatic compaction was rolled back using pre-compaction lengths. | Restore a full snapshot taken before the turn. Found by code review; no dedicated test. |
| MEM-25 | Killing the DeepSeek helper skipped its cleanup and left conversation text in the temp directory. | Rust owns and removes a private (0700) directory. |
| MEM-26 | Plain `harness` appended to the previous session although the model saw none of it. | The first message opens a new session. `-c`, `-r` and `-s` are unchanged. |
| MEM-27 | A request larger than the context was silently cut in the middle. | Refused before any provider call, with the numbers and options. |

---

# Earlier phases

# Root Cause Analysis

## BUG-08 — Concurrent session data loss

### Failure reproduction
Two or ten independent `harness run --resume <session-id>` processes were spawned against one final-verification session while a loopback provider barrier held their model requests in flight. Pre-fix, both returned exit 0 and both provider requests arrived, but the session export contained only one newly submitted user/assistant pair (reported 4/5 trials; reproducible deterministically when both loaded the same snapshot before commit).

### Verified root cause chain
1. `SessionStore::open` loaded every `<data_dir>/sessions/*.json` into a process-local `RwLock<HashMap>` once at startup.
2. `append_message`, `append_event`, `set_usage`, `rename_session`, etc. mutated that stale in-memory snapshot and rewrote the entire JSON record via `task_state::save_json`.
3. There was **no cross-process lock**, **no revision field**, **no unique message/event identity**, and **no merge/conflict protocol**. Each writer serialized its own snapshot; the last rename silently won, dropping every other process's accepted turn.
4. `save_json` and several management stores used a fixed `<file>.json.tmp` filename. Even when two processes touched different logical operations at startup (for example, concurrent `agent_presets.json` initialization), one process could rename/remove the shared temp path causing `renaming ...: No such file or directory` in another process.
5. Session exports read the same stale in-memory cache rather than a consistent committed disk snapshot.

### Secondary defects uncovered during concurrency tests
- Fixed temp path races across JSON stores (`agent_presets.json`, presets/config/cowork/design/projects/work/custom tools/connectors/plugins/skills/tools/scheduler/hooks trust).
- Legacy sessions lacked stable message/event IDs, revision numbers, normalized monotonic event sequence numbers, and per-turn operation identity.

### Corrective architecture
- Per-session advisory `flock` locks held only for JSON read/modify/write transactions, never across model inference or tool execution.
- Disk is the source of truth; reads (`get`, export, search, trace, list) load current committed files under shared/exclusive locks rather than trusting a stale cache.
- `begin_turn` durably reserves the user message + unique operation ID before provider execution; `finalize_turn` re-reads the latest committed revision, verifies the reservation still exists, merges append-only concurrent turns by appending at current sequence positions, and commits atomically with read-back verification; incompatible rollback/replacement invalidates the reservation and is rejected explicitly.
- Atomic writer uses process/thread-unique hidden temp files, `create_new`, write+fsync, rename, parent fsync, and cleanup on failure. All JSON stores now share this writer.
- `abort_turn` removes only its own reserved message, records one terminal event, merges usage delta, and is idempotent; duplicate operation IDs are rejected before a second model call.
- `fork_session` copies the latest committed source snapshot into a new atomically committed session.

## BUG-09 — Truncated provider response reported as completed

### Verified root cause
`ChatResponse.finish_reason` was stored as `Option<String>` but never consulted by `ChatSession::run_turn`. The loop treated any response with no tool calls as `stop_reason = "completed"`. Consequently `finish_reason = length`, missing finish reasons, interrupted SSE streams, and content-filtered responses all became exit-0 success. Tool calls accompanying a truncated response could still be executed. Streaming read failures returned a bare error and lost partial content.

### Corrective architecture
- Added typed `ProviderTermination { Completed, LengthExceeded, ToolCalls, ContentFiltered, Cancelled, Timeout, ProviderError, InterruptedStream, Unknown }` and `TerminalOutcome` classification.
- SSE streaming now tracks `[DONE]`, raw `finish_reason`, provider error events, chunk read failures, and terminal detail; partial content and raw finish reason are preserved.
- `run_turn` only treats `Completed` (or validated `ToolCalls` completing the loop) as success. Length, content filter, timeout, provider error, interrupted stream, unknown/missing termination produce distinct incomplete outcomes and nonzero CLI exit.
- Tool calls are validated and executed only when termination is `ToolCalls`; any call in a truncated/incomplete response is ignored and invalid/truncated arguments block execution of **all** calls in that response.
- CLI JSON, stream-json, text stderr, UI terminal event handling, and MCP tool result paths report incomplete/truncated states consistently.

## BUG-10 — Empty model responses reported as successful

### Verified root cause
`parse_chat_response` defaulted a missing `message` to `{}` and accepted empty/whitespace/null content; `run_turn` then returned `completed` with an empty answer and exit 0. Non-streaming `deepseek_chat` returned `resp.content.unwrap_or_default()` with no validation. There was no retry or structural validation for empty choices/messages.

### Corrective architecture
- Structural parser rejects missing/non-array `choices`, empty `choices`, missing assistant `message`, unsupported content types, non-array `tool_calls`, and malformed function entries.
- Valid tool-only messages and multimodal content-part arrays remain accepted.
- `ChatSession` detects blank/whitespace/null responses with no tool calls, performs exactly one bounded retry (`MAX_EMPTY_RESPONSE_RETRIES = 1`, two total attempts), then returns structured `empty_response` / `InvalidProviderResponse` outcome.
- Single-completion callers (`harness.chat`, `deepseek_chat`, `/btw`, compaction fallback path) reject empty, unknown-termination, and truncated responses via `validate_single_completion`.
- Empty/invalid turns are rolled back in memory and their reserved session user message is aborted, so no dangling conversation state is persisted.

## Existing BUG-01..07 preservation

The prior audit fixes remain in place and all regression tests continue passing: centralized permission enforcement, typed validation, piped stdin, clean structured output, nonzero terminal exit codes, attachment preflight, and successful async `agent_fork` launch envelopes. No security control or existing test was weakened.
