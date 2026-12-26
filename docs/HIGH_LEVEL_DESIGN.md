# High-Level Design (HLD)

## 1. Goals and constraints

- Single Rust codebase shipped as `harness` CLI, `mcp-ide` alias and `harness-ui` desktop app, sharing one execution engine and JSON data directory.
- Local-first; enterprise self-hosted, hybrid and air-gapped deployments must be possible without requiring a distributed control plane.
- Preserve existing product identity (Ann Harness), data, commands and working features.
- Deterministic authorization and audit; external mutations recoverable where tracked; cancellation and explicit terminal outcomes.

## 2. Current realized architecture

```
[harness CLI] [harness-ui] [MCP stdio/HTTP clients]
       \           |                /
        v          v               v
   src/cli.rs  src/ui_layer*.rs  src/mcp/server.rs
        \          |               /
         +------> AppRuntime::build (src/lib.rs)
                     |-- Workspace + ToolRegistry
                     |-- DeepSeekHarness provider client
                     |-- HookManager / ApprovalHandler
                     |-- SessionStore / CheckpointStore
                     |-- Plugins/Skills/Connectors/Scheduler/Agents/Stores
                     |
                     v
          ToolRegistry::call boundary
           1 restricted-mode denial + audit
           2 PreToolUse hook
           3 AskEveryTime approval (UI handler; scoped/expiring/revalidated)
           4 SubagentStart hook (for subagent tools)
           5 tool execution
           6 ToolFailure/SubagentStop/PostToolUse hooks
           7 result returned to adapter/model
```

## 3. Authorization and approval flow

1. Adapter passes typed `PermissionMode` (`default`, `acceptEdits`, `plan`, `readOnly`, `bypassPermissions`). Startup configuration/CLI/env is validated before provider work; invalid or conflicting values fail.
2. Registry classifies tool effect (`Read`, `Control`, `Mutate`, `Unknown`) using explicit tool names and manager `action` arguments.
3. Restricted modes (`plan`, `readOnly`) reject `Mutate`/`Unknown` before hooks/tool execution, record a redacted audit event, and return a tool error.
4. In `Default` (`AskEveryTime`) mode, adapters that install an approval handler (desktop UI) require approval for `Mutate`/`Unknown`. A random request ID, single-action scope and TTL (default 120 s) are created; the UI displays a native modal; the engine independently validates request identity, scope, timestamp and expiry.
5. After approval, the registry re-reads the current permission mode, tool existence/enabled state and revalidates restricted denial before invocation. Timeout, cancellation, close and forged decisions fail closed.
6. Hooks run after policy/approval gates and can only narrow execution, never broaden permissions. `PreToolUse` and `SubagentStart` denials block execution.

## 4. Conversation/cancellation/data flow

```
UI/CLI input -> ChatSession::send (turn snapshot)
  -> cancellable ChatSession::run_turn
       -> DeepSeekHarness::chat_stream_cancellable (headers/SSE/body checks)
       -> tool calls -> ToolRegistry::call
       -> text/tool events -> adapter
  -> completed/max_steps: commit turn + persist messages/usage
  -> cancelled/error: roll back partial ChatSession messages; persist only terminal event
```

- Desktop UI tags chat events with a monotonically increasing `turn_id`; stale turn events are rejected. Cancelling denies queued approvals, sets the shared atomic flag, ignores late text/tool rendering, and emits one terminal “Stopped by user.” state.
- REPL/CLI persist checkpoints around managed turns and session usage through `SessionStore`.

## 5. Deployment modes

| Mode | Current support |
|---|---|
| Local standalone | **Supported.** Single binary + `<data_dir>` JSON files + optional local Ollama provider. |
| Enterprise self-hosted | **Partial foundation.** Local/HTTP MCP server, token auth for HTTP, policy/audit/hooks/approvals. No SSO/SCIM/tenant service or database yet. |
| Hybrid local/cloud | **Partial.** Configurable OpenAI-compatible endpoint per process; no central policy/residency router yet. |
| Air-gapped | **Partial.** Works with local models/tools when dependencies are preinstalled; no offline installer bundle or signed update channel yet. |

## 6. Proposed near-term architecture evolution

1. Split the largest modules (`repl.rs`, `ui_layer/pages.rs`) into focused crates/modules while keeping one in-process runtime.
2. Add an optional persistence layer (SQLite local, PostgreSQL enterprise) behind typed traits for sessions/audit/approvals/workflows; retain JSON export compatibility.
3. Introduce enterprise identity/authorization service boundary (OIDC/RBAC/ABAC) and tenant-scoped stores; keep single-user local mode zero-config.
4. Add bounded worker queues/semaphores and optional OpenTelemetry metrics/export.
5. Implement voice as an optional local engine adapter (capture/VAD/STT/TTS) with explicit consent and no cloud audio by default; only claim operational status after hardware/engine verification.
6. Add repository indexing/LSP and hybrid retrieval as local indexes with permission filtering.

These are design proposals, not implemented claims.
