//! Interactive terminal shell for the `harness` CLI (the default app experience).
//!
//! Plain text goes to the stateful, streaming coding-agent chat (DeepSeek
//! cloud or a local Ollama/OpenAI-compatible model) with every registered MCP
//! tool available. Slash commands follow Claude Code and OpenCode conventions
//! (`/model`, `/compact`, `/context`, `/init`, `/undo`, `/share`, ...), plus
//! Harness-specific commands for MCP tools, Freefall, skills, plugins, agents
//! and plans.

use std::collections::HashSet;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use serde_json::{json, Value};

use crate::agent_orchestration::{AgentRequest, AgentState};
use crate::chat::{AgentEvent, ChatSession};
use crate::cli::doctor_value;
use crate::context::ContextManager;
use crate::permission::PermissionMode;
use crate::sessions::{SessionMessage, SessionRecord};
use crate::task_state::QuestionHandler;
use crate::tools::harness::TerminalOutcome;
use crate::AppRuntime;

/// In-memory `/undo` snapshots kept per shell.
const MAX_UNDO_SNAPSHOTS: usize = 20;

const HELP: &str = "\
Chat & sessions (Claude Code / OpenCode compatible):
  <message>                      chat with the coding agent (it can call all tools)
  !<shell command>               run a shell command directly in the workspace
  /model [name|default|local]    show or switch the model (e.g. /model qwen3.5:4b)
  /models                        list models available from the active provider
  /provider [url|local|deepseek] show or change the OpenAI-compatible endpoint
  /config [get <key>|set <k> <v>] show, inspect or update runtime configuration
  /clear, /new, /reset           start a new conversation
  /compact [instructions]        summarize and compress the conversation history
  /context                       show message/token/context details
  /status                        detailed workspace + session status
  /statusline                    compact one-line status
  /usage, /cost, /stats          token usage, cost notes and session statistics
  /undo [n], /rewind [n]         remove the latest turn(s) from the conversation only
  /redo                          restore the last undone turn
  /checkpoint [label]            snapshot workspace files + conversation for rollback
  /rollback [id] [--files|--conversation|--all] [--preview] [--force]
                                 restore checkpoint (default files-only; conflicts block unless --force)
  /fork                          fork the current conversation into a new session
  /rename <title>                rename the current persisted session
  /sessions, /resume [id]        list persisted sessions or load one
  /export [file]                 export the transcript as Markdown/JSON (`-` = stdout)
  /share, /unshare               save/remove a local shareable transcript bundle
  /copy [n]                      copy the n-th latest assistant reply to the clipboard
  /timeline                      show persisted session events for this conversation
  /init                          create AGENTS.md with project instructions
  /memory [show|reload|add|path] inspect/update AGENTS.md & CLAUDE.md memory files
  /add-dir <path>                grant file access to another directory
  /system [prompt]               show or set the agent system prompt
  /output-style [style]          show or set the response style (default|concise|explanatory)
  /permissions [mode], /mode     show/set permissions: default|acceptEdits|plan|readOnly|bypassPermissions

Coding workflow:
  /plan-mode [on|off]            show or toggle plan mode (exit_plan_mode is gated by it)
  /plan [topic]                  run open_code_plan (create a new structured plan)
  /plans                         list saved plans
  /goal [objective]              show or create the active persistent goal
  /loop [interval] <prompt>      schedule a recurring prompt (e.g. /loop 5m check the build)
  /worktree [name [from]|exit]   enter a git worktree (or leave the current one)
  /effort [low|medium|high|auto] show or set model reasoning effort
  /fast, /btw <question>, /voice side-query and Claude Code compatibility commands
  /review [target]               review workspace changes or a target with the agent
  /security-review [target]      review changes for security issues
  /pr-comments [PR]              guidance for reviewing GitHub PR comments
  /todos                         show the current todo list
  /goals                         show the active goal
  /tasks                         list scheduled tasks (alias: /jobs shows background jobs)
  /task run|del|on|off <id>      control a scheduled task
  /bashes                        list background shell jobs
  /editor                        show editor/workspace path information

Tools & IDE:
  /tools                         list registered MCP tools
  /call <tool> [json-args]       call a tool, e.g. /call read_file {\"path\":\"Cargo.toml\"}
  /freefall [connect]            Freefall desktop status, or retry the connection
  /mcp                           show the Harness MCP server endpoint and tool count
  /sandbox                       show workspace roots, shell and permission settings
  /hooks [trust|untrust|reload]  lifecycle hook trust, diagnostics, hotkeys and plugin commands
  /ide                           how to open the desktop IDE for this workspace
  /skills                        list discovered skills (Ann Harness catalog)
  /skill <name>                  load a skill's <skill_content> into the conversation
  /plugins                       list local plugins and their state
  /plugin [on|off|install|remove] manage local plugins
  /agent <prompt>                fork an OpenCode subagent and wait for its result
  /agent plan|build              switch plan/build agent mode (OpenCode style)
  /agents                        list forked agent runs
  /chat <prompt>                 single model reply with no tools or history
  /ui                            how to open the desktop UI window

Diagnostics & compatibility:
  /doctor                        environment + integration diagnostics (JSON)
  /workspace                     workspace, model, data dir and integration status
  /theme [light|dark|system], /themes   set/read desktop UI appearance
  /details [on|off]              toggle detailed work output in the UI preferences
  /thinking [on|off]             show model reasoning/thinking deltas in the CLI
  /speak                         print the last assistant response for speech output
  /connect [provider|url]        show provider connection info or switch provider
  /login [api_key], /logout      set/clear an API key for this process (not saved)
  /bug [description], /feedback  write a local bug report with diagnostics
  /release-notes, /version       show Harness version and feature notes
  /upgrade                       show how to update the installed binary
  /privacy-settings              show local data storage and privacy details
  /vim [on|off], /terminal-setup terminal/editor compatibility information
  /mobile, /teleport, /install-github-app  guidance for unbundled integrations
  /<plugin-command> [args]       run a slash command contributed by an enabled plugin
  /help [command]                this help (also /? or `help`)
  /quit, /exit, /q               exit (also Ctrl+D)";

enum Flow {
    Continue,
    Quit,
}

/// CLI-level options shared by the interactive shell and one-shot `run`/`-p`
/// modes (OpenCode and Claude Code compatible flag formats).
#[derive(Debug, Clone, Default)]
pub struct ReplOptions {
    pub model: Option<String>,
    pub session: Option<String>,
    pub continue_session: bool,
    pub resume: Option<String>,
    pub fork: bool,
    pub agent: Option<String>,
    pub auto: bool,
    pub permission_mode: Option<String>,
    pub add_dirs: Vec<PathBuf>,
    pub title: Option<String>,
    pub thinking: bool,
    pub files: Vec<PathBuf>,
    pub max_turns: Option<usize>,
    pub system_prompt: Option<String>,
    pub append_system_prompt: Option<String>,
}

struct Repl {
    runtime: AppRuntime,
    session: ChatSession,
    session_id: String,
    base_system_prompt: String,
    project_docs: Vec<(PathBuf, String)>,
    default_model: String,
    permission_mode: String,
    output_style: String,
    show_thinking: bool,
    show_details: bool,
    vim_mode: bool,
    history: Vec<ContextManager>,
    history_pos: usize,
    /// A plain start shows an empty conversation. The current session stays
    /// selected for checkpoints and other commands, but the first message opens
    /// a new session instead of extending a conversation the model cannot see.
    fresh_on_first_turn: bool,
    /// Messages removed by `/undo`, kept so `/redo` restores them verbatim.
    undone: Vec<(String, SessionMessage)>,
    checkpoints: Arc<crate::checkpoints::CheckpointStore>,
    last_checkpoint_id: Option<String>,
    /// When true, human diagnostics from option handling go to stderr so
    /// machine-readable stdout (json / stream-json) stays valid.
    diagnostics_to_stderr: bool,
}

/// Map a slash command name (without the leading `/`) and its Claude Code /
/// OpenCode aliases onto the internal canonical command name.
fn canonical_command(name: &str) -> Option<&'static str> {
    let lower = name.trim().trim_start_matches('/').to_ascii_lowercase();
    let canonical = match lower.as_str() {
        "quit" | "exit" | "q" => "quit",
        "help" | "?" | "commands" | "h" => "help",
        "clear" | "new" | "reset" | "cls" => "clear",
        "compact" | "microcompact" | "summarize" => "compact",
        "model" => "model",
        "models" => "models",
        "provider" | "endpoint" | "base-url" | "base_url" => "provider",
        "config" | "settings" | "preferences" => "config",
        "status" => "status",
        "statusline" | "status-line" => "statusline",
        "usage" => "usage",
        "cost" | "extra-usage" => "cost",
        "stats" => "stats",
        "context" | "ctx" => "context",
        "init" | "initialize" => "init",
        "memory" | "memories" => "memory",
        "add-dir" | "add_dir" | "adddir" => "add-dir",
        "permissions" | "permission" | "mode" => "permissions",
        "plan-mode" | "planmode" | "plan_mode" => "plan-mode",
        "plan" => "plan",
        "plans" => "plans",
        "effort" | "reasoning-effort" | "reasoning_effort" => "effort",
        "fast" => "fast",
        "loop" | "schedule-prompt" => "loop",
        "worktree" | "worktrees" | "enter-worktree" => "worktree",
        "remote-control" | "remote_control" => "remote-control",
        "voice" => "voice",
        "btw" => "btw",
        "insights" => "insights",
        "stop" => "stop",
        "chrome" => "chrome",
        "www" => "www",
        "review" | "code-review" => "review",
        "security-review" => "security-review",
        "pr-comments" | "pr_comments" => "pr-comments",
        "undo" | "rewind" => "undo",
        "redo" => "redo",
        "checkpoint" | "checkpoints" => "checkpoint",
        "rollback" | "restore" => "rollback",
        "fork" | "branch" => "fork",
        "rename" | "title" => "rename",
        "sessions" | "list-sessions" => "sessions",
        "resume" | "session" | "load" | "continue" => "resume",
        "export" | "save" => "export",
        "share" => "share",
        "unshare" => "unshare",
        "copy" | "yank" => "copy",
        "timeline" | "history" => "timeline",
        "editor" | "edit" => "editor",
        "system" => "system",
        "output-style" | "outputstyle" | "style" => "output-style",
        "theme" | "themes" => "theme",
        "details" | "toggle-details" | "toggle_details" => "details",
        "thinking" | "toggle-thinking" | "toggle_thinking" => "thinking",
        "speak" | "tts" => "speak",
        "connect" => "connect",
        "login" | "auth" => "login",
        "logout" => "logout",
        "mcp" | "mcp-list" | "mcps" => "mcp",
        "hooks" | "hotkeys" => "hooks",
        "ide" => "ide",
        "sandbox" => "sandbox",
        "vim" => "vim",
        "terminal-setup" | "terminal_setup" => "terminal-setup",
        "bug" | "feedback" | "report" => "bug",
        "release-notes" | "release_notes" | "changelog" | "version" => "release-notes",
        "upgrade" | "update" => "upgrade",
        "privacy-settings" | "privacy" => "privacy",
        "install-github-app" | "install_github_app" => "install-github-app",
        "mobile" => "mobile",
        "teleport" => "teleport",
        "bashes" | "shells" => "bashes",
        "jobs" | "background-jobs" => "jobs",
        "tools" => "tools",
        "call" => "call",
        "freefall" => "freefall",
        "skills" => "skills",
        "skill" => "skill",
        "plugins" => "plugins",
        "plugin" => "plugin",
        "todos" | "todo" => "todos",
        "goals" => "goals",
        "goal" => "goal",
        "agent" | "subagent" => "agent",
        "agents" | "subagents" => "agents",
        "chat" => "chat",
        "tasks" | "scheduled" | "schedules" => "tasks",
        "task" => "task",
        "workspace" | "ws" => "workspace",
        "ui" | "desktop" => "ui",
        "doctor" | "diagnostics" => "doctor",
        _ => return None,
    };
    Some(canonical)
}

enum Attachment {
    Text { path: String, text: String },
    Image { mime_type: String, base64: String },
}

impl Repl {
    fn new(runtime: AppRuntime) -> Result<Self> {
        let checkpoints = crate::checkpoints::CheckpointStore::open(&runtime.data_dir)?;
        let mut session = ChatSession::new(&runtime.workspace_root, &runtime.registry.names())
            .with_integrations(runtime.skills.clone(), runtime.plugins.clone());
        let base_system_prompt = session.system_prompt.clone();
        let default_model = runtime.harness.config().model.clone();
        let root_docs = load_project_docs(&runtime.workspace.roots());
        let ui_prefs = read_ui_json(&runtime.data_dir);
        let show_details = ui_prefs
            .get("work_details")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let output_style = "default".to_string();
        session.system_prompt =
            compose_system_prompt(&base_system_prompt, &root_docs, &output_style, &[]);
        let session_id = runtime
            .sessions
            .open_or_create_current(&runtime.workspace_root)
            .map(|record| record.id)
            .unwrap_or_default();
        runtime
            .task_state
            .set_question_handler(cli_question_handler());
        {
            use std::io::IsTerminal;
            if std::io::stdin().is_terminal() {
                runtime
                    .registry
                    .set_approval_handler(cli_approval_handler());
            }
        }
        let permission_mode = runtime.registry.permission_mode().as_str().to_string();
        Ok(Self {
            runtime,
            session,
            session_id,
            base_system_prompt,
            project_docs: root_docs,
            default_model,
            permission_mode,
            output_style,
            show_thinking: false,
            show_details,
            vim_mode: false,
            history: vec![ContextManager::default()],
            history_pos: 0,
            fresh_on_first_turn: false,
            undone: Vec::new(),
            checkpoints,
            last_checkpoint_id: None,
            diagnostics_to_stderr: false,
        })
    }

    fn load_session_record(&mut self, record: &SessionRecord) {
        let fallback = record_to_chat_messages(record);
        self.session
            .restore_context(record.context.clone(), &fallback);
        self.session.usage = record.usage.clone();
        self.fresh_on_first_turn = false;
        self.session_id = record.id.clone();
        self.runtime.sessions.set_current_session(&record.id);
        self.reload_project_docs();
        self.reset_history();
    }

    fn emit_diag(&self, msg: &str) {
        if self.diagnostics_to_stderr {
            eprintln!("{msg}");
        } else {
            println!("{msg}");
        }
    }

    fn apply_permission_mode(&mut self, mode: PermissionMode) {
        self.runtime.registry.set_permission_mode(mode);
        self.runtime
            .task_state
            .set_plan_mode(mode == PermissionMode::Plan);
        self.permission_mode = mode.as_str().to_string();
    }

    /// Replace the persisted conversation with the in-memory messages. Only used
    /// for conversations that cannot be mapped onto committed turns.
    fn persist_conversation_state(&mut self) {
        if self.session_id.is_empty() {
            return;
        }
        let sessions = self.runtime.sessions.clone();
        if let Err(e) =
            sessions.replace_conversation_messages(&self.session_id, &self.session.messages)
        {
            eprintln!("warning: could not persist conversation snapshot: {e:#}");
        }
    }

    /// Start a new conversation, reusing the current session only while it is
    /// still unused, so an earlier conversation is never extended by accident.
    fn start_fresh_session(&mut self, title: Option<&str>) {
        self.session.reset();
        let sessions = self.runtime.sessions.clone();
        let current_is_empty = sessions
            .get(&self.session_id)
            .map(|record| record.messages.is_empty() && record.events.is_empty())
            .unwrap_or(false);
        if current_is_empty {
            if let Some(title) = title.map(str::trim).filter(|t| !t.is_empty()) {
                let _ = sessions.rename_session(&self.session_id, title);
            }
        } else if let Ok(record) = sessions.create_session(&self.runtime.workspace_root, title) {
            self.session_id = record.id.clone();
            sessions.set_current_session(&record.id);
        }
        self.reset_history();
    }

    /// Switch the live and the persisted conversation to `target`. Only turns in
    /// `from` can be removed, so turns committed by other processes are kept.
    fn switch_conversation(&mut self, from: ContextManager, target: ContextManager) {
        let before = self.session.context.clone();
        self.session.restore_snapshot(target);
        if self.session_id.is_empty() {
            return;
        }
        if !from.fully_referenced() || !self.session.context.fully_referenced() {
            self.persist_conversation_state();
            return;
        }
        let sessions = self.runtime.sessions.clone();
        match sessions.rewind_conversation(
            &self.session_id,
            &from,
            &self.session.context,
            &self.undone,
        ) {
            Ok((committed, removed)) => {
                self.undone.extend(removed);
                let usage = self.session.usage.clone();
                self.session.context.context_revision = u64::MAX;
                self.session.refresh_from(&committed, &usage);
            }
            Err(e) => {
                self.session.restore_snapshot(before);
                eprintln!("warning: could not persist conversation change: {e:#}");
            }
        }
    }

    /// Pick up turns committed to this session by another process.
    fn refresh_session(&mut self) {
        if self.session_id.is_empty() {
            return;
        }
        let Ok(record) = self.runtime.sessions.get(&self.session_id) else {
            return;
        };
        if self.session.refresh_from(&record.context, &record.usage) {
            self.push_history_snapshot();
            self.emit_diag(
                "Session was updated by another process; its latest turns are included.",
            );
        }
    }

    async fn apply_model_choice(&mut self, wanted: &str, quiet: bool) -> Result<()> {
        let wanted = wanted.trim();
        let stripped = strip_model_provider_prefix(wanted);
        let candidate =
            if stripped.eq_ignore_ascii_case("default") || stripped.eq_ignore_ascii_case("reset") {
                self.default_model.clone()
            } else {
                stripped.to_string()
            };
        let harness = self.runtime.harness.clone();
        let mut chosen = candidate.clone();
        if let Ok(models) = harness.list_models().await {
            if let Some(model) = models
                .iter()
                .find(|m| m.as_str() == candidate.as_str())
                .or_else(|| {
                    models
                        .iter()
                        .find(|m| m.eq_ignore_ascii_case(candidate.as_str()))
                })
                .cloned()
                .or_else(|| best_model_match(&candidate, &models))
            {
                chosen = model;
            } else {
                let suggestions = suggest_models(&candidate, &models);
                let hint = if suggestions.is_empty() {
                    String::new()
                } else {
                    format!(
                        " Did you mean {}?",
                        suggestions
                            .iter()
                            .map(|s| format!("`{s}`"))
                            .collect::<Vec<_>>()
                            .join(" or ")
                    )
                };
                anyhow::bail!(
                    "model `{wanted}` was not found on {}.{hint} Available models: {}",
                    harness.config().base_url,
                    models.join(", ")
                );
            }
        }
        harness.set_model(&chosen);
        if !quiet {
            println!("Switched model to {chosen} ({})", harness.provider_label());
        }
        Ok(())
    }

