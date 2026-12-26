# Ann Harness

**Ann Harness** is a local Linux CLI + desktop MCP IDE app in Rust. It gives you a Claude-Code / OpenCode style **streaming coding-agent chat** that can use every tool it ships with, a native desktop window (`harness-ui` / `harness ui`), and an MCP server (stdio + streamable HTTP) for any MCP client. (The `mcp-ide` binary name is kept as an alias.)

It exposes one MCP server that combines:

| Area | Tools |
| --- | --- |
| Workspace filesystem (sandboxed to the workspace root) | `read_file`, `write_file`, `edit_file`, `list_dir`, `grep` |
| DeepSeek Harness filesystem | `read`, `write`, `edit`, `read_image`, `glob`, `apply_patch`, `str_replace_editor` |
| Shell, jobs & terminals | `run_command`; `bash` + `job_list` / `job_output` / `job_kill`; `terminal_open` / `terminal_send` / `terminal_read` / `terminal_close` / `terminal_signal` / `terminal_list` |
| Web | `web_fetch` (HTML → readable text), `web_search` (Brave / Tavily / DuckDuckGo HTML) |
| DeepSeek Harness | `deepseek_chat`, `deepseek_agent` — OpenAI-compatible model client (DeepSeek cloud, local Ollama, or any compatible endpoint) with a tool-calling agent loop |
| Skills (DeepSeek Harness parity) | `skill` (loads `<skill_content>`), `skills_list`; `SKILL.md` bundles + flat `.md` files with frontmatter, priority ranks and model catalog injection |
| Plugins (local marketplace) | `plugin_manager` (`list_plugins`, `list_bundles`, `set_plugin`, `set_bundle`, `install_bundle`, `remove_bundle`, …), `plugin_market` (`list_indexes`, `list_plugins`, `list_versions`); plugins contribute tools, skills, slash commands and system-prompt instructions |
| Task state & collaboration | `todo_write`, `ask_user_question`, `exit_plan_mode`, `present`; `create_goal` / `get_goal` / `update_goal`; `team_task_create` / `team_task_get` / `team_task_list` / `team_task_update` |
| Subagents | `agent_fork`, `agent_status`, `agent_list`, `agent_wait`, `agent_cancel` (OpenCode CLI, optional git worktree); DSH control aliases `subagent`, `list_agents`, `interrupt_agent`, `send_message`, `wait_agent`, `list_subagent_models` |
| Sessions | `list_session`, `list_workspace`, `session_search`, `session_trace`, `session_event_read`, `session_event_search`, `session_event_trace`, `session_send_message`; chat history persisted under `<data_dir>/sessions/` |
| Code & orchestration | `run_code` (TypeScript/JavaScript with `tools.*` bridge), `workflow`, `ralph`, `enter_worktree` / `exit_worktree`, `lsp` (offline symbol index), `load_workspace_dependencies`, `cordis_inspect` |
| Documents | `document_convert`, `document_recalculate`, `document_render` (LibreOffice + poppler) |
| MCP resources | `list_mcp_resources`, `list_mcp_resource_templates`, `read_mcp_resource` (proxies Freefall and other downstream MCP servers) |
| Freefall desktop control | proxied `freefall_*` tools (`freefall_observe`, `freefall_run_task`, `freefall_task_status`, `freefall_tasks`, `freefall_act`, `freefall_point`, `freefall_decide`, `freefall_stop`, `freefall_set_mode`) + `freefall_status` |
| Scheduled tasks | `schedule_create` (RFC 5545 `rrule` + `title`/`prompt`/`target`, or legacy `every_secs`/`daily_at`), `schedule_edit` (update/pause/resume/delete with `expectedUpdatedAt` conflict checks), `schedule_view`, `schedule_list`, `schedule_delete`, `schedule_toggle`, `schedule_run_now` (persisted to disk) |
| IDE commands | `open_code_plan`, `code_plan_get`, `code_plan_list` |
| Projects | `project_manager` (create/update/delete projects, instructions, knowledge files, attach sessions, read context); persisted in `projects.json` |
| Work | `work_manager` (kanban work items: backlog / in_progress / review / done, priorities, project/preset/model links, co-work runs); persisted in `work.json` |
| Design Studio | `design_manager` (create/generate/update/delete designs, editable HTML source, previews under `.ann/designs/<id>/index.html`); persisted in `designs.json` |
| Co-work | `cowork_manager` (autonomous agent runs, app blueprints, step timeline, deliverables); persisted in `cowork.json` |

The desktop UI (egui/eframe, **default feature**) is **Ann Harness** (window title "Ann Harness", sidebar `ANN HARNESS` wordmark with a custom-painted geometric A + laptop + orange connector mark; the app icon is `assets/harness.svg`). A 276px sidebar contains New Session, navigation (**Co-work**, **Projects**, **Work**, **Design**, **Plugins**, **Automation tasks**, **Code review**, **More**), workspaces and persisted sessions; a hero **Into the Unknown** draft screen with workspace/mode selectors and the composer; a chat view with a **Chat / Trajectory** switch, streamed replies, visible tool calls with arguments and outputs, an Environment card with Freefall status/retry, todos/goals above the transcript and a usage/step status strip. **Co-work** is a dedicated tab where autonomous agents work alongside you across every app blueprint (Chat, Code, Projects, Work, Design, Automation, Research, Connectors) with app/model/project/work selectors, starter prompts, live tool-step timelines, cancellation, persisted runs and "Open chat" links. **Projects** manages custom instructions, knowledge files and project-scoped chats; **Work** is a four-column kanban board with priorities, presets/models, project links and a Co-work launcher; **Design Studio** generates landing pages, dashboards, mobile flows, pricing, slides and components with style/accent controls, a native visual preview, editable HTML/CSS, browser preview and co-work refinement. **Plugins**, **Automation tasks**, **Code review**, **Tools**, **Skills**, **Subagents** and **Settings** provide the management surfaces described below. The `open_code_plan` hotkey (default `Ctrl+Alt+P`) works from any tab, and `ask_user_question` prompts appear in a modal window. Set `HARNESS_UI_PROMPT` to send an initial message when the window opens (and `HARNESS_UI_COWORK_PROMPT` / `HARNESS_UI_COWORK_APP` to auto-start a co-work run); `HARNESS_UI_PREVIEW` (e.g. `plugins,dark`, `settings`, `chat`, `cowork`, `projects`, `work`, `design`) opens specific states for screenshots.

