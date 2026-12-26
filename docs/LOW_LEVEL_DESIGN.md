# Low-Level Design (LLD)

## 1. Core execution boundary — `ToolRegistry::call` (`src/tools/mod.rs`)

- **State:** `tools: RwLock<BTreeMap<String, Arc<dyn Tool>>>`, `disabled: RwLock<BTreeSet<String>>`, `permission_mode: RwLock<PermissionMode>`, `audit_path: RwLock<Option<PathBuf>>`, `hooks: RwLock<Option<Arc<HookManager>>>`, `approval_handler: RwLock<Option<ApprovalHandler>>`, `approval_ttl_secs: RwLock<u64>`.
- **Call sequence:** existence check -> enabled check -> argument object check -> restricted policy denial/audit -> PreToolUse hook -> AskEveryTime approval if handler present -> revalidate mode/tool -> optional SubagentStart -> execute -> ToolFailure if error -> SubagentStop -> PostToolUse -> return `CallToolResult`.
- **Failure semantics:** tool adapter errors become `CallToolResult::error`; unknown tool name returns `Err` (MCP `-32602`). Policy/approval/hook denials return tool errors, never process panics.
- **Audit locking:** appends line atomically per write via append-mode file; no argument values are recorded, only keys/tool/mode/effect/request IDs.

## 2. Approval subsystem — `src/approval.rs` + `src/ui_layer.rs`

- `ApprovalRequest { id, tool, effect, mode, scope: SingleAction, arguments, created_at, expires_at }`; IDs are UUID-based (`apr-…`), default TTL 120 s.
- `ApprovalDecision { request_id, approved, scope, decided_at, reason }`.
- `validate_decision` rejects mismatched request ID/scope, expired requests, and decision timestamps outside request window ±5 s. Denied reasons truncate to 240 chars.
- Desktop `IdeApp` installs one registry approval handler that sends `UiEvent::Approval { request, reply }` to the UI thread and awaits a oneshot. `pending_approvals: VecDeque<PendingApproval>` renders a modal with exact tool/effect/mode/scope/TTL/arguments, Approve once / Deny, auto-deny on expiry/Escape/close/cancel.
- Decisions are one-shot; registry revalidates permission mode/tool availability after the await. No approval cache exists.

## 3. Cancellation and streaming — `src/chat.rs`, `src/tools/harness.rs`, `src/ui_layer.rs`

- `ChatSession.cancel_flag: Arc<AtomicBool>` is shared with adapters.
- `DeepSeekHarness::chat_stream_cancellable` wraps request send, non-SSE body read, SSE chunk wait and buffered-line processing in `tokio::select!` against a 20 ms cancel poll; on cancel the request future is dropped, `Ok(None)` is returned, and the delta emitter suppresses output once cancelled.
- `ChatSession::send` snapshots `original_len`; on `Err` or `stop_reason == "cancelled"`, messages are truncated to `original_len`, preventing dangling assistant `tool_calls` without matching tool results. `run_turn` checks cancellation before each model step, between tool calls, and skips tool end events after cancel.
- UI chat worker sends `turn_id` with text/tool/terminal events. `drain_events` drops events whose `turn_id` is stale or, for text/tool events, when cancellation is active. `ChatDone` clears busy/cancel, emits exactly one terminal info entry for cancellation, and persists only committed turns (plus `turn_cancelled`/`turn_error` events). Approval events arriving after the user cancelled are auto-denied immediately, and cancel/close deny all queued approvals so a racing tool boundary cannot reopen a modal and execute later.

## 4. Permission classification — `src/permission.rs`

- `PermissionMode::parse` normalizes separators/case and rejects empty/unknown values with actionable errors.
- `classify_call(name, args)` uses explicit read/control/mutate lists, prefix rules (`terminal_`, `schedule_`, `freefall_`) and manager `action` inspection; unclassified tools are `Unknown` and denied in restricted modes.
- `resolve_effective_permission(config, flag, --auto, --agent)` rejects conflicting flags; `effective_ui_mode(ui_mode, label)` enforces Plan override.

