# Baseline Audit — Harness / Ann Harness (2026-12-20)

## 1. Build and environment baseline

- Cargo package: `mcp-ide` version `0.1.0`, edition `2021`, default feature `ui` (`eframe`).
- Targets: library `mcp_ide`; binaries `harness`, `mcp-ide`, `harness-ui`; integration tests listed in `Cargo.toml`.
- Source root: `<repo>`. **Not a Git repository**, so no source commit hash is available.
- Installed baseline executable: `~/.local/bin/harness` (version `0.1.0`, SHA-256 `159dcdabc305ccd38e2e44b7d93307f03406618262ed040413cf452e7e74c528`, mode `755`). It is the pre-audit Ann Harness release and has **not** been replaced.
- Candidate executable: `target/release/harness` built from source. It is not installed or published.
- Runtime dependencies: Linux desktop stack for UI (`eframe`/egui, X11/Wayland/GL), local OpenAI-compatible model endpoint (Ollama) or configured provider, optional `git`, optional Freefall MCP server, optional OpenCode-compatible agent binary. Audio capture/playback binaries exist on the host (`arecord`, `aplay`, `pw-record`, `pw-play`) but no local STT/TTS engine (`whisper`, `vosk`, `espeak`, `piper`) is installed.
- Persistence: JSON files under `<data_dir>`; no SQL database or migration framework is currently used.

## 2. Historical audit inputs vs. reproduced baseline

The prompt supplied historical results (CLI 6/16 passed, 10 failed, 7 distinct defects; desktop 16/20 passed, 3 failed, 1 partial). The earlier audit's named Python scripts/results files were not present in the workspace. The baseline was therefore reproduced from source inspection plus the existing Rust suite and new disposable fixtures.

At the start of this phase, the existing suite passed 134 tests (before the new UI approval, cancellation, extended-hook and session-usage tests). Source inspection confirmed BUG-01..07 and GAP-01/02 fixes from the prior phase were present, while UI-01..04 still had gaps:

- **UI-01 (confirmed):** UI permission labels were wired to `ToolRegistry` in the prior phase, but there was no deterministic pure mapping test and no approval layer; "Read Only" mapping needed explicit regression coverage.
- **UI-02 (confirmed):** `Ask Every Time` mapped to `PermissionMode::Default`, and `Default` executed `Mutate` tools immediately with no approval prompt or approval validation.
- **UI-03 (confirmed):** the Environment card Retry handler in `src/ui_layer/chat.rs` called `app.reconnect_freefall(ctx)` and registered Freefall tools instead of refreshing Git/review status.
- **UI-04 (confirmed):** `ChatSession` checked cancellation only between completed model steps; `DeepSeekHarness::chat_stream` did not accept a cancellation token, late stream deltas could still reach the UI, cancelled turns retained partial conversation state, and UI events had no turn identity to reject stale updates.
- **Additional investigations:** usage counters reset on reopening sessions; hooks only had four event types; file rollback and lifecycle hooks existed from the prior phase; duplicate registration is prevented at the name-map level but repeated connector/Freefall refreshes still overwrite existing names.

## 3. Current high-level architecture

```
harness / mcp-ide / harness-ui binaries
  └── src/cli.rs, src/bin/*.rs
      └── AppRuntime::build (src/lib.rs)
          ├── Workspace + ToolRegistry + HookManager + ApprovalHandler
          ├── provider/client (src/tools/harness.rs)
          ├── SessionStore, CheckpointStore, scheduler, plugins, skills,
          │   connectors, agent manager/presets, project/work/design/cowork stores
          ├── MCP server (stdio/http) and resources
          └── adapters
              ├── REPL / one-shot CLI (src/repl.rs)
              ├── MCP gateway (src/mcp/server.rs, src/mcp/http.rs)
              └── Desktop egui UI (src/ui_layer*.rs)
```

Logical responsibilities are kept in-process. Distributed services are optional and not currently required for local deployment.

## 4. Low-level module inventory