## Build, run & install as a Linux app

```bash
cargo build                         # debug build with the desktop UI (harness, harness-ui, mcp-ide)
cargo test                          # unit + integration tests
cargo run                           # interactive Harness CLI shell
cargo run --bin harness-ui          # desktop app window
cargo run -- install                # install ~/.local/bin/harness + harness-ui + app launcher + icon
./scripts/install.sh                # release build (with UI) + install as a graphical desktop app
./scripts/install.sh --no-ui        # headless release build (CLI + MCP gateway only)
./scripts/install.sh --terminal     # force the launcher to open the CLI in a terminal
cargo build --no-default-features   # headless build (no X11/Wayland/GL dev packages needed)
```

`harness install` writes:

- `~/.local/bin/harness` — the CLI / MCP gateway executable
- `~/.local/bin/harness-ui` — standalone desktop app launcher (UI builds); it starts the Ann Harness window directly
- `~/.local/share/applications/harness.desktop` — launcher named **Ann Harness** (Development/IDE). With the UI feature it runs `harness ui` as a graphical window (`Terminal=false`); use `harness install --terminal` to force the terminal launcher. Headless builds always use the terminal launcher.
- `~/.local/share/icons/hicolor/scalable/apps/harness.svg` — app icon

Pass `--bin-dir/--desktop-dir/--icon-dir` to install elsewhere. `harness uninstall` removes all installed files.

## Chat like a coding agent (CLI and UI)

Plain text typed in `harness` (or in the UI **Chat** tab) goes to a stateful, streaming coding-agent session:

- The model sees the registered MCP tools (filesystem, shell, web, Freefall, subagents, plans, schedules) and calls them itself. Cloud models get the full catalog; for local models (Ollama and other localhost endpoints) the tool definitions are trimmed to a core set plus tools relevant to the request so the prompt fits modest context windows, while any omitted tool stays callable from `run_code` via `await tools.call(name, args)`.
- Assistant text streams token by token; each tool call is shown with its arguments and a ✓/✗ result preview.
- The conversation (including tool calls and tool results) is kept for follow-up turns; failed turns roll back cleanly.
- No API key is needed when a local Ollama server is running. On first use Harness probes `OLLAMA_HOST`/`OLLAMA_BASE_URL`, `harness.local_urls`, and `127.0.0.1:11434/11435/11436` (`/v1`), picks a coding-capable model (for example `qwen3.5:4b`), and sends `reasoning_effort: "none"` to local endpoints so thinking models answer promptly and can call tools.
- With `DEEPSEEK_API_KEY` set, it uses DeepSeek cloud (`deepseek-chat`) unless another endpoint is configured.
- **Model presets bucket**: CLI `--local-model` / `--model-preset` and desktop **Settings → Models → Model presets** share one bucket of complete provider presets. Every model reported by `opencode models` is available, grouped by provider in the desktop selector: **OpenCode Go** (34 models), **OpenCode** (9 free models), **Sarvam AI** (9 models), and local **Ollama** (`qwen`, `gemma`, `phi`, `qwen3:0.6b`). The legacy `deepseek-flash` (**DeepSeek V4.1 Flash 1214**) and `deepseek-flash-fast` (**DeepSeek V4.1 Flash 1214 Fast**) presets remain alongside the full catalog. OpenCode Go and OpenCode presets use `https://opencode.ai/inference/go/openai/v1` and `https://opencode.ai/inference/openai/v1` with `OPENCODE_API_KEY` or the saved `harness.opencode_api_key` credential; Sarvam presets use `https://api.sarvam.ai/v2` with `SARVAM_API_KEY` or `harness.sarvam_api_key`. Harness never launches the OpenCode CLI to resolve credentials and sends a stable `x-opencode-session` header per conversation.

Both the REPL and the desktop UI **Chat** composer accept the Claude Code and OpenCode slash-command style. In `harness-ui`, typing `/` opens a command palette (arrow keys navigate, Tab/Enter completes or runs, Esc closes) listing built-in commands, user-invocable skills and enabled plugin commands. Built-ins are handled locally without contacting the model: `/help`, `/clear` (`/new`), `/compact`, `/model [name]`, `/models`, `/context`, `/status`, `/usage`, `/permissions [mode]`, `/plan-mode [on|off]`, `/plan [topic]`, `/plans`, `/skills`, `/skill <name> [prompt]`, `/plugins`, `/tools`, `/theme [light|dark|system]`, `/settings`, `/sessions`, `/resume <id|title>`, `/stop`, `/design`, `/workspace` and `/export`. User-invocable skills can be invoked directly as `/<skill-name>` (or via `/skill <name>`, which also appears in the `/skill ` palette), and `/<plugin-command> [args]` expands enabled plugin prompts before the turn is sent. Unknown slash commands show a suggestion instead of being sent to the model. The REPL retains the full Claude Code / OpenCode alias set plus Harness-specific commands for MCP tools, Freefall, skills, plugins, agents and plans. Lines starting with `!` run a shell command directly; bare `help`, `exit`, `quit` work too.

