//! Chat composer slash commands, skill invocations and plugin commands for the
//! desktop UI, matching the Codex / Claude Code / OpenCode workflow.
//!
//! Built-in commands are handled locally (clear, compact, model, permissions,
//! plan mode, skills, plugins, themes, sessions, ...). User-invocable skills
//! (`/skill-name` and `/skill <name>`) and enabled plugin commands (`/<name>`)
//! are sent through the chat turn where `ChatSession::prepare_user_input`
//! injects the skill instructions or expands the plugin prompt.

use eframe::egui;

use super::*;

#[derive(Clone, Debug)]
pub(crate) struct SlashEntry {
    /// Canonical command token without the leading slash.
    pub token: String,
    /// Label shown in the palette (always includes the leading slash).
    pub label: String,
    /// Argument hint shown next to the label, e.g. `[name]` or `<name>`.
    pub usage: String,
    pub description: String,
    pub category: &'static str,
    /// Text inserted into the composer when accepting the suggestion.
    pub insert: String,
    /// Command to execute when the suggestion is chosen directly.
    pub execute: Option<String>,
    /// If true, accepting only completes the composer (command requires args).
    pub fill_only: bool,
}

#[derive(Debug)]
pub(crate) enum SlashOutcome {
    /// Command was handled without contacting the model.
    Handled { keep_input: bool },
    /// Send this user-visible message and model input.
    Send { display: String, prompt: String },
}

struct BuiltinSpec {
    name: &'static str,
    aliases: &'static [&'static str],
    usage: &'static str,
    description: &'static str,
}

const BUILTINS: &[BuiltinSpec] = &[
    BuiltinSpec {
        name: "help",
        aliases: &["?", "commands", "h"],
        usage: "[command]",
        description: "Show slash commands, skills and plugin commands",
    },
    BuiltinSpec {
        name: "clear",
        aliases: &["new", "reset", "cls"],
        usage: "",
        description: "Start a new conversation",
    },
    BuiltinSpec {
        name: "compact",
        aliases: &["microcompact", "summarize"],
        usage: "",
        description: "Compact conversation context",
    },
    BuiltinSpec {
        name: "model",
        aliases: &[],
        usage: "[name]",
        description: "Show or switch the active model",
    },
    BuiltinSpec {
        name: "models",
        aliases: &[],
        usage: "",
        description: "List available models for the active provider",
    },
    BuiltinSpec {
        name: "context",
        aliases: &["ctx"],
        usage: "",
        description: "Show context occupancy and compaction status",
    },
    BuiltinSpec {
        name: "status",
        aliases: &[],
        usage: "",
        description: "Show workspace, model, session and policy status",
    },
    BuiltinSpec {
        name: "usage",
        aliases: &["cost", "stats", "insights"],
        usage: "",
        description: "Show token usage for this session",
    },
    BuiltinSpec {
        name: "permissions",
        aliases: &["permission", "mode"],
        usage: "[mode]",
        description: "Show or set permission mode (ask, acceptEdits, plan, readOnly)",
    },
    BuiltinSpec {
        name: "plan-mode",
        aliases: &["planmode", "plan_mode"],
        usage: "[on|off]",
        description: "Show or toggle plan mode",
    },
    BuiltinSpec {
        name: "plan",
        aliases: &[],
        usage: "[topic]",
        description: "Open a structured code plan",
    },
    BuiltinSpec {
        name: "plans",
        aliases: &[],
        usage: "",
        description: "Open the Plans tab",
    },
    BuiltinSpec {
        name: "skills",
        aliases: &[],
        usage: "",
        description: "List discovered skills",
    },
    BuiltinSpec {
        name: "skill",
        aliases: &[],
        usage: "<name> [prompt]",
        description: "Invoke a skill in chat",
    },
    BuiltinSpec {
        name: "plugins",
        aliases: &["plugin"],
        usage: "",
        description: "List plugins and their slash commands",
    },
    BuiltinSpec {
        name: "tools",
        aliases: &[],
        usage: "[filter]",
        description: "List registered tools",
    },
    BuiltinSpec {
        name: "theme",
        aliases: &["themes"],
        usage: "[light|dark|system]",
        description: "Show or switch the UI theme",
    },
    BuiltinSpec {
        name: "settings",
        aliases: &["config", "preferences"],
        usage: "",
        description: "Open Settings",
    },
    BuiltinSpec {
        name: "sessions",
        aliases: &[],
        usage: "",
        description: "List saved sessions in this workspace",
    },
    BuiltinSpec {
        name: "resume",
        aliases: &["session", "load", "continue"],
        usage: "<id|title>",
        description: "Open a saved session by id or title",
    },
    BuiltinSpec {
        name: "stop",
        aliases: &["cancel"],
        usage: "",
        description: "Stop the current response",
    },
    BuiltinSpec {
        name: "design",
        aliases: &[],
        usage: "",
        description: "Open Design Studio",
    },
    BuiltinSpec {
        name: "workspace",
        aliases: &["ws"],
        usage: "",
        description: "Show workspace roots and current path",
    },
    BuiltinSpec {
        name: "export",
        aliases: &["save"],
        usage: "",
        description: "Save this transcript as Markdown in the workspace",
    },
];

