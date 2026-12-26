# DSH Compaction Integration Boundary

## Installed packages and supported interface

The installed `@deepseek-ai` packages observed for this Linux environment are
**v0.3.0-rc.4**, located under the Freefall work tree's
`node_modules/@deepseek-ai` scope (the exact scope path is supplied to Harness via
`harness.dsh_package_root` or `HARNESS_DSH_ROOT`; tests discover that installed path
without modifying it).

Harness uses documented public package entries only; it does not scrape terminals,
patch package internals, assume an HTTP service, or share a writable DSH session
store:

- `@deepseek-ai/cordis` `Context` plugin composition
- `@deepseek-ai/dsh-llm` `LlmRuntime`, `createUserMessage`, `createAssistantMessage`
- `@deepseek-ai/dsh-llm-pi-ai` provider route for the configured OpenAI-compatible
  endpoint/model (`api: openai-completions`, explicit `baseURL`, explicit model id,
  `apiKeyEnv` reference)
- `@deepseek-ai/dsh-session-persistence-jsonl` with a fresh per-request private temp
  `root` and `compression: 'none'`
- `@deepseek-ai/dsh-session-data-persisted`, `dsh-session-store`,
  `dsh-session-projection`, `dsh-token-meter`
- `@deepseek-ai/dsh-compaction-basic` `BasicCompactionEngine` configured with
  `auto: false` and requested headroom/max-token caps, invoked via public
  `ctx.compaction.compactNow(agent, signal)`
- `@deepseek-ai/dsh-session` `buildSessionHeader`

## Process and protocol boundary

`scripts/dsh_compaction_helper.mjs` is a versioned local helper invoked by Rust
(`src/context.rs::run_dsh_helper`) with `node --input-type=module -e <embedded source>`.
The script is embedded into the Rust binary with `include_str!`, so no installed
package or external script path is needed at runtime beyond Node and the public DSH
packages. The protocol is `harness-dsh-compaction/v1`:

- Request JSON: `protocol`, `request_id`, `dsh_root`, configured `model`,
  `base_url`, explicit `context_window_tokens`, threshold/headroom/max tokens,
  focus instructions, and bounded message records (`seq`, role, content, tool calls,
  source).
- Response JSON: `protocol`, same `request_id`, `ok`, `backend`, package version,
  `summary`, compaction id, shadowed range/seqs/tokens, model/provider. Errors carry
  stable code, message and actionable remediation.
- Rust validates protocol, request ID match, non-empty summary, and DSH shrink
  failure; invalid responses are rejected without modifying history/projection.

The child is spawned with `env_clear()` and receives only `PATH`, the configured
provider API key in a dedicated helper variable (a placeholder only for loopback
local endpoints without a key, matching pi-ai's keyless-local requirement), and
nothing from ambient unrelated credentials/sessions. The provider endpoint/model come
only from Harness configuration, with no cloud fallback.

Each request creates a private `mkdtemp` DSH persistence root and removes it in a
`finally` block. The live Harness session store is never opened by DSH. DSH only
computes a summary; Harness remains the sole owner of user-session messages, tools,
permissions, approval, persistence and request validation.

Because `compactNow` always keeps the newest surface node verbatim, the helper seeds
the supplied Harness messages and then appends one tiny synthetic assistant boundary
message. The selected compactable range therefore covers all supplied messages,
while the synthetic boundary is not part of the summarized content. The helper also
maps tool/system/assistant content to DSH session events with the `turn/start`,
`step/start`, `step/end`, `turn/end` accounting records required by DSH's token meter.

## Failure, fallback and cancellation behavior

- Explicit `deepseek-harness`: missing packages, missing Node, provider failure,
  empty summary, shrink failure, invalid helper output or timeout returns an
  actionable error naming the fix (`dsh_package_root`/`HARNESS_DSH_ROOT`, configured
  provider, or `compaction_backend` `native`/`auto`). Projection and committed history
  are unchanged.
- `auto`: prefers DSH when available; on DSH failure (other than cancellation) falls
  back to native and labels the reason and degraded state in status/records.
- Cancellation: Rust selects the child wait against the session cancellation flag and
  configurable timeout; returning drops the kill-on-drop child. Cancellation preserves
  projection/history and writes no compaction record. Helper requests also use a
  transport timeout bounded by the configured provider timeout plus margin.

The package's `compactNow` result exposes compaction metadata/shadowed token counts but
not the auxiliary provider's token usage. Harness records the summary compaction's
`usage` field as its conservative estimated prompt/completion counts and records the
exact configured model/provider; session token totals shown by UI/CLI remain strictly
provider-reported response usage, never compaction estimates.

## Real local integration verification

Two real local integration tests execute the installed packages against loopback
OpenAI-compatible provider fixtures (no network/cloud and no package edits):

1. **CLI** (`tests/context_memory.rs`
   `real_local_dsh_compaction_works_in_cli_and_survives_restart_resume_fork`): spawns
   `harness` with `compaction_backend = deepseek-harness`, `dsh_package_root` set to the
   installed scope, runs ten turns then `/compact` and `/context`, verifies a real
   summary request reached the configured loopback model, persisted
   `context.compactions` has `backend/requested_backend = deepseek-harness`,
   `package_version` starting `0.3.0`, source/retained ranges, summary/model/provider,
   20 recoverable history messages with a smaller projection, restart `--resume`
   `/context` shows persisted DSH details without a new summary request, and fork
   carries committed history/projection/compaction metadata. Failure modes test
   explicit DSH unavailable actionable error and auto native fallback labeling.
2. **Desktop UI** (`src/ui_layer.rs` unit test
   `real_local_dsh_compaction_via_ui_path_persists_restores_and_ui_policy_stays_restricted`):
   constructs the real `IdeApp`/`AppRuntime` with isolated data/workspace, real DSH root
   and local loopback model, invokes the desktop `compact_chat` action, drains UI events,
   verifies the UI status says `via deepseek-harness`, context status lines include
   backend and last compaction, the persisted session record contains DSH compaction
   metadata/package version and a `<compacted-summary>` projection, `restore_context`
   (shared resume/open path) restores the checkpoint and history, and UI-08 effective
   restricted policy + Escape/Approve Once paths behave on the same app instance.

`cancellation_during_dsh_summarization_is_effective_and_preserves_projection` also runs
the real helper against a delayed loopback provider and verifies cancellation returns
promptly (<3 s) with unchanged projection and no compaction record.

No direct-install blocker remains for the observed public-package interface; remaining
operational prerequisites are documented above (Node, installed packages/version, and
explicit package root or environment discovery).