## 5. Checkpoints — `src/checkpoints.rs`

- Snapshots: `BTreeMap<String, FileEntry { data: base64, mode }>`; traversal skips symlinks, special files and heavy directories; bounds 2000 files / 2 MiB per file / 32 MiB total; deterministic sorted traversal.
- Auto checkpoints store preimage, postimage and conversation messages; manual checkpoints store preimage only.
- `plan_restore`: auto compares live file to postimage to flag post-turn manual edits; manual compares live to preimage; symlink/dir/non-file current entries become conflicts.
- `apply_restore`: checks journal (-force required to retry), conflict count, safe relative paths, symlink ancestor chain; stages temp files in destination directories with mode preservation and fsync; commits via rename/deletes; journal transitions `in_progress -> failed/partial/complete(removed)`.
- File permissions: checkpoint dirs 0700, JSON files 0600, atomic temp rename.

## 6. Lifecycle hooks — `src/hooks.rs`

- `HookEvent`: SessionStart, UserPromptSubmit, PreToolUse, PostToolUse, ToolFailure, SubagentStart, SubagentStop, PreCompact, Stop, SessionEnd.
- Config sources: `.claude/settings.json`, `.harness/settings.json`; nested Claude-style `{matcher, hooks:[{type:"command", command, timeout}]}` or flat command entries; unsupported types/events produce diagnostics.
- Trust: per canonical workspace in `<data_dir>/hooks_trust.json` (0600) or env `HARNESS_TRUST_PROJECT_HOOKS`/`HARNESS_TRUST_HOOKS`; untrusted commands are inert and counted for diagnostics. Disable via `HARNESS_DISABLE_HOOKS`/`HARNESS_HOOK`.
- Execution: `bash -c` in workspace with JSON payload on stdin, `HARNESS_HOOK=1`, event/source env, 10 s default timeout (clamped 1–120), 64 KiB stdout/stderr caps, kill on drop, isolated pipes; matcher regex case-insensitive against tool name + Claude aliases.
- Semantics: exit 2 or JSON decision blocks PreToolUse/SubagentStart; stdout outputs become bounded context for UserPromptSubmit/SessionStart; failures/timeouts audited and reported.

## 7. Persistence and sessions — `src/sessions.rs`

- `SessionRecord` JSON: id, workspace id/root, title, timestamps, archived, messages (`role`, `content`, timestamp), events (`seq`, type, data, timestamp), next_seq, inbox, `usage: SessionUsage` (serde default).
- Store keeps in-memory `RwLock<HashMap>` loaded from `<data_dir>/sessions/*.json`; writes entire record atomically via `save_json`.
- Durable operations: append message/event, `replace_conversation_messages` (rollback/undo/redo), `set_usage`, rename, import/export/delete.

## 8. Complexity summary

| Operation | Time | Space |
|---|---|---|
| Permission classification | O(1) tool-name match + O(k) manager action | O(k) argument keys for audit |
| Approval | One await bounded by TTL | O(1) per pending request |
| Snapshot | O(files + bytes) | O(total bytes) bounded 32 MiB |
| Restore plan | O(checkpoint keys × snapshot lookup) | O(actions) |
| SSE parsing | O(bytes + deltas), newline buffering | O(stream buffer + tool args) |
| Tool loop | O(max_steps × calls) sequential per session | O(history bounded by max history setting) |
| Hook run | Per command bounded timeout/output | O(64 KiB per pipe × commands) |

## 9. Concurrency and known limitations

- Session mutex is held across provider streaming, serializing turns within a session (intentional consistency, limits concurrent steering).
- `SessionStore` has process-local locks only; two processes sharing a data dir can overwrite whole-record updates (residual risk).
- Running external tool processes are not preempted mid-execution on cancellation; cancellation prevents subsequent calls and suppresses late rendering.
- Global unbounded task spawning remains in UI/cowork paths; bounded queues/semaphores are future work.
