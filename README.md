# Ann Harness

**A vendor-neutral local AI agent harness, universal OpenAI-compatible model gateway and MCP server, written in Rust.**

Ann Harness gives developers one consistent runtime for agentic work across any model provider. It ships as a terminal CLI, a native Linux desktop app, and a Model Context Protocol (MCP) server over stdio or HTTP. Swap the provider without rewriting your workflow: bring OpenAI, Anthropic-compatible gateways, OpenRouter, Together, Groq, DeepSeek, OpenCode, Sarvam, Ollama, llama.cpp, vLLM or any other OpenAI-compatible endpoint.

```
CLI / Desktop UI / MCP clients / HTTP API clients
                         |
                         v
              Ann Harness runtime
      +------------------+-------------------+
      |                  |                   |
Model gateway     Tool registry        Governance
(any OpenAI-      filesystem, shell,  permissions, approvals,
 compatible API)  web, MCP proxy,     audit log, hooks, checkpoints
                  subagents, plans
      |                  |
      v                  v
Hosted or local    Workspace + persistent sessions
model provider     + MCP connectors
```

## Why Ann Harness

- **Vendor-agnostic model gateway**: one OpenAI-compatible client for cloud APIs, self-hosted gateways and local models. No provider is privileged.
- **Universal API surface**: expose the configured model through standard `GET /v1/models` and `POST /v1/chat/completions` endpoints, and expose the tool runtime through MCP at `POST /mcp`.
- **Local-first and inspectable**: single Rust binary, JSON persistence, MCP stdio/HTTP, optional desktop UI, no hosted control plane required.
- **Agent-grade controls**: scoped approvals, read-only/plan modes, append-only audit log, trusted lifecycle hooks, filesystem checkpoints and rollback.
- **Extensible tools**: sandboxed workspace tools, web fetch/search, background jobs, subagents, projects, work board, design studio, scheduling, plugins, skills and MCP connectors.

## Core capabilities

| Area | What is included |
| --- | --- |
| Model gateway | OpenAI-compatible Chat Completions client, streaming responses, provider model discovery, automatic local Ollama discovery, optional convenience presets, arbitrary custom base URL/API key/model |
| HTTP API | `POST /mcp` JSON-RPC, `GET /health`, `GET /v1/models`, `POST /v1/chat/completions` (non-streaming) |
| MCP | stdio server, stateless streamable HTTP server, MCP client/proxy for downstream connectors, resources and tool catalog |
| Workspace tools | sandboxed `read_file`/`write_file`/`edit_file`/`list_dir`/`grep`, extended `read`/`write`/`edit`/`read_image`/`glob`/`apply_patch`, shell, background jobs, persistent terminals |
| Web | `web_fetch` with readable-text extraction, `web_search` via Brave, Tavily or DuckDuckGo HTML |
| Agent runtime | streaming chat, tool-calling loop, configurable subagents (default `harness run`), worktrees, code mode (`run_code`), multi-step workflows, cancellation and structured terminal outcomes |
| Safety | permission modes, central tool boundary, scoped one-shot approvals, audit log, fail-closed policy checks, lifecycle hooks |
| Recovery | checkpoint and rollback for files and conversations, atomic session persistence, cross-process session locking, idempotent turn finalization |
| Automation | persistent scheduled tasks with RFC 5545 recurrence, projects, kanban work items, design studio, co-work runs, goals and team tasks |
| Extensibility | local plugin manifests, plugin marketplace indexes, skills (`SKILL.md`), custom shell tools, MCP connectors, imported MCP configs |
| Compaction | built-in deterministic compactor with recoverable history, cancellation, injection-safe checkpoint framing and automatic budget enforcement |
| Desktop | native egui/eframe app with chat, trajectory, tools, skills, plugins, connectors, automation, code review, projects, work, co-work and design surfaces |

## Install and build

Requirements: Linux, Rust 2021. Desktop UI builds also need X11/Wayland/OpenGL development packages.

```bash
cargo build                         # debug build with desktop UI
cargo test                          # full test suite
cargo build --no-default-features   # headless CLI + MCP/HTTP gateway
cargo run --bin harness             # interactive CLI
cargo run --bin harness-ui          # desktop app
./scripts/install.sh                # release build + install to ~/.local
./scripts/install.sh --no-ui        # headless release build
```