| Module | Responsibility | Shared by |
|---|---|---|
| `src/permission.rs` | Typed permission modes, conflict resolution, tool effect classification, UI mode mapping, denial reasons | Registry, CLI, REPL, UI |
| `src/tools/mod.rs` | Tool trait/registry, enable/disable persistence, central permission + approval + hook boundary, audit sink | All adapters, models, schedulers, MCP |
| `src/approval.rs` | Scoped/expiring approval requests and independent decision validation | Registry, desktop UI |
| `src/checkpoints.rs` | Bounded binary-safe snapshots, restore planning/conflicts, staged restore, journals | REPL, sessions |
| `src/hooks.rs` | Trusted lifecycle hook config/discovery, trust persistence, bounded command execution | Registry, REPL |
| `src/chat.rs` | Streaming chat session, tool loop, token accounting, compaction, cancellation state | REPL, CLI one-shot, UI, co-work, agents |
| `src/tools/harness.rs` | Provider resolution, OpenAI-compatible streaming client, agent loop result types | Chat, tools, CLI, UI |
| `src/sessions.rs` | Persisted session/workspace records, message/event storage, conversation replacement, usage persistence | CLI, REPL, UI, tools |
| `src/repl.rs` | Interactive shell, slash commands, one-shot output formats, option preflight, shell escape | CLI, tests |
| `src/cli.rs` | Clap CLI, startup validation, stdin composition, subcommand dispatch, exit propagation | `harness` binary |
| `src/mcp/*` | JSON-RPC protocol, stdio server, HTTP server, MCP client/proxy | MCP clients, connectors, Freefall |
| `src/tools/*` | Filesystem, shell, execution, web, plan, misc/DSH, Freefall tools | Registry |
| `src/ui_layer*.rs` | egui desktop app, chat, sidebar, pages, settings, modals, preview/policy wiring | `harness-ui`, `harness ui` |
| `src/projects.rs`, `work.rs`, `design.rs`, `cowork.rs`, `agent_presets.rs`, `custom_tools.rs`, `connectors.rs`, `plugins.rs`, `skills.rs`, `scheduled_tasks.rs`, `task_state.rs` | Persistent management surfaces and tools | CLI, MCP, UI |

## 5. Dependency graph (product-level)

```
CLI/UI/MCP -> REPL / ChatSession / direct Tool call
                   |            |
                   v            v
            ToolRegistry <--- permission + approval + hooks
                   |
                   +--> core fs/shell/exec/web tools
                   +--> MCP proxy/connector/Freefall tools
                   +--> agent scheduler/plugin/custom tools
                   +--> management stores (JSON under data_dir)
ToolRegistry -> audit.jsonl
ChatSession -> DeepSeekHarness (HTTP loopback or remote provider)
REPL/UI -> SessionStore / CheckpointStore / HookManager
```

## 6. Required analysis summary

- **State ownership:** `AppRuntime` owns `Arc` handles to shared registries/stores; `ChatSession` is guarded by a `tokio::sync::Mutex` in the desktop UI; REPL owns a single-threaded mutable session. Session records are persisted through `SessionStore` lock-protected maps.
- **Concurrency:** Tokio tasks run UI background work, co-work, agent forks and provider calls. `ToolRegistry` uses `RwLock` for tools/mode/approval/hooks. Cancellation now uses `Arc<AtomicBool>` propagated into streaming and between tool calls; tool calls already running are not preempted mid-syscall.
- **Permission boundaries:** Restricted modes are denied in `ToolRegistry::call`; UI preferences cannot widen restricted startup modes; `AskEveryTime` now routes governed actions through scoped, expiring approvals when the UI handler is installed, then revalidates policy before execution.
- **Failure propagation:** Tool failures become `CallToolResult::is_error`; prompt errors produce typed terminal JSON and nonzero CLI exit codes; UI renders explicit error/terminal states. Provider stream cancellation returns `Ok(None)` and rolls back the partial turn.
- **Memory/resources:** snapshots are bounded (2000 files, 2 MiB/file, 32 MiB total); hook output is capped at 64 KiB; provider tool output is truncated; task spawning remains largely unbounded by global semaphores (residual risk).
- **Technical debt / bottlenecks:** JSON stores are rewritten under process-local locks without cross-process locking; `src/repl.rs` and UI pages are large modules; provider streaming holds a session mutex; no global backpressure/queue limits; no SQLite/Postgres layer; no voice engine; no SSO/SCIM/enterprise auth service.
- **Compatibility risks:** invalid persisted `permission_mode` now fails startup (intentional fail-closed); new hook configuration is inert until trusted; session JSON gained an optional `usage` field with serde defaults, preserving older files; no destructive migration was performed.

## 7. Baseline accepted tests and gaps

- Existing suite before this phase: 134 passing tests; builds and clippy previously clean of errors.
- Confirmed baseline defects for this phase: UI-01 policy verification gap, UI-02 missing approval enforcement, UI-03 wrong Retry callback, UI-04 cancellation/stale-event gaps.
- Blocked/unverified baseline items: interactive desktop click-through, real STT/TTS/microphone hardware, real cloud providers, distributed/enterprise services, load/soak/performance targets.