fn find_builtin(name: &str) -> Option<&'static BuiltinSpec> {
    let lower = name.trim().trim_start_matches('/').to_ascii_lowercase();
    BUILTINS
        .iter()
        .find(|spec| spec.name == lower || spec.aliases.iter().any(|alias| *alias == lower))
}

fn builtin_entry(spec: &'static BuiltinSpec) -> SlashEntry {
    SlashEntry {
        token: spec.name.to_string(),
        label: format!("/{}", spec.name),
        usage: spec.usage.to_string(),
        description: spec.description.to_string(),
        category: "Command",
        insert: format!("/{} ", spec.name),
        execute: Some(format!("/{}", spec.name)),
        fill_only: spec.name == "skill" || spec.usage.starts_with('<'),
    }
}

fn plugin_entry(name: &str, cmd: &crate::plugins::PluginCommandDef, plugin: &str) -> SlashEntry {
    let takes_args = cmd.prompt.contains("$ARGUMENTS") || cmd.prompt.contains("{{args}}");
    let description = if cmd.description.trim().is_empty() {
        format!("Plugin command from {plugin}")
    } else {
        format!("{} · plugin {plugin}", cmd.description.trim())
    };
    SlashEntry {
        token: name.to_string(),
        label: format!("/{name}"),
        usage: if takes_args {
            "[args]".into()
        } else {
            String::new()
        },
        description,
        category: "Plugin",
        insert: format!("/{name} "),
        execute: Some(format!("/{name}")),
        fill_only: takes_args,
    }
}

fn skill_entry(skill: &crate::skills::SkillSummary, in_skill_command: bool) -> SlashEntry {
    let description = if skill.description.trim().is_empty() {
        format!("Skill · {}", skill.provider)
    } else {
        format!("{} · skill", skill.description.trim())
    };
    if in_skill_command {
        SlashEntry {
            token: skill.name.clone(),
            label: format!("/{}", skill.name),
            usage: String::new(),
            description,
            category: "Skill",
            insert: format!("/skill {} ", skill.name),
            execute: Some(format!("/skill {}", skill.name)),
            fill_only: false,
        }
    } else {
        SlashEntry {
            token: skill.name.clone(),
            label: format!("/{}", skill.name),
            usage: "[prompt]".into(),
            description,
            category: "Skill",
            insert: format!("/{} ", skill.name),
            execute: Some(format!("/{}", skill.name)),
            fill_only: false,
        }
    }
}

fn skill_entries(app: &IdeApp, query: &str, in_skill_command: bool) -> Vec<SlashEntry> {
    let q = query.trim().to_ascii_lowercase();
    let mut out: Vec<SlashEntry> = app
        .runtime
        .skills
        .summaries()
        .into_iter()
        .filter(|s| s.invocation.user_invocable)
        .filter(|s| q.is_empty() || s.name.to_ascii_lowercase().starts_with(&q))
        .map(|s| skill_entry(&s, in_skill_command))
        .collect();
    out.sort_by(|a, b| a.token.cmp(&b.token));
    out
}

/// Build the composer slash palette for the current input. Returns an empty
/// list unless the input begins with a slash command token being typed.
pub(crate) fn palette(app: &IdeApp, input: &str) -> Vec<SlashEntry> {
    let trimmed = input.trim_start();
    if !trimmed.starts_with('/') || trimmed.contains('\n') {
        return Vec::new();
    }
    let body = &trimmed[1..];
    if let Some((first, raw_args)) = body.split_once(char::is_whitespace) {
        if first.eq_ignore_ascii_case("skill") {
            let q = raw_args.trim();
            // Show skill names while the argument is empty or has no trailing
            // space yet; hide once the user starts typing a prompt after it.
            if q.is_empty()
                || (!raw_args.ends_with(char::is_whitespace)
                    && !q.contains(char::is_whitespace)
                    && raw_args.trim() == raw_args)
            {
                return skill_entries(app, q, true);
            }
        }
        return Vec::new();
    }

    let q = body.to_ascii_lowercase();
    let mut out = Vec::new();
    for spec in BUILTINS {
        let alias_match = spec.aliases.iter().any(|alias| alias.starts_with(&q));
        if q.is_empty() || spec.name.starts_with(&q) || alias_match {
            out.push(builtin_entry(spec));
        }
    }
    let plugins = app.runtime.plugins.commands();
    let mut plugin_entries: Vec<SlashEntry> = plugins
        .iter()
        .filter(|(name, _)| q.is_empty() || name.to_ascii_lowercase().starts_with(&q))
        .map(|(name, (cmd, plugin))| plugin_entry(name, cmd, plugin))
        .collect();
    plugin_entries.sort_by(|a, b| a.token.cmp(&b.token));
    out.extend(plugin_entries);
    out.extend(skill_entries(app, &q, false));
    if !q.is_empty() {
        // Exact command names must win over longer prefixes (`/skill` before
        // `/skills`, `/plan` before `/plans`).
        out.sort_by_key(|entry| {
            let token = entry.token.to_ascii_lowercase();
            if token == q {
                0
            } else if token.starts_with(&q) {
                1
            } else {
                2
            }
        });
    }
    out
}