`harness install` writes `~/.local/bin/harness`, `~/.local/bin/harness-ui`, a desktop launcher and app icon. `harness uninstall` removes them.

## Configure any provider

Ann Harness uses provider-neutral environment variables. Point it at any OpenAI-compatible endpoint:

```bash
export HARNESS_BASE_URL="https://your-provider.example/v1"
export HARNESS_API_KEY="your-api-key"
export HARNESS_MODEL="your-model-id"
harness run "Summarize this repository"
```

Local models need no key:

```bash
# Start Ollama first, then:
export HARNESS_BASE_URL="http://127.0.0.1:11434/v1"
export HARNESS_MODEL="qwen3.5:4b"
harness run "Explain Cargo.toml"
```

If no endpoint is configured, Harness probes common local OpenAI-compatible ports (`11434`, `11435`, `11436`) when auto-discovery is enabled. Set `harness.auto_discover_local: false` to disable probing.

Canonical `HARNESS_*` variables take precedence. Optional provider convenience variables (`OPENCODE_API_KEY`, `SARVAM_API_KEY`, `OLLAMA_HOST`, `OLLAMA_BASE_URL`) and legacy aliases remain accepted for existing deployments.

Configuration is JSON, searched in this order: `--config`, `./harness.json`, `./.harness/config.json`, `$XDG_CONFIG_HOME/ann-harness/config.json`, `~/.config/ann-harness/config.json`, followed by legacy `mcp-ide.json`, `.mcp-ide/config.json` and `mcp-ide` config paths. See `harness.example.json`.

## Universal HTTP gateway

Run the HTTP server:

```bash
harness serve-http --addr 127.0.0.1:8788
```

Endpoints:

| Method | Path | Purpose |
| --- | --- | --- |
| `GET` | `/health` | Service, version and active gateway status |
| `GET` | `/v1/models` | Models reported by the active provider (configured model included) |
| `POST` | `/v1/chat/completions` | Standard OpenAI-compatible chat completion, forwarded to the active provider; tool definitions pass through; non-streaming only |
| `POST` | `/mcp` | MCP JSON-RPC 2.0 over stateless streamable HTTP |
| `GET` | `/mcp` | Returns `405`; server-sent streams are not offered on MCP HTTP |

Example:

```bash
curl http://127.0.0.1:8788/v1/chat/completions \
  -H "Content-Type: application/json" \
  -d '{
    "model": "your-model-id",
    "messages": [{"role": "user", "content": "Reply in one sentence."}]
  }'
```

Security: the server refuses non-loopback binding without `http_token` / `HARNESS_HTTP_TOKEN`. When a token is configured, `/mcp`, `/v1/models` and `/v1/chat/completions` require `Authorization: Bearer <token>`. `/health` is open. `HARNESS_HTTP_ADDR` and `HARNESS_HTTP_TOKEN` override the config file.

## CLI

```bash
harness                              # interactive shell (default)
harness run "Explain this repo"      # one-shot prompt
harness -p "Summarize README.md"     # short prompt form
harness run --format json "hello"    # structured result object
harness run --output-format stream-json "hello"
harness run -c "follow up"           # continue recent session
harness run -s <session-id> --fork "try another angle"
harness run -f notes.txt --title "Notes" "summarize"
harness models [--json]              # provider model list
harness tools [--json]               # registered tool catalog
harness call <tool> --args '{...}'   # invoke a tool directly
harness session list|delete|export|import
harness stats [--json]
harness serve-stdio                  # MCP over stdio
harness serve-http --addr 127.0.0.1:8788
harness doctor [--json]              # environment and provider diagnostics
harness config                       # effective config, secrets redacted
harness ui                           # desktop window
```

Global flags include `--config`, `--workspace`, `-m/--model`, `-c/--continue`, `-s/--session`, `--session-id`, `-r/--resume`, `--fork/--fork-session`, `--format/--output-format default|json|stream-json`, `--permission-mode`, `--auto`, `--add-dir`, `-f/--file`, `--title`, `--max-turns`, `--system-prompt` and `--append-system-prompt`.