```
Chat, models & configuration:
  <message>                      chat with the coding agent (it can call all tools)
  !<shell command>               run a shell command directly in the workspace
  /model [name|default|local]    show or switch the model (e.g. /model qwen3.5:4b, /model ollama/qwen3.5:4b, /model opus)
  /models                        list models from the active provider
  /provider [local|ollama|deepseek|base_url] [model]   show or change the endpoint
  /connect [provider|url], /login [key], /logout       provider info; per-process API key
  /config [show|get <key>|set <k> <v>]                 inspect/update runtime configuration
  /effort [low|medium|high|auto] reasoning effort
  /fast, /thinking [on|off], /output-style [style], /system [prompt]
  /clear, /new, /reset           start a new conversation (and a new persisted session)
  /compact [instructions]        summarize and compress the conversation history
  /context                       message/token/context details
  /usage, /cost, /stats          token usage, billing notes and session statistics

Sessions & sharing:
  /sessions, /resume [id], /session [id]   list or load persisted sessions
  /rename <title>, /fork         rename or fork the current session
  /undo [n], /rewind [n], /redo  rewind or restore conversation steps (conversation-only)
  /checkpoint [label]            snapshot workspace files + conversation for rollback
  /rollback [id] [--files|--conversation|--all] [--preview] [--force]
                                 preview/restore a checkpoint; default is files-only and conflicts block unless --force
  /export [file|--json|-]        export the transcript (Markdown or JSON; `-` = stdout)
  /share [file], /unshare        save/remove a local shareable transcript bundle
  /copy [n], /timeline [limit], /status, /statusline

Project & memory:
  /init                          create AGENTS.md with project instructions
  /memory [show|reload|add <text>|edit|path]   inspect/update AGENTS.md / CLAUDE.md memory
  /add-dir <path>                grant file access to another directory
  /sandbox, /editor, /vim [on|off], /terminal-setup

Coding workflow:
  /plan-mode [on|off]            show or toggle plan mode (exit_plan_mode is gated by it)
  /plan [topic]                  run open_code_plan (create a new structured plan)
  /plans                         list saved plans
  /goal [objective], /goals      show or create the active persistent goal
  /loop [interval] <prompt>      schedule a recurring prompt (e.g. /loop 5m check the build)
  /worktree [name [from]|exit]   enter a git worktree (or leave the current one)
  /review [target], /security-review [target], /pr-comments [PR]
  /todos                         show the current todo list
  /bashes, /jobs                 list background shell jobs (`!`/bash tool)
  /stop                          stop message (turns run synchronously in this shell)
  /btw <question>                side question with no tools or history (alias of /chat)
  /speak                         print the last assistant response for TTS/screen readers

Automation, agents & tools:
  /tasks                         list scheduled tasks
  /task run|del|on|off <id>      control a scheduled task
  /agent <prompt>, /agent plan|build, /agents          fork a subagent / switch mode / list runs
  /tools                         list registered MCP tools
  /call <tool> [json-args]       call a tool, e.g. /call read_file {"path":"Cargo.toml"}
  /mcp [tools], /hooks [trust|untrust|reload], /ide, /freefall [connect]
  /skills, /skill <name>         list/load DeepSeek Harness skills
  /plugins, /plugin on|off <name>|install <path|url>|remove <name>|list
  /<plugin-command> [args]       run a slash command contributed by an enabled plugin

Appearance, compatibility & diagnostics:
  /theme, /themes [light|dark|system], /details [on|off]   desktop UI prefs in ui.json
  /remote-control, /voice, /chrome, /www, /mobile, /teleport
  /bug [description], /feedback  write a local bug report with diagnostics
  /release-notes, /version, /upgrade, /privacy-settings
  /install-github-app, /output-style, /doctor, /workspace
  /help [command] (also /?, `help`), /quit, /exit, /q
```

The UI chat provides the same experience: a transcript with streamed replies and tool calls, a model selector fed from the provider's model list, permission mode selector, workspace selector, New Session draft and persisted sessions in the sidebar, Trajectory view, and Enter-to-send / Shift+Enter for a newline. The window title is **Ann Harness**. Explicit `/skill-name` mentions in a message inject that skill's `<skill_content>` before the text is sent, and the skill catalog plus enabled plugin instructions are appended to the model's system prompt on every request. UI preferences live in `<data_dir>/ui.json`.

Ask Every Time permission mode renders a native approval card for each governed action with the exact tool, effect, mode, single-action scope, expiry countdown and arguments. **Approve once** / **Deny** decisions are one-shot; timeout, Escape, cancel, application close, or forged/expired decisions fail closed, and the execution engine revalidates the current policy before running the tool. Cancelling a running reply propagates cancellation into the streaming provider request and between tool calls, rejects stale or post-cancel events, rolls back the partial turn, and renders exactly one terminal state. Environment/Git **Retry** refreshes repository status and does not trigger Freefall registration; Freefall reconnection remains an explicit Plugins/Settings action.

### Desktop surfaces, management tools and sync

The desktop app is branded **Ann Harness** (window title "Ann Harness", sidebar ANN + HARNESS badge with the custom geometric A/laptop/connector logo). Every management surface writes the same state files the CLI, MCP server and agents use, so UI edits, CLI commands and agent tool calls stay in sync:

