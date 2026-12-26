# Operations Runbook

## 1. Health checks

- CLI diagnostics: `harness doctor [--json]`, `/doctor`, `/workspace`, `/status`, `/sandbox`.
- Validate config before start: `harness config`; startup rejects invalid permission modes, conflicting flags, bad formats/agent/max-turns.
- MCP: stdio `serve-stdio`, HTTP `GET /health` and authenticated `POST /mcp`.
- Desktop UI: check status/toast, workspace selector, model list, Freefall indicator (environment Retry only refreshes repository status; use Plugins/Settings Freefall control for reconnection).

## 2. Permission and approval incidents

- Restricted mode write attempts return `permission denied: mode ...` and append `permission_denied` to `<data_dir>/audit.jsonl`; verify file unchanged.
- Ask Every Time: approval modal shows exact tool/effect/mode/arguments and expiry. Deny/Escape/cancel/close/timeout all deny without executing. After approval, engine revalidates current mode/tool; mode switch to ReadOnly/Plan during wait prevents execution.
- If UI appears stuck waiting, check pending approval queue/status and cancel reply; cancel denies all pending approvals and stops turn. Approval decisions are one-shot and in-memory only; no persisted grant to revoke.
- If an audit/log needs investigation, avoid copying sensitive model/user content; audit contains keys/tool/mode/reason/request ID only.

## 3. Hooks operations

- Inspect: `/hooks` prints trust state, sources, active commands, unsupported/malformed diagnostics, skip reason.
- Trust/untrust/reload: `/hooks trust`, `/hooks untrust`, `/hooks reload`; env `HARNESS_TRUST_PROJECT_HOOKS=1` overrides for process; disable via `HARNESS_DISABLE_HOOKS=1` or child recursion `HARNESS_HOOK=1`.
- Timeout/output cap errors and denials audited (`hook_error`, `hook_denied`). Hook stdout context is bounded/truncated. Treat hook commands as trusted local code.

## 4. Cancellation and stale UI

- Clicking stop sets shared cancel flag, denies pending approvals, cancels streaming fetch/SSE and suppresses late text/tool rendering; one terminal “Stopped by user.” entry appears.
- Cancelled/error turns roll back partial ChatSession messages; session stores only committed turns or `turn_cancelled`/`turn_error` events. Running external tool syscalls may finish before loop stops; no subsequent tool call runs.
- Stale chat events are rejected by turn_id.

## 5. Session, compaction, checkpoint recovery

- Sessions under `<data_dir>/sessions/`; token/activity usage persists across resume, `/usage`/`/stats` report accumulated counters. New/forked sessions reset usage.
- `/compact [instructions]`: built-in deterministic summary with full committed-history recovery; `PreCompact` hook can block; projection is replaced with a bounded checkpoint while history stays recoverable.
- `/checkpoint`, `/rollback --preview`, `/rollback [--files|--conversation|--all] [--force]`; leftover `.restore.json` blocks restore until reviewed/forced; create recovery point first.
- If a session JSON is corrupted, preserve file, restore from backup/export; store logs and skips unreadable records.

## 6. Provider / Freefall / plugin failures

- Provider errors produce explicit status/messages and nonzero CLI exit in one-shot modes; local-only requirements preserved during provider failures (no silent cloud fallback beyond configured discovery).
- Freefall unavailable: tools absent, `freefall_status` reports error; reconnect explicitly from Plugins/Settings. Retry in Environment card does not reconnect Freefall.
- Plugin/connector failures reported in status/tool result; disabled state stored in `tools.json`.
- Crash recovery: checkpoints/restore journals and persisted sessions support manual recovery; full durable workflow recovery and backups are future work.