One-shot result objects include `type`, `subtype`, `is_error`, `result`, `session_id`, `model`, `provider`, `num_turns`, `duration_ms`, `usage`, `tool_calls`, `outcome`, `termination`, `provider_finish_reason` and `stop_reason`. Truncated, empty, interrupted, filtered, cancelled or failed provider responses are reported as incomplete and exit nonzero. Piped stdin is bounded at 4 MiB; diagnostics go to stderr in machine-readable formats.

In the interactive shell, lines beginning with `!` run shell commands; slash commands cover `/help`, `/model`, `/provider`, `/models`, `/compact`, `/context`, `/status`, `/usage`, `/permissions`, `/plan-mode`, `/sessions`, `/resume`, `/checkpoint`, `/rollback`, `/skills`, `/plugins`, `/tools`, `/tasks`, `/agents`, `/hooks`, `/doctor` and `/quit`.

## MCP integration

Use Ann Harness from any MCP client over stdio:

```json
{
  "mcpServers": {
    "ann-harness": {
      "command": ["/absolute/path/to/harness", "--workspace", "/path/to/project", "serve-stdio"]
    }
  }
}
```

Or connect over HTTP to `http://127.0.0.1:8788/mcp` with optional bearer authentication. Tools include filesystem, shell, web, gateway chat/agent, subagent orchestration, scheduling, project/work management, design, MCP connector proxying and optional Freefall desktop control. `gateway_chat` and `gateway_agent` are the canonical gateway tools; legacy tool names remain compatibility aliases.

## Governance and safety

- **Central policy boundary**: every adapter and model tool call passes through `ToolRegistry::call`. Modes: `default`, `acceptEdits`, `plan`, `readOnly`, `bypassPermissions`.
- **Approvals**: desktop `Ask Every Time` uses scoped, expiring, single-action approvals with independent validation and post-approval re-checks.
- **Audit**: JSONL events under `<data_dir>/audit.jsonl` record permission, approval, hook and tool events without argument values or secrets.
- **Hooks**: trusted lifecycle hooks for `SessionStart`, `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `ToolFailure`, `SubagentStart`, `SubagentStop`, `PreCompact`, `Stop`, `SessionEnd`.
- **Checkpoints**: bounded workspace snapshots with preview/conflict detection/atomic restore and recovery points.
- **Secrets**: provider keys come from environment or config, are redacted in diagnostics, and are isolated per provider origin at runtime.

## Sessions, skills and plugins

- Sessions persist as JSON under `<data_dir>/sessions/` with cross-process locking, monotonic revisions, atomic writes and idempotent finalization.
- Skills are discovered from `.harness/skills`, `.agents/skills`, `~/.harness/skills`, `~/.agents/skills`, custom roots and plugins. Format: `SKILL.md` or flat `.md` with YAML frontmatter (`name`, `description`, optional `whenToUse`, `metadata`, `disable-model-invocation`, `user-invocable`). Legacy skill-root aliases remain readable.
- Plugins are local directories with `plugin.json` providing tools, skills, slash commands and system-prompt guidance. Installed bundles, workspace plugins, custom directories and marketplace indexes are supported.
- MCP connectors support stdio and HTTP, persist in `<data_dir>/connectors.json`, and expose upstream tools/resources through the same tool registry and policy boundary.
- Scheduling uses RFC 5545 recurrence rules with timezone-aware `DTSTART`/`RRULE`, pause/resume/edit/run-now, conflict checks and persistent storage.

## Environment reference

| Variable | Purpose |
| --- | --- |
| `HARNESS_BASE_URL`, `HARNESS_API_KEY`, `HARNESS_MODEL` | Canonical provider-neutral gateway configuration |
| `OPENCODE_API_KEY`, `SARVAM_API_KEY` | Credentials for built-in OpenCode and Sarvam presets |
| `OLLAMA_HOST`, `OLLAMA_BASE_URL`, `OLLAMA_MODEL` | Local Ollama endpoint/model |
| `HARNESS_REASONING_EFFORT` | Optional reasoning effort field (`none` is default for local endpoints) |
| `HARNESS_VISION_CAPABLE` | Override image-input capability detection (`true`/`false`) |
| `HARNESS_CONTEXT_WINDOW`, `HARNESS_CONTEXT_BUDGET`, `HARNESS_CONTEXT_OUTPUT_RESERVE` | Explicit context capacity controls |
| `HARNESS_COMPACTION_BACKEND` | `auto` (default) or `native`; both use the built-in compactor, legacy backend names map to native |
| `HARNESS_CONFIG`, `HARNESS_WORKSPACE`, `HARNESS_DATA_DIR`, `HARNESS_HTTP_ADDR`, `HARNESS_HTTP_TOKEN` | Core runtime settings |
| `HARNESS_AGENT_BIN` | Executable used for forked subagents (default `harness`, args `run`) |
| `BRAVE_API_KEY`, `TAVILY_API_KEY` | Web search providers; falls back to DuckDuckGo HTML |
| `FREEFALL_BIN`, `FREEFALL_MCP_URL`, `FREEFALL_MCP_TOKEN`, `FREEFALL_PORT` | Optional desktop-control MCP connector |
| `HARNESS_PLAN_MODE` | Start in plan mode when `1`/`true` |

Legacy aliases accepted for compatibility include `MCP_IDE_CONFIG`, `MCP_IDE_WORKSPACE`, `MCP_IDE_DATA_DIR`, `MCP_IDE_HTTP_ADDR`, `MCP_IDE_HTTP_TOKEN`, `MCP_IDE_AGENT_BIN`, `OPENCODE_BIN` and earlier provider/compaction variable names. New deployments should use the canonical `HARNESS_*` variables.

## Repository layout

```
src/
  lib.rs                    runtime wiring
  config.rs                 config and environment overrides
  chat.rs                   streaming chat session and agent loop
  mcp/                      MCP protocol, stdio/HTTP server, client/proxy
  tools/harness.rs          vendor-neutral model gateway and agent tools
  tools/fs.rs               sandboxed workspace tools
  tools/fs_extended.rs      extended read/write/edit/image/patch tools
  tools/exec_tools.rs       bash, jobs, terminals
  tools/misc.rs             code mode, workflows, worktrees, LSP, documents
  tools/{web_tools,freefall,plan,shell}.rs
  permission.rs, approval.rs, hooks.rs, checkpoints.rs
  context.rs                context accounting and compaction
  sessions.rs               persistent sessions and session tools
  skills.rs, plugins.rs, connectors.rs, custom_tools.rs
  agent_orchestration.rs, agent_presets.rs
  projects.rs, work.rs, design.rs, cowork.rs
  scheduled_tasks.rs, rrule.rs, task_state.rs
  cli.rs, repl.rs, commands.rs, install.rs
  ui_layer.rs, ui_layer/   egui desktop application
  bin/                      harness, harness-ui, mcp-ide