fn push_info(app: &mut IdeApp, text: impl Into<String>) {
    let text = text.into();
    app.status = text.lines().next().unwrap_or("").to_string();
    app.chat_entries.push(ChatEntry::new(ChatKind::Info, text));
}

fn push_error(app: &mut IdeApp, text: impl Into<String>) {
    let text = text.into();
    app.status = text.lines().next().unwrap_or("").to_string();
    app.chat_entries.push(ChatEntry::new(ChatKind::Error, text));
}

fn handled(keep_input: bool) -> SlashOutcome {
    SlashOutcome::Handled { keep_input }
}

fn send(display: String, prompt: String) -> SlashOutcome {
    SlashOutcome::Send { display, prompt }
}

/// Execute a slash command entered in the chat composer. Non-slash input is
/// never passed here.
pub(crate) fn handle_slash(app: &mut IdeApp, ctx: &egui::Context, raw: &str) -> SlashOutcome {
    let trimmed = raw.trim();
    let without = trimmed.strip_prefix('/').unwrap_or(trimmed);
    let (name, rest) = match without.split_once(char::is_whitespace) {
        Some((name, rest)) => (name, rest.trim()),
        None => (without, ""),
    };
    if name.is_empty() {
        push_error(app, "Type a command after `/`. Use /help for the list.");
        return handled(false);
    }

    if let Some(spec) = find_builtin(name) {
        return run_builtin(app, ctx, spec, rest, raw);
    }

    // Plugin slash commands (`/<command> [args]`) take precedence over skills.
    let plugin_match = app
        .runtime
        .plugins
        .commands()
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(key, _)| key.clone());
    if let Some(key) = plugin_match {
        let prompt = if rest.is_empty() {
            format!("/{key}")
        } else {
            format!("/{key} {rest}")
        };
        return send(trimmed.to_string(), prompt);
    }

    // User-invocable skills can be invoked directly as `/skill-name`.
    let all_skills = app.runtime.skills.all_summaries();
    if let Some(skill) = all_skills
        .iter()
        .find(|s| s.name.eq_ignore_ascii_case(name))
    {
        if !app.runtime.skills.is_enabled(&skill.name) {
            push_error(
                app,
                format!(
                    "Skill `{}` is disabled. Enable it on the Skills page first.",
                    skill.name
                ),
            );
            return handled(false);
        }
        if !skill.invocation.user_invocable {
            push_error(
                app,
                format!(
                    "Skill `{}` is not user-invocable; let the model load it with the skill tool.",
                    skill.name
                ),
            );
            return handled(false);
        }
        let prompt = if rest.is_empty() {
            format!("/{}", skill.name)
        } else {
            format!("/{} {rest}", skill.name)
        };
        return send(trimmed.to_string(), prompt);
    }

    // Unknown slash command: suggest a close built-in/plugin/skill name instead
    // of sending it to the model.
    let query = name.to_ascii_lowercase();
    let mut names: Vec<String> = BUILTINS.iter().map(|b| b.name.to_string()).collect();
    names.extend(app.runtime.plugins.commands().keys().cloned());
    names.extend(
        all_skills
            .iter()
            .filter(|s| s.invocation.user_invocable)
            .map(|s| s.name.clone()),
    );
    let suggestion = names
        .iter()
        .find(|n| n.to_ascii_lowercase().starts_with(&query))
        .or_else(|| {
            names
                .iter()
                .find(|n| n.to_ascii_lowercase().contains(&query))
        })
        .cloned();
    let message = match suggestion {
        Some(s) => format!(
            "Unknown command `/{name}`. Did you mean `/{s}`? Type /help for the command list."
        ),
        None => format!("Unknown command `/{name}`. Type /help for the command list."),
    };
    push_error(app, message);
    handled(false)
}

