# API Contracts

## 1. CLI (`harness`)

Global flags include `--config`, `--workspace`, `-p/--prompt`, `-m/--model`, `-c/--continue`, `-s/--session`, `--session-id`, `-r/--resume`, `--fork/--fork-session`, `--format/--output-format default|json|stream-json`, `--auto`/`--dangerously-skip-permissions`, `--permission-mode <mode>`, `--agent build|plan`, `--add-dir`, `-f/--file`, `--title`, `--thinking`, `--max-turns`, `--system-prompt`, `--append-system-prompt`.

### One-shot prompt semantics

- Piped stdin is owned only by top-level `-p` and `run`; bounded UTF-8 up to 4 MiB, read once. Explicit prompt + stdin → `prompt\n\n<stdin>\n{stdin}\n</stdin>`; stdin-only → stdin text. Invalid/oversize stdin fails before provider calls.
- `--format json` prints exactly one terminal object with `type:"result"`, `subtype`, `is_error`, `result`, `session_id`, `model`, `provider`, `num_turns`, `duration_ms`, `usage`, `stop_reason`, `tool_calls`. `stream-json` emits NDJSON `system/init`, `stream_event` deltas/tool starts, tool-result events, and exactly one terminal `result`.
- Exit codes: `0` successful completed turn; `1` incomplete/cancelled/provider/input error (with structured result in JSON/stream-json); direct `harness call` tool failures exit nonzero. Human diagnostics from one-shot options go to stderr.
- Subtypes: `success`, `error_max_turns` (`stop_reason:"max_steps"`), `error_cancelled`, `error_input`, `error_during_execution`. Provider-neutral canonical gateway tools are `gateway_chat` and `gateway_agent`; `deepseek_chat` / `deepseek_agent` are compatibility aliases. `--max-turns 0`, invalid formats/agents/modes, invalid config policy and conflicting `--auto`/`--permission-mode`/`--agent` fail before dispatch.

### Subcommands

`repl` (default), `run`, `models [--json]`, `stats [--json]`, `session list|delete|export|import`, `install`/`uninstall`, `serve-stdio`, `serve-http --addr`, `tools [--json]`, `call <tool> --args <json> [--raw]`, `open-code-plan`, `hotkeys`, `doctor [--json]`, `config`, `ui`.

## 2. REPL slash commands (selected)

- `/checkpoint [label]`, `/rollback [id] [--files|--conversation|--all] [--preview] [--force]`. Default is files-only; preview prints plan/conflicts; conflicts/interrupted journal require `--force`; recovery point created before files restore.
- `/undo [n]`, `/rewind [n]`, `/redo` are conversation-only and persist messages; `/rewind` never changes workspace files.
- `/permissions [mode]`, `/plan-mode [on|off]`, `/hooks [trust|untrust|reload]`.
- `/speak` currently prints last assistant response text (no synthesized audio engine bundled); `/voice` reports not bundled.

## 3. HTTP gateway and MCP server

- stdio: JSON-RPC 2.0 `initialize`, `notifications/initialized`, `ping`, `tools/list`, `resources/list`, `resources/templates/list`, `prompts/list`, `tools/call`.
- HTTP: `POST /mcp` JSON-RPC; `GET /health`; optional `Authorization: Bearer <http_token>` when configured.
- Universal OpenAI-compatible gateway (HTTP, when attached to the runtime server): `GET /v1/models` returns `{object:"list", data:[{id, object:"model", created, owned_by}]}`; `POST /v1/chat/completions` accepts `{model?, messages, tools?, temperature?, max_tokens?, stream?}` and returns a standard `chat.completion` object with `choices[0].message`, `finish_reason` and provider `usage`. Only `stream=false`/omitted is accepted; `stream=true` returns `400`. Both endpoints use the same trusted Host/Origin and bearer-token checks as `/mcp`. Provider failures return `502` with an OpenAI-shaped `error` object.
- Tool-level errors return `CallToolResult { content, isError: true }`; unknown tool/method/malformed JSON follow JSON-RPC errors (`-32602`, `-32601`, `-32700`).
- Every `tools/call` routes through `ToolRegistry::call`, so permissions, approvals (if handler attached), hooks and audit apply identically.
- Async `agent_fork` accepted launch returns `isError=false` and a run envelope with durable ID; eventual execution outcome is separate (`agent_wait`/`agent_status`/`agent_cancel`).

## 4. Hook contract

Hooks are `bash -c <command>` run in the canonical workspace root, JSON payload on stdin, environment includes `HARNESS_HOOK=1`, `HARNESS_NO_HOOKS=1`, `HARNESS_HOOK_EVENT`, `HARNESS_HOOK_SOURCE`, `HARNESS_WORKSPACE`. Default timeout 10 s (clamped 1–120 s), stdout/stderr capped 64 KiB each.

Events: `SessionStart`, `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `ToolFailure`, `SubagentStart`, `SubagentStop`, `PreCompact`, `Stop`, `SessionEnd`. Tool events include `tool_name`, `tool_input`, matcher regex matched case-insensitively against name plus aliases (`Write`, `Edit`, `Bash`, `Read`, etc.). Blocking: exit code `2`, `{"decision":"deny","reason":"..."}` or `{"hookSpecificOutput":{"permissionDecision":"deny","permissionDecisionReason":"..."}}`; PreToolUse/SubagentStart denials block execution; PreCompact/UserPromptSubmit denials abort that operation; other errors are audited/reported.

## 5. Approval contract (internal adapter boundary)

`ApprovalHandler = Arc<dyn Fn(ApprovalRequest) -> Future<Output=Result<ApprovalDecision>> + Send + Sync>` installed via `ToolRegistry::set_approval_handler`. Request: `{id, tool, effect, mode, scope:"single_action", arguments, created_at, expires_at}`. Decision: `{request_id, approved, scope, decided_at, reason}`. Validation rejects wrong ID/scope, expired window, out-of-window timestamp; timeout returns `approval expired` error; approved action is revalidated against current mode and tool availability before execution. UI card supports Approve once / Deny, auto-denies on expiry/Escape/close/cancel.

## 6. Desktop UI events (internal)

- `UiEvent::Approval { request, reply }` pushes to `pending_approvals`; modal resolves one at a time; cancel denies all pending.
- `UiEvent::ChatText/ChatToolStart/ChatToolEnd/ChatDone` carry `turn_id`; stale IDs are discarded. `ChatDone` is the only terminal state for a turn; cancellation renders one terminal info entry and clears busy/cancel state.

## 7. Error model

Typed `anyhow::Result` internally; permission/approval/hook denials are tool results with explicit reason; audit events record tool/mode/effect/request_id/reason. Input/config errors fail before provider/tool dispatch. Secrets/argument values are not written to audit metadata.