    /// Apply CLI flags (`-m/--model`, `-c/--continue`, `-s/--session`, `-r/--resume`,
    /// `--fork`, `--agent`, `--auto`, `--permission-mode`, `--add-dir`, `--title`,
    /// `--thinking`) to this shell. `quiet` suppresses stdout output (used by the
    /// non-interactive `run` / `-p` formats where stdout carries the answer).
    async fn apply_options(&mut self, opts: &ReplOptions, quiet: bool) -> Result<()> {
        // Extra workspace roots (`--add-dir`).
        let mut added_any = false;
        for dir in &opts.add_dirs {
            let candidate = resolve_cli_path(&self.runtime.workspace_root, dir);
            let Some(candidate) = candidate else {
                if quiet {
                    eprintln!("warning: --add-dir `{}` not found", dir.display());
                } else {
                    println!("error: --add-dir `{}` not found", dir.display());
                }
                continue;
            };
            match self.runtime.workspace.add_root(&candidate) {
                Ok(canon) => {
                    added_any = true;
                    if !quiet {
                        println!("Added directory to workspace access: {}", canon.display());
                    }
                }
                Err(e) => {
                    if quiet {
                        eprintln!("warning: --add-dir `{}`: {e:#}", dir.display());
                    } else {
                        println!("error: --add-dir `{}`: {e:#}", dir.display());
                    }
                }
            }
        }
        if added_any {
            self.reload_project_docs();
        }
        // Preflight attachments before any provider/tool/model-list request.
        self.preflight_attachments(&opts.files).await?;

        if opts.thinking {
            self.show_thinking = true;
        }
        if let Some(system) = &opts.system_prompt {
            self.base_system_prompt = system.clone();
            self.refresh_system_prompt();
        }
        if let Some(extra) = &opts.append_system_prompt {
            if !extra.trim().is_empty() {
                self.base_system_prompt.push_str("\n\n");
                self.base_system_prompt.push_str(extra.trim());
                self.refresh_system_prompt();
            }
        }
        if let Some(turns) = opts.max_turns {
            if turns == 0 {
                anyhow::bail!("--max-turns must be at least 1");
            }
            self.session.max_steps = Some(turns.clamp(1, 64));
            if !quiet {
                println!("max turns set to {}.", turns.clamp(1, 64));
            }
        }

        // Model selection (`-m/--model`).
        if let Some(model) = &opts.model {
            self.apply_model_choice(model, quiet).await?;
        }

        // Permission / agent modes: one typed parser, validation before dispatch.
        if opts.permission_mode.is_some() || opts.auto || opts.agent.is_some() {
            let effective = crate::permission::resolve_effective_permission(
                None,
                opts.permission_mode.as_deref(),
                opts.auto,
                opts.agent.as_deref(),
            )?;
            self.apply_permission_mode(effective);
            if !quiet {
                println!("permission mode set to {}.", effective.as_str());
            }
        }
        if let Some(agent) = &opts.agent {
            let plan = crate::permission::parse_agent_mode(agent)?.unwrap_or(false);
            self.runtime.task_state.set_plan_mode(plan);
            if !quiet {
                println!("agent mode: {}", if plan { "plan" } else { "build" });
            }
        }

        // Session resume (`-c/--continue`, `-s/--session`, `-r/--resume`).
        let resume_query = opts.session.clone().or_else(|| opts.resume.clone());
        let mut loaded_existing = false;
        if let Some(query) = resume_query {
            let query = query.trim().to_string();
            let record = match self.runtime.sessions.get(&query) {
                Ok(record) => Some(record),
                Err(_) => {
                    let rows = self.runtime.sessions.list_sessions(None, false, 500, 0);
                    let needle = query.to_ascii_lowercase();
                    let matches: Vec<String> = rows
                        .iter()
                        .filter_map(|s| s["id"].as_str())
                        .filter(|id| id.to_ascii_lowercase().starts_with(&needle))
                        .map(str::to_string)
                        .collect();
                    match matches.len() {
                        1 => self.runtime.sessions.get(&matches[0]).ok(),
                        0 => None,
                        _ => anyhow::bail!(
                            "ambiguous session prefix `{query}` matches: {}",
                            matches.join(", ")
                        ),
                    }
                }
            };
            match record {
                Some(record) => {
                    self.load_session_record(&record);
                    loaded_existing = true;
                    if !quiet {
                        println!(
                            "Resumed session {} (\"{}\", {} messages).",
                            record.id,
                            record.title.as_deref().unwrap_or("(untitled)"),
                            self.session.messages.len()
                        );
                    }
                }
                None => {
                    if opts.session.is_some() {
                        // OpenCode: `-s <id>` creates the session if it does not exist.
                        let record = self.runtime.sessions.create_session_with_id(
                            &self.runtime.workspace_root,
                            &query,
                            opts.title.as_deref(),
                        )?;
                        self.session.clear();
                        self.session_id = record.id.clone();
                        self.runtime.sessions.set_current_session(&record.id);
                        self.reset_history();
                        if !quiet {
                            println!("Created session {}", record.id);
                        }
                    } else {
                        anyhow::bail!("no session matches `{query}` (use `harness session list` to see sessions)");
                    }
                }
            }
        } else if opts.continue_session {
            let ws_id = crate::sessions::workspace_id_for(&self.runtime.workspace_root);
            let rows = self
                .runtime
                .sessions
                .list_sessions(Some(&ws_id), false, 1, 0);
            if let Some(id) = rows.first().and_then(|r| r["id"].as_str()) {
                if let Ok(record) = self.runtime.sessions.get(id) {
                    self.load_session_record(&record);
                    loaded_existing = true;
                    if !quiet {
                        println!(
                            "Continuing session {} (\"{}\", {} messages).",
                            record.id,
                            record.title.as_deref().unwrap_or("(untitled)"),
                            self.session.messages.len()
                        );
                    }
                }
            } else if !quiet {
                println!("No previous session to continue; starting a new one.");
            }
        }

        if opts.fork && loaded_existing {
            self.cmd_fork();
        }

        if let Some(title) = opts
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            if !self.session_id.is_empty() {
                let _ = self
                    .runtime
                    .sessions
                    .rename_session(&self.session_id, title);
                if !quiet {
                    println!("Session title set to \"{title}\".");
                }
            }
        }
        Ok(())
    }

    /// Run one model turn and persist the exchange/events for the active session.
    async fn run_agent(
        &mut self,
        input: &str,
        sink: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<crate::tools::harness::AgentLoopResult> {
        let harness = self.runtime.harness.clone();
        let registry = self.runtime.registry.clone();
        if std::mem::take(&mut self.fresh_on_first_turn)
            && self.session.context.turn_refs().is_empty()
        {
            let sessions = self.runtime.sessions.clone();
            let used = sessions
                .get(&self.session_id)
                .is_ok_and(|record| !record.messages.is_empty());
            if used {
                let record = sessions.create_session(&self.runtime.workspace_root, None)?;
                sessions.set_current_session(&record.id);
                self.session_id = record.id;
            }
        }
        let session_id = self.session_id.clone();
        // Trusted UserPromptSubmit hooks run once before any model/tool call.
        let prompt_hooks = self
            .runtime
            .hooks
            .user_prompt_submit(&session_id, input)
            .await;
        for err in &prompt_hooks.errors {
            eprintln!("hook warning: {err}");
        }
        if let Some(reason) = &prompt_hooks.denied {
            anyhow::bail!("UserPromptSubmit hook denied prompt: {reason}");
        }
        if let Some(context) = prompt_hooks.context_output() {
            self.session
                .add_system_note(&format!("UserPromptSubmit hook output: {context}"));
        }
        // Auto checkpoint: durable pre-turn snapshot + conversation state.
        let mut turn_checkpoint = match self
            .checkpoints
            .capture(&session_id, &self.runtime.workspace_root)
        {
            Ok((pre, skipped)) => {
                let label = format!("turn {}", self.session.usage.turns + 1);
                match self.checkpoints.create(
                    &session_id,
                    &label,
                    true,
                    pre,
                    skipped,
                    self.session.messages.clone(),
                    Some(self.session.context.turn_refs()),
                ) {
                    Ok(cp) => {
                        self.last_checkpoint_id = Some(cp.id.clone());
                        Some(cp)
                    }
                    Err(e) => {
                        eprintln!("warning: could not create turn checkpoint: {e:#}");
                        None
                    }
                }
            }
            Err(e) => {
                eprintln!("warning: could not snapshot workspace for checkpoint: {e:#}");
                None
            }
        };
        // Reserve the durable user turn before model/tool execution. The lock
        // is released immediately; finalization later merges onto the latest
        // committed revision and rejects invalidated reservations explicitly.
        let operation_id = format!("turn-{}", uuid::Uuid::new_v4().simple());
        let reservation = if session_id.is_empty() {
            None
        } else {
            Some(
                self.runtime
                    .sessions
                    .begin_turn(&session_id, &operation_id, json!(input))?,
            )
        };
        self.refresh_session();
        self.session.operation_id = Some(operation_id.clone());
        self.session
            .bind_session_store(self.runtime.sessions.clone(), session_id.clone());
        let usage_before = self.session.usage.clone();
        let reports = self.runtime.agents.take_reports(&session_id);
        let (attached, reported) = reports.unzip();
        self.session.background_reports = attached;
        let result = crate::agent_orchestration::in_session(
            &session_id,
            self.session
                .send(&harness, &registry, input, None, None, sink),
        )
        .await;
        if let Some(ids) = &reported {
            let kept = result
                .as_ref()
                .is_ok_and(|o| !matches!(o.stop_reason.as_str(), "cancelled" | "empty_response"));
            if !kept {
                self.runtime.agents.restore_reports(ids);
            }
        }
        let stop_reason = match &result {
            Ok(outcome) => outcome.stop_reason.clone(),
            Err(_) => "error".to_string(),
        };
        let stop_hooks = self.runtime.hooks.stop(&session_id, &stop_reason).await;
        for err in &stop_hooks.errors {
            eprintln!("hook warning: {err}");
        }
        if let Some(reason) = &stop_hooks.denied {
            eprintln!("Stop hook: {reason}");
        }
        if let Some(cp) = turn_checkpoint.as_mut() {
            match self
                .checkpoints
                .capture(&session_id, &self.runtime.workspace_root)
            {
                Ok((post, _)) => {
                    if let Err(e) = self.checkpoints.finalize(cp, post, result.is_ok()) {
                        eprintln!(
                            "warning: could not finalize turn checkpoint {}: {e:#}",
                            cp.id
                        );
                    }
                }
                Err(e) => {
                    eprintln!("warning: could not capture post-turn checkpoint snapshot: {e:#}");
                }
            }
            if !session_id.is_empty() {
                self.runtime
                    .sessions
                    .append_event(
                        &session_id,
                        "checkpoint",
                        json!({"id": cp.id, "label": cp.label, "auto": true, "completed": result.is_ok()}),
                    )
                    .context("persisting checkpoint session event")?;
            }
        }
        let usage_delta = self.session.usage.delta_since(&usage_before);
        if let Some(reservation) = &reservation {
            match &result {
                Ok(outcome) => {
                    let should_abort =
                        matches!(outcome.stop_reason.as_str(), "cancelled" | "empty_response")
                            || (matches!(
                                outcome.outcome,
                                TerminalOutcome::InvalidProviderResponse
                                    | TerminalOutcome::ProviderError
                                    | TerminalOutcome::TimedOut
                            ) && outcome.answer.trim().is_empty()
                                && outcome.steps.is_empty());
                    if should_abort {
                        let kind = if outcome.stop_reason == "cancelled" {
                            "turn_cancelled"
                        } else {
                            "turn_error"
                        };
                        let data = json!({
                            "outcome": outcome.outcome.as_str(),
                            "stop_reason": outcome.stop_reason,
                            "provider_termination": outcome.provider_termination.as_str(),
                            "provider_finish_reason": outcome.provider_finish_reason,
                            "steps": outcome.steps.len(),
                        });
                        self.runtime
                            .sessions
                            .abort_turn(reservation, kind, data, Some(&usage_delta))
                            .context("persisting aborted session turn")?;
                    } else {
                        let finalize = crate::sessions::TurnFinalize {
                            assistant_content: json!(outcome.answer),
                            tool_events: outcome
                                .steps
                                .iter()
                                .map(|step| crate::sessions::TurnToolEvent {
                                    step: step.step,
                                    tool: step.tool.clone(),
                                    arguments: step.arguments.clone(),
                                    output: step.output.clone(),
                                    is_error: step.is_error,
                                })
                                .collect(),
                            outcome: outcome.outcome.as_str().to_string(),
                            stop_reason: outcome.stop_reason.clone(),
                            provider_finish_reason: outcome.provider_finish_reason.clone(),
                            usage_delta: Some(usage_delta.clone()),
                            context: Some(self.session.context.clone()),
                        };
                        match self.runtime.sessions.finalize_turn(reservation, finalize) {
                            Ok(commit) => {
                                if self.session.apply_commit(&commit) {
                                    // Undo must step back over this turn only.
                                    let mut others = self.session.context.clone();
                                    others.retain_history(|e| {
                                        e.turn_ref.as_deref() != Some(operation_id.as_str())
                                    });
                                    self.push_history(others);
                                }
                            }
                            Err(e) => {
                                // The turn is not durable: reload the committed
                                // conversation before the next request and release
                                // any inbox claims so the message is not lost.
                                let _ = self
                                    .runtime
                                    .sessions
                                    .release_inbox_claims(&self.session_id, &operation_id);
                                self.session.context.context_revision = u64::MAX;
                                return Err(e.context("persisting session turn"));
                            }
                        }
                    }
                }
                Err(e) => {
                    let data = json!({
                        "error": format!("{e:#}"),
                        "outcome": TerminalOutcome::ProviderError.as_str(),
                    });
                    self.runtime
                        .sessions
                        .abort_turn(reservation, "turn_error", data, Some(&usage_delta))
                        .context("persisting failed session turn")?;
                }
            }
        }
        if let Ok(outcome) = &result {
            if !matches!(outcome.stop_reason.as_str(), "cancelled" | "empty_response") {
                self.push_history_snapshot();
            }
        }
        result
    }

    /// Resolve and read all explicit `-f/--file` attachments through the shared
    /// workspace authorization boundary. Missing, unreadable, symlinked,
    /// binary, directory or oversized inputs are rejected with a safe error
    /// message that never includes file contents. Supported image attachments
    /// go through the shared image validation/decoder pipeline and are only
    /// attached as multimodal content after successful validation.
    async fn collect_attachments(&self, files: &[PathBuf]) -> Result<Vec<Attachment>> {
        use std::io::Read as _;
        const MAX_ATTACHMENT_BYTES: u64 = 512 * 1024;
        const MAX_TOTAL_ATTACHMENT_BYTES: u64 = 2 * 1024 * 1024;
        let mut out: Vec<Attachment> = Vec::new();
        if files.is_empty() {
            return Ok(out);
        }
        let mut seen: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
        let mut total: u64 = 0;
        let root0 = self.runtime.workspace_root.clone();
        for file in files {
            let display = file.display().to_string();
            let raw = file
                .to_str()
                .ok_or_else(|| anyhow::anyhow!("attachment path is not valid UTF-8: {display}"))?;
            // Reject symlinks at the lexical location before canonicalization.
            let lexical = if file.is_absolute() {
                file.clone()
            } else {
                root0.join(file)
            };
            if let Ok(meta) = std::fs::symlink_metadata(&lexical) {
                if meta.file_type().is_symlink() {
                    anyhow::bail!(
                        "cannot attach `{display}`: symbolic links are not allowed; pass the target file path directly"
                    );
                }
            }
            let resolved =
                self.runtime.workspace.resolve(raw).map_err(|e| {
                    anyhow::anyhow!("attachment `{display}` is not accessible: {e}")
                })?;
            if !seen.insert(resolved.clone()) {
                continue;
            }
            let meta = match std::fs::metadata(&resolved) {
                Ok(meta) => meta,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    anyhow::bail!(
                        "attachment `{display}` was not found in the workspace ({})",
                        root0.display()
                    );
                }
                Err(e) => {
                    anyhow::bail!("cannot inspect attachment `{display}`: {e}");
                }
            };
            if meta.is_dir() {
                anyhow::bail!("attachment `{display}` is a directory; only files can be attached");
            }
            if !meta.is_file() {
                anyhow::bail!("attachment `{display}` is not a regular file");
            }
            let len = meta.len();
            if len > MAX_ATTACHMENT_BYTES {
                anyhow::bail!(
                    "attachment `{display}` is too large ({len} bytes; maximum {MAX_ATTACHMENT_BYTES} bytes)"
                );
            }
            if total.saturating_add(len) > MAX_TOTAL_ATTACHMENT_BYTES {
                anyhow::bail!(
                    "attachments exceed the total size limit of {MAX_TOTAL_ATTACHMENT_BYTES} bytes"
                );
            }
            let handle = std::fs::File::open(&resolved)
                .map_err(|e| anyhow::anyhow!("cannot read attachment `{display}`: {e}"))?;
            let mut buf = Vec::new();
            handle
                .take(MAX_ATTACHMENT_BYTES + 1)
                .read_to_end(&mut buf)
                .map_err(|e| anyhow::anyhow!("reading attachment `{display}` failed: {e}"))?;
            if buf.len() as u64 > MAX_ATTACHMENT_BYTES {
                anyhow::bail!(
                    "attachment `{display}` is too large (maximum {MAX_ATTACHMENT_BYTES} bytes)"
                );
            }
            total = total.saturating_add(buf.len() as u64);
            let image_extension =
                crate::image_validation::has_image_extension(std::path::Path::new(&display));
            let looks_image =
                crate::image_validation::detect_supported_mime(&buf).is_some() || image_extension;
            if looks_image {
                use base64::Engine as _;
                let limits = crate::image_validation::ImageLimits::default()
                    .with_max_file_bytes(MAX_ATTACHMENT_BYTES);
                let validated =
                    crate::image_validation::validate_image_owned_async(buf, limits, None)
                        .await
                        .map_err(|e| anyhow::anyhow!("cannot attach image `{display}`: {e}"))?;
                out.push(Attachment::Image {
                    mime_type: validated.info.mime_type.to_string(),
                    base64: base64::engine::general_purpose::STANDARD.encode(&validated.bytes),
                });
                continue;
            }
            if buf.contains(&0) {
                anyhow::bail!("attachment `{display}` appears to be binary (contains NUL bytes)");
            }
            let text = String::from_utf8(buf)
                .map_err(|_| anyhow::anyhow!("attachment `{display}` is not valid UTF-8 text"))?;
            out.push(Attachment::Text {
                path: resolved.display().to_string(),
                text,
            });
        }
        Ok(out)
    }

    async fn preflight_attachments(&self, files: &[PathBuf]) -> Result<()> {
        let _ = self.collect_attachments(files).await?;
        Ok(())
    }

    async fn build_prompt_with_files(
        &self,
        prompt: &str,
        files: &[PathBuf],
    ) -> Result<(String, Vec<(String, String)>)> {
        let attachments = self.collect_attachments(files).await?;
        let mut out = prompt.to_string();
        let mut images = Vec::new();
        for attachment in attachments {
            match attachment {
                Attachment::Text { path, text } => {
                    let safe = path
                        .replace('&', "&amp;")
                        .replace('"', "&quot;")
                        .replace('<', "&lt;")
                        .replace('>', "&gt;");
                    out.push_str(&format!(
                        "\n\n<attached_file path=\"{safe}\">\n{}\n</attached_file>",
                        text.trim_end()
                    ));
                }
                Attachment::Image { mime_type, base64 } => images.push((mime_type, base64)),
            }
        }
        Ok((out, images))
    }

    /// Execute a single prompt and print it in `default` (text), `json`
    /// (Claude Code result object) or `stream-json` (NDJSON events) format.
    async fn execute_prompt(
        &mut self,
        prompt: &str,
        files: &[PathBuf],
        format: &str,
    ) -> Result<i32> {
        let format_kind = resolve_format(format)?;
        let show_thinking = self.show_thinking;
        let session_id = self.session_id.clone();
        let model = self.runtime.harness.config().model.clone();
        let provider = self.runtime.harness.provider_label();
        let started = std::time::Instant::now();
        let (input, pending_images) = match self.build_prompt_with_files(prompt, files).await {
            Ok(input) => input,
            Err(e) => {
                let msg = format!("{e:#}");
                if format_kind == "text" {
                    return Err(e);
                }
                eprintln!("error: {msg}");
                let result_json = json!({
                    "type": "result",
                    "subtype": "error_input",
                    "is_error": true,
                    "result": msg,
                    "session_id": self.session_id,
                    "model": self.runtime.harness.config().model,
                    "provider": self.runtime.harness.provider_label(),
                    "num_turns": self.session.usage.turns,
                    "duration_ms": started.elapsed().as_millis() as u64,
                    "usage": {
                        "input_tokens": self.session.usage.prompt_tokens,
                        "output_tokens": self.session.usage.completion_tokens,
                        "total_tokens": self.session.usage.total_tokens,
                    },
                });
                if format_kind == "stream-json" {
                    println!("{}", serde_json::to_string(&result_json)?);
                } else {
                    println!("{}", serde_json::to_string_pretty(&result_json)?);
                }
                return Ok(1);
            }
        };

        if format_kind == "stream-json" {
            let init = json!({
                "type": "system",
                "subtype": "init",
                "session_id": session_id,
                "model": model,
                "provider": provider,
                "workspace": self.runtime.workspace_root,
                "tools": self.runtime.registry.names(),
            });
            println!("{}", serde_json::to_string(&init)?);
            let _ = std::io::stdout().flush();
        }

        let mut text_printed = false;
        let mut sink = |event: AgentEvent| {
            if format_kind != "stream-json" {
                if format_kind == "text" {
                    if let AgentEvent::TextDelta(text) = &event {
                        if !text.is_empty() {
                            text_printed = true;
                        }
                    }
                }
                return;
            }
            let line = match event {
                AgentEvent::TextDelta(text) if !text.is_empty() => json!({
                    "type": "stream_event",
                    "session_id": session_id,
                    "event": {"type": "content_block_delta", "delta": {"type": "text_delta", "text": text}},
                }),
                AgentEvent::ThinkingDelta(text) if show_thinking && !text.is_empty() => json!({
                    "type": "stream_event",
                    "session_id": session_id,
                    "event": {"type": "content_block_delta", "delta": {"type": "thinking_delta", "thinking": text}},
                }),
                AgentEvent::ToolStart {
                    tool, arguments, ..
                } => json!({
                    "type": "stream_event",
                    "session_id": session_id,
                    "event": {
                        "type": "content_block_start",
                        "content_block": {"type": "tool_use", "name": tool, "input": arguments},
                    },
                }),
                AgentEvent::ToolEnd {
                    tool,
                    is_error,
                    output,
                    ..
                } => json!({
                    "type": "user",
                    "session_id": session_id,
                    "message": {
                        "role": "user",
                        "content": [{
                            "type": "tool_result",
                            "tool_name": tool,
                            "content": crate::tools::truncate_chars(&output, 4000),
                            "is_error": is_error,
                        }],
                    },
                }),
                _ => return,
            };
            println!("{}", serde_json::to_string(&line).unwrap_or_default());
            let _ = std::io::stdout().flush();
        };

        self.session.pending_user_images = pending_images;
        let result = self.run_agent(&input, &mut sink).await;
        match result {
            Ok(outcome) => {
                let usage = &self.session.usage;
                let (subtype, is_error, exit_code) = match outcome.outcome {
                    TerminalOutcome::Completed if outcome.stop_reason == "completed" => {
                        ("success", false, 0)
                    }
                    TerminalOutcome::MaximumTurnsExceeded => ("error_max_turns", true, 1),
                    TerminalOutcome::Cancelled => ("error_cancelled", true, 1),
                    TerminalOutcome::OutputTruncated => ("error_output_truncated", true, 1),
                    TerminalOutcome::InvalidProviderResponse
                        if outcome.stop_reason == "empty_response" =>
                    {
                        ("error_empty_response", true, 1)
                    }
                    TerminalOutcome::InvalidProviderResponse => ("error_invalid_response", true, 1),
                    TerminalOutcome::ProviderError => ("error_provider", true, 1),
                    TerminalOutcome::TimedOut => ("error_timed_out", true, 1),
                    TerminalOutcome::PartiallyCompleted => {
                        let sub = match outcome.stop_reason.as_str() {
                            "content_filtered" => "error_content_filtered",
                            "interrupted_stream" => "error_interrupted_stream",
                            _ => "error_incomplete",
                        };
                        (sub, true, 1)
                    }
                    _ if outcome.stop_reason == "max_steps" => ("error_max_turns", true, 1),
                    _ => ("error_during_execution", true, 1),
                };
                let result_json = json!({
                    "type": "result",
                    "subtype": subtype,
                    "is_error": is_error,
                    "outcome": outcome.outcome,
                    "result": outcome.answer,
                    "session_id": self.session_id,
                    "model": self.runtime.harness.config().model,
                    "provider": self.runtime.harness.provider_label(),
                    "num_turns": usage.turns,
                    "duration_ms": started.elapsed().as_millis() as u64,
                    "total_cost_usd": Value::Null,
                    "usage": {
                        "input_tokens": usage.prompt_tokens,
                        "output_tokens": usage.completion_tokens,
                        "total_tokens": usage.total_tokens,
                        "requests": usage.requests,
                        "tool_calls": usage.tool_calls,
                        "final_response_output_tokens": usage.final_completion_tokens,
                    },
                    "stop_reason": outcome.stop_reason,
                    "termination": outcome.provider_termination,
                    "provider_termination": outcome.provider_termination,
                    "provider_finish_reason": outcome.provider_finish_reason,
                    "tool_calls": outcome.steps.iter().map(|step| json!({
                        "step": step.step,
                        "tool": step.tool,
                        "arguments": step.arguments,
                        "output": step.output,
                        "is_error": step.is_error,
                    })).collect::<Vec<_>>(),
                });
                match format_kind {
                    "text" => {
                        if !outcome.answer.is_empty() {
                            println!("{}", outcome.answer);
                            let _ = std::io::stdout().flush();
                        }
                        if exit_code != 0 {
                            eprintln!(
                                "error: stopped before finishing ({})",
                                if outcome.stop_reason == "max_steps" {
                                    "reached max turns"
                                } else {
                                    outcome.stop_reason.as_str()
                                }
                            );
                        }
                    }
                    "json" => {
                        println!("{}", serde_json::to_string_pretty(&result_json)?);
                        let _ = std::io::stdout().flush();
                    }
                    "stream-json" => {
                        println!("{}", serde_json::to_string(&result_json)?);
                        let _ = std::io::stdout().flush();
                    }
                    _ => {}
                }
                let _ = text_printed;
                Ok(exit_code)
            }
            Err(e) => match format_kind {
                "text" => Err(e),
                _ => {
                    let result_json = json!({
                        "type": "result",
                        "subtype": "error_during_execution",
                        "is_error": true,
                        "result": format!("{e:#}"),
                        "session_id": self.session_id,
                        "model": self.runtime.harness.config().model,
                        "provider": self.runtime.harness.provider_label(),
                        "num_turns": self.session.usage.turns,
                        "duration_ms": started.elapsed().as_millis() as u64,
                        "usage": {
                            "input_tokens": self.session.usage.prompt_tokens,
                            "output_tokens": self.session.usage.completion_tokens,
                            "total_tokens": self.session.usage.total_tokens,
                        },
                    });
                    if format_kind == "stream-json" {
                        println!("{}", serde_json::to_string(&result_json)?);
                    } else {
                        println!("{}", serde_json::to_string_pretty(&result_json)?);
                    }
                    let _ = std::io::stdout().flush();
                    Ok(1)
                }
            },
        }
    }

    fn reload_project_docs(&mut self) {
        self.project_docs = load_project_docs(&self.runtime.workspace.roots());
        self.refresh_system_prompt();
    }

    fn refresh_system_prompt(&mut self) {
        self.session.system_prompt = compose_system_prompt(
            &self.base_system_prompt,
            &self.project_docs,
            &self.output_style,
            &[],
        );
    }

    fn reset_history(&mut self) {
        self.history = vec![self.session.context.clone()];
        self.history_pos = 0;
        self.undone.clear();
    }

    fn push_history_snapshot(&mut self) {
        self.push_history(self.session.context.clone());
    }

    fn push_history(&mut self, snapshot: ContextManager) {
        if self.history_pos + 1 < self.history.len() {
            self.history.truncate(self.history_pos + 1);
            self.undone.clear();
        }
        if self.history.last().map(|h| &h.projection) != Some(&snapshot.projection) {
            self.history.push(snapshot);
        }
        // Older steps stay reachable through turn-based undo.
        if self.history.len() > MAX_UNDO_SNAPSHOTS {
            let excess = self.history.len() - MAX_UNDO_SNAPSHOTS;
            self.history.drain(..excess);
        }
        self.history_pos = self.history.len() - 1;
    }

    async fn handle_line(&mut self, line: &str) -> Result<Flow> {
        let line = line.trim();
        if line.is_empty() {
            return Ok(Flow::Continue);
        }
        // OpenCode/Claude Code shell escape: a line starting with `!` runs a shell command.
        if let Some(command) = line.strip_prefix('!') {
            self.run_shell_escape(command).await;
            return Ok(Flow::Continue);
        }

        let (raw_cmd, rest) = match line.split_once(char::is_whitespace) {
            Some((c, r)) => (c, r.trim()),
            None => (line, ""),
        };
        let lower_raw = raw_cmd.to_ascii_lowercase();
        let is_slash = raw_cmd.starts_with('/');
        let command_name = raw_cmd.trim_start_matches('/');
        let canonical = canonical_command(command_name);
        if !is_slash {
            // Preserve the old bare `help`, `exit` and `quit` conveniences; all
            // other non-slash input is a chat message.
            match lower_raw.as_str() {
                "help" | "?" => {
                    self.print_help(rest);
                    return Ok(Flow::Continue);
                }
                "quit" | "exit" => return Ok(Flow::Quit),
                _ => return self.handle_command("chat-plain", line).await,
            }
        }
        match canonical {
            Some(cmd) => self.handle_command(cmd, rest).await,
            None => {
                self.handle_unknown_command(raw_cmd, command_name, rest)
                    .await;
                Ok(Flow::Continue)
            }
        }
    }

    async fn handle_unknown_command(&mut self, raw_cmd: &str, command_name: &str, rest: &str) {
        // Plugin-contributed slash commands (`plugin.json` -> commands).
        let commands = self.runtime.plugins.commands();
        let matched = commands
            .keys()
            .find(|k| k.eq_ignore_ascii_case(command_name))
            .cloned();
        if let Some(key) = matched {
            let line = if rest.is_empty() {
                format!("/{key}")
            } else {
                format!("/{key} {rest}")
            };
            self.chat_turn(&line).await;
            return;
        }
        let mut names: Vec<String> = canonical_names().into_iter().map(str::to_string).collect();
        names.extend(commands.keys().cloned());
        let suggestion = suggest_command(command_name, &names);
        match suggestion {
            Some(s) => println!(
                "Unknown command `{raw_cmd}`. Did you mean `/{s}`? Type /help for the command list."
            ),
            None => println!("Unknown command `{raw_cmd}`. Type /help for the command list."),
        }
    }

    fn print_help(&self, topic: &str) {
        let topic = topic.trim().trim_start_matches('/').to_ascii_lowercase();
        if topic.is_empty() {
            println!("{HELP}");
            return;
        }
        let canonical = canonical_command(&topic).unwrap_or(topic.as_str());
        let needle = format!("/{canonical}");
        let matched: Vec<&str> = HELP
            .lines()
            .filter(|line| {
                let line = line.trim_start();
                line.starts_with(&needle)
                    || line.starts_with(&format!("/{topic}"))
                    || line.contains(&format!("/{canonical},"))
                    || line.contains(&format!(", /{canonical}"))
            })
            .collect();
        if matched.is_empty() {
            println!("No help entry for `/{topic}`. Type /help for all commands.");
        } else {
            for line in matched {
                println!("{line}");
            }
        }
    }

    async fn handle_command(&mut self, canonical: &str, rest: &str) -> Result<Flow> {
        match canonical {
            "quit" => return Ok(Flow::Quit),
            "help" => self.print_help(rest),
            "chat-plain" => self.chat_turn(rest).await,
            "model" => self.cmd_model(rest).await,
            "models" => self.print_models(rest.is_empty()).await,
            "provider" => self.cmd_provider(rest).await,
            "config" => self.cmd_config(rest).await,
            "clear" => self.cmd_clear(),
            "compact" => self.cmd_compact(rest).await,
            "context" => self.cmd_context(),
            "status" => self.cmd_status(),
            "statusline" => self.cmd_statusline(),
            "usage" => self.cmd_usage("usage"),
            "cost" => self.cmd_usage("cost"),
            "stats" => self.cmd_usage("stats"),
            "init" => self.cmd_init(),
            "memory" => self.cmd_memory(rest),
            "add-dir" => self.cmd_add_dir(rest),
            "permissions" => self.cmd_permissions(rest),
            "plan-mode" => self.cmd_plan_mode(rest),
            "plan" => self.cmd_plan(rest),
            "plans" => self.print_plans(),
            "goal" => self.cmd_goal(rest),
            "loop" => self.cmd_loop(rest).await,
            "worktree" => self.cmd_worktree(rest).await,
            "effort" => self.cmd_effort(rest),
            "fast" => self.cmd_fast(rest),
            "remote-control" => self.cmd_remote_control(),
            "voice" => self.cmd_voice(),
            "btw" => self.cmd_chat(rest).await,
            "insights" => self.cmd_usage("stats"),
            "stop" => println!("No turn or background loop is running in this shell."),
            "chrome" | "www" => println!(
                "Browser automation is not bundled in this local CLI; use the web tools (web_search/web_fetch) from a chat message, or `!` with your browser's CLI."
            ),
            "review" => self.cmd_review(rest, false).await,
            "security-review" => self.cmd_review(rest, true).await,
            "pr-comments" => self.cmd_pr_comments(rest),
            "undo" => self.cmd_undo(rest),
            "redo" => self.cmd_redo(),
            "checkpoint" => self.cmd_checkpoint(rest),
            "rollback" => self.cmd_rollback(rest),
            "fork" => self.cmd_fork(),
            "rename" => self.cmd_rename(rest),
            "sessions" => self.cmd_sessions(),
            "resume" => self.cmd_resume(rest),
            "export" => self.cmd_export(rest),
            "share" => self.cmd_share(rest),
            "unshare" => self.cmd_unshare(),
            "copy" => self.cmd_copy(rest),
            "timeline" => self.cmd_timeline(rest),
            "editor" => self.cmd_editor(rest),
            "system" => self.cmd_system(rest),
            "output-style" => self.cmd_output_style(rest),
            "theme" => self.cmd_theme(rest),
            "details" => self.cmd_details(rest),
            "thinking" => self.cmd_thinking(rest),
            "speak" => self.cmd_speak(),
            "connect" => self.cmd_connect(rest).await,
            "login" => self.cmd_login(rest),
            "logout" => self.cmd_logout(),
            "mcp" => self.cmd_mcp(rest),
            "hooks" => self.cmd_hooks(rest),
            "ide" => self.cmd_ide(),
            "sandbox" => self.cmd_sandbox(),
            "vim" => self.cmd_vim(rest),
            "terminal-setup" => self.cmd_terminal_setup(),
            "bug" => self.cmd_bug(rest),
            "release-notes" => self.cmd_release_notes(),
            "upgrade" => self.cmd_upgrade(),
            "privacy" => self.cmd_privacy(),
            "install-github-app" => self.cmd_install_github_app(),
            "mobile" => self.cmd_mobile(),
            "teleport" => self.cmd_teleport(),
            "bashes" => self.cmd_background_jobs("bashes").await,
            "jobs" => self.cmd_background_jobs("jobs").await,
            "tools" => self.cmd_tools(),
            "call" => self.cmd_call(rest).await,
            "freefall" => self.cmd_freefall(rest).await,
            "skills" => self.cmd_skills(),
            "skill" => self.cmd_skill(rest),
            "plugins" => self.cmd_plugins(),
            "plugin" => self.cmd_plugin(rest),
            "todos" => self.cmd_todos(),
            "goals" => self.cmd_goals(),
            "agent" => self.cmd_agent(rest).await,
            "agents" => self.cmd_agents(),
            "chat" => self.cmd_chat(rest).await,
            "tasks" => self.cmd_tasks(),
            "task" => self.cmd_task(rest),
            "workspace" => self.cmd_workspace(),
            "ui" => self.cmd_ui(),
            "doctor" => {
                let report = doctor_value(&self.runtime);
                println!("{}", serde_json::to_string_pretty(&report)?);
            }
            _ => println!("Unknown command `/{canonical}`. Type /help for the command list."),
        }
        Ok(Flow::Continue)
    }

    fn cmd_clear(&mut self) {
        self.session.reset();
        match self
            .runtime
            .sessions
            .create_session(&self.runtime.workspace_root, None)
        {
            Ok(record) => {
                self.session_id = record.id.clone();
                self.runtime.sessions.set_current_session(&record.id);
            }
            Err(_) => {}
        }
        self.refresh_system_prompt();
        self.reset_history();
        println!("Started a new chat (system prompt kept).");
    }

    async fn chat_turn(&mut self, input: &str) {
        let mut text_printed = false;
        let mut at_line_start = true;
        let show_thinking = self.show_thinking;

        let result = {
            let mut sink = |event: AgentEvent| match event {
                AgentEvent::TextDelta(text) => {
                    if !text.is_empty() {
                        print!("{text}");
                        let _ = std::io::stdout().flush();
                        text_printed = true;
                        at_line_start = text.ends_with('\n');
                    }
                }
                AgentEvent::ThinkingDelta(text) => {
                    if show_thinking && !text.is_empty() {
                        if !at_line_start {
                            println!();
                            at_line_start = true;
                        }
                        print!("[thinking] {text}");
                        let _ = std::io::stdout().flush();
                    }
                }
                AgentEvent::StepStart(_) => {}
                AgentEvent::ToolStart {
                    tool, arguments, ..
                } => {
                    if !at_line_start {
                        println!();
                        at_line_start = true;
                    }
                    let args = compact_json(&arguments, 180);
                    println!("  ⚙ {tool} {args}");
                    let _ = std::io::stdout().flush();
                }
                AgentEvent::ToolEnd {
                    tool,
                    is_error,
                    output,
                    ..
                } => {
                    let first_line = output
                        .lines()
                        .find(|l| !l.trim().is_empty())
                        .unwrap_or("")
                        .trim();
                    let mark = if is_error { "✗" } else { "✓" };
                    let preview = crate::tools::truncate_chars(first_line, 140).replace('\n', " ");
                    if preview.is_empty() {
                        println!("  {mark} {tool}");
                    } else {
                        println!("  {mark} {tool} → {preview}");
                    }
                    let _ = std::io::stdout().flush();
                    at_line_start = true;
                }
            };
            self.run_agent(input, &mut sink).await
        };

        match result {
            Ok(outcome) => {
                if !at_line_start {
                    println!();
                }
                if !text_printed && !outcome.answer.trim().is_empty() {
                    println!("{}", outcome.answer);
                }
                if outcome.stop_reason == "max_steps" {
                    println!(
                        "(stopped after reaching max steps; send another message to continue)"
                    );
                } else if !outcome.outcome.is_completed() {
                    println!(
                        "(response incomplete: {}; provider termination: {})",
                        outcome.stop_reason,
                        outcome.provider_termination.as_str()
                    );
                }
            }
            Err(e) => {
                if !at_line_start {
                    println!();
                }
                println!("error: {e:#}");
            }
        }
    }

    async fn cmd_compact(&mut self, rest: &str) {
        if self.session.messages.is_empty() {
            println!("Nothing to compact — this conversation has no messages.");
            return;
        }
        let instructions = if rest.trim().is_empty() {
            None
        } else {
            Some(rest.trim())
        };
        let pre_compact = self
            .runtime
            .hooks
            .pre_compact(&self.session_id, self.session.messages.len())
            .await;
        for err in &pre_compact.errors {
            eprintln!("hook warning: {err}");
        }
        if let Some(reason) = &pre_compact.denied {
            println!("Compaction blocked by PreCompact hook: {reason}");
            return;
        }
        let harness = self.runtime.harness.clone();
        let before_messages = self.session.messages.len();
        // The shared context manager honors the session cancellation flag and
        // the configured backend; explicit DSH failures are actionable errors and
        // never silently replaced with an unrelated stdio helper.
        match self
            .session
            .compact_with_options(&harness, instructions, None)
            .await
        {
            Ok(Some(result)) => {
                if !self.session_id.is_empty() {
                    self.session
                        .context
                        .sync_from_messages(&self.session.messages);
                    match self
                        .runtime
                        .sessions
                        .set_context_state(&self.session_id, &self.session.context)
                    {
                        Ok(commit) => {
                            let usage = self.session.usage.clone();
                            self.session.refresh_from(&commit.context, &usage);
                            if !commit.applied {
                                println!("Compaction discarded: the session changed in another process. Run /compact again.");
                                return;
                            }
                        }
                        Err(e) => {
                            self.session.context.context_revision = u64::MAX;
                            println!("Compaction failed: could not save the session: {e:#}");
                            return;
                        }
                    }
                    let _ = self.runtime.sessions.append_event(
                        &self.session_id,
                        "compaction",
                        json!({
                            "before_messages": result.before_messages,
                            "after_messages": result.after_messages,
                            "used_model": result.used_model,
                            "backend": result.backend,
                            "requested_backend": result.requested_backend,
                            "fallback_reason": result.fallback_reason,
                            "degraded": result.degraded,
                            "projection_version": result.projection_version,
                            "source_range": result.source_range,
                            "retained_range": result.retained_range,
                            "model": harness.config().model,
                            "provider": harness.provider_label(),
                            "usage": result.usage,
                            "summary_chars": result.summary.chars().count(),
                        }),
                    );
                }
                self.push_history_snapshot();
                println!(
                    "Compacted conversation: {} messages -> {} via {} (requested {}; projection v{}{}).",
                    result.before_messages,
                    result.after_messages,
                    result.backend,
                    result.requested_backend,
                    result.projection_version,
                    result
                        .fallback_reason
                        .as_ref()
                        .map(|r| format!("; degraded: {r}"))
                        .unwrap_or_default()
                );
                if let Some(range) = &result.source_range {
                    println!(
                        "  source range  : {}{}",
                        range,
                        result
                            .retained_range
                            .as_ref()
                            .map(|r| format!("; retained range {r}"))
                            .unwrap_or_default()
                    );
                }
                println!(
                    "  summary usage : {} tok ({} prompt / {} completion, {} request(s)); model {}",
                    result.usage.total_tokens,
                    result.usage.prompt_tokens,
                    result.usage.completion_tokens,
                    result.usage.requests,
                    harness.config().model
                );
                println!("{}", result.summary);
            }
            Ok(None) => println!("Nothing to compact — this conversation has no messages."),
            Err(failure) if failure.cancelled || self.session.is_cancelled() => {
                println!(
                    "Compaction cancelled; projection unchanged ({} messages).",
                    before_messages
                );
            }
            Err(failure) => {
                if !failure.cancelled && !self.session_id.is_empty() {
                    if let Ok(commit) = self
                        .runtime
                        .sessions
                        .set_context_state(&self.session_id, &self.session.context)
                    {
                        let usage = self.session.usage.clone();
                        self.session.refresh_from(&commit.context, &usage);
                    }
                    let _ = self.runtime.sessions.append_event(
                        &self.session_id,
                        "compaction_failed",
                        json!({
                            "error": failure.message,
                            "projection_version": self.session.context.projection_version,
                        }),
                    );
                }
                println!("Compaction failed: {}", failure.message);
            }
        }
    }

    fn cmd_context(&mut self) {
        let harness = &self.runtime.harness;
        let cfg = harness.config();
        println!("Context for session {}:", self.session_id);
        println!(
            "  model          : {} ({})",
            harness.model_label(),
            harness.provider_label()
        );
        println!(
            "  messages       : {} (bounded by the token budget)",
            self.session.messages.len()
        );
        println!(
            "  estimated use  : ~{} tokens (estimated occupancy; conservative characters/4, not billing)",
            self.session.estimated_tokens()
        );
        let system_overhead =
            crate::context::estimate_text_tokens(&self.session.effective_system_prompt());
        let overhead = self.session.last_overhead_tokens.max(system_overhead);
        let status = self
            .session
            .context_status_with_overhead(&self.runtime.harness.config(), overhead);
        println!(
            "  reported usage : {} total tokens ({} prompt, {} completion across {} requests)",
            self.session.usage.total_tokens,
            self.session.usage.prompt_tokens,
            self.session.usage.completion_tokens,
            self.session.usage.requests
        );
        for line in status.summary_lines() {
            println!("{line}");
        }
        if let Some(last) = &status.last_compaction {
            println!(
                "  summary/model  : {} chars; model {}; provider {}; key {}; snapshot v{}; source {}; retained {}; usage {} tok/{} req",
                last.summary.chars().count(),
                last.model,
                last.provider,
                last.remote_id.as_deref().unwrap_or("-"),
                last.projection_version,
                last.source_range.display(),
                last.retained_range
                    .as_ref()
                    .map(|r| r.display())
                    .unwrap_or_else(|| "none".into()),
                last.usage.total_tokens,
                last.usage.requests
            );
        }
        println!(
            "  system prompt  : {} chars",
            self.session.system_prompt.len()
        );
        println!(
            "  memory files   : {} loaded{}",
            self.project_docs.len(),
            if self.project_docs.is_empty() {
                String::new()
            } else {
                format!(
                    " ({})",
                    self.project_docs
                        .iter()
                        .map(|(p, _)| p
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("file")
                            .to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }
        );
        println!(
            "  integrations   : {} skills, {} plugins, {} tools",
            self.runtime.skills.summaries().len(),
            self.runtime.plugins.list().len(),
            self.runtime.registry.len()
        );
        println!("  provider       : {} @ {}", cfg.model, cfg.base_url);
    }

    fn cmd_status(&self) {
        let harness = &self.runtime.harness;
        let title = self
            .runtime
            .sessions
            .get(&self.session_id)
            .ok()
            .and_then(|r| r.title)
            .unwrap_or_else(|| "(untitled)".into());
        let ff = self.runtime.freefall_status();
        println!("Harness {}", env!("CARGO_PKG_VERSION"));
        println!("workspace  : {}", self.runtime.workspace_root.display());
        for extra in self.runtime.workspace.extra_roots() {
            println!("  extra    : {}", extra.display());
        }
        println!("data dir   : {}", self.runtime.data_dir.display());
        println!("session    : {} — {}", self.session_id, title);
        println!(
            "model      : {} ({})",
            harness.model_label(),
            harness.provider_label()
        );
        println!(
            "permission : {}   plan mode: {}",
            self.permission_mode,
            if self.runtime.task_state.plan_mode() {
                "on"
            } else {
                "off"
            }
        );
        println!(
            "messages   : {}   turns: {}   requests: {}   tool calls: {}",
            self.session.messages.len(),
            self.session.usage.turns,
            self.session.usage.requests,
            self.session.usage.tool_calls
        );
        println!(
            "tokens     : {} total ({} prompt / {} completion)",
            self.session.usage.total_tokens,
            self.session.usage.prompt_tokens,
            self.session.usage.completion_tokens
        );
        println!(
            "tools      : {}   skills: {}   plugins: {}   plans: {}   tasks: {}",
            self.runtime.registry.len(),
            self.runtime.skills.summaries().len(),
            self.runtime.plugins.list().len(),
            self.runtime.plans.list().len(),
            self.runtime.scheduler.list().len()
        );
        println!(
            "freefall   : {}",
            if ff.connected {
                format!("connected ({} tools, {})", ff.tool_count, ff.transport)
            } else {
                format!(
                    "not connected ({})",
                    ff.error.clone().unwrap_or_else(|| "disabled".into())
                )
            }
        );
        println!(
            "output     : style={} thinking={} details={}",
            self.output_style, self.show_thinking, self.show_details
        );
    }

    fn cmd_statusline(&self) {
        let harness = &self.runtime.harness;
        println!(
            "{} | {} | {} | {} msgs | {} tok | ff:{}",
            harness.config().model,
            harness.provider_label(),
            self.session_id,
            self.session.messages.len(),
            self.session.usage.total_tokens,
            if self.runtime.freefall_status().connected {
                "up"
            } else {
                "down"
            }
        );
    }

    fn cmd_usage(&self, kind: &str) {
        let u = &self.session.usage;
        let harness = &self.runtime.harness;
        if kind == "cost" || kind == "extra-usage" {
            println!("Usage/cost for session {}:", self.session_id);
            println!(
                "  model          : {} ({})",
                harness.model_label(),
                harness.provider_label()
            );
            println!(
                "  tokens         : {} total ({} prompt, {} completion)",
                u.total_tokens, u.prompt_tokens, u.completion_tokens
            );
            println!("  model requests : {}", u.requests);
            if harness.is_local() {
                println!("  cost           : local provider — no per-token API charge");
            } else {
                println!(
                    "  cost           : billed by {} for model {}; see your provider dashboard (usage above is reported by the provider)",
                    harness.provider_label(),
                    harness.config().model
                );
            }
            return;
        }
        if kind == "stats" {
            println!("Session statistics:");
            println!("  session        : {}", self.session_id);
            println!("  turns          : {}", u.turns);
            println!("  messages       : {}", self.session.messages.len());
            println!("  model requests : {}", u.requests);
            println!("  tool calls     : {}", u.tool_calls);
            println!(
                "  tokens         : {} total ({} prompt, {} completion)",
                u.total_tokens, u.prompt_tokens, u.completion_tokens
            );
            println!(
                "  estimated ctx  : ~{} tokens",
                self.session.estimated_tokens()
            );
            println!(
                "  tools/skills/plugins: {} / {} / {}",
                self.runtime.registry.len(),
                self.runtime.skills.summaries().len(),
                self.runtime.plugins.list().len()
            );
            let context = &self.session.context;
            println!(
                "  context        : revision {}, {} compaction(s), {} revision conflict(s)",
                context.context_revision,
                context.compactions.len(),
                crate::metrics::revision_conflicts()
            );
            println!(
                "  process        : {} resident, {} active helper(s)",
                crate::metrics::resident_memory_bytes()
                    .map_or("memory unknown".into(), |b| format!("{} MiB", b >> 20)),
                crate::metrics::active_helpers()
            );
            return;
        }
        println!("Token usage for session {}:", self.session_id);
        println!(
            "  total          : {} (prompt {}, completion {})",
            u.total_tokens, u.prompt_tokens, u.completion_tokens
        );
        println!(
            "  requests       : {}   turns: {}   tool calls: {}",
            u.requests, u.turns, u.tool_calls
        );
        println!(
            "  estimated ctx  : ~{} tokens",
            self.session.estimated_tokens()
        );
        if harness.is_local() {
            println!("  billing        : local endpoint (no per-token charge)");
        } else {
            println!("  billing        : provider-reported usage; use /cost for billing notes");
        }
    }

    fn cmd_init(&mut self) {
        let root = self.runtime.workspace_root.clone();
        let agent_file = root.join("AGENTS.md");
        if agent_file.exists() {
            self.reload_project_docs();
            println!(
                "AGENTS.md already exists at {} (loaded into project instructions).",
                agent_file.display()
            );
            return;
        }
        let name = root
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("workspace")
            .to_string();
        let hints = detect_project_hints(&root);
        let mut content = String::new();
        content.push_str("# AGENTS.md\n\n");
        content.push_str("This file provides project instructions for coding agents (Harness, OpenCode, Claude Code style workflows).\n\n");
        content.push_str("## Project\n\n");
        content.push_str(&format!("- Name: {name}\n"));
        content.push_str(&format!("- Workspace: {}\n\n", root.display()));
        content.push_str("## Commands\n\n");
        for hint in &hints {
            content.push_str(&format!("{hint}\n"));
        }
        content.push_str("\n## Working agreements\n\n");
        content.push_str("- Inspect the relevant files before editing; do not invent file contents or command output.\n");
        content
            .push_str("- Keep changes small, focused and consistent with the surrounding code.\n");
        content.push_str("- Run the relevant build/tests/checks before reporting completion.\n");
        content.push_str(
            "- Ask a brief clarifying question only when requirements are genuinely ambiguous.\n",
        );
        match std::fs::write(&agent_file, content) {
            Ok(()) => {
                self.reload_project_docs();
                println!(
                    "Created {} with project instructions.",
                    agent_file.display()
                );
                println!(
                    "Edit it, or use `/memory add <note>` to append guidance for future turns."
                );
            }
            Err(e) => println!("error writing {}: {e:#}", agent_file.display()),
        }
    }

    fn cmd_memory(&mut self, rest: &str) {
        let mut parts = rest.splitn(2, char::is_whitespace);
        let action = parts.next().unwrap_or("show").to_ascii_lowercase();
        let arg = parts.next().unwrap_or("").trim();
        match action.as_str() {
            "" | "show" | "list" => {
                if self.project_docs.is_empty() {
                    println!(
                        "No project memory files loaded. Checked AGENTS.md, CLAUDE.md, HARNESS.md, .harness/AGENTS.md, .claude/CLAUDE.md and .opencode/AGENTS.md under:"
                    );
                    for r in self.runtime.workspace.roots() {
                        println!("  {}", r.display());
                    }
                    println!("Run /init to create AGENTS.md.");
                } else {
                    println!("Project memory files loaded into the system prompt:");
                    for (path, text) in &self.project_docs {
                        let preview = text
                            .lines()
                            .find(|l| !l.trim().is_empty())
                            .unwrap_or("")
                            .trim();
                        println!(
                            "  {} ({} chars) — {}",
                            path.display(),
                            text.chars().count(),
                            crate::tools::truncate_chars(preview, 90)
                        );
                    }
                }
            }
            "reload" | "refresh" => {
                self.reload_project_docs();
                println!(
                    "Reloaded {} project memory file(s).",
                    self.project_docs.len()
                );
            }
            "add" | "append" => {
                if arg.is_empty() {
                    println!("usage: /memory add <text>");
                    return;
                }
                let path = self.runtime.workspace_root.join("AGENTS.md");
                let mut existing = std::fs::read_to_string(&path).unwrap_or_default();
                if existing.trim().is_empty() {
                    existing.push_str("# AGENTS.md\n\n");
                }
                if !existing.ends_with('\n') {
                    existing.push('\n');
                }
                existing.push_str(&format!("- {arg}\n"));
                match std::fs::write(&path, existing) {
                    Ok(()) => {
                        self.reload_project_docs();
                        println!("Added memory note to {}.", path.display());
                    }
                    Err(e) => println!("error writing {}: {e:#}", path.display()),
                }
            }
            "edit" | "path" | "paths" => {
                let path = self.runtime.workspace_root.join("AGENTS.md");
                println!("Memory file: {}", path.display());
                println!("Global/project candidates are also read from CLAUDE.md, HARNESS.md and hidden agent directories.");
                println!("Edit the file with your editor and run `/memory reload`.");
            }
            _ => println!("usage: /memory [show|reload|add <text>|edit|path]"),
        }
    }

    fn cmd_add_dir(&mut self, rest: &str) {
        let arg = rest.trim();
        if arg.is_empty() {
            println!("Workspace roots:");
            for root in self.runtime.workspace.roots() {
                println!("  {}", root.display());
            }
            println!("usage: /add-dir <path>");
            return;
        }
        let raw = PathBuf::from(arg);
        let mut candidate: Option<PathBuf> = None;
        if raw.is_absolute() {
            candidate = Some(raw);
        } else {
            if let Ok(cwd) = std::env::current_dir() {
                let p = cwd.join(&raw);
                if p.is_dir() {
                    candidate = Some(p);
                }
            }
            if candidate.is_none() {
                let p = self.runtime.workspace_root.join(&raw);
                if p.is_dir() {
                    candidate = Some(p);
                }
            }
        }
        let Some(candidate) = candidate else {
            println!("error: directory `{arg}` not found (relative paths are checked against the current directory and workspace root)");
            return;
        };
        match self.runtime.workspace.add_root(&candidate) {
            Ok(canon) => {
                self.reload_project_docs();
                println!("Added directory to workspace access: {}", canon.display());
                self.session.add_system_note(&format!(
                    "Additional directory added to the workspace: {} (absolute paths under it are accessible to file tools).",
                    canon.display()
                ));
            }
            Err(e) => println!("error: {e:#}"),
        }
    }

    fn cmd_permissions(&mut self, rest: &str) {
        let arg = rest.trim();
        if arg.is_empty() {
            println!("permission mode: {}", self.permission_mode);
            println!(
                "plan mode      : {}",
                if self.runtime.task_state.plan_mode() {
                    "on"
                } else {
                    "off"
                }
            );
            println!("available modes:");
            println!("  default              ask normally (default)");
            println!("  acceptEdits / auto   accept file edits automatically (workspace write)");
            println!("  plan                 plan first; exit_plan_mode is required before edits");
            println!("  readOnly             restrict workflow to inspection");
            println!("  bypassPermissions    skip permission prompts (use with care)");
            println!("usage: /permissions <mode>");
            return;
        }
        self.set_permission_mode(arg);
    }

    fn cmd_plan_mode(&mut self, rest: &str) {
        let arg = rest.trim().to_ascii_lowercase();
        match arg.as_str() {
            "" => println!(
                "plan mode: {}",
                if self.runtime.task_state.plan_mode() {
                    "on"
                } else {
                    "off"
                }
            ),
            "on" | "true" | "1" | "yes" => {
                self.apply_permission_mode(PermissionMode::Plan);
                println!("plan mode: on (the agent can present a plan with exit_plan_mode)");
            }
            "off" | "false" | "0" | "no" => {
                if self.permission_mode == "plan" {
                    self.apply_permission_mode(PermissionMode::Default);
                } else {
                    self.runtime.task_state.set_plan_mode(false);
                }
                println!("plan mode: off");
            }
            _ => println!("usage: /plan-mode [on|off]"),
        }
    }

    fn cmd_plan(&mut self, rest: &str) {
        let topic = if rest.is_empty() { None } else { Some(rest) };
        match self.runtime.plans.open_code_plan(topic, None) {
            Ok(plan) => {
                println!("Opened code plan: {}", plan.title);
                println!(
                    "  file:   {}",
                    self.runtime.workspace_root.join(&plan.path).display()
                );
                println!();
                println!("{}", plan.content);
            }
            Err(e) => println!("error: {e:#}"),
        }
    }

    fn print_plans(&self) {
        let plans = self.runtime.plans.list();
        if plans.is_empty() {
            println!("No saved plans. Run /plan <topic> to create one.");
        } else {
            for p in plans {
                println!(
                    "  {}  {}  ({})",
                    p.created_at.format("%Y-%m-%d %H:%M"),
                    p.title,
                    p.path
                );
            }
        }
    }

    async fn cmd_review(&mut self, rest: &str, security: bool) {
        let root = self.runtime.workspace_root.clone();
        let mut details = String::new();
        if let Ok(out) = std::process::Command::new("git")
            .args(["diff", "--stat"])
            .current_dir(&root)
            .output()
        {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                if !text.trim().is_empty() {
                    details.push_str("Git diff stat:\n");
                    details.push_str(&crate::tools::truncate_chars(text.trim(), 4_000));
                    details.push('\n');
                }
            }
        }
        if let Ok(out) = std::process::Command::new("git")
            .args(["diff", "--"])
            .current_dir(&root)
            .output()
        {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                if !text.trim().is_empty() {
                    details.push_str("\nGit diff:\n");
                    details.push_str(&crate::tools::truncate_chars(text.trim(), 20_000));
                    details.push('\n');
                }
            }
        }
        let target = if rest.trim().is_empty() {
            "the current workspace changes".to_string()
        } else {
            rest.trim().to_string()
        };
        let kind = if security {
            "security review"
        } else {
            "code review"
        };
        let prompt = if security {
            format!(
                "Please perform a focused security review of {target}. Inspect the relevant files and diffs, then list concrete security findings with file paths, severity and suggested fixes. If no issues are found, say so explicitly.\n\n{details}"
            )
        } else {
            format!(
                "Please perform a focused code review of {target}. Inspect the relevant files and diffs, then report concrete bugs, risks and improvements with file paths and suggested fixes.\n\n{details}"
            )
        };
        println!("Starting {kind}...");
        self.chat_turn(&prompt).await;
    }

    fn cmd_pr_comments(&self, rest: &str) {
        let target = rest.trim();
        let pr = if target.is_empty() {
            "the current branch's PR".to_string()
        } else {
            target.to_string()
        };
        println!("PR comment workflow for {pr}:");
        if crate::cli::which("gh").is_some() {
            println!("  gh pr view {pr} --comments");
            println!("  Then ask the agent to address the review comments, or run `!gh pr view {pr} --comments`.");
        } else {
            println!("  GitHub CLI (`gh`) is not installed; paste PR comments into a chat message for the agent to address.");
        }
    }

    fn cmd_checkpoint(&mut self, rest: &str) {
        let label = if rest.trim().is_empty() {
            "manual".to_string()
        } else {
            rest.trim().to_string()
        };
        let (pre, skipped) = match self
            .checkpoints
            .capture(&self.session_id, &self.runtime.workspace_root)
        {
            Ok(v) => v,
            Err(e) => {
                println!("error creating checkpoint: {e:#}");
                return;
            }
        };
        let count = pre.len();
        match self.checkpoints.create(
            &self.session_id,
            &label,
            false,
            pre,
            skipped.clone(),
            self.session.messages.clone(),
            Some(self.session.context.turn_refs()),
        ) {
            Ok(cp) => {
                self.last_checkpoint_id = Some(cp.id.clone());
                if !self.session_id.is_empty() {
                    let _ = self.runtime.sessions.append_event(
                        &self.session_id,
                        "checkpoint",
                        json!({"id": cp.id, "label": cp.label, "auto": false}),
                    );
                }
                println!(
                    "Created checkpoint {} ({}): {} file(s) snapshotted, {} message(s) saved.{}",
                    cp.id,
                    cp.label,
                    count,
                    cp.messages.len(),
                    if skipped.is_empty() {
                        String::new()
                    } else {
                        format!(
                            " Skipped {} unsupported/large entr{}.",
                            skipped.len(),
                            if skipped.len() == 1 { "y" } else { "ies" }
                        )
                    }
                );
                println!("Use `/rollback {}` (files only) or `/rollback {} --all` (files + conversation).", cp.id, cp.id);
            }
            Err(e) => println!("error creating checkpoint: {e:#}"),
        }
    }

    fn print_rollback_plan(&self, plan: &crate::checkpoints::RestorePlan) {
        if !plan.skipped.is_empty() {
            println!(
                "  skipped unsupported entries: {}",
                crate::tools::truncate_chars(&plan.skipped.join(", "), 300)
            );
        }
        for action in &plan.actions {
            let note = match (&action.conflict, &action.reason) {
                (true, Some(reason)) => format!("  [CONFLICT: {reason}]"),
                (true, None) => "  [CONFLICT]".to_string(),
                _ => String::new(),
            };
            println!("  {:<7} {}{}", action.kind, action.path, note);
        }
    }

    fn cmd_rollback(&mut self, rest: &str) {
        let mut preview = false;
        let mut files = false;
        let mut conversation = false;
        let mut force = false;
        let mut id_arg: Option<String> = None;
        for token in rest.split_whitespace() {
            match token {
                "--preview" | "-p" => preview = true,
                "--files" | "--file" => files = true,
                "--conversation" | "--chat" => conversation = true,
                "--all" | "--combined" | "--both" => {
                    files = true;
                    conversation = true;
                }
                "--force" | "-f" => force = true,
                other if other.starts_with('-') => {
                    println!("unknown /rollback option `{other}` (use --files, --conversation, --all, --preview, --force)");
                    return;
                }
                other => {
                    if id_arg.is_some() {
                        println!("usage: /rollback [checkpoint-id] [--files|--conversation|--all] [--preview] [--force]");
                        return;
                    }
                    id_arg = Some(other.to_string());
                }
            }
        }
        if !files && !conversation {
            files = true;
        }
        let cp = match &id_arg {
            Some(id) => match self.checkpoints.load(&self.session_id, id) {
                Ok(cp) => cp,
                Err(e) => {
                    println!("error loading checkpoint {id}: {e:#}");
                    return;
                }
            },
            None => match self.checkpoints.latest(&self.session_id) {
                Some(cp) => cp,
                None => {
                    println!("No checkpoints for this session yet. Run /checkpoint or complete a turn first.");
                    return;
                }
            },
        };
        if let Some(journal) = self.checkpoints.pending_restore(&self.session_id) {
            if let Some(path) = journal.get("journal").and_then(Value::as_str) {
                println!(
                    "note: a previous restore was interrupted (journal {}, status {}); rerun with --force to retry.",
                    path,
                    journal.get("status").and_then(Value::as_str).unwrap_or("partial")
                );
            }
        }
        let mut file_summary: Option<(usize, usize)> = None;
        if files {
            let plan = match crate::checkpoints::plan_restore(&cp, &self.runtime.workspace_root) {
                Ok(plan) => plan,
                Err(e) => {
                    println!("error planning rollback: {e:#}");
                    return;
                }
            };
            println!(
                "Rollback plan for checkpoint {} ({}): {} file action(s), {} conflict(s).",
                cp.id,
                if cp.auto {
                    "auto turn checkpoint"
                } else {
                    "manual checkpoint"
                },
                plan.actions.len(),
                plan.conflicts
            );
            self.print_rollback_plan(&plan);
            if preview {
                return;
            }
            if plan.conflicts > 0 && !force {
                println!(
                    "Rollback blocked: {} file(s) were edited after the checkpoint ({}/turn). Review the preview above, preserve manual edits or rerun with `--force` to overwrite them.",
                    plan.conflicts,
                    if cp.auto { "turn" } else { "checkpoint" }
                );
                return;
            }
            if !plan.actions.is_empty() {
                if let Some(journal) = self.checkpoints.pending_restore(&self.session_id) {
                    if !force {
                        println!(
                            "Rollback blocked: a previous restore was interrupted (journal {}, status {}). Rerun with `--force` to retry.",
                            journal.get("journal").and_then(Value::as_str).unwrap_or("(unknown)"),
                            journal.get("status").and_then(Value::as_str).unwrap_or("partial")
                        );
                        return;
                    }
                }
                // Recovery point before applying any restore.
                let recovery = match self
                    .checkpoints
                    .capture(&self.session_id, &self.runtime.workspace_root)
                {
                    Ok((pre, skipped)) => self.checkpoints.create(
                        &self.session_id,
                        &format!("before rollback to {}", cp.id),
                        false,
                        pre,
                        skipped,
                        self.session.messages.clone(),
                        Some(self.session.context.turn_refs()),
                    ),
                    Err(e) => Err(e),
                };
                let recovery_id = match recovery {
                    Ok(cp_recovery) => cp_recovery.id,
                    Err(e) => {
                        println!("error creating recovery point (rollback aborted): {e:#}");
                        return;
                    }
                };
                let journal = self
                    .checkpoints
                    .restore_journal_path(&self.session_id, &cp.id);
                match crate::checkpoints::apply_restore(
                    &self.runtime.workspace_root,
                    &cp,
                    &plan,
                    force,
                    Some(&journal),
                ) {
                    Ok(summary) => {
                        println!(
                            "Restored checkpoint {}: {} file(s) restored/recreated, {} deleted. Recovery point: {}.",
                            cp.id, summary.restored, summary.deleted, recovery_id
                        );
                        file_summary = Some((summary.restored, summary.deleted));
                    }
                    Err(e) => {
                        println!("error applying rollback: {e:#}");
                        println!("Recovery point {} was created before the attempt; use /rollback --preview for current state.", recovery_id);
                        return;
                    }
                }
            } else {
                println!(
                    "No workspace file changes to restore for checkpoint {}.",
                    cp.id
                );
            }
        }
        if conversation {
            let known: HashSet<String> = self.session.context.turn_refs().into_iter().collect();
            match &cp.turn_refs {
                // Rewind by turn so committed history survives even when the
                // conversation was compacted in between.
                Some(refs) if refs.iter().all(|r| known.contains(r)) => {
                    let mut target = self.session.context.clone();
                    target.retain_history(|e| match &e.turn_ref {
                        Some(r) => refs.contains(r),
                        None => true,
                    });
                    self.switch_conversation(self.session.context.clone(), target);
                }
                _ => {
                    self.session.messages = cp.messages.clone();
                    self.persist_conversation_state();
                    self.session.context.context_revision = u64::MAX;
                    self.refresh_session();
                }
            }
            let restored = self.session.messages.len();
            self.reset_history();
            println!(
                "Restored conversation to {} message(s) from checkpoint {}.",
                restored, cp.id
            );
        }
        if !self.session_id.is_empty() && (file_summary.is_some() || conversation) {
            let _ = self.runtime.sessions.append_event(
                &self.session_id,
                "rollback",
                json!({
                    "checkpoint_id": cp.id,
                    "files": files,
                    "conversation": conversation,
                    "force": force,
                    "restored": file_summary.map(|(r, _)| r).unwrap_or(0),
                    "deleted": file_summary.map(|(_, d)| d).unwrap_or(0),
                }),
            );
        }
    }

    fn cmd_undo(&mut self, rest: &str) {
        let n = rest
            .trim()
            .parse::<usize>()
            .ok()
            .filter(|n| *n > 0)
            .unwrap_or(1);
        if self.history.is_empty() || self.history_pos == 0 {
            // Fall back to removing user turns if history has not recorded a snapshot yet.
            let mut target = self.session.context.clone();
            let removed = target.rewind_turns(n);
            if removed == 0 {
                println!("Nothing to undo.");
            } else {
                self.switch_conversation(self.session.context.clone(), target);
                println!(
                    "Undid {removed} turn(s); {} message(s) remain.",
                    self.session.messages.len()
                );
                let _ = self.runtime.sessions.append_event(
                    &self.session_id,
                    "undo",
                    json!({"turns": removed}),
                );
            }
            return;
        }
        let steps = n.min(self.history_pos);
        let from = self.history[self.history_pos].clone();
        self.history_pos -= steps;
        self.switch_conversation(from, self.history[self.history_pos].clone());
        println!(
            "Undid {steps} step(s); restored {} message(s) in the conversation.",
            self.session.messages.len()
        );
        let _ = self.runtime.sessions.append_event(
            &self.session_id,
            "undo",
            json!({"steps": steps, "position": self.history_pos}),
        );
    }

    fn cmd_redo(&mut self) {
        if self.history.is_empty() || self.history_pos + 1 >= self.history.len() {
            println!("Nothing to redo.");
            return;
        }
        let from = self.history[self.history_pos].clone();
        self.history_pos += 1;
        self.switch_conversation(from, self.history[self.history_pos].clone());
        println!(
            "Redid step; restored {} message(s) in the conversation.",
            self.session.messages.len()
        );
        let _ = self.runtime.sessions.append_event(
            &self.session_id,
            "redo",
            json!({"position": self.history_pos}),
        );
    }

    fn cmd_fork(&mut self) {
        let title = format!(
            "Fork of {}",
            self.runtime
                .sessions
                .get(&self.session_id)
                .ok()
                .and_then(|r| r.title)
                .unwrap_or_else(|| self.session_id.clone())
        );
        match self.runtime.sessions.fork_session(
            &self.session_id,
            &self.runtime.workspace_root,
            Some(&title),
        ) {
            Ok(record) => {
                let copied = record.messages.len();
                self.session_id = record.id.clone();
                self.session.usage = Default::default();
                self.runtime.sessions.set_current_session(&record.id);
                self.emit_diag(&format!(
                    "Forked session {} -> {} ({} message(s) copied).",
                    title, record.id, copied
                ));
                self.reset_history();
            }
            Err(e) => println!("error forking session: {e:#}"),
        }
    }

    fn cmd_rename(&mut self, rest: &str) {
        let title = rest.trim();
        if title.is_empty() {
            let current = self
                .runtime
                .sessions
                .get(&self.session_id)
                .ok()
                .and_then(|r| r.title);
            println!(
                "Session {} title: {}",
                self.session_id,
                current.as_deref().unwrap_or("(untitled)")
            );
            println!("usage: /rename <title>");
            return;
        }
        match self
            .runtime
            .sessions
            .rename_session(&self.session_id, title)
        {
            Ok(record) => println!("Renamed session {} to \"{}\".", record.id, title),
            Err(e) => println!("error renaming session: {e:#}"),
        }
    }

    fn cmd_sessions(&self) {
        let sessions = self.runtime.sessions.list_sessions(None, false, 15, 0);
        if sessions.is_empty() {
            println!("No persisted sessions yet.");
        } else {
            for s in sessions {
                let marker = if s["id"].as_str() == Some(self.session_id.as_str()) {
                    "*"
                } else {
                    " "
                };
                println!(
                    "{marker} {}  {}  ({} messages)  {}",
                    s["id"].as_str().unwrap_or("?"),
                    s["updated_at"].as_str().unwrap_or(""),
                    s["message_count"].as_u64().unwrap_or(0),
                    crate::tools::truncate_chars(s["title"].as_str().unwrap_or("(untitled)"), 70)
                );
            }
            println!("current session: {}", self.session_id);
            println!("Use `/resume <session-id-or-prefix>` to load a session.");
        }
    }

    fn cmd_resume(&mut self, rest: &str) {
        let query = rest.trim();
        if query.is_empty() {
            self.cmd_sessions();
            return;
        }
        let record: Result<SessionRecord> = match self.runtime.sessions.get(query) {
            Ok(record) => Ok(record),
            Err(_) => {
                let all = self.runtime.sessions.list_sessions(None, false, 500, 0);
                let needle = query.to_ascii_lowercase();
                let matches: Vec<String> = all
                    .iter()
                    .filter_map(|s| s["id"].as_str())
                    .filter(|id| id.to_ascii_lowercase().starts_with(&needle))
                    .map(str::to_string)
                    .collect();
                if matches.len() == 1 {
                    self.runtime.sessions.get(&matches[0])
                } else if matches.len() > 1 {
                    println!(
                        "Ambiguous session prefix `{query}` matches: {}",
                        matches.join(", ")
                    );
                    return;
                } else {
                    Err(anyhow::anyhow!("no session matches `{query}`"))
                }
            }
        };
        match record {
            Ok(record) => {
                self.load_session_record(&record);
                println!(
                    "Resumed session {} (\"{}\", {} messages).",
                    record.id,
                    record.title.as_deref().unwrap_or("(untitled)"),
                    self.session.messages.len()
                );
            }
            Err(e) => println!("error resuming session: {e:#}"),
        }
    }

    fn cmd_export(&mut self, rest: &str) {
        let mut rest = rest.trim().to_string();
        let mut json_format = false;
        let had_reasoning_flag = rest.contains("--include-reasoning");
        if rest.contains("--include-reasoning") {
            rest = rest.replace("--include-reasoning", " ");
            rest = rest.trim().to_string();
        }
        if let Some(stripped) = rest.strip_prefix("--json") {
            json_format = true;
            rest = stripped.trim().to_string();
        }
        if rest.ends_with(".json") {
            json_format = true;
        }
        let body = if json_format {
            let include_reasoning = had_reasoning_flag;
            let record = self.runtime.sessions.get(&self.session_id).ok();
            let mut value = json!({
                "session_id": self.session_id,
                "workspace": self.runtime.workspace_root,
                "model": self.runtime.harness.model_label(),
                "exported_at": chrono::Utc::now().to_rfc3339(),
                "messages": self.session.messages,
                "record": record,
            });
            if !include_reasoning {
                strip_reasoning_fields(&mut value);
            }
            serde_json::to_string_pretty(&value).unwrap_or_default()
        } else {
            render_transcript_markdown(
                &self.session_id,
                &self.runtime.workspace_root,
                &self.runtime.harness.model_label(),
                &self.session.messages,
            )
        };
        if rest == "-" {
            print!("{body}");
            if !body.ends_with('\n') {
                println!();
            }
            return;
        }
        let target = if rest.is_empty() {
            self.runtime.workspace_root.join(format!(
                "harness-session-{}.md",
                sanitize_filename(&self.session_id)
            ))
        } else {
            let p = expand_tilde(&rest);
            if p.is_absolute() {
                p
            } else {
                self.runtime.workspace_root.join(p)
            }
        };
        if let Some(parent) = target.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                println!("error creating {}: {e:#}", parent.display());
                return;
            }
        }
        match std::fs::write(&target, body) {
            Ok(()) => {
                println!(
                    "Exported session {} to {}",
                    self.session_id,
                    target.display()
                );
                let _ = self.runtime.sessions.append_event(
                    &self.session_id,
                    "export",
                    json!({"path": target.display().to_string(), "format": if json_format {"json"} else {"markdown"}}),
                );
            }
            Err(e) => println!("error writing {}: {e:#}", target.display()),
        }
    }

    fn share_path(&self) -> PathBuf {
        self.runtime
            .data_dir
            .join("shares")
            .join(format!("{}.md", sanitize_filename(&self.session_id)))
    }

    fn cmd_share(&mut self, rest: &str) {
        let path = if rest.trim().is_empty() {
            self.share_path()
        } else {
            let p = expand_tilde(rest.trim());
            if p.is_absolute() {
                p
            } else {
                self.runtime.workspace_root.join(p)
            }
        };
        let body = render_transcript_markdown(
            &self.session_id,
            &self.runtime.workspace_root,
            &self.runtime.harness.model_label(),
            &self.session.messages,
        );
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        match std::fs::write(&path, body) {
            Ok(()) => {
                println!("Share bundle saved locally: {}", path.display());
                println!("This build has no remote sharing service; send that file to share the transcript.");
                let _ = self.runtime.sessions.append_event(
                    &self.session_id,
                    "share",
                    json!({"path": path.display().to_string()}),
                );
            }
            Err(e) => println!("error writing share bundle: {e:#}"),
        }
    }

    fn cmd_unshare(&mut self) {
        let path = self.share_path();
        if path.exists() {
            match std::fs::remove_file(&path) {
                Ok(()) => {
                    println!("Removed share bundle: {}", path.display());
                    let _ =
                        self.runtime
                            .sessions
                            .append_event(&self.session_id, "unshare", json!({}));
                }
                Err(e) => println!("error removing share bundle: {e:#}"),
            }
        } else {
            println!(
                "No share bundle exists for this session ({}).",
                path.display()
            );
        }
    }

    fn cmd_copy(&self, rest: &str) {
        let n = rest
            .trim()
            .parse::<usize>()
            .ok()
            .filter(|n| *n > 0)
            .unwrap_or(1);
        let replies: Vec<String> = self
            .session
            .messages
            .iter()
            .rev()
            .filter(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))
            .filter_map(|m| m.get("content").and_then(Value::as_str).map(str::to_string))
            .filter(|s| !s.trim().is_empty())
            .collect();
        let Some(text) = replies.get(n - 1) else {
            println!(
                "No assistant reply #{n} to copy (found {} replies).",
                replies.len()
            );
            return;
        };
        if try_copy_to_clipboard(text) {
            println!(
                "Copied assistant reply #{n} to clipboard ({} chars).",
                text.chars().count()
            );
        } else {
            println!("Clipboard utility unavailable; assistant reply #{n}:");
            println!("{text}");
        }
    }

    fn cmd_timeline(&self, rest: &str) {
        let limit = rest
            .trim()
            .parse::<usize>()
            .ok()
            .filter(|n| *n > 0)
            .unwrap_or(40);
        match self.runtime.sessions.get(&self.session_id) {
            Ok(record) => {
                if record.events.is_empty() {
                    println!("No persisted events for session {} yet.", self.session_id);
                    return;
                }
                let start = record.events.len().saturating_sub(limit);
                for ev in &record.events[start..] {
                    let summary = if ev.data.is_null() {
                        String::new()
                    } else {
                        crate::tools::truncate_chars(&ev.data.to_string().replace('\n', " "), 140)
                    };
                    println!(
                        "  #{:<4} {:<16} {}  {}",
                        ev.seq,
                        ev.kind,
                        ev.timestamp.format("%Y-%m-%d %H:%M:%S"),
                        summary
                    );
                }
                println!(
                    "{} event(s) total for session {}.",
                    record.events.len(),
                    record.id
                );
            }
            Err(e) => println!("error reading timeline: {e:#}"),
        }
    }

    fn cmd_editor(&self, rest: &str) {
        let editor = std::env::var("VISUAL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                std::env::var("EDITOR")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| "vi".into());
        let path = if rest.trim().is_empty() {
            self.runtime.workspace_root.clone()
        } else {
            let p = expand_tilde(rest.trim());
            if p.is_absolute() {
                p
            } else {
                self.runtime.workspace_root.join(p)
            }
        };
        println!("Editor: {editor}");
        println!("Target: {}", path.display());
        if std::io::stdin().is_terminal() {
            println!("This CLI runs inside your terminal: open `{editor} {}` in another pane (or Ctrl+Z/`fg` to return).", path.display());
        } else {
            println!("Run `{editor} {}` in your terminal; interactive editor launch is skipped for piped input.", path.display());
        }
    }

    fn cmd_system(&mut self, rest: &str) {
        if rest.is_empty() {
            println!("System prompt:\n{}", self.session.system_prompt);
        } else {
            self.base_system_prompt = rest.to_string();
            self.refresh_system_prompt();
            println!("System prompt updated (project memory files remain appended).");
        }
    }

    fn cmd_output_style(&mut self, rest: &str) {
        let arg = rest.trim().to_ascii_lowercase();
        if arg.is_empty() {
            println!("output style: {}", self.output_style);
            println!("available styles: default, concise, explanatory");
            return;
        }
        match arg.as_str() {
            "default" | "concise" | "explanatory" => {
                self.output_style = arg;
                self.refresh_system_prompt();
                println!("output style set to {}.", self.output_style);
            }
            _ => println!("unknown output style `{arg}` (use default, concise or explanatory)"),
        }
    }

    fn cmd_goal(&self, rest: &str) {
        let objective = rest.trim();
        if objective.is_empty() {
            self.cmd_goals();
            return;
        }
        match self.runtime.goals.create(objective, None) {
            Ok(goal) => {
                println!(
                    "Created goal {} [{}]: {}",
                    goal.id, goal.status, goal.objective
                );
                println!("The agent can update it with update_goal; /goals shows its status.");
            }
            Err(e) => println!("error creating goal: {e:#}"),
        }
    }

    async fn cmd_loop(&mut self, rest: &str) {
        let rest = rest.trim();
        if rest.is_empty() {
            println!("usage: /loop [interval] <prompt>   e.g. /loop 5m check the build");
            println!("Default interval is 10m; intervals use s, m, h or d suffixes (e.g. 30s, 5m, 2h, 1d).");
            return;
        }
        let (secs, prompt) = match rest.split_once(char::is_whitespace) {
            Some((first, tail)) if parse_loop_interval(first).is_some() => {
                (parse_loop_interval(first).unwrap(), tail.trim())
            }
            _ => (600, rest),
        };
        if prompt.is_empty() {
            println!("usage: /loop [interval] <prompt>   e.g. /loop 5m check the build");
            return;
        }
        if secs < 1 {
            println!("error: interval must be at least 1 second");
            return;
        }
        if !self.runtime.registry.contains("schedule_create") {
            println!("Scheduled tasks are not available in this build.");
            return;
        }
        let title = format!(
            "Loop: {}",
            crate::tools::truncate_chars(&prompt.replace('\n', " "), 80)
        );
        match self
            .runtime
            .registry
            .call(
                "schedule_create",
                json!({
                    "title": title,
                    "prompt": prompt,
                    "every_secs": secs,
                    "target": "this_session",
                }),
            )
            .await
        {
            Ok(res) if !res.is_error => {
                println!(
                    "Scheduled recurring loop every {}.",
                    format_loop_interval(secs)
                );
                println!("{}", crate::tools::truncate_chars(&res.joined_text(), 1200));
            }
            Ok(res) => println!("error scheduling loop: {}", res.joined_text()),
            Err(e) => println!("error scheduling loop: {e:#}"),
        }
    }

    async fn cmd_worktree(&mut self, rest: &str) {
        let rest = rest.trim();
        if rest.is_empty() {
            println!("workspace : {}", self.runtime.workspace_root.display());
            println!("usage: /worktree <name> [from]   enter or create a git worktree");
            println!("       /worktree exit            return to the source checkout");
            return;
        }
        let mut parts = rest.split_whitespace();
        let first = parts.next().unwrap_or("");
        if matches!(
            first.to_ascii_lowercase().as_str(),
            "exit" | "leave" | "back"
        ) {
            match self.runtime.registry.call("exit_worktree", json!({})).await {
                Ok(res) if !res.is_error => println!("{}", res.joined_text()),
                Ok(res) => println!("error: {}", res.joined_text()),
                Err(e) => println!("error: {e:#}"),
            }
            return;
        }
        let mut args = json!({"name": first});
        if let Some(from) = parts.next() {
            args["from"] = json!(from);
        }
        match self.runtime.registry.call("enter_worktree", args).await {
            Ok(res) if !res.is_error => println!("{}", res.joined_text()),
            Ok(res) => println!("error: {}", res.joined_text()),
            Err(e) => println!("error: {e:#}"),
        }
    }

    fn cmd_effort(&mut self, rest: &str) {
        let current = self
            .runtime
            .harness
            .config()
            .reasoning_effort
            .clone()
            .unwrap_or_else(|| "auto".into());
        let arg = rest.trim().to_ascii_lowercase();
        if arg.is_empty() {
            println!("reasoning effort: {current}");
            println!("usage: /effort <low|medium|high|auto>");
            return;
        }
        match arg.as_str() {
            "low" | "minimal" | "medium" | "high" | "xhigh" | "max" => {
                let value = if arg == "minimal" {
                    "low"
                } else {
                    arg.as_str()
                };
                self.runtime.harness.set_reasoning_effort(Some(value));
                println!("reasoning effort set to {value}.");
            }
            "none" => {
                self.runtime.harness.set_reasoning_effort(Some("none"));
                println!("reasoning effort set to none.");
            }
            "auto" | "default" | "reset" => {
                self.runtime.harness.set_reasoning_effort(None);
                println!("reasoning effort reset to provider default (auto).");
            }
            _ => println!("usage: /effort <low|medium|high|auto>"),
        }
    }

    fn cmd_fast(&self, rest: &str) {
        let arg = rest.trim().to_ascii_lowercase();
        if arg.is_empty() || matches!(arg.as_str(), "on" | "off") {
            println!(
                "fast mode: not a separate switch in Harness — latency follows the active model."
            );
            println!(
                "Active model: {} ({}). Use `/model` to pick a smaller/faster local model or `/thinking off` for less output.",
                self.runtime.harness.model_label(),
                self.runtime.harness.provider_label()
            );
        } else {
            println!("usage: /fast");
        }
    }

    fn cmd_remote_control(&self) {
        println!("Remote control / remote clients:");
        println!(
            "  HTTP MCP : `harness serve-http --addr {}`  (POST /mcp, GET /health)",
            self.runtime.config.http_addr
        );
        println!(
            "  Token    : {}",
            if self.runtime.config.http_token.is_some() {
                "configured (http_token)"
            } else {
                "not set — configure http_token before exposing beyond localhost"
            }
        );
        println!("  Desktop  : `harness-ui` opens the local window; this build has no hosted remote-control service.");
    }

    fn cmd_voice(&self) {
        println!("Voice input is not bundled with this local build. Use your terminal/OS dictation to type into the prompt.");
        println!("For spoken output, use `/speak` to print the last assistant reply for your screen reader or TTS tool.");
    }

    fn cmd_theme(&self, rest: &str) {
        let prefs = read_ui_json(&self.runtime.data_dir);
        let current = prefs
            .get("theme")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("system");
        let arg = rest.trim().to_ascii_lowercase();
        if arg.is_empty() {
            println!("theme: {current}");
            println!("usage: /theme <light|dark|system>  (also /themes)");
            return;
        }
        let normalized = match arg.as_str() {
            "light" | "day" | "l" => "light",
            "dark" | "night" | "d" => "dark",
            "system" | "auto" | "default" => "system",
            _ => {
                println!(
                    "unknown theme `{}` (use light, dark or system)",
                    rest.trim()
                );
                return;
            }
        };
        match update_ui_json(&self.runtime.data_dir, &[("theme", json!(normalized))]) {
            Ok(()) => println!(
                "theme set to {normalized} (applies next time the desktop UI window opens)."
            ),
            Err(e) => println!("error saving UI theme: {e:#}"),
        }
    }

    fn cmd_details(&self, rest: &str) {
        let prefs = read_ui_json(&self.runtime.data_dir);
        let current = prefs
            .get("work_details")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let arg = rest.trim().to_ascii_lowercase();
        match arg.as_str() {
            "" => println!(
                "work details: {} (usage: /details on|off)",
                if current { "on" } else { "off" }
            ),
            "on" | "true" | "1" | "yes" | "show" => {
                match update_ui_json(&self.runtime.data_dir, &[("work_details", json!(true))]) {
                    Ok(()) => println!("work details: on"),
                    Err(e) => println!("error saving UI preferences: {e:#}"),
                }
            }
            "off" | "false" | "0" | "no" | "hide" => {
                match update_ui_json(&self.runtime.data_dir, &[("work_details", json!(false))]) {
                    Ok(()) => println!("work details: off"),
                    Err(e) => println!("error saving UI preferences: {e:#}"),
                }
            }
            _ => println!("usage: /details [on|off]"),
        }
    }

    fn cmd_thinking(&mut self, rest: &str) {
        let arg = rest.trim().to_ascii_lowercase();
        match arg.as_str() {
            "" | "toggle" => {
                self.show_thinking = !self.show_thinking;
                println!(
                    "thinking display: {}",
                    if self.show_thinking { "on" } else { "off" }
                );
            }
            "on" | "true" | "1" | "yes" => {
                self.show_thinking = true;
                println!("thinking display: on");
            }
            "off" | "false" | "0" | "no" => {
                self.show_thinking = false;
                println!("thinking display: off");
            }
            _ => println!("usage: /thinking [on|off]"),
        }
    }

    fn cmd_speak(&self) {
        match self.session.last_assistant_text() {
            Some(text) => println!("{text}"),
            None => println!("No assistant response to speak yet."),
        }
    }

    async fn cmd_connect(&mut self, rest: &str) {
        let arg = rest.trim();
        if arg.is_empty() {
            let cfg = self.runtime.harness.config();
            println!("provider : {}", self.runtime.harness.provider_label());
            println!("endpoint : {}", cfg.base_url);
            println!("model    : {}", cfg.model);
            println!(
                "api key  : {}",
                if self.runtime.harness.api_key().is_some() {
                    "set"
                } else {
                    "not set"
                }
            );
            println!("usage: /connect <base_url> [model]  or  /connect local|deepseek");
            return;
        }
        let lower = arg.to_ascii_lowercase();
        match lower.as_str() {
            "local" | "ollama" => {
                let base = self.runtime.config.harness.base_url.clone();
                let url = if crate::tools::harness::is_local_url(&base) {
                    base
                } else {
                    "http://127.0.0.1:11434/v1".to_string()
                };
                self.connect_provider(&url).await;
            }
            "deepseek" => {
                self.runtime.harness.set_api_key(None);
                self.runtime
                    .harness
                    .set_provider("https://api.deepseek.com/v1", None, None);
                self.connect_provider("https://api.deepseek.com/v1").await;
            }
            _ => self.connect_provider(arg).await,
        }
    }

    async fn connect_provider(&mut self, spec: &str) {
        let mut parts = spec.split_whitespace();
        let first = parts.next().unwrap_or("");
        let second = parts.next();
        let harness = self.runtime.harness.clone();
        if first.starts_with("http://") || first.starts_with("https://") {
            harness.set_provider(first, second, None);
        } else {
            println!("unknown provider `{spec}` (use local, deepseek or an http(s) base_url)");
            return;
        }
        match harness.ensure_ready().await {
            Ok(()) => println!(
                "Provider set to {} ({})",
                harness.model_label(),
                harness.provider_label()
            ),
            Err(e) => println!("Provider set to {first}, but it is not ready: {e:#}"),
        }
    }

    fn cmd_login(&mut self, rest: &str) {
        let key = rest.trim();
        if key.is_empty() {
            println!(
                "API key: {}",
                if self.runtime.harness.api_key().is_some() {
                    "set for this process"
                } else {
                    "not set"
                }
            );
            println!("usage: /login <api_key>   (sets the key for this process only; use DEEPSEEK_API_KEY or config for persistence)");
            return;
        }
        self.runtime.harness.set_api_key(Some(key));
        println!(
            "API key set for this process ({}).",
            self.runtime.harness.provider_label()
        );
    }

    fn cmd_logout(&mut self) {
        self.runtime.harness.set_api_key(None);
        println!("API key cleared for this process.");
    }

    fn cmd_mcp(&self, rest: &str) {
        let cfg = &self.runtime.config;
        if rest.eq_ignore_ascii_case("tools") || rest.eq_ignore_ascii_case("list") {
            self.cmd_tools();
            return;
        }
        println!("Harness MCP server:");
        println!("  stdio      : `harness serve-stdio`");
        println!(
            "  http       : `harness serve-http --addr {}`  (POST /mcp, GET /health)",
            cfg.http_addr
        );
        println!(
            "  http token : {}",
            if cfg.http_token.is_some() {
                "configured"
            } else {
                "not set"
            }
        );
        println!(
            "  freefall   : {}",
            if self.runtime.freefall_status().connected {
                "connected"
            } else {
                "not connected"
            }
        );
        println!(
            "  tools      : {} enabled of {} registered (use /tools or /mcp tools)",
            self.runtime.registry.names().len(),
            self.runtime.registry.all_names().len()
        );
        println!(
            "  plugins    : {} discovered (commands: {})",
            self.runtime.plugins.list().len(),
            self.runtime.plugins.commands().len()
        );
        let connectors = self.runtime.connectors.list();
        println!(
            "  connectors : {} configured (shared with UI Connectors tab and `mcp_connector`)",
            connectors.len()
        );
        for c in connectors {
            let name = c["name"].as_str().unwrap_or("?");
            let transport = c["transport"].as_str().unwrap_or("stdio");
            let enabled = c["enabled"].as_bool().unwrap_or(true);
            let connected = c["connected"].as_bool().unwrap_or(false);
            let tools = c["tool_count"].as_u64().unwrap_or(0);
            let status = if !enabled {
                "disabled".to_string()
            } else if connected {
                format!("connected ({tools} tools)")
            } else {
                format!(
                    "not connected{}",
                    c["error"]
                        .as_str()
                        .map(|e| format!(": {e}"))
                        .unwrap_or_default()
                )
            };
            println!("    - {name} [{transport}] {status}");
        }
    }

    fn cmd_hooks(&mut self, rest: &str) {
        let arg = rest.trim().to_ascii_lowercase();
        if arg == "trust" {
            match self.runtime.hooks.trust_project() {
                Ok(()) => println!(
                    "Trusted lifecycle hooks for workspace {} (saved in {}).",
                    self.runtime.hooks.workspace_root().display(),
                    self.runtime.data_dir.join("hooks_trust.json").display()
                ),
                Err(e) => println!("error trusting hooks: {e:#}"),
            }
        } else if arg == "untrust" {
            match self.runtime.hooks.untrust_project() {
                Ok(()) => println!("Project lifecycle hooks are now untrusted and inert."),
                Err(e) => println!("error untrusting hooks: {e:#}"),
            }
        } else if arg == "reload" {
            self.runtime.hooks.reload();
            println!("Reloaded lifecycle hook configuration.");
        } else if !arg.is_empty() {
            println!("usage: /hooks [trust|untrust|reload]");
        }

        println!("Lifecycle hooks (.claude/settings.json / .harness/settings.json):");
        println!(
            "  trusted workspace : {}",
            if self.runtime.hooks.is_trusted() {
                "yes"
            } else {
                "no (inert until trusted)"
            }
        );
        println!(
            "  supported events  : {}",
            crate::hooks::HookEvent::supported().join(", ")
        );
        let sources = self.runtime.hooks.sources();
        if sources.is_empty() {
            println!("  sources           : (none configured in this workspace)");
        } else {
            for src in &sources {
                println!(
                    "  source {} : {} command(s), events [{}]",
                    src.path,
                    src.commands,
                    src.events.join(", ")
                );
                for err in &src.errors {
                    println!("    error: {err}");
                }
                for unsupported in &src.unsupported_events {
                    println!("    skipped: {unsupported}");
                }
            }
        }
        if let Some(reason) = self.runtime.hooks.skip_reason() {
            println!("  skip reason       : {reason}");
        }
        let active = self.runtime.hooks.commands();
        if !active.is_empty() {
            println!("  active hooks ({}):", active.len());
            for cmd in active {
                println!(
                    "    [{}] matcher={:?} timeout={}s source={} :: {}",
                    cmd.event.as_str(),
                    cmd.matcher,
                    cmd.timeout_secs,
                    cmd.source,
                    crate::tools::truncate_chars(&cmd.command.replace('\n', " "), 120)
                );
            }
        }
        println!("  manage            : /hooks trust | /hooks untrust | /hooks reload   (or HARNESS_TRUST_PROJECT_HOOKS=1)");

        println!();
        println!("Hotkeys:");
        println!("  {:<22} open_code_plan", self.runtime.hotkey.display());
        println!("Plugin slash commands:");
        let commands = self.runtime.plugins.commands();
        if commands.is_empty() {
            println!("  (none — plugin.json commands appear here)");
        } else {
            for (name, (cmd, plugin)) in commands {
                println!(
                    "  /{:<22} [{}] {}",
                    name,
                    plugin,
                    crate::tools::truncate_chars(&cmd.description, 80)
                );
            }
        }
        println!("Shell escape: prefix a line with `!` to run it with the bash tool.");
    }

    fn cmd_ide(&self) {
        if cfg!(feature = "ui") {
            println!(
                "Open the desktop IDE with `harness-ui` or `harness ui` (workspace: {}).",
                self.runtime.workspace_root.display()
            );
        } else {
            println!("This binary was built without the desktop UI; rebuild with default features for `harness-ui`.");
        }
    }

    fn cmd_sandbox(&self) {
        println!("sandbox roots:");
        for root in self.runtime.workspace.roots() {
            println!("  {}", root.display());
        }
        println!(
            "shell tool : {}",
            if self.runtime.config.shell_enabled {
                "enabled"
            } else {
                "disabled"
            }
        );
        println!("permission : {}", self.permission_mode);
        println!(
            "plan mode  : {}",
            if self.runtime.task_state.plan_mode() {
                "on"
            } else {
                "off"
            }
        );
        println!("file tools are restricted to the roots above (symlinks and `..` are resolved and checked).");
    }

    fn cmd_vim(&mut self, rest: &str) {
        let arg = rest.trim().to_ascii_lowercase();
        match arg.as_str() {
            "" => println!(
                "vim mode: {} (usage: /vim on|off)",
                if self.vim_mode { "on" } else { "off" }
            ),
            "on" | "true" | "1" | "yes" => {
                self.vim_mode = true;
                println!(
                    "vim mode: on (this terminal line editor still uses system readline bindings)"
                );
            }
            "off" | "false" | "0" | "no" => {
                self.vim_mode = false;
                println!("vim mode: off");
            }
            _ => println!("usage: /vim [on|off]"),
        }
    }

    fn cmd_terminal_setup(&self) {
        println!("Terminal setup:");
        println!(
            "  shell     : {}",
            std::env::var("SHELL").unwrap_or_else(|_| "unknown".into())
        );
        println!(
            "  term      : {}",
            std::env::var("TERM").unwrap_or_else(|_| "unknown".into())
        );
        println!(
            "  editor    : {}",
            std::env::var("VISUAL")
                .or_else(|_| std::env::var("EDITOR"))
                .unwrap_or_else(|_| "vi".into())
        );
        println!("  stdin tty : {}", std::io::stdin().is_terminal());
        println!("The CLI uses rustyline for history/editing on TTYs; no extra terminal setup is required.");
    }

    fn cmd_bug(&self, rest: &str) {
        let report = doctor_value(&self.runtime);
        let dir = self.runtime.data_dir.join("reports");
        let _ = std::fs::create_dir_all(&dir);
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
        let path = dir.join(format!("bug-{stamp}.md"));
        let mut body = String::new();
        body.push_str("# Harness bug report\n\n");
        if !rest.trim().is_empty() {
            body.push_str("## Description\n\n");
            body.push_str(rest.trim());
            body.push_str("\n\n");
        }
        body.push_str("## Diagnostics\n\n```json\n");
        body.push_str(&serde_json::to_string_pretty(&report).unwrap_or_default());
        body.push_str("\n```\n");
        match std::fs::write(&path, body) {
            Ok(()) => println!("Wrote bug report with diagnostics to {}", path.display()),
            Err(e) => println!("error writing bug report: {e:#}"),
        }
    }

    fn cmd_release_notes(&self) {
        println!("Harness {} — release notes", env!("CARGO_PKG_VERSION"));
        println!("  * Claude Code / OpenCode compatible slash commands and CLI formats");
        println!("  * Streaming agent chat with MCP tools, local Ollama support and token usage tracking");
        println!("  * Freefall desktop tools, Ann Harness skills and plugins");
        println!("  * Scheduled tasks, forked agents, code plans and the desktop IDE window");
    }

    fn cmd_upgrade(&self) {
        println!(
            "Harness {} is installed from source in this workspace.",
            env!("CARGO_PKG_VERSION")
        );
        println!("To update: rebuild (`cargo build --release`) and run `./scripts/install.sh` from the project directory.");
    }

    fn cmd_privacy(&self) {
        println!("Privacy & local data:");
        println!("  data dir : {}", self.runtime.data_dir.display());
        println!(
            "  sessions : {}",
            self.runtime.sessions.sessions_dir().display()
        );
        println!(
            "  config   : stored locally (see /workspace); API keys are never written by /login"
        );
        println!("  network  : only the configured model endpoint, web search, and Freefall when enabled are contacted.");
    }

    fn cmd_install_github_app(&self) {
        println!("GitHub App installation is managed from the GitHub website/CLI, not bundled in this build.");
        println!("Install `gh` (https://cli.github.com) and use `!gh auth login` or `/pr-comments` for PR workflows.");
    }

    fn cmd_mobile(&self) {
        println!("No mobile companion app is bundled with this local build. Use `harness serve-http` to expose the MCP endpoint to remote clients you trust.");
    }

    fn cmd_teleport(&self) {
        println!("Teleport/session transfer is local-only: use `/export` and `/resume` to move a session between workspaces.");
    }

    async fn cmd_background_jobs(&self, kind: &str) {
        if !self.runtime.registry.contains("job_list") {
            println!("Background shell jobs are disabled in this build/config.");
            return;
        }
        match self.runtime.registry.call("job_list", json!({})).await {
            Ok(res) => {
                let text = res.joined_text();
                if text.trim().is_empty() || text.trim() == "[]" {
                    println!(
                        "No background {} in this session.",
                        if kind == "bashes" { "bashes" } else { "jobs" }
                    );
                } else {
                    println!("{text}");
                }
            }
            Err(e) => println!("error listing background jobs: {e:#}"),
        }
    }

    fn cmd_tools(&self) {
        let descriptors = self.runtime.registry.descriptors();
        println!(
            "{} tools (workspace: {}):",
            descriptors.len(),
            self.runtime.workspace_root.display()
        );
        for d in &descriptors {
            if d.name == "deepseek_agent" {
                continue;
            }
            let first = d.description.lines().next().unwrap_or("");
            println!("  {:<22} {}", d.name, first);
        }
        let disabled = self
            .runtime
            .registry
            .all_names()
            .len()
            .saturating_sub(descriptors.len());
        if disabled > 0 {
            println!("({disabled} tool(s) disabled — enable/disable them on the desktop Tools page or Plugins settings)");
        }
    }

    async fn cmd_call(&mut self, rest: &str) {
        if rest.is_empty() {
            println!("usage: /call <tool> [json-args]");
            return;
        }
        let (tool, args_text) = match rest.split_once(char::is_whitespace) {
            Some((t, a)) => (t, a.trim()),
            None => (rest, ""),
        };
        let args: Value = if args_text.is_empty() {
            json!({})
        } else {
            match serde_json::from_str(args_text) {
                Ok(v) => v,
                Err(e) => {
                    println!("invalid JSON arguments: {e}");
                    return;
                }
            }
        };
        match self.runtime.registry.call(tool, args).await {
            Ok(result) => {
                if result.is_error {
                    println!("error: {}", result.joined_text());
                } else {
                    println!("{}", result.joined_text());
                }
            }
            Err(e) => println!("error: {e:#}"),
        }
    }

    async fn cmd_freefall(&mut self, rest: &str) {
        if rest.eq_ignore_ascii_case("connect") || rest.eq_ignore_ascii_case("reconnect") {
            println!("Connecting to Freefall...");
            let status = self.runtime.reconnect_freefall().await;
            let ff = self.runtime.freefall_status();
            if ff.connected {
                println!(
                    "Freefall connected: {} tools via {}",
                    ff.tool_count, ff.transport
                );
                self.session.add_system_note(&format!(
                    "Freefall desktop tools are now connected ({} tools); freefall_* tools are available.",
                    ff.tool_count
                ));
            } else {
                println!(
                    "Freefall not connected: {}",
                    status.error.unwrap_or_else(|| "unknown error".into())
                );
            }
        } else {
            let ff = self.runtime.freefall_status();
            println!(
                "freefall  : {}",
                if ff.enabled { "enabled" } else { "disabled" }
            );
            println!("connected : {}", ff.connected);
            println!("transport : {}", ff.transport);
            println!("tools     : {}", ff.tool_count);
            println!(
                "socket    : {} ({})",
                crate::tools::freefall::session_socket_path(self.runtime.config.freefall.port)
                    .display(),
                if ff.session_socket_present {
                    "present"
                } else {
                    "absent"
                }
            );
            if let Some(err) = &ff.error {
                println!("error     : {err}");
            }
            let names: Vec<String> = self
                .runtime
                .registry
                .names()
                .into_iter()
                .filter(|n| n.starts_with("freefall_"))
                .collect();
            if !names.is_empty() {
                println!("registered: {}", names.join(", "));
            }
            println!("Use `/freefall connect` to retry after starting the Freefall client.");
        }
    }

    fn cmd_skills(&self) {
        let summaries = self.runtime.skills.summaries();
        if summaries.is_empty() {
            println!("No skills discovered. Add SKILL.md bundles under .harness/skills, .dsh/skills, .agents/skills or ~/.agents/skills.");
        } else {
            println!("{} skills:", summaries.len());
            for s in summaries {
                let mut flags = Vec::new();
                if s.invocation.model_invocable {
                    flags.push("model");
                }
                if s.invocation.user_invocable {
                    flags.push("user");
                }
                println!(
                    "  {:<28} [{}] ({}, rank {}) {}",
                    s.name,
                    flags.join("+"),
                    s.provider,
                    s.rank,
                    crate::tools::truncate_chars(&s.description.replace('\n', " "), 90)
                );
            }
            println!("Use /skill <name> to load one, or mention /name in a message.");
        }
        let disabled = self.runtime.skills.disabled_names().len();
        if disabled > 0 {
            println!(
                "({disabled} skill(s) disabled — enable or add skills on the desktop Skills page)"
            );
        }
    }

    fn cmd_skill(&mut self, rest: &str) {
        if rest.is_empty() {
            println!("usage: /skill <name>");
            return;
        }
        match crate::skills::load_for_cli(&self.runtime.skills, rest) {
            Ok(block) => {
                println!("{}", crate::tools::truncate_chars(&block, 12_000));
                self.session
                    .messages
                    .push(json!({"role": "system", "content": block}));
                if !self.session_id.is_empty() {
                    let _ = self.runtime.sessions.append_event(
                        &self.session_id,
                        "skill_invocation",
                        json!({"skill": rest.trim()}),
                    );
                }
            }
            Err(e) => println!("error: {e:#}"),
        }
    }

    fn cmd_plugins(&self) {
        let plugins = self.runtime.plugins.list();
        if plugins.is_empty() {
            println!("No plugins discovered. Add a plugin.json under <data_dir>/plugins, .harness/plugins or ~/.harness/plugins.");
        } else {
            for p in plugins {
                println!(
                    "  {:<24} {} v{}  enabled={}  tools=[{}]  skills=[{}]  commands=[{}]",
                    p["name"].as_str().unwrap_or("?"),
                    if p["active"].as_bool().unwrap_or(false) {
                        "active"
                    } else {
                        "inactive"
                    },
                    p["version"].as_str().unwrap_or("0"),
                    p["enabled"].as_bool().unwrap_or(false),
                    p["tools"]
                        .as_array()
                        .map(|a| a
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(", "))
                        .unwrap_or_default(),
                    p["skills"]
                        .as_array()
                        .map(|a| a
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(", "))
                        .unwrap_or_default(),
                    p["commands"]
                        .as_array()
                        .map(|a| a
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(", "))
                        .unwrap_or_default(),
                );
            }
        }
    }

    fn cmd_plugin(&mut self, rest: &str) {
        let mut parts = rest.splitn(2, char::is_whitespace);
        let action = parts.next().unwrap_or("").to_ascii_lowercase();
        let target = parts.next().unwrap_or("").trim();
        match action.as_str() {
            "on" | "enable" | "off" | "disable" if !target.is_empty() => {
                let enabled = matches!(action.as_str(), "on" | "enable");
                match self.runtime.plugins.set_enabled(target, enabled) {
                    Ok(_) => {
                        self.runtime
                            .plugins
                            .apply(&self.runtime.registry, &self.runtime.skills);
                        println!(
                            "Plugin `{target}` {}",
                            if enabled { "enabled" } else { "disabled" }
                        );
                    }
                    Err(e) => println!("error: {e:#}"),
                }
            }
            "install" | "add" if !target.is_empty() => {
                match self.runtime.plugins.install_bundle(target, true) {
                    Ok(result) => {
                        let name = result["bundle"].as_str().unwrap_or(target).to_string();
                        self.runtime
                            .plugins
                            .apply(&self.runtime.registry, &self.runtime.skills);
                        println!("Installed plugin bundle `{name}`.");
                    }
                    Err(e) => println!("error installing plugin: {e:#}"),
                }
            }
            "remove" | "uninstall" | "del" if !target.is_empty() => {
                match self.runtime.plugins.remove_bundle(target) {
                    Ok(name) => {
                        self.runtime
                            .plugins
                            .apply(&self.runtime.registry, &self.runtime.skills);
                        println!("Removed plugin bundle `{name}`.");
                    }
                    Err(e) => println!("error removing plugin: {e:#}"),
                }
            }
            "list" | "" => self.cmd_plugins(),
            _ => println!(
                "usage: /plugin on|off <name> | install <path-or-url> | remove <name> | list"
            ),
        }
    }

    fn cmd_todos(&self) {
        let todos = self.runtime.task_state.todos();
        if todos.is_empty() {
            println!("No todos. Ask the agent to use todo_write.");
        } else {
            for t in todos {
                let mark = match t.status.as_str() {
                    "completed" => "[x]",
                    "in_progress" => "[~]",
                    _ => "[ ]",
                };
                println!("  {mark} {} ({})", t.content, t.status);
            }
        }
    }

    fn cmd_goals(&self) {
        match self.runtime.goals.current() {
            Some(goal) => {
                println!("goal {} [{}] rev {}", goal.id, goal.status, goal.revision);
                println!("  objective: {}", goal.objective);
                println!(
                    "  rounds: {}{}",
                    goal.rounds,
                    goal.max_goal_rounds
                        .map(|m| format!("/{m}"))
                        .unwrap_or_default()
                );
                if let Some(reason) = &goal.blocked_reason {
                    println!("  blocked: {reason}");
                }
            }
            None => println!("No active goal. Ask the agent to use create_goal."),
        }
    }

    fn cmd_agents(&self) {
        let runs = self.runtime.agents.list();
        if runs.is_empty() {
            println!("No agent runs in this session.");
        } else {
            for r in runs {
                println!(
                    "  {}  {:<9}  {}  {}",
                    &r.id[..8.min(r.id.len())],
                    format!("{:?}", r.state),
                    r.name.clone().unwrap_or_else(|| "-".into()),
                    crate::tools::truncate_chars(&r.prompt, 60).replace('\n', " ")
                );
            }
        }
    }

    async fn cmd_agent(&mut self, rest: &str) {
        let mode = rest.trim().to_ascii_lowercase();
        if mode == "plan" || mode == "plan-mode" {
            self.apply_permission_mode(PermissionMode::Plan);
            println!(
                "agent mode: plan (plan mode on; the agent presents plans via exit_plan_mode)"
            );
            return;
        }
        if mode == "build" || mode == "code" || mode == "default" {
            if self.permission_mode == "plan" {
                self.apply_permission_mode(PermissionMode::Default);
            } else {
                self.runtime.task_state.set_plan_mode(false);
            }
            println!("agent mode: build (plan mode off)");
            return;
        }
        if rest.is_empty() {
            println!("usage: /agent <prompt>   (or /agent plan|build to switch mode; /agents lists runs)");
            return;
        }
        println!("Forking agent...");
        match self.runtime.agents.fork(AgentRequest::new(rest)).await {
            Ok(info) => {
                let timeout = std::time::Duration::from_secs(
                    self.runtime.agents.config().timeout_secs.max(1) + 5,
                );
                match self.runtime.agents.wait(&info.id, timeout).await {
                    Ok(done) => {
                        let raw = self.runtime.agents.output(&done.id).unwrap_or_default();
                        println!(
                            "agent {} finished: {:?} (exit code: {:?})",
                            done.id, done.state, done.exit_code
                        );
                        if let Some(err) = &done.error {
                            println!("  note: {err}");
                        }
                        let summary = crate::agent_orchestration::summarize_agent_output(&raw);
                        println!("{}", crate::tools::truncate_chars(&summary, 20_000));
                        if done.state != AgentState::Completed {
                            println!(
                                "(raw output tail)\n{}",
                                crate::tools::truncate_chars(&raw, 4000)
                            );
                        }
                    }
                    Err(e) => println!("error waiting for agent: {e:#}"),
                }
            }
            Err(e) => println!("error: {e:#}"),
        }
    }

    async fn cmd_chat(&mut self, rest: &str) {
        if rest.is_empty() {
            println!("usage: /chat <prompt>");
            return;
        }
        let messages = vec![json!({"role": "user", "content": rest})];
        match self
            .runtime
            .harness
            .chat(messages, None, None, None, None)
            .await
        {
            Ok(resp) => println!("{}", resp.content.unwrap_or_default()),
            Err(e) => println!("error: {e:#}"),
        }
    }

    fn cmd_tasks(&self) {
        let tasks = self.runtime.scheduler.list();
        if tasks.is_empty() {
            println!("No scheduled tasks. Ask the agent to use schedule_create.");
        } else {
            for t in tasks {
                println!(
                    "  {}  {}  [{}]  runs={}  next={}  last_ok={}",
                    t.id,
                    t.name,
                    t.schedule.describe(),
                    t.run_count,
                    t.next_run
                        .map(|n| n.to_rfc3339())
                        .unwrap_or_else(|| "-".into()),
                    t.last_ok
                        .map(|b| b.to_string())
                        .unwrap_or_else(|| "-".into()),
                );
                if let Some(out) = &t.last_output {
                    println!(
                        "      last output: {}",
                        crate::tools::truncate_chars(out, 200).replace('\n', " ")
                    );
                }
            }
        }
    }

    fn cmd_task(&mut self, rest: &str) {
        let mut parts = rest.splitn(2, char::is_whitespace);
        let action = parts.next().unwrap_or("").to_ascii_lowercase();
        let id = parts.next().unwrap_or("").trim();
        if id.is_empty() {
            println!("usage: /task run|del|on|off <id>");
            return;
        }
        let outcome: Result<String> = match action.as_str() {
            "run" => self
                .runtime
                .scheduler
                .run_now(id)
                .map(|t| format!("Triggered task {}", t.name)),
            "del" | "delete" | "rm" => self
                .runtime
                .scheduler
                .delete(id)
                .map(|t| format!("Deleted task {}", t.name)),
            "on" | "enable" => self
                .runtime
                .scheduler
                .set_enabled(id, true)
                .map(|t| format!("Enabled task {}", t.name)),
            "off" | "disable" => self
                .runtime
                .scheduler
                .set_enabled(id, false)
                .map(|t| format!("Disabled task {}", t.name)),
            _ => Err(anyhow::anyhow!(
                "unknown /task action `{action}` (use run, del, on, off)"
            )),
        };
        match outcome {
            Ok(msg) => println!("{msg}"),
            Err(e) => println!("error: {e:#}"),
        }
    }

    fn cmd_workspace(&self) {
        println!("workspace : {}", self.runtime.workspace_root.display());
        for extra in self.runtime.workspace.extra_roots() {
            println!("  extra   : {}", extra.display());
        }
        println!("data dir  : {}", self.runtime.data_dir.display());
        println!(
            "model     : {} ({})",
            self.runtime.harness.model_label(),
            self.runtime.harness.provider_label()
        );
        println!("tools     : {}", self.runtime.registry.len());
        let ff = self.runtime.freefall_status();
        println!(
            "freefall  : {}",
            if ff.connected {
                format!("connected ({} tools, {})", ff.tool_count, ff.transport)
            } else {
                format!(
                    "not connected ({})",
                    ff.error.clone().unwrap_or_else(|| "disabled".into())
                )
            }
        );
        println!("plans     : {}", self.runtime.plans.list().len());
        println!("schedules : {}", self.runtime.scheduler.list().len());
        println!("skills    : {}", self.runtime.skills.summaries().len());
        println!("plugins   : {}", self.runtime.plugins.list().len());
        println!("session   : {}", self.session_id);
        println!("messages  : {}", self.session.messages.len());
        println!(
            "hotkey    : {} -> open_code_plan",
            self.runtime.hotkey.display()
        );
    }

    fn cmd_ui(&self) {
        if cfg!(feature = "ui") {
            println!("Quit this shell (`/quit`) and run `harness-ui` (or `harness ui`) to open the Harness window, or launch it from your app menu.");
        } else {
            println!("This binary was built without the desktop UI. Rebuild with `cargo build` (UI is a default feature), or keep using this CLI.");
        }
    }

    async fn cmd_model(&mut self, rest: &str) {
        if rest.is_empty() {
            self.print_models(true).await;
            return;
        }
        let wanted = rest.trim();
        let harness = self.runtime.harness.clone();
        let lower = wanted.to_ascii_lowercase();
        // Claude Code / OpenCode conveniences.
        if lower == "reset" || lower == "default" {
            let default_model = self.default_model.clone();
            harness.set_model(&default_model);
            println!(
                "Model reset to default: {default_model} ({})",
                harness.provider_label()
            );
            return;
        }
        if lower == "local" || lower == "ollama" {
            let models = harness.list_models().await.unwrap_or_default();
            let local = self.runtime.config.harness.model.clone();
            let chosen = models
                .iter()
                .find(|m| m.as_str() == local)
                .cloned()
                .or_else(|| models.first().cloned());
            if let Some(m) = chosen {
                harness.set_model(&m);
                println!("Switched model to {m} ({})", harness.provider_label());
            } else {
                harness.set_model(&local);
                println!("Model set to `{local}` (local provider)");
            }
            return;
        }
        // Strip provider prefixes like `ollama/`, `openai:`, `deepseek/`.
        let candidate = strip_model_provider_prefix(wanted);
        match harness.list_models().await {
            Ok(models) => {
                if let Some(model) = models
                    .iter()
                    .find(|m| m.as_str() == candidate)
                    .or_else(|| models.iter().find(|m| m.eq_ignore_ascii_case(candidate)))
                    .cloned()
                {
                    harness.set_model(&model);
                    println!("Switched model to {model} ({})", harness.provider_label());
                    return;
                }
                // Claude family aliases (`opus`, `sonnet`, `haiku`) and partial matches.
                if let Some(model) = best_model_match(candidate, &models) {
                    harness.set_model(&model);
                    println!("Switched model to {model} ({})", harness.provider_label());
                    return;
                }
                let suggestions = suggest_models(candidate, &models);
                if !suggestions.is_empty() {
                    println!(
                        "model `{wanted}` was not found. Did you mean {}?",
                        suggestions
                            .iter()
                            .map(|s| format!("`{s}`"))
                            .collect::<Vec<_>>()
                            .join(" or ")
                    );
                } else {
                    println!(
                        "model `{wanted}` was not found on {}.",
                        harness.config().base_url
                    );
                }
                println!("available models: {}", models.join(", "));
                println!("usage: /model <name>");
            }
            Err(e) => {
                // Provider not reachable right now: still remember the choice.
                harness.set_model(candidate);
                println!("Model set to `{candidate}` (could not verify with provider: {e:#})");
            }
        }
    }

    async fn print_models(&mut self, show_header: bool) {
        let harness = self.runtime.harness.clone();
        if show_header {
            println!("model    : {}", harness.model_label());
            println!("provider : {}", harness.provider_label());
        }
        match harness.list_models().await {
            Ok(models) => {
                let current = harness.config().model;
                for m in models {
                    let mark = if m == current { "*" } else { " " };
                    println!("  {mark} {m}");
                }
            }
            Err(e) => println!("available models unavailable: {e:#}"),
        }
    }

    async fn cmd_provider(&mut self, rest: &str) {
        let harness = self.runtime.harness.clone();
        let rest = rest.trim();
        if rest.is_empty() {
            let cfg = harness.config();
            println!("endpoint : {}", cfg.base_url);
            println!("model    : {}", cfg.model);
            println!("provider : {}", harness.provider_label());
            println!(
                "usage: /provider <base_url> [model]  |  /provider local|ollama|deepseek [model]"
            );
            return;
        }
        let mut parts = rest.split_whitespace();
        let first = parts.next().unwrap_or("");
        let model = parts.next();
        let lower = first.to_ascii_lowercase();
        let url = match lower.as_str() {
            "local" | "ollama" => {
                let base = self.runtime.config.harness.base_url.clone();
                if crate::tools::harness::is_local_url(&base) {
                    base
                } else {
                    "http://127.0.0.1:11434/v1".to_string()
                }
            }
            "deepseek" => "https://api.deepseek.com/v1".to_string(),
            _ => first.to_string(),
        };
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            println!(
                "invalid endpoint `{first}` (expected local, ollama, deepseek or an http(s) URL)"
            );
            return;
        }
        harness.set_provider(&url, model, None);
        match harness.ensure_ready().await {
            Ok(()) => println!(
                "Provider set to {} ({})",
                harness.model_label(),
                harness.provider_label()
            ),
            Err(e) => println!("Provider set to {url}, but it is not ready: {e:#}"),
        }
    }

    async fn cmd_config(&mut self, rest: &str) {
        let rest = rest.trim();
        if rest.is_empty() || rest.eq_ignore_ascii_case("show") || rest.eq_ignore_ascii_case("list")
        {
            match serde_json::to_string_pretty(&self.runtime.config.redacted_json()) {
                Ok(text) => println!("{text}"),
                Err(e) => println!("error serializing config: {e}"),
            }
            return;
        }
        let mut parts = rest.splitn(3, char::is_whitespace);
        let action = parts.next().unwrap_or("").to_ascii_lowercase();
        match action.as_str() {
            "get" | "show" => {
                let key = parts.next().unwrap_or("").trim().to_ascii_lowercase();
                let harness = &self.runtime.harness;
                let cfg = harness.config();
                match key.as_str() {
                    "model" => println!("{}", cfg.model),
                    "base_url" | "base-url" | "endpoint" | "url" => println!("{}", cfg.base_url),
                    "provider" => println!("{}", harness.provider_label()),
                    "api_key" | "api-key" => println!(
                        "{}",
                        if harness.api_key().is_some() { "<set>" } else { "<unset>" }
                    ),
                    "workspace" | "workspace_root" => println!("{}", self.runtime.workspace_root.display()),
                    "data_dir" | "data-dir" => println!("{}", self.runtime.data_dir.display()),
                    "shell_enabled" => println!("{}", self.runtime.config.shell_enabled),
                    "http_addr" | "http-addr" => println!("{}", self.runtime.config.http_addr),
                    "theme" => println!(
                        "{}",
                        read_ui_json(&self.runtime.data_dir)
                            .get("theme")
                            .and_then(Value::as_str)
                            .unwrap_or("system")
                    ),
                    "language" => println!(
                        "{}",
                        read_ui_json(&self.runtime.data_dir)
                            .get("language")
                            .and_then(Value::as_str)
                            .unwrap_or("English")
                    ),
                    "permission" => println!("{}", self.permission_mode),
                    "output_style" | "output-style" => println!("{}", self.output_style),
                    _ => println!("unknown config key `{key}` (try: model, base_url, provider, api_key, workspace, data_dir, shell_enabled, http_addr, theme, permission, output_style)"),
                }
            }
            "set" => {
                let key = parts.next().unwrap_or("").trim();
                let value = parts.next().unwrap_or("").trim();
                if key.is_empty() || value.is_empty() {
                    println!("usage: /config set <key> <value>");
                    return;
                }
                match key.to_ascii_lowercase().as_str() {
                    "model" => {
                        self.runtime.harness.set_model(value);
                        println!("model set to `{}`", self.runtime.harness.config().model);
                    }
                    "base_url" | "base-url" | "endpoint" | "url" => {
                        self.runtime.harness.set_provider(value, None, None);
                        match self.runtime.harness.ensure_ready().await {
                            Ok(()) => println!(
                                "provider set to {} ({})",
                                self.runtime.harness.model_label(),
                                self.runtime.harness.provider_label()
                            ),
                            Err(e) => println!("provider set to {value}, but not ready: {e:#}"),
                        }
                    }
                    "api_key" | "api-key" => {
                        self.runtime.harness.set_api_key(Some(value));
                        println!("API key updated for this process.");
                    }
                    "permission" => self.set_permission_mode(value),
                    "theme" => {
                        if matches!(value, "light" | "dark" | "system") {
                            let _ =
                                update_ui_json(&self.runtime.data_dir, &[("theme", json!(value))]);
                            println!("theme set to {value}");
                        } else {
                            println!("theme must be light, dark or system");
                        }
                    }
                    "details" | "work_details" => {
                        let on = matches!(
                            value.to_ascii_lowercase().as_str(),
                            "on" | "true" | "1" | "yes"
                        );
                        let _ =
                            update_ui_json(&self.runtime.data_dir, &[("work_details", json!(on))]);
                        println!("work details: {}", if on { "on" } else { "off" });
                    }
                    "output_style" | "output-style" => self.cmd_output_style(value),
                    "http_addr" | "http-addr" => {
                        println!("http_addr is read at startup from config; edit the config file and restart (current: {})", self.runtime.config.http_addr);
                    }
                    "shell_enabled" => {
                        println!("shell_enabled is read at startup from config; edit the config file and restart (current: {})", self.runtime.config.shell_enabled);
                    }
                    _ => println!("unknown or read-only config key `{key}`"),
                }
            }
            _ => println!("usage: /config [show | get <key> | set <key> <value>]"),
        }
    }

    fn set_permission_mode(&mut self, arg: &str) {
        let mode = match PermissionMode::parse(arg) {
            Ok(mode) => mode,
            Err(_) => {
                println!(
                    "unknown permission mode `{arg}` (use default, acceptEdits, plan, readOnly or bypassPermissions)"
                );
                return;
            }
        };
        self.apply_permission_mode(mode);
        let _ = update_ui_json(
            &self.runtime.data_dir,
            &[("permission", Value::String(mode.ui_label().to_string()))],
        );
        println!(
            "permission mode set to {} (plan mode: {}).",
            mode.as_str(),
            if mode == PermissionMode::Plan {
                "on"
            } else {
                "off"
            }
        );
    }

    async fn run_shell_escape(&mut self, command: &str) {
        let command = command.trim();
        if command.is_empty() {
            println!("usage: !<shell command>");
            return;
        }
        if !self.runtime.registry.contains("bash") {
            println!("error: bash tool is not available (shell disabled in config)");
            return;
        }
        println!("$ {command}");
        match self
            .runtime
            .registry
            .call(
                "bash",
                json!({"description": "shell escape from CLI", "command": command}),
            )
            .await
        {
            Ok(result) => {
                let text = result.joined_text();
                if result.is_error {
                    println!("error: {text}");
                } else {
                    println!("{text}");
                }
            }
            Err(e) => println!("error: {e:#}"),
        }
    }
}