fn run_builtin(
    app: &mut IdeApp,
    ctx: &egui::Context,
    spec: &'static BuiltinSpec,
    rest: &str,
    raw: &str,
) -> SlashOutcome {
    match spec.name {
        "help" => {
            push_info(app, help_text(app, rest));
            handled(false)
        }
        "clear" => {
            if app.chat_busy {
                push_error(
                    app,
                    "Wait for the current turn to finish before starting a new session.",
                );
                return handled(true);
            }
            // Clear first so switch_draft does not park `/clear` as a draft.
            app.chat_input.clear();
            app.new_session();
            handled(false)
        }
        "compact" => {
            if app.chat_busy {
                push_error(
                    app,
                    "Wait for the current turn or compaction to finish before compacting.",
                );
                return handled(true);
            }
            let has_messages = !app.chat_entries.is_empty()
                || app
                    .chat
                    .try_lock()
                    .map(|session| !session.messages.is_empty())
                    .unwrap_or(true);
            if !has_messages {
                push_info(
                    app,
                    "Nothing to compact — this conversation has no messages yet.",
                );
                return handled(false);
            }
            let instructions = if rest.trim().is_empty() {
                None
            } else {
                Some(rest.trim().to_string())
            };
            app.compact_chat_with_instructions(ctx, instructions);
            handled(false)
        }
        "model" => {
            if rest.is_empty() {
                let current = app.runtime.harness.config();
                let mut text = format!(
                    "Model: {} ({})\nEndpoint: {}",
                    current.model,
                    app.runtime.harness.provider_label(),
                    current.base_url
                );
                if !app.models.is_empty() {
                    text.push_str("\nAvailable models:");
                    for m in &app.models {
                        let mark = if m == &current.model { "*" } else { " " };
                        text.push_str(&format!("\n  {mark} {m}"));
                    }
                }
                text.push_str("\nUse /model <name> or a model preset label to switch.");
                push_info(app, text);
                return handled(false);
            }
            if app.chat_busy {
                push_error(
                    app,
                    "Wait for the current turn to finish before switching models.",
                );
                return handled(true);
            }
            app.set_chat_model(rest.to_string());
            if app.status.starts_with("Could not") {
                push_error(app, app.status.clone());
            } else {
                push_info(
                    app,
                    format!("Model: {} ({})", app.chat_model, app.chat_provider),
                );
            }
            handled(false)
        }
        "models" => {
            let current = app.runtime.harness.config();
            let text = if app.models.is_empty() {
                format!(
                    "Current model: {} ({})\nNo model list loaded yet — open the model picker or use /model <name>.",
                    current.model,
                    app.runtime.harness.provider_label()
                )
            } else {
                let mut lines = format!(
                    "Models on {} (current: {}):",
                    app.runtime.harness.provider_label(),
                    current.model
                );
                for m in &app.models {
                    let mark = if m == &current.model { "*" } else { " " };
                    lines.push_str(&format!("\n  {mark} {m}"));
                }
                lines
            };
            push_info(app, text);
            handled(false)
        }
        "context" => {
            push_info(app, app.context_status_lines().join("\n"));
            handled(false)
        }
        "status" => {
            let cfg = app.runtime.harness.config();
            let session = if app.session_id.is_empty() {
                "new conversation (not saved yet)".to_string()
            } else {
                let title = app
                    .sessions_list
                    .iter()
                    .find(|s| s.id == app.session_id)
                    .map(|s| s.title.clone())
                    .unwrap_or_else(|| "untitled".into());
                format!("{} ({})", title, app.session_id)
            };
            let disabled_skills = app.runtime.skills.disabled_names().len();
            let text = format!(
                "Workspace: {}\nSession: {}\nModel: {} ({})\nPermission: {} (saved: {})\nMode: {}\nTools: {} enabled / {} registered\nSkills: {} enabled{} · {} plugin command(s)\nPlugins: {} discovered",
                app.runtime.workspace_root.display(),
                session,
                cfg.model,
                app.runtime.harness.provider_label(),
                app.effective_permission_label(),
                app.permission,
                app.mode,
                app.runtime.registry.len(),
                app.runtime.registry.all_names().len(),
                app.runtime.skills.summaries().len(),
                if disabled_skills > 0 {
                    format!(" ({disabled_skills} disabled)")
                } else {
                    String::new()
                },
                app.runtime.plugins.commands().len(),
                app.runtime.plugins.list().len(),
            );
            push_info(app, text);
            handled(false)
        }
        "usage" => {
            let u = &app.session_usage;
            let mut text = format!(
                "Session usage: {} tokens · {} prompt · {} completion · {} request(s) · {} turn(s) · {} tool call(s)",
                u.total_tokens,
                u.prompt_tokens,
                u.completion_tokens,
                u.requests,
                u.turns,
                u.tool_calls
            );
            if let Some(last) = u.final_completion_tokens {
                text.push_str(&format!("\nLast response completion: {last} tokens"));
            }
            if u.total_tokens == 0 && u.requests > 0 {
                text.push_str("\nProvider did not report token usage.");
            }
            push_info(app, text);
            handled(false)
        }
        "permissions" => {
            if rest.is_empty() {
                let text = format!(
                    "Permission: {} (saved preference: {})\nPlan mode: {}\nAvailable modes: default/ask, acceptEdits/workspace-write, plan, readOnly\nUsage: /permissions <mode>",
                    app.effective_permission_label(),
                    app.permission,
                    if app.mode == "Plan mode" { "on" } else { "off" }
                );
                push_info(app, text);
                return handled(false);
            }
            apply_permission(app, rest)
        }
        "plan-mode" => match rest.to_ascii_lowercase().as_str() {
            "" => {
                push_info(
                    app,
                    format!(
                        "Plan mode: {}",
                        if app.mode == "Plan mode" { "on" } else { "off" }
                    ),
                );
                handled(false)
            }
            "on" | "true" | "1" | "yes" => {
                apply_plan_mode(app, true);
                push_info(
                    app,
                    "Plan mode: on — the agent will present a plan before edits.",
                );
                handled(false)
            }
            "off" | "false" | "0" | "no" => {
                apply_plan_mode(app, false);
                push_info(app, "Plan mode: off.");
                handled(false)
            }
            _ => {
                push_error(app, "usage: /plan-mode [on|off]");
                handled(false)
            }
        },
        "plan" => {
            let topic = if rest.is_empty() { None } else { Some(rest) };
            match app.runtime.plans.open_code_plan(topic, None) {
                Ok(plan) => {
                    app.status = format!("Opened code plan: {} ({})", plan.title, plan.path);
                    app.plan = Some(plan);
                    app.plan_list = app.runtime.plans.list();
                    app.plan_topic.clear();
                    app.tab = Tab::Plans;
                    app.popover = Popover::None;
                }
                Err(e) => push_error(app, format!("open_code_plan failed: {e:#}")),
            }
            handled(false)
        }
        "plans" => {
            app.tab = Tab::Plans;
            app.popover = Popover::None;
            app.status = "Opened Plans".into();
            handled(false)
        }
        "skills" => {
            push_info(app, skills_text(app));
            handled(false)
        }
        "skill" => run_skill_command(app, rest, raw),
        "plugins" => {
            push_info(app, plugins_text(app));
            handled(false)
        }
        "tools" => {
            let filter = rest.to_ascii_lowercase();
            let mut names: Vec<String> = app
                .runtime
                .registry
                .all_names()
                .into_iter()
                .filter(|n| filter.is_empty() || n.to_ascii_lowercase().contains(&filter))
                .collect();
            names.sort();
            let enabled = app.runtime.registry.len();
            let text = if names.is_empty() {
                format!("No tools match `{rest}`.")
            } else {
                let shown: Vec<String> = names
                    .iter()
                    .take(120)
                    .map(|n| {
                        let mark = if app.runtime.registry.is_enabled(n) {
                            " "
                        } else {
                            "x"
                        };
                        format!("{mark} {n}")
                    })
                    .collect();
                format!(
                    "Tools ({enabled} enabled / {} registered):\n{}",
                    app.runtime.registry.all_names().len(),
                    shown.join("\n")
                )
            };
            push_info(app, text);
            handled(false)
        }
        "theme" => {
            let arg = rest.trim().to_ascii_lowercase();
            if arg.is_empty() {
                push_info(
                    app,
                    format!(
                        "Theme: {}\nUsage: /theme <light|dark|system>",
                        app.theme_mode.as_str()
                    ),
                );
                return handled(false);
            }
            let mode = match arg.as_str() {
                "light" | "day" | "l" => ThemeMode::Light,
                "dark" | "night" | "d" => ThemeMode::Dark,
                "system" | "auto" | "default" => ThemeMode::System,
                _ => {
                    push_error(
                        app,
                        format!(
                            "Unknown theme `{}` (use light, dark or system).",
                            rest.trim()
                        ),
                    );
                    return handled(false);
                }
            };
            app.set_theme_mode(ctx, mode);
            push_info(app, format!("Theme set to {}.", mode.as_str()));
            handled(false)
        }
        "settings" => {
            app.settings_open = true;
            app.settings_tab = SettingsTab::General;
            app.popover = Popover::None;
            app.status = "Opened Settings".into();
            handled(false)
        }
        "sessions" => {
            let rows = session_rows(app);
            let text = if rows.is_empty() {
                "No saved sessions in this workspace yet.".to_string()
            } else {
                let mut lines = "Saved sessions (newest first):".to_string();
                for (id, title) in &rows {
                    let mark = if id == &app.session_id { "*" } else { " " };
                    lines.push_str(&format!("\n  {mark} {id}  {title}"));
                }
                lines.push_str("\nUse /resume <id|title> to open one.");
                lines
            };
            push_info(app, text);
            handled(false)
        }
        "resume" => {
            if rest.is_empty() {
                push_error(app, "usage: /resume <session id or title>");
                return handled(false);
            }
            if app.chat_busy {
                push_error(
                    app,
                    "Wait for the current turn to finish before switching sessions.",
                );
                return handled(true);
            }
            let rows = session_rows(app);
            let needle = rest.to_ascii_lowercase();
            let found = rows
                .iter()
                .find(|(id, _)| id.eq_ignore_ascii_case(rest))
                .or_else(|| {
                    rows.iter()
                        .find(|(id, _)| id.to_ascii_lowercase().starts_with(&needle))
                })
                .or_else(|| {
                    rows.iter()
                        .find(|(_, title)| title.to_ascii_lowercase().contains(&needle))
                })
                .map(|(id, _)| id.clone());
            match found {
                Some(id) => {
                    app.open_session(&id);
                }
                None => push_error(
                    app,
                    format!(
                        "No saved session matches `{}`. Use /sessions to list them.",
                        rest
                    ),
                ),
            }
            handled(false)
        }
        "stop" => {
            if app.chat_busy {
                app.chat_cancel.store(true, Ordering::SeqCst);
                app.deny_all_pending_approvals("request cancelled by user");
                app.status = "Stopping after the current step...".into();
            } else {
                push_info(app, "No turn is running.");
            }
            handled(false)
        }
        "design" => {
            app.tab = Tab::Design;
            app.popover = Popover::None;
            app.status = "Opened Design Studio".into();
            handled(false)
        }
        "workspace" => {
            let mut lines = format!(
                "Workspace: {}\nData dir: {}\nShell tool: {}",
                app.runtime.workspace_root.display(),
                app.runtime.data_dir.display(),
                if app.runtime.config.shell_enabled {
                    "enabled"
                } else {
                    "disabled"
                }
            );
            lines.push_str("\nRoots:");
            for root in app.runtime.workspace.roots() {
                lines.push_str(&format!("\n  {}", root.display()));
            }
            push_info(app, lines);
            handled(false)
        }
        "export" => {
            match export_transcript(app) {
                Ok(path) => push_info(
                    app,
                    format!("Exported chat transcript to {}", path.display()),
                ),
                Err(e) => push_error(app, format!("Could not export transcript: {e:#}")),
            }
            handled(false)
        }
        _ => {
            push_error(
                app,
                format!(
                    "Unknown command `/{}`. Type /help for the command list.",
                    spec.name
                ),
            );
            handled(false)
        }
    }
}