- **Co-work tab**: autonomous runs use a fresh tool-calling agent loop with the selected app blueprint's instructions, preset role prompt, project context and work-item context (up to 24 steps). Each run gets its own chat session, live tool-start/tool-end steps persisted in `cowork.json`, a deliverable summary and an **Open chat** action; running runs can be cancelled between steps. `cowork_manager` exposes the same runs/app catalog to agents and CLI.
- **Projects tab**: create/edit/delete projects, pin them, write custom instructions, add or remove knowledge files, start a project-scoped chat (instructions and files injected, session auto-attached) and open/detach project chats. Shared with `project_manager` and `projects.json`.
- **Work tab**: four-column work board (Backlog / In progress / Review / Done) with status/priority filters, search, create/edit forms (project, agent preset, model, notes), quick advance, delete and a **Co-work** button that prefills the Co-work tab for that item. Shared with `work_manager` and `work.json`.
- **Design Studio tab**: a specialized Claude-Design-style workspace with title/brief/kind (landing, dashboard, mobile, pricing, slide, component), style (minimal, editorial, bold, glass, dark) and accent color; offline HTML/CSS generation, native painted visual preview, editable HTML/notes, Save & regenerate, Open in browser, Copy HTML, delete and Refine with co-work agent. Designs persist in `designs.json` with previews at `.ann/designs/<id>/index.html` and are managed by `design_manager`.
- **Plugins → Installed**: built-in plugin settings for **Subagent**, **Web search and fetch**, **Agent loop** and **Shell** now have working enable/disable switches; an **Experimental plugins** section toggles **Git worktrees**, **Goals, teams & todos**, **Automation & code plans** and **LSP & documents**. Toggling a group enables/disables its tools in the shared registry (`<data_dir>/tools.json`).
- **Plugins → Connectors**: **Add MCP** (stdio command or HTTP URL), **Import MCP server** (Claude Desktop `mcpServers`, OpenCode `mcp` local/remote, or Harness connectors JSON) and **Custom MCP** (preset templates for GitHub, Filesystem, Fetch, Playwright, PostgreSQL, Memory, Slack and a custom HTTP endpoint). Connectors persist in `<data_dir>/connectors.json`, connect immediately, expose upstream tools through the registry/resource hub, and are visible from `/mcp` and the `mcp_connector` tool.
- **Plugins → Discover**: curated built-in plugin catalog (Subagent Pack, Research Toolkit, Loop & Ralph, Shell Utilities, Git Worktrees, Code Review Suite, Planner Suite, Data Wrangler, Docs Writer, Incident Responder, Onboarding Guide) with one-click Install/Remove, plus an **Add marketplace index** field persisted to the config file.
- **Automation tasks**: workflow templates for **Weekly review**, **Daily brief**, **Issue scan**, **Lockfile capability check**, **Topic & paper research**, **Benchmark demo cleanup**, **Weather**, **Travel** and **Weekly workout**, each running as a scheduled chat prompt. Task cards support pause/resume, Run now, Delete and show the delivery target/last output. The **New task** popover composes title, detailed prompt, schedule (every N minutes / daily HH:MM UTC / weekly days + time), delivery target (new chat / this chat / every run) and optional model.
- **Code review**: review settings (model, depth Quick/Standard/Deep, security focus), live git changed-files/diff summary, **Run code review**, **Security review**, **Send prompt to subagent**, plus code plans and the existing plan hotkey.
- **Tools**: inline enable/disable switches for every registered tool (persisted in `<data_dir>/tools.json`), add/edit/delete custom plug-and-play shell tools (`<data_dir>/custom_tools.json`, also managed by `custom_tool_manager`), and an agent-orchestration strip for preset/model selection, “Apply preset to chat” and multi-model roster info.
- **Skills**: enable/disable switches, **Add skill**, edit and delete for workspace skills (`<project>/.harness/skills/<name>/SKILL.md`, state in `<data_dir>/skills.json`); disabled skills are hidden from the catalog, `/invocations` and `load_skill`.
- **Subagents**: named agent preset and per-fork model selectors plus multi-model roster count; Cancel now uses a painted X icon. Presets are persisted in `<data_dir>/agent_presets.json` and managed by the `agent_preset` tool.
- **Sidebar apps (personalized pages)**: asking Chat to create a todo list, checklist, tracker, notes page or UI visualization can call `sidebar_app_manager` to add a persistent app directly under **Apps** in the left sidebar. Native `checklist` apps support add/toggle/delete/filter/clear with data saved in `sidebar_apps.json`; `html` apps save a self-contained HTML/JS page under `.ann/sidebar-apps/<id>/index.html` and open from the sidebar page in the browser without a temporary HTTP server. Apps can also be listed/managed through the MCP tool and persist across restarts.
- **Settings**: General adds a language selector (saved in `ui.json`), **Open configuration file** / **Copy path** actions, and chat preferences; Models has the shared **Model presets** bucket (local Ollama + OpenCode Go DeepSeek V4.1 Flash 1214 / Fast), editable provider Base URL + API key (Apply & save config), active model list, per-model multi-model roster switches and an **Add model** field; Agent presets provides full create/edit/delete/use CRUD (name, description, model override, OpenCode agent, permission, system prompt); Remote connection can generate/copy a bearer token, start/stop the streamable-HTTP MCP server in-process, copy endpoint/pairing details and shows co-work/share guidance. Configuration edits are saved to the same JSON config (`Config::save`).
- **Chat composer**: while a turn is running, the send button becomes a painted stop/cancel control that requests cancellation; the model label shows the active model without the old “High” suffix.
- CLI `/mcp` lists configured connectors with transport/status; `/tools` and `/skills` report disabled counts. `harness config`, `mcp_connector`, `custom_tool_manager` and `agent_preset` share the same persisted state.

Sessions are persisted as JSON under `<data_dir>/sessions/`; the CLI and UI reuse the latest session for the workspace and record messages, tool calls, errors and cumulative provider-reported token usage (`usage` field; older files default to zero). Reopening/resuming a session restores token/request/turn counters for `/usage`, `/stats` and one-shot result metadata; new and forked sessions reset usage. Cancelled/failed desktop turns roll back partial conversation state and persist only terminal events. Inspect/query sessions with `/sessions` or the `session_*` tools.

Session persistence is safe across concurrent processes: each session uses advisory cross-process locking for short transactions (never held across model inference), monotonic `revision` numbers, UUID message/event IDs, operation IDs, a durable user-turn reservation before provider execution and idempotent finalize/abort merging. Concurrent writers merge append-only turns onto the latest committed revision; duplicate operation IDs, stale reservations invalidated by rollback/replacement, or persistence failures are rejected explicitly. Session files are committed via unique hidden temp files with `fsync` + atomic rename + read-back verification, legacy records without IDs/revision are normalized on read/next write, orphan temp files are ignored after crashes, and `session export`/fork read consistent committed snapshots.

## CLI subcommands

```bash
harness                             # interactive CLI shell (alias: harness repl)
harness run "Explain this repo"     # one-shot prompt (OpenCode `run` format)
harness -p "Summarize README.md"    # one-shot prompt (Claude Code `-p` format)
harness run -m qwen3.5:4b --format json "hello"        # JSON result object
harness --local-model deepseek-flash -p "hello"        # OpenCode DeepSeek V4.1 Flash 1214
harness --local-model "opencode deepseek v4.1 flash 1214 fast" -p "hello"  # ... 1214 Fast
harness -p "hello" --output-format stream-json         # NDJSON stream events
harness run -c "follow up"          # continue the most recent session
harness run -s <session-id> --fork "try another angle" # resume/fork a session
harness run -f notes.txt --title "Notes" "summarize"   # attach files, title the session
harness models [--json]             # list provider models (OpenCode `models` format)
harness stats [--json]              # usage statistics across sessions (OpenCode `stats`)
harness session list [--json] [--limit N]
harness session delete <id>
harness session export <id> [-o file.json]             # export full SessionRecord JSON
harness session import <file.json>                     # import into this data dir
harness-ui [--workspace DIR]        # launch the desktop app directly (UI builds)
harness install [--terminal]        # install binaries + .desktop launcher + icon in ~/.local
harness uninstall                   # remove them
harness serve-stdio                 # MCP stdio server (for OpenCode / other MCP clients)
harness serve-http --addr 127.0.0.1:8788   # streamable HTTP: POST /mcp, GET /health
harness tools [--json]              # list registered tools
harness call <tool> --args '{...}'  # call a tool directly
harness open-code-plan "Add OAuth login" --print
harness hotkeys
harness doctor [--json]             # check model/provider, binaries, keys, Freefall, socket, scheduler
harness config                      # effective config (secrets redacted)
harness ui                          # desktop UI window
```