docs/                       architecture, API, security, deployment and operations docs
scripts/                    install, release and verification helpers
tests/                      integration and reliability tests
assets/                     application icon
```

## Documentation

- [Architecture](docs/HIGH_LEVEL_DESIGN.md)
- [API contracts](docs/API_CONTRACTS.md)
- [Security architecture](docs/SECURITY_ARCHITECTURE.md)
- [Permission matrix](docs/PERMISSION_MATRIX.md)
- [Deployment guide](docs/DEPLOYMENT_GUIDE.md)
- [Operations runbook](docs/OPERATIONS_RUNBOOK.md)
- [Context and memory design](docs/CONTEXT_MEMORY_DESIGN.md)
- [Session persistence](docs/SESSION_PERSISTENCE_DESIGN.md)
- [Provider error handling](docs/PROVIDER_ERROR_HANDLING.md)
- [Rollback guide](docs/ROLLBACK_GUIDE.md)

## Known limitations

- Ann Harness is a coding-agent workspace, not a full source-code editor. Its offline `lsp` tool is a text index rather than a language server.
- The inbound HTTP gateway supports non-streaming Chat Completions only. Agent sessions stream from providers internally.
- Anthropic and Gemini native API shapes are not implemented directly; use an OpenAI-compatible gateway in front of them.
- Compaction uses the built-in deterministic Rust compactor; it is extractive rather than a model-generated abstractive summary and works offline.
- HTTP MCP and the gateway API are stateless and do not provide server-initiated SSE streams.
- Enterprise identity (SSO/OIDC/SAML/SCIM), tenant isolation and database-backed persistence are design targets, not shipped features.
- The scheduler runs only while a Harness process (CLI, MCP server, HTTP server or desktop app) is running.
- Freefall desktop automation requires a running Freefall installation; it is an optional connector, not a core dependency.

## License

MIT. See [LICENSE](LICENSE).