fn session_rows(app: &IdeApp) -> Vec<(String, String)> {
    let ws_id = crate::sessions::workspace_id_for(&app.runtime.workspace_root);
    app.runtime
        .sessions
        .session_summaries(Some(&ws_id), false, 60, 0)
        .into_iter()
        .map(|row| {
            let title = row
                .title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("New Session")
                .to_string();
            (row.id.clone(), title)
        })
        .collect()
}

fn run_skill_command(app: &mut IdeApp, rest: &str, raw: &str) -> SlashOutcome {
    if rest.is_empty() {
        let names: Vec<String> = app
            .runtime
            .skills
            .summaries()
            .into_iter()
            .filter(|s| s.invocation.user_invocable)
            .map(|s| s.name)
            .collect();
        let mut text = "usage: /skill <name> [prompt]".to_string();
        if names.is_empty() {
            text.push_str("\nNo user-invocable skills discovered. Add one on the Skills page.");
        } else {
            text.push_str("\nAvailable skills:\n");
            for n in names {
                text.push_str(&format!("  /{}\n", n));
            }
            text.push_str(
                "Tip: type `/<skill-name>` directly or pick a skill from the `/skill ` palette.",
            );
        }
        push_info(app, text);
        return handled(false);
    }
    let (skill_name, prompt_args) = match rest.split_once(char::is_whitespace) {
        Some((name, args)) => (name.trim(), args.trim()),
        None => (rest.trim(), ""),
    };
    let all = app.runtime.skills.all_summaries();
    let Some(skill) = all.iter().find(|s| s.name.eq_ignore_ascii_case(skill_name)) else {
        let suggestions: Vec<String> = all
            .iter()
            .filter(|s| {
                s.invocation.user_invocable
                    && s.name
                        .to_ascii_lowercase()
                        .contains(&skill_name.to_ascii_lowercase())
            })
            .map(|s| format!("/{}", s.name))
            .take(5)
            .collect();
        let message = if suggestions.is_empty() {
            format!(
                "Unknown skill `{}`. Use /skills to list discovered skills.",
                skill_name
            )
        } else {
            format!(
                "Unknown skill `{}`. Did you mean {}?",
                skill_name,
                suggestions.join(", ")
            )
        };
        push_error(app, message);
        return handled(false);
    };
    if !app.runtime.skills.is_enabled(&skill.name) {
        push_error(
            app,
            format!(
                "Skill `{}` is disabled. Enable it on the Skills page first.",
                skill.name
            ),
        );
        return handled(false);
    }
    if !skill.invocation.user_invocable {
        push_error(
            app,
            format!("Skill `{}` is not user-invocable.", skill.name),
        );
        return handled(false);
    }
    let prompt = if prompt_args.is_empty() {
        format!("/{}", skill.name)
    } else {
        format!("/{} {}", skill.name, prompt_args)
    };
    send(raw.trim().to_string(), prompt)
}