Global flags (Claude Code / OpenCode compatible): `--config <path>` (or `MCP_IDE_CONFIG`), `--workspace <dir>` (or `MCP_IDE_WORKSPACE`), `-p/--prompt <text>`, `-m/--model <model>`, `-c/--continue`, `-s/--session <id>` (create if missing), `--session-id <id>`, `-r/--resume <id>`, `--fork`/`--fork-session`, `--format`/`--output-format default|json|stream-json`, `--auto`/`--dangerously-skip-permissions`, `--permission-mode <mode>`, `--agent build|plan`, `--add-dir <dir>`, `-f/--file <file>`, `--title <title>`, `--thinking`, `--max-turns <n>`, `--system-prompt <text>`, `--append-system-prompt <text>`.

One-shot `--format json` prints a Claude Code style result object (`type`, `subtype`, `is_error`, `result`, `session_id`, `model`, `provider`, `num_turns`, `duration_ms`, `usage`, `tool_calls`); `stream-json` prints NDJSON `system/init`, `stream_event` deltas/tool starts, tool results and a final `result` line. Unless `-c`, `-s` or `--resume` is given, each one-shot run starts a fresh session. `--format default` (text) prints only the final answer on stdout.

One-shot semantics:

- **Piped stdin**: in top-level `-p/--prompt` and `run` modes, non-terminal stdin is read once as bounded UTF-8 text (4 MiB max). With an explicit prompt it is appended as `<stdin>…</stdin>`; if the pipe stays open without sending anything, the prompt runs alone after 3 seconds (`HARNESS_STDIN_TIMEOUT_MS`); with no prompt it becomes the prompt. Invalid UTF-8, oversized stdin, or no prompt/stdin exits nonzero before any provider call. Stdin is never owned by MCP stdio servers, the REPL script reader or `call --args-file -`.
- **Clean stdout**: human diagnostics (fork notices, option confirmations, warnings) go to stderr in one-shot JSON/stream-json modes. Stdout contains only valid JSON / NDJSON events and exactly one terminal `result` object, including on errors.
- **Exit codes and provider termination**: incomplete turns and failures exit nonzero while preserving the structured result object. Exhausting `--max-turns` returns `subtype: "error_max_turns"` / `stop_reason: "max_steps"`, cancellation returns `error_cancelled`, input errors return `error_input`, and provider/execution errors return `error_during_execution`. Provider termination is normalized into a typed state (`completed`, `length_exceeded`, `tool_calls`, `content_filtered`, `cancelled`, `timeout`, `provider_error`, `interrupted_stream`, `unknown`): `finish_reason: "length"` exits `1` with `subtype: "error_output_truncated"`, `outcome: "output_truncated"` and preserves partial text plus raw `provider_finish_reason`; missing/unknown finish reasons and interrupted streams are incomplete; empty/whitespace/null assistant responses are retried at most once and then fail with `error_empty_response`; invalid/truncated tool arguments never execute any tool. Result JSON includes `outcome`, `termination`/`provider_termination`, `provider_finish_reason` and `stop_reason`, and all error cases set `is_error: true` and exit `1`.
- **Attachments (`-f/--file`)**: every attachment is preflighted through the workspace sandbox before the provider runs. Missing, unreadable, directory, symlink, binary (NUL), non-UTF-8, oversized (>512 KiB each / >2 MiB total) or escaping paths fail with an explicit stderr message and zero provider calls, without logging file contents. Duplicate canonical paths are included once and valid files are kept in argument order.
- **Permission flags**: `--permission-mode`, `--auto` and `--agent` are validated at startup and conflicting combinations (for example `--auto --permission-mode plan` or `--agent plan --permission-mode readOnly`) fail before dispatch. Invalid config `permission_mode` values are rejected too.

### Permissions, audit, checkpoints and lifecycle hooks

- **Central policy**: every adapter (direct `harness call`, `run`/`-p`, REPL, MCP stdio/HTTP, desktop UI, model tool loop, custom/connector tools) executes through `ToolRegistry::call`. Modes are `default`, `acceptEdits`, `plan`, `readOnly` and `bypassPermissions` (with aliases such as `auto`). Restricted modes (`plan`, `readOnly`) allow only `Read` and `Control` effects and deny `Mutate`/`Unknown` tools before any side effect; denials are returned as tool errors, the model receives the denial, and an append-only JSONL event (`permission_denied`) is written to `<data_dir>/audit.jsonl` (0600, argument values are not logged). Model mode switches update the registry directly and plan mode also gates `exit_plan_mode`; UI mode/permission/preset changes use one deterministic mapping (`effective_ui_mode`), and saved permissive UI preferences cannot widen a restricted startup mode. `/permissions <mode>` updates the same policy. Desktop UI installs an approval handler so `default` (**Ask Every Time**) requires a scoped, expiring approval for `Mutate`/`Unknown` actions; the engine independently validates the decision and rechecks mode/tool availability after approval, auditing `approval_requested`/`approval_granted`/`approval_denied`/`approval_expired`/`approval_revalidation_denied` without argument values. Non-UI callers without an approval handler retain the historical `default` auto-approve behavior for compatibility.
- **Checkpoints and rollback**: each managed agent turn creates an automatic pre-turn snapshot of bounded regular workspace files (up to 2000 files, 2 MiB/file, 32 MiB total; binary-safe, each distinct content stored once, + mode; symlinks and heavy build directories skipped) and finalizes it with a post-turn snapshot and the conversation messages. `/checkpoint [label]` creates a manual snapshot. Snapshots and conversation state are stored per session under `<data_dir>/checkpoints/<session>/` (0700 dirs / 0600 files) and survive restarts. `/rollback` defaults to **files only**; `/rollback --conversation` restores conversation only; `/rollback --all` restores both. Use `/rollback [id] --preview` first to inspect `restore`/`delete` actions and conflicts. Auto checkpoints detect manual edits made after the turn and block conflicts unless `--force`; manual checkpoints compare live files to the snapshot. Before applying files, Harness captures a recovery-point checkpoint, refuses symlinked parent paths, stages writes in the destination directory, renames atomically and journals progress as `<id>.restore.json`; an interrupted journal blocks retries until `--force`. Conversation rollback rewrites and persists the session messages. External side effects outside tracked workspace files are not reversible. `/rewind` and `/undo` remain conversation-only.
- **Lifecycle hooks**: trusted Claude Code-style hooks in `.claude/settings.json` or `.harness/settings.json` are supported for `SessionStart`, `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `ToolFailure`, `SubagentStart`, `SubagentStop`, `PreCompact`, `Stop` and `SessionEnd` (nested `hooks` arrays or flat `command` entries, regex `matcher` matched case-insensitively against tool names and Claude aliases like `Write`/`Edit`/`Bash`/`Read`, per-command timeout capped at 120s). Project hooks are **inert until trusted** per canonical workspace via `/hooks trust` (stored in `<data_dir>/hooks_trust.json`, 0600) or `HARNESS_TRUST_PROJECT_HOOKS=1`; `/hooks untrust` revokes trust and `/hooks reload` reloads config. `/hooks` prints trust state, configured sources, active commands, malformed JSON/unsupported-event diagnostics and the skip reason. Hooks receive a JSON payload on stdin with event/session/workspace/tool details and run as bounded `bash -c` commands in the workspace with `HARNESS_HOOK=1` (recursive/disabled runs skip hooks; `HARNESS_DISABLE_HOOKS=1` also disables them), capped output (64 KiB), isolated stdout/stderr, and timeouts. A `PreToolUse`/`SubagentStart` hook denies by exiting `2`, emitting `{"decision":"deny","reason":"…"}` or `{"hookSpecificOutput":{"permissionDecision":"deny","permissionDecisionReason":"…"}}`; policy and approvals run before hooks, hooks can only narrow actions and cannot broaden permissions, and denials/timeouts are audited. Nonzero hook failures are reported as warnings/audit events. `UserPromptSubmit`/`SessionStart` output is added as a context note and a denial aborts the prompt/turn; `PreCompact` denial blocks compaction; `ToolFailure` receives failed tool output; `SubagentStart`/`SubagentStop` wrap subagent tool launches; post-tool events receive a bounded response preview.

### Wiring it into an MCP client (e.g. OpenCode)

`opencode.json`:

```json
{
  "mcp": {
    "mcp-ide": {
      "type": "local",
      "command": ["/absolute/path/to/harness", "--workspace", "/path/to/project", "serve-stdio"],
      "enabled": true
    }
  }
}
```

or remote streamable HTTP: run `harness serve-http` and point the client at `http://127.0.0.1:8788/mcp` (set `http_token` / `MCP_IDE_HTTP_TOKEN` to require `Authorization: Bearer <token>`).