/// Validate and normalize an output format flag (`default`/`text`, `json`,
/// `stream-json`). Shared by the CLI preflight and the prompt renderer.
pub fn resolve_format(format: &str) -> Result<&'static str> {
    match format.trim().to_ascii_lowercase().as_str() {
        "" | "default" | "text" => Ok("text"),
        "json" => Ok("json"),
        "stream-json" | "stream_json" | "ndjson" | "jsonl" => Ok("stream-json"),
        other => anyhow::bail!("unknown --format `{other}` (use default, json or stream-json)"),
    }
}

/// Strip a leading provider prefix from a model reference (`ollama/qwen3.5:4b`,
/// `openai:gpt-4o`, `deepseek/deepseek-chat` -> model name).
fn strip_model_provider_prefix(model: &str) -> &str {
    const PROVIDERS: &[&str] = &[
        "ollama",
        "ollama_cloud",
        "openai",
        "local",
        "deepseek",
        "lmstudio",
        "llamacpp",
        "llama.cpp",
        "vllm",
        "openrouter",
        "anthropic",
        "google",
        "groq",
        "mistral",
    ];
    let trimmed = model.trim();
    if let Some((prefix, rest)) = trimmed.split_once('/') {
        if PROVIDERS.iter().any(|p| p.eq_ignore_ascii_case(prefix)) && !rest.trim().is_empty() {
            return rest.trim();
        }
    }
    if let Some((prefix, rest)) = trimmed.split_once(':') {
        if (prefix.eq_ignore_ascii_case("ollama") || prefix.eq_ignore_ascii_case("openai"))
            && !rest.trim().is_empty()
        {
            return rest.trim();
        }
    }
    trimmed
}

