# Security Architecture

## 1. Trust boundaries

| Boundary | Untrusted input | Controls implemented |
|---|---|---|
| Model -> tools | Model-generated tool names/arguments/instructions | Central `ToolRegistry::call` policy; restricted-mode denial; scoped approvals; argument validation; tool output caps; audit |
| Project -> hooks | `.claude/settings.json` / `.harness/settings.json` | Inert until explicit per-workspace trust or env; `/hooks trust/untrust/reload`; bounded execution; recursion/disable env guards |
| Adapter/UI -> execution | UI permission labels, startup prefs, user clicks | Typed parser; deterministic UI mapping; Plan override; restricted startup not widened by saved prefs; approval modal decisions independently validated/revalidated |
| Workspace -> filesystem | Paths, attachments, checkpoints, restore paths | Workspace root resolution; symlink rejection; bounded attachment preflight; checkpoint safe relative paths/symlink ancestor checks; staged restore/journal |
| Remote MCP HTTP | Network clients | Optional bearer token; localhost default; streamable HTTP server; stdio transport |
| Provider/network | Remote model endpoint responses | JSON/SSE parsing, status errors, timeout, bounded retries not yet comprehensive; no egress policy/allowlist yet |

## 2. Permission modes and invariants

- `ReadOnly` and `Plan`: only `Read`/`Control` tool effects; `Mutate`/`Unknown` denied before execution. `Plan` also gates `exit_plan_mode` and overrides UI mode.
- `Default` (`AskEveryTime`): governed `Mutate`/`Unknown` actions require explicit approval when an adapter handler is installed. Desktop UI always installs one and renders native approval cards. Approvals are one-shot, scoped, expiring, timeout-denying, and revalidated against current mode/tool availability before execution.
- `AcceptEdits` (`WorkspaceWrite`) and `BypassPermissions`: governed actions proceed without per-action prompt; restricted startup modes still cannot be widened by UI prefs.
- **Invariants:** UI settings cannot bypass execution-layer policy; model/retrieved/spoken content never grants authority; subagent calls remain subject to registry policy; unknown modes fail closed; approval timeouts/cancellation never imply consent; approvals racing cancellation are denied and pending approvals are rejected after permission revocation (final pre-execute policy check); hook denials can only narrow; sensitive argument values are not placed in ordinary audit logs (approval audit stores keys only).

## 3. Audit and redaction

- Append-only JSONL `<data_dir>/audit.jsonl`, created with `0600` permissions.
- Events: `permission_denied`, `approval_requested`, `approval_granted`, `approval_denied`, `approval_expired`, `approval_revalidation_denied`, `hook_error`, `hook_denied`.
- Audit does not log tool argument values; request metadata includes argument key names only. Approval decisions include bounded denial reason.
- Residual risk: audit file has no external tamper-evident signing/rotation yet; local filesystem owner can modify it.

## 4. Secrets and data protection

- Provider API key stored in config/env or process memory; config output redacts secrets (existing behavior).
- Hook trust file and checkpoint files/dirs use 0600/0700; snapshot data may contain sensitive workspace file bytes, protected only by filesystem permissions (no encryption at rest yet).
- Raw microphone/audio pipeline is not implemented; if future voice processing is added it must default to local/transient audio and require authorization for remote processing.

## 5. Security gaps requiring future milestones

- Enterprise identity: SSO/OIDC/SAML/SCIM, RBAC/ABAC, tenant isolation, service identities, session revocation — **Missing**.
- Encryption in transit beyond provider TLS/HTTP token, encryption at rest, DLP/classification/residency, signed updates/supply-chain attestations — **Missing/Partial**.
- Sandboxed execution: shell/run_code tools rely on workspace and host process permissions; no OS sandbox/seccomp/container enforced by default.
- Network egress allowlists, rate limits/quotas/budgets and secret brokers — **Missing**.
- Plugin trust/signature verification — **Partial** (local enable/disable only).
- Prompt injection/research: retrieved content and web data are not sanitized/classified beyond normal tool outputs; enterprise retrieval controls not yet built.
- TOCTOU: restore checks symlink ancestors at apply time but OS-level concurrent path swaps remain theoretically possible; use of openat/O_NOFOLLOW directory fds is a future hardening step.