## Configuration

JSON file, searched in this order: `--config` → `./mcp-ide.json` → `./.mcp-ide/config.json` → `$XDG_CONFIG_HOME/mcp-ide/config.json` → `~/.config/mcp-ide/config.json`. See `mcp-ide.example.json`.

The `skills` block configures extra skill roots (`custom_dirs`, rank 300), optional home overrides (`dsh_home`, `agents_home`), a `bundled_dir` (rank 600) and `catalog_description_max_length` (default 500). The `plugins` block configures extra plugin roots (`custom_dirs`) and `market_indexes` (local paths or URLs for `plugin_market`).

Environment overrides:

| Variable | Purpose |
| --- | --- |
| `MCP_IDE_CONFIG`, `MCP_IDE_WORKSPACE`, `MCP_IDE_DATA_DIR`, `MCP_IDE_HTTP_ADDR`, `MCP_IDE_HTTP_TOKEN` | Core settings |
| `DEEPSEEK_API_KEY` (or `HARNESS_API_KEY`), `DEEPSEEK_BASE_URL` / `HARNESS_BASE_URL`, `DEEPSEEK_MODEL` / `HARNESS_MODEL` | DeepSeek / OpenAI-compatible provider |
| `OLLAMA_HOST` / `OLLAMA_BASE_URL`, `OLLAMA_MODEL`, `HARNESS_REASONING_EFFORT` | Local Ollama endpoint, default model, thinking control (`none` default for local) |
| `HARNESS_VISION_CAPABLE` (or `HARNESS_VISION`) | Override vision-model detection for `read_image` image payloads (`true`/`false`; config `harness.vision_capable` also works) |
| `OPENCODE_BIN` (or `MCP_IDE_AGENT_BIN`) | Agent executable (default `opencode`) |
| `FREEFALL_BIN`, `FREEFALL_MCP_URL`, `FREEFALL_MCP_TOKEN`, `FREEFALL_PORT` | Freefall integration |
| `FREEFALL_HOME`, `FREEFALL_PYTHON`, `FREEFALL_PYTHONPATH` | Freefall auto-discovery (AppImage extraction / bundled Python / module path) |
| `BRAVE_API_KEY`, `TAVILY_API_KEY` | Web search providers (auto-detected; falls back to DuckDuckGo HTML) |
| `DSH_HOME`, `DSH_AGENTS_HOME`, `HARNESS_PLAN_MODE` | Skill root overrides and default plan mode (`1`/`true` starts in plan mode) |

## Integration details

- **DeepSeek Harness / local models**: `deepseek_agent` and interactive chat use the same streaming tool-calling loop (`src/chat.rs`). Tools are exposed as OpenAI function schemas and executed through the same MCP registry, so the agent can read/write files, run shell commands, search the web, drive Freefall, fork subagents, schedule tasks and make code plans. `read_image` performs full PNG/JPEG/GIF/WebP structural and decoder validation with bounded memory, dimensions, animation frames, cancellation and concurrency (`src/image_validation.rs`) before sending actual `image_url` data parts to vision-capable models; unsupported/text-only models receive an explicit `MODEL_VISION_UNSUPPORTED` notice and no image bytes. Invalid image attachments and restored multimodal parts are likewise rejected/omitted before request construction; CLI `-f` supports validated image attachments. Messages queued by `session_send_message` are claimed into the next model request, acknowledged only on successful turn finalization, and preserved across cancellation/restart; see `docs/IMG_02_ROOT_CAUSE.md`, `docs/IMAGE_VALIDATION_ARCHITECTURE.md`, and `docs/FINAL_REMEDIATION_REPORT.md`. `deepseek_agent` excludes itself from the tool list to avoid recursion. `deepseek_chat` is a tool-less single reply. Set `harness.auto_discover_local: false` to disable local probing.
- **Freefall**: uses Freefall's public MCP surface (`freefall mcp` over stdio, or `freefall mcp --http 127.0.0.1:8766` with `FREEFALL_MCP_TOKEN`). On startup Harness connects as an MCP client, lists the remote `freefall_*` tools and proxies them into its registry. If `freefall` is not on `PATH`, it auto-discovers `python3 -m freefall mcp` (using `freefall.env.PYTHONPATH` / `FREEFALL_PYTHONPATH`) and a bundled Freefall AppImage tree (`squashfs-root/python/bin/python3` next to `freefall/src`, looked up in `FREEFALL_HOME`, the current directory or its parents). `freefall.env` is passed through to the MCP server, and `freefall.port` (or `FREEFALL_PORT`) is exported as `FREEFALL_PORT` so the MCP server talks to the right brain socket (`~/.freefall/control-<port>.sock`). Tool calls need the Freefall desktop client/bridge running against that brain (for example `FREEFALL_PORT=8766` and the bridge started with `FREEFALL_MCP_BRIDGE=1 freefall-linux --brain ws://127.0.0.1:8766/v1/session --mode dry-run`). If it is not running, `freefall_status` reports the error and `/freefall connect` (CLI) or the **Freefall: connect** button (UI) retries. Poll `freefall_task_status(id)` after `freefall_run_task`.

  Example `~/.config/mcp-ide/config.json` for a bundled Freefall install and a local Ollama on port 11435:

  ```json
  {
    "harness": { "local_urls": ["http://127.0.0.1:11435/v1"], "model": "qwen3.5:4b" },
    "freefall": {
      "command": "/path/to/freefall-work/squashfs-root/python/bin/python3",
      "args": ["-m", "freefall", "mcp"],
      "env": { "PYTHONPATH": "/path/to/freefall-work/freefall/src", "FREEFALL_PORT": "8766" },
      "port": 8766
    }
  }
  ```