#[cfg(test)]
fn normalize_permission_mode(mode: &str) -> Option<&'static str> {
    PermissionMode::parse(mode).ok().map(PermissionMode::as_str)
}

/// Resolve a CLI path argument (absolute, cwd-relative, then workspace-relative).
fn resolve_cli_path(workspace_root: &Path, path: &Path) -> Option<PathBuf> {
    if path.is_absolute() {
        return if path.exists() {
            Some(path.to_path_buf())
        } else {
            None
        };
    }
    if let Ok(cwd) = std::env::current_dir() {
        let candidate = cwd.join(path);
        if candidate.exists() {
            return Some(candidate);
        }
    }
    let candidate = workspace_root.join(path);
    if candidate.exists() {
        return Some(candidate);
    }
    None
}

fn parse_loop_interval(token: &str) -> Option<u64> {
    let t = token.trim().to_ascii_lowercase();
    if t.is_empty() {
        return None;
    }
    let (digits, mult) = match t.chars().last()? {
        's' => (&t[..t.len() - 1], 1u64),
        'm' => (&t[..t.len() - 1], 60),
        'h' => (&t[..t.len() - 1], 3600),
        'd' => (&t[..t.len() - 1], 86_400),
        c if c.is_ascii_digit() => (t.as_str(), 60),
        _ => return None,
    };
    let value: u64 = digits.parse().ok()?;
    if value == 0 {
        return None;
    }
    value.checked_mul(mult).filter(|secs| *secs <= 86_400 * 366)
}