fn apply_permission(app: &mut IdeApp, raw: &str) -> SlashOutcome {
    let cleaned = raw.trim();
    let lower = cleaned.to_ascii_lowercase();
    let parsed = match lower.as_str() {
        "read only" => Ok(crate::permission::PermissionMode::ReadOnly),
        "workspace write" | "workspace-write" => Ok(crate::permission::PermissionMode::AcceptEdits),
        "ask every time" | "ask-every-time" => Ok(crate::permission::PermissionMode::Default),
        _ => crate::permission::PermissionMode::parse(cleaned),
    };
    let mode = match parsed {
        Ok(mode) => mode,
        Err(_) => {
            push_error(
                app,
                format!(
                    "Unknown permission mode `{}` (use default/ask, acceptEdits, plan or readOnly).",
                    cleaned
                ),
            );
            return handled(false);
        }
    };
    if mode == crate::permission::PermissionMode::BypassPermissions {
        push_error(
            app,
            "bypassPermissions is not available from the desktop chat; use the CLI with an explicit flag.",
        );
        return handled(false);
    }
    if mode == crate::permission::PermissionMode::Plan {
        apply_plan_mode(app, true);
    } else {
        apply_plan_mode(app, false);
        app.permission = match mode {
            crate::permission::PermissionMode::ReadOnly => "Read Only".into(),
            crate::permission::PermissionMode::AcceptEdits => "Workspace Write".into(),
            _ => "Ask Every Time".into(),
        };
        app.startup_restricted_override = None;
        app.sync_registry_permission();
        app.save_prefs();
    }
    push_info(
        app,
        format!(
            "Permission: {} (saved preference: {})",
            app.effective_permission_label(),
            app.permission
        ),
    );
    handled(false)
}

