# Permission Matrix

## Entry points and enforcement boundary

All tool execution converges on `ToolRegistry::call` (`src/tools/mod.rs`), including direct CLI `call`, one-shot/REPL model loops, MCP stdio/HTTP, desktop UI chat/co-work/Tools actions, custom tools, connectors, plugins, delegated/subagent tools, and shell aliases. Authorization is evaluated before any tool effect. Hook/approval denials only narrow execution.

| Requested setting / adapter | Effective mode | Read / Control effects | Mutate effects | Unknown effects |
|---|---|---|---|---|
| `readOnly` CLI/config/MCP/UI, or UI `Standard mode` + `Read Only` | `ReadOnly` | Allowed | Denied before execution + audit | Denied + audit |
| `plan` CLI/config/MCP, `--agent plan`, `/plan-mode on`, UI `Plan mode` (overrides UI label) | `Plan` | Allowed (plan tools/read) | Denied before execution + audit; `exit_plan_mode` gated by plan mode | Denied + audit |
| `default` / Ask Every Time in desktop UI (approval handler installed) | `Default` | Allowed without prompt | Scoped, expiring, one-shot approval required; timeout/deny/cancel/close/forged decision fails closed; post-approval mode re-check | Approval required then same revalidation |
| `default` in non-UI callers without approval handler | `Default` | Allowed | Historical auto-approve behavior retained for compatibility (explicit limitation) | Allowed |
| UI `Workspace Write`, `acceptEdits`, `--auto` | `AcceptEdits` | Allowed | Allowed subject to workspace/tool checks | Allowed subject to tool handling |
| `bypassPermissions` | `BypassPermissions` | Allowed | Allowed | Allowed |
| Empty/unknown mode or `--auto --permission-mode plan`, `--agent build --permission-mode plan`, `--agent plan --mode readOnly`, etc. | Config/CLI parse failure | No dispatch | No dispatch; nonzero exit before provider/tool | No dispatch |

## UI preference safety

- `effective_ui_mode("Plan mode", any_label)` always returns `Plan` (`src/permission.rs`).
- `Standard mode` + `Read Only` maps deterministically to `ReadOnly`; `Workspace Write` → `AcceptEdits`; `Ask Every Time` → `Default`.
- Startup restricted mode (`Plan`/`ReadOnly`) is never widened by a previously saved permissive `ui.json` preference; UI shows the restricted label instead.
- Sidebar permission changes, Settings default permission, Plan/Standard switch and agent-preset apply all call `IdeApp::sync_registry_permission`.

## Approval and hook invariants

- Approval request IDs are random `apr-<uuid>`, scope is `single_action`, TTL defaults to 120 s; decisions validate request ID, scope, expiry and timestamp window; registry re-reads current permission mode and tool enabled/existence after approval wait.
- Approval events racing cancellation are auto-denied; cancellation/close denies all queued approvals; final pre-execute permission check catches revocation occurring during hooks/approval.
- Project hooks are inert until trusted per canonical workspace or `HARNESS_TRUST_PROJECT_HOOKS=1`; `PreToolUse`/`SubagentStart` denials block execution; hooks cannot grant permissions.
- Audit JSONL (`<data_dir>/audit.jsonl`, 0600) records tool/mode/effect/reason/request ID/argument **keys** only, never values.

## Tested permission controls

| Control | Test / evidence |
|---|---|
| ReadOnly/Plan deny create and overwrite, preserve ORIGINAL | `restricted_modes_block_direct_and_model_writes_and_invalid_modes_fail_early`, MCP read-only test, release fixture |
| Valid read allowed; acceptEdits authorized write allowed | Permission integration tests + release fixture |
| Invalid/conflicting mode rejected before provider (`0` calls) | CLI/repl/print tests + unit parser/resolution tests |
| ReadOnly UI mapping and Plan override | `ui_permission_mapping_and_plan_override_are_deterministic` |
| AskEveryTime requires approval; forged/expired/denied/timeout/revalidation fail closed | `enterprise_controls` tests + `approval.rs` unit test |
| Workspace/path boundary and attachment preflight | `attachment_preflight_rejects_invalid_files_before_provider_and_preserves_valid_inputs`, workspace tests |
| Nested/plugin/connector/unknown tools denied in restricted modes | Central classification/registry tests; unknown tools fail closed |
| Subagent delegation | All subagent tool calls pass same `ToolRegistry::call`; `SubagentStart` hooks can deny before execution |

## Residual limitations

- Interactive desktop approval modal click-through is not automated; engine/registry and UI wiring compile and unit/integration tests pass.
- Interactive CLI REPL in `default` mode without an approval handler retains legacy auto-approve; only desktop UI currently installs an approval card handler.
- Explicit user-initiated REPL slash commands such as `/init` mutate workspace files directly rather than through model tool calls.
- Enterprise SSO/RBAC/tenant policy, OS sandbox/egress restrictions and encrypted audit storage remain future work.