fn format_loop_interval(secs: u64) -> String {
    if secs % 86_400 == 0 {
        format!("{}d", secs / 86_400)
    } else if secs % 3600 == 0 {
        format!("{}h", secs / 3600)
    } else if secs % 60 == 0 {
        format!("{}m", secs / 60)
    } else {
        format!("{secs}s")
    }
}

fn canonical_names() -> Vec<&'static str> {
    vec![
        "quit",
        "help",
        "clear",
        "compact",
        "model",
        "models",
        "provider",
        "config",
        "status",
        "statusline",
        "usage",
        "cost",
        "stats",
        "context",
        "init",
        "memory",
        "add-dir",
        "permissions",
        "plan-mode",
        "plan",
        "plans",
        "goal",
        "goals",
        "loop",
        "worktree",
        "effort",
        "fast",
        "remote-control",
        "voice",
        "btw",
        "insights",
        "stop",
        "chrome",
        "www",
        "review",
        "security-review",
        "pr-comments",
        "undo",
        "redo",
        "checkpoint",
        "rollback",
        "fork",
        "rename",
        "sessions",
        "resume",
        "export",
        "share",
        "unshare",
        "copy",
        "timeline",
        "editor",
        "system",
        "output-style",
        "theme",
        "details",
        "thinking",
        "speak",
        "connect",
        "login",
        "logout",
        "mcp",
        "hooks",
        "ide",
        "sandbox",
        "vim",
        "terminal-setup",
        "bug",
        "release-notes",
        "upgrade",
        "privacy",
        "install-github-app",
        "mobile",
        "teleport",
        "bashes",
        "jobs",
        "tools",
        "call",
        "freefall",
        "skills",
        "skill",
        "plugins",
        "plugin",
        "todos",
        "goals",
        "agent",
        "agents",
        "chat",
        "tasks",
        "task",
        "workspace",
        "ui",
        "doctor",
    ]
}