fn apply_plan_mode(app: &mut IdeApp, on: bool) {
    if on {
        app.mode = "Plan mode".into();
        app.runtime.task_state.set_plan_mode(true);
    } else {
        if app.mode == "Plan mode" {
            app.mode = "Standard mode".into();
        }
        app.runtime.task_state.set_plan_mode(false);
    }
    app.startup_restricted_override = None;
    app.sync_registry_permission();
    app.save_prefs();
}

fn help_text(app: &IdeApp, topic: &str) -> String {
    let topic = topic.trim().trim_start_matches('/').to_ascii_lowercase();
    if !topic.is_empty() {
        if let Some(spec) = find_builtin(&topic) {
            let usage = if spec.usage.is_empty() {
                String::new()
            } else {
                format!(" {}", spec.usage)
            };
            return format!("/{}{usage}\n{}", spec.name, spec.description);
        }
        let plugins = app.runtime.plugins.commands();
        if let Some((name, (cmd, plugin))) = plugins
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(&topic))
        {
            return format!(
                "/{name} [args]\n{} · plugin {plugin}",
                if cmd.description.trim().is_empty() {
                    "Plugin slash command"
                } else {
                    cmd.description.trim()
                }
            );
        }
        if let Some(skill) = app
            .runtime
            .skills
            .all_summaries()
            .into_iter()
            .find(|s| s.name.eq_ignore_ascii_case(&topic))
        {
            let status = if app.runtime.skills.is_enabled(&skill.name) {
                "enabled"
            } else {
                "disabled"
            };
            return format!(
                "/{} [prompt]\n{} · skill ({status}, {})",
                skill.name,
                if skill.description.trim().is_empty() {
                    "Skill"
                } else {
                    skill.description.trim()
                },
                skill.provider
            );
        }
        return format!("No help entry for `/{topic}`. Type /help for all commands.");
    }

    let mut text = String::from("Slash commands\n");
    for spec in BUILTINS {
        let usage = if spec.usage.is_empty() {
            String::new()
        } else {
            format!(" {}", spec.usage)
        };
        text.push_str(&format!(
            "  /{:<14}{:<24} {}\n",
            spec.name,
            usage.trim(),
            spec.description
        ));
    }
    let plugins = app.runtime.plugins.commands();
    if !plugins.is_empty() {
        text.push_str("\nPlugin commands\n");
        for (name, (cmd, plugin)) in &plugins {
            text.push_str(&format!(
                "  /{:<20} [{}] {}\n",
                name,
                plugin,
                cmd.description.trim()
            ));
        }
    }
    let skills: Vec<_> = app
        .runtime
        .skills
        .summaries()
        .into_iter()
        .filter(|s| s.invocation.user_invocable)
        .collect();
    if !skills.is_empty() {
        text.push_str("\nSkills (invoke with /skill <name> or /<name>)\n");
        for s in skills {
            text.push_str(&format!(
                "  /{:<20} {}\n",
                s.name,
                crate::tools::truncate_chars(&s.description.replace('\n', " "), 72)
            ));
        }
    }
    text.push_str("\nType / to open the command palette; /help <command> shows details.");
    text
}