- **DeepSeek Harness skills**: skills are instruction bundles discovered one level deep from `<project>/.harness/skills` (50), `<project>/.dsh/skills` (100), `<project>/.agents/skills` (200), configured custom dirs (300), plugin-provided skills (250), `~/.dsh/skills` (400, hidden dirs such as `.system` skipped), `~/.harness/skills` (450), `~/.agents/skills` (500) and an optional bundled root (600); the nearest ancestor containing `.git` is the project root. Two forms are supported: a directory bundle `<name>/SKILL.md` and a flat `<name>.md` file directly under a root (nested `**/SKILL.md` is intentionally not discovered). Frontmatter requires kebab-case `name` and `description`; optional keys are `whenToUse`, `metadata`, `disable-model-invocation` and `user-invocable`. Lower ranks win duplicate names. Model-invocable skills are listed in `<available_skills>` in the system prompt before the first model request; the model loads one with the `skill` tool, which returns a `<skill_content>` block, and users can invoke a skill directly by mentioning `/skill-name` in a message or via `/skill <name>` in the CLI.

  ```markdown
  ---
  name: release-checklist
  description: Verify and publish a release
  whenToUse: When the user asks to cut a release
  ---
  # Release checklist
  1. Run the test suite …
  ```

  Explicit skills with `disable-model-invocation: true` are user-only; `user-invocable: false` hides a skill from users. Relative paths inside a skill resolve against the bundle directory (`resource_base`).

- **DeepSeek Harness plugins**: plugins are local directories containing `plugin.json` discovered under `<data_dir>/plugins` (installed bundles), `.harness/plugins` / `.dsh/plugins` in the workspace, configured custom dirs, `~/.harness/plugins` and `~/.config/harness/plugins`. Enable/disable state persists in `<data_dir>/plugins.json` and changes apply immediately to tools (`ToolRegistry`), skills (rank 250 runtime skills) and prompts without restarting.

  ```json
  {
    "name": "my-plugin",
    "version": "1.0.0",
    "description": "Example local plugin",
    "author": "you",
    "keywords": ["example"],
    "system_prompt": "Extra instructions injected into model sessions.",
    "system_prompt_file": "prompt.md",
    "skills": ["skills"],
    "tools": [
      {
        "name": "my_tool",
        "description": "Run my helper",
        "input_schema": {"type": "object", "properties": {"who": {"type": "string"}}, "required": ["who"]},
        "command": "sh",
        "args": ["-c", "echo hello {{who}}"],
        "timeout_secs": 60
      }
    ],
    "commands": {
      "my-cmd": {"description": "Run my slash command", "prompt": "Do the thing for $ARGUMENTS"}
    }
  }
  ```

  Plugin tools substitute `{{arg}}` placeholders from the tool arguments into `args`, receive the full arguments JSON in `HARNESS_TOOL_ARGS`, and run in the workspace with a timeout. Plugin `skills` entries are directories scanned one level deep for `SKILL.md` (or a direct `SKILL.md`/`.md` file); plugin `commands` become `/name [args]` chat commands in the CLI and UI (`$ARGUMENTS` / `{{args}}` are replaced with the trailing text, otherwise the text is appended). `plugin_manager` also installs/removes bundles from local directories or git/https URLs and tracks version exemptions; `plugin_market` lists configured indexes, their plugins and versions.

- **Forked agents**: `agent_fork` spawns `opencode run --format json [--model] [--agent] [--worktree[=name]] [--auto] "<prompt>"` (configurable via `agents.*`). Runs are tracked in memory with concurrency limits, timeouts and process-group cancellation. For self-hosted harnesses set `agents.use_opencode_flags: false` and `agents.program`/`agents.args` to your CLI (prompt is appended as the last argument).
- **Scheduled tasks**: stored in `<data_dir>/schedules.json`. `schedule_create` accepts the DeepSeek Harness shape: `title` (≤120 chars), `prompt`, `target` (`this_session`, `new_once`, `new`) and `rrule` — one `DTSTART` line (UTC `Z` or `TZID=<IANA zone>`, e.g. `DTSTART;TZID=Asia/Singapore:20260901T080000`) plus one `RRULE` line. The RFC 5545 subset supports `FREQ=MINUTELY|HOURLY|DAILY|WEEKLY|MONTHLY|YEARLY`, `INTERVAL`, `COUNT` (≤1000), `UNTIL` (UTC `Z`), `WKST`, `BYSECOND` (one value), `BYMINUTE`, `BYHOUR`, `BYDAY` (with ordinals on MONTHLY/YEARLY), `BYMONTHDAY`, `BYYEARDAY`, `BYWEEKNO`, `BYMONTH` and `BYSETPOS` (≤31 values); no `SECONDLY`; MINUTELY/HOURLY reject BY parts. `TZID` rules keep local wall-clock time across DST (nonexistent local times skipped, repeated ones fire once at the earlier instant). Results include `scheduledAt` (UTC) and `scheduledAtLocal`; `schedule_edit` updates any of `title`/`prompt`/`rrule`/`target`/`active` or deletes a task, with `expectedUpdatedAt` returning `schedule_conflict` on concurrent edits (paused tasks resume only if a future occurrence exists); `schedule_view` returns one task. Legacy interval tasks with `every_secs` or `daily_at` (`HH:MM` UTC) and a `tool`/`prompt` action remain supported. Tasks fire only while a `harness` process (interactive CLI, stdio server, HTTP server or UI) is running.