fn suggest_command(query: &str, names: &[String]) -> Option<String> {
    let q = query.trim().trim_start_matches('/').to_ascii_lowercase();
    if q.is_empty() {
        return None;
    }
    // Exact prefix matches first (e.g. `/mod` -> `/model`), shortest wins.
    let mut prefixes: Vec<&String> = names
        .iter()
        .filter(|n| n.to_ascii_lowercase().starts_with(&q))
        .collect();
    prefixes.sort_by_key(|n| n.len());
    if let Some(first) = prefixes.first() {
        return Some((*first).clone());
    }
    let max_dist = if q.len() <= 3 { 1 } else { 2 };
    let mut best: Option<(usize, &String)> = None;
    for n in names {
        let lower = n.to_ascii_lowercase();
        let dist = levenshtein(&q, &lower);
        let allowed = if q.len() <= 3 {
            max_dist
        } else {
            dist.min(max_dist)
        };
        if dist <= allowed && best.map(|(d, _)| dist < d).unwrap_or(true) {
            best = Some((dist, n));
        }
    }
    if let Some((_, n)) = best {
        return Some(n.clone());
    }
    // Substring fallback (e.g. `/perm` -> `permissions`).
    names
        .iter()
        .find(|n| n.to_ascii_lowercase().contains(&q) && q.len() >= 3)
        .cloned()
}