fn skills_text(app: &IdeApp) -> String {
    let all = app.runtime.skills.all_summaries();
    if all.is_empty() {
        return "No skills discovered. Add SKILL.md bundles under .harness/skills, .dsh/skills, .agents/skills or ~/.agents/skills, or create one on the Skills page.".into();
    }
    let mut out = format!("{} skill(s) discovered:\n", all.len());
    for s in all {
        let enabled = app.runtime.skills.is_enabled(&s.name);
        let flags = format!(
            "{}{}",
            if s.invocation.model_invocable {
                "model"
            } else {
                ""
            },
            if s.invocation.user_invocable {
                if s.invocation.model_invocable {
                    "+user"
                } else {
                    "user"
                }
            } else {
                ""
            }
        );
        out.push_str(&format!(
            "  /{:<24} {:<10} [{}] {} ({})\n",
            s.name,
            if enabled { "enabled" } else { "disabled" },
            flags,
            crate::tools::truncate_chars(&s.description.replace('\n', " "), 80),
            s.provider
        ));
    }
    out.push_str("Use /skill <name> or `/<name>` in chat to invoke a user-invocable skill.");
    out
}

fn plugins_text(app: &IdeApp) -> String {
    let plugins = app.runtime.plugins.list();
    let commands = app.runtime.plugins.commands();
    let mut out = if plugins.is_empty() {
        "No plugins discovered. Add a plugin folder on the Plugins page.".to_string()
    } else {
        format!("{} plugin(s) discovered:", plugins.len())
    };
    if !plugins.is_empty() {
        for p in &plugins {
            out.push_str(&format!(
                "\n  {} v{} active={} enabled={}",
                p.get("name").and_then(Value::as_str).unwrap_or("?"),
                p.get("version").and_then(Value::as_str).unwrap_or("0"),
                p.get("active").and_then(Value::as_bool).unwrap_or(false),
                p.get("enabled").and_then(Value::as_bool).unwrap_or(false),
            ));
        }
    }
    if !commands.is_empty() {
        out.push_str("\nSlash commands:");
        for (name, (cmd, plugin)) in &commands {
            out.push_str(&format!(
                "\n  /{:<20} [{}] {}",
                name,
                plugin,
                cmd.description.trim()
            ));
        }
    }
    out
}

fn export_transcript(app: &IdeApp) -> Result<std::path::PathBuf> {
    let dir = app.runtime.workspace_root.join(".ann").join("exports");
    std::fs::create_dir_all(&dir)?;
    let id = if app.session_id.is_empty() {
        app.draft_id.replace(':', "-")
    } else {
        app.session_id.clone()
    };
    let safe_id: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let path = dir.join(format!(
        "chat-{}-{}.md",
        safe_id,
        chrono::Utc::now().format("%Y%m%d-%H%M%S")
    ));
    let cfg = app.runtime.harness.config();
    let mut out = format!(
        "# Harness chat export\n\n- Session: {}\n- Model: {} ({})\n- Exported: {}\n\n",
        id,
        cfg.model,
        app.runtime.harness.provider_label(),
        chrono::Utc::now().to_rfc3339()
    );
    for entry in &app.chat_entries {
        match entry.kind {
            ChatKind::User => {
                out.push_str(&format!("## User\n\n{}\n\n", entry.text));
            }
            ChatKind::Assistant => {
                out.push_str(&format!("## Assistant\n\n{}\n\n", entry.text));
            }
            ChatKind::Tool | ChatKind::ToolError => {
                out.push_str(&format!("### Tool `{}`\n\n", entry.text));
                if !entry.args.is_empty() {
                    out.push_str(&format!("Args: `{}`\n\n", entry.args));
                }
                if !entry.detail.is_empty() {
                    out.push_str(&format!("```text\n{}\n```\n\n", entry.detail));
                }
            }
            ChatKind::Error => out.push_str(&format!("> Error: {}\n\n", entry.text)),
            ChatKind::Info => out.push_str(&format!("> {}\n\n", entry.text)),
        }
    }
    std::fs::write(&path, out)?;
    Ok(path)
}