- **Task state, goals, team board & sessions**: `todo_write` stores the current todo list (shown above the UI chat and via `/todos`), `ask_user_question` forwards multiple-choice questions to the CLI prompt or the UI modal window (and reports `skipped: true` when no handler is attached), `exit_plan_mode` is gated by plan mode (`HARNESS_PLAN_MODE` or `/plan-mode on`) and saves approved plans under `.harness/plans/`, and `present` records up to 4 deliverable files. Goals persist in `<data_dir>/goals.json` and team tasks in `<data_dir>/team_tasks.json` with revision compare-and-set and dependency-cycle checks. Sessions persist under `<data_dir>/sessions/` and back the `session_*` query/send tools.

- **Additional DSH tools**: `run_code` executes TypeScript/JavaScript with Node (`--experimental-strip-types`) and an RPC bridge to the tool registry (`tools.<name>(args)`, `tools.call`, `tools.raw`, `inspect`); `workflow` runs a JS orchestration script with `agent()`/`parallel()`/`pipeline()`/`phase()`/`log()`; `ralph` runs fresh `agent_fork` rounds until `<promise>COMPLETE</promise>` or the round limit; `enter_worktree`/`exit_worktree` manage git worktrees under `<data_dir>/worktrees/`; `lsp` answers goToDefinition/findReferences/goToImplementation/hover from an offline text index; `load_workspace_dependencies` reports python/node/pnpm/npm/git and manifests; `document_convert`/`document_recalculate`/`document_render` use LibreOffice (`soffice`) and poppler (`pdftoppm`) with artifacts under `<data_dir>/artifacts`; `cordis_inspect` exposes read-only host providers (`harness.tools`, `harness.skills`); and `list_mcp_resources`/`list_mcp_resource_templates`/`read_mcp_resource` proxy MCP resources from downstream servers such as Freefall.
- **`open_code_plan`**: creates `.mcp-ide/plans/<timestamp>-<slug>.md` with a structured template (Goal, Context, Steps, Files, Risks, Verification), marks it current in `.mcp-ide/current-plan.json`, and returns it. In the UI the configured hotkey calls it from any tab and opens the Plans tab; the same command is available via CLI, MCP tool and `PlanCommand::open_code_plan`.

## Layout

```
src/
  lib.rs                    AppRuntime wiring
  config.rs                 Config + env overrides
  chat.rs                   stateful streaming ChatSession + AgentEvent stream (+ skill/plugin prompt injection)
  mcp/{protocol,server,client}.rs   JSON-RPC/MCP types, stdio + HTTP server, stdio/HTTP client, ProxyTool
  tools/{mod,fs,shell,web_tools,harness,freefall,plan}.rs
  tools/fs_dsh.rs           DSH read/write/edit/read_image/glob/apply_patch/str_replace_editor
  tools/exec_tools.rs       bash, background jobs, persistent terminals
  tools/misc.rs             run_code, workflow, ralph, worktrees, lsp, documents, subagent aliases
  skills.rs                 DSH skill discovery, frontmatter, catalog, `skill` tool
  plugins.rs                local plugin manifests, catalog, manager/market tools
  connectors.rs             user MCP connectors (stdio/HTTP), import + `mcp_connector` tool
  custom_tools.rs           custom plug-and-play shell tools + `custom_tool_manager`
  agent_presets.rs          named agent presets + `agent_preset` tool
  resources.rs              MCP resource hub + resource tools
  task_state.rs             todo_write, ask_user_question, exit_plan_mode, present, goals, team tasks
  sessions.rs               persistent sessions + session_* tools
  rrule.rs                  RFC 5545 recurrence rules for schedules
  agent_orchestration.rs    AgentManager + agent_* tools
  scheduled_tasks.rs        Scheduler + schedule_* tools
  projects.rs               Projects store (instructions, files, sessions) + `project_manager`
  work.rs                   Work items kanban store + `work_manager`
  design.rs                 Design Studio HTML generator/store + `design_manager`
  cowork.rs                 Autonomous co-work run store/prompt builder + `cowork_manager`
  commands.rs               Hotkey, PlanCommand, open_code_plan
  ui_layer.rs               egui desktop app state, events and eframe::App impl
  ui_layer/{theme,widgets,sidebar,chat,pages,settings,workspace_pages}.rs
                            Ann Harness desktop UI modules (theme/Ann logo/icons,
                            widgets, sidebar+popovers, chat, pages, settings modal,
                            Co-work/Projects/Work/Design pages)
  cli.rs                    CLI definition + command dispatch (shared by all binaries)
  repl.rs                   interactive `harness` terminal shell
  install.rs                `harness install/uninstall` Linux desktop integration
  bin/harness.rs            primary CLI / MCP binary (`harness`)
  bin/harness-ui.rs         standalone desktop app binary (`harness-ui`)
  bin/mcp-ide.rs            alias binary (`mcp-ide`)
assets/harness.svg          app icon
scripts/install.sh          build + install helper
tests/                      stdio, HTTP/web, Freefall proxy, chat streaming agent, CLI/install tests
```

Performance design, data structures and measurements: [docs/PERFORMANCE.md](docs/PERFORMANCE.md).

## Known limitations

- Harness is not a full source-code editor: the Chat tab and tool console are the UI, not a text editor. `lsp` uses a built-in offline text index rather than a language server.
- Freefall tool calls require a running Freefall brain + desktop client/bridge; Harness connects to and proxies Freefall's MCP server but does not bundle or start the Freefall desktop app itself. `freefall_observe` images are not forwarded into model context (the agent uses the text state and `freefall_decide` for screen questions).
- The chat conversation is in-memory per chat session in the running process; messages, tool calls and errors are persisted to session files for querying, but reopening the CLI starts with a fresh in-memory model context.
- The scheduler only runs in-process (no OS service/daemon installer); scheduled prompts are queued as session messages rather than autonomously driving a model turn without a running client.
- `run_code`/`workflow` require Node.js 22+ on `PATH`; document tools require LibreOffice and poppler; `enter_worktree` requires git.
- HTTP MCP is stateless (no SSE stream / server-initiated notifications).