fn read_ui_json(dir: &Path) -> Value {
    std::fs::read_to_string(dir.join("ui.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}

/// Merge updates into `<data_dir>/ui.json` without discarding unrelated prefs.
fn update_ui_json(dir: &Path, updates: &[(&str, Value)]) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let mut prefs = read_ui_json(dir);
    let obj = prefs
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("ui.json is not a JSON object"))?;
    for (key, value) in updates {
        obj.insert((*key).to_string(), value.clone());
    }
    let text = serde_json::to_string_pretty(&prefs)?;
    std::fs::write(dir.join("ui.json"), text)
        .with_context(|| format!("writing {}", dir.join("ui.json").display()))
}

/// Load project instruction files (Claude Code / OpenCode / codex conventions)
/// from the workspace root and every root added with `/add-dir`.
fn load_project_docs(roots: &[PathBuf]) -> Vec<(PathBuf, String)> {
    const CANDIDATES: &[&str] = &[
        "AGENTS.md",
        "CLAUDE.md",
        "HARNESS.md",
        "OPENCODE.md",
        ".harness/AGENTS.md",
        ".opencode/AGENTS.md",
        ".claude/CLAUDE.md",
        ".harness/instructions.md",
    ];
    const MAX_DOC_CHARS: usize = 16_000;
    const MAX_TOTAL_CHARS: usize = 48_000;
    let mut docs: Vec<(PathBuf, String)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut total = 0usize;
    for root in roots {
        for rel in CANDIDATES {
            let path = root.join(rel);
            let canonical = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if !seen.insert(canonical) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }
            let clipped = crate::tools::truncate_chars(trimmed, MAX_DOC_CHARS);
            if total + clipped.len() > MAX_TOTAL_CHARS {
                continue;
            }
            total += clipped.len();
            docs.push((path, clipped.to_string()));
        }
    }
    docs
}

fn compose_system_prompt(
    base: &str,
    docs: &[(PathBuf, String)],
    output_style: &str,
    extra_notes: &[String],
) -> String {
    let mut prompt = base.to_string();
    match output_style {
        "concise" => prompt.push_str(
            "\n\nResponse style: concise. Lead with the answer or action taken; keep explanations brief and skip repetition.",
        ),
        "explanatory" => prompt.push_str(
            "\n\nResponse style: explanatory. Briefly explain your reasoning and the tradeoffs behind changes as you go.",
        ),
        _ => {}
    }
    for note in extra_notes {
        if !note.trim().is_empty() {
            prompt.push_str("\n\n");
            prompt.push_str(note.trim());
        }
    }
    if !docs.is_empty() {
        prompt.push_str("\n\n# Project instructions\n");
        for (path, text) in docs {
            prompt.push_str(&format!("\n## {}\n{}\n", path.display(), text));
        }
    }
    prompt
}

fn detect_project_hints(root: &Path) -> Vec<String> {
    let mut hints = Vec::new();
    let has = |name: &str| root.join(name).exists();
    if has("Cargo.toml") {
        hints.push("- Build: `cargo build`".to_string());
        hints.push("- Test: `cargo test`".to_string());
        hints.push("- Lint/check: `cargo check --all-targets`".to_string());
    }
    if has("package.json") {
        let pm = if has("pnpm-lock.yaml") {
            "pnpm"
        } else if has("yarn.lock") {
            "yarn"
        } else if has("bun.lockb") || has("bun.lock") {
            "bun"
        } else {
            "npm"
        };
        hints.push(format!("- Install: `{pm} install`"));
        hints.push(format!("- Test: `{pm} test`"));
    }
    if has("pyproject.toml") || has("setup.py") || has("requirements.txt") {
        hints.push("- Test: `pytest`".to_string());
    }
    if has("go.mod") {
        hints.push("- Build/test: `go build ./...` and `go test ./...`".to_string());
    }
    if has("Makefile") {
        hints.push("- Make targets: see `Makefile`".to_string());
    }
    if has("justfile") {
        hints.push("- Task runner: `just` (see `justfile`)".to_string());
    }
    if has("README.md") {
        hints.push("- Project overview and setup: see `README.md`".to_string());
    }
    if hints.is_empty() {
        hints.push(
            "- No standard build manifest detected; inspect the repository layout first."
                .to_string(),
        );
    }
    hints
}

fn strip_reasoning_fields(value: &mut Value) {
    match value {
        Value::Object(map) => {
            map.remove("reasoning_content");
            for child in map.values_mut() {
                strip_reasoning_fields(child);
            }
        }
        Value::Array(items) => {
            for item in items {
                strip_reasoning_fields(item);
            }
        }
        _ => {}
    }
}

fn render_transcript_markdown(
    session_id: &str,
    workspace_root: &Path,
    model: &str,
    messages: &[Value],
) -> String {
    let mut out = format!(
        "# Harness session {session_id}\n\n- Workspace: `{}`\n- Model: `{model}`\n- Exported: {}\n- Messages: {}\n\n---\n\n",
        workspace_root.display(),
        chrono::Utc::now().to_rfc3339(),
        messages.len()
    );
    for m in messages {
        let role = m.get("role").and_then(Value::as_str).unwrap_or("unknown");
        let content = match m.get("content") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Null) | None => String::new(),
            Some(other) => other.to_string(),
        };
        match role {
            "user" => {
                out.push_str("### User\n\n");
                out.push_str(content.trim());
                out.push_str("\n\n");
            }
            "assistant" => {
                if let Some(calls) = m.get("tool_calls").and_then(Value::as_array) {
                    if !calls.is_empty() {
                        out.push_str("### Assistant (tool calls)\n\n");
                        for call in calls {
                            let name = call
                                .get("function")
                                .and_then(|f| f.get("name"))
                                .and_then(Value::as_str)
                                .unwrap_or("tool");
                            let args = call
                                .get("function")
                                .and_then(|f| f.get("arguments"))
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            out.push_str(&format!(
                                "- `{name}` `{}`\n",
                                crate::tools::truncate_chars(args, 300).replace('\n', " ")
                            ));
                        }
                        out.push('\n');
                    }
                }
                if !content.trim().is_empty() {
                    out.push_str("### Assistant\n\n");
                    out.push_str(content.trim());
                    out.push_str("\n\n");
                }
            }
            "tool" => {
                let id = m
                    .get("tool_call_id")
                    .and_then(Value::as_str)
                    .unwrap_or("tool");
                out.push_str(&format!("### Tool result `{id}`\n\n```\n"));
                out.push_str(&crate::tools::truncate_chars(content.trim(), 4_000));
                out.push_str("\n```\n\n");
            }
            "system" => {
                out.push_str("### System note\n\n> ");
                out.push_str(
                    &crate::tools::truncate_chars(content.trim(), 2_000).replace('\n', "\n> "),
                );
                out.push_str("\n\n");
            }
            _ => {
                out.push_str(&format!("### {role}\n\n{content}\n\n"));
            }
        }
    }
    out
}

fn sanitize_filename(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('_');
    if trimmed.is_empty() {
        "session".to_string()
    } else {
        trimmed.chars().take(80).collect()
    }
}

fn expand_tilde(input: &str) -> PathBuf {
    let s = input.trim();
    if s == "~" {
        return std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("~"));
    }
    if let Some(rest) = s.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(s)
}

fn record_to_chat_messages(record: &SessionRecord) -> Vec<Value> {
    let mut out = Vec::new();
    for m in &record.messages {
        let role = m.role.as_str();
        if !matches!(role, "user" | "assistant" | "system") {
            continue;
        }
        let content = match &m.content {
            Value::String(s) => Value::String(s.clone()),
            Value::Null => continue,
            other => other.clone(),
        };
        if content
            .as_str()
            .map(|s| s.trim().is_empty())
            .unwrap_or(false)
        {
            continue;
        }
        out.push(json!({"role": role, "content": content}));
    }
    out
}

fn best_model_match(candidate: &str, models: &[String]) -> Option<String> {
    let c = candidate.trim().to_ascii_lowercase();
    if c.is_empty() {
        return None;
    }
    let alias = match c.as_str() {
        "opus" => "opus",
        "sonnet" => "sonnet",
        "haiku" => "haiku",
        "r1" | "reasoner" | "deepseek-r1" => "reasoner",
        "chat" | "v3" | "deepseek-chat" | "deepseek-v3" => "chat",
        _ => "",
    };
    if !alias.is_empty() {
        if let Some(found) = models.iter().find(|m| {
            let lower = m.to_ascii_lowercase();
            lower.contains(alias) || (alias == "reasoner" && lower.contains("r1"))
        }) {
            return Some(found.clone());
        }
        return None;
    }
    // Candidate is a substring of a provider model id (e.g. "qwen3.5" -> "qwen3.5:4b").
    if c.len() >= 3 {
        let mut hits: Vec<&String> = models
            .iter()
            .filter(|m| m.to_ascii_lowercase().contains(&c))
            .collect();
        hits.sort_by_key(|m| m.len());
        if let Some(first) = hits.first() {
            return Some((*first).clone());
        }
    }
    // Candidate itself contains a known model name (e.g. with a tag suffix).
    let mut contained: Vec<&String> = models
        .iter()
        .filter(|m| {
            let lower = m.to_ascii_lowercase();
            lower.len() >= 3 && c.contains(&lower)
        })
        .collect();
    contained.sort_by_key(|m| std::cmp::Reverse(m.len()));
    contained.first().map(|m| (*m).clone())
}

fn compact_json(value: &Value, max: usize) -> String {
    let s = match value {
        Value::Object(map) if map.is_empty() => String::new(),
        Value::String(s) => s.clone(),
        other => serde_json::to_string(other).unwrap_or_default(),
    };
    crate::tools::truncate_chars(&s, max).replace('\n', " ")
}

fn normalize_model_name(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = if ca == cb { 0 } else { 1 };
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

/// Suggest close model names for typos (e.g. "quan4b" -> "qwen3.5:4b").
fn suggest_models(query: &str, models: &[String]) -> Vec<String> {
    let q = normalize_model_name(query);
    if q.is_empty() {
        return Vec::new();
    }
    let q_suffix: String = {
        let chars: Vec<char> = q
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_digit() || *c == 'b')
            .collect();
        chars.into_iter().rev().collect()
    };
    let mut scored: Vec<(usize, &String)> = models
        .iter()
        .map(|m| {
            let n = normalize_model_name(m);
            let mut score = levenshtein(&q, &n);
            if n.contains(&q) || q.contains(&n) {
                score = score.min(1);
            }
            if q_suffix.len() >= 2 && n.ends_with(&q_suffix) {
                score = score.saturating_sub(2);
            }
            (score, m)
        })
        .collect();
    scored.sort_by_key(|(score, _)| *score);
    scored
        .into_iter()
        .filter(|(score, _)| *score <= 4)
        .take(2)
        .map(|(_, m)| m.clone())
        .collect()
}

fn try_copy_to_clipboard(text: &str) -> bool {
    use std::io::Write as _;
    use std::process::{Command, Stdio};
    let candidates: &[(&str, &[&str])] = &[
        ("wl-copy", &[]),
        ("xclip", &["-selection", "clipboard"]),
        ("xsel", &["--clipboard", "--input"]),
        ("pbcopy", &[]),
    ];
    for (program, args) in candidates {
        if crate::cli::which(program).is_none() {
            continue;
        }
        let child = Command::new(program)
            .args(*args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        if let Ok(mut child) = child {
            if let Some(mut stdin) = child.stdin.take() {
                if stdin.write_all(text.as_bytes()).is_ok() {
                    drop(stdin);
                    if child.wait().map(|s| s.success()).unwrap_or(false) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Interactive terminal approval prompt for "Ask Every Time" mode.
fn cli_approval_handler() -> crate::approval::ApprovalHandler {
    use crate::approval::{ApprovalDecision, ApprovalRequest};
    Arc::new(|request: ApprovalRequest| {
        Box::pin(async move {
            eprintln!(
                "\n[approval required] tool `{}` ({}) wants to run with {} argument(s).",
                request.tool,
                request.effect,
                request.arguments.as_object().map(|m| m.len()).unwrap_or(0)
            );
            eprint!("Allow this action? [y/N]: ");
            use std::io::Write as _;
            let _ = std::io::stderr().flush();
            let line = tokio::task::spawn_blocking(|| {
                let mut line = String::new();
                let _ = std::io::stdin().read_line(&mut line);
                line
            })
            .await
            .unwrap_or_default();
            let approved = matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes");
            Ok(if approved {
                ApprovalDecision::approve(&request)
            } else {
                ApprovalDecision::deny(&request, "denied at terminal prompt")
            })
        })
    })
}

/// Interactive `ask_user_question` handler for the terminal shell: prints
/// each question and reads an answer (option number, comma-separated numbers
/// for multiSelect, or free text; blank skips the question).
fn cli_question_handler() -> QuestionHandler {
    Arc::new(|payload: Value| {
        Box::pin(async move {
            let questions = payload
                .get("questions")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut answers = serde_json::Map::new();
            for q in questions {
                let id = q
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let text = q.get("question").and_then(Value::as_str).unwrap_or("");
                let options = q
                    .get("options")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let multi = q
                    .get("multiSelect")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if let Some(header) = q.get("header").and_then(Value::as_str) {
                    if !header.trim().is_empty() {
                        println!("\n[{header}]");
                    }
                }
                println!("[question] {text}");
                for (i, opt) in options.iter().enumerate() {
                    let label = opt.get("label").and_then(Value::as_str).unwrap_or("");
                    let desc = opt.get("description").and_then(Value::as_str).unwrap_or("");
                    if desc.trim().is_empty() {
                        println!("  {}. {}", i + 1, label);
                    } else {
                        println!("  {}. {} — {}", i + 1, label, desc);
                    }
                }
                let prompt = if options.is_empty() {
                    "answer (blank to skip): "
                } else if multi {
                    "select numbers separated by commas, or type an answer (blank to skip): "
                } else {
                    "select a number, or type an answer (blank to skip): "
                };
                print!("{prompt}");
                let _ = std::io::stdout().flush();
                let mut line = String::new();
                if std::io::stdin().read_line(&mut line)? == 0 {
                    break;
                }
                let line = line.trim().to_string();
                if line.is_empty() {
                    continue;
                }
                let tokens: Vec<&str> = if multi {
                    line.split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .collect()
                } else {
                    vec![line.as_str()]
                };
                let mut selected: Vec<String> = Vec::new();
                for token in tokens {
                    match token.parse::<usize>() {
                        Ok(n) if n >= 1 && n <= options.len() => {
                            let label = options[n - 1]
                                .get("label")
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            selected.push(label.to_string());
                        }
                        _ => selected.push(token.to_string()),
                    }
                }
                if selected.len() == 1 {
                    answers.insert(id, json!(selected[0]));
                } else if !selected.is_empty() {
                    answers.insert(id, json!(selected));
                }
            }
            Ok(json!({ "answers": answers }))
        })
    })
}

fn print_banner(runtime: &AppRuntime) {
    let ff = runtime.freefall_status();
    println!(
        "Ann Harness {} — local MCP IDE CLI\n  workspace : {}\n  model     : {} ({})\n  tools     : {}   skills: {}   plugins: {}   freefall: {}   agents: {}   hotkey: {}\n  Type /help for commands, /quit to exit. Chat naturally to use tools; /model switches models.",
        env!("CARGO_PKG_VERSION"),
        runtime.workspace_root.display(),
        runtime.harness.model_label(),
        runtime.harness.provider_label(),
        runtime.registry.len(),
        runtime.skills.summaries().len(),
        runtime.plugins.list().len(),
        if ff.connected { format!("connected ({} tools)", ff.tool_count) } else { "not connected".into() },
        runtime.config.agents.program,
        runtime.hotkey.display(),
    );
}

/// Start the interactive shell. Uses line editing on a TTY, plain reading for pipes.
pub async fn run(runtime: AppRuntime) -> Result<()> {
    run_with_options(runtime, ReplOptions::default()).await
}

/// Start the interactive shell after applying OpenCode/Claude Code style CLI
/// options (`-m`, `-c`, `-s`, `--fork`, `--auto`, `--add-dir`, ...).
pub async fn run_with_options(runtime: AppRuntime, options: ReplOptions) -> Result<()> {
    let mut repl = Repl::new(runtime)?;
    repl.apply_options(&options, false).await?;
    if options.session.is_none() && options.resume.is_none() && !options.continue_session {
        repl.fresh_on_first_turn = true;
    }
    print_banner(&repl.runtime);
    let start_hooks = repl.runtime.hooks.session_start(&repl.session_id).await;
    for err in &start_hooks.errors {
        eprintln!("hook warning: {err}");
    }
    if let Some(reason) = &start_hooks.denied {
        eprintln!("SessionStart hook: {reason}");
    }
    if let Some(context) = start_hooks.context_output() {
        repl.session
            .add_system_note(&format!("SessionStart hook output: {context}"));
    }

    if std::io::stdin().is_terminal() {
        use rustyline::error::ReadlineError;
        let mut rl = rustyline::DefaultEditor::new()?;
        loop {
            match rl.readline("harness> ") {
                Ok(line) => {
                    if !line.trim().is_empty() {
                        let _ = rl.add_history_entry(line.as_str());
                    }
                    match repl.handle_line(&line).await {
                        Ok(Flow::Continue) => {}
                        Ok(Flow::Quit) => break,
                        Err(e) => println!("error: {e:#}"),
                    }
                }
                Err(ReadlineError::Interrupted) => {
                    println!("(interrupted — type /quit or press Ctrl+D to exit)");
                }
                Err(ReadlineError::Eof) => break,
                Err(e) => {
                    eprintln!("input error: {e}");
                    break;
                }
            }
        }
    } else {
        use std::io::BufRead;
        let stdin = std::io::stdin();
        let mut lines = stdin.lock().lines();
        loop {
            print!("harness> ");
            std::io::stdout().flush().ok();
            let Some(line) = lines.next() else { break };
            let line = line?;
            match repl.handle_line(&line).await {
                Ok(Flow::Continue) => {}
                Ok(Flow::Quit) => break,
                Err(e) => println!("error: {e:#}"),
            }
        }
    }

    let end_hooks = repl
        .runtime
        .hooks
        .session_end(&repl.session_id, "exit")
        .await;
    for err in &end_hooks.errors {
        eprintln!("hook warning: {err}");
    }
    if let Some(reason) = &end_hooks.denied {
        eprintln!("SessionEnd hook: {reason}");
    }
    repl.runtime.shutdown();
    println!("bye");
    Ok(())
}

/// Run a single prompt non-interactively (`harness run ...`, `harness -p ...`)
/// and exit, printing in `default` (text), `json` or `stream-json` format.
pub async fn run_prompt(
    runtime: AppRuntime,
    prompt: &str,
    options: ReplOptions,
    format: &str,
) -> Result<i32> {
    let mut repl = Repl::new(runtime)?;
    repl.diagnostics_to_stderr = true;
    repl.apply_options(&options, true).await?;

    // Like OpenCode `run` and Claude Code `-p`, a one-shot invocation starts a
    // fresh conversation unless `-c`, `-s` or `--resume` selected a session.
    let explicit_session =
        options.session.is_some() || options.resume.is_some() || options.continue_session;
    if !explicit_session {
        repl.start_fresh_session(options.title.as_deref());
    }

    let start_hooks = repl.runtime.hooks.session_start(&repl.session_id).await;
    for err in &start_hooks.errors {
        eprintln!("hook warning: {err}");
    }
    if let Some(reason) = &start_hooks.denied {
        eprintln!("SessionStart hook: {reason}");
    }
    if let Some(context) = start_hooks.context_output() {
        repl.session
            .add_system_note(&format!("SessionStart hook output: {context}"));
    }
    let res = repl.execute_prompt(prompt, &options.files, format).await;
    let end_reason = match &res {
        Ok(0) => "completed",
        Ok(_) => "incomplete",
        Err(_) => "error",
    };
    let end_hooks = repl
        .runtime
        .hooks
        .session_end(&repl.session_id, end_reason)
        .await;
    for err in &end_hooks.errors {
        eprintln!("hook warning: {err}");
    }
    if let Some(reason) = &end_hooks.denied {
        eprintln!("SessionEnd hook: {reason}");
    }
    repl.runtime.shutdown();
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_prefixes_and_permission_modes_normalize() {
        assert_eq!(
            strip_model_provider_prefix("ollama/qwen3.5:4b"),
            "qwen3.5:4b"
        );
        assert_eq!(
            strip_model_provider_prefix("deepseek/deepseek-chat"),
            "deepseek-chat"
        );
        assert_eq!(strip_model_provider_prefix("ollama:llama3"), "llama3");
        assert_eq!(strip_model_provider_prefix("qwen3.5:4b"), "qwen3.5:4b");
        assert_eq!(
            strip_model_provider_prefix("myorg/custom-model"),
            "myorg/custom-model"
        );
        assert_eq!(
            normalize_permission_mode("acceptEdits"),
            Some("acceptEdits")
        );
        assert_eq!(normalize_permission_mode("auto"), Some("acceptEdits"));
        assert_eq!(normalize_permission_mode("plan"), Some("plan"));
        assert_eq!(normalize_permission_mode("read-only"), Some("readOnly"));
        assert_eq!(
            normalize_permission_mode("bypassPermissions"),
            Some("bypassPermissions")
        );
        assert_eq!(normalize_permission_mode("nonsense"), None);
    }

    #[test]
    fn loop_intervals_parse_and_format() {
        assert_eq!(parse_loop_interval("5m"), Some(300));
        assert_eq!(parse_loop_interval("30s"), Some(30));
        assert_eq!(parse_loop_interval("2h"), Some(7200));
        assert_eq!(parse_loop_interval("1d"), Some(86_400));
        assert_eq!(parse_loop_interval("5"), Some(300));
        assert_eq!(parse_loop_interval("0m"), None);
        assert_eq!(parse_loop_interval("nonsense"), None);
        assert_eq!(format_loop_interval(300), "5m");
        assert_eq!(format_loop_interval(7200), "2h");
        assert_eq!(format_loop_interval(45), "45s");
    }

    #[test]
    fn newer_claude_and_opencode_commands_are_recognized() {
        for (input, expected) in [
            ("effort", "effort"),
            ("goal", "goal"),
            ("loop", "loop"),
            ("worktree", "worktree"),
            ("remote-control", "remote-control"),
            ("voice", "voice"),
            ("btw", "btw"),
            ("insights", "insights"),
            ("stop", "stop"),
            ("chrome", "chrome"),
            ("www", "www"),
            ("mcps", "mcp"),
            ("summarize", "compact"),
        ] {
            assert_eq!(canonical_command(input), Some(expected), "alias {input}");
        }
    }

    #[test]
    fn suggests_close_model_names() {
        let models = vec!["gemma4:e4b".to_string(), "qwen3.5:4b".to_string()];
        let s = suggest_models("quan4b", &models);
        assert_eq!(s.first().map(String::as_str), Some("qwen3.5:4b"));
        assert!(suggest_models("qwen3.5:4b", &models).contains(&"qwen3.5:4b".to_string()));
    }

    #[test]
    fn canonical_aliases_cover_claude_and_opencode_commands() {
        for (input, expected) in [
            ("model", "model"),
            ("models", "models"),
            ("clear", "clear"),
            ("new", "clear"),
            ("reset", "clear"),
            ("compact", "compact"),
            ("context", "context"),
            ("cost", "cost"),
            ("usage", "usage"),
            ("stats", "stats"),
            ("init", "init"),
            ("memory", "memory"),
            ("add-dir", "add-dir"),
            ("permissions", "permissions"),
            ("mode", "permissions"),
            ("theme", "theme"),
            ("themes", "theme"),
            ("details", "details"),
            ("thinking", "thinking"),
            ("toggle-thinking", "thinking"),
            ("share", "share"),
            ("unshare", "unshare"),
            ("fork", "fork"),
            ("rename", "rename"),
            ("resume", "resume"),
            ("export", "export"),
            ("undo", "undo"),
            ("rewind", "undo"),
            ("redo", "redo"),
            ("review", "review"),
            ("security-review", "security-review"),
            ("pr-comments", "pr-comments"),
            ("mcp", "mcp"),
            ("hooks", "hooks"),
            ("login", "login"),
            ("logout", "logout"),
            ("connect", "connect"),
            ("status", "status"),
            ("statusline", "statusline"),
            ("config", "config"),
            ("exit", "quit"),
            ("quit", "quit"),
            ("q", "quit"),
            ("?", "help"),
            ("skill", "skill"),
            ("skills", "skills"),
            ("plugin", "plugin"),
            ("plugins", "plugins"),
            ("agent", "agent"),
            ("agents", "agents"),
            ("task", "task"),
            ("tasks", "tasks"),
            ("plan", "plan"),
            ("plans", "plans"),
            ("plan-mode", "plan-mode"),
            ("bashes", "bashes"),
            ("jobs", "jobs"),
            ("editor", "editor"),
            ("vim", "vim"),
            ("sandbox", "sandbox"),
            ("ide", "ide"),
            ("bug", "bug"),
            ("feedback", "bug"),
            ("release-notes", "release-notes"),
            ("version", "release-notes"),
            ("upgrade", "upgrade"),
            ("privacy-settings", "privacy"),
            ("mobile", "mobile"),
            ("teleport", "teleport"),
            ("terminal-setup", "terminal-setup"),
            ("output-style", "output-style"),
            ("copy", "copy"),
            ("timeline", "timeline"),
            ("workspace", "workspace"),
            ("ui", "ui"),
            ("doctor", "doctor"),
            ("call", "call"),
            ("tools", "tools"),
            ("freefall", "freefall"),
            ("todos", "todos"),
            ("goals", "goals"),
            ("chat", "chat"),
            ("system", "system"),
        ] {
            assert_eq!(canonical_command(input), Some(expected), "alias {input}");
        }
        assert_eq!(canonical_command("not-a-command"), None);
    }

    #[test]
    fn unknown_command_suggestions() {
        let names: Vec<String> = canonical_names().into_iter().map(str::to_string).collect();
        assert_eq!(suggest_command("modl", &names).as_deref(), Some("model"));
        assert_eq!(
            suggest_command("compct", &names).as_deref(),
            Some("compact")
        );
        assert_eq!(
            suggest_command("perm", &names).as_deref(),
            Some("permissions")
        );
        assert_eq!(suggest_command("thems", &names).as_deref(), Some("theme"));
        assert_eq!(suggest_command("zzzzzzzzqq", &names), None);
    }

    #[test]
    fn model_alias_and_typo_matching() {
        let models = vec![
            "deepseek-chat".to_string(),
            "deepseek-reasoner".to_string(),
            "qwen3.5:4b".to_string(),
        ];
        assert_eq!(best_model_match("opus", &models), None);
        assert_eq!(
            best_model_match("qwen3.5", &models).as_deref(),
            Some("qwen3.5:4b")
        );
        assert_eq!(
            best_model_match("reasoner", &models).as_deref(),
            Some("deepseek-reasoner")
        );
        let claude = vec!["claude-sonnet-4".to_string(), "claude-opus-4".to_string()];
        assert_eq!(
            best_model_match("opus", &claude).as_deref(),
            Some("claude-opus-4")
        );
        assert_eq!(
            best_model_match("sonnet", &claude).as_deref(),
            Some("claude-sonnet-4")
        );
    }

    #[test]
    fn transcript_markdown_renders_messages() {
        let msgs = vec![
            json!({"role": "user", "content": "hello"}),
            json!({"role": "assistant", "content": "hi there"}),
        ];
        let md = render_transcript_markdown("ses_test", Path::new("/tmp/work"), "qwen", &msgs);
        assert!(md.contains("# Harness session ses_test"));
        assert!(md.contains("### User"));
        assert!(md.contains("hello"));
        assert!(md.contains("### Assistant"));
        assert!(md.contains("hi there"));
        assert!(md.contains("qwen"));
    }

    #[test]
    fn compose_prompt_appends_style_and_docs() {
        let docs = vec![(PathBuf::from("/x/AGENTS.md"), "Always test.".to_string())];
        let prompt = compose_system_prompt("BASE", &docs, "concise", &[]);
        assert!(prompt.starts_with("BASE"));
        assert!(prompt.contains("Response style: concise"));
        assert!(prompt.contains("/x/AGENTS.md"));
        assert!(prompt.contains("Always test."));
        assert_eq!(compose_system_prompt("BASE", &[], "default", &[]), "BASE");
    }

    #[test]
    fn ui_json_updates_preserve_other_fields() {
        let dir = std::env::temp_dir().join(format!("harness-ui-json-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ui.json"), r#"{"font_px": 15, "theme": "dark"}"#).unwrap();
        update_ui_json(&dir, &[("theme", json!("light"))]).unwrap();
        let v = read_ui_json(&dir);
        assert_eq!(v["theme"], "light");
        assert_eq!(v["font_px"], 15);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
